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
        let app = Router::new()
            .fallback(handle)
            .with_state(Arc::clone(&shared));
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
        Body::from_stream(futures_util::stream::iter(chunks))
    } else {
        Body::from(reply.body)
    };
    response.body(body).unwrap()
}

// ---- fixtures ---------------------------------------------------------------------------

fn config(provider: ProviderKind, server: &MockServer) -> AgentConfig {
    AgentConfig {
        provider,
        base_url: server.base_url(),
        models: TierModels {
            small: "test-small-model".into(),
            medium: "test-medium-model".into(),
            large: "test-large-model".into(),
        },
        request_timeout: Duration::from_secs(5),
        temperature: 0.7,
        max_output_tokens: 1024,
        retry_backoff: Duration::from_millis(20),
        ..AgentConfig::default()
    }
}

fn request() -> ChatRequest {
    ChatRequest::new("SYSTEM PROMPT", "USER PROMPT")
}

fn ollama_ok(content: &str) -> Reply {
    Reply::json(
        200,
        json!({
            "model": "served-model",
            "created_at": "2026-01-01T00:00:00Z",
            "message": { "role": "assistant", "content": content },
            "done": true,
            "done_reason": "stop",
            "prompt_eval_count": 321,
            "eval_count": 45,
            "total_duration": 123456,
        }),
    )
}

fn openai_ok(content: &str) -> Reply {
    Reply::json(
        200,
        json!({
            "id": "chatcmpl-1",
            "object": "chat.completion",
            "model": "served-model",
            "choices": [ {
                "index": 0,
                "message": { "role": "assistant", "content": content },
                "finish_reason": "stop",
            } ],
            "usage": { "prompt_tokens": 321, "completion_tokens": 45, "total_tokens": 366 },
        }),
    )
}

// ---- Ollama: exact wire contract ----------------------------------------------------------

#[tokio::test]
async fn ollama_sends_the_exact_request_and_maps_the_response() {
    let server = MockServer::start([ollama_ok("{\"actions\":[]}")]).await;
    let model = OllamaChatModel::new(&config(ProviderKind::Ollama, &server), "llama-test").unwrap();

    let response = model.complete(request()).await.unwrap();

    assert_eq!(response.content, "{\"actions\":[]}");
    assert_eq!(response.model, "served-model");
    assert_eq!(response.finish_reason, FinishReason::Stop);
    assert_eq!(
        response.usage,
        Some(TokenUsage {
            prompt_tokens: 321,
            completion_tokens: 45
        })
    );

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    let sent = &requests[0];
    assert_eq!(sent.method, Method::POST);
    assert_eq!(sent.path, "/api/chat");
    assert_eq!(sent.content_type.as_deref(), Some("application/json"));
    assert_eq!(sent.authorization, None, "no key configured -> no header");
    assert_eq!(
        sent.body,
        json!({
            "model": "llama-test",
            "messages": [
                { "role": "system", "content": "SYSTEM PROMPT" },
                { "role": "user", "content": "USER PROMPT" },
            ],
            "stream": false,
            "format": "json",
            "options": { "temperature": 0.7, "num_predict": 1024 },
        })
    );
}

#[tokio::test]
async fn ollama_format_follows_the_response_format() {
    let server = MockServer::start([ollama_ok("a"), ollama_ok("b")]).await;
    let model = OllamaChatModel::new(&config(ProviderKind::Ollama, &server), "m").unwrap();
    let schema = json!({ "type": "object", "properties": { "actions": { "type": "array" } } });

    let structured = ChatRequest {
        temperature: Some(0.0),
        max_output_tokens: Some(64),
        ..request().with_response_format(ResponseFormat::JsonSchema(schema.clone()))
    };
    model.complete(structured).await.unwrap();
    model
        .complete(request().with_response_format(ResponseFormat::Text))
        .await
        .unwrap();

    let requests = server.requests();
    assert_eq!(
        requests[0].body["format"], schema,
        "a schema is passed through as `format`"
    );
    assert_eq!(
        requests[0].body["options"],
        json!({ "temperature": 0.0, "num_predict": 64 }),
        "per-request knobs override the configured defaults"
    );
    assert!(
        requests[1].body.get("format").is_none(),
        "plain text sends no `format` at all"
    );
}

