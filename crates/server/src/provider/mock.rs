//! Mock provider: a deterministic-seeded, realistic fake slate.
//!
//! Every event has a hidden "true" probability for each market. Each book
//! prices off that truth with its own vig plus a slowly random-walking bias.
//! About a quarter of books shade spreads/totals by ±0.5/1 point (with the
//! price adjusted). Truth and prices random-walk every poll, books update at
//! different times, and occasionally a +EV outlier or an arbitrage is injected.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Mutex;

use chrono::{DateTime, Duration, Utc};
use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use rand::{Rng, SeedableRng};

use super::{OddsProvider, PropMap, ProviderError};
use crate::catalog::builtin_sport;
use crate::model::{RawBook, RawEvent, RawMarket, RawOutcome};

struct MockBook {
    key: &'static str,
    title: &'static str,
    vig: f64,
    /// Quotes exact (non-rounded) prices: sharps and exchanges.
    exact: bool,
    /// Offers game markets (h2h/spreads/totals).
    game: bool,
    /// Offers player props.
    props: bool,
}

const fn mb(key: &'static str, title: &'static str, vig: f64, exact: bool, game: bool, props: bool) -> MockBook {
    MockBook { key, title, vig, exact, game, props }
}

const BOOKS: &[MockBook] = &[
    mb("draftkings", "DraftKings", 0.045, false, true, true),
    mb("fanduel", "FanDuel", 0.042, false, true, true),
    mb("betmgm", "BetMGM", 0.050, false, true, true),
    mb("williamhill_us", "Caesars", 0.048, false, true, true),
    mb("espnbet", "ESPN BET", 0.046, false, true, true),
    mb("betrivers", "BetRivers", 0.050, false, true, true),
    mb("fanatics", "Fanatics", 0.045, false, true, true),
    mb("hardrockbet", "Hard Rock Bet", 0.044, false, true, false),
    mb("ballybet", "Bally Bet", 0.050, false, true, false),
    mb("bovada", "Bovada", 0.040, false, true, false),
    mb("betonlineag", "BetOnline.ag", 0.025, true, true, true),
    mb("pinnacle", "Pinnacle", 0.020, true, true, true),
    mb("lowvig", "LowVig.ag", 0.020, true, true, false),
    // exchanges (game markets)
    mb("kalshi", "Kalshi", 0.020, true, true, false),
    mb("polymarket_us", "Polymarket US", 0.020, true, true, false),
    // social / sweepstakes-style books
    mb("fliff", "Fliff", 0.050, false, true, true),
    mb("rebet", "ReBet", 0.050, false, true, true),
    // DFS (props only)
    mb("underdog", "Underdog", 0.075, false, false, true),
    mb("prizepicks", "PrizePicks", 0.080, false, false, true),
    mb("pick6", "DraftKings Pick6", 0.080, false, false, true),
    mb("dabble_us_dfs", "Dabble", 0.070, false, false, true),
    mb("parlayplay", "ParlayPlay", 0.070, false, false, true),
];

/// Books the mock prefers when injecting +EV outliers, so a typical
/// EV_TARGET_BOOKS allowlist sees hits end-to-end.
const MOCK_TARGETS: &[&str] = &["kalshi", "polymarket_us", "fliff", "rebet", "underdog", "prizepicks"];

fn is_sharp(key: &str) -> bool {
    matches!(key, "pinnacle" | "betonlineag" | "lowvig")
}

const MARKETS: [&str; 3] = ["h2h", "spreads", "totals"];

// ---------------------------------------------------------------------------
// sport profiles
// ---------------------------------------------------------------------------

