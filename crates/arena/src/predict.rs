//! Win-chance models: sandboxed WebAssembly modules that read a board and give each side's chance
//! of winning, scored on games that finished after they were entered (docs/predict-abi.md).
//!
//! A model imports nothing at all, so it has no clock, network, files or randomness: it can't
//! look a result up. It exports `memory`, `predict_alloc(len) -> ptr` and
//! `predict(board_ptr, board_len) -> probs_ptr`, where the board is JSON (libaw's state plus the
//! day, the player to move and the sides) and the answer is one f64 per side, in the board's
//! `sides` order. Every call runs on a fresh instance with a fuel budget and capped memory.
//!
//! Scoring: per turn, log loss (cross-entropy against the result) and Brier (summed over sides
//! and halved, so for two sides it is the usual binary Brier); a game's score is the mean over its
//! turns, and an entrant's is the mean over games with its standard error.

use serde_json::{json, Value};
use std::collections::BTreeMap;
use wasmtime::{Config, Engine, ExternType, Module, Store, StoreLimits, StoreLimitsBuilder, TypedFunc, ValType};

/// The board format a model reads.
pub const BOARD_FORMAT: &str = "libaw-predict-board";
pub const BOARD_VERSION: u32 = 1;
/// Probabilities are floored at this (then renormalized) before scoring, so one confident miss
/// costs at most -ln(CLIP) = 9.2 nats.
pub const CLIP: f64 = 1e-4;
/// Calibration bins over [0, 1].
pub const BINS: usize = 10;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub fuel: u64,
    pub memory: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { fuel: 2_000_000_000, memory: 64 << 20 }
    }
}

/// A loaded, checked model.
pub struct Model {
    pub sha256: String,
    engine: Engine,
    module: Module,
    limits: Limits,
}

struct Ctx {
    limits: StoreLimits,
}

/// Checks a module against the ABI without running it: no imports at all, and the three exports
/// with the right types. The error says what's wrong.
pub fn check(engine: &Engine, module: &Module) -> Result<(), String> {
    let _ = engine;
    if let Some(imp) = module.imports().next() {
        return Err(format!("imports {}.{}: a model may import nothing", imp.module(), imp.name()));
    }
    let want: [(&str, &[ValType], &[ValType]); 2] = [
        ("predict_alloc", &[ValType::I32], &[ValType::I32]),
        ("predict", &[ValType::I32, ValType::I32], &[ValType::I32]),
    ];
    for (name, params, results) in want {
        match module.get_export(name) {
            Some(ExternType::Func(f)) => {
                let p: Vec<String> = f.params().map(|t| t.to_string()).collect();
                let r: Vec<String> = f.results().map(|t| t.to_string()).collect();
                let wp: Vec<String> = params.iter().map(|t| t.to_string()).collect();
                let wr: Vec<String> = results.iter().map(|t| t.to_string()).collect();
                if p != wp || r != wr {
                    return Err(format!("export {name} has type ({}) -> ({}), wanted ({}) -> ({})", p.join(", "), r.join(", "), wp.join(", "), wr.join(", ")));
                }
            }
            _ => return Err(format!("no exported function {name}")),
        }
    }
    match module.get_export("memory") {
        Some(ExternType::Memory(_)) => Ok(()),
        _ => Err("no exported memory".into()),
    }
}

impl Model {
    pub fn new(wasm: &[u8], limits: Limits) -> Result<Model, String> {
        let mut cfg = Config::new();
        cfg.consume_fuel(true);
        let engine = Engine::new(&cfg).map_err(|e| e.to_string())?;
        let module = Module::new(&engine, wasm).map_err(|e| format!("not a wasm module: {e}"))?;
        check(&engine, &module)?;
        use sha2::Digest;
        let sha256 = format!("{:x}", sha2::Sha256::digest(wasm));
        Ok(Model { sha256, engine, module, limits })
    }

    /// The model's raw answer for one board (the JSON bytes) with `sides` sides: one value per side,
    /// as the model gave them (not normalized). Err: it trapped, ran out of fuel or memory, or
    /// returned a pointer outside its memory.
    pub fn predict_raw(&self, board: &[u8], sides: usize) -> Result<Vec<f64>, String> {
        let limits = StoreLimitsBuilder::new().memory_size(self.limits.memory).instances(1).tables(4).memories(1).build();
        let mut store = Store::new(&self.engine, Ctx { limits });
        store.limiter(|c| &mut c.limits);
        store.set_fuel(self.limits.fuel).map_err(|e| e.to_string())?;
        let linker = wasmtime::Linker::new(&self.engine);
        let inst = linker.instantiate(&mut store, &self.module).map_err(|e| format!("instantiate: {e}"))?;
        let res = (|| -> wasmtime::Result<Vec<f64>> {
            let alloc: TypedFunc<i32, i32> = inst.get_typed_func(&mut store, "predict_alloc")?;
            let predict: TypedFunc<(i32, i32), i32> = inst.get_typed_func(&mut store, "predict")?;
            let mem = inst.get_memory(&mut store, "memory").ok_or_else(|| wasmtime::Error::msg("no memory"))?;
            let at = alloc.call(&mut store, board.len() as i32)?;
            mem.write(&mut store, at as u32 as usize, board)?;
            let out = predict.call(&mut store, (at, board.len() as i32))?;
            if out <= 0 {
                wasmtime::bail!("predict returned {out}: no answer");
            }
            let mut buf = vec![0u8; sides * 8];
            mem.read(&store, out as u32 as usize, &mut buf)?;
            Ok(buf.chunks(8).map(|c| f64::from_le_bytes(c.try_into().unwrap())).collect())
        })();
        res.map_err(|e| {
            if store.get_fuel().unwrap_or(0) == 0 {
                "out of fuel".to_string()
            } else {
                format!("{e:#}").chars().take(300).collect()
            }
        })
    }

    /// The model's answer, normalized (`normalize`); None for a fault or an unusable answer.
    pub fn predict(&self, board: &[u8], sides: usize) -> Option<Vec<f64>> {
        self.predict_raw(board, sides).ok().and_then(|v| normalize(&v))
    }
}

