//! The public rerun of a verified game (docs/verified-bots.md, "Verifying a game"; the formats are
//! in docs/observations.md). Given the referee's record of a game and the signed transcript of
//! each verified seat, it replays the game on libaw and, at every move:
//!
//! - for a verified seat's decision, recomputes the canonical observation the seat should have been
//!   sent (libaw::obs) and checks its SHA-256 against the one the seat signed, and checks that the
//!   action the referee applied is the one the seat signed (or that a strike was a strike);
//! - checks the action is legal for the seat to move, on what it could see;
//! - applies it with the game's dice and checks the state hash the record commits to.
//!
//! With `--bots` (`rerun_with_bots`), each open seat's module is run again too: at every one of the
//! seat's decisions (all but forced ends of turn) it is asked on the same view, in the same
//! sandbox and on the same fuel as in the game, and must pick the action the record applied (its
//! fault, the end of its turn). Open bots are deterministic by construction, so this checks the
//! open seats' moves themselves, not just that they were legal.
//!
//! A record with a `clock` was played with a time limit (docs/observations.md, "The time limit").
//! After every move the rerun adds up a verified seat's time from its signed entries, and the first
//! seat past the limit must have lost there: a game that went on, or a loss on time the times don't
//! show, fails. An open seat has a limit on fuel for the whole game instead (`open_fuel`), judged the
//! same way from the fuel in the record, which `--bots` recomputes.
//!
//! At the end it checks the result and the final state, and that every signed decision was used.
//! The transcripts' signatures and their binding to the commitment, the game and the seat are
//! `sealed/verify`'s job; `arena rerun` runs it on each transcript (see main.rs), and here checks
//! only that each entry's hash chain link is what the signed head covers.

use crate::bot::WasmBot;
use crate::obs::observation_bytes;
use libaw::actions::Action;
use libaw::obs::{ObsSettings, OBS_VERSION};
use libaw::{fog, sim, view, PlayerId, State};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub const RECORD_FORMAT: &str = "libaw-arena-referee-record";
pub const RECORD_VERSION: u64 = 1;
/// A record whose observations were made before the canonical format: everything but the
/// observation hashes can be checked.
pub const PRE_CANONICAL: &str = "pre-canonical";
pub const TRANSCRIPT_VERSION: &str = "awbw-cs-transcript-v1";
/// The same with the bot's time in every entry, which a record's `clock` is judged by.
pub const TRANSCRIPT_VERSION_TIMED: &str = "awbw-cs-transcript-v2";

/// A reply that takes the referee longer than this to get is late, in a season without a time limit for the game (docs/seasons.md).
pub const LATE_MS: u64 = 120_000;

/// A record's dice, by its `luck`.
pub enum Dice {
    Xorshift(Xorshift),
    ChaCha(arena_dice::Dice),
}
impl Dice {
    pub fn of(rec: &Value) -> Result<Dice, String> {
        match rec["luck"].as_str() {
            Some("xorshift64*") => Ok(Dice::Xorshift(Xorshift::new(rec["seed"].as_u64().ok_or("no seed")?))),
            Some(arena_dice::LUCK) => Ok(Dice::ChaCha(rec["seed"].as_str().and_then(arena_dice::Dice::from_hex).ok_or("no seed: these dice take 64 lowercase hex digits")?)),
            _ => Err(format!("luck {} isn't one this rerun knows (xorshift64*, {})", rec["luck"], arena_dice::LUCK)),
        }
    }
    pub fn roll(&mut self, lo: i32, hi: i32) -> i32 {
        match self {
            Dice::Xorshift(d) => d.roll(lo, hi),
            Dice::ChaCha(d) => d.roll(lo, hi),
        }
    }
}

/// A record's `draw` (docs/observations.md): that its seed comes from the secret that `secret_sha256` names and the drand
/// round's randomness, for the game `name`. Gives the line to print. The round itself is anyone's to look up.
pub fn drawn(rec: &Value) -> Result<String, String> {
    let d = &rec["draw"];
    let bytes = |k: &str| d[k].as_str().and_then(arena_dice::unhex).ok_or(format!("draw: {k} isn't 64 lowercase hex digits"));
    let (secret, randomness) = (bytes("secret")?, bytes("randomness")?);
    let (Some(round), Some(name)) = (d["round"].as_u64(), d["name"].as_str()) else { return Err("draw: needs a round and a name".into()) };
    if d["chain"] != crate::referee::DRAND_CHAIN {
        return Err(format!("draw: {} isn't drand's quicknet", d["chain"]));
    }
    if d["secret_sha256"] != arena_dice::commitment(secret) {
        return Err(format!("draw: the secret isn't the one that was committed to ({})", d["secret_sha256"]));
    }
    if rec["luck"] != arena_dice::LUCK || rec["seed"] != arena_dice::hex(&arena_dice::drawn(secret, randomness, name)) {
        return Err(format!("draw: the seed doesn't come from this secret and randomness for {name}"));
    }
    Ok(format!("the seed comes from the secret committed to as {} and drand round {round}, for {name}; compare the round's randomness, {}, at https://api.drand.sh/{}/public/{round}",
        arena_dice::commitment(secret), arena_dice::hex(&randomness), crate::referee::DRAND_CHAIN))
}