const NBA: &[&str] = &[
    "Atlanta Hawks", "Boston Celtics", "Brooklyn Nets", "Charlotte Hornets", "Chicago Bulls",
    "Cleveland Cavaliers", "Dallas Mavericks", "Denver Nuggets", "Detroit Pistons", "Golden State Warriors",
    "Houston Rockets", "Indiana Pacers", "Los Angeles Clippers", "Los Angeles Lakers", "Memphis Grizzlies",
    "Miami Heat", "Milwaukee Bucks", "Minnesota Timberwolves", "New Orleans Pelicans", "New York Knicks",
    "Oklahoma City Thunder", "Orlando Magic", "Philadelphia 76ers", "Phoenix Suns", "Portland Trail Blazers",
    "Sacramento Kings", "San Antonio Spurs", "Toronto Raptors", "Utah Jazz", "Washington Wizards",
];
const NFL: &[&str] = &[
    "Arizona Cardinals", "Atlanta Falcons", "Baltimore Ravens", "Buffalo Bills", "Carolina Panthers",
    "Chicago Bears", "Cincinnati Bengals", "Cleveland Browns", "Dallas Cowboys", "Denver Broncos",
    "Detroit Lions", "Green Bay Packers", "Houston Texans", "Indianapolis Colts", "Jacksonville Jaguars",
    "Kansas City Chiefs", "Las Vegas Raiders", "Los Angeles Chargers", "Los Angeles Rams", "Miami Dolphins",
    "Minnesota Vikings", "New England Patriots", "New Orleans Saints", "New York Giants", "New York Jets",
    "Philadelphia Eagles", "Pittsburgh Steelers", "San Francisco 49ers", "Seattle Seahawks",
    "Tampa Bay Buccaneers", "Tennessee Titans", "Washington Commanders",
];
const NHL: &[&str] = &[
    "Anaheim Ducks", "Boston Bruins", "Buffalo Sabres", "Calgary Flames", "Carolina Hurricanes",
    "Chicago Blackhawks", "Colorado Avalanche", "Columbus Blue Jackets", "Dallas Stars", "Detroit Red Wings",
    "Edmonton Oilers", "Florida Panthers", "Los Angeles Kings", "Minnesota Wild", "Montréal Canadiens",
    "Nashville Predators", "New Jersey Devils", "New York Islanders", "New York Rangers", "Ottawa Senators",
    "Philadelphia Flyers", "Pittsburgh Penguins", "San Jose Sharks", "Seattle Kraken", "St Louis Blues",
    "Tampa Bay Lightning", "Toronto Maple Leafs", "Utah Mammoth", "Vancouver Canucks",
    "Vegas Golden Knights", "Washington Capitals", "Winnipeg Jets",
];
const NCAAB: &[&str] = &[
    "Duke Blue Devils", "North Carolina Tar Heels", "Kentucky Wildcats", "Kansas Jayhawks", "UConn Huskies",
    "Gonzaga Bulldogs", "Houston Cougars", "Purdue Boilermakers", "Arizona Wildcats", "Baylor Bears",
    "Tennessee Volunteers", "Auburn Tigers", "Alabama Crimson Tide", "Michigan State Spartans",
    "Marquette Golden Eagles", "Creighton Bluejays", "Villanova Wildcats", "Texas Longhorns", "UCLA Bruins",
    "Illinois Fighting Illini", "Iowa State Cyclones", "Wisconsin Badgers", "Florida Gators",
    "St. John's Red Storm", "Indiana Hoosiers", "Arkansas Razorbacks", "BYU Cougars", "Texas Tech Red Raiders",
];
const NCAAF: &[&str] = &[
    "Georgia Bulldogs", "Alabama Crimson Tide", "Ohio State Buckeyes", "Michigan Wolverines", "Texas Longhorns",
    "Oregon Ducks", "Penn State Nittany Lions", "Notre Dame Fighting Irish", "LSU Tigers",
    "Tennessee Volunteers", "Clemson Tigers", "Ole Miss Rebels", "Miami Hurricanes", "USC Trojans",
    "Oklahoma Sooners", "Florida State Seminoles", "Texas A&M Aggies", "Utah Utes", "Washington Huskies",
    "Missouri Tigers", "Indiana Hoosiers", "SMU Mustangs", "Boise State Broncos", "Arizona State Sun Devils",
];
const EPL: &[&str] = &[
    "Arsenal", "Aston Villa", "Bournemouth", "Brentford", "Brighton and Hove Albion", "Burnley", "Chelsea",
    "Crystal Palace", "Everton", "Fulham", "Leeds United", "Liverpool", "Manchester City",
    "Manchester United", "Newcastle United", "Nottingham Forest", "Sunderland", "Tottenham Hotspur",
    "West Ham United", "Wolverhampton Wanderers",
];
const GENERIC: &[&str] = &[
    "Northside Comets", "Harbor City Mariners", "Capital Foxes", "Lakeshore Pioneers", "Mountain Rams",
    "Desert Scorpions", "River Valley Otters", "Bayview Pilots", "Granite Bears", "Prairie Hawks",
    "Coastline Sharks", "Metro Knights", "Redwood Rangers", "Ironworks Titans",
];

