//! Pre-rendered response cache. Every payload served over HTTP/SSE is built
//! here once per poll and stored as `Bytes`; handlers only clone them.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use arc_swap::ArcSwap;
use bytes::{BufMut, Bytes, BytesMut};
use chrono::{DateTime, Utc};
use serde::Serialize;
use tokio::sync::broadcast;

use crate::catalog::{book_type, builtin_book_title, BookOrder, SportInfo};
use crate::config::Config;
use crate::ev::{self, EvConfig, EvOpportunity, EvReport};
use crate::model::{BookOut, Health, OddsScreen, RawBook, RawEvent, SportOut};
use crate::provider::{PropMap, Quota};
use crate::slipsvc;
use crate::snapshot::{self, Snapshot, SportSnap};
use crate::screen::{self, ScreenCtx};

const BROADCAST_CAPACITY: usize = 16;

/// Key used for the cross-sport EV / arb lists.
pub const ALL: &str = "all";

fn to_bytes<T: Serialize + ?Sized>(v: &T) -> Bytes {
    // Serialising our own plain structs cannot fail.
    Bytes::from(serde_json::to_vec(v).expect("serialisable"))
}

/// Join already-serialised JSON values into a JSON array.
fn json_array<'a>(items: impl Iterator<Item = &'a Bytes>) -> Bytes {
    let mut buf = BytesMut::with_capacity(4096);
    buf.put_u8(b'[');
    for (i, b) in items.enumerate() {
        if i > 0 {
            buf.put_u8(b',');
        }
        buf.extend_from_slice(b);
    }
    buf.put_u8(b']');
    buf.freeze()
}

/// One pre-rendered `(sport, market)` screen + its SSE fan-out.
pub struct Slot {
    bytes: ArcSwap<Bytes>,
    pub tx: broadcast::Sender<Bytes>,
}

impl Slot {
    fn new(initial: Bytes) -> Self {
        Self { bytes: ArcSwap::from_pointee(initial), tx: broadcast::channel(BROADCAST_CAPACITY).0 }
    }
    pub fn load(&self) -> Bytes {
        (**self.bytes.load()).clone()
    }
    fn publish(&self, b: Bytes) {
        self.bytes.store(Arc::new(b.clone()));
        let _ = self.tx.send(b); // Err just means no subscribers
    }
}

/// Stamp every market with its fetch time (staleness reference).
fn stamp<'a>(books: impl Iterator<Item = &'a mut RawBook>, now: DateTime<Utc>) {
    for b in books {
        for m in &mut b.markets {
            m.fetched_at.get_or_insert(now);
        }
    }
}

/// Merge prop books into the game events (same book key -> markets appended).
fn merge(main: &[RawEvent], props: &PropMap) -> Vec<RawEvent> {
    main.iter()
        .map(|e| {
            let mut e = e.clone();
            if let Some(pbooks) = props.get(&e.id) {
                for pb in pbooks {
                    // Prop markets keep their own fetched_at, and carry their
                    // own last_update so the game book's timestamp is not
                    // bumped (odds_timestamp stays honest per row).
                    let markets = pb.markets.iter().cloned().map(|mut m| {
                        m.last_update.get_or_insert(pb.last_update);
                        m
                    });
                    match e.books.iter_mut().find(|b| b.key == pb.key) {
                        Some(b) => {
                            for m in &mut b.markets {
                                m.last_update.get_or_insert(b.last_update);
                            }
                            b.markets.extend(markets);
                        }
                        None => {
                            let mut nb = pb.clone();
                            nb.markets = markets.collect();
                            e.books.push(nb);
                        }
                    }
                }
            }
            e
        })
        .collect()
}

/// Pre-rendered `/api/slips` payloads.
pub struct SlipsCache {
    pub report: slipsvc::SlipsReport,
    pub json: Bytes,
    pub txt: Bytes,
}

impl SlipsCache {
    fn new(report: slipsvc::SlipsReport) -> Self {
        Self { json: to_bytes(&report), txt: Bytes::from(slipsvc::to_txt(&report)), report }
    }
}

/// Pre-rendered default `/api/ev` payloads.
pub struct EvRendered {
    pub json: Bytes,
    pub csv: Bytes,
    pub txt: Bytes,
}