/// The referee's dice for records with `"luck": "xorshift64*"`: xorshift64* from the game's seed
/// (0 is taken as 1), and a roll in lo..=hi is lo + next() mod (hi - lo + 1).
pub struct Xorshift(u64);
impl Xorshift {
    pub fn new(seed: u64) -> Xorshift {
        Xorshift(seed.max(1))
    }
    pub fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    pub fn roll(&mut self, lo: i32, hi: i32) -> i32 {
        lo + (self.next_u64() % ((hi - lo + 1).max(1) as u64)) as i32
    }
}

/// sealed/transcript's ChainNext: SHA-256("awbw-cs-tx-v1" || prev || i (8 bytes, big-endian) ||
/// SHA-256(observation) || SHA-256(action)).
pub fn chain_next(prev: &[u8], i: u64, obs: &[u8], action: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"awbw-cs-tx-v1");
    h.update(prev);
    h.update(i.to_be_bytes());
    h.update(obs);
    h.update(Sha256::digest(action));
    h.finalize().into()
}

/// sealed/transcript's ChainNextTimed: the same under "awbw-cs-tx-v2", and then ms and api_ms (8 bytes each, big-endian).
pub fn chain_next_timed(prev: &[u8], i: u64, obs: &[u8], action: &[u8], ms: u64, api_ms: u64) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"awbw-cs-tx-v2");
    h.update(prev);
    h.update(i.to_be_bytes());
    h.update(obs);
    h.update(Sha256::digest(action));
    h.update(ms.to_be_bytes());
    h.update(api_ms.to_be_bytes());
    h.finalize().into()
}

/// An action in the contract's JSON, or why it isn't one or isn't legal. One that makes the engine panic isn't, as for the referee.
fn action_from_contract(s: &State, v: &Value) -> Result<Action, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| libaw::awbw::action_from_contract(s, v))).unwrap_or_else(|_| Err("the engine can't read this action".into()))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

/// What the rerun found: one line per check (`ok`, `FAIL`, `note`, `info`), and the first place
/// the record and the replay part ways.
#[derive(Default, Debug)]
pub struct Report {
    pub lines: Vec<String>,
    pub first_divergence: Option<String>,
    pub moves: usize,
    pub observations_checked: usize,
    /// Open seats' decisions re-executed with `--bots`, each the action the record applied.
    pub bot_decisions_checked: usize,
}

impl Report {
    pub fn ok(&self) -> bool {
        self.first_divergence.is_none()
    }
    fn check(&mut self, ok: bool, what: String) {
        self.lines.push(format!("{}  {what}", if ok { "ok  " } else { "FAIL" }));
        if !ok && self.first_divergence.is_none() {
            self.first_divergence = Some(what);
        }
    }
    fn fail(&mut self, what: String) {
        self.check(false, what)
    }
    fn note(&mut self, what: String) {
        self.lines.push(format!("note  {what}"));
    }
    fn info(&mut self, what: String) {
        self.lines.push(format!("info  {what}"));
    }
}

struct Entry {
    obs: String,
    action: String,
    /// The signed `ms` and `api_ms`; None in a version 1 transcript, which signs no times.
    time: Option<(u64, u64)>,
}

/// A record's time limit: a seat's time is its own thinking, plus its bot API's work over a free part.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clock {
    pub limit_ms: u64,
    pub api_free_ms: u64,
}

impl Clock {
    /// The record's `clock`: Ok(None) if it has none, Err if it isn't one this rerun can read.
    fn of(rec: &Value) -> Result<Option<Clock>, String> {
        match rec.get("clock").filter(|c| !c.is_null()) {
            None => Ok(None),
            Some(c) => match (c["limit_ms"].as_u64(), c["api_free_ms"].as_u64()) {
                (Some(limit_ms), Some(api_free_ms)) if limit_ms > 0 => Ok(Some(Clock { limit_ms, api_free_ms })),
                _ => Err(format!("clock {c}: needs whole numbers limit_ms (over 0) and api_free_ms")),
            },
        }
    }
    /// What counts against the limit of a seat's (ms, api_ms) so far.
    pub fn counted(&self, (ms, api_ms): (u64, u64)) -> u64 {
        ms.saturating_add(api_ms.saturating_sub(self.api_free_ms))
    }
    pub fn passed(&self, spent: (u64, u64)) -> bool {
        self.counted(spent) > self.limit_ms
    }
}

/// The result when `loser` runs out of time ("time") or fuel ("fuel"), or gives no answer ("no answer"): its team loses, every other team wins.
pub fn loss(s: &State, loser: PlayerId, reason: &str) -> Value {
    let team = s.player(loser).map(|p| p.team.clone()).unwrap_or_default();
    let (l, w): (Vec<_>, Vec<_>) = s.players.iter().partition(|p| p.team == team);
    let ids = |v: Vec<&libaw::Player>| v.iter().map(|p| p.id.to_string()).collect::<Vec<_>>();
    json!({"winners": ids(w), "losers": ids(l), "reason": reason, "day": s.day})
}

