//! Write a win-chance model in Rust: a function from a board to each side's chance of winning.
//! Build for wasm32-unknown-unknown (docs/predict-abi.md).
//!
//! ```ignore
//! fn predict(b: &arena_predict::Board) -> Vec<f64> {
//!     vec![1.0; b.sides.len()]   // even odds; the host normalizes
//! }
//! arena_predict::model!(predict);
//! ```
//!
//! The board is libaw's state as JSON (`Board::state`), plus the day, the player to move and the
//! sides. `features` reads the usual per-side numbers from it; the baselines use them.

pub use serde_json::Value;

/// The host writes the board into memory it asks for here.
#[no_mangle]
pub extern "C" fn predict_alloc(len: i32) -> i32 {
    let mut v = Vec::<u8>::with_capacity(len as usize);
    let p = v.as_mut_ptr();
    std::mem::forget(v);
    p as i32
}

/// A side: a team, or one player when the game has no teams.
#[derive(Clone, Debug)]
pub struct Side {
    pub key: String,
    pub players: Vec<u64>,
}

/// The board a model reads.
pub struct Board {
    pub day: i64,
    /// The player whose turn is about to start.
    pub player: u64,
    pub sides: Vec<Side>,
    /// libaw's state (players, units, buildings, terrain, weather, ...), as JSON.
    pub state: Value,
}

impl Board {
    pub fn parse(bytes: &[u8]) -> Option<Board> {
        let v: Value = serde_json::from_slice(bytes).ok()?;
        let sides = v["sides"].as_array()?.iter().map(|s| Side {
            key: s["key"].as_str().unwrap_or("").to_string(),
            players: s["players"].as_array().map(|a| a.iter().filter_map(Value::as_u64).collect()).unwrap_or_default(),
        }).collect();
        Some(Board { day: v["day"].as_i64().unwrap_or(1), player: v["player"].as_u64().unwrap_or(0), sides, state: v["state"].clone() })
    }
}

/// Turns a model function into the `predict` export. The answer is written as one f64 per side
/// (little-endian, the board's side order) and its address returned; a board that doesn't parse,
/// or an answer of the wrong length, returns 0 (no answer, scored as even odds).
#[macro_export]
macro_rules! model {
    ($f:path) => {
        #[export_name = "predict"]
        pub extern "C" fn __arena_predict(ptr: i32, len: i32) -> i32 {
            // Safety: the host wrote len bytes at ptr, into a buffer from predict_alloc.
            let bytes = unsafe { ::std::vec::Vec::from_raw_parts(ptr as *mut u8, len as usize, len as usize) };
            let Some(b) = $crate::Board::parse(&bytes) else { return 0 };
            let p: Vec<f64> = $f(&b);
            if p.len() != b.sides.len() {
                return 0;
            }
            let out: Vec<u8> = p.iter().flat_map(|x| x.to_le_bytes()).collect();
            let at = out.as_ptr() as i32;
            ::std::mem::forget(out);
            at
        }
    };
}

/// Unit costs (AWBW's), by libaw's unit name.
pub fn unit_cost(kind: &str) -> f64 {
    match kind {
        "Infantry" => 1000.0, "Mech" => 3000.0, "Recon" => 4000.0, "APC" => 5000.0, "Artillery" => 6000.0,
        "Tank" => 7000.0, "Anti-Air" => 8000.0, "Missile" => 12000.0, "Rocket" => 15000.0, "Md.Tank" => 16000.0,
        "Neotank" => 22000.0, "Mega Tank" => 28000.0, "Piperunner" => 20000.0, "T-Copter" => 5000.0,
        "B-Copter" => 9000.0, "Fighter" => 20000.0, "Bomber" => 22000.0, "Stealth" => 24000.0,
        "Black Bomb" => 25000.0, "Lander" => 12000.0, "Cruiser" => 18000.0, "Sub" => 20000.0,
        "Battleship" => 28000.0, "Carrier" => 30000.0, "Black Boat" => 7500.0,
        _ => 0.0,
    }
}