impl EvRendered {
    fn new(r: &EvReport) -> Self {
        Self { json: Bytes::from(ev::to_json(r)), csv: Bytes::from(ev::to_csv(r)), txt: Bytes::from(ev::to_txt(r)) }
    }
}

/// Re-stamp a cached JSON report whose first two keys are `generated_at`
/// (string) and `scan_age_secs` (number/null) without re-serialising it:
/// only those two values change, the rest of the bytes are shared.
pub fn restamp_json(b: &Bytes, now: DateTime<Utc>, scan_age: Option<i64>) -> Bytes {
    let commas: Vec<usize> = b.iter().enumerate().filter(|(_, c)| **c == b',').map(|(i, _)| i).take(2).collect();
    let head_ok = b.starts_with(br#"{"generated_at":""#);
    let tail = match (head_ok, commas.as_slice()) {
        (true, [_, second]) if b[..*second].windows(16).any(|w| w == br#""scan_age_secs":"#) => b.slice(*second..),
        _ => return b.clone(),
    };
    let head = format!(
        r#"{{"generated_at":{},"scan_age_secs":{}"#,
        serde_json::to_string(&now).unwrap_or_default(),
        scan_age.map_or("null".to_string(), |a| a.to_string())
    );
    let mut out = BytesMut::with_capacity(head.len() + tail.len());
    out.extend_from_slice(head.as_bytes());
    out.extend_from_slice(&tail);
    out.freeze()
}

/// Re-stamp the `generated_at=...` token on the first line of a cached text report.
pub fn restamp_txt(b: &Bytes, now: DateTime<Utc>) -> Bytes {
    let nl = b.iter().position(|c| *c == b'\n').unwrap_or(b.len());
    let first = String::from_utf8_lossy(&b[..nl]);
    let Some(i) = first.find("generated_at=") else { return b.clone() };
    let start = i + "generated_at=".len();
    let end = first[start..].find(char::is_whitespace).map_or(first.len(), |e| start + e);
    let head = format!("{}{}{}", &first[..start], now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true), &first[end..]);
    let mut out = BytesMut::with_capacity(b.len() + 8);
    out.extend_from_slice(head.as_bytes());
    out.extend_from_slice(&b[nl..]);
    out.freeze()
}

#[derive(Serialize)]
struct RawOut<'a> {
    generated_at: DateTime<Utc>,
    events: Vec<&'a RawEvent>,
}

fn arb_bytes(mut items: Vec<(f64, Bytes)>) -> (Bytes, Vec<(f64, Bytes)>) {
    items.sort_by(|a, b| b.0.total_cmp(&a.0));
    (json_array(items.iter().map(|(_, b)| b)), items)
}

#[derive(Default)]
struct SportDerived {
    /// Latest game-market poll.
    main: Arc<Vec<RawEvent>>,
    /// Latest props poll (event id -> books with prop markets).
    props: Arc<PropMap>,
    /// `main` with `props` merged in (what screens/EV/raw are built from).
    raw: Arc<Vec<RawEvent>>,
    ev: Vec<EvOpportunity>,
    arbs: Vec<(f64, Bytes)>,
    event_count: usize,
    books: Vec<(String, String)>,
    last_poll: Option<DateTime<Utc>>,
}

pub struct Store {
    provider: &'static str,
    quota: Arc<Quota>,
    sports: Vec<String>,
    sport_info: HashMap<String, SportInfo>,
    markets: Vec<String>,
    prop_markets: HashMap<String, Vec<String>>,
    sharp: HashSet<String>,
    order: BookOrder,
    ev_cfg: EvConfig,
    slip_rules: Vec<slips::SlipRule>,
    slip_cfg: slips::SlipConfig,
    slips: ArcSwap<SlipsCache>,
    pub slips_tx: broadcast::Sender<Bytes>,

