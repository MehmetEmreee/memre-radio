mod auth;
mod streaming;

use crate::{
    config::{valid_output, Config},
    db::{self, Band, Settings, Station},
    media::{audio_bus::AudioState, logo},
    radio::{
        App, ControlEvent, ScanBand, SettingsPatch, Tune, TuneCommand, TuneError, TunedState,
    },
    sdr::HardwareStatus,
};
use axum::{
    extract::{DefaultBodyLimit, Multipart, Path, Query, Request, State},
    http::{header, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post, put},
    Extension, Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{path::Path as FsPath, sync::Arc};
use tower_http::services::{ServeDir, ServeFile};

type ApiResult<T> = Result<T, ApiError>;
type JsonValue = Json<Value>;

pub struct ApiError {
    status: StatusCode,
    error: &'static str,
    message: String,
}

impl ApiError {
    fn new(status: StatusCode, error: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            error,
            message: message.into(),
        }
    }
    fn bad(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "invalid_request", message)
    }
    fn missing() -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", "Kayıt bulunamadı")
    }
    fn conflict(error: anyhow::Error) -> Self {
        Self::new(StatusCode::CONFLICT, "radio_unavailable", error.to_string())
    }
    fn superseded() -> Self {
        Self::new(
            StatusCode::CONFLICT,
            "superseded",
            "Daha yeni istasyon seçimi nedeniyle önceki istek iptal edildi",
        )
    }
}

pub fn timeout_listener(
    listener: tokio::net::TcpListener,
) -> axum::serve::TapIo<streaming::TimeoutListener, fn(&mut streaming::TimeoutStream)> {
    streaming::into_timeout_listener(listener, streaming::HTTP_WRITE_TIMEOUT)
}

impl From<anyhow::Error> for ApiError {
    fn from(error: anyhow::Error) -> Self {
        tracing::error!("API işlemi: {error:#}");
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "İşlem tamamlanamadı",
        )
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(json!({ "error": self.error, "message": self.message })),
        )
            .into_response()
    }
}

pub fn router(app: Arc<App>, config: &Config) -> Router {
    let api = Router::new()
        .route("/health", get(health))
        .route("/state", get(state))
        .route("/auth/status", get(auth::status))
        .route("/auth/login", post(auth::login))
        .route("/auth/logout", post(auth::logout))
        .route("/auth/pin", put(auth::pin))
        .route("/hardware/reconnect", post(reconnect))
        .route("/stations", get(stations))
        .route("/stations/unified", get(unified_stations))
        .route(
            "/stations/{id}",
            axum::routing::patch(edit_station).delete(delete_station),
        )
        .route(
            "/stations/{id}/logo",
            post(upload_logo)
                .delete(delete_logo)
                .layer(DefaultBodyLimit::max(logo::MAX_UPLOAD + 64 * 1024)),
        )
        .route("/logos/{filename}", get(serve_logo))
        .route("/tune", post(tune))
        .route("/scan/start", post(start_scan))
        .route("/scan/stop", post(stop_scan))
        .route("/audio", put(audio))
        .route("/settings", get(settings).put(edit_settings))
        .route("/audio/stream.wav", get(streaming::wav))
        .fallback(missing)
        .layer(middleware::from_fn_with_state(
            app.clone(),
            auth::middleware,
        ));
    let ws = Router::new()
        .route("/control", get(streaming::control))
        .route("/audio", get(streaming::audio))
        .fallback(missing)
        .layer(middleware::from_fn_with_state(
            app.clone(),
            auth::middleware,
        ));
    Router::new()
        .nest("/api/v1", api)
        .nest("/ws", ws)
        .route("/api", get(missing))
        .route("/api/{*path}", get(missing))
        .fallback_service(
            ServeDir::new(&config.frontend)
                .fallback(ServeFile::new(config.frontend.join("index.html"))),
        )
        .layer(middleware::from_fn(security))
        .with_state(app)
}

