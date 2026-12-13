//! The Odds API v4 provider (https://the-odds-api.com).

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use reqwest::header::HeaderMap;
use reqwest::StatusCode;
use serde::Deserialize;

use super::{OddsProvider, PropMap, ProviderError, Quota};
use crate::config::Config;
use crate::model::{RawBook, RawEvent, RawMarket, RawOutcome};

pub struct TheOddsApi {
    client: reqwest::Client,
    base: String,
    key: String,
    /// `regions=...` or `bookmakers=...` query pair.
    scope: (&'static str, String),
    markets: String,
    /// sport -> comma-joined prop markets
    prop_markets: HashMap<String, String>,
    quota: Arc<Quota>,
    /// Region units per call (regions, or ceil(bookmakers/10)).
    units: i64,
    market_count: i64,
    prop_counts: HashMap<String, i64>,
}

#[derive(Debug, Deserialize)]
struct ApiEventStub {
    id: String,
    commence_time: DateTime<Utc>,
}

/// One entry of `GET /v4/sports`.
#[derive(Debug, Clone, Deserialize)]
pub struct ApiSport {
    pub key: String,
    pub group: String,
    pub title: String,
}

#[derive(Debug, Deserialize)]
struct ApiEvent {
    id: String,
    sport_key: String,
    #[serde(default)]
    sport_title: Option<String>,
    commence_time: DateTime<Utc>,
    #[serde(default)]
    home_team: Option<String>,
    #[serde(default)]
    away_team: Option<String>,
    #[serde(default)]
    bookmakers: Vec<ApiBook>,
}

#[derive(Debug, Deserialize)]
struct ApiBook {
    key: String,
    title: String,
    /// Absent on some books in live per-event (props) responses.
    #[serde(default)]
    last_update: Option<DateTime<Utc>>,
    #[serde(default)]
    markets: Vec<ApiMarket>,
    #[serde(default)]
    link: Option<String>,
    #[serde(default)]
    sid: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ApiMarket {
    key: String,
    #[serde(default)]
    last_update: Option<DateTime<Utc>>,
    #[serde(default)]
    outcomes: Vec<ApiOutcome>,
    #[serde(default)]
    link: Option<String>,
    #[serde(default)]
    sid: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ApiOutcome {
    name: String,
    price: f64,
    #[serde(default)]
    point: Option<f64>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    link: Option<String>,
    #[serde(default)]
    sid: Option<String>,
}

/// Parse a `/v4/sports/{sport}/odds` response body into `RawEvent`s.
/// Events without home/away teams (outrights) are skipped.
/// Bookmaker keys we parse; anything else is logged once per fetch (debug) so
/// the real includeLinks/includeSids field names can be confirmed.
const KNOWN_BOOK_KEYS: &[&str] = &["key", "title", "last_update", "markets", "link", "sid"];

fn log_unknown_book_keys(first_book: Option<&serde_json::Value>, what: &str) {
    let Some(obj) = first_book.and_then(|b| b.as_object()) else { return };
    let unknown: Vec<&str> = obj.keys().map(String::as_str).filter(|k| !KNOWN_BOOK_KEYS.contains(k)).collect();
    let all: Vec<&str> = obj.keys().map(String::as_str).collect();
    tracing::debug!(%what, ?unknown, keys = ?all, "first bookmaker object keys");
    if let Some(m) = obj.get("markets").and_then(|m| m.as_array()).and_then(|a| a.first()).and_then(|m| m.as_object()) {
        let keys: Vec<&str> = m.keys().map(String::as_str).collect();
        let okeys: Vec<&str> = m
            .get("outcomes")
            .and_then(|o| o.as_array())
            .and_then(|a| a.first())
            .and_then(|o| o.as_object())
            .map(|o| o.keys().map(String::as_str).collect())
            .unwrap_or_default();
        tracing::debug!(%what, market_keys = ?keys, outcome_keys = ?okeys, "first market/outcome keys");
    }
}

pub fn parse_odds_json(body: &[u8]) -> Result<Vec<RawEvent>, serde_json::Error> {
    if tracing::enabled!(tracing::Level::DEBUG) {
        if let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) {
            let first = v.as_array().into_iter().flatten().filter_map(|e| e.get("bookmakers")?.as_array()?.first()).next();
            log_unknown_book_keys(first, "odds");
        }
    }
    let events: Vec<ApiEvent> = serde_json::from_slice(body)?;
    Ok(events
        .into_iter()
        .filter_map(|e| {
            let (home_team, away_team) = (e.home_team?, e.away_team?);
            Some(RawEvent {
                id: e.id,
                sport_title: e.sport_title.unwrap_or_else(|| e.sport_key.clone()),
                sport_key: e.sport_key,
                commence_time: e.commence_time,
                home_team,
                away_team,
                books: convert_books(e.bookmakers),
            })
        })
        .collect())
}

fn convert_books(books: Vec<ApiBook>) -> Vec<RawBook> {
    books
        .into_iter()
        .map(|b| RawBook {
            // Fall back to the newest market timestamp, then to "now" (fetch time).
            last_update: b
                .last_update
                .or_else(|| b.markets.iter().filter_map(|m| m.last_update).max())
                .unwrap_or_else(Utc::now),
            key: b.key,
            title: b.title,
            link: b.link,
            sid: b.sid,
            markets: b
                .markets
                .into_iter()
                .map(|m| RawMarket {
                    key: m.key,
                    last_update: m.last_update,
                    fetched_at: None,
                    link: m.link,
                    sid: m.sid,
                    outcomes: m
                        .outcomes
                        .into_iter()
                        .map(|o| RawOutcome {
                            name: o.name,
                            price_american: o.price.round() as i32,
                            point: o.point,
                            description: o.description,
                            link: o.link,
                            sid: o.sid,
                        })
                        .collect(),
                })
                .collect(),
        })
        .collect()
}

/// Parse a per-event `/v4/sports/{sport}/events/{id}/odds` body (props) into
/// its bookmakers.
pub fn parse_event_odds_json(body: &[u8]) -> Result<Vec<RawBook>, serde_json::Error> {
    if tracing::enabled!(tracing::Level::DEBUG) {
        if let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) {
            log_unknown_book_keys(v.get("bookmakers").and_then(|b| b.as_array()).and_then(|a| a.first()), "event odds");
        }
    }
    let e: ApiEvent = serde_json::from_slice(body)?;
    Ok(convert_books(e.bookmakers))
}

fn header_i64(h: &HeaderMap, name: &str) -> Option<i64> {
    let v = h.get(name)?.to_str().ok()?.trim();
    // the API sometimes reports fractional values
    v.parse::<i64>().ok().or_else(|| v.parse::<f64>().ok().map(|f| f as i64))
}

impl TheOddsApi {
    pub fn new(cfg: &Config, quota: Arc<Quota>) -> anyhow::Result<Self> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .connect_timeout(Duration::from_secs(5))
            .gzip(true)
            .user_agent(concat!("optimizedbets/", env!("CARGO_PKG_VERSION")))
            .build()?;
        let scope = match &cfg.bookmakers {
            Some(b) => ("bookmakers", b.clone()),
            None => ("regions", cfg.regions.clone()),
        };
        Ok(Self {
            client,
            base: cfg.odds_api_base.clone(),
            key: cfg.odds_api_key.clone(),
            scope,
            markets: cfg.markets.join(","),
            prop_markets: cfg.sport_prop_markets.iter().map(|(k, v)| (k.clone(), v.join(","))).collect(),
            quota,
            units: cfg.region_units() as i64,
            market_count: cfg.markets.len() as i64,
            prop_counts: cfg.sport_prop_markets.iter().map(|(k, v)| (k.clone(), v.len() as i64)).collect(),
        })
    }