    screens: HashMap<String, HashMap<String, Slot>>,
    ev: ArcSwap<EvRendered>,
    raw: HashMap<String, ArcSwap<Bytes>>,
    arbs: HashMap<String, ArcSwap<Bytes>>,
    pub ev_tx: broadcast::Sender<Bytes>,
    pub arbs_tx: broadcast::Sender<Bytes>,
    cost_per_call: i64,
    manual: bool,
    snapshot_path: std::path::PathBuf,
    persist_lock: Arc<Mutex<()>>,
    /// Single-flight flag for manual scans (`refresh::refresh`).
    pub scan_busy: std::sync::atomic::AtomicBool,
    /// Scheduled scans (SCAN_TIMES) and the next fire time, for /api/health.
    scan_times: Vec<String>,
    next_scan: Mutex<Option<DateTime<Utc>>>,
    health: ArcSwap<Bytes>,
    sports_bytes: ArcSwap<Bytes>,
    books_bytes: ArcSwap<Bytes>,

    derived: Mutex<HashMap<String, SportDerived>>,
    /// Serialises rebuilds per sport (game poll vs props poll).
    rebuild_locks: HashMap<String, Mutex<()>>,
}

impl Store {
    pub fn new(cfg: &Config, provider: &'static str, quota: Arc<Quota>, sport_info: HashMap<String, SportInfo>) -> Self {
        let now = Utc::now();
        let mut screens = HashMap::new();
        for s in &cfg.sports {
            let mut per = HashMap::new();
            let props_slot = (!cfg.prop_markets_for(s).is_empty()).then(|| screen::PROPS.to_string());
            for m in cfg.markets.iter().cloned().chain(props_slot) {
                let empty = OddsScreen {
                    sport: s.clone(),
                    market: m.clone(),
                    updated_at: now,

                    books: Vec::new(),
                    events: Vec::new(),
                };
                per.insert(m.clone(), Slot::new(to_bytes(&empty)));
            }
            screens.insert(s.clone(), per);
        }
        let keys = std::iter::once(ALL.to_string()).chain(cfg.sports.iter().cloned());
        let ev_cfg = cfg.ev_config();
        let ev = ArcSwap::from_pointee(EvRendered::new(&ev::report(&ev_cfg, now, Vec::new())));
        let empty_raw = to_bytes(&RawOut { generated_at: now, events: Vec::new() });
        let raw = keys.clone().map(|k| (k, ArcSwap::from_pointee(empty_raw.clone()))).collect();
        let arbs = keys.map(|k| (k, ArcSwap::from_pointee(Bytes::from_static(b"[]")))).collect();

        let store = Self {
            provider,
            quota,
            sports: cfg.sports.clone(),
            sport_info,
            markets: cfg.markets.clone(),
            prop_markets: cfg.sport_prop_markets.clone(),
            sharp: cfg.sharp_books.iter().cloned().collect(),
            order: BookOrder::new(&cfg.book_order),
            ev_cfg,
            slips: ArcSwap::from_pointee(SlipsCache::new(slipsvc::SlipsReport {
                generated_at: now,
                scan_age_secs: None,
                rules: Vec::new(),
                slips: Vec::new(),
            })),
            slips_tx: broadcast::channel(BROADCAST_CAPACITY).0,
            slip_rules: cfg.slip_rules.clone(),
            slip_cfg: cfg.slip_cfg.clone(),
            screens,
            ev,
            raw,
            arbs,
            ev_tx: broadcast::channel(BROADCAST_CAPACITY).0,
            arbs_tx: broadcast::channel(BROADCAST_CAPACITY).0,
            cost_per_call: if provider == "mock" { 0 } else { (cfg.markets.len() * cfg.region_units()) as i64 },
            manual: cfg.manual(),
            snapshot_path: cfg.snapshot_path.clone(),
            persist_lock: Arc::new(Mutex::new(())),
            scan_busy: std::sync::atomic::AtomicBool::new(false),
            scan_times: cfg.scan_times_raw(),
            next_scan: Mutex::new(None),
            health: ArcSwap::from_pointee(Bytes::new()),
            sports_bytes: ArcSwap::from_pointee(Bytes::new()),
            books_bytes: ArcSwap::from_pointee(Bytes::new()),
            derived: Mutex::new(HashMap::new()),
            rebuild_locks: cfg.sports.iter().map(|s| (s.clone(), Mutex::new(()))).collect(),
        };
        {
            let d = store.derived.lock().unwrap_or_else(|e| e.into_inner());
            store.render_globals(&d);
        }
        store
    }

    // ---- readers (handlers) ------------------------------------------------