const CITY: [u16; 21] = [34, 38, 43, 48, 53, 81, 86, 91, 96, 119, 124, 151, 158, 165, 172, 183, 190, 198, 205, 212, 219];
const BASE: [u16; 21] = [35, 39, 44, 49, 54, 82, 87, 92, 97, 118, 123, 150, 157, 164, 171, 182, 189, 197, 204, 211, 218];
const AIRPORT: [u16; 21] = [36, 40, 45, 50, 55, 83, 88, 93, 98, 117, 122, 149, 156, 163, 170, 181, 188, 196, 203, 210, 217];
const PORT: [u16; 21] = [37, 41, 46, 51, 56, 84, 89, 94, 99, 121, 126, 155, 162, 169, 176, 187, 194, 202, 209, 216, 223];
const HQ: [u16; 20] = [42, 47, 52, 57, 85, 90, 95, 100, 120, 125, 153, 160, 167, 174, 185, 192, 200, 207, 214, 221];
const COM_TOWER: [u16; 21] = [127, 128, 129, 130, 131, 132, 133, 134, 135, 136, 137, 152, 159, 166, 173, 184, 191, 199, 206, 213, 220];
const LAB: [u16; 21] = [138, 139, 140, 141, 142, 143, 144, 145, 146, 147, 148, 154, 161, 168, 175, 186, 193, 201, 208, 215, 222];

/// A property that pays income (City, Base, Airport, Port, HQ, Megabase), by AWBW terrain id.
pub fn pays_income(t: u16) -> bool {
    CITY.contains(&t) || BASE.contains(&t) || AIRPORT.contains(&t) || PORT.contains(&t) || HQ.contains(&t) || t == 1200 || t == 1201
}

/// Any property a player can own (income properties, Com Towers, Labs).
pub fn is_property(t: u16) -> bool {
    pays_income(t) || COM_TOWER.contains(&t) || LAB.contains(&t)
}

/// Per-side numbers for a board.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Features {
    /// Funds, counting the day's income for players who move later today (a board is read as a
    /// turn starts, when the player to move has been paid and the players after it haven't).
    pub funds: f64,
    /// Sum of unit cost x HP/100 (HP is libaw's 0-100; the middle of its range when unsure).
    pub army: f64,
    pub units: f64,
    /// Properties owned (any kind), and those that pay income.
    pub properties: f64,
    pub income_properties: f64,
    /// Income per turn: income properties x funds per property.
    pub income: f64,
    /// Every player on the side is eliminated.
    pub out: bool,
}

pub fn features(b: &Board) -> Vec<Features> {
    let s = &b.state;
    let fpp = s["funds_per_property"].as_f64().unwrap_or(1000.0);
    let players = s["players"].as_array().cloned().unwrap_or_default();
    let order_of = |id: u64| players.iter().find(|p| p["id"].as_u64() == Some(id)).and_then(|p| p["order"].as_i64()).unwrap_or(0);
    let current_order = order_of(s["current"].as_u64().unwrap_or(b.player));
    let mut owner_income: std::collections::BTreeMap<u64, (f64, f64)> = Default::default();
    for bl in s["buildings"].as_array().into_iter().flatten() {
        let info = &bl[2];
        let (Some(o), Some(t)) = (info["owner"].as_u64(), info["terrain"].as_u64()) else { continue };
        let t = t as u16;
        let e = owner_income.entry(o).or_default();
        if is_property(t) {
            e.0 += 1.0;
        }
        if pays_income(t) {
            e.1 += 1.0;
        }
    }
    let mut army: std::collections::BTreeMap<u64, (f64, f64)> = Default::default();
    let units: Vec<&Value> = match &s["units"] {
        Value::Object(m) => m.values().collect(),
        Value::Array(a) => a.iter().collect(),
        _ => vec![],
    };
    for u in units {
        let Some(o) = u["owner"].as_u64() else { continue };
        let hp = match &u["hp"] {
            Value::Object(h) => (h.get("lo").and_then(Value::as_f64).unwrap_or(0.0) + h.get("hi").and_then(Value::as_f64).unwrap_or(0.0)) / 2.0,
            v => v.as_f64().unwrap_or(100.0),
        };
        let e = army.entry(o).or_default();
        e.0 += unit_cost(u["kind"].as_str().unwrap_or("")) * hp / 100.0;
        e.1 += 1.0;
    }
    b.sides.iter().map(|side| {
        let mut f = Features { out: true, ..Default::default() };
        for &id in &side.players {
            let Some(p) = players.iter().find(|p| p["id"].as_u64() == Some(id)) else { continue };
            if p["eliminated"].as_bool().unwrap_or(false) {
                continue;
            }
            f.out = false;
            let (props, inc) = owner_income.get(&id).copied().unwrap_or_default();
            let (a, n) = army.get(&id).copied().unwrap_or_default();
            f.funds += p["funds"].as_f64().unwrap_or(0.0) + if order_of(id) > current_order { inc * fpp } else { 0.0 };
            f.army += a;
            f.units += n;
            f.properties += props;
            f.income_properties += inc;
            f.income += inc * fpp;
        }
        f
    }).collect()
}

