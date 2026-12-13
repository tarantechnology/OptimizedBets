//! HTTP routes. Handlers never serialise: they return pre-rendered `Bytes`.

use std::convert::Infallible;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use bytes::Bytes;
use serde::Deserialize;
use tokio::sync::broadcast::{self, error::RecvError};
use tokio_stream::{Stream, StreamExt};
use tower_http::compression::CompressionLayer;
use tower_http::cors::CorsLayer;
use tower_http::services::{ServeDir, ServeFile};
use tower_http::trace::TraceLayer;

use crate::ev::{self, EvConfig};
use crate::config::Config;
use crate::provider::Provider;
use crate::refresh;
use crate::store::{Store, ALL};

/// Shared handler state. Derefs to the `Store` for the read-only handlers.
pub struct AppCtx {
    pub store: Arc<Store>,
    pub provider: Arc<Provider>,
    pub cfg: Arc<Config>,
}

impl std::ops::Deref for AppCtx {
    type Target = Store;
    fn deref(&self) -> &Store {
        &self.store
    }
}

type AppState = Arc<AppCtx>;

/// Header every `POST /api/refresh` must carry (`X-OB-Scan: 1`). A custom
/// header forces a CORS preflight, so a random web page cannot trigger a paid
/// scan with a simple cross-site form/fetch.
pub const SCAN_HEADER: &str = "x-ob-scan";

/// Explicit CORS allowlist (CORS_ORIGINS); never permissive.
fn cors(origins: &[String]) -> CorsLayer {
    let list: Vec<HeaderValue> = origins.iter().filter_map(|o| HeaderValue::from_str(o.trim_end_matches('/')).ok()).collect();
    CorsLayer::new()
        .allow_origin(list)
        .allow_methods([Method::GET, Method::POST])
        .allow_headers([header::CONTENT_TYPE, header::HeaderName::from_static(SCAN_HEADER)])
}

/// Is the request's `Origin` (if any) same-origin or in the allowlist?
fn origin_ok(headers: &HeaderMap, allowed: &[String]) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true; // non-browser client (curl, ev-scan)
    };
    let Ok(origin) = origin.to_str() else { return false };
    let origin = origin.trim_end_matches('/');
    if allowed.iter().any(|a| a.trim_end_matches('/').eq_ignore_ascii_case(origin)) {
        return true;
    }
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("");
    !host.is_empty()
        && (origin.eq_ignore_ascii_case(&format!("http://{host}")) || origin.eq_ignore_ascii_case(&format!("https://{host}")))
}

pub fn router(store: AppState, web_dist: &Path) -> Router {
    let cors_layer = cors(&store.cfg.cors_origins);
    let api = Router::new()
        .route("/api/health", get(health))
        .route("/api/sports", get(sports))
        .route("/api/books", get(books))
        .route("/api/odds", get(odds))
        .route("/api/ev", get(ev_json))
        .route("/api/ev.csv", get(ev_csv))
        .route("/api/ev.txt", get(ev_txt))
        .route("/api/raw", get(raw))
        .route("/api/slips", get(slips_json))
        .route("/api/slips.txt", get(slips_txt))
        .route("/api/arbs", get(arbs))
        .route("/api/stream", get(stream))
        .route("/api/refresh", post(refresh))
        .route("/api/refresh/estimate", get(refresh_estimate))
        .route("/api/{*rest}", get(api_not_found))
        .with_state(store);

    let index = web_dist.join("index.html");
    let app = if index.is_file() {
        let web = Router::new()
            .fallback_service(ServeDir::new(web_dist).fallback(ServeFile::new(index)))
            .layer(axum::middleware::from_fn(static_cache_headers));
        api.fallback_service(web)
    } else {
        tracing::warn!(dir = %web_dist.display(), "WEB_DIST has no index.html; serving placeholder page");
        api.fallback(no_web_build)
    };

    app.layer(CompressionLayer::new().br(true).gzip(true))
        .layer(cors_layer)
        .layer(TraceLayer::new_for_http())
}

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

/// Static UI caching: Vite-hashed `/assets/*` are immutable; everything else
/// (index.html, the SPA fallback) must be revalidated so a rebuild shows up.
async fn static_cache_headers(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let immutable = req.uri().path().starts_with("/assets/");
    let mut resp = next.run(req).await;
    let value = if immutable && resp.status().is_success() {
        HeaderValue::from_static("public, max-age=31536000, immutable")
    } else {
        HeaderValue::from_static("no-cache")
    };
    resp.headers_mut().insert(header::CACHE_CONTROL, value);
    resp
}