    pub fn screen(&self, sport: &str, market: &str) -> Option<&Slot> {
        self.screens.get(sport)?.get(market)
    }
    pub fn has_sport(&self, sport: &str) -> bool {
        self.screens.contains_key(sport)
    }
    pub fn ev_default(&self) -> Arc<EvRendered> {
        self.ev.load_full()
    }
    /// Default `/api/ev` body. Manual mode serves the per-scan cache with only
    /// `generated_at` / `scan_age_secs` patched (no recompute per request).
    pub fn ev_default_body(&self, csv: bool, txt: bool) -> Bytes {
        let r = self.ev.load();
        if csv {
            return r.csv.clone();
        }
        if !self.manual {
            return if txt { r.txt.clone() } else { r.json.clone() };
        }
        let now = Utc::now();
        if txt {
            restamp_txt(&r.txt, now)
        } else {
            restamp_json(&r.json, now, self.last_scan().map(|t| (now - t).num_seconds().max(0)))
        }
    }
    pub fn ev_config(&self) -> &EvConfig {
        &self.ev_cfg
    }
    /// Run the EV engine with non-default params over the cached raw
    /// snapshots (each sport evaluated at its own poll time).
    pub fn ev_query(&self, cfg: &EvConfig) -> EvReport {
        // Staleness is measured against each market's `fetched_at` stamp, so
        // evaluating at request time is equivalent to evaluating at poll time.
        let d = self.derived.lock().unwrap_or_else(|e| e.into_inner());
        let snaps: Vec<Arc<Vec<RawEvent>>> = d.values().map(|s| Arc::clone(&s.raw)).collect();
        drop(d);
        let now = Utc::now();
        let opps = ev::scan_opportunities(snaps.iter().flat_map(|v| v.iter()), cfg, now);
        let mut r = ev::report(cfg, now, opps);
        r.scan_age_secs = self.last_scan().map(|t| (now - t).num_seconds().max(0));
        r
    }
    /// `/api/slips` (`txt` = text table). Cached unless filtered by book or in
    /// manual mode (then re-rendered with a live `scan_age_secs`).
    pub fn slips(&self, book: Option<&str>, txt: bool) -> Bytes {
        let c = self.slips.load();
        let now = Utc::now();
        if book.is_none() {
            if !self.manual {
                return if txt { c.txt.clone() } else { c.json.clone() };
            }
            // manual: cached bytes, only generated_at / scan_age_secs patched
            let age = self.last_scan().map(|t| (now - t).num_seconds().max(0));
            return if txt { restamp_txt(&c.txt, now) } else { restamp_json(&c.json, now, age) };
        }
        let mut r = c.report.for_book(book.unwrap_or_default());
        r.scan_age_secs = self.last_scan().map(|t| (now - t).num_seconds().max(0));
        r.generated_at = now;
        if txt {
            Bytes::from(slipsvc::to_txt(&r))
        } else {
            to_bytes(&r)
        }
    }

    pub fn slips_default(&self) -> Bytes {
        self.slips.load().json.clone()
    }

    pub fn raw(&self, key: &str) -> Option<Bytes> {
        self.raw.get(key).map(|a| (**a.load()).clone())
    }
    pub fn arbs(&self, key: &str) -> Option<Bytes> {
        self.arbs.get(key).map(|a| (**a.load()).clone())
    }
    pub fn health(&self) -> Bytes {
        (**self.health.load()).clone()
    }
    pub fn sports(&self) -> Bytes {
        (**self.sports_bytes.load()).clone()
    }
    pub fn books(&self) -> Bytes {
        (**self.books_bytes.load()).clone()
    }

    // ---- writers (poller) --------------------------------------------------

    /// Rebuild and publish everything that depends on `sport` after a
    /// successful poll. Returns true if the sport has a live game.
    pub fn update_sport(&self, sport: &str, mut events: Vec<RawEvent>) -> bool {
        let _guard = self.rebuild_locks.get(sport).map(|m| m.lock().unwrap_or_else(|e| e.into_inner()));
        let now = Utc::now();
        stamp(events.iter_mut().flat_map(|e| e.books.iter_mut()), now);
        let props = {
            let mut d = self.derived.lock().unwrap_or_else(|e| e.into_inner());
            let entry = d.entry(sport.to_string()).or_default();
            entry.main = Arc::new(events);
            Arc::clone(&entry.props)
        };
        let main = self.derived.lock().unwrap_or_else(|e| e.into_inner())[sport].main.clone();
        self.rebuild(sport, merge(&main, &props), now)
    }

