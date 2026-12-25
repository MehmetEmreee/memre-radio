use super::{ApiError, ApiResult};
use crate::radio::App;
use axum::{
    extract::{ConnectInfo, OriginalUri, Query, Request, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode, Uri},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::json;
use std::{net::SocketAddr, sync::Arc};

const COOKIE: &str = "memre_token";

#[derive(Deserialize)]
struct TokenQuery {
    token: Option<String>,
}

#[derive(Clone)]
pub struct Identity {
    pub local: bool,
    pub local_page: bool,
    pub bypass: bool,
    pub token: Option<String>,
}

impl Identity {
    fn from_request(app: &App, request: &Request) -> Self {
        let headers = request.headers();
        let local = request
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .is_some_and(|peer| peer.0.ip().is_loopback())
            && (host_is_local(headers) || !headers.contains_key("x-forwarded-for"));
        let uri = original_uri(request);
        let path = uri.path();
        let supplied = tokens(
            headers,
            uri,
            path.starts_with("/ws/") || path == "/api/v1/audio/stream.wav",
        );
        let state = app.lock();
        let token = supplied
            .into_iter()
            .find(|token| state.db.session(token).unwrap_or(false));
        Self {
            local,
            local_page: local && host_is_local(headers),
            bypass: local && app.bypass,
            token,
        }
    }

    pub fn valid(&self, app: &App) -> bool {
        self.bypass
            || self
                .token
                .as_ref()
                .is_some_and(|token| app.lock().db.session(token).unwrap_or(false))
    }

    fn authenticated(&self) -> bool {
        self.bypass || self.token.is_some()
    }
}

fn original_uri(request: &Request) -> &Uri {
    request
        .extensions()
        .get::<OriginalUri>()
        .map_or(request.uri(), |uri| &uri.0)
}

fn host_is_local(headers: &HeaderMap) -> bool {
    headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .and_then(|host| host.parse::<axum::http::uri::Authority>().ok())
        .is_some_and(|host| {
            host.host().eq_ignore_ascii_case("localhost")
                || matches!(host.host(), "127.0.0.1" | "[::1]")
        })
}

fn tokens(headers: &HeaderMap, uri: &Uri, allow_query: bool) -> Vec<String> {
    let mut result = Vec::new();
    for value in headers.get_all(header::COOKIE) {
        if let Ok(value) = value.to_str() {
            result.extend(value.split(';').filter_map(|cookie| {
                let (key, value) = cookie.trim().split_once('=')?;
                (key == COOKIE).then(|| value.to_owned())
            }));
        }
    }
    if let Some((scheme, token)) = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split_once(' '))
    {
        if scheme.eq_ignore_ascii_case("bearer") {
            result.push(token.to_owned());
        }
    }
    if allow_query {
        if let Ok(Query(query)) = Query::<TokenQuery>::try_from_uri(uri) {
            result.extend(query.token);
        }
    }
    result
}

fn same_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let Some(uri) = origin
        .to_str()
        .ok()
        .and_then(|origin| origin.parse::<Uri>().ok())
    else {
        return false;
    };
    if !matches!(uri.scheme_str(), Some("http" | "https")) {
        return false;
    }
    let authority = uri.authority().map(|value| value.as_str());
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok());
    host.zip(authority)
        .is_some_and(|(host, origin)| host.eq_ignore_ascii_case(origin))
}

pub async fn middleware(State(app): State<Arc<App>>, mut request: Request, next: Next) -> Response {
    let path = original_uri(&request).path();
    let method = request.method();
    if (path.starts_with("/ws/") || !method.is_safe()) && !same_origin(request.headers()) {
        return ApiError::new(
            StatusCode::FORBIDDEN,
            "invalid_origin",
            "İstek kaynağı bu sunucuyla eşleşmiyor",
        )
        .into_response();
    }
    let public = matches!(
        (method, path),
        (&Method::GET, "/api/v1/auth/status" | "/api/v1/health")
            | (&Method::POST, "/api/v1/auth/login")
    );
    let identity = Identity::from_request(&app, &request);
    if !public && !identity.authenticated() {
        return ApiError::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "PIN doğrulaması gerekiyor",
        )
        .into_response();
    }
    request.extensions_mut().insert(identity);
    next.run(request).await
}

pub async fn status(
    axum::Extension(identity): axum::Extension<Identity>,
) -> Json<serde_json::Value> {
    Json(json!({
        "authenticated": identity.authenticated(), "auth_required": !identity.bypass, "is_localhost": identity.local,
    }))
}

#[derive(Deserialize)]
pub struct Login {
    pin: String,
}

fn invalid_pin() -> ApiError {
    ApiError::new(StatusCode::UNAUTHORIZED, "invalid_pin", "PIN hatalı")
}

pub async fn login(State(app): State<Arc<App>>, Json(input): Json<Login>) -> ApiResult<Response> {
    let state = app.lock();
    if !state.db.verify_pin(&input.pin)? {
        return Err(invalid_pin());
    }
    let token = state.db.login()?;
    let cookie = format!("{COOKIE}={token}; HttpOnly; SameSite=Lax; Path=/; Max-Age=2592000");
    Ok((
        [(
            header::SET_COOKIE,
            HeaderValue::from_str(&cookie).expect("hex cookie"),
        )],
        Json(json!({ "ok": true, "token": token })),
    )
        .into_response())
}

pub async fn logout(
    State(app): State<Arc<App>>,
    axum::Extension(identity): axum::Extension<Identity>,
) -> ApiResult<Response> {
    if let Some(token) = identity.token {
        app.lock().db.logout(&token)?;
    }
    Ok((
        [(
            header::SET_COOKIE,
            "memre_token=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0",
        )],
        Json(json!({ "ok": true })),
    )
        .into_response())
}

#[derive(Deserialize)]
pub struct PinChange {
    current_pin: Option<String>,
    new_pin: String,
}

pub async fn pin(
    State(app): State<Arc<App>>,
    axum::Extension(identity): axum::Extension<Identity>,
    Json(input): Json<PinChange>,
) -> ApiResult<Json<serde_json::Value>> {
    if !(4..=8).contains(&input.new_pin.len())
        || !input.new_pin.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(ApiError::bad("Yeni PIN 4–8 rakamdan oluşmalı"));
    }
    let mut state = app.lock();
    match input.current_pin {
        Some(pin) if !state.db.verify_pin(&pin)? => return Err(invalid_pin()),
        None if !identity.local => return Err(invalid_pin()),
        _ => {}
    }
    state.db.update_pin(&input.new_pin)?;
    Ok(Json(json!({ "ok": true })))
}