/// team -> notable players (props). Mock data; not guaranteed current.
const NBA_PLAYERS: &[(&str, [&str; 2])] = &[
    ("Atlanta Hawks", ["Trae Young", "Jalen Johnson"]),
    ("Boston Celtics", ["Jaylen Brown", "Derrick White"]),
    ("Brooklyn Nets", ["Cam Thomas", "Michael Porter Jr."]),
    ("Charlotte Hornets", ["LaMelo Ball", "Brandon Miller"]),
    ("Chicago Bulls", ["Josh Giddey", "Coby White"]),
    ("Cleveland Cavaliers", ["Donovan Mitchell", "Evan Mobley"]),
    ("Dallas Mavericks", ["Anthony Davis", "Cooper Flagg"]),
    ("Denver Nuggets", ["Nikola Jokic", "Jamal Murray"]),
    ("Detroit Pistons", ["Cade Cunningham", "Jalen Duren"]),
    ("Golden State Warriors", ["Stephen Curry", "Jimmy Butler"]),
    ("Houston Rockets", ["Kevin Durant", "Alperen Sengun"]),
    ("Indiana Pacers", ["Pascal Siakam", "Andrew Nembhard"]),
    ("Los Angeles Clippers", ["Kawhi Leonard", "James Harden"]),
    ("Los Angeles Lakers", ["LeBron James", "Luka Doncic"]),
    ("Memphis Grizzlies", ["Ja Morant", "Jaren Jackson Jr."]),
    ("Miami Heat", ["Bam Adebayo", "Tyler Herro"]),
    ("Milwaukee Bucks", ["Giannis Antetokounmpo", "Kyle Kuzma"]),
    ("Minnesota Timberwolves", ["Anthony Edwards", "Julius Randle"]),
    ("New Orleans Pelicans", ["Zion Williamson", "Trey Murphy III"]),
    ("New York Knicks", ["Jalen Brunson", "Karl-Anthony Towns"]),
    ("Oklahoma City Thunder", ["Shai Gilgeous-Alexander", "Chet Holmgren"]),
    ("Orlando Magic", ["Paolo Banchero", "Franz Wagner"]),
    ("Philadelphia 76ers", ["Tyrese Maxey", "Joel Embiid"]),
    ("Phoenix Suns", ["Devin Booker", "Jalen Green"]),
    ("Portland Trail Blazers", ["Deni Avdija", "Shaedon Sharpe"]),
    ("Sacramento Kings", ["Domantas Sabonis", "Zach LaVine"]),
    ("San Antonio Spurs", ["Victor Wembanyama", "De'Aaron Fox"]),
    ("Toronto Raptors", ["Scottie Barnes", "Brandon Ingram"]),
    ("Utah Jazz", ["Lauri Markkanen", "Keyonte George"]),
    ("Washington Wizards", ["Alex Sarr", "CJ McCollum"]),
];
/// team -> [QB, WR]
const NFL_PLAYERS: &[(&str, [&str; 2])] = &[
    ("Arizona Cardinals", ["Kyler Murray", "Marvin Harrison Jr."]),
    ("Atlanta Falcons", ["Michael Penix Jr.", "Drake London"]),
    ("Baltimore Ravens", ["Lamar Jackson", "Zay Flowers"]),
    ("Buffalo Bills", ["Josh Allen", "Khalil Shakir"]),
    ("Carolina Panthers", ["Bryce Young", "Tetairoa McMillan"]),
    ("Chicago Bears", ["Caleb Williams", "DJ Moore"]),
    ("Cincinnati Bengals", ["Joe Burrow", "Ja'Marr Chase"]),
    ("Cleveland Browns", ["Shedeur Sanders", "Jerry Jeudy"]),
    ("Dallas Cowboys", ["Dak Prescott", "CeeDee Lamb"]),
    ("Denver Broncos", ["Bo Nix", "Courtland Sutton"]),
    ("Detroit Lions", ["Jared Goff", "Amon-Ra St. Brown"]),
    ("Green Bay Packers", ["Jordan Love", "Jayden Reed"]),
    ("Houston Texans", ["C.J. Stroud", "Nico Collins"]),
    ("Indianapolis Colts", ["Daniel Jones", "Michael Pittman Jr."]),
    ("Jacksonville Jaguars", ["Trevor Lawrence", "Brian Thomas Jr."]),
    ("Kansas City Chiefs", ["Patrick Mahomes", "Rashee Rice"]),
    ("Las Vegas Raiders", ["Geno Smith", "Jakobi Meyers"]),
    ("Los Angeles Chargers", ["Justin Herbert", "Ladd McConkey"]),
    ("Los Angeles Rams", ["Matthew Stafford", "Puka Nacua"]),
    ("Miami Dolphins", ["Tua Tagovailoa", "Jaylen Waddle"]),
    ("Minnesota Vikings", ["J.J. McCarthy", "Justin Jefferson"]),
    ("New England Patriots", ["Drake Maye", "Stefon Diggs"]),
    ("New Orleans Saints", ["Tyler Shough", "Chris Olave"]),
    ("New York Giants", ["Jaxson Dart", "Malik Nabers"]),
    ("New York Jets", ["Justin Fields", "Garrett Wilson"]),
    ("Philadelphia Eagles", ["Jalen Hurts", "A.J. Brown"]),
    ("Pittsburgh Steelers", ["Aaron Rodgers", "DK Metcalf"]),
    ("San Francisco 49ers", ["Brock Purdy", "Jauan Jennings"]),
    ("Seattle Seahawks", ["Sam Darnold", "Jaxon Smith-Njigba"]),
    ("Tampa Bay Buccaneers", ["Baker Mayfield", "Mike Evans"]),
    ("Tennessee Titans", ["Cam Ward", "Calvin Ridley"]),
    ("Washington Commanders", ["Jayden Daniels", "Terry McLaurin"]),
];
const NHL_PLAYERS: &[(&str, [&str; 1])] = &[
    ("Anaheim Ducks", ["Leo Carlsson"]),
    ("Boston Bruins", ["David Pastrnak"]),
    ("Buffalo Sabres", ["Tage Thompson"]),
    ("Calgary Flames", ["Nazem Kadri"]),
    ("Carolina Hurricanes", ["Sebastian Aho"]),
    ("Chicago Blackhawks", ["Connor Bedard"]),
    ("Colorado Avalanche", ["Nathan MacKinnon"]),
    ("Columbus Blue Jackets", ["Kirill Marchenko"]),
    ("Dallas Stars", ["Jason Robertson"]),
    ("Detroit Red Wings", ["Dylan Larkin"]),
    ("Edmonton Oilers", ["Connor McDavid"]),
    ("Florida Panthers", ["Matthew Tkachuk"]),
    ("Los Angeles Kings", ["Adrian Kempe"]),
    ("Minnesota Wild", ["Kirill Kaprizov"]),
    ("Montréal Canadiens", ["Cole Caufield"]),
    ("Nashville Predators", ["Filip Forsberg"]),
    ("New Jersey Devils", ["Jack Hughes"]),
    ("New York Islanders", ["Bo Horvat"]),
    ("New York Rangers", ["Artemi Panarin"]),
    ("Ottawa Senators", ["Brady Tkachuk"]),
    ("Philadelphia Flyers", ["Travis Konecny"]),
    ("Pittsburgh Penguins", ["Sidney Crosby"]),
    ("San Jose Sharks", ["Macklin Celebrini"]),
    ("Seattle Kraken", ["Jared McCann"]),
    ("St Louis Blues", ["Robert Thomas"]),
    ("Tampa Bay Lightning", ["Nikita Kucherov"]),
    ("Toronto Maple Leafs", ["Auston Matthews"]),
    ("Utah Mammoth", ["Clayton Keller"]),
    ("Vancouver Canucks", ["Elias Pettersson"]),
    ("Vegas Golden Knights", ["Jack Eichel"]),
    ("Washington Capitals", ["Alex Ovechkin"]),
    ("Winnipeg Jets", ["Kyle Connor"]),
];

