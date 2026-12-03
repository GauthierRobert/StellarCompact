//! Shared integration-test harness: a real server on an ephemeral port and a minimal STOMP
//! client over `tokio-tungstenite`.

#![allow(dead_code)]

pub mod game;

use std::{net::SocketAddr, sync::Arc, time::Duration};

use futures_util::{SinkExt, StreamExt};
use stellar_server::{
    AppState, Settings,
    http::{ServeError, build_router, serve_on},
    stomp::frame::{Command, Decoded, Frame, Limits, decode},
};
use tokio::{net::TcpStream, task::JoinHandle};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{self, Message, client::IntoClientRequest, http::HeaderValue},
};

/// The operator principal of the test settings (`auth.admin_principals`).
pub const ADMIN: &str = "ops";
pub const WAIT: Duration = Duration::from_secs(5);
pub const QUIET: Duration = Duration::from_millis(250);

/// Dev-mode settings bound to an ephemeral loopback port.
pub fn test_settings() -> Settings {
    let mut settings = Settings::default();
    settings.server.bind = SocketAddr::from(([127, 0, 0, 1], 0));
    settings.auth.dev_login = true;
    settings.auth.admin_principals = vec![ADMIN.to_owned()];
    settings.server.shutdown_grace = Duration::from_secs(3);
    settings
}

pub struct TestServer {
    pub addr: SocketAddr,
    pub state: AppState,
    task: JoinHandle<Result<(), ServeError>>,
}

impl TestServer {
    pub async fn start() -> Self {
        Self::start_with(|_| {}).await
    }

    pub async fn start_with(customize: impl FnOnce(&mut Settings)) -> Self {
        let mut settings = test_settings();
        customize(&mut settings);
        Self::start_state(AppState::new(settings).expect("valid test settings")).await
    }

    pub async fn start_state(state: AppState) -> Self {
        let listener = tokio::net::TcpListener::bind(state.settings.server.bind)
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("local addr");
        let router = build_router(state.clone());
        let task = tokio::spawn(serve_on(listener, state.clone(), router));
        Self { addr, state, task }
    }

    pub fn ws_url(&self, query: &str) -> String {
        if query.is_empty() {
            format!("ws://{}/ws", self.addr)
        } else {
            format!("ws://{}/ws?{query}", self.addr)
        }
    }

    pub fn token(&self, username: &str) -> String {
        self.state.jwt.mint(username).expect("mint").token
    }

    /// Cancels the shutdown token and waits for the server task to drain.
    pub async fn shutdown(self) -> Result<(), ServeError> {
        self.state.shutdown.cancel();
        tokio::time::timeout(WAIT, self.task)
            .await
            .expect("server drains within the deadline")
            .expect("server task does not panic")
    }