#[tokio::test]
async fn ollama_conversation_turns_and_empty_system_prompt() {
    let server = MockServer::start([ollama_ok("ok")]).await;
    let model = OllamaChatModel::new(&config(ProviderKind::Ollama, &server), "m").unwrap();
    let request = ChatRequest {
        system: String::new(),
        messages: vec![
            ChatMessage::user("one"),
            ChatMessage::assistant("two"),
            ChatMessage::user("three"),
        ],
        ..ChatRequest::default()
    };
    model.complete(request).await.unwrap();
    assert_eq!(
        server.requests()[0].body["messages"],
        json!([
            { "role": "user", "content": "one" },
            { "role": "assistant", "content": "two" },
            { "role": "user", "content": "three" },
        ])
    );
}

#[tokio::test]
async fn ollama_sends_a_bearer_token_when_a_key_is_configured() {
    let server = MockServer::start([ollama_ok("ok")]).await;
    let config = AgentConfig {
        api_key: Some(ApiKey::new("ollama-cloud-key")),
        ..config(ProviderKind::Ollama, &server)
    };
    let model = OllamaChatModel::new(&config, "m").unwrap();
    model.complete(request()).await.unwrap();
    assert_eq!(
        server.requests()[0].authorization.as_deref(),
        Some("Bearer ollama-cloud-key")
    );
}

#[tokio::test]
async fn ollama_response_edge_cases() {
    let server = MockServer::start([
        // No usage counters, a length stop, no model echo.
        Reply::json(
            200,
            json!({ "message": { "role": "assistant", "content": "cut" }, "done_reason": "length" }),
        ),
        // An in-band error object.
        Reply::json(200, json!({ "error": "model 'm' not found" })),
        // No message at all.
        Reply::json(200, json!({ "done": true })),
    ])
    .await;
    let model = OllamaChatModel::new(&config(ProviderKind::Ollama, &server), "m").unwrap();

    let truncated = model.complete(request()).await.unwrap();
    assert_eq!(truncated.finish_reason, FinishReason::Length);
    assert_eq!(truncated.usage, None);
    assert_eq!(
        truncated.model, "m",
        "falls back to the configured model name"
    );

    assert!(matches!(
        model.complete(request()).await,
        Err(ChatError::Decode(_))
    ));
    assert!(matches!(
        model.complete(request()).await,
        Err(ChatError::Decode(_))
    ));
}

// ---- OpenAI-compatible: exact wire contract ---------------------------------------------------

#[tokio::test]
async fn openai_sends_the_exact_request_and_maps_the_response() {
    let server = MockServer::start([openai_ok("{\"actions\":[]}")]).await;
    let config = AgentConfig {
        base_url: format!("{}/v1/", server.base_url()),
        api_key: Some(ApiKey::new("sk-test-123")),
        ..config(ProviderKind::OpenAiCompat, &server)
    };
    let model = OpenAiCompatChatModel::new(&config, "gpt-test").unwrap();

    let response = model.complete(request()).await.unwrap();

    assert_eq!(response.content, "{\"actions\":[]}");
    assert_eq!(response.model, "served-model");
    assert_eq!(response.finish_reason, FinishReason::Stop);
    assert_eq!(
        response.usage,
        Some(TokenUsage {
            prompt_tokens: 321,
            completion_tokens: 45
        })
    );

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    let sent = &requests[0];
    assert_eq!(sent.method, Method::POST);
    assert_eq!(sent.path, "/v1/chat/completions");
    assert_eq!(sent.content_type.as_deref(), Some("application/json"));
    assert_eq!(sent.authorization.as_deref(), Some("Bearer sk-test-123"));
    assert_eq!(
        sent.body,
        json!({
            "model": "gpt-test",
            "messages": [
                { "role": "system", "content": "SYSTEM PROMPT" },
                { "role": "user", "content": "USER PROMPT" },
            ],
            "stream": false,
            "temperature": 0.7,
            "max_tokens": 1024,
            "response_format": { "type": "json_object" },
        })
    );
}