/// A usable answer: every value finite and >= 0 and their sum > 0, scaled to sum to 1. Each is then
/// floored at CLIP and the whole renormalized.
pub fn normalize(raw: &[f64]) -> Option<Vec<f64>> {
    if raw.is_empty() || raw.iter().any(|p| !p.is_finite() || *p < 0.0) {
        return None;
    }
    let s: f64 = raw.iter().sum();
    if s <= 0.0 {
        return None;
    }
    let v: Vec<f64> = raw.iter().map(|p| (p / s).max(CLIP)).collect();
    let s: f64 = v.iter().sum();
    Some(v.into_iter().map(|p| p / s).collect())
}

pub fn uniform(n: usize) -> Vec<f64> {
    vec![1.0 / n as f64; n]
}

/// Cross-entropy of `p` against the target `t` (natural log). For a single winner, -ln p(winner).
pub fn log_loss(p: &[f64], t: &[f64]) -> f64 {
    p.iter().zip(t).filter(|(_, t)| **t > 0.0).map(|(p, t)| -t * p.max(CLIP).ln()).sum()
}

/// Brier score summed over sides and halved: for two sides, (p - outcome)^2 of either side.
pub fn brier(p: &[f64], t: &[f64]) -> f64 {
    p.iter().zip(t).map(|(p, t)| (p - t) * (p - t)).sum::<f64>() / 2.0
}

/// The target for a result: 1/k for each of k winning sides, 0 for the others; no winner (a draw)
/// is an even split.
pub fn target(n: usize, winners: &[usize]) -> Vec<f64> {
    if winners.is_empty() {
        return uniform(n);
    }
    let mut t = vec![0.0; n];
    for &w in winners {
        t[w] = 1.0 / winners.len() as f64;
    }
    t
}

/// A side: a team (players[].team when the game has teams) or a single player.
#[derive(Clone, Debug, PartialEq)]
pub struct Side {
    pub key: String,
    pub players: Vec<u64>,
}

/// The sides of a libaw state (as JSON), in turn order of their first player.
pub fn sides_of(state: &Value) -> Vec<Side> {
    let mut ps: Vec<&Value> = state["players"].as_array().map(|a| a.iter().collect()).unwrap_or_default();
    ps.sort_by_key(|p| p["order"].as_i64().unwrap_or(0));
    let mut out: Vec<Side> = vec![];
    for p in ps {
        let id = p["id"].as_u64().unwrap_or(0);
        let key = match &p["team"] {
            Value::String(s) if !s.is_empty() => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => id.to_string(),
        };
        match out.iter_mut().find(|s| s.key == key) {
            Some(s) => s.players.push(id),
            None => out.push(Side { key, players: vec![id] }),
        }
    }
    out
}

/// The board a model reads, from a libaw storyboard (its `start`, at the turn's start). Only the
/// position goes in: no game id, no steps, nothing about how the game went on. `read_game` adds
/// what came before it (`add_history`).
pub fn board_of(sb: &Value) -> (Value, Vec<Side>) {
    let state = &sb["start"];
    let sides = sides_of(state);
    let board = json!({
        "format": BOARD_FORMAT, "version": BOARD_VERSION,
        "day": state["day"], "player": state["current"],
        "sides": sides.iter().map(|s| json!({"key": s.key, "players": s.players})).collect::<Vec<_>>(),
        "names": sb["names"], "countries": sb["countries"],
        "state": state,
    });
    (board, sides)
}

/// How many rounds back a board's `history` goes: every turn since the mover's 5th-last one.
pub const HISTORY_ROUNDS: usize = 5;

/// Each unit's owner and value (cost x HP/100, the middle of its HP range), by unit id.
fn unit_values(state: &Value) -> BTreeMap<String, (u64, f64)> {
    let mut out = BTreeMap::new();
    for (id, u) in state["units"].as_object().into_iter().flatten() {
        let hp = match &u["hp"] {
            Value::Object(h) => (h.get("lo").and_then(Value::as_f64).unwrap_or(0.0) + h.get("hi").and_then(Value::as_f64).unwrap_or(0.0)) / 2.0,
            v => v.as_f64().unwrap_or(100.0),
        };
        let cost = u["kind"].as_str().and_then(libaw::data::UnitType::from_name).map_or(0, |k| k.info().cost);
        if let Some(o) = u["owner"].as_u64() {
            out.insert(id.clone(), (o, cost as f64 * hp / 100.0));
        }
    }
    out
}

/// One turn of `history`: each player's totals on the board the turn started from, and what each lost
/// in the turn, up to the board after it (`next`).
fn turn_totals(state: &Value, next: &Value) -> Value {
    let fpp = state["funds_per_property"].as_f64().unwrap_or(1000.0);
    let mut income: BTreeMap<u64, f64> = BTreeMap::new();
    for b in state["buildings"].as_array().into_iter().flatten() {
        let (Some(o), Some(t)) = (b[2]["owner"].as_u64(), b[2]["terrain"].as_u64()) else { continue };
        let pays = libaw::data::tables().try_tile(t as u16).is_some() && libaw::rules::is_income_property(t as u16);
        *income.entry(o).or_default() += if pays { fpp } else { 0.0 };
    }
    let (now, then) = (unit_values(state), unit_values(next));
    let mover = state["current"].as_u64();
    let players: Vec<Value> = state["players"].as_array().into_iter().flatten().filter_map(|p| {
        let id = p["id"].as_u64()?;
        let mine = || now.iter().filter(|(_, (o, _))| *o == id);
        let (mut down, mut up) = (0.0, 0.0);
        for (u, (_, v)) in mine() {
            let after = then.get(u).filter(|(o, _)| *o == id).map_or(0.0, |x| x.1);
            down += (v - after).max(0.0);
            up += (after - v).max(0.0);
        }
        // The mover's joined units leave the board, but their value goes to the unit they joined.
        let lost = if mover == Some(id) { (down - up).max(0.0) } else { down };
        Some(json!({"id": id, "eliminated": p["eliminated"].as_bool().unwrap_or(false), "funds": p["funds"],
                    "army": mine().map(|(_, (_, v))| v).sum::<f64>(), "income": income.get(&id).copied().unwrap_or(0.0), "lost": lost}))
    }).collect();
    json!({"day": state["day"], "player": state["current"], "players": players})
}