/// Each value's share of the total (an even split when the total is 0).
pub fn shares(xs: &[f64]) -> Vec<f64> {
    let s: f64 = xs.iter().sum();
    if s <= 0.0 {
        return vec![1.0 / xs.len().max(1) as f64; xs.len()];
    }
    xs.iter().map(|x| x / s).collect()
}

/// Softmax of scores; a side that is out gets nothing (unless every side is).
pub fn softmax(scores: &[f64], out: &[bool]) -> Vec<f64> {
    let live = out.iter().any(|o| !o);
    let m = scores.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let e: Vec<f64> = scores.iter().zip(out).map(|(s, o)| if live && *o { 0.0 } else { (s - m).exp() }).collect();
    let t: f64 = e.iter().sum();
    e.iter().map(|x| x / t).collect()
}

/// The baselines' inputs: one row of numbers per side, scored by a linear model and a softmax over
/// the sides (`score`). Kept here so the fitting tool (predict/fit) and the models agree.
pub mod rows {
    use super::*;

    /// asset-share: [share of (funds + army value)].
    pub fn asset(b: &Board) -> Vec<Vec<f64>> {
        let f = features(b);
        let a = shares(&f.iter().map(|f| f.funds + f.army).collect::<Vec<_>>());
        a.into_iter().map(|x| vec![x]).collect()
    }

    /// income-share: [asset share, income share, property share, asset share x t, income share x t],
    /// t = min(day, 30) / 30: the same lead is worth more later in the game.
    pub fn income(b: &Board) -> Vec<Vec<f64>> {
        let f = features(b);
        let a = shares(&f.iter().map(|f| f.funds + f.army).collect::<Vec<_>>());
        let i = shares(&f.iter().map(|f| f.income).collect::<Vec<_>>());
        let p = shares(&f.iter().map(|f| f.properties).collect::<Vec<_>>());
        let t = (b.day.clamp(1, 30) as f64) / 30.0;
        (0..f.len()).map(|k| vec![a[k], i[k], p[k], a[k] * t, i[k] * t]).collect()
    }

    pub fn out(b: &Board) -> Vec<bool> {
        features(b).iter().map(|f| f.out).collect()
    }

    /// softmax(coef . row) over the sides.
    pub fn score(rows: &[Vec<f64>], coef: &[f64], out: &[bool]) -> Vec<f64> {
        let s: Vec<f64> = rows.iter().map(|r| r.iter().zip(coef).map(|(x, c)| x * c).sum()).collect();
        softmax(&s, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn board() -> Board {
        let v = serde_json::json!({"day": 5, "player": 1, "sides": [{"key": "1", "players": [1]}, {"key": "2", "players": [2]}],
            "state": {"current": 1, "funds_per_property": 1000,
                "players": [{"id": 1, "order": 1, "funds": 5000, "eliminated": false}, {"id": 2, "order": 2, "funds": 2000, "eliminated": false}],
                "buildings": [[0, 0, {"owner": 1, "terrain": 34}], [1, 0, {"owner": 2, "terrain": 34}], [2, 0, {"owner": 2, "terrain": 133}]],
                "units": {"1": {"owner": 1, "kind": "Tank", "hp": {"lo": 50, "hi": 50}}, "2": {"owner": 2, "kind": "Infantry", "hp": {"lo": 100, "hi": 100}}}}});
        Board::parse(&serde_json::to_vec(&v).unwrap()).unwrap()
    }

    #[test]
    fn features_count_what_they_say() {
        let f = features(&board());
        assert_eq!(f[0].army, 3500.0);
        assert_eq!(f[1].army, 1000.0);
        assert_eq!(f[0].funds, 5000.0);
        assert_eq!(f[1].funds, 3000.0); // player 2 moves later today: its 1 city's income counts
        assert_eq!((f[1].properties, f[1].income_properties), (2.0, 1.0));
        let p = rows::score(&rows::asset(&board()), &[4.0], &rows::out(&board()));
        assert!(p[0] > 0.5 && (p[0] + p[1] - 1.0).abs() < 1e-12);
    }
}