#[tokio::test]
async fn openai_response_format_variants_and_no_key() {
    let server = MockServer::start([openai_ok("a"), openai_ok("b")]).await;
    let model =
        OpenAiCompatChatModel::new(&config(ProviderKind::OpenAiCompat, &server), "m").unwrap();
    let schema = json!({ "type": "object" });

    model
        .complete(request().with_response_format(ResponseFormat::JsonSchema(schema.clone())))
        .await
        .unwrap();
    model
        .complete(request().with_response_format(ResponseFormat::Text))
        .await
        .unwrap();

    let requests = server.requests();
    assert_eq!(requests[0].path, "/chat/completions");
    assert_eq!(
        requests[0].body["response_format"],
        json!({
            "type": "json_schema",
            "json_schema": { "name": "agent_response", "schema": schema },
        })
    );
    assert!(requests[1].body.get("response_format").is_none());
    assert_eq!(
        requests[0].authorization, None,
        "the key is optional (local servers)"
    );
}

#[tokio::test]
async fn openai_blank_key_sends_no_header() {
    let server = MockServer::start([openai_ok("a")]).await;
    let config = AgentConfig {
        api_key: Some(ApiKey::new("   ")),
        ..config(ProviderKind::OpenAiCompat, &server)
    };
    let model = OpenAiCompatChatModel::new(&config, "m").unwrap();
    model.complete(request()).await.unwrap();
    assert_eq!(server.requests()[0].authorization, None);
}

#[tokio::test]
async fn openai_response_edge_cases() {
    let server = MockServer::start([
        Reply::json(
            200,
            json!({ "choices": [ { "message": { "content": null }, "finish_reason": "content_filter" } ] }),
        ),
        Reply::json(200, json!({ "choices": [] })),
        Reply::raw(200, b"<html>not json</html>".to_vec()),
    ])
    .await;
    let model =
        OpenAiCompatChatModel::new(&config(ProviderKind::OpenAiCompat, &server), "m").unwrap();

    let filtered = model.complete(request()).await.unwrap();
    assert_eq!(
        filtered.content, "",
        "a null content is an empty completion"
    );
    assert_eq!(filtered.finish_reason, FinishReason::ContentFilter);
    assert_eq!(filtered.usage, None);
    assert_eq!(filtered.model, "m");

    assert!(matches!(
        model.complete(request()).await,
        Err(ChatError::Decode(_))
    ));
    assert!(matches!(
        model.complete(request()).await,
        Err(ChatError::Decode(_))
    ));
    assert_eq!(server.request_count(), 3, "decode failures are not retried");
}

// ---- errors, retry, timeout, size bound (shared transport) ---------------------------------------

#[tokio::test]
async fn client_errors_map_to_status_and_are_not_retried() {
    let server = MockServer::start([Reply::json(
        400,
        json!({ "error": { "message": "model\r\nnot found" } }),
    )])
    .await
    .with_fallback(openai_ok("should never be reached"));
    let model =
        OpenAiCompatChatModel::new(&config(ProviderKind::OpenAiCompat, &server), "m").unwrap();

    let error = model.complete(request()).await.unwrap_err();
    match &error {
        ChatError::Status { code, body } => {
            assert_eq!(*code, 400);
            assert!(body.contains("not found"));
            assert!(
                !body.contains('\n') && !body.contains('\r'),
                "snippet is one line"
            );
        }
        other => panic!("expected Status, got {other:?}"),
    }
    assert!(!error.is_retryable());
    assert_eq!(server.request_count(), 1);
}