/// Adds `history` to a game's boards: the turns before each one, newest first, back to the mover's
/// HISTORY_ROUNDS-th last turn (or to the game's first turn). The first board gets none.
fn add_history(boards: &mut [Value]) {
    let turns: Vec<Value> = boards.windows(2).map(|w| turn_totals(&w[0]["state"], &w[1]["state"])).collect();
    for (i, b) in boards.iter_mut().enumerate().skip(1) {
        let (mut rounds, mut h) = (0, vec![]);
        for t in turns[..i].iter().rev() {
            h.push(t.clone());
            rounds += (t["player"] == b["player"]) as usize;
            if rounds == HISTORY_ROUNDS {
                break;
            }
        }
        b["history"] = json!(h);
    }
}

/// One finished game to score: its boards (one per turn, at the turn's start) and result.
pub struct Game {
    pub meta: Value,
    pub boards: Vec<Value>,
}

impl Game {
    pub fn id(&self) -> String {
        match &self.meta["id"] {
            Value::String(s) => s.clone(),
            v => v.to_string(),
        }
    }
}

/// Reads a game folder: `meta.json` ({"id", "source", "ended" (YYYY-MM-DD or RFC 3339),
/// "started" (optional), "link", "winners": [player ids], ...}) and the turns, either AWBW turn
/// records (`turn-*.json`, as tools/awbw_zip.py in libaw writes them) or libaw storyboards
/// (`NNNN.json`, as the Arena keeps them), each optionally gzipped (`.json.gz`). A storyboard carrying `over` is read without it.
pub fn read_game(dir: &std::path::Path) -> Result<Game, String> {
    let meta: Value = serde_json::from_slice(&std::fs::read(dir.join("meta.json")).map_err(|e| format!("{}: {e}", dir.display()))?)
        .map_err(|e| format!("{}/meta.json: {e}", dir.display()))?;
    let mut boards = vec![];
    for n in turn_files(dir) {
        let v: Value = serde_json::from_slice(&read_maybe_gz(&dir.join(&n)).map_err(|e| format!("{n}: {e}"))?).map_err(|e| format!("{n}: {e}"))?;
        let sb = if v.get("gameState").is_some() { libaw::storyboard::from_awbw_turn(&v) } else { v };
        if sb.get("start").map_or(true, |s| !s.is_object()) {
            continue;
        }
        boards.push(board_of(&sb).0);
    }
    add_history(&mut boards);
    Ok(Game { meta, boards })
}

/// A game folder's turn files (`*.json` or `*.json.gz`, not meta.json), in name order.
pub fn turn_files(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir).map(|r| r
        .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
        .filter(|n| (n.ends_with(".json") || n.ends_with(".json.gz")) && n != "meta.json")
        .collect()).unwrap_or_default();
    names.sort();
    names
}

fn read_maybe_gz(p: &std::path::Path) -> std::io::Result<Vec<u8>> {
    let b = std::fs::read(p)?;
    if b.starts_with(&[0x1f, 0x8b]) {
        use std::io::Read;
        let mut out = vec![];
        flate2::read::GzDecoder::new(&b[..]).read_to_end(&mut out)?;
        return Ok(out);
    }
    Ok(b)
}

/// The winning sides' indexes, from meta's `winners` (player ids).
pub fn winners_of(meta: &Value, sides: &[Side]) -> Vec<usize> {
    let ids: Vec<u64> = meta["winners"].as_array().map(|a| a.iter().filter_map(|w| w.as_u64().or_else(|| w.as_str().and_then(|s| s.parse().ok()))).collect()).unwrap_or_default();
    (0..sides.len()).filter(|&i| sides[i].players.iter().any(|p| ids.contains(p))).collect()
}

/// A date or time string's UTC date (YYYY-MM-DD) and seconds since 1970, if it parses.
pub fn parse_when(s: &str) -> Option<(String, i64)> {
    if s.len() < 10 {
        return None;
    }
    let (y, m, d): (i64, i64, i64) = (s[0..4].parse().ok()?, s[5..7].parse().ok()?, s[8..10].parse().ok()?);
    let mut secs = days_from_civil(y, m, d) * 86400;
    if s.len() >= 19 {
        let (hh, mm, ss): (i64, i64, i64) = (s[11..13].parse().ok()?, s[14..16].parse().ok()?, s[17..19].parse().ok()?);
        secs += hh * 3600 + mm * 60 + ss;
        let tz = &s[19..];
        let tz = tz.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
        if tz.len() >= 6 && (tz.starts_with('+') || tz.starts_with('-')) {
            let sign = if tz.starts_with('-') { -1 } else { 1 };
            let (oh, om): (i64, i64) = (tz[1..3].parse().ok()?, tz[4..6].parse().ok()?);
            secs -= sign * (oh * 3600 + om * 60);
        }
    }
    let day = secs.div_euclid(86400);
    let (y, m, d) = civil_from_days(day);
    Some((format!("{y:04}-{m:02}-{d:02}"), secs))
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Whether a game may score an entrant submitted at `submitted` (RFC 3339), given the newest public
/// dataset snapshot (a date, or None while no dataset is public).
///
/// - Arena games (`started`, a time, known to the second): the game started after the submission.
/// - Human AWBW games (`ended`, a date only, in AWBW's time zone): the game ended at least two
///   calendar days after the submission's UTC date, so no time zone can put its end before it.
/// - A human game also ended after the public dataset's snapshot date (strictly later), so no game
///   in a public dataset is ever scored. (Arena games aren't in that dataset.)
pub fn eligible(meta: &Value, submitted: &str, snapshot: Option<&str>) -> bool {
    let Some((sub_day, sub_secs)) = parse_when(submitted) else { return false };
    let Some((end_day, _)) = meta["ended"].as_str().and_then(parse_when) else { return false };
    // The public dataset holds human AWBW games, so the snapshot rules out those; Arena games
    // aren't in it.
    let in_dataset = meta["source"].as_str() != Some("arena");
    if let Some(snap) = snapshot.filter(|_| in_dataset).and_then(parse_when) {
        if end_day <= snap.0 {
            return false;
        }
    }
    if let Some((_, start_secs)) = meta["started"].as_str().and_then(parse_when) {
        if meta["started"].as_str().map_or(0, str::len) >= 19 {
            return start_secs > sub_secs;
        }
    }
    let (_, sub_day_secs) = parse_when(&sub_day).unwrap();
    let (_, end_secs) = parse_when(&end_day).unwrap();
    end_secs >= sub_day_secs + 2 * 86400
}

/// One entrant's score on one game.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GameScore {
    pub turns: usize,
    pub log_loss: f64,
    pub brier: f64,
    /// Turns where the model gave no usable answer (scored as an even split).
    pub faults: usize,
    /// Calibration: per bin, (sum of predicted p, sum of outcomes, weight), every (turn, side)
    /// pair weighted 1/turns so each game counts the same.
    pub calib: Vec<(f64, f64, f64)>,
}