/// A version 2 transcript's signed summary (sealed/transcript's Summary); Null in version 1.
fn summary(tx: &Value) -> Value {
    tx["summary"].as_str().and_then(|t| serde_json::from_str(t).ok()).unwrap_or(Value::Null)
}

/// Reads one seat's transcript and checks the parts that need no signature check: the version, the
/// game and seat, the indices and every chain link up to the signed head.
fn read_transcript(r: &mut Report, seat: PlayerId, game: &str, tx: &Value) -> Option<Vec<Entry>> {
    let who = format!("seat {seat} transcript");
    let timed = tx["version"] == TRANSCRIPT_VERSION_TIMED;
    if !timed && tx["version"] != TRANSCRIPT_VERSION {
        r.fail(format!("{who}: version {} is neither {TRANSCRIPT_VERSION} nor {TRANSCRIPT_VERSION_TIMED}", tx["version"]));
        return None;
    }
    let mut spent = 0u64;
    r.check(tx["game"] == game, format!("{who}: game {} (the record's is {game:?})", tx["game"]));
    r.check(tx["seat"].as_str() == Some(seat.to_string().as_str()), format!("{who}: seat {}", tx["seat"]));
    let mut prev = vec![0u8; 32];
    let mut out = vec![];
    let mut bad = None;
    for (k, e) in tx["entries"].as_array().map(Vec::as_slice).unwrap_or(&[]).iter().enumerate() {
        let (Some(obs), Some(action)) = (e["obs_sha256"].as_str(), e["action"].as_str()) else {
            bad.get_or_insert(format!("entry {k}: no obs_sha256 or action"));
            continue;
        };
        let head = unhex(obs).filter(|o| o.len() == 32).and_then(|o| match (timed, e["ms"].as_u64(), e["api_ms"].as_u64()) {
            (true, Some(ms), Some(api)) => {
                spent = spent.saturating_add(ms);
                Some(chain_next_timed(&prev, k as u64, &o, action.as_bytes(), ms, api))
            }
            // Version 1 signs no times, so an entry that shows one isn't as it was signed.
            (false, ..) if e.get("ms").is_none() && e.get("api_ms").is_none() => Some(chain_next(&prev, k as u64, &o, action.as_bytes())),
            _ => None,
        });
        match head {
            Some(h) if e["i"] == k && e["chain"] == hex(&h) => prev = h.to_vec(),
            _ => {
                bad.get_or_insert(format!("entry {k}: index or chain link doesn't match"));
            }
        }
        let time = if timed { e["ms"].as_u64().zip(e["api_ms"].as_u64()) } else { None };
        out.push(Entry { obs: obs.to_string(), action: action.to_string(), time });
    }
    // Version 2 signs its end, and what else it says of it, as one text.
    if timed {
        let sum = summary(tx);
        r.check(sum["end"].is_string() && sum["end"] == tx["end"], format!("{who}: the signed summary's end {} is the transcript's {}", sum["end"], tx["end"]));
    }
    match bad {
        Some(b) => r.fail(format!("{who}: {b}")),
        None => r.check(tx["chain"] == hex(&prev), format!("{who}: {} entries, every chain link up to the signed head {}", out.len(), tx["chain"].as_str().unwrap_or("?"))),
    }
    if timed {
        r.info(format!("{who}: the bot's signed time is {:.3} s in all", spent as f64 / 1000.0));
    }
    Some(out)
}

/// The number a record's game id ends in.
fn number(rec: &Value) -> Option<u64> {
    let id = rec["game"].as_str()?;
    id[id.trim_end_matches(|c: char| c.is_ascii_digit()).len()..].parse().ok()
}

/// Published rules (seasons/league.json) for the games numbered `first` to `last`.
pub struct Rules {
    first: u64,
    last: u64,
    max_days: Value,
    think_ms: Value,
    clock: Value,
    open_fuel: Value,
    turn_ms: Value,
    /// Whether units may attack Pipe Seams, and which units nobody builds: null in rules that don't say.
    seams: Value,
    banned: Value,
    /// The dice: null in rules that don't say, for the old ones. And what a game's seed is drawn for: {"name", "base"}, the
    /// name before its number, which is a tenth of the record's past `base`.
    luck: Value,
    draw: Value,
    untimed: BTreeMap<String, String>,
}