async fn security(request: Request, next: Next) -> Response {
    let path = request.uri().path();
    let is_logo = path.starts_with(logo::URL_PREFIX);
    let private = path.starts_with("/api/v1/") || path.starts_with("/ws/");
    let mut response = next.run(request).await;
    let status = response.status();
    let headers = response.headers_mut();
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(
        "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; media-src 'self' blob:; connect-src 'self' ws: wss:; object-src 'none'; base-uri 'self'; frame-ancestors 'none'"
    ));
    if is_logo && status == StatusCode::OK {
        // Logo/MOT filenames are random 128-bit hex IDs (immutable once written).
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, max-age=86400, immutable"),
        );
    } else if private {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

async fn missing() -> ApiError {
    ApiError::missing()
}
fn ok() -> JsonValue {
    Json(json!({ "ok": true }))
}
fn mode_valid(mode: &str) -> bool {
    matches!(mode, "auto" | "uhd" | "mock")
}

async fn health(State(app): State<Arc<App>>) -> JsonValue {
    let state = app.lock();
    let dab_capable = App::mock_dab(&state.hardware)
        || (app.decoder.is_some() && App::dab_hardware(&state.hardware));
    Json(json!({
        "status": "ok",
        "version": "0.1.0",
        "hardware": state.hardware,
        "dab_available": dab_capable,
        "dab_signal_available": state.dab.available,
        "dab_weak_signal": state.dab.weak_signal,
        "dab_message": state.dab.message,
        "dab_can_scan": app.decoder.is_some() && App::dab_hardware(&state.hardware),
        "lan_urls": app.lan
    }))
}

async fn state(State(app): State<Arc<App>>) -> ApiResult<JsonValue> {
    Ok(Json(app.lock().snapshot()?))
}

#[derive(Deserialize)]
struct Reconnect {
    source_mode: Option<String>,
}

async fn reconnect(
    State(app): State<Arc<App>>,
    body: axum::body::Bytes,
) -> ApiResult<Json<HardwareStatus>> {
    let mode = if body.is_empty() {
        None
    } else {
        serde_json::from_slice::<Reconnect>(&body)
            .map_err(|_| ApiError::bad("Yeniden bağlanma isteği geçersiz"))?
            .source_mode
    };
    if mode.as_deref().is_some_and(|mode| !mode_valid(mode)) {
        return Err(ApiError::bad("Kaynak modu geçersiz"));
    }
    Ok(Json(
        app.command(move |radio| radio.reconnect(mode))
            .await
            .map_err(ApiError::conflict)?,
    ))
}

#[derive(Deserialize)]
struct StationQuery {
    band: Option<Band>,
}

async fn stations(
    State(app): State<Arc<App>>,
    Query(query): Query<StationQuery>,
) -> ApiResult<JsonValue> {
    Ok(Json(
        json!({ "stations": app.lock().db.stations(query.band)? }),
    ))
}

async fn unified_stations(State(app): State<Arc<App>>) -> ApiResult<JsonValue> {
    Ok(Json(json!({ "stations": app.lock().unified()? })))
}

#[derive(Deserialize)]
struct StationPatch {
    favorite: Option<bool>,
    #[serde(default, deserialize_with = "nullable_name")]
    custom_name: Option<Option<String>>,
}

fn nullable_name<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(deserializer).map(Some)
}

async fn edit_station(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Json(patch): Json<StationPatch>,
) -> ApiResult<Json<Station>> {
    let state = app.lock();
    let mut station = state.db.station(&id)?.ok_or_else(ApiError::missing)?;
    let previous = station.clone();
    if let Some(favorite) = patch.favorite {
        station.favorite = favorite;
    }
    if let Some(name) = patch.custom_name {
        station.custom_name = name;
    }
    if station != previous {
        state.db.edit(&station)?;
        app.emit("station_updated", &station);
    }
    Ok(Json(station))
}

fn remove_logos(dir: &FsPath, station: &Station) {
    logo::remove(dir, station.logo_url.as_deref());
    logo::remove(dir, station.logo_thumb_url.as_deref());
}

async fn delete_station(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
) -> ApiResult<JsonValue> {
    let mut state = app.lock();
    let station = state.db.station(&id)?.ok_or_else(ApiError::missing)?;
    state.db.delete(&id)?;
    remove_logos(&app.logos, &station);
    if state.tuned.station_id.as_ref() == Some(&id) {
        state.tuned.station_id = None;
        app.emit("tuned", &state.tuned);
    }
    let _ = app.events.send(ControlEvent::Resync);
    Ok(ok())
}

async fn upload_logo(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    mut form: Multipart,
) -> ApiResult<Json<Station>> {
    let mut file = None;
    while let Some(mut field) = form
        .next_field()
        .await
        .map_err(|error| ApiError::bad(error.body_text()))?
    {
        if field.name() != Some("file") {
            continue;
        }
        if file.is_some() {
            return Err(ApiError::bad("Tek bir logo dosyası yükleyin"));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = field
            .chunk()
            .await
            .map_err(|error| ApiError::bad(error.body_text()))?
        {
            if bytes.len() + chunk.len() > logo::MAX_UPLOAD {
                return Err(ApiError::new(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "logo_too_large",
                    "Logo en fazla 5 MB olabilir",
                ));
            }
            bytes.extend_from_slice(&chunk);
        }
        file = Some(bytes);
    }
    let bytes = file.ok_or_else(|| ApiError::bad("file alanında bir logo dosyası gerekli"))?;
    let processed = tokio::task::spawn_blocking(move || logo::process(&bytes))
        .await
        .map_err(anyhow::Error::from)?
        .map_err(|error| ApiError::bad(error.to_string()))?;
    let mut state = app.lock();
    let old = state.db.station(&id)?.ok_or_else(ApiError::missing)?;
    let mut station = old.clone();
    let (full, thumb) = logo::save(&app.logos, &processed)?;
    station.logo_source = "manual".into();
    station.logo_url = Some(full);
    station.logo_thumb_url = Some(thumb);
    station.dab_slide_hash = None;
    station.dominant_color = processed.dominant;
    station.accent_color = processed.accent;
    if let Err(error) = state.db.edit(&station) {
        remove_logos(&app.logos, &station);
        return Err(error.into());
    }
    state.slide_hashes.remove(&id);
    remove_logos(&app.logos, &old);
    app.emit("station_updated", &station);
    Ok(Json(station))
}

async fn delete_logo(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Station>> {
    let mut state = app.lock();
    let old = state.db.station(&id)?.ok_or_else(ApiError::missing)?;
    let mut station = old.clone();
    station.logo_source = "generated".into();
    station.logo_url = None;
    station.logo_thumb_url = None;
    station.dab_slide_hash = None;
    (station.dominant_color, station.accent_color) = db::palette(&station.id);
    state.db.edit(&station)?;
    state.slide_hashes.remove(&id);
    remove_logos(&app.logos, &old);
    app.emit("station_updated", &station);
    Ok(Json(station))
}

async fn serve_logo(State(app): State<Arc<App>>, Path(name): Path<String>) -> ApiResult<Response> {
    if !logo::valid_filename(&name) {
        return Err(ApiError::missing());
    }
    let bytes = tokio::fs::read(app.logos.join(name))
        .await
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => ApiError::missing(),
            _ => anyhow::Error::from(error).into(),
        })?;
    Ok(([(header::CONTENT_TYPE, "image/png")], bytes).into_response())
}