#[tokio::test]
async fn error_body_snippet_is_bounded() {
    let server = MockServer::start([Reply::raw(401, vec![b'x'; 50_000])]).await;
    let model = OllamaChatModel::new(&config(ProviderKind::Ollama, &server), "m").unwrap();
    match model.complete(request()).await.unwrap_err() {
        ChatError::Status { code: 401, body } => assert!(body.chars().count() <= 201),
        other => panic!("expected Status 401, got {other:?}"),
    }
}

#[tokio::test]
async fn retries_once_on_503_and_429_then_succeeds() {
    for status in [503, 429, 500] {
        let server = MockServer::start([
            Reply::json(status, json!({ "error": "busy" })),
            ollama_ok("second time lucky"),
        ])
        .await;
        let model = OllamaChatModel::new(&config(ProviderKind::Ollama, &server), "m").unwrap();
        let response = model.complete(request()).await.unwrap();
        assert_eq!(response.content, "second time lucky");
        assert_eq!(server.request_count(), 2, "status {status}");
        // The retry repeats the identical request.
        let requests = server.requests();
        assert_eq!(requests[0].body, requests[1].body);
    }
}

#[tokio::test]
async fn retries_at_most_once() {
    let server = MockServer::start([])
        .await
        .with_fallback(Reply::json(503, json!({ "error": "still busy" })));
    let model = OllamaChatModel::new(&config(ProviderKind::Ollama, &server), "m").unwrap();
    let error = model.complete(request()).await.unwrap_err();
    assert!(matches!(error, ChatError::Status { code: 503, .. }));
    assert_eq!(server.request_count(), 2, "one attempt + exactly one retry");
}

#[tokio::test]
async fn no_retry_when_the_deadline_does_not_allow_it() {
    let server = MockServer::start([Reply::json(503, json!({ "error": "busy" }))])
        .await
        .with_fallback(ollama_ok("too late"));
    let config = AgentConfig {
        // The pause before a retry would be 1–3 s; the budget is 500 ms.
        retry_backoff: Duration::from_secs(2),
        ..config(ProviderKind::Ollama, &server)
    };
    let model = OllamaChatModel::new(&config, "m").unwrap();
    let started = Instant::now();
    let error = model
        .complete(request().with_timeout(Duration::from_millis(500)))
        .await
        .unwrap_err();
    assert!(matches!(error, ChatError::Status { code: 503, .. }));
    assert_eq!(server.request_count(), 1);
    assert!(
        started.elapsed() < Duration::from_millis(400),
        "it must not sleep first"
    );
}

#[tokio::test]
async fn slow_endpoint_times_out_within_the_request_budget() {
    let server = MockServer::start([ollama_ok("late").after(Duration::from_secs(10))]).await;
    let model = OllamaChatModel::new(&config(ProviderKind::Ollama, &server), "m").unwrap();
    let started = Instant::now();
    let error = model
        .complete(request().with_timeout(Duration::from_millis(200)))
        .await
        .unwrap_err();
    assert_eq!(error, ChatError::Timeout);
    assert!(!error.is_retryable());
    let elapsed = started.elapsed();
    assert!(elapsed >= Duration::from_millis(200) && elapsed < Duration::from_secs(2));
    assert_eq!(server.request_count(), 1, "a timeout is never retried");
}