/// (market, player slot on the team, line range, cover-prob slope per unit)
type PropSpec = (&'static str, usize, (f64, f64), f64);

const NBA_PROPS: &[PropSpec] = &[
    ("player_points", 0, (22.0, 32.0), 0.03),
    ("player_points", 1, (14.0, 24.0), 0.03),
    ("player_rebounds", 0, (4.0, 11.0), 0.07),
    ("player_rebounds", 1, (3.0, 10.0), 0.07),
    ("player_assists", 0, (2.0, 9.0), 0.08),
    ("player_assists", 1, (2.0, 7.0), 0.08),
];
const NFL_PROPS: &[PropSpec] = &[
    ("player_pass_yds", 0, (205.0, 285.0), 0.006),
    ("player_receptions", 1, (4.0, 7.0), 0.10),
];
const NHL_PROPS: &[PropSpec] = &[("player_shots_on_goal", 0, (2.0, 4.0), 0.12)];

/// Players for a team plus the sport's prop specs.
fn roster(sport: &str, team: &str) -> (Vec<&'static str>, &'static [PropSpec]) {
    fn find<const N: usize>(t: &[(&str, [&'static str; N])], team: &str) -> Vec<&'static str> {
        t.iter().find(|(k, _)| *k == team).map(|(_, p)| p.to_vec()).unwrap_or_default()
    }
    match sport {
        "basketball_nba" => (find(NBA_PLAYERS, team), NBA_PROPS),
        "americanfootball_nfl" => (find(NFL_PLAYERS, team), NFL_PROPS),
        "icehockey_nhl" => (find(NHL_PLAYERS, team), NHL_PROPS),
        _ => (Vec::new(), &[]),
    }
}

struct Profile {
    teams: &'static [&'static str],
    /// Home spread ≈ -(p_home - p_away) * spread_k.
    spread_k: f64,
    /// Fixed favourite line (hockey puck line).
    fixed_spread: Option<f64>,
    /// Cover-probability change per point of spread.
    spread_slope: f64,
    total_range: (f64, f64),
    total_choices: &'static [f64],
    total_slope: f64,
    three_way: bool,
    /// Shade sizes available to books (empty = no shading on spreads).
    spread_shades: &'static [f64],
    total_shades: &'static [f64],
    duration_min: i64,
}

const SHADES_FULL: &[f64] = &[-1.0, -0.5, 0.5, 1.0];
const SHADES_HALF: &[f64] = &[-0.5, 0.5];

fn profile(sport: &str) -> Profile {
    let base = Profile {
        teams: GENERIC,
        spread_k: 15.0,
        fixed_spread: None,
        spread_slope: 0.03,
        total_range: (205.0, 240.0),
        total_choices: &[],
        total_slope: 0.02,
        three_way: false,
        spread_shades: SHADES_FULL,
        total_shades: SHADES_FULL,
        duration_min: 150,
    };
    match sport {
        "basketball_nba" => Profile { teams: NBA, ..base },
        "basketball_ncaab" => Profile { teams: NCAAB, spread_k: 17.0, total_range: (128.0, 160.0), duration_min: 130, ..base },
        "americanfootball_nfl" => Profile {
            teams: NFL,
            spread_k: 13.0,
            spread_slope: 0.035,
            total_range: (37.0, 52.0),
            total_slope: 0.03,
            duration_min: 195,
            ..base
        },
        "americanfootball_ncaaf" => Profile {
            teams: NCAAF,
            spread_k: 20.0,
            total_range: (42.0, 66.0),
            total_slope: 0.025,
            duration_min: 210,
            ..base
        },
        "icehockey_nhl" => Profile {
            teams: NHL,
            fixed_spread: Some(1.5),
            spread_slope: 0.12,
            total_choices: &[5.5, 6.0, 6.0, 6.5, 6.5],
            total_slope: 0.12,
            spread_shades: &[],
            total_shades: SHADES_HALF,
            duration_min: 150,
            ..base
        },
        s if s.starts_with("soccer") => Profile {
            teams: if s == "soccer_epl" { EPL } else { GENERIC },
            spread_k: 1.25,
            spread_slope: 0.15,
            total_choices: &[2.5, 2.5, 2.5, 2.5, 3.0, 3.5, 2.0],
            total_slope: 0.15,
            three_way: true,
            spread_shades: &[],
            total_shades: SHADES_HALF,
            duration_min: 115,
            ..base
        },
        _ => base,
    }
}

// ---------------------------------------------------------------------------
// state
// ---------------------------------------------------------------------------

#[derive(Default)]
struct BookMarket {
    offered: bool,
    /// Never re-priced after the first quote -> goes stale (exercises
    /// ODDS_STALE_SECS).
    frozen: bool,
    shade: f64,
    bias: f64,
    outcomes: Vec<RawOutcome>,
    last_update: Option<DateTime<Utc>>,
}

struct MockEvent {
    id: String,
    home: &'static str,
    away: &'static str,
    commence: DateTime<Utc>,
    p_home: f64,
    p_draw: f64,
    home_line: f64,
    p_home_cover: f64,
    total: f64,
    p_over: f64,
    /// indexed by BOOKS index, then market index
    books: Vec<[BookMarket; 3]>,
    props: Vec<MockProp>,
}

struct MockProp {
    market: &'static str,
    player: &'static str,
    line: f64,
    p_over: f64,
    slope: f64,
    /// indexed by BOOKS index
    books: Vec<BookMarket>,
}

struct MockSport {
    key: String,
    title: String,
    profile: Profile,
    rng: StdRng,
    deck: Vec<&'static str>,
    target_pregame: usize,
    events: Vec<MockEvent>,
    prop_markets: Vec<String>,
}

pub struct MockProvider {
    sports: Mutex<HashMap<String, MockSport>>,
    /// sport -> player-prop markets to generate (may be empty).
    prop_markets: HashMap<String, Vec<String>>,
    /// ODDS_BOOKMAKERS: when set, only these books are returned.
    bookmakers: Option<Vec<String>>,
}

impl MockProvider {
    pub fn new(prop_markets: HashMap<String, Vec<String>>) -> Self {
        Self { sports: Mutex::new(HashMap::new()), prop_markets, bookmakers: None }
    }

    /// Restrict output to `ODDS_BOOKMAKERS` (like the real API's `bookmakers=`).
    /// `books` is the raw comma-separated ODDS_BOOKMAKERS value.
    pub fn with_bookmakers(mut self, books: Option<String>) -> Self {
        self.bookmakers = books
            .map(|s| s.split(',').map(|b| b.trim().to_string()).filter(|b| !b.is_empty()).collect::<Vec<_>>())
            .filter(|b| !b.is_empty());
        self
    }

    fn keep(&self, key: &str) -> bool {
        self.bookmakers.as_ref().is_none_or(|l| l.iter().any(|b| b == key))
    }

    fn with_sport<R>(&self, sport: &str, f: impl FnOnce(&mut MockSport, DateTime<Utc>) -> R) -> R {
        let now = Utc::now();
        let mut sports = self.sports.lock().unwrap_or_else(|e| e.into_inner());
        let s = sports
            .entry(sport.to_string())
            .or_insert_with(|| MockSport::new(sport, now, self.prop_markets.get(sport).cloned().unwrap_or_default()));
        f(s, now)
    }
}

impl OddsProvider for MockProvider {
    fn fetch<'a>(&'a self, sport: &'a str) -> impl Future<Output = Result<Vec<RawEvent>, ProviderError>> + Send + 'a {
        let out = self.with_sport(sport, |s, now| {
            s.tick(now);
            s.render()
        });
        let out = out
            .into_iter()
            .map(|mut e| {
                e.books.retain(|b| self.keep(&b.key));
                e
            })
            .collect();
        async move { Ok(out) }
    }

    fn fetch_props<'a>(
        &'a self,
        sport: &'a str,
        event_ids: &'a [String],
    ) -> impl Future<Output = Result<PropMap, ProviderError>> + Send + 'a {
        let out = self.with_sport(sport, |s, now| {
            s.tick_props(now, event_ids);
            s.render_props(event_ids)
        });
        let out = out
            .into_iter()
            .map(|(id, mut books)| {
                books.retain(|b| self.keep(&b.key));
                (id, books)
            })
            .filter(|(_, books)| !books.is_empty())
            .collect();
        async move { Ok(out) }
    }

    fn list_events<'a>(
        &'a self,
        sport: &'a str,
    ) -> impl Future<Output = Result<Vec<(String, DateTime<Utc>)>, ProviderError>> + Send + 'a {
        let out = self.with_sport(sport, |s, _| s.events.iter().map(|e| (e.id.clone(), e.commence)).collect());
        async move { Ok(out) }
    }
}

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