    /// `GET /v4/sports` (free; no quota cost).
    pub async fn fetch_sports(&self) -> Result<Vec<ApiSport>, ProviderError> {
        let url = format!("{}/v4/sports", self.base);
        let resp = self.client.get(url).query(&[("apiKey", self.key.as_str()), ("all", "true")]).send().await?;
        let body = Self::check(resp, &self.quota).await?;
        Ok(serde_json::from_slice(&body)?)
    }

    async fn check(resp: reqwest::Response, quota: &Quota) -> Result<bytes::Bytes, ProviderError> {
        let status = resp.status();
        quota.set(header_i64(resp.headers(), "x-requests-remaining"), header_i64(resp.headers(), "x-requests-used"));
        match status {
            s if s.is_success() => Ok(resp.bytes().await?),
            StatusCode::UNAUTHORIZED => Err(ProviderError::Unauthorized),
            StatusCode::TOO_MANY_REQUESTS => Err(ProviderError::RateLimited),
            s if s.is_server_error() => Err(ProviderError::Server(s.as_u16())),
            s => {
                let mut body = resp.text().await.unwrap_or_default();
                body.truncate(300);
                Err(ProviderError::Http { status: s.as_u16(), body })
            }
        }
    }

    /// Send a PAID request: the budget guard reserves its maximum cost first
    /// (refusing without sending if it could exceed a budget or the upstream
    /// remaining quota), then settles with `x-requests-last`.
    async fn paid(&self, req: reqwest::RequestBuilder, max_cost: i64) -> Result<bytes::Bytes, ProviderError> {
        let r = self.quota.reserve(max_cost)?;
        match req.send().await {
            Err(e) => {
                r.settle(None); // unknown: assume the worst
                Err(e.into())
            }
            Ok(resp) => {
                let last = header_i64(resp.headers(), "x-requests-last");
                let ok = resp.status().is_success();
                r.settle(last.or(if ok { None } else { Some(0) }));
                Self::check(resp, &self.quota).await
            }
        }
    }

