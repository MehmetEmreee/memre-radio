use super::{auth::Identity, ApiResult};
use crate::{
    media::audio_bus::wav_header,
    radio::{App, ControlEvent},
};
use axum::{
    body::Body,
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Query, State,
    },
    http::header,
    response::{IntoResponse, Response},
    Extension,
};
use bytes::Bytes;
use futures_util::{stream, StreamExt};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::{
    convert::Infallible,
    future::Future,
    io,
    net::SocketAddr,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpListener, TcpStream},
    sync::broadcast,
    time::{Instant, Sleep},
};

const WS_WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const WS_PING_INTERVAL: Duration = Duration::from_secs(10);
const WS_PONG_TIMEOUT: Duration = Duration::from_secs(25);
const WAV_MAX_LAGGED_FRAMES: u64 = 250; // ~5 s of continuously dropped audio frames
pub const HTTP_WRITE_TIMEOUT: Duration = Duration::from_secs(10);

pub struct TimeoutListener {
    inner: TcpListener,
    write_timeout: Duration,
}

impl TimeoutListener {
    pub fn new(inner: TcpListener, write_timeout: Duration) -> Self {
        Self {
            inner,
            write_timeout,
        }
    }
}

pub struct TimeoutStream {
    inner: TcpStream,
    write_timeout: Duration,
    write_deadline: Option<Pin<Box<Sleep>>>,
}

impl TimeoutStream {
    fn new(inner: TcpStream, write_timeout: Duration) -> Self {
        Self {
            inner,
            write_timeout,
            write_deadline: None,
        }
    }

    fn poll_write_with_timeout<T>(
        &mut self,
        cx: &mut Context<'_>,
        op: impl FnOnce(Pin<&mut TcpStream>, &mut Context<'_>) -> Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        match op(Pin::new(&mut self.inner), cx) {
            Poll::Ready(result) => {
                self.write_deadline = None;
                Poll::Ready(result)
            }
            Poll::Pending => {
                let deadline = self.write_timeout;
                let sleep = self
                    .write_deadline
                    .get_or_insert_with(|| Box::pin(tokio::time::sleep(deadline)));
                if sleep.as_mut().poll(cx).is_ready() {
                    self.write_deadline = None;
                    Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "client write timed out",
                    )))
                } else {
                    Poll::Pending
                }
            }
        }
    }
}

impl AsyncRead for TimeoutStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for TimeoutStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.poll_write_with_timeout(cx, |inner, cx| inner.poll_write(cx, buf))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_write_with_timeout(cx, |inner, cx| inner.poll_flush(cx))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_write_with_timeout(cx, |inner, cx| inner.poll_shutdown(cx))
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        self.poll_write_with_timeout(cx, |inner, cx| inner.poll_write_vectored(cx, bufs))
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }
}

impl axum::serve::Listener for TimeoutListener {
    type Io = TimeoutStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        let (stream, addr) = <TcpListener as axum::serve::Listener>::accept(&mut self.inner).await;
        (TimeoutStream::new(stream, self.write_timeout), addr)
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.inner.local_addr()
    }
}

pub fn into_timeout_listener(
    listener: TcpListener,
    write_timeout: Duration,
) -> axum::serve::TapIo<TimeoutListener, fn(&mut TimeoutStream)> {
    use axum::serve::ListenerExt;
    TimeoutListener::new(listener, write_timeout).tap_io(|_| {})
}

#[derive(Deserialize)]
pub struct ControlOptions {
    metrics: Option<String>,
}

pub async fn control(
    State(app): State<Arc<App>>,
    Extension(auth): Extension<Identity>,
    Query(options): Query<ControlOptions>,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    let (events, snapshot) = {
        let state = app.lock();
        (
            app.events.subscribe(),
            json!({ "type": "snapshot", "payload": state.snapshot()? }).to_string(),
        )
    };
    Ok(ws
        .max_message_size(4096)
        .on_upgrade(move |mut socket| async move {
            let sent = tokio::time::timeout(
                WS_WRITE_TIMEOUT,
                socket.send(Message::Text(snapshot.into())),
            )
            .await;
            if !matches!(sent, Ok(Ok(()))) {
                return;
            }
            let mut previous = Map::new();
            let mut previous_full = None;
            let delta = options.metrics.as_deref() == Some("delta");
            relay(
                &app,
                auth,
                socket,
                events,
                |event| {
                    let ControlEvent::Update { name, text } = event else {
                        return Some(Message::Close(None));
                    };
                    if name == "signal_metrics" {
                        if delta {
                            return metric_delta(text.as_str(), &mut previous)
                                .map(|text| Message::Text(text.into()));
                        }
                        if previous_full.as_ref() == Some(&text) {
                            return None;
                        }
                        previous_full = Some(text.clone());
                    }
                    if name == "tuned" {
                        previous.clear();
                        previous_full = None;
                    }
                    Some(Message::Text(text))
                },
                true,
            )
            .await;
        }))
}

