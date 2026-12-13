//! Static reference data: built-in sport titles/groups and book display order.

use std::collections::HashMap;

/// Built-in `(key, title, group)` table. Used for mock mode and as a fallback
/// when `/v4/sports` cannot be fetched.
const SPORTS: &[(&str, &str, &str)] = &[
    ("basketball_nba", "NBA", "Basketball"),
    ("basketball_ncaab", "NCAAB", "Basketball"),
    ("basketball_wnba", "WNBA", "Basketball"),
    ("basketball_euroleague", "Basketball Euroleague", "Basketball"),
    ("americanfootball_nfl", "NFL", "American Football"),
    ("americanfootball_ncaaf", "NCAAF", "American Football"),
    ("icehockey_nhl", "NHL", "Ice Hockey"),
    ("baseball_mlb", "MLB", "Baseball"),
    ("soccer_epl", "EPL", "Soccer"),
    ("soccer_usa_mls", "MLS", "Soccer"),
    ("soccer_spain_la_liga", "La Liga - Spain", "Soccer"),
    ("soccer_germany_bundesliga", "Bundesliga - Germany", "Soccer"),
    ("soccer_italy_serie_a", "Serie A - Italy", "Soccer"),
    ("soccer_uefa_champs_league", "UEFA Champions League", "Soccer"),
    ("mma_mixed_martial_arts", "MMA", "Mixed Martial Arts"),
    ("tennis_atp", "ATP", "Tennis"),
];

/// Title + group for a sport key.
#[derive(Debug, Clone)]
pub struct SportInfo {
    pub title: String,
    pub group: String,
}

/// Built-in info for a sport, deriving something sensible for unknown keys.
pub fn builtin_sport(key: &str) -> SportInfo {
    if let Some((_, t, g)) = SPORTS.iter().find(|(k, _, _)| *k == key) {
        return SportInfo { title: (*t).to_string(), group: (*g).to_string() };
    }
    let prefix = key.split('_').next().unwrap_or(key);
    let group = match prefix {
        "americanfootball" => "American Football".to_string(),
        "icehockey" => "Ice Hockey".to_string(),
        other => capitalize(other),
    };
    let title = key
        .split_once('_')
        .map(|(_, rest)| rest.replace('_', " ").to_uppercase())
        .unwrap_or_else(|| key.to_uppercase());
    SportInfo { title, group }
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// Default "popularity" display order for books (US market first, then
/// offshore, then sharps).
const DEFAULT_BOOK_ORDER: &[&str] = &[
    "draftkings",
    "fanduel",
    "betmgm",
    "williamhill_us",
    "espnbet",
    "fanatics",
    "betrivers",
    "hardrockbet",
    "ballybet",
    "betparx",
    "fliff",
    "rebet",
    "windcreek",
    "bovada",
    "betonlineag",
    "mybookieag",
    "betus",
    "lowvig",
    "pinnacle",
    "circasports",
    "betcris",
    "kalshi",
    "polymarket_us",
    "polymarket",
    "novig",
    "prophetx",
    "underdog",
    "prizepicks",
    "pick6",
    "dabble_us_dfs",
    "parlayplay",
];

/// Fallback titles for well known books (used if upstream didn't give one).
pub fn builtin_book_title(key: &str) -> &str {
    match key {
        "draftkings" => "DraftKings",
        "fanduel" => "FanDuel",
        "betmgm" => "BetMGM",
        "williamhill_us" => "Caesars",
        "espnbet" => "ESPN BET",
        "fanatics" => "Fanatics",
        "betrivers" => "BetRivers",
        "hardrockbet" => "Hard Rock Bet",
        "ballybet" => "Bally Bet",
        "betparx" => "betPARX",
        "fliff" => "Fliff",
        "rebet" => "ReBet",
        "kalshi" => "Kalshi",
        "polymarket_us" => "Polymarket US",
        "polymarket" => "Polymarket",
        "novig" => "Novig",
        "prophetx" => "ProphetX",
        "underdog" => "Underdog",
        "prizepicks" => "PrizePicks",
        "pick6" => "DraftKings Pick6",
        "dabble_us_dfs" => "Dabble",
        "parlayplay" => "ParlayPlay",
        "bovada" => "Bovada",
        "betonlineag" => "BetOnline.ag",
        "mybookieag" => "MyBookie.ag",
        "betus" => "BetUS",
        "lowvig" => "LowVig.ag",
        "pinnacle" => "Pinnacle",
        "circasports" => "Circa Sports",
        "betcris" => "Betcris",
        other => other,
    }
}

pub const DFS_PRICE_NOTE: &str = "DFS prices are indicative; real payout depends on entry multiplier";

/// "sportsbook" | "exchange" | "dfs" for a book key (The Odds API `us_ex` /
/// `us_dfs` region membership plus known keys).
pub fn book_type(key: &str) -> &'static str {
    match key {
        "kalshi" | "polymarket" | "polymarket_us" | "novig" | "prophetx" | "sporttrade" | "betopenly"
        | "matchbook" | "smarkets" => "exchange",
        k if k.starts_with("betfair_ex") => "exchange",
        "prizepicks" | "underdog" | "pick6" | "dabble_us_dfs" | "parlayplay" | "betr_us_dfs" | "sleeper" => "dfs",
        k if k.ends_with("_dfs") => "dfs",
        _ => "sportsbook",
    }
}

/// Display ordering of books: configured keys first (in order), then
/// unknown books alphabetically.
#[derive(Debug, Clone)]
pub struct BookOrder {
    rank: HashMap<String, usize>,
}

impl BookOrder {
    pub fn new(configured: &[String]) -> Self {
        let mut rank = HashMap::new();
        let iter: Box<dyn Iterator<Item = &str>> = if configured.is_empty() {
            Box::new(DEFAULT_BOOK_ORDER.iter().copied())
        } else {
            Box::new(configured.iter().map(String::as_str))
        };
        for k in iter {
            let n = rank.len();
            rank.entry(k.to_string()).or_insert(n);
        }
        Self { rank }
    }

    pub fn sort_key<'a>(&self, book: &'a str) -> (usize, &'a str) {
        (self.rank.get(book).copied().unwrap_or(usize::MAX), book)
    }

    pub fn sort<S: AsRef<str>>(&self, books: &mut [S]) {
        books.sort_by(|a, b| self.sort_key(a.as_ref()).cmp(&self.sort_key(b.as_ref())));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn book_order_default_and_unknown() {
        let o = BookOrder::new(&[]);
        let mut v = vec!["zzz", "pinnacle", "aaa", "draftkings", "fanduel"];
        o.sort(&mut v);
        assert_eq!(v, ["draftkings", "fanduel", "pinnacle", "aaa", "zzz"]);
    }

    #[test]
    fn builtin_sport_fallback() {
        assert_eq!(builtin_sport("basketball_nba").title, "NBA");
        let s = builtin_sport("icehockey_sweden_hockey_league");
        assert_eq!(s.group, "Ice Hockey");
    }
}