    /// Max credits of one game-odds call.
    pub fn odds_cost(&self) -> i64 {
        self.market_count * self.units
    }

    /// Max credits of one per-event props call for `sport`.
    pub fn props_cost(&self, sport: &str) -> i64 {
        self.prop_counts.get(sport).copied().unwrap_or(0) * self.units
    }

    async fn fetch_odds(&self, sport: &str) -> Result<Vec<RawEvent>, ProviderError> {
        let url = format!("{}/v4/sports/{}/odds", self.base, sport);
        let req = self
            .client
            .get(url)
            .query(&[
                ("apiKey", self.key.as_str()),
                (self.scope.0, self.scope.1.as_str()),
                ("markets", self.markets.as_str()),
                ("oddsFormat", "american"),
                ("dateFormat", "iso"),
                ("includeLinks", "true"),
                ("includeSids", "true"),
            ]);
        let body = self.paid(req, self.odds_cost()).await?;
        Ok(parse_odds_json(&body)?)
    }
}

impl TheOddsApi {
    /// Player props for one event (cost = prop markets x regions).
    async fn fetch_event_props(&self, sport: &str, event_id: &str) -> Result<Vec<RawBook>, ProviderError> {
        let url = format!("{}/v4/sports/{}/events/{}/odds", self.base, sport, event_id);
        let req = self
            .client
            .get(url)
            .query(&[
                ("apiKey", self.key.as_str()),
                (self.scope.0, self.scope.1.as_str()),
                ("markets", self.prop_markets.get(sport).map(String::as_str).unwrap_or_default()),
                ("oddsFormat", "american"),
                ("dateFormat", "iso"),
                ("includeLinks", "true"),
                ("includeSids", "true"),
            ]);
        let body = self.paid(req, self.props_cost(sport)).await?;
        Ok(parse_event_odds_json(&body)?)
    }

    /// `GET /v4/sports/{sport}/events` (free).
    async fn list_events_free(&self, sport: &str) -> Result<Vec<(String, DateTime<Utc>)>, ProviderError> {
        let url = format!("{}/v4/sports/{}/events", self.base, sport);
        let resp = self.client.get(url).query(&[("apiKey", self.key.as_str()), ("dateFormat", "iso")]).send().await?;
        let body = Self::check(resp, &self.quota).await?;
        let v: Vec<ApiEventStub> = serde_json::from_slice(&body)?;
        Ok(v.into_iter().map(|e| (e.id, e.commence_time)).collect())
    }

    async fn fetch_props_all(&self, sport: &str, event_ids: &[String]) -> Result<PropMap, ProviderError> {
        let mut out = PropMap::new();
        if self.prop_markets.get(sport).is_none_or(|m| m.is_empty()) {
            return Ok(out);
        }
        for id in event_ids {
            match self.fetch_event_props(sport, id).await {
                Ok(books) => {
                    out.insert(id.clone(), books);
                }
                Err(e @ (ProviderError::Unauthorized | ProviderError::RateLimited | ProviderError::Budget(_))) => {
                    if out.is_empty() {
                        return Err(e);
                    }
                    tracing::warn!(%sport, error = %e, "props: stopping early, keeping partial results");
                    break;
                }
                Err(e) => tracing::warn!(%sport, event_id = %id, error = %e, "props fetch failed for event"),
            }
        }
        Ok(out)
    }
}

impl OddsProvider for TheOddsApi {
    fn fetch<'a>(&'a self, sport: &'a str) -> impl Future<Output = Result<Vec<RawEvent>, ProviderError>> + Send + 'a {
        self.fetch_odds(sport)
    }

