//! Normalised internal model (raw provider data) and the serialised API shapes.

use chrono::{DateTime, Utc};
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};

// ---------------------------------------------------------------------------
// Raw (provider-normalised) model
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawEvent {
    pub id: String,
    pub sport_key: String,
    pub sport_title: String,
    pub commence_time: DateTime<Utc>,
    pub home_team: String,
    pub away_team: String,
    pub books: Vec<RawBook>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawBook {
    pub key: String,
    pub title: String,
    pub last_update: DateTime<Utc>,
    pub markets: Vec<RawMarket>,
    /// Upstream deep link (includeLinks=true): event page at this book.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// Upstream book-side id (includeSids=true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sid: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct RawMarket {
    pub key: String,
    /// Upstream per-market update time (falls back to the book's).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_update: Option<DateTime<Utc>>,
    /// When we fetched this market (staleness is measured against this,
    /// i.e. against the scan time, not "now").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetched_at: Option<DateTime<Utc>>,
    pub outcomes: Vec<RawOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sid: Option<String>,
}

impl RawMarket {
    pub fn new(key: impl Into<String>, outcomes: Vec<RawOutcome>) -> Self {
        Self { key: key.into(), outcomes, ..Default::default() }
    }
}

/// `description` is the player name for props. Serialised with both
/// `description` and `player` keys (same value).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(from = "RawOutcomeDe")]
pub struct RawOutcome {
    pub name: String,
    pub price_american: i32,
    pub point: Option<f64>,
    pub description: Option<String>,
    /// Upstream betslip link for this selection (includeLinks=true).
    pub link: Option<String>,
    pub sid: Option<String>,
}

/// Accepts `description` and/or `player`.
#[derive(Deserialize)]
struct RawOutcomeDe {
    name: String,
    price_american: i32,
    #[serde(default)]
    point: Option<f64>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    player: Option<String>,
    #[serde(default)]
    link: Option<String>,
    #[serde(default)]
    sid: Option<String>,
}

impl From<RawOutcomeDe> for RawOutcome {
    fn from(d: RawOutcomeDe) -> Self {
        Self {
            name: d.name,
            price_american: d.price_american,
            point: d.point,
            description: d.description.or(d.player),
            link: d.link,
            sid: d.sid,
        }
    }
}

impl RawOutcome {
    pub fn new(name: impl Into<String>, price_american: i32, point: Option<f64>) -> Self {
        Self { name: name.into(), price_american, point, description: None, link: None, sid: None }
    }
}

impl Serialize for RawOutcome {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut m = s.serialize_map(None)?;
        m.serialize_entry("name", &self.name)?;
        m.serialize_entry("price_american", &self.price_american)?;
        m.serialize_entry("point", &self.point)?;
        m.serialize_entry("description", &self.description)?;
        m.serialize_entry("player", &self.description)?;
        if let Some(l) = &self.link {
            m.serialize_entry("link", l)?;
        }
        if let Some(sid) = &self.sid {
            m.serialize_entry("sid", sid)?;
        }
        m.end()
    }
}

// ---------------------------------------------------------------------------
// GET /api/odds  — OddsScreen
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct OddsScreen {
    pub sport: String,
    pub market: String,
    pub updated_at: DateTime<Utc>,
    pub books: Vec<String>,
    pub events: Vec<ScreenEvent>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScreenEvent {
    pub id: String,
    pub commence_time: DateTime<Utc>,
    pub live: bool,
    pub home_team: String,
    pub away_team: String,
    pub outcomes: Vec<ScreenOutcome>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScreenOutcome {
    pub name: String,
    pub consensus_point: Option<f64>,
    /// Serialised as a JSON object keyed by book, in display order.
    #[serde(serialize_with = "ser_cells")]
    pub cells: Vec<(String, Cell)>,
    pub best: Option<BestRef>,
    pub best_line: Option<BestRef>,
    pub fair_american: Option<i32>,
    pub fair_prob: Option<f64>,
    pub ev_pct: Option<f64>,
    /// Unrounded fair probability (internal; used for EV list).
    #[serde(skip)]
    pub fair_raw: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Cell {
    pub point: Option<f64>,
    pub american: i32,
    /// Rounded to 3 dp for display.
    pub decimal: f64,
    pub last_update: DateTime<Utc>,
    /// Leave-one-out EV% for this book at this cell's exact point (null when
    /// the line can't be evaluated: push line, stale, too few references).
    pub ev_pct: Option<f64>,
    /// Quote is stale (book lagged its fetch by > ODDS_STALE_SECS) or a dead
    /// pregame line on a started game: shown, but never best / arb / EV.
    pub stale: bool,
    /// Deep link (betslip > market > event > app URL) and its kind.
    pub link: Option<String>,
    pub link_kind: Option<&'static str>,
    /// Unrounded decimal price (internal).
    #[serde(skip)]
    pub decimal_raw: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BestRef {
    pub book: String,
    pub american: i32,
    pub point: Option<f64>,
}

fn ser_cells<S: Serializer>(cells: &[(String, Cell)], s: S) -> Result<S::Ok, S::Error> {
    let mut m = s.serialize_map(Some(cells.len()))?;
    for (k, v) in cells {
        m.serialize_entry(k, v)?;
    }
    m.end()
}

// ---------------------------------------------------------------------------
// GET /api/arbs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct ArbItem {
    pub event_id: String,
    pub sport: String,
    pub home_team: String,
    pub away_team: String,
    pub commence_time: DateTime<Utc>,
    pub live: bool,
    pub market: String,
    pub point: Option<f64>,
    pub profit_pct: f64,
    pub legs: Vec<ArbLeg>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ArbLeg {
    pub outcome: String,
    pub book: String,
    pub american: i32,
    pub point: Option<f64>,
    pub stake_pct: f64,
}

// ---------------------------------------------------------------------------
// GET /api/health, /api/sports, /api/books
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct Health<'a> {
    pub ok: bool,
    pub provider: &'a str,
    pub requests_remaining: Option<i64>,
    pub requests_used: Option<i64>,
    pub credits_last_hour: Option<i64>,
    pub credits_today: Option<i64>,
    pub projected_monthly: Option<i64>,
    pub cost_per_call: i64,
    pub mode: &'static str,
    /// Why paid calls are refused (mode "locked"), e.g. unreadable ledger.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locked_reason: Option<String>,
    /// Next scheduled scan (SCAN_TIMES), RFC3339 or null.
    pub next_scan: Option<DateTime<Utc>>,
    /// SCAN_TIMES (`HH:MM`, in SCAN_TZ).
    pub scan_times: Vec<String>,
    pub daily_budget: Option<i64>,
    pub monthly_budget: Option<i64>,
    pub credits_month: Option<i64>,
    pub last_scan: Option<DateTime<Utc>>,
    pub last_poll: Option<DateTime<Utc>>,
    pub sports_tracked: usize,
}

#[derive(Debug, Serialize)]
pub struct SportOut<'a> {
    pub key: &'a str,
    pub title: &'a str,
    pub group: &'a str,
    pub event_count: usize,
}

#[derive(Debug, Serialize)]
pub struct BookOut<'a> {
    pub key: &'a str,
    pub title: &'a str,
    pub sharp: bool,
    pub book_type: &'static str,
}