    /// Polls until `predicate` holds (the server reacts asynchronously to socket events).
    pub async fn eventually(&self, what: &str, predicate: impl Fn(&AppState) -> bool) {
        let deadline = tokio::time::Instant::now() + WAIT;
        while !predicate(&self.state) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for: {what}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

/// What a client read from the socket.
#[derive(Debug)]
pub enum Incoming {
    Frame(Frame),
    Heartbeat,
    /// The server closed the WebSocket (close code when a close frame was received).
    Closed(Option<u16>),
}

pub struct StompClient {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    pub subprotocol: Option<String>,
    pending: Vec<u8>,
    next_receipt: u32,
    /// Sent as `Authorization: Bearer` in the STOMP CONNECT frame.
    token: Option<String>,
}

impl StompClient {
    /// Opens the WebSocket (no CONNECT yet).
    pub async fn open(url: &str) -> Result<Self, tungstenite::Error> {
        Self::open_with(url, "v12.stomp, v11.stomp, v10.stomp").await
    }

    pub async fn open_with(url: &str, subprotocols: &str) -> Result<Self, tungstenite::Error> {
        let mut request = url.into_client_request()?;
        request.headers_mut().insert(
            "Sec-WebSocket-Protocol",
            HeaderValue::from_str(subprotocols).expect("header"),
        );
        let (ws, response) = connect_async(request).await?;
        let subprotocol = response
            .headers()
            .get("Sec-WebSocket-Protocol")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        Ok(Self {
            ws,
            subprotocol,
            pending: Vec::new(),
            next_receipt: 0,
            token: None,
        })
    }

    /// Opens the WebSocket; the CONNECT frame will carry `token` (as the browser client's).
    pub async fn open_as(url: &str, token: &str) -> Result<Self, tungstenite::Error> {
        let mut client = Self::open(url).await?;
        client.token = Some(token.to_owned());
        Ok(client)
    }

    /// [`Self::connect`] authenticated by `token` in the CONNECT frame.
    pub async fn connect_as(url: &str, token: &str) -> Self {
        let mut client = Self::open_as(url, token).await.expect("websocket opens");
        let connected = client.stomp_connect("0,0").await;
        assert_eq!(connected.command, Command::Connected, "{connected:?}");
        client
    }

    /// Opens and completes the STOMP handshake without heart-beats.
    pub async fn connect(url: &str) -> Self {
        let mut client = Self::open(url).await.expect("websocket opens");
        let connected = client.stomp_connect("0,0").await;
        assert_eq!(connected.command, Command::Connected);
        client
    }

    pub async fn stomp_connect(&mut self, heartbeat: &str) -> Frame {
        let mut connect = Frame::new(Command::Connect)
            .header("accept-version", "1.2,1.1,1.0")
            .header("heart-beat", heartbeat);
        if let Some(token) = &self.token {
            connect = connect.header("Authorization", format!("Bearer {token}"));
        }
        self.send(&connect).await;
        self.expect_frame().await
    }

    pub async fn send(&mut self, frame: &Frame) {
        self.send_raw(frame.encode()).await;
    }

    pub async fn send_raw(&mut self, bytes: Vec<u8>) {
        let text = String::from_utf8(bytes).expect("test frames are UTF-8");
        // The peer may already have closed on us; tests assert on what they read instead.
        let _ = self.ws.send(Message::text(text)).await;
    }

    /// The next thing the server sent, or `None` if nothing arrived within `within`.
    pub async fn next(&mut self, within: Duration) -> Option<Incoming> {
        loop {
            if !self.pending.is_empty() {
                match decode(
                    &self.pending,
                    &Limits {
                        max_frame_bytes: 64 << 20,
                        ..Limits::default()
                    },
                )
                .expect("server sends valid STOMP")
                {
                    Decoded::Heartbeat { consumed } => {
                        self.pending.drain(..consumed);
                        return Some(Incoming::Heartbeat);
                    }
                    Decoded::Frame { frame, consumed } => {
                        self.pending.drain(..consumed);
                        return Some(Incoming::Frame(frame));
                    }
                    Decoded::Incomplete => panic!("server sent a partial STOMP frame"),
                }
            }
            let message = match tokio::time::timeout(within, self.ws.next()).await {
                Err(_) => return None,
                Ok(None) | Ok(Some(Err(_))) => return Some(Incoming::Closed(None)),
                Ok(Some(Ok(message))) => message,
            };
            match message {
                Message::Text(text) => self.pending.extend_from_slice(text.as_bytes()),
                Message::Binary(bytes) => self.pending.extend_from_slice(&bytes),
                Message::Close(frame) => {
                    return Some(Incoming::Closed(frame.map(|f| f.code.into())));
                }
                _ => {}
            }
        }
    }

    /// The next STOMP frame (heart-beats skipped), or `None` on silence/close.
    pub async fn next_frame(&mut self, within: Duration) -> Option<Frame> {
        loop {
            match self.next(within).await? {
                Incoming::Frame(frame) => return Some(frame),
                Incoming::Heartbeat => {}
                Incoming::Closed(_) => return None,
            }
        }
    }

    pub async fn expect_frame(&mut self) -> Frame {
        self.next_frame(WAIT)
            .await
            .expect("a frame from the server")
    }

    /// Asserts the server sends nothing (but heart-beats) for a short while.
    pub async fn expect_silence(&mut self) {
        if let Some(frame) = self.next_frame(QUIET).await {
            panic!("expected silence, got {frame:?}");
        }
    }

    /// Reads until the socket closes; returns the frames seen and the close code.
    pub async fn drain_until_closed(&mut self) -> (Vec<Frame>, Option<u16>) {
        let mut frames = Vec::new();
        loop {
            match self.next(WAIT).await.expect("the server closes the socket") {
                Incoming::Frame(frame) => frames.push(frame),
                Incoming::Heartbeat => {}
                Incoming::Closed(code) => return (frames, code),
            }
        }
    }

    fn receipt_id(&mut self) -> String {
        self.next_receipt += 1;
        format!("r-{}", self.next_receipt)
    }

    /// SUBSCRIBE with a receipt; returns the server's answer (RECEIPT when admitted, ERROR
    /// when denied).
    pub async fn subscribe(&mut self, id: &str, destination: &str) -> Frame {
        let receipt = self.receipt_id();
        self.send(
            &Frame::new(Command::Subscribe)
                .header("id", id)
                .header("destination", destination)
                .header("receipt", receipt.clone()),
        )
        .await;
        let answer = self.expect_frame().await;
        assert_eq!(
            answer.get("receipt-id"),
            Some(receipt.as_str()),
            "{answer:?}"
        );
        answer
    }

    /// SUBSCRIBE that must be admitted.
    pub async fn subscribe_ok(&mut self, id: &str, destination: &str) {
        let answer = self.subscribe(id, destination).await;
        assert_eq!(answer.command, Command::Receipt, "{answer:?}");
    }

    /// SUBSCRIBE that must be denied (ERROR with the receipt id; the session stays open).
    pub async fn subscribe_denied(&mut self, id: &str, destination: &str) {
        let answer = self.subscribe(id, destination).await;
        assert_eq!(answer.command, Command::Error, "{answer:?}");
        assert_eq!(answer.get("message"), Some("subscription denied"));
    }

    /// Round-trips a receipt to prove the session is alive and all earlier frames were
    /// processed.
    pub async fn sync(&mut self) {
        let receipt = self.receipt_id();
        self.send(
            &Frame::new(Command::Unsubscribe)
                .header("id", "no-such-subscription")
                .header("receipt", receipt.clone()),
        )
        .await;
        let answer = self.expect_frame().await;
        assert_eq!(answer.command, Command::Receipt, "{answer:?}");
        assert_eq!(answer.get("receipt-id"), Some(receipt.as_str()));
    }
}

/// HTTP status of a refused WebSocket handshake.
pub fn handshake_status(error: &tungstenite::Error) -> Option<u16> {
    match error {
        tungstenite::Error::Http(response) => Some(response.status().as_u16()),
        _ => None,
    }
}

pub fn arc<T>(value: T) -> Arc<T> {
    Arc::new(value)
}