    /// Store a props poll for `sport` and rebuild.
    pub fn update_props(&self, sport: &str, mut props: PropMap) {
        let _guard = self.rebuild_locks.get(sport).map(|m| m.lock().unwrap_or_else(|e| e.into_inner()));
        let now = Utc::now();
        stamp(props.values_mut().flat_map(|b| b.iter_mut()), now);
        let props = Arc::new(props);
        let main = {
            let mut d = self.derived.lock().unwrap_or_else(|e| e.into_inner());
            let entry = d.entry(sport.to_string()).or_default();
            entry.props = Arc::clone(&props);
            Arc::clone(&entry.main)
        };
        self.rebuild(sport, merge(&main, &props), now);
    }

    /// Event ids eligible for a props poll: live or starting within `hours`.
    /// Pregame events starting within `hours`, soonest first: (id, commence).
    /// None if no game data for the sport has been loaded yet.
    pub fn prop_window(&self, sport: &str, hours: f64) -> Option<Vec<(String, DateTime<Utc>)>> {
        let now = Utc::now();
        let horizon = now + chrono::Duration::seconds((hours * 3600.0) as i64);
        let d = self.derived.lock().unwrap_or_else(|e| e.into_inner());
        let s = d.get(sport).filter(|s| s.last_poll.is_some())?;
        let mut v: Vec<(String, DateTime<Utc>)> = s
            .main
            .iter()
            .filter(|e| e.commence_time > now && e.commence_time <= horizon)
            .map(|e| (e.id.clone(), e.commence_time))
            .collect();
        v.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        Some(v)
    }

    /// Current props for a sport (without events that have started).
    pub fn props(&self, sport: &str) -> PropMap {
        let now = Utc::now();
        let d = self.derived.lock().unwrap_or_else(|e| e.into_inner());
        let Some(s) = d.get(sport) else { return PropMap::new() };
        let started: HashSet<&str> =
            s.main.iter().filter(|e| e.commence_time <= now).map(|e| e.id.as_str()).collect();
        s.props.iter().filter(|(k, _)| !started.contains(k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect()
    }

    /// Record the scheduler's next fire time and re-render health.
    pub fn set_next_scan(&self, at: Option<DateTime<Utc>>) {
        *self.next_scan.lock().unwrap_or_else(|e| e.into_inner()) = at;
        self.refresh_health();
    }

    pub fn is_manual(&self) -> bool {
        self.manual
    }

    /// Most recent successful scan of any sport.
    pub fn last_scan(&self) -> Option<DateTime<Utc>> {
        let d = self.derived.lock().unwrap_or_else(|e| e.into_inner());
        d.values().filter_map(|s| s.last_poll).max()
    }

    pub fn quota(&self) -> &Quota {
        &self.quota
    }

    /// Restore a sport from a snapshot (markets keep their `fetched_at`).
    pub fn load_snapshot_sport(&self, sport: &str, snap: SportSnap) {
        if !self.has_sport(sport) {
            return;
        }
        let _guard = self.rebuild_locks.get(sport).map(|m| m.lock().unwrap_or_else(|e| e.into_inner()));
        let main = Arc::new(snap.main);
        let props = Arc::new(snap.props);
        {
            let mut d = self.derived.lock().unwrap_or_else(|e| e.into_inner());
            let entry = d.entry(sport.to_string()).or_default();
            entry.main = Arc::clone(&main);
            entry.props = Arc::clone(&props);
        }
        self.rebuild(sport, merge(&main, &props), Utc::now());
        let mut d = self.derived.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = d.get_mut(sport) {
            e.last_poll = Some(snap.scanned_at);
        }
        self.render_health(&d);
    }

    /// Current state as a snapshot (raw events + credit ledger).
    pub fn snapshot(&self) -> Snapshot {
        let d = self.derived.lock().unwrap_or_else(|e| e.into_inner());
        let sports = d
            .iter()
            .filter_map(|(k, s)| {
                Some((k.clone(), SportSnap { scanned_at: s.last_poll?, main: (*s.main).clone(), props: (*s.props).clone() }))
            })
            .collect();
        Snapshot { saved_at: Some(Utc::now()), ledger: Vec::new(), sports }
    }

    /// Write the snapshot to SNAPSHOT_PATH in the background.
    /// The snapshot is taken INSIDE the persist lock, so writes land in the
    /// order their state was captured (a slower earlier write can never
    /// overwrite a newer one).
    pub fn persist(self: &Arc<Self>) {
        let me = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            let _g = me.persist_lock.lock().unwrap_or_else(|e| e.into_inner());
            let snap = me.snapshot();
            if let Err(e) = snapshot::save(&me.snapshot_path, &snap) {
                tracing::warn!(error = %e, "failed to write snapshot");
            }
        });
    }

