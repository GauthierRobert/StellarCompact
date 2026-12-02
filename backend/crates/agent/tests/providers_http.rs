//! The two HTTP providers against a local mock server: exact request JSON,
//! response mapping, time budget, the single retry, error mapping and the
//! response-size bound. Also tier routing and the concurrency guard of the
//! registry, end to end over HTTP.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::response::Response;
use serde_json::{Value, json};
use stellar_agent::chat::{
    AgentConfig, AgentConfigError, ApiKey, ChatError, ChatMessage, ChatModel, ChatModelRegistry,
    ChatRequest, FinishReason, ModelTier, OllamaChatModel, OpenAiCompatChatModel, ProviderKind,
    ResponseFormat, TierModels, TokenUsage,
};

// ---- mock server ----------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Captured {
    method: Method,
    path: String,
    authorization: Option<String>,
    content_type: Option<String>,
    body: Value,
}

#[derive(Debug, Clone)]
struct Reply {
    status: StatusCode,
    body: Vec<u8>,
    delay: Duration,
    /// Send without a Content-Length header (chunked).
    chunked: bool,
    location: Option<&'static str>,
}

impl Reply {
    fn json(status: u16, body: Value) -> Self {
        Self::raw(status, body.to_string().into_bytes())
    }

    fn raw(status: u16, body: Vec<u8>) -> Self {
        Self {
            status: StatusCode::from_u16(status).unwrap(),
            body,
            delay: Duration::ZERO,
            chunked: false,
            location: None,
        }
    }

    fn after(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    fn chunked(mut self) -> Self {
        self.chunked = true;
        self
    }
}

#[derive(Default)]
struct Shared {
    replies: Mutex<VecDeque<Reply>>,
    fallback: Mutex<Option<Reply>>,
    captured: Mutex<Vec<Captured>>,
    in_flight: AtomicUsize,
    max_in_flight: AtomicUsize,
}

struct MockServer {
    addr: SocketAddr,
    shared: Arc<Shared>,
}

impl MockServer {
    /// Starts a server that plays `replies` in order, then repeats `fallback`
    /// (or answers 500 "script exhausted").
    async fn start(replies: impl IntoIterator<Item = Reply>) -> Self {
        let shared = Arc::new(Shared::default());
        shared.replies.lock().unwrap().extend(replies);
        let app = Router::new().fallback(handle).with_state(Arc::clone(&shared));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Self { addr, shared }
    }

    fn with_fallback(self, reply: Reply) -> Self {
        *self.shared.fallback.lock().unwrap() = Some(reply);
        self
    }

    fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn requests(&self) -> Vec<Captured> {
        self.shared.captured.lock().unwrap().clone()
    }

    fn request_count(&self) -> usize {
        self.shared.captured.lock().unwrap().len()
    }

    fn max_in_flight(&self) -> usize {
        self.shared.max_in_flight.load(Ordering::SeqCst)
    }
}

async fn handle(
    State(shared): State<Arc<Shared>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let text = |name: header::HeaderName| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    };
    shared.captured.lock().unwrap().push(Captured {
        method,
        path: uri.path().to_owned(),
        authorization: text(header::AUTHORIZATION),
        content_type: text(header::CONTENT_TYPE),
        body: serde_json::from_slice(&body).unwrap_or(Value::Null),
    });
    let now = shared.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
    shared.max_in_flight.fetch_max(now, Ordering::SeqCst);

    let scripted = shared.replies.lock().unwrap().pop_front();
    let reply = scripted
        .or_else(|| shared.fallback.lock().unwrap().clone())
        .unwrap_or_else(|| Reply::raw(500, b"script exhausted".to_vec()));
    tokio::time::sleep(reply.delay).await;
    shared.in_flight.fetch_sub(1, Ordering::SeqCst);

    let mut response = Response::builder()
        .status(reply.status)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(location) = reply.location {
        response = response.header(header::LOCATION, location);
    }
    let body = if reply.chunked {
        let chunks: Vec<Result<Bytes, std::io::Error>> = reply
            .body
            .chunks(256)
            .map(|chunk| Ok(Bytes::copy_from_slice(chunk)))
            .collect();
        Body::from_stream(tokio_stream_iter(chunks))
    } else {
        Body::from(reply.body)
    };
    response.body(body).unwrap()
}

/// A minimal `Stream` over a vector (avoids pulling in a stream utility crate).
fn tokio_stream_iter<T: Unpin>(items: Vec<T>) -> impl futures_core_stream::Stream<Item = T> {
    futures_core_stream::Iter(items.into_iter())
}

mod futures_core_stream {
    pub use axum::body::BodyDataStream as _Unused;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    pub trait Stream {
        type Item;
        fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>>;
    }

    pub struct Iter<I>(pub I);

    impl<I: Iterator + Unpin> Stream for Iter<I> {
        type Item = I::Item;
        fn poll_next(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<I::Item>> {
            Poll::Ready(self.0.next())
        }
    }
}