impl GameScore {
    pub fn to_json(&self) -> Value {
        json!({"turns": self.turns, "log_loss": self.log_loss, "brier": self.brier, "faults": self.faults,
               "calib": self.calib.iter().map(|(a, b, c)| json!([a, b, c])).collect::<Vec<_>>()})
    }

    pub fn from_json(v: &Value) -> Option<GameScore> {
        Some(GameScore {
            turns: v["turns"].as_u64()? as usize,
            log_loss: v["log_loss"].as_f64()?,
            brier: v["brier"].as_f64()?,
            faults: v["faults"].as_u64()? as usize,
            calib: v["calib"].as_array()?.iter().map(|b| (b[0].as_f64().unwrap_or(0.0), b[1].as_f64().unwrap_or(0.0), b[2].as_f64().unwrap_or(0.0))).collect(),
        })
    }
}

/// Scores a game from per-turn predictions (None: a fault, scored as an even split).
pub fn score_game(preds: &[Option<Vec<f64>>], t: &[f64]) -> GameScore {
    let n = t.len();
    let mut g = GameScore { calib: vec![(0.0, 0.0, 0.0); BINS], ..Default::default() };
    if preds.is_empty() {
        return g;
    }
    let w = 1.0 / preds.len() as f64;
    for p in preds {
        let p = match p {
            Some(p) if p.len() == n => p.clone(),
            _ => {
                g.faults += 1;
                uniform(n)
            }
        };
        g.turns += 1;
        g.log_loss += log_loss(&p, t);
        g.brier += brier(&p, t);
        for (pi, ti) in p.iter().zip(t) {
            let b = ((pi * BINS as f64) as usize).min(BINS - 1);
            g.calib[b].0 += pi * w;
            g.calib[b].1 += ti * w;
            g.calib[b].2 += w;
        }
    }
    g.log_loss /= g.turns as f64;
    g.brier /= g.turns as f64;
    g
}

/// Mean and standard error of the mean.
pub fn mean_se(xs: &[f64]) -> (f64, f64) {
    let n = xs.len() as f64;
    if xs.is_empty() {
        return (f64::NAN, f64::NAN);
    }
    let m = xs.iter().sum::<f64>() / n;
    if xs.len() < 2 {
        return (m, f64::NAN);
    }
    let var = xs.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / (n - 1.0);
    (m, (var / n).sqrt())
}