    fn rebuild(&self, sport: &str, events: Vec<RawEvent>, now: DateTime<Utc>) -> bool {
        let ctx = ScreenCtx { ev: &self.ev_cfg, order: &self.order, now };
        let live = events.iter().any(|e| e.commence_time <= now);

        let mut arb_items = Vec::new();
        for market in &self.markets {
            let screen = screen::build_screen(&ctx, sport, market, &events);
            arb_items.extend(screen::find_arbs(&screen).iter().map(|a| (a.profit_pct, to_bytes(a))));
            if let Some(slot) = self.screen(sport, market) {
                slot.publish(to_bytes(&screen));
            }
        }
        if let Some(slot) = self.screen(sport, screen::PROPS) {
            let pm = self.prop_markets.get(sport).map(Vec::as_slice).unwrap_or(&[]);
            slot.publish(to_bytes(&screen::build_props_screen(&ctx, sport, pm, &events)));
        }

        let mut books: Vec<(String, String)> = Vec::new();
        for e in &events {
            for b in &e.books {
                if !books.iter().any(|(k, _)| *k == b.key) {
                    books.push((b.key.clone(), b.title.clone()));
                }
            }
        }

        // per-sport lists
        let opps = ev::scan_opportunities(events.iter(), &self.ev_cfg, now);
        let (arbs_b, arb_items) = arb_bytes(arb_items);
        if let Some(slot) = self.arbs.get(sport) {
            slot.store(Arc::new(arbs_b));
        }
        if let Some(slot) = self.raw.get(sport) {
            slot.store(Arc::new(to_bytes(&RawOut { generated_at: now, events: events.iter().collect() })));
        }
        let event_count = events.len();
        let raw = Arc::new(events);

        let mut d = self.derived.lock().unwrap_or_else(|e| e.into_inner());
        let entry = d.entry(sport.to_string()).or_default();
        entry.raw = raw;
        entry.ev = opps;
        entry.arbs = arb_items;
        entry.event_count = event_count;
        entry.books = books;
        entry.last_poll = Some(now);

        // global lists
        let mut all_ev = ev::report(&self.ev_cfg, now, d.values().flat_map(|s| s.ev.iter().cloned()).collect());
        all_ev.scan_age_secs = Some(0);
        let rendered = Arc::new(EvRendered::new(&all_ev));
        let ev_json = rendered.json.clone();
        self.ev.store(rendered);
        let mut sr = slipsvc::build_report(
            d.values().flat_map(|s| s.raw.iter()),
            &self.ev_cfg,
            &self.slip_rules,
            &self.slip_cfg,
            now,
        );
        sr.scan_age_secs = Some(0);
        let slips_cache = SlipsCache::new(sr);
        let slips_json = slips_cache.json.clone();
        self.slips.store(Arc::new(slips_cache));
        let all_raw = RawOut {
            generated_at: now,
            events: self.sports.iter().filter_map(|k| d.get(k)).flat_map(|s| s.raw.iter()).collect(),
        };
        if let Some(slot) = self.raw.get(ALL) {
            slot.store(Arc::new(to_bytes(&all_raw)));
        }
        let (all_arbs, _) = arb_bytes(d.values().flat_map(|s| s.arbs.iter().cloned()).collect());
        if let Some(slot) = self.arbs.get(ALL) {
            slot.store(Arc::new(all_arbs.clone()));
        }
        self.render_globals(&d);
        drop(d);

        let _ = self.ev_tx.send(ev_json);
        let _ = self.slips_tx.send(slips_json);
        let _ = self.arbs_tx.send(all_arbs);
        live
    }

