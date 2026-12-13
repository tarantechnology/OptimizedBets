//! Persisted snapshot: raw events (game + props) per sport and the credit
//! ledger, so restarts never need a re-fetch and budgets survive restarts.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::model::RawEvent;
use crate::provider::{LedgerEntry, PropMap};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub saved_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub ledger: Vec<LedgerEntry>,
    #[serde(default)]
    pub sports: BTreeMap<String, SportSnap>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SportSnap {
    pub scanned_at: DateTime<Utc>,
    /// Game-market events (markets carry their `fetched_at`).
    pub main: Vec<RawEvent>,
    /// event id -> books with prop markets.
    #[serde(default)]
    pub props: PropMap,
}

/// Load a snapshot; Ok(None) if the file doesn't exist.
pub fn load(path: &Path) -> Result<Option<Snapshot>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", path.display()))?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// Atomically write a snapshot (tmp file + rename), creating parent dirs.
pub fn save(path: &Path, snap: &Snapshot) -> Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(snap)?).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("renaming to {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{RawBook, RawMarket, RawOutcome};
    use chrono::TimeZone;

    #[test]
    fn round_trip() {
        let t = Utc.with_ymd_and_hms(2026, 12, 13, 20, 0, 0).unwrap();
        let mut m = RawMarket::new("spreads", vec![RawOutcome::new("Away", -110, Some(-3.5))]);
        m.fetched_at = Some(t);
        m.last_update = Some(t);
        let book = RawBook { key: "draftkings".into(), title: "DraftKings".into(), last_update: t, markets: vec![m] };
        let ev = RawEvent {
            id: "e1".into(),
            sport_key: "basketball_nba".into(),
            sport_title: "NBA".into(),
            commence_time: t,
            home_team: "Home".into(),
            away_team: "Away".into(),
            books: vec![book.clone()],
        };
        let mut prop = RawMarket::new(
            "player_points",
            vec![RawOutcome { description: Some("LeBron James".into()), ..RawOutcome::new("Over", -115, Some(25.5)) }],
        );
        prop.fetched_at = Some(t);
        let pbook = RawBook { markets: vec![prop], ..book };
        let mut snap = Snapshot { saved_at: Some(t), ledger: vec![LedgerEntry { at: t, credits: 3 }], ..Default::default() };
        snap.sports.insert(
            "basketball_nba".into(),
            SportSnap { scanned_at: t, main: vec![ev], props: [("e1".to_string(), vec![pbook])].into_iter().collect() },
        );
        let dir = std::env::temp_dir().join(format!("ob-snap-test-{}", std::process::id()));
        let path = dir.join("snapshot.json");
        save(&path, &snap).unwrap();
        let back = load(&path).unwrap().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(back.ledger, snap.ledger);
        let a = &back.sports["basketball_nba"];
        let b = &snap.sports["basketball_nba"];
        assert_eq!(a.main, b.main);
        assert_eq!(a.props, b.props);
        assert_eq!(a.main[0].books[0].markets[0].fetched_at, Some(t), "fetched_at survives (staleness vs scan time)");
        assert!(load(&dir.join("missing.json")).unwrap().is_none());
    }
}