fn fnv1a(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn round_half(x: f64) -> f64 {
    (x * 2.0).round() / 2.0
}

fn floor_to(t: DateTime<Utc>, secs: i64) -> DateTime<Utc> {
    let ts = t.timestamp();
    DateTime::from_timestamp(ts - ts.rem_euclid(secs), 0).unwrap_or(t)
}

/// Roughly normal noise with std-dev `sd` (Irwin–Hall, n=4).
fn noise(rng: &mut StdRng, sd: f64) -> f64 {
    let s: f64 = (0..4).map(|_| rng.random::<f64>()).sum::<f64>() - 2.0;
    s * sd * 1.732
}

/// US books quote in multiples of 5 (50 for long shots).
fn round_us(a: i32) -> i32 {
    let step = if a.abs() >= 1000 { 50.0 } else { 5.0 };
    let r = ((a as f64) / step).round() as i32 * step as i32;
    if r > -100 && r < 100 {
        if a < 0 {
            -100
        } else {
            100
        }
    } else {
        r
    }
}

fn price(implied: f64, round: bool) -> i32 {
    let a = odds_math::prob_to_american(implied.clamp(0.01, 0.985));
    if round {
        round_us(a)
    } else {
        a
    }
}

impl MockSport {
    fn new(key: &str, now: DateTime<Utc>, prop_markets: Vec<String>) -> Self {
        let profile = profile(key);
        let mut rng = StdRng::seed_from_u64(fnv1a(key));
        let target_pregame = rng.random_range(8..=14);
        let live = rng.random_range(1..=3);
        let mut s = Self {
            key: key.to_string(),
            title: builtin_sport(key).title,
            profile,
            rng,
            deck: Vec::new(),
            target_pregame,
            events: Vec::new(),
            prop_markets,
        };
        for _ in 0..live {
            let ago = s.rng.random_range(5..(s.profile.duration_min - 20).max(10));
            let t = floor_to(now - Duration::minutes(ago), 300);
            s.add_event(t);
        }
        for _ in 0..target_pregame {
            let mins = s.rng.random_range(60..72 * 60);
            let t = floor_to(now + Duration::minutes(mins), 1800);
            s.add_event(t);
        }
        s
    }

    fn draw_team(&mut self) -> &'static str {
        if self.deck.is_empty() {
            self.deck = self.profile.teams.to_vec();
            self.deck.shuffle(&mut self.rng);
        }
        self.deck.pop().unwrap_or("TBD")
    }

    fn add_event(&mut self, commence: DateTime<Utc>) {
        if self.deck.len() < 2 {
            self.deck.clear();
        }
        let home = self.draw_team();
        let away = self.draw_team();
        let rng = &mut self.rng;
        let p = &self.profile;

        let (p_home, p_draw) = if p.three_way {
            let draw = rng.random_range(0.20..0.30);
            let share = rng.random_range(0.25..0.75);
            ((1.0 - draw) * share, draw)
        } else {
            (rng.random_range(0.18..0.85), 0.0)
        };
        let p_away = 1.0 - p_home - p_draw;
        let (home_line, p_home_cover) = match p.fixed_spread {
            Some(fs) => {
                if p_home >= p_away {
                    (-fs, rng.random_range(0.30..0.42))
                } else {
                    (fs, rng.random_range(0.58..0.70))
                }
            }
            None => {
                let mut l = round_half(-(p_home - p_away) * p.spread_k);
                if l == 0.0 {
                    l = if p_home >= p_away { -0.5 } else { 0.5 };
                }
                (l, 0.5 + rng.random_range(-0.04..0.04))
            }
        };
        let total = if p.total_choices.is_empty() {
            round_half(rng.random_range(p.total_range.0..p.total_range.1))
        } else {
            p.total_choices[rng.random_range(0..p.total_choices.len())]
        };
        let p_over = 0.5 + rng.random_range(-0.04..0.04);

        let mut books: Vec<[BookMarket; 3]> = BOOKS
            .iter()
            .map(|b| {
                std::array::from_fn(|mi| {
                    let offered = b.game && rng.random_bool(if b.key == "pinnacle" { 0.97 } else { 0.88 });
                    let shades = match mi {
                        1 => p.spread_shades,
                        2 => p.total_shades,
                        _ => &[],
                    };
                    let shade_p = if is_sharp(b.key) { 0.05 } else { 0.22 };
                    let shade = if !shades.is_empty() && rng.random_bool(shade_p) {
                        shades[rng.random_range(0..shades.len())]
                    } else {
                        0.0
                    };
                    let frozen = rng.random_bool(0.03);
                    BookMarket { offered, frozen, shade, bias: noise(rng, b.vig * 0.12).clamp(-b.vig * 0.25, b.vig * 0.25), ..Default::default() }
                })
            })
            .collect();
        // Alt-line clusters: 3 non-sharp books share the same off-market line,
        // giving lines with only 2 leave-one-out references and no sharp
        // (flagged insufficient_reference).
        for (mi, shades) in [(1usize, p.spread_shades), (2, p.total_shades)] {
            if shades.is_empty() || !rng.random_bool(0.35) {
                continue;
            }
            let shade = shades[rng.random_range(0..shades.len())];
            let mut idx: Vec<usize> =
                (0..BOOKS.len()).filter(|&bi| BOOKS[bi].game && !is_sharp(BOOKS[bi].key)).collect();
            idx.shuffle(rng);
            for &bi in idx.iter().take(3) {
                let bm = &mut books[bi][mi];
                bm.offered = true;
                bm.shade = shade;
            }
        }

        // player props
        let mut props = Vec::new();
        for team in [home, away] {
            let (players, specs) = roster(&self.key, team);
            for &(market, slot, (lo, hi), slope) in specs {
                let Some(&player) = players.get(slot) else { continue };
                if !self.prop_markets.iter().any(|m| m == market) {
                    continue;
                }
                let line = rng.random_range(lo..hi).floor() + 0.5;
                let pbooks = BOOKS
                    .iter()
                    .map(|b| {
                        let offered = b.props && rng.random_bool(0.85);
                        let dfs = !b.game;
                        let shade = if rng.random_bool(if dfs { 0.35 } else { 0.15 }) {
                            [-1.0, -0.5, 0.5, 1.0][rng.random_range(0..4)]
                        } else {
                            0.0
                        };
                        BookMarket { offered, shade, bias: noise(rng, b.vig * 0.12).clamp(-b.vig * 0.25, b.vig * 0.25), ..Default::default() }
                    })
                    .collect();
                // ~30% of prop lines are "soft" (true prob well off 50%): DFS
                // apps post one flat price for both sides, so these legs are
                // what makes positive-EV slips possible.
                let p_over = if rng.random_bool(0.3) {
                    let edge = rng.random_range(0.08..0.16);
                    if rng.random_bool(0.5) { 0.5 + edge } else { 0.5 - edge }
                } else {
                    0.5 + rng.random_range(-0.04..0.04)
                };
                props.push(MockProp { market, player, line, p_over, slope, books: pbooks });
            }
        }

        let id = format!("{:016x}{:016x}", rng.random::<u64>(), rng.random::<u64>());
        self.events.push(MockEvent {
            id,
            home,
            away,
            commence,
            p_home,
            p_draw,
            home_line,
            p_home_cover,
            total,
            p_over,
            books,
            props,
        });
    }

    /// True probabilities, in screen outcome order, for market `mi` at the
    /// event's base line shifted by `shade`.
    fn truth(&self, ev: &MockEvent, mi: usize, shade: f64, bias: f64) -> Vec<f64> {
        let p = &self.profile;
        match mi {
            0 => {
                let ph = (ev.p_home + bias).clamp(0.03, 0.97 - ev.p_draw);
                let pa = 1.0 - ph - ev.p_draw;
                if p.three_way {
                    vec![pa, ph, ev.p_draw]
                } else {
                    vec![pa, ph]
                }
            }
            1 => {
                let pc = (ev.p_home_cover + p.spread_slope * shade + bias).clamp(0.04, 0.96);
                vec![1.0 - pc, pc]
            }
            _ => {
                let po = (ev.p_over - p.total_slope * shade + bias).clamp(0.04, 0.96);
                vec![po, 1.0 - po]
            }
        }
    }

    fn outcome_specs(&self, ev: &MockEvent, mi: usize, shade: f64) -> Vec<(String, Option<f64>)> {
        match mi {
            0 => {
                let mut v = vec![(ev.away.to_string(), None), (ev.home.to_string(), None)];
                if self.profile.three_way {
                    v.push(("Draw".to_string(), None));
                }
                v
            }
            1 => {
                let hp = ev.home_line + shade;
                let ap = if hp == 0.0 { 0.0 } else { -hp };
                vec![(ev.away.to_string(), Some(ap)), (ev.home.to_string(), Some(hp))]
            }
            _ => {
                let t = ev.total + shade;
                vec![("Over".to_string(), Some(t)), ("Under".to_string(), Some(t))]
            }
        }
    }

    fn regen(&self, ev: &MockEvent, bi: usize, mi: usize) -> Vec<RawOutcome> {
        let b = &BOOKS[bi];
        let bm = &ev.books[bi][mi];
        let probs = self.truth(ev, mi, bm.shade, bm.bias);
        let vig = if probs.len() == 3 { b.vig * 1.4 } else { b.vig };
        self.outcome_specs(ev, mi, bm.shade)
            .into_iter()
            .zip(probs)
            .map(|((name, point), p)| RawOutcome::new(name, price(p * (1.0 + vig), !b.exact), point))
            .collect()
    }

    fn tick(&mut self, now: DateTime<Utc>) {
        // lifecycle: finished games drop off, new ones get scheduled
        let dur = Duration::minutes(self.profile.duration_min);
        self.events.retain(|e| e.commence + dur > now);
        let pregame = self.events.iter().filter(|e| e.commence > now).count();
        for _ in pregame..self.target_pregame {
            let mins = self.rng.random_range(48 * 60..72 * 60);
            self.add_event(floor_to(now + Duration::minutes(mins), 1800));
        }

        // random-walk truth + book biases, regenerate a subset of prices
        let mut events = std::mem::take(&mut self.events);
        for ev in &mut events {
            let live = ev.commence <= now;
            let (sd, regen_p) = if live { (0.008, 0.7) } else { (0.003, 0.35) };
            let rng = &mut self.rng;
            ev.p_home = (ev.p_home + noise(rng, sd)).clamp(0.04, 0.96 - ev.p_draw);
            ev.p_home_cover = (ev.p_home_cover + noise(rng, sd)).clamp(0.2, 0.8);
            ev.p_over = (ev.p_over + noise(rng, sd)).clamp(0.2, 0.8);
            for (bi, books) in ev.books.iter_mut().enumerate() {
                // |bias| <= vig/4 keeps two books' biases from creating constant arbs
                let cap = BOOKS[bi].vig * 0.25;
                for bm in books.iter_mut().filter(|bm| bm.offered) {
                    bm.bias = (bm.bias + noise(rng, 0.0015)).clamp(-cap, cap);
                    let first = bm.outcomes.is_empty();
                    if first || (!bm.frozen && rng.random_bool(regen_p)) {
                        let ago = match (first, bm.frozen) {
                            (true, true) => rng.random_range(330..500),
                            (true, false) => rng.random_range(0..240),
                            _ => rng.random_range(0..5),
                        };
                        bm.last_update = Some(now - Duration::seconds(ago));
                        bm.outcomes.clear(); // marks for re-pricing below
                    }
                }
            }
            for bi in 0..BOOKS.len() {
                for mi in 0..3 {
                    let bm = &ev.books[bi][mi];
                    if bm.offered && bm.outcomes.is_empty() {
                        let outs = self.regen(ev, bi, mi);
                        ev.books[bi][mi].outcomes = outs;
                    }
                }
            }
        }
        self.events = events;

        // occasional +EV outliers
        for _ in 0..2 {
            if self.rng.random_bool(0.6) {
                self.inject(now, false);
            }
        }
        // occasional arbitrage
        if self.rng.random_bool(0.2) {
            self.inject(now, true);
        }
    }

    /// Inject a +EV outlier (one inflated price) or an arb (two books each
    /// overpricing opposite sides). Prefers MOCK_TARGETS books; outliers may land
    /// on shaded (alt) lines too.
    fn inject(&mut self, now: DateTime<Utc>, arb: bool) {
        if self.events.is_empty() {
            return;
        }
        let ei = self.rng.random_range(0..self.events.len());
        let mi = if arb && self.profile.three_way {
            self.rng.random_range(1..3)
        } else {
            self.rng.random_range(0..3)
        };
        let allow_shaded = !arb && self.rng.random_bool(0.4);
        let ev = &self.events[ei];
        let mut candidates: Vec<usize> = (0..BOOKS.len())
            .filter(|&bi| {
                let bm = &ev.books[bi][mi];
                bm.offered
                    && !bm.frozen
                    && (allow_shaded || bm.shade == 0.0)
                    && !bm.outcomes.is_empty()
                    && !is_sharp(BOOKS[bi].key)
            })
            .collect();
        let needed = if arb { 2 } else { 1 };
        if candidates.len() < needed {
            return;
        }
        candidates.shuffle(&mut self.rng);
        if self.rng.random_bool(0.6) {
            // move preferred target books to the front
            candidates.sort_by_key(|&bi| !MOCK_TARGETS.contains(&BOOKS[bi].key));
        }
        if arb {
            let truth = self.truth(ev, mi, 0.0, 0.0);
            let f = self.rng.random_range(0.955..0.98);
            for (side, &bi) in candidates.iter().take(2).enumerate() {
                let a = price(truth[side] * f, false);
                let bm = &mut self.events[ei].books[bi][mi];
                bm.outcomes[side].price_american = a;
                bm.last_update = Some(now);
            }
        } else {
            let bi = candidates[0];
            let truth = self.truth(ev, mi, ev.books[bi][mi].shade, 0.0);
            let side = self.rng.random_range(0..truth.len());
            let f = self.rng.random_range(0.92..0.965);
            let a = price(truth[side] * f, false);
            let bm = &mut self.events[ei].books[bi][mi];
            bm.outcomes[side].price_american = a;
            bm.last_update = Some(now);
        }
    }

    // ---- props --------------------------------------------------------------

    fn tick_props(&mut self, now: DateTime<Utc>, event_ids: &[String]) {
        let rng = &mut self.rng;
        for ev in self.events.iter_mut().filter(|e| event_ids.contains(&e.id)) {
            let live = ev.commence <= now;
            for pr in &mut ev.props {
                pr.p_over = (pr.p_over + noise(rng, if live { 0.03 } else { 0.004 })).clamp(0.25, 0.75);
                for (bi, bm) in pr.books.iter_mut().enumerate() {
                    if !bm.offered {
                        continue;
                    }
                    let cap = BOOKS[bi].vig * 0.25;
                    bm.bias = (bm.bias + noise(rng, 0.0015)).clamp(-cap, cap);
                    let first = bm.outcomes.is_empty();
                    if !(first || rng.random_bool(0.5)) {
                        continue;
                    }
                    let b = &BOOKS[bi];
                    let line = pr.line + bm.shade;
                    let po = (pr.p_over - pr.slope * bm.shade + bm.bias).clamp(0.05, 0.95);
                    let dfs = !b.game;
                    let mk = |name: &str, p: f64| RawOutcome {
                        name: name.to_string(),
                        // DFS apps show one flat "price" for both sides
                        price_american: if dfs { -122 } else { price(p * (1.0 + b.vig), !b.exact) },
                        point: Some(line),
                        description: Some(pr.player.to_string()),
                        // mock betslip deep links on one book (exercise link precedence)
                        link: (b.key == "fanduel")
                            .then(|| format!("https://mock-{}.example/{{state}}/betslip?sel={}-{name}", b.key, pr.player.replace(' ', "_"))),
                        sid: None,
                    };
                    bm.outcomes = vec![mk("Over", po), mk("Under", 1.0 - po)];
                    bm.last_update = Some(now - Duration::seconds(rng.random_range(0..90)));
                }
            }
            // a +EV prop on a target-ish book now and then
            if !ev.props.is_empty() && rng.random_bool(0.5) {
                let pi = rng.random_range(0..ev.props.len());
                let pr = &mut ev.props[pi];
                let mut cands: Vec<usize> = (0..BOOKS.len())
                    .filter(|&bi| pr.books[bi].offered && pr.books[bi].shade == 0.0 && !pr.books[bi].outcomes.is_empty())
                    .collect();
                cands.shuffle(rng);
                cands.sort_by_key(|&bi| !MOCK_TARGETS.contains(&BOOKS[bi].key));
                if let Some(&bi) = cands.first() {
                    let side = rng.random_range(0..2);
                    let p = if side == 0 { pr.p_over } else { 1.0 - pr.p_over };
                    let a = price(p * rng.random_range(0.92..0.965), false);
                    pr.books[bi].outcomes[side].price_american = a;
                    pr.books[bi].last_update = Some(now);
                }
            }
        }
    }

    fn render_props(&self, event_ids: &[String]) -> PropMap {
        let mut out = PropMap::new();
        for ev in self.events.iter().filter(|e| event_ids.contains(&e.id) && !e.props.is_empty()) {
            let mut books = Vec::new();
            for (bi, b) in BOOKS.iter().enumerate() {
                let mut markets: Vec<RawMarket> = Vec::new();
                let mut last: Option<DateTime<Utc>> = None;
                for pr in &ev.props {
                    let bm = &pr.books[bi];
                    if !bm.offered || bm.outcomes.is_empty() {
                        continue;
                    }
                    let m = match markets.iter().position(|m| m.key == pr.market) {
                        Some(i) => &mut markets[i],
                        None => {
                            markets.push(RawMarket::new(pr.market, Vec::new()));
                            markets.last_mut().expect("just pushed")
                        }
                    };
                    m.outcomes.extend(bm.outcomes.iter().cloned());
                    m.last_update = m.last_update.max(bm.last_update);
                    last = last.max(bm.last_update);
                }
                if let Some(last) = last {
                    books.push(RawBook {
                        key: b.key.to_string(),
                        title: b.title.to_string(),
                        last_update: last,
                        markets,
                        link: None,
                        sid: None,
                    });
                }
            }
            out.insert(ev.id.clone(), books);
        }
        out
    }

    fn render(&self) -> Vec<RawEvent> {
        self.events
            .iter()
            .map(|ev| RawEvent {
                id: ev.id.clone(),
                sport_key: self.key.clone(),
                sport_title: self.title.clone(),
                commence_time: ev.commence,
                home_team: ev.home.to_string(),
                away_team: ev.away.to_string(),
                books: BOOKS
                    .iter()
                    .enumerate()
                    .filter_map(|(bi, b)| {
                        let mut last = None::<DateTime<Utc>>;
                        let markets: Vec<RawMarket> = (0..3)
                            .filter_map(|mi| {
                                let bm = &ev.books[bi][mi];
                                if !bm.offered || bm.outcomes.is_empty() {
                                    return None;
                                }
                                last = last.max(bm.last_update);
                                Some(RawMarket {
                                    key: MARKETS[mi].to_string(),
                                    last_update: bm.last_update,
                                    outcomes: bm.outcomes.clone(),
                                    ..RawMarket::default()
                                })
                            })
                            .collect();
                        if markets.is_empty() {
                            return None;
                        }
                        Some(RawBook {
                            key: b.key.to_string(),
                            title: b.title.to_string(),
                            last_update: last.unwrap_or(ev.commence),
                            markets,
                            // mock event deep link on sportsbooks (none on DFS -> app URL)
                            link: b.game.then(|| format!("https://mock-{}.example/{{state}}/event/{}", b.key, ev.id)),
                            sid: b.game.then(|| format!("{}-{}", b.key, ev.id)),
                        })
                    })
                    .collect(),
            })
            .collect()
    }
}