    /// Re-render health (e.g. after a failed poll changed quota counters).
    pub fn refresh_health(&self) {
        let d = self.derived.lock().unwrap_or_else(|e| e.into_inner());
        self.render_health(&d);
    }

    fn render_globals(&self, d: &HashMap<String, SportDerived>) {
        self.render_health(d);

        let sports: Vec<SportOut> = self
            .sports
            .iter()
            .map(|k| {
                let info = &self.sport_info[k];
                SportOut {
                    key: k,
                    title: &info.title,
                    group: &info.group,
                    event_count: d.get(k).map_or(0, |s| s.event_count),
                }
            })
            .collect();
        self.sports_bytes.store(Arc::new(to_bytes(&sports)));

        let mut seen: Vec<(&str, &str)> = Vec::new();
        for s in self.sports.iter().filter_map(|k| d.get(k)) {
            for (k, t) in &s.books {
                if !seen.iter().any(|(sk, _)| sk == k) {
                    seen.push((k, t));
                }
            }
        }
        let mut keys: Vec<&str> = seen.iter().map(|(k, _)| *k).collect();
        self.order.sort(&mut keys);
        let books: Vec<BookOut> = keys
            .iter()
            .map(|k| {
                let title = seen.iter().find(|(sk, _)| sk == k).map(|(_, t)| *t).filter(|t| !t.is_empty());
                BookOut {
                    key: k,
                    title: title.unwrap_or_else(|| builtin_book_title(k)),
                    sharp: self.sharp.contains(*k),
                    book_type: book_type(k),
                }
            })
            .collect();
        self.books_bytes.store(Arc::new(to_bytes(&books)));
    }

    fn render_health(&self, d: &HashMap<String, SportDerived>) {
        let credits = (self.provider != "mock").then(|| self.quota.credits());
        let budget = self.quota.budget();
        let last_scan = d.values().filter_map(|s| s.last_poll).max();
        let locked = self.quota.locked_reason();
        let h = Health {
            ok: true,
            provider: self.provider,
            requests_remaining: self.quota.remaining(),
            requests_used: self.quota.used(),
            credits_last_hour: credits.map(|c| c.last_hour),
            credits_today: credits.map(|c| c.today),
            projected_monthly: credits.map(|c| c.projected_monthly),
            cost_per_call: self.cost_per_call,
            mode: if locked.is_some() {
                "locked"
            } else if self.manual {
                "manual"
            } else {
                "auto"
            },
            locked_reason: locked,
            next_scan: *self.next_scan.lock().unwrap_or_else(|e| e.into_inner()),
            scan_times: self.scan_times.clone(),
            daily_budget: budget.daily,
            monthly_budget: budget.monthly,
            credits_month: credits.map(|c| c.month),
            last_scan,
            last_poll: last_scan,
            sports_tracked: self.sports.len(),
        };
        self.health.store(Arc::new(to_bytes(&h)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn restamp_patches_only_timestamps() {
        let t = Utc.with_ymd_and_hms(2026, 12, 13, 20, 0, 0).unwrap();
        let r = ev::report(&EvConfig::default(), t, Vec::new());
        let json = Bytes::from(ev::to_json(&EvReport { scan_age_secs: Some(0), ..r.clone() }));
        let later = t + chrono::Duration::seconds(90);
        let patched = restamp_json(&json, later, Some(90));
        let mut want = r.clone();
        want.generated_at = later;
        want.scan_age_secs = Some(90);
        let a: serde_json::Value = serde_json::from_slice(&patched).unwrap();
        let b: serde_json::Value = serde_json::from_slice(&ev::to_json(&want)).unwrap();
        assert_eq!(a, b);
        let txt = Bytes::from(ev::to_txt(&r));
        let p = String::from_utf8(restamp_txt(&txt, later).to_vec()).unwrap();
        assert!(p.lines().next().unwrap().contains("generated_at=2026-12-13T20:01:30Z"), "{p}");
        assert_eq!(p.lines().skip(1).collect::<Vec<_>>(), ev::to_txt(&r).lines().skip(1).collect::<Vec<_>>());
    }
}