pub async fn audio(
    State(app): State<Arc<App>>,
    Extension(auth): Extension<Identity>,
    ws: WebSocketUpgrade,
) -> Response {
    let frames = app.audio_frames.subscribe();
    ws.max_message_size(4096)
        .on_upgrade(move |socket| async move {
            relay(
                &app,
                auth,
                socket,
                frames,
                |bytes| Some(Message::Binary(bytes)),
                false,
            )
            .await;
        })
}

async fn relay<T: Clone>(
    app: &App,
    auth: Identity,
    socket: WebSocket,
    messages: broadcast::Receiver<T>,
    convert: impl FnMut(T) -> Option<Message>,
    control: bool,
) {
    relay_with_timeouts(
        app,
        auth,
        socket,
        messages,
        convert,
        control,
        WS_WRITE_TIMEOUT,
        WS_PING_INTERVAL,
        WS_PONG_TIMEOUT,
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
async fn relay_with_timeouts<T: Clone>(
    app: &App,
    auth: Identity,
    mut socket: WebSocket,
    mut messages: broadcast::Receiver<T>,
    mut convert: impl FnMut(T) -> Option<Message>,
    control: bool,
    write_timeout: Duration,
    ping_interval: Duration,
    pong_timeout: Duration,
) {
    let mut heartbeat = tokio::time::interval(Duration::from_secs(3));
    let mut ping_tick = tokio::time::interval_at(Instant::now() + ping_interval, ping_interval);
    ping_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last_activity = Instant::now();
    loop {
        tokio::select! {
            packet = messages.recv() => {
                let message = match packet {
                    Ok(packet) => {
                        let Some(message) = convert(packet) else { continue; };
                        message
                    }
                    // A reconnect gets a fresh snapshot and resets the client's delta base.
                    Err(broadcast::error::RecvError::Lagged(_)) if control => break,
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        messages = messages.resubscribe();
                        continue;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                };
                let close = matches!(message, Message::Close(_));
                let sent = tokio::time::timeout(write_timeout, socket.send(message)).await;
                if close || !matches!(sent, Ok(Ok(()))) {
                    break;
                }
            }
            _ = heartbeat.tick() => {
                if !auth.valid(app) { break; }
            }
            _ = ping_tick.tick() => {
                if last_activity.elapsed() >= pong_timeout {
                    break;
                }
                let sent = tokio::time::timeout(
                    write_timeout,
                    socket.send(Message::Ping(Bytes::new())),
                )
                .await;
                if !matches!(sent, Ok(Ok(()))) {
                    break;
                }
            }
            message = socket.recv() => {
                match message {
                    None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                    Some(Ok(_)) => {
                        last_activity = Instant::now();
                    }
                }
            }
        }
    }
}

fn metric_delta(event: &str, previous: &mut Map<String, Value>) -> Option<String> {
    let mut parsed: Value = serde_json::from_str(event).ok()?;
    let Value::Object(current) = parsed["payload"].take() else {
        return None;
    };
    let mut changed = current.clone();
    changed.retain(|key, value| previous.get(key) != Some(value));
    *previous = current;
    if changed.is_empty() {
        return None;
    }
    parsed["payload"] = Value::Object(changed);
    Some(parsed.to_string())
}

pub async fn wav(State(app): State<Arc<App>>, Extension(auth): Extension<Identity>) -> Response {
    let header = stream::once(async { Ok::<_, Infallible>(wav_header()) });
    let frames = app.audio_frames.subscribe();
    let tick = tokio::time::interval(Duration::from_secs(3));
    let pcm = stream::unfold(
        (frames, app, auth, tick, 0_u64),
        |(mut frames, app, auth, mut tick, mut lagged)| async move {
            loop {
                tokio::select! {
                    _ = tick.tick() => { if !auth.valid(&app) { return None; } }
                    packet = frames.recv() => match packet {
                        Ok(packet) => {
                            lagged = 0;
                            return Some((Ok(packet.slice(16..)), (frames, app, auth, tick, lagged)));
                        }
                        Err(broadcast::error::RecvError::Lagged(skipped)) => {
                            lagged = lagged.saturating_add(skipped);
                            if lagged >= WAV_MAX_LAGGED_FRAMES {
                                return None;
                            }
                            frames = frames.resubscribe();
                        }
                        Err(broadcast::error::RecvError::Closed) => return None,
                    }
                }
            }
        },
    );
    (
        [(header::CONTENT_TYPE, "audio/wav")],
        Body::from_stream(header.chain(pcm)),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn metrics_keep_the_first_payload_and_omit_unchanged_fields() {
        let mut previous = Map::new();
        let first = r#"{"type":"signal_metrics","payload":{"freq_khz":92000,"snr_db":20}}"#;
        let second = r#"{"type":"signal_metrics","payload":{"freq_khz":92000,"snr_db":21}}"#;
        let payload =
            |text: String| serde_json::from_str::<Value>(&text).unwrap()["payload"].clone();
        assert_eq!(
            payload(metric_delta(first, &mut previous).unwrap()),
            json!({"freq_khz":92000,"snr_db":20})
        );
        assert_eq!(
            payload(metric_delta(second, &mut previous).unwrap()),
            json!({"snr_db":21})
        );
        assert!(metric_delta(second, &mut previous).is_none());
    }

    #[tokio::test]
    async fn timeout_stream_fails_stalled_writer_and_closes_socket() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut wrapped = TimeoutListener::new(listener, Duration::from_millis(150));

        // Client connects and never reads a byte (simulates paused/vanished TCP peer).
        let _paused_client = TcpStream::connect(addr).await.unwrap();
        let (mut server_stream, _) = axum::serve::Listener::accept(&mut wrapped).await;

        let chunk = vec![0xAB_u8; 64 * 1024];
        let started = Instant::now();
        let err = loop {
            match server_stream.write(&chunk).await {
                Ok(0) => panic!("unexpected EOF"),
                Ok(_) => continue,
                Err(error) => break error,
            }
        };
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[tokio::test]
    async fn paused_wav_client_is_closed_by_write_timeout() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("wav-timeout-test-{:016x}", rand::random::<u64>()));
        let config = crate::config::Config {
            host: "127.0.0.1".into(),
            port: 0,
            pin: "2026".into(),
            bypass: true,
            source: "mock".into(),
            iq_file: None,
            data: dir.clone(),
            frontend: dir.join("dist"),
            output: "browser".into(),
            output_override: Some("browser".into()),
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (app, _audio) = App::new(&config, addr.port()).unwrap();
        let server_app = app.clone();
        let router = crate::api::router(server_app, &config);
        let server = tokio::spawn(async move {
            let _ = axum::serve(
                into_timeout_listener(listener, Duration::from_millis(300)),
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await;
        });

        // Open raw TCP request to /api/v1/audio/stream.wav, read headers only, then stop reading.
        let mut client = TcpStream::connect(addr).await.unwrap();
        let req = format!(
            "GET /api/v1/audio/stream.wav HTTP/1.1\r\nHost: localhost:{}\r\n\r\n",
            addr.port()
        );
        client.write_all(req.as_bytes()).await.unwrap();
        let mut head = [0_u8; 128];
        let n = client.read(&mut head).await.unwrap();
        assert!(std::str::from_utf8(&head[..n]).unwrap().contains("200 OK"));
        assert!(app.audio_frames.receiver_count() >= 1);

        // Do not read anything else; server must drop the stalled WAV stream within ~3 seconds.
        tokio::time::timeout(Duration::from_secs(4), async {
            while app.audio_frames.receiver_count() > 0 {
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
        })
        .await
        .expect("stalled stream.wav client must be cleaned up");

        server.abort();
        app.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn silent_ws_control_client_is_closed_by_ping_pong_timeout() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("ws-ping-test-{:016x}", rand::random::<u64>()));
        let config = crate::config::Config {
            host: "127.0.0.1".into(),
            port: 0,
            pin: "2026".into(),
            bypass: true,
            source: "mock".into(),
            iq_file: None,
            data: dir.clone(),
            frontend: dir.join("dist"),
            output: "browser".into(),
            output_override: Some("browser".into()),
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (app, _audio) = App::new(&config, addr.port()).unwrap();
        let test_app = app.clone();
        let route = axum::Router::new()
            .route(
                "/ws/control-fast",
                axum::routing::get(
                    |State(app): State<Arc<App>>, ws: WebSocketUpgrade| async move {
                        let events = app.events.subscribe();
                        ws.on_upgrade(move |socket| async move {
                            relay_with_timeouts(
                                &app,
                                Identity {
                                    local: true,
                                    local_page: true,
                                    bypass: true,
                                    token: None,
                                },
                                socket,
                                events,
                                |_| None,
                                true,
                                Duration::from_millis(200),
                                Duration::from_millis(100),
                                Duration::from_millis(250),
                            )
                            .await;
                        })
                    },
                ),
            )
            .with_state(test_app);
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, route).await;
        });

        // Raw WebSocket upgrade; never read or reply with Pong.
        let mut client = TcpStream::connect(addr).await.unwrap();
        let req = format!(
            "GET /ws/control-fast HTTP/1.1\r\nHost: localhost:{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
            addr.port()
        );
        client.write_all(req.as_bytes()).await.unwrap();
        let mut head = [0_u8; 256];
        let n = client.read(&mut head).await.unwrap();
        assert!(std::str::from_utf8(&head[..n]).unwrap().contains("101"));
        assert!(app.events.receiver_count() >= 1);

        tokio::time::timeout(Duration::from_secs(3), async {
            while app.events.receiver_count() > 0 {
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .expect("unresponsive /ws/control client must be closed by Ping/Pong timeout");

        server.abort();
        app.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