/// An entrant's summary over its games: games, turns, log loss and Brier with their standard
/// errors, faults, calibration bins, and the same per source.
pub fn summarize(scores: &[(&str, &GameScore)]) -> Value {
    let one = |sel: &[&GameScore]| -> Value {
        let ll: Vec<f64> = sel.iter().map(|g| g.log_loss).collect();
        let br: Vec<f64> = sel.iter().map(|g| g.brier).collect();
        let (llm, llse) = mean_se(&ll);
        let (brm, brse) = mean_se(&br);
        let r = |x: f64| if x.is_finite() { json!((x * 10000.0).round() / 10000.0) } else { Value::Null };
        json!({"games": sel.len(), "turns": sel.iter().map(|g| g.turns).sum::<usize>(),
               "faults": sel.iter().map(|g| g.faults).sum::<usize>(),
               "log_loss": r(llm), "log_loss_se": r(llse), "brier": r(brm), "brier_se": r(brse)})
    };
    let all: Vec<&GameScore> = scores.iter().map(|(_, g)| *g).collect();
    let mut out = one(&all);
    let mut cal = vec![(0.0, 0.0, 0.0); BINS];
    for g in &all {
        for (i, b) in g.calib.iter().enumerate().take(BINS) {
            cal[i].0 += b.0;
            cal[i].1 += b.1;
            cal[i].2 += b.2;
        }
    }
    out["calibration"] = json!(cal.iter().enumerate().map(|(i, (p, t, w))| {
        let r = |x: f64| (x * 1000.0).round() / 1000.0;
        json!({"bin": [i as f64 / BINS as f64, (i + 1) as f64 / BINS as f64],
               "predicted": if *w > 0.0 { json!(r(p / w)) } else { Value::Null },
               "observed": if *w > 0.0 { json!(r(t / w)) } else { Value::Null }, "weight": r(*w)})
    }).collect::<Vec<_>>());
    let mut by = BTreeMap::new();
    for src in scores.iter().map(|(s, _)| *s).collect::<std::collections::BTreeSet<_>>() {
        let sel: Vec<&GameScore> = scores.iter().filter(|(s, _)| *s == src).map(|(_, g)| *g).collect();
        by.insert(src.to_string(), one(&sel));
    }
    out["by_source"] = json!(by);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn log_loss_and_brier_known_values() {
        let t = target(2, &[0]);
        assert!(close(log_loss(&[0.5, 0.5], &t), std::f64::consts::LN_2));
        assert!(close(brier(&[0.5, 0.5], &t), 0.25));
        assert!(close(log_loss(&[0.8, 0.2], &t), -(0.8f64).ln()));
        assert!(close(brier(&[0.8, 0.2], &t), 0.04));
        // a confident miss is capped by CLIP
        assert!(close(log_loss(&[0.0, 1.0], &t), -(CLIP).ln()));
        // three sides, a draw is an even target
        let d = target(3, &[]);
        assert!(close(log_loss(&[1.0 / 3.0; 3], &d), (3.0f64).ln()));
        // two winners of three
        let tw = target(3, &[0, 2]);
        assert!(close(log_loss(&[0.5, 0.0, 0.5], &tw), (2.0f64).ln()));
    }

    #[test]
    fn normalize_rejects_bad_answers() {
        assert_eq!(normalize(&[f64::NAN, 1.0]), None);
        assert_eq!(normalize(&[-0.1, 1.1]), None);
        assert_eq!(normalize(&[0.0, 0.0]), None);
        let v = normalize(&[3.0, 1.0]).unwrap();
        assert!(close(v[0], 0.75) && close(v[1], 0.25));
        let v = normalize(&[1.0, 0.0]).unwrap();
        assert!(v[1] > 0.0 && close(v[0] + v[1], 1.0));
    }

    #[test]
    fn game_score_averages_turns_and_counts_faults() {
        let t = target(2, &[1]);
        let g = score_game(&[Some(vec![0.5, 0.5]), Some(vec![0.2, 0.8]), None], &t);
        assert_eq!((g.turns, g.faults), (3, 1));
        assert!(close(g.log_loss, (2.0 * std::f64::consts::LN_2 - (0.8f64).ln()) / 3.0));
        assert!(close(g.brier, (0.25 + 0.04 + 0.25) / 3.0));
        let w: f64 = g.calib.iter().map(|b| b.2).sum();
        assert!(close(w, 2.0)); // two sides, weights 1/turns each
        let (m, se) = mean_se(&[1.0, 2.0, 3.0]);
        assert!(close(m, 2.0) && close(se, (1.0f64 / 3.0).sqrt()));
    }

    #[test]
    fn only_games_after_submission() {
        let sub = "2026-12-01T12:00:00Z";
        // human games: an end date at least two days after the submission's date
        assert!(!eligible(&json!({"ended": "2026-12-01"}), sub, None));
        assert!(!eligible(&json!({"ended": "2026-12-02"}), sub, None));
        assert!(eligible(&json!({"ended": "2026-12-03"}), sub, None));
        assert!(!eligible(&json!({"ended": "2026-11-20"}), sub, None));
        // Arena games: started after the submission, to the second
        assert!(!eligible(&json!({"started": "2026-12-01T11:59:59Z", "ended": "2026-12-01T13:00:00Z"}), sub, None));
        assert!(eligible(&json!({"started": "2026-12-01T12:00:01Z", "ended": "2026-12-01T13:00:00Z"}), sub, None));
        // offsets are honored
        assert!(!eligible(&json!({"started": "2026-12-01T13:00:00+02:00", "ended": "2026-12-02"}), sub, None));
        // never a game in the public dataset
        assert!(!eligible(&json!({"source": "awbw", "ended": "2026-12-10"}), sub, Some("2026-12-10")));
        assert!(eligible(&json!({"source": "awbw", "ended": "2026-12-11"}), sub, Some("2026-12-10")));
        // Arena games aren't in the replay dataset
        assert!(eligible(&json!({"source": "arena", "started": "2026-12-05T00:00:00Z", "ended": "2026-12-05"}), sub, Some("2026-12-10")));
        // no result date, or a bad submission time: never
        assert!(!eligible(&json!({}), sub, None));
        assert!(!eligible(&json!({"ended": "2026-12-20"}), "soon", None));
    }

    #[test]
    fn sides_are_teams_or_players() {
        let s = json!({"players": [{"id": 2, "order": 2, "team": "B"}, {"id": 1, "order": 1, "team": "A"}, {"id": 3, "order": 3, "team": "A"}]});
        assert_eq!(sides_of(&s), vec![Side { key: "A".into(), players: vec![1, 3] }, Side { key: "B".into(), players: vec![2] }]);
        let s = json!({"players": [{"id": 7, "order": 1}, {"id": 9, "order": 2, "team": null}]});
        assert_eq!(sides_of(&s).iter().map(|s| s.key.as_str()).collect::<Vec<_>>(), vec!["7", "9"]);
        assert_eq!(winners_of(&json!({"winners": ["9"]}), &sides_of(&s)), vec![1]);
    }

    #[test]
    fn history_is_what_came_before() {
        let board = |day: u64, cur: u64, units: Value| json!({"day": day, "player": cur, "state": {"day": day, "current": cur, "funds_per_property": 1000,
            "players": [{"id": 1, "funds": 3000, "eliminated": false}, {"id": 2, "funds": 500, "eliminated": false}],
            "buildings": [[0, 0, {"owner": 1, "terrain": 34}], [1, 0, {"owner": 2, "terrain": 133}]], "units": units}});
        let u = |o: u64, kind: &str, hp: u64| json!({"owner": o, "kind": kind, "hp": {"lo": hp, "hi": hp}});
        let mut b = vec![
            board(1, 1, json!({"1": u(1, "Tank", 100), "2": u(1, "Infantry", 50), "3": u(1, "Infantry", 40), "4": u(2, "Tank", 100)})),
            // player 1 shot the enemy Tank down to 30 (its own to 90) and joined its Infantry
            board(1, 2, json!({"1": u(1, "Tank", 90), "2": u(1, "Infantry", 90), "4": u(2, "Tank", 30)})),
            board(2, 1, json!({"1": u(1, "Tank", 90), "2": u(1, "Infantry", 90)})),
        ];
        for d in 2..9 {
            b.push(board(d, 2, json!({})));
            b.push(board(d + 1, 1, json!({})));
        }
        let mut with = b.clone();
        add_history(&mut with);
        assert!(with[0].get("history").is_none());
        let h = &with[1]["history"][0];
        assert_eq!((&h["day"], &h["player"]), (&json!(1), &json!(1)));
        let p = |i: usize, k: &str| h["players"][i][k].as_f64().unwrap();
        assert_eq!((p(0, "funds"), p(0, "army"), p(0, "income")), (3000.0, 7900.0, 1000.0));
        assert_eq!((p(1, "army"), p(1, "income")), (7000.0, 0.0)); // a Com Tower pays nothing
        assert!(close(p(0, "lost"), 700.0 + 400.0 - 400.0)); // the join isn't a loss
        assert!(close(p(1, "lost"), 4900.0));
        assert_eq!(with[2]["history"].as_array().unwrap().len(), 2); // newest first
        assert_eq!(with[2]["history"][0]["player"], json!(2));
        // it stops at the mover's own turn, HISTORY_ROUNDS back
        let last = with.last().unwrap()["history"].as_array().unwrap();
        assert_eq!(last.len(), 2 * HISTORY_ROUNDS);
        assert_eq!(last.last().unwrap()["player"], json!(1));
        // the rest of the board is as it was
        for (a, mut c) in b.into_iter().zip(with) {
            c.as_object_mut().unwrap().remove("history");
            assert_eq!(a, c);
        }
    }

    fn wat(src: &str) -> Vec<u8> {
        wat::parse_str(src).unwrap()
    }

    const OK: &str = r#"(module
        (memory (export "memory") 1)
        (func (export "predict_alloc") (param i32) (result i32) i32.const 1024)
        (func (export "predict") (param i32 i32) (result i32)
            (f64.store (i32.const 64) (f64.const 3))
            (f64.store (i32.const 72) (f64.const 1))
            i32.const 64))"#;

    #[test]
    fn abi_round_trip() {
        let m = Model::new(&wat(OK), Limits::default()).unwrap();
        assert_eq!(m.predict_raw(b"{}", 2).unwrap(), vec![3.0, 1.0]);
        let p = m.predict(b"{\"sides\":[]}", 2).unwrap();
        assert!(close(p[0], 0.75));
        assert_eq!(m.sha256.len(), 64);
    }

    #[test]
    fn sandbox_rejects_any_import() {
        for imp in [r#"(import "wasi_snapshot_preview1" "clock_time_get" (func (param i32 i64 i32) (result i32)))"#,
                    r#"(import "libaw" "ask" (func (param i32 i32) (result i64)))"#,
                    r#"(import "env" "memory" (memory 1))"#] {
            let src = OK.replacen("(module", &format!("(module {imp}"), 1);
            let e = Model::new(&wat(&src), Limits::default()).err().expect("must be refused");
            assert!(e.contains("may import nothing"), "{e}");
        }
        // missing or mistyped exports
        let e = Model::new(&wat(r#"(module (memory (export "memory") 1))"#), Limits::default()).err().unwrap();
        assert!(e.contains("predict_alloc"), "{e}");
        let bad = OK.replace("(func (export \"predict\") (param i32 i32) (result i32)", "(func (export \"predict\") (param i32) (result i32)");
        assert!(Model::new(&wat(&bad), Limits::default()).is_err());
    }

    #[test]
    fn runaway_model_is_a_fault() {
        let spin = r#"(module (memory (export "memory") 1)
            (func (export "predict_alloc") (param i32) (result i32) i32.const 0)
            (func (export "predict") (param i32 i32) (result i32) (loop (br 0)) i32.const 0))"#;
        let m = Model::new(&wat(spin), Limits { fuel: 1_000_000, memory: 1 << 20 }).unwrap();
        assert_eq!(m.predict_raw(b"{}", 2).unwrap_err(), "out of fuel");
        assert_eq!(m.predict(b"{}", 2), None);
    }
}