    fn list_events<'a>(
        &'a self,
        sport: &'a str,
    ) -> impl Future<Output = Result<Vec<(String, DateTime<Utc>)>, ProviderError>> + Send + 'a {
        self.list_events_free(sport)
    }

    fn fetch_props<'a>(
        &'a self,
        sport: &'a str,
        event_ids: &'a [String],
    ) -> impl Future<Output = Result<PropMap, ProviderError>> + Send + 'a {
        self.fetch_props_all(sport, event_ids)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = r#"[
      {
        "id": "e912304de2b2ce35b473ce2ecd3d1502",
        "sport_key": "basketball_nba",
        "sport_title": "NBA",
        "commence_time": "2026-12-14T00:10:00Z",
        "home_team": "Los Angeles Lakers",
        "away_team": "Boston Celtics",
        "bookmakers": [
          {
            "key": "draftkings",
            "title": "DraftKings",
            "last_update": "2026-12-13T19:58:12Z",
            "markets": [
              {
                "key": "h2h",
                "last_update": "2026-12-13T19:58:12Z",
                "outcomes": [
                  { "name": "Boston Celtics", "price": -160 },
                  { "name": "Los Angeles Lakers", "price": 135 }
                ]
              },
              {
                "key": "spreads",
                "last_update": "2026-12-13T19:58:12Z",
                "outcomes": [
                  { "name": "Boston Celtics", "price": -110, "point": -3.5 },
                  { "name": "Los Angeles Lakers", "price": -110, "point": 3.5 }
                ]
              },
              {
                "key": "totals",
                "last_update": "2026-12-13T19:58:12Z",
                "outcomes": [
                  { "name": "Over", "price": -108, "point": 228.5 },
                  { "name": "Under", "price": -112, "point": 228.5 }
                ]
              }
            ]
          },
          {
            "key": "williamhill_us",
            "title": "Caesars",
            "last_update": "2026-12-13T19:57:40Z",
            "markets": [
              {
                "key": "spreads",
                "last_update": "2026-12-13T19:57:40Z",
                "outcomes": [
                  { "name": "Boston Celtics", "price": -102, "point": -4.0 },
                  { "name": "Los Angeles Lakers", "price": -118, "point": 4.0 }
                ]
              }
            ]
          }
        ]
      },
      {
        "id": "outright-no-teams",
        "sport_key": "basketball_nba",
        "sport_title": "NBA",
        "commence_time": "2027-06-01T00:00:00Z",
        "home_team": null,
        "away_team": null,
        "bookmakers": []
      }
    ]"#;

    #[test]
    fn parses_sample_response() {
        let events = parse_odds_json(FIXTURE.as_bytes()).unwrap();
        assert_eq!(events.len(), 1);
        let e = &events[0];
        assert_eq!(e.id, "e912304de2b2ce35b473ce2ecd3d1502");
        assert_eq!(e.home_team, "Los Angeles Lakers");
        assert_eq!(e.away_team, "Boston Celtics");
        assert_eq!(e.commence_time.to_rfc3339(), "2026-12-14T00:10:00+00:00");
        assert_eq!(e.books.len(), 2);
        let dk = &e.books[0];
        assert_eq!(dk.key, "draftkings");
        assert_eq!(dk.markets.len(), 3);
        assert_eq!(dk.markets[0].outcomes[0], RawOutcome::new("Boston Celtics", -160, None));
        assert_eq!(dk.markets[1].outcomes[1].point, Some(3.5));
        assert_eq!(dk.markets[2].outcomes[0].name, "Over");
        let cz = &e.books[1];
        assert_eq!(cz.title, "Caesars");
        assert_eq!(cz.markets[0].outcomes[0].price_american, -102);
        assert_eq!(cz.markets[0].outcomes[0].point, Some(-4.0));
    }

    #[test]
    fn parses_event_props() {
        let body = r#"{"id":"e1","sport_key":"basketball_nba","sport_title":"NBA","commence_time":"2026-12-14T00:10:00Z",
          "home_team":"Los Angeles Lakers","away_team":"Boston Celtics","bookmakers":[{"key":"underdog","title":"Underdog",
          "last_update":"2026-12-13T19:58:12Z","markets":[{"key":"player_points","last_update":"2026-12-13T19:58:10Z",
          "outcomes":[{"name":"Over","description":"LeBron James","price":-137,"point":25.5},
                      {"name":"Under","description":"LeBron James","price":-137,"point":25.5}]}]}]}"#;
        let books = parse_event_odds_json(body.as_bytes()).unwrap();
        assert_eq!(books[0].key, "underdog");
        let m = &books[0].markets[0];
        assert_eq!(m.key, "player_points");
        assert!(m.last_update.is_some());
        assert_eq!(m.outcomes[0].description.as_deref(), Some("LeBron James"));
        assert_eq!(m.outcomes[1].point, Some(25.5));
        let json = serde_json::to_value(&m.outcomes[0]).unwrap();
        assert_eq!(json["player"], "LeBron James");
        assert_eq!(json["description"], "LeBron James");
    }

    #[test]
    fn parses_books_without_last_update() {
        // Live per-event responses omit book-level last_update for some books.
        let body = br#"{"id":"e1","sport_key":"basketball_nba","commence_time":"2026-12-14T00:10:00Z",
          "home_team":"A","away_team":"B","bookmakers":[
          {"key":"underdog","title":"Underdog","markets":[{"key":"player_points","last_update":"2026-12-13T21:00:00Z",
            "outcomes":[{"name":"Over","description":"X Y","price":-137,"point":20.5},{"name":"Under","description":"X Y","price":-137,"point":20.5}]}]},
          {"key":"prizepicks","title":"PrizePicks","markets":[{"key":"player_points",
            "outcomes":[{"name":"Over","description":"X Y","price":-119,"point":20.5}]}]}]}"#;
        let books = parse_event_odds_json(body).expect("parses");
        assert_eq!(books.len(), 2);
        assert_eq!(books[0].last_update.to_rfc3339(), "2026-12-13T21:00:00+00:00");
    }

    #[test]
    fn parses_links_and_sids_tolerantly() {
        let body = br#"{"id":"e1","sport_key":"basketball_nba","commence_time":"2026-12-14T00:10:00Z",
          "home_team":"A","away_team":"B","bookmakers":[
          {"key":"fanduel","title":"FanDuel","link":"https://fd/{state}/e1","sid":"fd-e1","future_field":{"x":1},
           "markets":[{"key":"player_points","link":"https://fd/m","sid":"m1","unknown":true,
            "outcomes":[{"name":"Over","description":"X Y","price":-110,"point":20.5,"link":"https://fd/slip","sid":"o1","bet_limit":50}]}]}]}"#;
        let books = parse_event_odds_json(body).expect("unknown fields tolerated");
        let b = &books[0];
        assert_eq!((b.link.as_deref(), b.sid.as_deref()), (Some("https://fd/{state}/e1"), Some("fd-e1")));
        assert_eq!(b.markets[0].link.as_deref(), Some("https://fd/m"));
        assert_eq!(b.markets[0].outcomes[0].link.as_deref(), Some("https://fd/slip"));
        assert_eq!(b.markets[0].outcomes[0].sid.as_deref(), Some("o1"));
    }

    /// A call whose max cost exceeds the remaining budget/quota is never sent:
    /// a local listener sees zero connection attempts. (Never hits the real API.)
    #[tokio::test]
    async fn budget_guard_blocks_before_sending() {
        use crate::provider::Budget;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let mut cfg = Config::from_env().unwrap();
        cfg.odds_api_base = format!("http://{addr}");
        cfg.odds_api_key = "test-key-not-real".into();
        cfg.bookmakers = None;
        cfg.regions = "us".into();
        cfg.markets = vec!["h2h".into(), "spreads".into(), "totals".into()];

        // daily budget 2 < max cost 3
        let quota = Arc::new(Quota::new(Budget { daily: Some(2), monthly: None }, Vec::new()));
        let api = TheOddsApi::new(&cfg, Arc::clone(&quota)).unwrap();
        assert_eq!(api.odds_cost(), 3);
        let err = api.fetch_odds("basketball_nba").await.unwrap_err();
        assert!(matches!(err, ProviderError::Budget(_)), "{err:?}");

        // upstream x-requests-remaining below the max cost
        let quota = Arc::new(Quota::new(Budget::default(), Vec::new()));
        quota.set(Some(2), Some(498));
        let api = TheOddsApi::new(&cfg, Arc::clone(&quota)).unwrap();
        let err = api.fetch_odds("basketball_nba").await.unwrap_err();
        assert!(matches!(err, ProviderError::Budget(_)), "{err:?}");

        assert!(listener.accept().is_err(), "no request may reach upstream");
        assert_eq!(quota.credits().today, 0);
    }

    #[test]
    fn parses_sports_list() {
        let body = r#"[{"key":"basketball_nba","group":"Basketball","title":"NBA","description":"US Basketball","active":true,"has_outrights":false}]"#;
        let v: Vec<ApiSport> = serde_json::from_str(body).unwrap();
        assert_eq!(v[0].title, "NBA");
        assert_eq!(v[0].group, "Basketball");
    }
}