impl Rules {
    pub fn read(json: &str) -> Result<Vec<Rules>, String> {
        let v: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
        v["rules"].as_array().ok_or("no \"rules\"")?.iter().map(|x| {
            let game = |i: usize| x["games"][i].as_u64().ok_or(format!("games {}: needs a first and a last number", x["games"]));
            Clock::of(x)?.ok_or("rules without a clock")?;
            x["open_fuel"].as_u64().filter(|&n| n > 0).ok_or("rules without a fuel limit for open bots (open_fuel)")?;
            let untimed = x["untimed"].as_object().into_iter().flatten().map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string())).collect();
            Ok(Rules { first: game(0)?, last: game(1)?, max_days: x["max_days"].clone(), think_ms: x["think_ms"].clone(), clock: x["clock"].clone(), open_fuel: x["open_fuel"].clone(), turn_ms: x["turn_ms"].clone(), seams: x["seams"].clone(), banned: x["banned"].clone(), luck: x["luck"].clone(), draw: x["draw"].clone(), untimed })
        }).collect()
    }

    /// Whether these are the rules of `rec`'s game, by the number its id ends in. A sealed seat signs that id.
    pub fn cover(&self, rec: &Value) -> bool {
        number(rec).is_some_and(|n| (self.first..=self.last).contains(&n))
    }

    /// Checks that `rec` was played by these rules, and that no seat escaped the time limit but the ones they name.
    pub fn check(&self, rec: &Value, txs: &BTreeMap<PlayerId, Value>, r: &mut Report) {
        for (what, want) in [("clock", &self.clock), ("open_fuel", &self.open_fuel), ("max_days", &self.max_days), ("think_ms", &self.think_ms), ("turn_ms", &self.turn_ms), ("obs", &json!(OBS_VERSION))] {
            r.check(rec[what] == *want, format!("the published rules: {what} {want}; the record has {}", rec[what]));
        }
        let names = |v: &Value| v.as_array().map(|a| a.iter().map(Value::to_string).collect::<std::collections::BTreeSet<_>>());
        for (what, want) in [("seams", &self.seams), ("banned", &self.banned)].into_iter().filter(|(_, w)| !w.is_null()) {
            let has = &rec["start"][what];
            r.check(has == want || names(want).is_some() && names(has) == names(want), format!("the published rules: {what} {want}; the record's start has {has}"));
        }
        let luck = self.luck.as_str().unwrap_or("xorshift64*");
        r.check(rec["luck"] == luck, format!("the published rules: luck {luck:?}; the record has {}", rec["luck"]));
        if let (Some(name), Some(base)) = (self.draw["name"].as_str(), self.draw["base"].as_u64()) {
            let want = number(rec).and_then(|n| n.checked_sub(base)).map(|n| format!("{name}/{}", n / 10));
            r.check(rec["draw"]["name"].as_str() == want.as_deref(), format!("the published rules: a seed drawn for {}; the record's is for {}", want.as_deref().unwrap_or("?"), rec["draw"]["name"]));
        }
        for (p, seat) in rec["seats"].as_object().into_iter().flatten() {
            match seat["kind"].as_str() {
                Some("open") => {}
                Some("verified") => {
                    let Some(tx) = p.parse().ok().and_then(|p: PlayerId| txs.get(&p)) else { continue };
                    if tx["version"] == TRANSCRIPT_VERSION_TIMED {
                        continue;
                    }
                    match self.untimed.get(tx["commitment"].as_str().unwrap_or("")) {
                        Some(who) => r.note(format!("seat {p} had no time limit, which the published rules allow it: {who}")),
                        None => r.fail(format!("seat {p} had no time limit: its loader signs no times, and the published rules don't excuse it")),
                    }
                }
                k => r.fail(format!("seat {p} is of kind {k:?}, which the published rules don't allow: nothing shows its time")),
            }
        }
    }
}

/// How the game stands after a move: the record's `result` shape, or None while it goes on.
pub fn outcome(s: &State, max_days: u32) -> Option<Value> {
    let ids = |team: &dyn Fn(&str) -> bool| -> Vec<String> {
        s.players.iter().filter(|p| team(&p.team)).map(|p| p.id.to_string()).collect()
    };
    if let Some(w) = sim::winner(s) {
        return Some(json!({"winners": ids(&|t| t == w), "losers": ids(&|t| t != w), "reason": "rout or HQ", "day": s.day}));
    }
    if s.day > max_days {
        // The day limit: the team with the most properties wins; a tie is a draw.
        let mut count: BTreeMap<String, usize> = BTreeMap::new();
        for b in s.buildings.values() {
            if let Some(p) = b.owner.and_then(|o| s.player(o)) {
                *count.entry(p.team.clone()).or_default() += 1;
            }
        }
        let best = count.values().copied().max().unwrap_or(0);
        let top: Vec<&String> = count.iter().filter(|(_, &n)| n == best).map(|(t, _)| t).collect();
        let (w, l) = if top.len() == 1 {
            (ids(&|t| t == top[0].as_str()), ids(&|t| t != top[0].as_str()))
        } else {
            (vec![], ids(&|_| true))
        };
        return Some(json!({"winners": w, "losers": l, "reason": "day limit", "day": max_days}));
    }
    None
}