// ---------------------------------------------------------------------------------------------
// The command line: arena predict check | run | dump | score

fn die(msg: &str) -> ! {
    eprintln!("arena predict: {msg}");
    std::process::exit(2)
}

fn read_json(path: &str) -> Value {
    let b = std::fs::read(path).unwrap_or_else(|e| die(&format!("{path}: {e}")));
    serde_json::from_slice(&b).unwrap_or_else(|e| die(&format!("{path}: {e}")))
}

fn game_dirs(root: &str) -> Vec<std::path::PathBuf> {
    let p = std::path::Path::new(root);
    if p.join("meta.json").exists() {
        return vec![p.to_path_buf()];
    }
    let mut v: Vec<_> = std::fs::read_dir(p).unwrap_or_else(|e| die(&format!("{root}: {e}")))
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|d| d.join("meta.json").exists())
        .collect();
    v.sort();
    v
}

/// A registry: a JSON list of entrants, each {"name", "author", "wasm" (path, relative to the
/// registry's folder unless absolute), "sha256", "submitted" (RFC 3339), "kind" ("entry" or
/// "baseline"), "source", "note"}.
fn registry(path: &str) -> Vec<Value> {
    let base = std::path::Path::new(path).parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let v = read_json(path);
    let mut out = vec![];
    for mut e in v.as_array().cloned().unwrap_or_else(|| die(&format!("{path}: a registry is a list"))) {
        if let Some(w) = e["wasm"].as_str() {
            let p = std::path::Path::new(w);
            let full = if p.is_absolute() { p.to_path_buf() } else { base.join(p) };
            e["wasm_path"] = json!(full.to_string_lossy());
        }
        out.push(e);
    }
    out
}