#[tokio::test]
async fn configured_request_timeout_applies_when_the_request_sets_none() {
    let server = MockServer::start([ollama_ok("late").after(Duration::from_secs(10))]).await;
    let config = AgentConfig {
        request_timeout: Duration::from_millis(150),
        ..config(ProviderKind::Ollama, &server)
    };
    let model = OllamaChatModel::new(&config, "m").unwrap();
    let started = Instant::now();
    assert_eq!(
        model.complete(request()).await.unwrap_err(),
        ChatError::Timeout
    );
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn retry_shares_the_original_time_budget() {
    // First attempt fails fast, the retry hangs: the whole call still ends at the
    // original budget, not at twice it.
    let server = MockServer::start([
        Reply::json(503, json!({ "error": "busy" })),
        ollama_ok("late").after(Duration::from_secs(10)),
    ])
    .await;
    let model = OllamaChatModel::new(&config(ProviderKind::Ollama, &server), "m").unwrap();
    let started = Instant::now();
    let error = model
        .complete(request().with_timeout(Duration::from_millis(600)))
        .await
        .unwrap_err();
    assert_eq!(error, ChatError::Timeout);
    assert!(started.elapsed() < Duration::from_millis(1500));
    assert_eq!(server.request_count(), 2);
}

#[tokio::test]
async fn oversized_response_is_refused_with_and_without_content_length() {
    let big = json!({
        "message": { "role": "assistant", "content": "x".repeat(20_000) },
        "done": true,
    });
    let server = MockServer::start([
        Reply::json(200, big.clone()),
        Reply::json(200, big).chunked(),
        ollama_ok("small enough"),
    ])
    .await;
    let config = AgentConfig {
        max_response_bytes: 4096,
        ..config(ProviderKind::Ollama, &server)
    };
    let model = OllamaChatModel::new(&config, "m").unwrap();

    for _ in 0..2 {
        let error = model.complete(request()).await.unwrap_err();
        assert_eq!(error, ChatError::TooLarge { limit: 4096 });
        assert!(!error.is_retryable());
    }
    assert_eq!(
        model.complete(request()).await.unwrap().content,
        "small enough"
    );
    assert_eq!(server.request_count(), 3);
}

#[tokio::test]
async fn connection_refused_is_a_retryable_connect_error() {
    // Bind then drop a listener to get a port nothing is listening on.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);

    let config = AgentConfig {
        base_url: format!("http://{addr}"),
        retry_backoff: Duration::from_millis(10),
        request_timeout: Duration::from_secs(5),
        ..AgentConfig::default()
    };
    let model = OllamaChatModel::new(&config, "m").unwrap();
    let error = model.complete(request()).await.unwrap_err();
    match &error {
        ChatError::Transport { connect, message } => {
            assert!(*connect);
            assert!(
                !message.contains(&addr.to_string()),
                "the URL stays out of the message"
            );
        }
        other => panic!("expected a connect error, got {other:?}"),
    }
    assert!(error.is_retryable());
}

#[tokio::test]
async fn redirects_are_not_followed() {
    let mut redirect = Reply::raw(307, Vec::new());
    redirect.location = Some("http://127.0.0.1:9/elsewhere");
    let server = MockServer::start([redirect]).await;
    let config = AgentConfig {
        api_key: Some(ApiKey::new("sk-secret")),
        ..config(ProviderKind::OpenAiCompat, &server)
    };
    let model = OpenAiCompatChatModel::new(&config, "m").unwrap();
    let error = model.complete(request()).await.unwrap_err();
    assert!(matches!(error, ChatError::Status { code: 307, .. }));
    assert_eq!(server.request_count(), 1);
}

#[tokio::test]
async fn credentials_never_appear_in_debug_output_or_errors() {
    let server = MockServer::start([Reply::json(401, json!({ "error": "invalid api key" }))]).await;
    let config = AgentConfig {
        api_key: Some(ApiKey::new("sk-super-secret-value")),
        ..config(ProviderKind::OpenAiCompat, &server)
    };
    let model = OpenAiCompatChatModel::new(&config, "m").unwrap();
    let registry = ChatModelRegistry::from_config(&config).unwrap();
    let error = model.complete(request()).await.unwrap_err();

    for rendered in [
        format!("{config:?}"),
        format!("{model:?}"),
        format!("{registry:?}"),
        format!("{error:?}"),
        error.to_string(),
    ] {
        assert!(!rendered.contains("sk-super-secret-value"), "{rendered}");
    }
}

// ---- registry: tier routing and provider selection are configuration ----------------------------

#[tokio::test]
async fn tier_to_model_routing_resolves_from_config() {
    let server = MockServer::start([]).await.with_fallback(ollama_ok("ok"));
    let registry = ChatModelRegistry::from_config(&config(ProviderKind::Ollama, &server)).unwrap();

    assert_eq!(registry.provider(), "ollama");
    assert_eq!(registry.model_name(ModelTier::Small), "test-small-model");
    assert_eq!(registry.model_name(ModelTier::Medium), "test-medium-model");
    assert_eq!(registry.model_name(ModelTier::Large), "test-large-model");

    // The resolved model name reaches the underlying call.
    registry
        .model(ModelTier::Large)
        .complete(request())
        .await
        .unwrap();
    registry
        .model(ModelTier::Small)
        .complete(request())
        .await
        .unwrap();
    registry
        .model(ModelTier::Medium)
        .complete(request())
        .await
        .unwrap();
    let models: Vec<_> = server
        .requests()
        .iter()
        .map(|sent| sent.body["model"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        models,
        ["test-large-model", "test-small-model", "test-medium-model"]
    );
}

#[tokio::test]
async fn default_tier_is_small_and_resolves_to_its_model() {
    let server = MockServer::start([]).await.with_fallback(ollama_ok("ok"));
    let registry = ChatModelRegistry::from_config(&config(ProviderKind::Ollama, &server)).unwrap();
    assert_eq!(registry.default_tier(), ModelTier::Small);
    registry.default_model().complete(request()).await.unwrap();
    assert_eq!(server.requests()[0].body["model"], "test-small-model");

    let large_default = AgentConfig {
        default_tier: ModelTier::Large,
        ..config(ProviderKind::Ollama, &server)
    };
    let registry = ChatModelRegistry::from_config(&large_default).unwrap();
    assert_eq!(registry.default_tier(), ModelTier::Large);
    registry.default_model().complete(request()).await.unwrap();
    assert_eq!(server.requests()[1].body["model"], "test-large-model");
}

#[tokio::test]
async fn unmapped_tier_falls_back_to_the_default_tier_model() {
    let server = MockServer::start([]).await.with_fallback(ollama_ok("ok"));
    let mut config = config(ProviderKind::Ollama, &server);
    config.models.large = String::new();
    let registry = ChatModelRegistry::from_config(&config).unwrap();
    assert_eq!(registry.model_name(ModelTier::Large), "test-small-model");
    registry
        .model(ModelTier::Large)
        .complete(request())
        .await
        .unwrap();
    assert_eq!(server.requests()[0].body["model"], "test-small-model");
}

/// Switching provider is a configuration change only: the same calling code
/// speaks the other protocol.
#[tokio::test]
async fn provider_is_selected_by_configuration_alone() {
    let server = MockServer::start([ollama_ok("from ollama"), openai_ok("from openai")]).await;

    async fn ask(config: &AgentConfig) -> String {
        let registry = ChatModelRegistry::from_config(config).unwrap();
        let model: Arc<dyn ChatModel> = registry.model(ModelTier::Medium);
        model.complete(request()).await.unwrap().content
    }

    assert_eq!(
        ask(&config(ProviderKind::Ollama, &server)).await,
        "from ollama"
    );
    assert_eq!(
        ask(&config("openai".parse().unwrap(), &server)).await,
        "from openai"
    );

    let requests = server.requests();
    assert_eq!(requests[0].path, "/api/chat");
    assert_eq!(requests[1].path, "/chat/completions");
    assert_eq!(requests[0].body["model"], "test-medium-model");
    assert_eq!(requests[1].body["model"], "test-medium-model");
}

#[test]
fn invalid_configuration_is_refused_at_construction() {
    let bad_url = AgentConfig {
        base_url: "localhost:11434".into(),
        ..AgentConfig::default()
    };
    assert_eq!(
        ChatModelRegistry::from_config(&bad_url).unwrap_err(),
        AgentConfigError::InvalidBaseUrl
    );
    let no_model = AgentConfig {
        models: TierModels::uniform(""),
        ..AgentConfig::default()
    };
    assert_eq!(
        ChatModelRegistry::from_config(&no_model).unwrap_err(),
        AgentConfigError::MissingDefaultModel(ModelTier::Small)
    );
    let zero = AgentConfig {
        max_concurrency: 0,
        ..AgentConfig::default()
    };
    assert_eq!(
        ChatModelRegistry::from_config(&zero).unwrap_err(),
        AgentConfigError::ZeroLimit("max_concurrency")
    );
    // The defaults build without touching the network.
    assert!(ChatModelRegistry::from_config(&AgentConfig::default()).is_ok());
}

// ---- registry: the concurrency guard ---------------------------------------------------------------

#[tokio::test]
async fn in_flight_calls_never_exceed_max_concurrency_across_tiers() {
    let server = MockServer::start([])
        .await
        .with_fallback(ollama_ok("ok").after(Duration::from_millis(40)));
    let config = AgentConfig {
        max_concurrency: 2,
        ..config(ProviderKind::Ollama, &server)
    };
    let registry = ChatModelRegistry::from_config(&config).unwrap();

    let mut tasks = Vec::new();
    for index in 0..8 {
        let model = registry.model(ModelTier::ALL[index % 3]);
        tasks.push(tokio::spawn(async move { model.complete(request()).await }));
    }
    for task in tasks {
        task.await.unwrap().unwrap();
    }
    assert_eq!(server.request_count(), 8);
    assert_eq!(server.max_in_flight(), 2);
    assert_eq!(registry.available_permits(), 2);
}

#[tokio::test]
async fn queueing_counts_against_the_callers_budget() {
    let server = MockServer::start([])
        .await
        .with_fallback(ollama_ok("ok").after(Duration::from_millis(600)));
    let config = AgentConfig {
        max_concurrency: 1,
        ..config(ProviderKind::Ollama, &server)
    };
    let registry = ChatModelRegistry::from_config(&config).unwrap();

    let slow = tokio::spawn({
        let model = registry.model(ModelTier::Small);
        async move { model.complete(request()).await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;

    // The only permit is taken for ~600 ms; this call may wait 150 ms at most.
    let started = Instant::now();
    let queued = registry
        .model(ModelTier::Small)
        .complete(request().with_timeout(Duration::from_millis(150)))
        .await;
    assert_eq!(queued.unwrap_err(), ChatError::Timeout);
    assert!(started.elapsed() < Duration::from_millis(500));
    assert_eq!(
        server.request_count(),
        1,
        "the queued call never reached the endpoint"
    );

    assert!(slow.await.unwrap().is_ok());
}

#[tokio::test]
async fn aborting_a_call_releases_its_permit() {
    let server = MockServer::start([ollama_ok("never").after(Duration::from_secs(30))])
        .await
        .with_fallback(ollama_ok("next"));
    let config = AgentConfig {
        max_concurrency: 1,
        ..config(ProviderKind::Ollama, &server)
    };
    let registry = ChatModelRegistry::from_config(&config).unwrap();

    let hung = tokio::spawn({
        let model = registry.model(ModelTier::Small);
        async move { model.complete(request()).await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(registry.available_permits(), 0);

    hung.abort();
    assert!(hung.await.unwrap_err().is_cancelled());
    assert_eq!(registry.available_permits(), 1, "the permit came back");

    // The registry is immediately usable again.
    let next = registry.model(ModelTier::Small).complete(request()).await;
    assert_eq!(next.unwrap().content, "next");
}

#[tokio::test]
async fn shutdown_cancels_queued_and_future_calls() {
    let server = MockServer::start([]).await.with_fallback(ollama_ok("ok"));
    let registry = ChatModelRegistry::from_config(&config(ProviderKind::Ollama, &server)).unwrap();
    registry.shutdown();
    assert_eq!(
        registry.model(ModelTier::Small).complete(request()).await,
        Err(ChatError::Cancelled)
    );
    assert_eq!(server.request_count(), 0);
}