fn json_resp(bytes: Bytes) -> Response {
    (
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("application/json")),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
        ],
        bytes,
    )
        .into_response()
}

fn error(status: StatusCode, body: &'static [u8]) -> Response {
    (status, [(header::CONTENT_TYPE, HeaderValue::from_static("application/json"))], Bytes::from_static(body))
        .into_response()
}

fn unknown_sport() -> Response {
    error(StatusCode::NOT_FOUND, br#"{"error":"unknown sport"}"#)
}

fn unknown_market() -> Response {
    error(StatusCode::NOT_FOUND, br#"{"error":"unknown market"}"#)
}

/// Optional query string values; empty strings count as missing.
fn opt(v: &Option<String>) -> Option<&str> {
    v.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

// ---------------------------------------------------------------------------
// handlers
// ---------------------------------------------------------------------------

async fn health(State(s): State<AppState>) -> Response {
    json_resp(s.health())
}

async fn sports(State(s): State<AppState>) -> Response {
    json_resp(s.sports())
}

async fn books(State(s): State<AppState>) -> Response {
    json_resp(s.books())
}

#[derive(Deserialize)]
struct OddsQuery {
    sport: Option<String>,
    market: Option<String>,
}

async fn odds(State(s): State<AppState>, Query(q): Query<OddsQuery>) -> Response {
    let Some(sport) = opt(&q.sport) else {
        return error(StatusCode::BAD_REQUEST, br#"{"error":"missing sport"}"#);
    };
    let market = opt(&q.market).unwrap_or("h2h");
    if !s.has_sport(sport) {
        return unknown_sport();
    }
    match s.screen(sport, market) {
        Some(slot) => json_resp(slot.load()),
        None => unknown_market(),
    }
}

#[derive(Deserialize)]
struct ListQuery {
    sport: Option<String>,
}

#[derive(Deserialize)]
struct EvQuery {
    sport: Option<String>,
    min_ev: Option<String>,
    book: Option<String>,
    book_type: Option<String>,
    market: Option<String>,
}

#[derive(Clone, Copy)]
enum EvFormat {
    Json,
    Csv,
    Txt,
}

fn with_type(ct: &'static str, bytes: Bytes) -> Response {
    (
        [(header::CONTENT_TYPE, HeaderValue::from_static(ct)), (header::CACHE_CONTROL, HeaderValue::from_static("no-cache"))],
        bytes,
    )
        .into_response()
}

fn ev_response(s: &Store, q: &EvQuery, fmt: EvFormat) -> Response {
    let sport = opt(&q.sport).filter(|v| *v != ALL);
    let market = opt(&q.market);
    let book = opt(&q.book);
    let btype = opt(&q.book_type);
    let min_ev = match opt(&q.min_ev).map(str::parse::<f64>) {
        None => None,
        Some(Ok(v)) if v.is_finite() => Some(v),
        Some(_) => return error(StatusCode::BAD_REQUEST, br#"{"error":"invalid min_ev"}"#),
    };
    if sport.is_some_and(|sp| !s.has_sport(sp)) {
        return unknown_sport();
    }
    let base = s.ev_config();
    // Default view: per-scan cache (manual mode patches only the timestamps).
    let is_default = sport.is_none() && market.is_none() && book.is_none() && btype.is_none() && min_ev.is_none_or(|m| m == base.min_ev_pct);
    let body = if is_default {
        s.ev_default_body(matches!(fmt, EvFormat::Csv), matches!(fmt, EvFormat::Txt))
    } else {
        let cfg = EvConfig {
            min_ev_pct: min_ev.unwrap_or(base.min_ev_pct),
            sport: sport.map(str::to_string),
            market: market.map(str::to_string),
            book: book.map(str::to_string),
            book_type: btype.map(str::to_string),
            ..base.clone()
        };
        let r = s.ev_query(&cfg);
        match fmt {
            EvFormat::Json => Bytes::from(ev::to_json(&r)),
            EvFormat::Csv => Bytes::from(ev::to_csv(&r)),
            EvFormat::Txt => Bytes::from(ev::to_txt(&r)),
        }
    };
    match fmt {
        EvFormat::Json => json_resp(body),
        EvFormat::Csv => with_type("text/csv; charset=utf-8", body),
        EvFormat::Txt => with_type("text/plain; charset=utf-8", body),
    }
}

async fn ev_json(State(s): State<AppState>, Query(q): Query<EvQuery>) -> Response {
    ev_response(&s, &q, EvFormat::Json)
}

async fn ev_csv(State(s): State<AppState>, Query(q): Query<EvQuery>) -> Response {
    ev_response(&s, &q, EvFormat::Csv)
}

async fn ev_txt(State(s): State<AppState>, Query(q): Query<EvQuery>) -> Response {
    ev_response(&s, &q, EvFormat::Txt)
}

async fn raw(State(s): State<AppState>, Query(q): Query<ListQuery>) -> Response {
    match s.raw(opt(&q.sport).unwrap_or(ALL)) {
        Some(b) => json_resp(b),
        None => unknown_sport(),
    }
}

async fn arbs(State(s): State<AppState>, Query(q): Query<ListQuery>) -> Response {
    match s.arbs(opt(&q.sport).unwrap_or(ALL)) {
        Some(b) => json_resp(b),
        None => unknown_sport(),
    }
}

#[derive(Deserialize)]
struct SlipsQuery {
    book: Option<String>,
}

async fn slips_json(State(s): State<AppState>, Query(q): Query<SlipsQuery>) -> Response {
    json_resp(s.slips(opt(&q.book), false))
}

async fn slips_txt(State(s): State<AppState>, Query(q): Query<SlipsQuery>) -> Response {
    with_type("text/plain; charset=utf-8", s.slips(opt(&q.book), true))
}

#[derive(Deserialize)]
struct RefreshQuery {
    sport: Option<String>,
    props: Option<String>,
}

fn refresh_targets(s: &AppCtx, q: &RefreshQuery) -> Result<(Vec<String>, bool), Response> {
    let sports = match opt(&q.sport).filter(|v| *v != ALL) {
        Some(sp) if s.has_sport(sp) => vec![sp.to_string()],
        Some(_) => return Err(unknown_sport()),
        None => s.cfg.sports.clone(),
    };
    Ok((sports, matches!(opt(&q.props), Some("1" | "true" | "yes"))))
}

/// `POST /api/refresh?sport=&props=` — one budget-guarded upstream scan.
/// Requires `X-OB-Scan: 1` and a same-origin/allowlisted `Origin` (if sent).
async fn refresh(State(s): State<AppState>, headers: HeaderMap, Query(q): Query<RefreshQuery>) -> Response {
    if !origin_ok(&headers, &s.cfg.cors_origins) {
        return error(StatusCode::FORBIDDEN, br#"{"error":"origin not allowed"}"#);
    }
    if headers.get(SCAN_HEADER).and_then(|v| v.to_str().ok()).map(str::trim) != Some("1") {
        return error(StatusCode::FORBIDDEN, br#"{"error":"missing X-OB-Scan: 1 header"}"#);
    }
    let (sports, props) = match refresh_targets(&s, &q) {
        Ok(v) => v,
        Err(r) => return r,
    };
    // Run detached so a client disconnect cannot cancel a scan mid-call;
    // await the handle for the result.
    let task = Arc::clone(&s);
    let out = tokio::spawn(async move { refresh::refresh(&task.cfg, &task.provider, &task.store, &sports, props).await })
        .await
        .unwrap_or_else(|e| refresh::RefreshOutcome::failed(&s.store, format!("scan task failed: {e}")));
    json_resp(Bytes::from(serde_json::to_vec(&out).unwrap_or_default()))
}

/// `GET /api/refresh/estimate?sport=&props=` — max credits a refresh would use.
async fn refresh_estimate(State(s): State<AppState>, Query(q): Query<RefreshQuery>) -> Response {
    let (sports, props) = match refresh_targets(&s, &q) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let est = refresh::estimate(&s.cfg, &s.provider, &s.store, &sports, props).await;
    json_resp(Bytes::from(serde_json::to_vec(&est).unwrap_or_default()))
}

async fn api_not_found() -> Response {
    error(StatusCode::NOT_FOUND, br#"{"error":"not found"}"#)
}

async fn no_web_build() -> Response {
    Html(
        "<!doctype html><meta charset=utf-8><title>OptimizedBets</title>\
         <body style=\"font-family:system-ui;background:#0b0f14;color:#e6edf3;padding:3rem\">\
         <h1>OptimizedBets API is running</h1>\
         <p>The web UI has not been built. Run <code>cd web &amp;&amp; npm install &amp;&amp; npm run build</code> \
         (or set <code>WEB_DIST</code>), then restart the server.</p>\
         <p>API: <a style=color:#58a6ff href=/api/health>/api/health</a></p></body>",
    )
    .into_response()
}

// ---------------------------------------------------------------------------
// SSE
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct StreamQuery {
    sport: Option<String>,
    market: Option<String>,
    ev: Option<String>,
    arbs: Option<String>,
    slips: Option<String>,
}

type EventStream = Pin<Box<dyn Stream<Item = Result<Event, Infallible>> + Send>>;

fn sse_event(name: &'static str, b: &Bytes) -> Result<Event, Infallible> {
    // Payloads are compact serde_json output: valid UTF-8, no raw newlines.
    Ok(Event::default().event(name).data(std::str::from_utf8(b).unwrap_or("null")))
}

/// Initial snapshot, then every broadcast; on lag, resend the latest snapshot.
fn channel_stream<F>(name: &'static str, mut rx: broadcast::Receiver<Bytes>, latest: F) -> EventStream
where
    F: Fn() -> Bytes + Send + 'static,
{
    Box::pin(async_stream::stream! {
        yield sse_event(name, &latest());
        loop {
            match rx.recv().await {
                Ok(b) => yield sse_event(name, &b),
                Err(RecvError::Lagged(_)) => yield sse_event(name, &latest()),
                Err(RecvError::Closed) => break,
            }
        }
    })
}

async fn stream(State(s): State<AppState>, Query(q): Query<StreamQuery>) -> Response {
    let want_ev = matches!(opt(&q.ev), Some("1" | "true" | "yes"));
    let want_arbs = matches!(opt(&q.arbs), Some("1" | "true" | "yes"));
    let want_slips = matches!(opt(&q.slips), Some("1" | "true" | "yes"));
    let mut streams: Vec<EventStream> = Vec::new();

    if let Some(sport) = opt(&q.sport) {
        let market = opt(&q.market).unwrap_or("h2h").to_string();
        if !s.has_sport(sport) {
            return unknown_sport();
        }
        let Some(slot) = s.screen(sport, &market) else { return unknown_market() };
        let rx = slot.tx.subscribe();
        let (st, sport) = (Arc::clone(&s), sport.to_string());
        streams.push(channel_stream("odds", rx, move || {
            st.screen(&sport, &market).map(|sl| sl.load()).unwrap_or_default()
        }));
    }
    if want_ev {
        let st = Arc::clone(&s);
        streams.push(channel_stream("ev", s.ev_tx.subscribe(), move || st.ev_default().json.clone()));
    }

    if want_arbs {
        let st = Arc::clone(&s);
        streams.push(channel_stream("arbs", s.arbs_tx.subscribe(), move || st.arbs(ALL).unwrap_or_default()));
    }

    if want_slips {
        let st = Arc::clone(&s);
        streams.push(channel_stream("slips", s.slips_tx.subscribe(), move || st.slips_default()));
    }

    let Some(mut merged) = streams.pop() else {
        return error(StatusCode::BAD_REQUEST, br#"{"error":"specify sport (and market), ev=1, arbs=1 or slips=1"}"#);
    };
    while let Some(next) = streams.pop() {
        merged = Box::pin(merged.merge(next));
    }

    let mut resp = Sse::new(merged)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)).text("keep-alive"))
        .into_response();
    // disable proxy buffering (nginx) so updates arrive immediately
    resp.headers_mut().insert("x-accel-buffering", HeaderValue::from_static("no"));
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(pairs: &[(header::HeaderName, &str)]) -> HeaderMap {
        let mut m = HeaderMap::new();
        for (k, v) in pairs {
            m.insert(k.clone(), HeaderValue::from_str(v).unwrap());
        }
        m
    }

    #[test]
    fn refresh_origin_check() {
        let allowed = vec!["http://localhost:5173".to_string()];
        assert!(origin_ok(&h(&[]), &allowed), "no Origin (curl / ev-scan)");
        assert!(origin_ok(&h(&[(header::ORIGIN, "http://localhost:5173")]), &allowed));
        assert!(origin_ok(&h(&[(header::ORIGIN, "http://127.0.0.1:8080"), (header::HOST, "127.0.0.1:8080")]), &allowed));
        assert!(!origin_ok(&h(&[(header::ORIGIN, "https://evil.example"), (header::HOST, "127.0.0.1:8080")]), &allowed));
    }
}