/// Replays `rec` (a referee record) against the verified seats' transcripts (`txs`, by seat).
pub fn rerun(rec: &Value, txs: &BTreeMap<PlayerId, Value>) -> Report {
    rerun_with_bots(rec, txs, &mut BTreeMap::new())
}

/// The libaw commit this tool is built with (Cargo.lock).
fn own_libaw() -> &'static str {
    include_str!("../../../Cargo.lock").split_once("collinjackson/libaw#").map_or("", |(_, c)| c.get(..40).unwrap_or(""))
}

/// For a mismatch that another libaw could explain: it may hash the state differently, and a module pays fuel by the byte
/// for the host's answers, which can be longer.
fn other_libaw(rec: &Value) -> String {
    match rec["libaw"].as_str() {
        Some(c) if !own_libaw().starts_with(c) => format!(" (the game was played with libaw {c} and this tool has {}: hashes and fuel compare for certain only on the same one, docs/verified-bots.md)", own_libaw()),
        None => format!(" (the record doesn't say which libaw the game was played with; this tool has {})", own_libaw()),
        _ => String::new(),
    }
}

/// `rerun`, and re-executes the open seats' modules (`bots`, by seat): each of an open seat's
/// decisions must be the one the record applied. Every open seat needs a module once any is given.
pub fn rerun_with_bots(rec: &Value, txs: &BTreeMap<PlayerId, Value>, bots: &mut BTreeMap<PlayerId, WasmBot>) -> Report {
    let mut r = Report::default();
    if rec["format"] != RECORD_FORMAT || rec["version"] != RECORD_VERSION {
        r.fail(format!("not a {RECORD_FORMAT} v{RECORD_VERSION} record (format {}, version {})", rec["format"], rec["version"]));
        return r;
    }
    let game = rec["game"].as_str().unwrap_or("").to_string();
    let obs_version = rec["obs"].as_str().unwrap_or("");
    let check_obs = match obs_version {
        OBS_VERSION => true,
        PRE_CANONICAL if txs.values().any(|t| t["version"] == TRANSCRIPT_VERSION_TIMED) => {
            r.fail("observations: the record calls them pre-canonical, but a loader that signs times came after canonical ones".into());
            return r;
        }
        PRE_CANONICAL => {
            r.note("observations: pre-canonical (the game was played before canonical observations), so their hashes can't be recomputed; everything else is checked".into());
            false
        }
        o => {
            r.fail(format!("observations: unknown format {o:?} (this rerun knows {OBS_VERSION})"));
            return r;
        }
    };
    let mut dice = match Dice::of(rec) {
        Ok(d) => d,
        Err(e) => {
            r.fail(e);
            return r;
        }
    };
    let mut s: State = match serde_json::from_value(rec["start"].clone()) {
        Ok(s) => s,
        Err(e) => {
            r.fail(format!("start: {e}"));
            return r;
        }
    };
    if !rec["draw"].is_null() {
        match drawn(rec) {
            Ok(l) => r.info(l),
            Err(e) => r.fail(e),
        }
    }
    let max_days = rec["max_days"].as_u64().unwrap_or(30) as u32;
    let set = ObsSettings { game: game.clone(), think_ms: rec["think_ms"].as_u64().unwrap_or(0), turn_ms: rec["turn_ms"].as_u64() };
    r.info(format!("game {game}, seed {}, day limit {max_days}, observations {obs_version}, think_ms {}", rec["seed"], set.think_ms));

    let seats = rec["seats"].as_object().cloned().unwrap_or_default();
    let verified: Vec<PlayerId> = seats.iter().filter(|(_, v)| v["kind"] == "verified").filter_map(|(k, _)| k.parse().ok()).collect();
    let mut entries: BTreeMap<PlayerId, Vec<Entry>> = BTreeMap::new();
    for &p in &verified {
        match txs.get(&p) {
            Some(tx) => {
                if let Some(e) = read_transcript(&mut r, p, &game, tx) {
                    entries.insert(p, e);
                }
            }
            None => r.fail(format!("seat {p} is verified, but no transcript was given for it")),
        }
        // What the referee told this seat's loader of the game before the first decision.
        let tx = txs.get(&p).unwrap_or(&Value::Null);
        let sum = summary(tx);
        for (k, v) in sum["terms"].as_object().into_iter().flatten() {
            r.check(rec[k] == *v, format!("seat {p}: signed before the first decision: {k} {v}; the record has {}", rec[k]));
        }
        if tx["version"] == TRANSCRIPT_VERSION_TIMED && !sum["terms"].is_object() {
            r.note(format!("seat {p}: the referee gave its loader no terms, so nothing signed before the game says what its limits were"));
        }
        // Without a time limit a bot that stops answering is struck instead, and the game goes on.
        let lost = rec["result"]["reason"] == "no answer" && rec["result"]["losers"].as_array().is_some_and(|l| l.contains(&json!(p.to_string())));
        if !sum["unanswered"].is_null() && !lost {
            let what = format!("seat {p}: its loader signed a position that got no answer, but the record doesn't say that it lost for that");
            if rec["clock"].is_null() { r.note(what) } else { r.fail(what) }
        }
    }
    for p in txs.keys().filter(|p| !verified.contains(p)) {
        r.fail(format!("a transcript was given for seat {p}, which the record doesn't list as verified"));
    }
    let open: Vec<PlayerId> = seats.iter().filter(|(_, v)| v["kind"] == "open").filter_map(|(k, _)| k.parse().ok()).collect();
    if !bots.is_empty() {
        for p in &open {
            match bots.get(p) {
                Some(b) => r.info(format!("seat {p} ({}): re-executing module {} (sha256 {})", seats[&p.to_string()]["name"].as_str().unwrap_or("?"), b.name, b.hash)),
                None => r.fail(format!("seat {p} is open, but no module was given for it")),
            }
        }
        for p in bots.keys().filter(|p| !open.contains(p)) {
            r.fail(format!("a module was given for seat {p}, which the record doesn't list as open"));
        }
    }
    let clock = match Clock::of(rec) {
        Ok(c) => c,
        Err(e) => {
            r.fail(e);
            return r;
        }
    };
    // Each seat's (ms, api_ms) so far, for the seats whose time is known.
    let mut spent: BTreeMap<PlayerId, (u64, u64)> = BTreeMap::new();
    if let Some(c) = clock {
        r.info(format!("time limit {:.3} s a seat, with {:.3} s of the bot API's work free", c.limit_ms as f64 / 1000.0, c.api_free_ms as f64 / 1000.0));
        for (p, es) in &entries {
            if es.iter().any(|e| e.time.is_none()) {
                r.note(format!("seat {p}: its loader signs no times, so the time limit doesn't apply to it"));
            }
        }
        for p in &open {
            r.info(format!("seat {p} is open: its limit is fuel, not time"));
        }
        for p in seats.iter().filter(|(_, v)| v["kind"] != "verified" && v["kind"] != "open").map(|(k, _)| k) {
            r.note(format!("seat {p} is neither sealed nor open: nothing shows its time, so the time limit doesn't apply to it"));
        }
    } else {
        r.note("no time limit: the record names none".into());
    }
    // The open seats' limit for the whole game, and what each has used of it.
    let open_fuel = match rec.get("open_fuel").filter(|f| !f.is_null()) {
        None => None,
        Some(f) => match f.as_u64().filter(|&n| n > 0) {
            Some(n) => Some(n),
            None => {
                r.fail(format!("open_fuel {f}: needs a whole number over 0"));
                return r;
            }
        },
    };
    let mut burnt: BTreeMap<PlayerId, u64> = BTreeMap::new();
    if !open.is_empty() {
        match open_fuel {
            Some(n) if bots.is_empty() => r.note(format!("fuel limit {n} for an open bot's whole game; the fuel in the record is the referee's count, which --bots confirms")),
            Some(n) => r.info(format!("fuel limit {n} for an open bot's whole game")),
            None => r.note("no fuel limit for an open bot's whole game: the record names none".into()),
        }
    }
    let mut bot_faults: BTreeMap<PlayerId, u64> = BTreeMap::new();
    let mut bot_fuel: BTreeMap<PlayerId, (u64, u64)> = BTreeMap::new();

    let mut next_decision: BTreeMap<PlayerId, u64> = BTreeMap::new();
    let mut in_turn = 0u32;
    let mut over: Option<Value> = None;
    let moves = rec["moves"].as_array().cloned().unwrap_or_default();
    let (mut late_strikes, mut early_strikes) = (0, 0);
    for (k, m) in moves.iter().enumerate() {
        let me = s.current;
        let at = format!("move {k} (day {}, seat {me})", s.day);
        if over.is_some() {
            r.fail(format!("{at}: comes after the game ended ({})", over.as_ref().map_or("", |o| o["reason"].as_str().unwrap_or(""))));
            break;
        }
        if m["seat"].as_u64() != Some(me as u64) {
            r.fail(format!("{at}: the record says seat {} moved on seat {me}'s turn", m["seat"]));
            break;
        }
        let view = fog::player_view(&s, me);
        let forced = m.get("forced").is_some_and(|f| !f.is_null());
        let strike = m["strike"].as_str();
        let a = match action_from_contract(&view, &m["action"]) {
            Ok(a) => a,
            Err(e) => {
                r.fail(format!("{at}: the applied action {} isn't legal for the seat on what it could see: {e}", m["action"]));
                break;
            }
        };
        if (forced || strike.is_some()) && a != Action::EndTurn {
            r.fail(format!("{at}: a forced or struck move must be the end of the turn, not {}", m["action"]));
            break;
        }
        if verified.contains(&me) && !forced {
            let want = next_decision.entry(me).or_default();
            let Some(i) = m["decision"].as_u64() else {
                r.fail(format!("{at}: a verified seat's move without a decision"));
                break;
            };
            if i != *want {
                r.fail(format!("{at}: decision {i}, expected decision {want} (each request is one decision, in order)"));
                break;
            }
            *want += 1;
            let at = format!("{at}, decision {i}");
            if let Some(es) = entries.get(&me) {
                match es.get(i as usize) {
                    None if strike.is_some() && clock.is_some() => {
                        r.fail(format!("{at}: struck without a signed reply ({}); with a time limit a bot that gives no answer loses the game there", strike.unwrap_or("")));
                        break;
                    }
                    None if strike.is_some() => r.note(format!("{at}: no signed reply (the referee's strike: {})", strike.unwrap_or(""))),
                    None => {
                        r.fail(format!("{at}: the transcript has no decision {i}"));
                        break;
                    }
                    Some(e) => {
                        if let Some((ms, api)) = e.time {
                            let t = spent.entry(me).or_default();
                            *t = (t.0.saturating_add(ms), t.1.saturating_add(api));
                        }
                        if check_obs {
                            let h = hex(&Sha256::digest(observation_bytes(&s, me, &set)));
                            r.observations_checked += 1;
                            if h != e.obs {
                                r.fail(format!("{at}: the observation the seat signed ({}) isn't the one recomputed from the game ({h}){}", e.obs, other_libaw(rec)));
                                break;
                            }
                        }
                        let signed = serde_json::from_str::<Value>(&e.action).map_err(|x| x.to_string()).and_then(|v| action_from_contract(&view, &v));
                        match (strike, signed) {
                            (None, Ok(b)) if b == a => {}
                            (None, Ok(_)) | (None, Err(_)) => {
                                r.fail(format!("{at}: the referee applied {} but the seat signed {}", m["action"], e.action));
                                break;
                            }
                            (Some(_), Err(_)) | (Some(_), Ok(Action::EndTurn)) => {}
                            (Some(w), Ok(_)) => {
                                // Only lateness justifies striking a legal reply. The signed time is the bot's side of
                                // it: the way to the referee and back isn't in it. With a time limit nothing does.
                                let took = e.time.map(|(ms, api)| ms.saturating_add(api));
                                let signed = took.map_or("its loader signs no times".to_string(), |t| format!("signed after {:.3} s", t as f64 / 1000.0));
                                if clock.is_some() {
                                    r.fail(format!("{at}: struck a legal, signed reply {} ({signed}; the referee's reason: {w}); a game with a time limit has no such strikes", e.action));
                                    break;
                                }
                                late_strikes += 1;
                                early_strikes += took.is_some_and(|t| t < LATE_MS) as usize;
                                r.note(format!("{at}: struck a legal reply {} ({signed}; the referee's reason: {w})", e.action));
                            }
                        }
                    }
                }
            }
        } else if m.get("decision").is_some_and(|d| !d.is_null()) && !verified.contains(&me) {
            r.fail(format!("{at}: a decision index on a seat that isn't verified"));
            break;
        }
        if open_fuel.is_some() && !forced && open.contains(&me) {
            let Some(used) = m["fuel"].as_u64() else {
                r.fail(format!("{at}: the game had a fuel limit, but the record has no fuel for this open seat's move"));
                break;
            };
            let f = burnt.entry(me).or_default();
            *f = f.saturating_add(used);
        }
        if let Some(bot) = bots.get_mut(&me).filter(|_| !forced && open.contains(&me)) {
            // The referee asks an open seat on its own view, and plays a fault (out of fuel, a
            // trap, a pick not in the list) as the end of its turn.
            let reply = bot.act(view.clone());
            let f = bot_fuel.entry(me).or_default();
            *f = (f.0 + reply.fuel_used, f.1.max(reply.fuel_used));
            if open_fuel.is_some() && m["fuel"] != reply.fuel_used {
                r.fail(format!("{at}: the record says this decision took {} fuel, but the seat's module, re-executed, takes {}{}", m["fuel"], reply.fuel_used, other_libaw(rec)));
                break;
            }
            let picked = match reply.action {
                Ok(Some(b)) => b,
                Ok(None) | Err(_) => {
                    *bot_faults.entry(me).or_default() += 1;
                    Action::EndTurn
                }
            };
            r.bot_decisions_checked += 1;
            if picked != a {
                r.fail(format!("{at}: the record applied {} but the seat's module, re-executed, picks {}", m["action"], libaw::awbw::action_to_contract(&picked)));
                break;
            }
        }
        // Apply it as the referee does.
        let refused = m.get("refused").is_some_and(|x| !x.is_null());
        let res = if forced {
            if in_turn != 400 {
                r.fail(format!("{at}: a forced end of the turn after {in_turn} actions (the limit is 400)"));
                break;
            }
            sim::step(&mut s, &Action::EndTurn, &mut |l: i32, _| l)
        } else {
            sim::step(&mut s, &a, &mut |l, h| dice.roll(l, h))
        };
        in_turn += 1;
        match (res, refused) {
            (Ok(()), false) => {}
            (Err(_), true) if forced => {}
            (Err(_), true) => {
                if a != Action::EndTurn {
                    let _ = sim::step(&mut s, &Action::EndTurn, &mut |l: i32, _| l);
                }
            }
            (Ok(()), true) => {
                r.fail(format!("{at}: the record says the engine refused {}, but it applies", m["action"]));
                break;
            }
            (Err(e), false) => {
                r.fail(format!("{at}: the engine refuses {}: {e}", m["action"]));
                break;
            }
        }
        if s.current != me || s.day != view.day {
            in_turn = 0;
        }
        let h = view::state_hash(&s);
        if m["state"] != h.as_str() {
            r.fail(format!("{at}: the state after {} is {h}, not the record's {}{}", m["action"], m["state"], other_libaw(rec)));
            break;
        }
        r.moves += 1;
        // A move that ends the game on the board counts, however long it took.
        over = outcome(&s, max_days).or_else(|| {
            if open_fuel.is_some_and(|n| burnt.get(&me).is_some_and(|&f| f > n)) {
                return Some(loss(&s, me, "fuel"));
            }
            clock?.passed(*spent.get(&me)?).then(|| loss(&s, me, "time"))
        });
        if refused && a == Action::EndTurn {
            break;
        }
    }
    if r.ok() {
        r.check(true, format!("{} moves replayed: each legal for its seat, the same state hash after each", r.moves));
        if check_obs {
            r.check(true, format!("{} observations recomputed, each the one its seat signed", r.observations_checked));
        }
        if !bots.is_empty() {
            r.check(true, format!("{} open-seat decisions re-executed, each the action the record applied", r.bot_decisions_checked));
            for (p, (total, most)) in &bot_fuel {
                r.info(format!("seat {p}: fuel {total} over its decisions, at most {most} in one"));
            }
            for (p, n) in &bot_faults {
                r.note(format!("seat {p}: {n} decisions where its module faulted (out of fuel, a trap or a pick not in the list), each played as the end of its turn"));
            }
        }
        for (&p, es) in &entries {
            let used = next_decision.get(&p).copied().unwrap_or(0) as usize;
            r.check(used == es.len(), format!("seat {p}: {used} decisions in the record, {} signed", es.len()));
        }
        if late_strikes > 0 {
            r.note(format!("{late_strikes} legal replies struck: only lateness justifies that, and a transcript can't show how long a reply was on its way"));
        }
        if early_strikes > 0 {
            r.note(format!("{early_strikes} of them were signed under {} s after the bot was asked: evidence against the referee, unless the network was that slow", LATE_MS / 1000));
        }
        if let Some(c) = clock {
            for (p, &t) in &spent {
                r.info(format!("seat {p}: {:.3} s counted of its {:.3} s", c.counted(t) as f64 / 1000.0, c.limit_ms as f64 / 1000.0));
            }
        }
        // A seat that gave no answer has no move for it in the record; that its loader ended its game is signed.
        if over.is_none() && rec["result"]["reason"] == "no answer" {
            let end = txs.get(&s.current).and_then(|t| t["end"].as_str()).unwrap_or("nothing");
            r.check(end == "bot" || end == "cap", format!("seat {}, the one to move, gave no answer: its transcript ends with {end:?}, and only \"bot\" (it stopped answering) or \"cap\" (too many decisions) shows that", s.current));
            // Without the position, a referee could end a bot's game with one that isn't the game's.
            let tx = txs.get(&s.current).unwrap_or(&Value::Null);
            if tx["version"] == TRANSCRIPT_VERSION {
                r.note(format!("seat {}: its loader doesn't sign the position it gave no answer to, so that it was the game's is the referee's word", s.current));
            } else if check_obs {
                let last = &summary(tx)["unanswered"];
                let h = hex(&Sha256::digest(observation_bytes(&s, s.current, &set)));
                r.check(last["obs_sha256"] == h.as_str(), format!("seat {}: the position it gave no answer to ({}, {} ms) has the signed hash {}; the game's is {h}", s.current, last["why"].as_str().unwrap_or("?"), last["ms"], last["obs_sha256"]));
            }
            over = Some(loss(&s, s.current, "no answer"));
        }
        if let Some(n) = open_fuel {
            for (p, f) in &burnt {
                r.info(format!("seat {p}: fuel {f} of its {n} for the game ({:.1}%)", *f as f64 * 100.0 / n as f64));
            }
        }
        match &over {
            None if rec["result"]["reason"] == "time" || rec["result"]["reason"] == "fuel" => {
                r.fail(format!("the record says {}, but no seat had passed a limit when its moves end", rec["result"]))
            }
            Some(o) => {
                let same = o["winners"] == rec["result"]["winners"] && o["reason"] == rec["result"]["reason"] && o["day"] == rec["result"]["day"];
                r.check(same, format!("result: winners {} ({}, day {}); the record says {}", o["winners"], o["reason"], o["day"], rec["result"]));
            }
            None => r.fail(format!("the moves end before the game does (the record says {})", rec["result"])),
        }
        let h = view::state_hash(&s);
        r.check(rec["final_state"] == h.as_str(), format!("final state {h}"));
    }
    r
}