pub fn cli(args: &[String]) -> i32 {
    let usage = "usage:\n  arena predict check MODEL.wasm...\n  arena predict run MODEL.wasm GAME_DIR\n  arena predict dump GAMES_DIR --out BOARDS.jsonl\n  arena predict score --registry models/models.json [--registry R2.json] --config models/scoring.json --games DIR [--extra EXHIBITION.json]... [--cache CACHE.jsonl] [--need NEED.txt] --out RESULTS.json\n\n  --need: games whose turns a model still needs but the folder lacks (meta.json alone) are listed there, one id a line.";
    let Some(cmd) = args.first() else { die(usage) };
    let rest = &args[1..];
    match cmd.as_str() {
        "check" => {
            let mut bad = 0;
            for f in rest {
                let wasm = std::fs::read(f).unwrap_or_else(|e| die(&format!("{f}: {e}")));
                match Model::new(&wasm, Limits::default()) {
                    Ok(m) => println!("{f}: ok, sha256 {}", m.sha256),
                    Err(e) => {
                        println!("{f}: refused: {e}");
                        bad += 1;
                    }
                }
            }
            (bad > 0) as i32
        }
        "run" => {
            let (Some(w), Some(d)) = (rest.first(), rest.get(1)) else { die(usage) };
            let m = Model::new(&std::fs::read(w).unwrap_or_else(|e| die(&e.to_string())), Limits::default()).unwrap_or_else(|e| die(&e));
            let g = read_game(std::path::Path::new(d)).unwrap_or_else(|e| die(&e));
            for (i, b) in g.boards.iter().enumerate() {
                let n = b["sides"].as_array().map_or(0, Vec::len);
                let keys: Vec<&str> = b["sides"].as_array().unwrap().iter().map(|s| s["key"].as_str().unwrap_or("?")).collect();
                let r = m.predict_raw(&serde_json::to_vec(b).unwrap(), n);
                match r.as_ref().ok().and_then(|v| normalize(v)) {
                    Some(p) => println!("turn {:>3} day {:>2}: {}", i + 1, b["day"], keys.iter().zip(&p).map(|(k, p)| format!("{k} {:.3}", p)).collect::<Vec<_>>().join("  ")),
                    None => println!("turn {:>3}: fault: {:?}", i + 1, r),
                }
            }
            0
        }
        "dump" => {
            let src = rest.first().unwrap_or_else(|| die(usage));
            let out = rest.iter().position(|a| a == "--out").and_then(|i| rest.get(i + 1)).unwrap_or_else(|| die(usage));
            use std::io::Write;
            let mut f = std::io::BufWriter::new(std::fs::File::create(out).unwrap_or_else(|e| die(&e.to_string())));
            for d in game_dirs(src) {
                let g = match read_game(&d) { Ok(g) => g, Err(e) => { eprintln!("{e}"); continue; } };
                for (i, b) in g.boards.iter().enumerate() {
                    let sides: Vec<Side> = b["sides"].as_array().unwrap().iter().map(|s| Side { key: s["key"].as_str().unwrap_or("").into(), players: s["players"].as_array().unwrap().iter().filter_map(Value::as_u64).collect() }).collect();
                    let w = winners_of(&g.meta, &sides);
                    let line = json!({"game": g.id(), "ended": g.meta["ended"], "turn": i + 1, "turns": g.boards.len(), "winners": w, "board": b});
                    writeln!(f, "{}", line).unwrap();
                }
            }
            0
        }
        "score" => score_cmd(rest),
        _ => die(usage),
    }
}