#[derive(Deserialize)]
#[serde(untagged)]
enum TuneRequest {
    Unified(UnifiedTuneRequest),
    Fixed(Tune),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UnifiedTuneRequest {
    unified_station_id: String,
}

async fn tune(
    State(app): State<Arc<App>>,
    Extension(identity): Extension<auth::Identity>,
    Json(tune): Json<TuneRequest>,
) -> ApiResult<Json<TunedState>> {
    let local = identity.local_page;
    let tuned = match tune {
        TuneRequest::Unified(request) => {
            app.request_tune(TuneCommand::Unified(request.unified_station_id), local)
                .await
        }
        TuneRequest::Fixed(tune) => {
            if tune.band == Band::Fm && !(87500..=108000).contains(&tune.freq_khz) {
                return Err(ApiError::bad(
                    "FM frekansı 87,5–108,0 MHz aralığında olmalı",
                ));
            }
            app.request_tune(TuneCommand::Fixed(tune), local).await
        }
    };
    Ok(Json(tuned.map_err(|error| match error {
        TuneError::Superseded => ApiError::superseded(),
        TuneError::Conflict(error) => ApiError::conflict(error),
    })?))
}

#[derive(Deserialize)]
struct ScanRequest {
    band: ScanBand,
    #[serde(default)]
    rds_peek: bool,
}

async fn start_scan(
    State(app): State<Arc<App>>,
    Json(scan): Json<ScanRequest>,
) -> ApiResult<JsonValue> {
    let id = app
        .start_scan(scan.band, scan.rds_peek)
        .map_err(ApiError::conflict)?;
    Ok(Json(json!({ "scan_id": id, "status": "running" })))
}

async fn stop_scan(State(app): State<Arc<App>>) -> JsonValue {
    app.stop_scan();
    ok()
}

#[derive(Deserialize)]
struct AudioPatch {
    #[serde(default)]
    play: bool,
    output: Option<String>,
    mac_volume: Option<f32>,
    muted: Option<bool>,
}

async fn audio(
    State(app): State<Arc<App>>,
    Extension(identity): Extension<auth::Identity>,
    Json(patch): Json<AudioPatch>,
) -> ApiResult<Json<AudioState>> {
    if patch
        .output
        .as_deref()
        .is_some_and(|output| !valid_output(output))
        || patch
            .mac_volume
            .is_some_and(|volume| !(0.0..=1.0).contains(&volume))
    {
        return Err(ApiError::bad("Ses çıkışı veya ses seviyesi geçersiz"));
    }
    let mut state = app.lock();
    let previous = state.audio.clone();
    if let Some(output) = patch.output {
        state.audio.output = output;
    } else if patch.play {
        state.audio.output = app.playback_output(identity.local_page).into();
    }
    if let Some(volume) = patch.mac_volume {
        state.audio.mac_volume = volume;
    }
    if let Some(muted) = patch.muted {
        state.audio.muted = muted;
    } else if patch.play {
        state.audio.muted = false;
    }
    if state.audio != previous {
        app.mix.update(&state.audio);
        app.emit("audio_state", &state.audio);
    }
    Ok(Json(state.audio.clone()))
}

async fn settings(State(app): State<Arc<App>>) -> Json<Settings> {
    Json(app.lock().settings.clone())
}

async fn edit_settings(
    State(app): State<Arc<App>>,
    Json(patch): Json<SettingsPatch>,
) -> ApiResult<Json<Settings>> {
    if patch
        .rf_gain_db
        .is_some_and(|gain| !(0.0..=76.0).contains(&gain))
        || patch
            .dab_gain_db
            .is_some_and(|gain| !(0.0..=76.0).contains(&gain))
        || patch
            .deemphasis_us
            .is_some_and(|value| !matches!(value, 50 | 75))
        || patch
            .fm_scan_threshold_db
            .is_some_and(|value| !value.is_finite())
        || patch
            .source_mode
            .as_deref()
            .is_some_and(|value| !mode_valid(value))
    {
        return Err(ApiError::bad("Radyo ayarları geçersiz"));
    }
    Ok(Json(
        app.command(move |radio| radio.configure(patch))
            .await
            .map_err(ApiError::conflict)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::{to_bytes, Body},
        extract::ConnectInfo,
        http::{Method, Request},
    };
    use futures_util::StreamExt;
    use std::{net::SocketAddr, path::PathBuf, time::Duration};
    use tower::ServiceExt;

    struct TestDir(PathBuf);
    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct Client {
        router: Router,
        peer: &'static str,
        host: &'static str,
        forwarded: bool,
    }

    impl Client {
        async fn send(
            &self,
            method: Method,
            uri: &str,
            token: Option<&str>,
            body: Body,
            content_type: &str,
        ) -> Response {
            let mut request = Request::builder()
                .method(method)
                .uri(uri)
                .header(header::HOST, self.host);
            if let Some(token) = token {
                request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
            }
            if self.forwarded {
                request = request.header("x-forwarded-for", "192.0.2.30");
            }
            let mut request = request
                .header(header::CONTENT_TYPE, content_type)
                .body(body)
                .unwrap();
            request
                .extensions_mut()
                .insert(ConnectInfo(self.peer.parse::<SocketAddr>().unwrap()));
            self.router.clone().oneshot(request).await.unwrap()
        }

        async fn json(
            &self,
            method: Method,
            uri: &str,
            token: Option<&str>,
            payload: Value,
            status: StatusCode,
        ) -> Value {
            let body = if payload.is_null() {
                Body::empty()
            } else {
                Body::from(payload.to_string())
            };
            let response = self
                .send(method, uri, token, body, "application/json")
                .await;
            assert_eq!(
                response.headers().get("x-content-type-options").unwrap(),
                "nosniff"
            );
            let received = response.status();
            let bytes = to_bytes(response.into_body(), 1_000_000).await.unwrap();
            assert_eq!(received, status, "{}", String::from_utf8_lossy(&bytes));
            serde_json::from_slice(&bytes).unwrap()
        }
    }

    #[tokio::test]
    async fn api_pin_localhost_scan_logo_and_wav() {
        let dir = TestDir(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("target")
                .join(format!(
                    "api-test-{}",
                    hex::encode(rand::random::<[u8; 8]>())
                )),
        );
        let config = Config {
            host: "127.0.0.1".into(),
            port: 8765,
            pin: "2026".into(),
            bypass: true,
            source: "mock".into(),
            iq_file: None,
            data: dir.0.join("data"),
            frontend: dir.0.join("dist"),
            output: "browser".into(),
            output_override: None,
        };
        std::fs::create_dir_all(&config.frontend).unwrap();
        std::fs::write(
            config.frontend.join("index.html"),
            "<!doctype html><title>SPA</title>",
        )
        .unwrap();
        let (app, _stream) = App::new(&config, config.port).unwrap();
        let router = router(app.clone(), &config);
        let remote = Client {
            router: router.clone(),
            peer: "192.0.2.31:34567",
            host: "radyo.example:8765",
            forwarded: false,
        };
        let local = Client {
            router: router.clone(),
            peer: "127.0.0.1:34567",
            host: "localhost:8765",
            forwarded: false,
        };
        let proxy = Client {
            router,
            peer: "127.0.0.1:34567",
            host: "radyo.example:8765",
            forwarded: true,
        };
        let get = Method::GET;
        let post = Method::POST;
        let put = Method::PUT;
        let success = StatusCode::OK;
        let unauthorized = StatusCode::UNAUTHORIZED;
        let status_path = "/api/v1/auth/status";
        assert_eq!(
            remote
                .json(get.clone(), status_path, None, Value::Null, success)
                .await,
            json!({ "authenticated": false, "auth_required": true, "is_localhost": false })
        );
        assert_eq!(
            local
                .json(get.clone(), status_path, None, Value::Null, success)
                .await,
            json!({ "authenticated": true, "auth_required": false, "is_localhost": true })
        );
        assert_eq!(
            proxy
                .json(
                    get.clone(),
                    "/api/v1/state",
                    None,
                    Value::Null,
                    unauthorized
                )
                .await["error"],
            "unauthorized"
        );
        assert_eq!(
            remote
                .json(
                    post.clone(),
                    "/api/v1/auth/login",
                    None,
                    json!({"pin":"0000"}),
                    unauthorized
                )
                .await["error"],
            "invalid_pin"
        );
        let login = remote
            .send(
                post.clone(),
                "/api/v1/auth/login",
                None,
                Body::from(r#"{"pin":"2026"}"#),
                "application/json",
            )
            .await;
        assert_eq!(login.status(), success);
        assert!(login.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .ends_with("; HttpOnly; SameSite=Lax; Path=/; Max-Age=2592000"));
        let bytes = to_bytes(login.into_body(), 1024).await.unwrap();
        let login: Value = serde_json::from_slice(&bytes).unwrap();
        let token = login["token"].as_str();
        assert_eq!(
            remote
                .json(get.clone(), "/api/v1/state", token, Value::Null, success)
                .await["hardware"]["state"],
            "mock"
        );
        assert_eq!(
            local
                .json(get.clone(), "/api/v1/health", None, Value::Null, success)
                .await["dab_available"],
            true
        );
        assert_eq!(
            local
                .send(get.clone(), "/radyo/fm", None, Body::empty(), "")
                .await
                .status(),
            success
        );
        assert_eq!(
            local
                .send(get.clone(), "/api/v1/unknown", None, Body::empty(), "")
                .await
                .status(),
            StatusCode::NOT_FOUND
        );

        remote
            .json(
                post.clone(),
                "/api/v1/scan/start",
                token,
                json!({"band":"fm"}),
                success,
            )
            .await;
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                if app.lock().scan.status != "running" {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(app.lock().scan.found_count, 6);
        let base = "/api/v1/stations/fm-88400";
        let station = local
            .json(
                Method::PATCH,
                base,
                None,
                json!({"favorite":true,"custom_name":"TRT Ev"}),
                success,
            )
            .await;
        assert_eq!(station["custom_name"], "TRT Ev");
        let station = local
            .json(
                Method::PATCH,
                base,
                None,
                json!({"custom_name":null}),
                success,
            )
            .await;
        assert_eq!(station["custom_name"], Value::Null);
        assert_eq!(station["favorite"], true);
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            16,
            10,
            image::Rgb([30, 160, 210]),
        ));
        let mut png = std::io::Cursor::new(Vec::new());
        img.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let mut payload = b"--memre\r\nContent-Disposition: form-data; name=\"file\"; filename=\"test.png\"\r\nContent-Type: image/png\r\n\r\n".to_vec();
        payload.extend_from_slice(png.get_ref());
        payload.extend_from_slice(b"\r\n--memre--\r\n");
        let logo_path = format!("{base}/logo");
        let uploaded = remote
            .send(
                post.clone(),
                &logo_path,
                token,
                Body::from(payload),
                "multipart/form-data; boundary=memre",
            )
            .await;
        assert_eq!(uploaded.status(), success);
        let uploaded: Value =
            serde_json::from_slice(&to_bytes(uploaded.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(uploaded["logo_source"], "manual");
        let asset = remote
            .send(
                get.clone(),
                uploaded["logo_url"].as_str().unwrap(),
                token,
                Body::empty(),
                "",
            )
            .await;
        assert_eq!(asset.headers()[header::CONTENT_TYPE], "image/png");
        let removed = local
            .json(Method::DELETE, &logo_path, None, Value::Null, success)
            .await;
        assert_eq!(removed["logo_url"], Value::Null);

        // Exercise real routing decisions without sending audio to CoreAudio.
        for (client, auth, patch, output) in [
            (&local, None, json!({"play":true,"muted":true}), "mac"),
            (&remote, token, json!({"play":true,"muted":true}), "browser"),
            (
                &remote,
                token,
                json!({"output":"both","muted":true}),
                "both",
            ),
        ] {
            let audio = client
                .json(put.clone(), "/api/v1/audio", auth, patch, success)
                .await;
            assert_eq!(audio["output"], output);
            assert_eq!(audio["muted"], true);
        }
        let audio = remote
            .json(
                put.clone(),
                "/api/v1/audio",
                token,
                json!({"play":true}),
                success,
            )
            .await;
        assert_eq!(audio["output"], "browser");
        assert_eq!(audio["muted"], false);

        let tuned = remote
            .json(
                post.clone(),
                "/api/v1/tune",
                token,
                json!({"band":"fm","freq_khz":88400}),
                success,
            )
            .await;
        assert_eq!(tuned["station_id"], "fm-88400");
        assert_eq!(tuned["playing"], true);
        let wav = remote
            .send(
                get.clone(),
                &format!("/api/v1/audio/stream.wav?token={}", token.unwrap()),
                None,
                Body::empty(),
                "",
            )
            .await;
        assert_eq!(wav.status(), success);
        assert_eq!(wav.headers()[header::CONTENT_TYPE], "audio/wav");
        let mut wav = wav.into_body().into_data_stream();
        assert_eq!(&wav.next().await.unwrap().unwrap()[..4], b"RIFF");
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let frame = wav.next().await.unwrap().unwrap();
                assert_eq!(frame.len(), 3840);
                if frame.iter().any(|&byte| byte != 0) {
                    break;
                }
            }
        })
        .await
        .unwrap();
        drop(wav);

        assert_eq!(
            remote
                .json(
                    put.clone(),
                    "/api/v1/auth/pin",
                    token,
                    json!({"new_pin":"1234"}),
                    unauthorized
                )
                .await["error"],
            "invalid_pin"
        );
        local
            .json(
                put,
                "/api/v1/auth/pin",
                None,
                json!({"new_pin":"1234"}),
                success,
            )
            .await;
        remote
            .json(
                get.clone(),
                "/api/v1/state",
                token,
                Value::Null,
                unauthorized,
            )
            .await;
        let login = remote
            .json(
                post.clone(),
                "/api/v1/auth/login",
                None,
                json!({"pin":"1234"}),
                success,
            )
            .await;
        let token = login["token"].as_str();
        remote
            .json(post, "/api/v1/auth/logout", token, Value::Null, success)
            .await;
        remote
            .json(get, "/api/v1/state", token, Value::Null, unauthorized)
            .await;
        assert!(
            db::Database::open(&config.data.join("radio.sqlite3"), "2026")
                .unwrap()
                .verify_pin("1234")
                .unwrap()
        );
    }
    #[tokio::test]
    async fn unified_scan_and_follow_with_pcm_timeout_hysteresis_and_preference() {
        let dir = TestDir(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("target")
                .join(format!("follow-test-{:016x}", rand::random::<u64>())),
        );
        let config = Config {
            host: "127.0.0.1".into(),
            port: 8765,
            pin: "2026".into(),
            bypass: true,
            source: "mock".into(),
            iq_file: None,
            data: dir.0.clone(),
            frontend: dir.0.join("dist"),
            output: "browser".into(),
            output_override: Some("browser".into()),
        };
        let (app, _audio) = App::new(&config, config.port).unwrap();
        let client = Client {
            router: router(app.clone(), &config),
            peer: "127.0.0.1:35000",
            host: "localhost:8765",
            forwarded: false,
        };
        let get = |path| client.json(Method::GET, path, None, Value::Null, StatusCode::OK);
        let post = |path, body| client.json(Method::POST, path, None, body, StatusCode::OK);
        let select = |id: &'static str| post("/api/v1/tune", json!({"unified_station_id":id}));
        let put = |enabled| {
            client.json(
                Method::PUT,
                "/api/v1/settings",
                None,
                json!({"dab_fm_auto":enabled}),
                StatusCode::OK,
            )
        };
        let program = |state: &'static str| async move {
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    if get("/api/v1/state").await["tuned"]["active_source"] == state {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap();
        };
        let pcm = || async {
            let mut rx = app.audio_frames.subscribe();
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    let packet = rx.recv().await.unwrap();
                    if packet[16..].iter().any(|&byte| byte != 0) {
                        break;
                    }
                }
            })
            .await
            .unwrap();
        };
        let next_switch = |mut events: tokio::sync::broadcast::Receiver<ControlEvent>, timeout| async move {
            tokio::time::timeout(timeout, async {
                loop {
                    let ControlEvent::Update { text, .. } = events.recv().await.unwrap() else {
                        continue;
                    };
                    let event: Value = serde_json::from_str(text.as_str()).unwrap();
                    if event["type"] == "source_switched" {
                        return (event, events);
                    }
                }
            })
            .await
            .unwrap()
        };

        program("dab").await; // A receivable pair starts on DAB+ without FM in between.
        pcm().await;
        let groups = get("/api/v1/stations/unified").await;
        let groups = groups["stations"].as_array().unwrap();
        assert_eq!(
            groups
                .iter()
                .filter(|row| !row["dab"].as_array().unwrap().is_empty())
                .count(),
            2
        );
        assert!(groups
            .iter()
            .any(|row| row["links"][0]["evidence"] == "pi_sid"));
        assert!(groups
            .iter()
            .any(|row| row["links"][0]["evidence"] == "name"));
        assert!(groups
            .iter()
            .any(|row| row["dab"] == json!([]) && !row["fm"].as_array().unwrap().is_empty()));
        let tuned = select("fm-92000").await;
        assert_eq!(tuned["active_source"], "dab");
        assert_eq!(tuned["service_id"], "4830");
        pcm().await;

        let events = app.events.subscribe();
        let loss = std::time::Instant::now();
        app.mock_signal(true, false); // Synchronisation remains locked. Only PCM stops.
        let (event, events) = next_switch(events, Duration::from_secs(4)).await;
        assert!(loss.elapsed() >= Duration::from_millis(1400));
        assert_eq!(
            event["payload"],
            json!({"station_id":"fm-92000","from":"dab","to":"fm","reason":"dab_lost"})
        );
        assert_eq!(
            get("/api/v1/state").await["service_following"]["status"],
            "fm_fallback"
        );
        pcm().await;

        app.mock_signal(true, true);
        let recovery = std::time::Instant::now();
        let (event, events) = next_switch(events, Duration::from_secs(8)).await;
        assert!(recovery.elapsed() >= Duration::from_millis(1700));
        assert_eq!(
            event["payload"],
            json!({"station_id":"fm-92000","from":"fm","to":"dab","reason":"dab_recovered"})
        );
        pcm().await;
        app.mock_signal(false, false);
        let (event, _) = next_switch(events, Duration::from_secs(3)).await;
        assert_eq!(event["payload"]["reason"], "dab_lost");
        // Losing RF signal must report weak signal without falsely marking DAB+ capability unavailable.
        let health = get("/api/v1/health").await;
        assert_eq!(health["dab_available"], true);
        assert_eq!(health["dab_signal_available"], false);
        assert_eq!(health["dab_weak_signal"], true);
        let state = get("/api/v1/state").await;
        assert_eq!(state["dab"]["weak_signal"], true);
        assert!(state["dab"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("zayıf")));

        app.mock_signal(true, true);
        let away = app
            .command(|radio| {
                // PI and lock arrive before PS. Leave FM before the decoder can finish PS.
                radio.update_fm_rds(
                    crate::rds::RdsState {
                        freq_khz: 92000,
                        pi: Some("3202".into()),
                        pty: Some(31),
                        locked: true,
                        ..Default::default()
                    },
                    24.0,
                    true,
                )?;
                radio.tune_unified("fm-95600")
            })
            .await
            .unwrap();
        assert_eq!(away.freq_khz, 95600);
        let saved = db::Database::open(&config.data.join("radio.sqlite3"), "2026").unwrap();
        let station = saved.station("fm-92000").unwrap().unwrap();
        assert_eq!(station.rds_ps.as_deref(), Some("KRAL FM "));
        assert_eq!(station.name, "KRAL FM");
        assert!(saved.unified(None).unwrap().iter().any(|group| {
            group.links.iter().any(|link| {
                link.fm_id == "fm-92000"
                    && link.dab_id == "dab-225648-4830"
                    && link.evidence == "name"
            })
        }));
        drop(saved);
        let tuned = select("fm-92000").await;
        assert_eq!(tuned["active_source"], "fm");
        assert_eq!(tuned["freq_khz"], 92000);

        assert_eq!(put(false).await["dab_fm_auto"], false);
        assert_eq!(select("fm-92000").await["active_source"], "fm");
        assert_eq!(get("/api/v1/state").await["rds"]["ps"], "KRAL FM ");
        assert_eq!(
            get("/api/v1/state").await["service_following"]["status"],
            "disabled"
        );
        assert!(
            !db::Database::open(&config.data.join("radio.sqlite3"), "2026")
                .unwrap()
                .settings()
                .unwrap()
                .unwrap()
                .dab_fm_auto
        );
        assert_eq!(put(true).await["dab_fm_auto"], true);
        assert_eq!(select("fm-95600").await["active_source"], "fm");
        post("/api/v1/scan/start", json!({"band":"all"})).await;
        tokio::time::timeout(Duration::from_secs(45), async {
            loop {
                let value = get("/api/v1/state").await;
                if value["scan"]["status"] != "running" {
                    assert_eq!(value["scan"]["status"], "complete");
                    assert_eq!(value["scan"]["scope"], "all");
                    assert_eq!(value["scan"]["found_count"], 8);
                    assert_eq!(value["tuned"]["active_source"], "fm");
                    break;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .unwrap();
        app.shutdown();
    }

    #[tokio::test]
    async fn dab_mot_background_cache_dedup_manual_priority_and_immutable_http_cache() {
        fn make_png(rgb: [u8; 3]) -> Vec<u8> {
            let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
                320,
                240,
                image::Rgb(rgb),
            ));
            let mut buf = std::io::Cursor::new(Vec::new());
            img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
            buf.into_inner()
        }

        let dir = TestDir(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("target")
                .join(format!("mot-test-{:016x}", rand::random::<u64>())),
        );
        let config = Config {
            host: "127.0.0.1".into(),
            port: 8765,
            pin: "2026".into(),
            bypass: true,
            source: "mock".into(),
            iq_file: None,
            data: dir.0.clone(),
            frontend: dir.0.join("dist"),
            output: "browser".into(),
            output_override: Some("browser".into()),
        };
        let (app, _audio) = App::new(&config, config.port).unwrap();
        let client = Client {
            router: router(app.clone(), &config),
            peer: "127.0.0.1:35001",
            host: "localhost:8765",
            forwarded: false,
        };
        let get = |path| client.json(Method::GET, path, None, Value::Null, StatusCode::OK);
        let post = |path, body| client.json(Method::POST, path, None, body, StatusCode::OK);

        // Tune directly to DAB+ service 0x3201 (TRT Radyo FM) on mock multiplex 225648.
        let tuned = post(
            "/api/v1/tune",
            json!({"band":"dab","freq_khz":225648,"service_id":"3201"}),
        )
        .await;
        assert_eq!(tuned["band"], "dab");
        assert_eq!(tuned["service_id"], "3201");

        // 1. Background MOT slide arrives for sibling service 0x4830 (Kral-FM) while 0x3201 is playing.
        let kral_slide_1 = make_png([210, 30, 45]);
        app.enqueue_dab_slide(225648, Some(0x4830), kral_slide_1.clone());

        let cached_url = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let Some(st) = app.lock().db.station("dab-225648-4830").unwrap() {
                    if st.logo_source == "dab_mot" {
                        if let Some(url) = st.logo_url {
                            return url;
                        }
                    }
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("background sibling slide should be cached");

        // Active station 0x3201 must not display sibling's slide.
        assert_eq!(get("/api/v1/state").await["dab"]["slideshow_url"], Value::Null);

        // Serving the cached MOT PNG must use immutable private caching.
        let resp = client
            .send(Method::GET, &cached_url, None, Body::empty(), "")
            .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()[header::CACHE_CONTROL],
            "private, max-age=86400, immutable"
        );

        // 2. Switching to sibling service 0x4830 must IMMEDIATELY expose the cached slide (0 ms wait).
        let tuned2 = post(
            "/api/v1/tune",
            json!({"band":"dab","freq_khz":225648,"service_id":"4830"}),
        )
        .await;
        assert_eq!(tuned2["service_id"], "4830");
        assert_eq!(
            get("/api/v1/state").await["dab"]["slideshow_url"],
            Value::String(cached_url.clone())
        );

        // 3. Repeating the identical slide bytes must deduplicate without creating a new URL.
        app.enqueue_dab_slide(225648, Some(0x4830), kral_slide_1);
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(
            get("/api/v1/state").await["dab"]["slideshow_url"],
            Value::String(cached_url.clone())
        );

        // 4. A genuinely new slide replaces the URL and cleans up the old PNG file.
        let kral_slide_2 = make_png([20, 140, 220]);
        app.enqueue_dab_slide(225648, Some(0x4830), kral_slide_2);
        let updated_url = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let current = get("/api/v1/state").await["dab"]["slideshow_url"]
                    .as_str()
                    .map(str::to_owned);
                if let Some(url) = current {
                    if url != cached_url {
                        return url;
                    }
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("new slide should replace cached URL");
        assert!(!logo::exists(&app.logos, Some(&cached_url)));
        assert!(logo::exists(&app.logos, Some(&updated_url)));

        // 5. Manual logo on sibling service 0x3201 must never be overwritten by background MOT.
        let manual_png = make_png([40, 200, 80]);
        let mut payload = b"--memre\r\nContent-Disposition: form-data; name=\"file\"; filename=\"manual.png\"\r\nContent-Type: image/png\r\n\r\n".to_vec();
        payload.extend_from_slice(&manual_png);
        payload.extend_from_slice(b"\r\n--memre--\r\n");
        let uploaded = client
            .send(
                Method::POST,
                "/api/v1/stations/dab-225648-3201/logo",
                None,
                Body::from(payload),
                "multipart/form-data; boundary=memre",
            )
            .await;
        assert_eq!(uploaded.status(), StatusCode::OK);
        let manual_url = app
            .lock()
            .db
            .station("dab-225648-3201")
            .unwrap()
            .unwrap()
            .logo_url
            .unwrap();
        app.enqueue_dab_slide(225648, Some(0x3201), make_png([240, 200, 10]));
        tokio::time::sleep(Duration::from_millis(80)).await;
        let trt = app.lock().db.station("dab-225648-3201").unwrap().unwrap();
        assert_eq!(trt.logo_source, "manual");
        assert_eq!(trt.logo_url.as_deref(), Some(manual_url.as_str()));

        app.shutdown();
    }

    #[tokio::test]
    async fn rapid_tune_supersedes_in_flight_dab_and_queued_requests() {
        let dir = TestDir(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("target")
                .join(format!("supersede-test-{:016x}", rand::random::<u64>())),
        );
        let config = Config {
            host: "127.0.0.1".into(),
            port: 8765,
            pin: "2026".into(),
            bypass: true,
            source: "mock".into(),
            iq_file: None,
            data: dir.0.clone(),
            frontend: dir.0.join("dist"),
            output: "browser".into(),
            output_override: Some("browser".into()),
        };
        let (app, _audio) = App::new(&config, config.port).unwrap();
        let router = router(app.clone(), &config);

        // Make DAB+ unable to lock so the first tune sits inside acquire_dab's 7s wait loop.
        app.mock_signal(false, false);

        let send_tune = |router: Router, body: Value| async move {
            let client = Client {
                router,
                peer: "127.0.0.1:35002",
                host: "localhost:8765",
                forwarded: false,
            };
            let response = client
                .send(
                    Method::POST,
                    "/api/v1/tune",
                    None,
                    Body::from(body.to_string()),
                    "application/json",
                )
                .await;
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
                .await
                .unwrap();
            let payload: Value = serde_json::from_slice(&bytes).unwrap();
            (status, payload)
        };

        let started = std::time::Instant::now();
        let r1 = tokio::spawn(send_tune(
            router.clone(),
            json!({"band":"dab","freq_khz":225648,"service_id":"3201"}),
        ));
        tokio::time::sleep(Duration::from_millis(60)).await;
        let r2 = tokio::spawn(send_tune(
            router.clone(),
            json!({"band":"dab","freq_khz":225648,"service_id":"4830"}),
        ));
        let r3 = tokio::spawn(send_tune(
            router.clone(),
            json!({"band":"fm","freq_khz":92000}),
        ));

        let (s1, p1) = r1.await.unwrap();
        let (s2, p2) = r2.await.unwrap();
        let (s3, p3) = r3.await.unwrap();
        let elapsed = started.elapsed();

        assert_eq!(s1, StatusCode::CONFLICT);
        assert_eq!(p1["error"], "superseded");
        assert!(p1["message"].is_string());
        assert_eq!(s2, StatusCode::CONFLICT);
        assert_eq!(p2["error"], "superseded");
        assert!(p2["message"].is_string());
        assert_eq!(s3, StatusCode::OK);
        assert_eq!(p3["band"], "fm");
        assert_eq!(p3["freq_khz"], 92000);
        assert!(
            elapsed < Duration::from_secs(2),
            "superseded DAB+ acquisition must cancel promptly instead of waiting 7s (took {elapsed:?})"
        );

        app.shutdown();
    }
}