fn score_cmd(args: &[String]) -> i32 {
    let mut regs = vec![];
    let mut extras = vec![];
    let (mut config, mut games, mut cache, mut out, mut need) = (None, None, None, None, None);
    let mut i = 0;
    while i < args.len() {
        let v = args.get(i + 1).cloned().unwrap_or_else(|| die(&format!("{} needs a value", args[i])));
        match args[i].as_str() {
            "--registry" => regs.push(v),
            "--extra" => extras.push(v),
            "--config" => config = Some(v),
            "--games" => games = Some(v),
            "--cache" => cache = Some(v),
            "--out" => out = Some(v),
            "--need" => need = Some(v),
            a => die(&format!("unknown option {a}")),
        }
        i += 2;
    }
    let config = read_json(&config.unwrap_or_else(|| die("--config")));
    let games = games.unwrap_or_else(|| die("--games"));
    let out = out.unwrap_or_else(|| die("--out"));
    let snapshot = config["public_dataset_snapshot"].as_str().map(str::to_string);
    let min_games = config["min_games"].as_u64().unwrap_or(50) as usize;

    // Entrants: sandboxed modules from the registries, then exhibition entrants with their own predictions.
    struct Entrant {
        meta: Value,
        model: Option<Model>,
        /// game id -> turn (1-based) -> side key -> p, for exhibition entrants
        preds: BTreeMap<String, BTreeMap<usize, BTreeMap<String, f64>>>,
        scores: Vec<(String, String, GameScore)>, // (source, game id, score)
        error: Option<String>,
    }
    let mut ents: Vec<Entrant> = vec![];
    for r in &regs {
        for e in registry(r) {
            let mut ent = Entrant { meta: e.clone(), model: None, preds: BTreeMap::new(), scores: vec![], error: None };
            match e["wasm_path"].as_str().map(std::fs::read) {
                Some(Ok(b)) => match Model::new(&b, Limits::default()) {
                    Ok(m) if e["sha256"].as_str().map_or(true, |s| s.eq_ignore_ascii_case(&m.sha256)) => ent.model = Some(m),
                    Ok(m) => ent.error = Some(format!("sha256 is {}, the registry says {}", m.sha256, e["sha256"])),
                    Err(err) => ent.error = Some(err),
                },
                Some(Err(err)) => ent.error = Some(format!("{}: {err}", e["wasm_path"])),
                None => ent.error = Some("no wasm".into()),
            }
            if let Some(err) = &ent.error {
                eprintln!("{}: {err}", e["name"]);
            }
            ents.push(ent);
        }
    }
    for x in &extras {
        let v = read_json(x);
        let start = ents.len();
        for e in v["entrants"].as_array().cloned().unwrap_or_default() {
            ents.push(Entrant { meta: e, model: None, preds: BTreeMap::new(), scores: vec![], error: None });
        }
        for p in v["predictions"].as_array().cloned().unwrap_or_default() {
            let Some(k) = ents[start..].iter().position(|e| e.meta["name"] == p["entrant"]) else { continue };
            let game = match &p["game"] { Value::String(s) => s.clone(), v => v.to_string() };
            let probs: BTreeMap<String, f64> = p["probs"].as_object().map(|o| o.iter().filter_map(|(k, v)| v.as_f64().map(|f| (k.clone(), f))).collect()).unwrap_or_default();
            ents[start + k].preds.entry(game).or_default().insert(p["turn"].as_u64().unwrap_or(1) as usize, probs);
        }
    }

    // The cache of (module sha256, game id) -> score, so a nightly run scores only new games.
    let mut cached: BTreeMap<String, GameScore> = BTreeMap::new();
    if let Some(c) = &cache {
        if let Ok(t) = std::fs::read_to_string(c) {
            for l in t.lines() {
                if let Ok(v) = serde_json::from_str::<Value>(l) {
                    if let (Some(k), Some(g)) = (v["key"].as_str(), GameScore::from_json(&v["score"])) {
                        cached.insert(k.to_string(), g);
                    }
                }
            }
        }
    }
    let mut fresh: Vec<(String, GameScore)> = vec![];

    let mut scored_games = vec![];
    let mut needed: Vec<String> = vec![];
    let dirs = game_dirs(&games);
    eprintln!("{} games, {} entrants", dirs.len(), ents.len());
    for d in dirs {
        let meta: Value = match std::fs::read(d.join("meta.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()) { Some(m) => m, None => continue };
        if meta["winners"].as_array().is_none() {
            continue; // no recorded result
        }
        let id = match &meta["id"] { Value::String(s) => s.clone(), v => v.to_string() };
        let wanted: Vec<usize> = (0..ents.len()).filter(|&k| {
            let e = &ents[k];
            e.error.is_none() && eligible(&meta, e.meta["submitted"].as_str().unwrap_or(""), snapshot.as_deref())
                && (e.model.is_some() || e.preds.contains_key(&id))
        }).collect();
        if wanted.is_empty() {
            continue;
        }
        let need_boards = wanted.iter().any(|&k| ents[k].model.as_ref().map_or(false, |m| !cached.contains_key(&format!("{}|{id}", m.sha256))));
        let have_turns = !turn_files(&d).is_empty();
        if need_boards && !have_turns {
            needed.push(id.clone()); // a model still needs this game's turns: the caller fetches them and runs again
        }
        let boards: Vec<Value> = if need_boards && have_turns {
            match read_game(&d) { Ok(g) => g.boards, Err(e) => { eprintln!("{e}"); continue; } }
        } else {
            vec![]
        };
        // The sides, kept in meta.json once known, so a game whose scores are all cached needs no turns.
        let sides: Vec<Side> = match meta["sides"].as_array() {
            Some(a) => a.iter().map(|s| Side { key: s["key"].as_str().unwrap_or("").into(), players: s["players"].as_array().map(|p| p.iter().filter_map(Value::as_u64).collect()).unwrap_or_default() }).collect(),
            None => {
                let first = boards.first().cloned().or_else(|| read_first_board(&d));
                let Some(first) = first else { continue };
                let s = sides_of(&first["state"]);
                let mut m = meta.clone();
                m["sides"] = json!(s.iter().map(|x| json!({"key": x.key, "players": x.players})).collect::<Vec<_>>());
                let _ = std::fs::write(d.join("meta.json"), serde_json::to_vec(&m).unwrap());
                s
            }
        };
        if sides.len() < 2 {
            continue;
        }
        let t = target(sides.len(), &winners_of(&meta, &sides));
        let src = meta["source"].as_str().unwrap_or("other").to_string();
        let mut any = false;
        let bytes: Vec<Vec<u8>> = boards.iter().map(|b| serde_json::to_vec(b).unwrap()).collect();
        for k in wanted {
            let e = &mut ents[k];
            let g = if let Some(m) = &e.model {
                let key = format!("{}|{id}", m.sha256);
                if let Some(g) = cached.get(&key) {
                    g.clone()
                } else if bytes.is_empty() {
                    continue;
                } else {
                    let preds: Vec<Option<Vec<f64>>> = bytes.iter().map(|b| m.predict(b, sides.len())).collect();
                    let g = score_game(&preds, &t);
                    fresh.push((key.clone(), g.clone()));
                    cached.insert(key, g.clone());
                    g
                }
            } else {
                let per = &e.preds[&id];
                let preds: Vec<Option<Vec<f64>>> = per.values().map(|pm| normalize(&sides.iter().map(|s| pm.get(&s.key).copied().unwrap_or(f64::NAN)).collect::<Vec<_>>())).collect();
                score_game(&preds, &t)
            };
            e.scores.push((src.clone(), id.clone(), g));
            any = true;
        }
        if !any {
            continue;
        }
        scored_games.push(json!({"id": id, "source": src, "link": meta["link"], "ended": meta["ended"]}));
    }
    if let Some(n) = &need {
        std::fs::write(n, needed.iter().map(|x| format!("{x}\n")).collect::<String>()).unwrap_or_else(|e| die(&format!("{n}: {e}")));
    }
    if let Some(c) = &cache {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(c).unwrap_or_else(|e| die(&format!("{c}: {e}")));
        for (k, g) in &fresh {
            writeln!(f, "{}", json!({"key": k, "score": g.to_json()})).unwrap();
        }
    }

    let mut entrants = vec![];
    for e in &ents {
        let pairs: Vec<(&str, &GameScore)> = e.scores.iter().map(|(s, _, g)| (s.as_str(), g)).collect();
        let mut s = summarize(&pairs);
        let kind = e.meta["kind"].as_str().unwrap_or(if e.model.is_some() { "entry" } else { "exhibition" });
        s["name"] = e.meta["name"].clone();
        s["author"] = e.meta["author"].clone();
        s["kind"] = json!(kind);
        s["sandboxed"] = json!(e.model.is_some() || e.error.is_some());
        s["submitted"] = e.meta["submitted"].clone();
        s["sha256"] = e.meta["sha256"].clone();
        s["source"] = e.meta["source"].clone();
        s["note"] = e.meta["note"].clone();
        s["via"] = e.meta["via"].clone();
        s["ranked"] = json!(kind == "entry" && e.error.is_none() && e.scores.len() >= min_games);
        if let Some(err) = &e.error {
            s["error"] = json!(err);
        }
        s["games_list"] = json!(e.scores.iter().map(|(_, id, _)| id).collect::<Vec<_>>());
        entrants.push(s);
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let (y, m, d) = civil_from_days(now.div_euclid(86400));
    let secs = now.rem_euclid(86400);
    let doc = json!({
        "format": "libaw-predict-results", "version": 1,
        "generated": format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", secs / 3600, secs / 60 % 60, secs % 60),
        "config": config, "clip": CLIP,
        "entrants": entrants, "games": scored_games,
    });
    std::fs::write(&out, serde_json::to_vec_pretty(&doc).unwrap()).unwrap_or_else(|e| die(&format!("{out}: {e}")));
    eprintln!("wrote {out}: {} games scored, {} new (model, game) scores", doc["games"].as_array().unwrap().len(), fresh.len());
    0
}

/// The first turn's board alone (for a game whose scores are all cached).
fn read_first_board(dir: &std::path::Path) -> Option<Value> {
    let names = turn_files(dir);
    let v: Value = serde_json::from_slice(&read_maybe_gz(&dir.join(names.first()?)).ok()?).ok()?;
    let sb = if v.get("gameState").is_some() { libaw::storyboard::from_awbw_turn(&v) } else { v };
    Some(board_of(&sb).0)
}
