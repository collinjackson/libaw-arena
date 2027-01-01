//! Battle Lab's bot API (battle-lab docs/bot-api.md) for one seat, answered inside the sandbox: the
//! same requests and answers, but no server and no network. A bot written for the API plays sealed
//! through it. The shapes follow battle-lab server/bot_api.py (same license); what differs is in
//! README.md, "A bot that uses the bot API".
use crate::{legal, view};
use libaw::actions::{legal_actions, Action, Then};
use libaw::awbw::action_to_contract;
use libaw::data::{tables, Power};
use libaw::{sim, PlayerId, State, UnitId};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How long a bot may think before its turn is ended for it. A rated reply after 120 seconds is a strike, and
/// one after 150 ends the game (../CONTRACT.md), so this leaves the reply time to arrive.
pub const REPLY: Duration = Duration::from_secs(110);
const _: () = assert!(REPLY.as_secs() + 10 <= 120, "a slow bot must lose its turn before the reply is a strike");
/// How long a submission waits to answer with the next position.
const SETTLE: Duration = Duration::from_secs(20);
const PAGE: usize = 24;
const LEASE_MS: u64 = 60_000;
const DAYS: u32 = 30;

type Answer = Result<Value, (u16, &'static str)>;
fn bad() -> (u16, &'static str) { (400, "BOT_BAD_REQUEST") }
fn args() -> (u16, &'static str) { (409, "BOT_BAD_TOOL_ARGUMENTS") }
fn no(code: &'static str) -> (u16, &'static str) { (409, code) }

struct Seat {
    game: String,
    seed: String,
    view: State,
    me: PlayerId,
    version: u64,
    /// It is this seat's turn and the referee waits for an action.
    mine: bool,
    answer: Option<(Action, Instant)>,
    turn_started: u64,
    legal: Option<Arc<Vec<Action>>>,
    generation: u64,
    lease: Option<(String, u64)>,
    paused: bool,
    updated: u64,
    receipts: BTreeMap<String, ((u64, bool, String), u64)>,
}

/// Measures the API's own work on a request while the bot's clock runs (../CONTRACT.md, "The clock"). Whoever makes one
/// holds the seat's lock until it is dropped, so two requests never count the same moment.
struct Working<'a>(Option<Instant>, &'a AtomicU64);
impl Drop for Working<'_> {
    fn drop(&mut self) {
        if let Some(t) = self.0 {
            self.1.fetch_add(t.elapsed().as_micros() as u64, Ordering::Relaxed);
        }
    }
}

#[derive(Default)]
pub struct Api {
    seat: Mutex<Option<Seat>>,
    changed: Condvar,
    /// Microseconds of work on requests since the bot got its position.
    worked: AtomicU64,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

impl Api {
    fn lock(&self) -> MutexGuard<'_, Option<Seat>> {
        self.seat.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The referee's side: one observation in, the bot's action out.
    pub fn decide(&self, obs: &Value) -> Value {
        self.decide_timed(obs).0
    }

    /// The same, with the bot's own time: from when the position is there to ask for until an accepted action, less
    /// what the API worked on the bot's requests in between.
    pub fn decide_timed(&self, obs: &Value) -> (Value, Duration) {
        let Some(v) = view::view_of(obs) else { return (json!({"type": "end_turn", "error": "not a position"}), Duration::ZERO) };
        let mut g = self.lock();
        let me = v.current;
        match g.as_mut() {
            Some(s) => {
                if !s.mine && s.turn_started == 0 {
                    s.turn_started = now();
                }
                (s.view, s.me, s.mine, s.answer, s.legal) = (v, me, true, None, None);
                s.version += 1;
                s.updated = now();
            }
            None => {
                let game = obs["game"].as_str().unwrap_or("game").to_string();
                let seed = Sha256::digest(format!("botSeed\0{game}\0{me}"))[..8].iter().map(|b| format!("{b:02x}")).collect();
                *g = Some(Seat { game: format!("{game}-p{me}"), seed, view: v, me, version: 1, mine: true, answer: None, turn_started: now(), legal: None,
                    generation: 1, lease: None, paused: false, updated: now(), receipts: BTreeMap::new() });
            }
        }
        self.worked.store(0, Ordering::Relaxed);
        self.changed.notify_all();
        let there = Instant::now();
        let until = there + REPLY;
        let spent = |to: Instant| (to - there).saturating_sub(Duration::from_micros(self.worked.load(Ordering::Relaxed)));
        loop {
            let s = g.as_mut().expect("set above");
            if let Some((a, at)) = s.answer.take() {
                return (action_to_contract(&a), spent(at));
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                s.mine = false;
                s.version += 1;
                s.turn_started = 0;
                self.changed.notify_all();
                return (json!({"type": "end_turn", "error": "no answer in time"}), spent(Instant::now()));
            }
            g = self.changed.wait_timeout(g, left).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// The bot's side: one request, as (HTTP status, JSON).
    pub fn request(&self, method: &str, path: &str, body: &[u8]) -> (u16, Value) {
        let body = if body.is_empty() { Ok(json!({})) } else { serde_json::from_slice::<Value>(body) };
        let r = match body {
            Ok(b) if b.is_object() => self.route(method, path, &b),
            _ => Err(bad()),
        };
        match r {
            Ok(v) => (200, v),
            Err((status, code)) => (status, json!({"error": {"code": code}})),
        }
    }

    fn route(&self, method: &str, path: &str, body: &Value) -> Answer {
        let path = path.split('?').next().unwrap_or("");
        let path = path.split_once("/bot/v1").map_or(path, |(_, p)| p);
        let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
        let mut g = self.lock();
        let work = Working(g.as_ref().filter(|s| s.mine).map(|_| Instant::now()), &self.worked);
        match (method, &parts[..]) {
            ("GET", ["me"]) => return Ok(json!({"schemaVersion": 1, "bot": {"id": "bot-sealed", "username": "sealed", "displayName": "sealed", "enabled": true, "maxGames": 1,
                "version": 1, "createdAt": 0, "updatedAt": 0, "lastSeenAt": null}})),
            ("GET", ["games"]) => {
                // The loader's clock runs while a bot sleeps between polls, so an early poll waits a moment.
                let g = if g.as_ref().is_some_and(|s| s.mine) { g } else { self.changed.wait_timeout(g, Duration::from_secs(2)).unwrap_or_else(|e| e.into_inner()).0 };
                let games: Vec<Value> = g.iter().map(|s| json!({"gameId": s.game, "phase": "PLAYING", "version": s.version, "playerId": s.name(s.me), "currentPlayerId": s.current(),
                    "day": s.view.day, "botSeed": s.seed, "runtime": s.runtime()})).collect();
                drop(work); // before the lock is
                return Ok(json!({"schemaVersion": 1, "games": games}));
            }
            _ => {}
        }
        let (Some(&"games"), Some(id), Some(what)) = (parts.first(), parts.get(1), parts.get(2)) else { return Err((404, "BOT_ROUTE_NOT_FOUND")) };
        if g.as_ref().map(|s| s.game.as_str()) != Some(*id) {
            return Err((404, "BOT_GAME_NOT_FOUND"));
        }
        if (method, *what, parts.len()) == ("GET", "submissions", 4) {
            let s = g.as_ref().expect("checked");
            let (_, at) = s.receipts.get(parts[3]).ok_or((404, "BOT_SUBMISSION_NOT_FOUND"))?;
            return Ok(json!({"schemaVersion": 1, "submissionId": parts[3], "status": "COMMITTED", "committedVersion": at, "version": s.version}));
        }
        if parts.len() != 3 {
            return Err((404, "BOT_ROUTE_NOT_FOUND"));
        }
        if (method, *what) == ("POST", "actions") {
            return self.submit(g, body, work);
        }
        let s = g.as_mut().expect("checked");
        match (method, *what) {
            ("GET", "observation") => {
                let mut o = s.observe(&s.view, s.current());
                o["runtime"] = s.runtime();
                Ok(o)
            }
            ("GET", "cos") => Ok(s.cos()),
            ("POST", "co" | "ready") => Err(no("BOT_GAME_ALREADY_STARTED")),
            ("POST", "options") => s.options(body),
            ("POST", "preview") => s.preview(body),
            ("POST", "lease") => {
                only(body, &["workerId"])?;
                let w = text(&body["workerId"])?;
                if s.paused {
                    return Err(no("BOT_PAUSED"));
                }
                match s.holder() {
                    Some(h) if h != w => return Err(no("BOT_WORKER_BUSY")),
                    Some(_) => {}
                    None => s.generation += 1,
                }
                Ok(s.renew(w))
            }
            ("POST", "heartbeat") => {
                only(body, &["workerId", "generation"])?;
                let w = s.holds(body)?;
                Ok(s.renew(w))
            }
            ("DELETE", "lease") => {
                only(body, &["workerId", "generation"])?;
                s.holds(body)?;
                s.lease = None;
                Ok(json!({"ok": true}))
            }
            ("POST", "pause" | "resume") => {
                only(body, &[])?;
                (s.paused, s.lease) = (*what == "pause", None);
                Ok(json!({"schemaVersion": 1, "runtime": s.runtime()}))
            }
            _ => Err((404, "BOT_ROUTE_NOT_FOUND")),
        }
    }

    fn submit(&self, mut g: MutexGuard<'_, Option<Seat>>, body: &Value, work: Working) -> Answer {
        only(body, &["submissionId", "expectedVersion", "workerId", "generation", "optionId", "operation"])?;
        let (sid, version) = (text(&body["submissionId"])?, version(body)?);
        text(&body["workerId"])?;
        let option = body.get("optionId").is_some();
        if option == body.get("operation").is_some() {
            return Err(bad());
        }
        let choice = body[if option { "optionId" } else { "operation" }].as_str().filter(|c| c.len() <= 256).ok_or(bad())?.to_string();
        if !option && choice != "END_TURN" {
            return Err(if choice == "RESIGN" { no("BOT_ACTION_REJECTED") } else { bad() });
        }
        let decision = (version, option, choice.clone());
        let s = g.as_mut().expect("checked");
        if let Some((d, at)) = s.receipts.get(&sid) {
            if *d != decision {
                return Err(no("BOT_IDEMPOTENCY_CONFLICT"));
            }
            return Ok(s.confirm(&sid, *at, true, &s.view, s.current()));
        }
        s.holds(body)?;
        s.turn(version)?;
        let action = if option { s.option(&choice)? } else { Action::EndTurn };
        let end = action == Action::EndTurn;
        let mut after = s.view.clone();
        drop(work);
        s.answer = Some((action, Instant::now()));
        (s.mine, s.legal) = (false, None);
        s.version += 1;
        s.updated = now();
        let committed = s.version;
        s.receipts.insert(sid.clone(), (decision, committed));
        self.changed.notify_all();
        if end {
            s.turn_started = 0;
            let _ = sim::step(&mut after, &Action::EndTurn, &mut |lo, hi| (lo + hi) / 2);
            s.view = after;
            return Ok(s.confirm(&sid, committed, false, &s.view, s.current()));
        }
        let until = Instant::now() + SETTLE;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let s = g.as_ref().expect("checked");
            if s.mine || left.is_zero() {
                return Ok(s.confirm(&sid, committed, false, &s.view, s.current()));
            }
            g = self.changed.wait_timeout(g, left).unwrap_or_else(|e| e.into_inner()).0;
        }
    }
}

fn only(body: &Value, names: &[&str]) -> Result<(), (u16, &'static str)> {
    if body.as_object().is_some_and(|o| o.keys().all(|k| names.contains(&k.as_str()))) { Ok(()) } else { Err(bad()) }
}
fn text(v: &Value) -> Result<String, (u16, &'static str)> {
    v.as_str().filter(|t| (1..=128).contains(&t.chars().count()) && !t.chars().any(|c| c < ' ' || c == '\x7f')).map(str::to_string).ok_or(bad())
}
fn version(body: &Value) -> Result<u64, (u16, &'static str)> {
    body["expectedVersion"].as_u64().ok_or((400, "BOT_BAD_VERSION"))
}

impl Seat {
    fn name(&self, p: PlayerId) -> String { format!("p{}", (p)) }
    fn current(&self) -> String {
        let other = self.view.players.iter().find(|p| p.id != self.me).map_or(self.me, |p| p.id);
        self.name(if self.mine { self.me } else { other })
    }
    fn holder(&self) -> Option<&str> {
        self.lease.as_ref().filter(|(_, until)| *until > now()).map(|(w, _)| w.as_str())
    }
    fn holds(&self, body: &Value) -> Result<String, (u16, &'static str)> {
        let w = text(&body["workerId"])?;
        let gen = body["generation"].as_u64().ok_or(bad())?;
        if self.paused {
            return Err(no("BOT_PAUSED"));
        }
        match self.holder() {
            Some(h) if h != w => Err(no("BOT_WORKER_BUSY")),
            Some(_) if gen == self.generation => Ok(w),
            _ => Err(no("BOT_LEASE_EXPIRED")),
        }
    }
    fn renew(&mut self, w: String) -> Value {
        let until = now() + LEASE_MS;
        self.lease = Some((w.clone(), until));
        json!({"schemaVersion": 1, "workerId": w, "generation": self.generation, "expiresAt": until, "heartbeatSeconds": 15})
    }
    fn turn(&self, version: u64) -> Result<(), (u16, &'static str)> {
        if !self.mine {
            return Err(no("BOT_NOT_YOUR_TURN"));
        }
        if version != self.version {
            return Err(no("BOT_VERSION_CONFLICT"));
        }
        Ok(())
    }
    fn runtime(&self) -> Value {
        let status = if self.paused { "PAUSED" } else if self.mine && self.holder().is_some() { "THINKING" } else { "WAITING" };
        json!({"botId": "bot-sealed", "gameId": self.game, "playerId": self.name(self.me), "connected": true, "status": status, "updatedAt": self.updated})
    }
    fn observe(&self, v: &State, current: String) -> Value {
        json!({"schemaVersion": 1, "gameId": self.game, "version": self.version, "phase": "PLAYING", "playerId": self.name(self.me), "botSeed": self.seed,
            "turnStartedAt": if self.turn_started == 0 { Value::Null } else { json!(self.turn_started) }, "remainingClockSeconds": null, "winnerId": null, "winnerTeamId": null, "endReason": null,
            "rules": {"ruleset": "AWBW", "allowResign": false, "allowDrawOffers": false, "turnTimeLimitSeconds": 300, "clockInitialSeconds": null, "clockIncrementSeconds": 0,
                      "dailyRandomWeather": false, "fogOfWar": v.fog},
            "battlefield": board(v, self.me, &current)})
    }
    fn confirm(&self, sid: &str, committed: u64, again: bool, v: &State, current: String) -> Value {
        json!({"schemaVersion": 1, "submissionId": sid, "committedVersion": committed, "duplicate": again, "observation": self.observe(v, current)})
    }
    fn cos(&self) -> Value {
        let mine = self.view.player(self.me).map(|p| co_id(p.co.name()));
        let players: Vec<Value> = self.view.players.iter().map(|p| json!({"playerId": self.name(p.id), "coId": co_id(p.co.name()), "ready": true})).collect();
        let cos: Vec<Value> = data().co_names.0.iter().map(|n| {
            let mut c = co_doc(n);
            let ok = Some(co_id(n)) == mine;
            for (k, v) in [("id", json!(co_id(n))), ("name", json!(n)), ("nameZh", json!(n)), ("baseTier", Value::Null), ("tags", json!([])), ("available", json!(ok))] {
                c[k] = v;
            }
            if !ok {
                c["reason"] = json!("BOT_CO_DISABLED");
            }
            c
        }).collect();
        json!({"schemaVersion": 1, "gameId": self.game, "version": self.version, "phase": "PLAYING", "playerId": self.name(self.me), "selectedCoId": mine, "ready": true, "players": players, "cos": cos})
    }
    fn choices(&mut self) -> Arc<Vec<Action>> {
        let v = &self.view;
        self.legal.get_or_insert_with(|| Arc::new(legal_actions(v))).clone()
    }

    fn options(&mut self, body: &Value) -> Answer {
        only(body, &["expectedVersion", "query", "args"])?;
        let version = version(body)?;
        let empty = json!({});
        let a = body.get("args").unwrap_or(&empty);
        let allowed: &[&str] = match body["query"].as_str() {
            Some("UNIT") => &["unitId", "destination", "cursor"],
            Some("PRODUCTION") => &["propertyId", "cursor"],
            Some("POWER") => &["cursor"],
            _ => return Err(bad()),
        };
        if !a.is_object() {
            return Err(bad());
        }
        only(a, allowed).map_err(|_| args())?;
        self.turn(version)?;
        let cursor = match a.get("cursor") {
            None => 0,
            Some(c) => c.as_u64().filter(|&c| c <= 100_000).ok_or(args())? as usize,
        };
        let v = &self.view;
        let to = match a.get("destination") {
            None | Some(Value::Null) => None,
            Some(d) => {
                only(d, &["x", "y"]).map_err(|_| args())?;
                let (x, y) = (d["x"].as_u64().ok_or(args())?, d["y"].as_u64().ok_or(args())?);
                if x >= v.width as u64 || y >= v.height as u64 {
                    return Err(args());
                }
                Some((x as u16, y as u16))
            }
        };
        let want: Box<dyn Fn(&Action) -> bool> = match body["query"].as_str() {
            Some("UNIT") => {
                let id = a["unitId"].as_str().ok_or(args())?;
                let u = v.units.values().find(|u| unit_id(v, u.id) == id).ok_or(args())?;
                if u.owner != self.me {
                    return Err(no("BOT_UNIT_NOT_OWNED"));
                }
                let uid = u.id;
                Box::new(move |a| matches!(a, Action::Move { unit, path, .. } if *unit == uid && (to.is_none() || path.last().copied() == to)))
            }
            Some("PRODUCTION") => {
                let place = match a.get("propertyId") {
                    None | Some(Value::Null) => None,
                    Some(p) => Some(v.buildings.keys().copied().find(|&at| p.as_str() == Some(&place_id(v, at))).ok_or(args())?),
                };
                Box::new(move |a| matches!(a, Action::Build { at, .. } if place.is_none() || place == Some(*at)))
            }
            _ => Box::new(|a| matches!(a, Action::Power { .. })),
        };
        let legal = self.choices();
        let v = &self.view;
        let hits: Vec<(usize, &Action)> = legal.iter().enumerate().filter(|(_, a)| want(a)).collect();
        let page: Vec<Value> = hits.iter().skip(cursor).take(PAGE).map(|(i, a)| {
            let mut o = json!({"optionId": format!("opt_{}_{i}", self.version), "actions": actions_of(v, a)});
            if let Action::Build { kind, .. } = a {
                o["cost"] = json!(sim::owner_price(v, self.me, *kind));
            }
            o
        }).collect();
        let next = if cursor + PAGE < hits.len() { json!(cursor + PAGE) } else { Value::Null };
        Ok(json!({"schemaVersion": 1, "version": self.version, "options": page, "nextCursor": next}))
    }

    fn option(&mut self, id: &str) -> Result<Action, (u16, &'static str)> {
        let gone = no("BOT_OPTION_EXPIRED");
        let (ver, i) = id.strip_prefix("opt_").and_then(|r| r.split_once('_')).ok_or(gone)?;
        if ver.parse() != Ok(self.version) {
            return Err(gone);
        }
        let i: usize = i.parse().map_err(|_| gone)?;
        self.choices().get(i).cloned().ok_or(gone)
    }

    fn preview(&mut self, body: &Value) -> Answer {
        only(body, &["expectedVersion", "optionId"])?;
        let version = version(body)?;
        let id = body["optionId"].as_str().ok_or(bad())?;
        self.turn(version)?;
        let a = self.option(id)?;
        let v = &self.view;
        let span = |r: Option<legal::Range>| r.map_or(Value::Null, |(lo, hi)| json!({"min": lo, "max": hi}));
        let mut doc = json!({"actions": actions_of(v, &a)});
        match &a {
            Action::Move { unit, path, then: Then::Attack { target } } => match legal::fight(v, *unit, *path.last().unwrap_or(target), *target) {
                (None, _) => doc["enemyHpUnknown"] = json!(true),
                (d, c) => (doc["attackDamage"], doc["counterDamage"]) = (span(d), span(c)),
            },
            Action::Move { unit, path, then: Then::AttackSeam { .. } } => {
                let mut u = v.units[unit].clone();
                (u.x, u.y) = path.last().copied().unwrap_or((u.x, u.y));
                doc["attackDamage"] = sim::seam_damage(v, &u).map_or(Value::Null, |n| json!({"min": n, "max": n}));
                doc["counterDamage"] = Value::Null;
            }
            _ => {
                let mut after = v.clone();
                sim::step(&mut after, &a, &mut |lo, hi| (lo + hi) / 2).map_err(|_| no("BOT_ACTION_REJECTED"))?;
                doc["projectedBattlefield"] = board(&after, self.me, &self.name(self.me));
                doc["estimated"] = json!(true);
            }
        }
        Ok(json!({"schemaVersion": 1, "version": version, "preview": doc}))
    }
}

// ---------- names ----------

struct Data { terrain: Value, units: Value, cos: Value, unit_names: Names, co_names: Names }
fn data() -> &'static Data {
    static D: OnceLock<Data> = OnceLock::new();
    const UNITS: &str = include_str!("../data/units.json");
    const COS: &str = include_str!("../data/cos.json");
    fn read<T: serde::de::DeserializeOwned>(t: &str) -> T {
        serde_json::from_str(t).expect("libaw's data")
    }
    D.get_or_init(|| Data { terrain: read(include_str!("../data/terrain.json")), units: read(UNITS), cos: read(COS), unit_names: read(UNITS), co_names: read(COS) })
}

/// A libaw unit name as the API's.
fn unit_type(name: &str) -> String {
    match name {
        "Rocket" => "ROCKETS".into(),
        "Missile" => "MISSILES".into(),
        "Mega Tank" => "MEGATANK".into(),
        "Md.Tank" => "MD_TANK".into(),
        n => n.to_uppercase().replace([' ', '-', '.'], "_"),
    }
}
fn property(building: &str) -> Option<&'static str> {
    Some(match building {
        "City" => "CITY", "Base" => "BASE", "Airport" => "AIRPORT", "Port" => "PORT", "HQ" => "HQ", "ComTower" => "COM_TOWER", "Lab" => "LAB", "Megabase" => "MEGABASE",
        _ => return None,
    })
}
fn ground(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "Plain" => "PLAINS", "Mountain" => "MOUNTAIN", "Forest" => "WOODS", "River" => "RIVER", "Road" => "ROAD", "Sea" => "SEA", "Shoal" => "SHOAL",
        _ => return None,
    })
}
fn tile_type(id: u16) -> &'static str {
    let t = &data().terrain[id.to_string()];
    let (b, name) = (t["building"].as_str().unwrap_or(""), t["name"].as_str().unwrap_or(""));
    if let Some(p) = property(b) {
        return p;
    }
    match (b, name) {
        ("PipeSeam", _) => "PIPE_SEAM",
        ("Missile", _) => "MISSILE_SILO",
        (_, "Missile Silo Empty") => "EMPTY_MISSILE_SILO",
        (_, n) if n.contains("Rubble") => "PIPE_RUBBLE",
        (_, n) if n.contains("Pipe") => "PIPE",
        (_, "Reef") => "REEF",
        (_, "Teleport Tile") => "TELEPORTER",
        (_, n) if n.ends_with("Bridge") => "BRIDGE",
        _ => ground(t["kind"].as_str().unwrap_or("")).unwrap_or("PLAINS"),
    }
}
fn co_id(name: &str) -> String {
    match name {
        "Sturm" => "sturm-awbw".into(),
        n => n.to_lowercase().chars().filter(char::is_ascii_alphanumeric).collect(),
    }
}
/// The names in one of libaw's tables, in the order of its file. A map read by serde_json loses it.
struct Names(Vec<String>);
impl<'de> serde::Deserialize<'de> for Names {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Keys;
        impl<'de> serde::de::Visitor<'de> for Keys {
            type Value = Names;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a table")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut m: A) -> Result<Names, A::Error> {
                let mut out = vec![];
                while let Some((k, _)) = m.next_entry::<String, serde::de::IgnoredAny>()? {
                    out.push(k);
                }
                Ok(Names(out))
            }
        }
        d.deserialize_map(Keys)
    }
}
fn unit_id(v: &State, id: UnitId) -> String {
    v.units.get(&id).map_or_else(|| format!("unit_{id}"), |u| format!("{}_{id}", unit_type(u.kind.name()).to_lowercase()))
}
fn at_id(v: &State, (x, y): (u16, u16)) -> String {
    v.unit_at(x, y).map_or_else(|| format!("unit_{x}_{y}"), |u| unit_id(v, u.id))
}
fn place_id(v: &State, (x, y): (u16, u16)) -> String {
    let t = tile_type(v.buildings.get(&(x, y)).map_or(1, |b| b.terrain));
    format!("{}_{x}_{y}", if t == "COM_TOWER" { "comtower".into() } else { t.to_lowercase() })
}

// ---------- the position ----------

fn effects(d: &Value) -> Map<String, Value> {
    let mut out: Map<String, Value> = Map::new();
    let pct = |v: &Value| (100.0 * v.as_f64().unwrap_or(0.0)).round() as i64;
    for inc in d["PowerIncreases"].as_array().into_iter().flatten() {
        if let Some(t) = inc["ConditionalTerrain"].as_str() {
            let t = ground(t).map_or_else(|| t.to_uppercase(), str::to_string);
            out.entry("terrainAttack").or_insert_with(|| json!({}))[t] = json!(pct(&inc["PowerIncrease"]));
            continue;
        }
        for (key, src) in [("attack", "PowerIncrease"), ("defense", "DefenseIncrease")] {
            let n = pct(&inc[src]);
            if n == 0 {
                continue;
            }
            let on: Vec<&str> = inc["AffectedUnits"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let names: Vec<&str> = if on.contains(&"all") { tables().units().map(|(k, _)| k.name()).collect() } else { on };
            let row = out.entry(key).or_insert_with(|| json!({}));
            for u in names {
                let u = unit_type(u);
                row[&u] = json!(row[&u].as_i64().unwrap_or(0) + n);
            }
        }
    }
    if d["LuckRange"].is_object() {
        out.insert("luck".into(), json!({"goodMax": d["LuckRange"]["y"].as_i64().unwrap_or(9), "badMax": -d["LuckRange"]["x"].as_i64().unwrap_or(0)}));
    }
    for (key, src) in [("unitCostMultiplier", "UnitPriceMultiplier"), ("incomePerPropertyBonus", "PropertyFundIncrease")] {
        if d[src].as_f64().is_some_and(|n| n != 0.0) {
            out.insert(key.into(), d[src].clone());
        }
    }
    out
}

fn co_doc(name: &str) -> Value {
    let c = &data().cos[name];
    let power = |k: &str, label: &str| match c[k]["PowerStars"].as_i64() {
        Some(n) if n > 0 => {
            let mut e = effects(&c[k]);
            e.extend([("name".into(), json!(label)), ("nameZh".into(), json!(label)), ("stars".into(), json!(n))]);
            Value::Object(e)
        }
        _ => Value::Null,
    };
    json!({"description": format!("{name}, with AWBW's abilities"), "d2d": effects(&c["d2d"]), "cop": power("cop", "CO Power"), "scop": power("scop", "Super CO Power")})
}

/// The tables that are the same in every answer.
fn reference() -> &'static (Value, Value) {
    static R: OnceLock<(Value, Value)> = OnceLock::new();
    R.get_or_init(|| {
        let r = legal::reference();
        let rename = |m: &Value| Value::Object(m.as_object().into_iter().flatten().map(|(k, v)| (unit_type(k), v.clone())).collect());
        let damage: Map<String, Value> = r["damage"].as_object().into_iter().flatten()
            .map(|(a, slots)| (unit_type(a), Value::Object(slots.as_object().into_iter().flatten().map(|(s, row)| (s.clone(), rename(row))).collect()))).collect();
        let units: Vec<Value> = data().unit_names.0.iter().map(|name| {
            let (name, u) = (name.as_str(), &data().units[name]);
            let armed = r["damage"].get(name).is_some();
            let how = match u["move_type"].as_str().unwrap_or("") {
                _ if name == "Sub" => "SEA_SUB",
                "F" => "INFANTRY", "B" => "MECH", "W" => "TIRES", "T" => "TREADS", "A" => "AIR", "S" => "SHIPS", "L" => "TRANSPORT", _ => "PIPE",
            };
            let c = &r["carries"][name];
            let cargo: Vec<String> = c["kinds"].as_array().into_iter().flatten().filter_map(Value::as_str).map(unit_type).collect();
            json!({"type": unit_type(name), "movement": u["move"], "movementType": how, "minRange": if armed { u["range"][0].clone() } else { json!(0) },
                "maxRange": if armed { u["range"][1].clone() } else { json!(0) }, "cost": u["cost"], "canCapture": name == "Infantry" || name == "Mech",
                "cargoCapacity": c["room"].as_u64().unwrap_or(0), "cargoTypes": cargo})
        }).collect();
        (json!({"baseDamage": damage, "weaponSlots": {"1": "main weapon, uses ammo", "2": "second weapon, no ammo"},
            "note": "Per cent of 100 HP at full strength, before COs, terrain and luck."}), Value::Array(units))
    })
}

fn board(v: &State, me: PlayerId, current: &str) -> Value {
    let p = |id: PlayerId| format!("p{id}");
    let (mut props, mut structures) = (vec![], vec![]);
    // In the order of the observation: places by column then row, and units by number, all compared as text.
    let mut places: Vec<_> = v.buildings.iter().collect();
    places.sort_by_key(|((x, y), _)| (x.to_string(), y.to_string()));
    for (&(x, y), b) in places {
        let t = tile_type(b.terrain);
        let id = place_id(v, (x, y));
        if t == "PIPE_SEAM" {
            structures.push(json!({"id": id, "x": x, "y": y, "type": t, "hp": b.capture}));
        } else if t != "MISSILE_SILO" && t != "EMPTY_MISSILE_SILO" && property(data().terrain[b.terrain.to_string()]["building"].as_str().unwrap_or("")).is_some() {
            props.push(json!({"id": id, "x": x, "y": y, "type": t, "ownerId": b.owner.map(p), "captureProgress": 20 - b.capture, "productionDisabled": false}));
        }
    }
    let tid = |x: u16, y: u16| v.buildings.get(&(x, y)).map_or_else(|| v.terrain_at(x, y), |b| b.terrain);
    let tiles: Vec<Vec<&str>> = (0..v.height).map(|y| (0..v.width).map(|x| tile_type(tid(x, y))).collect()).collect();
    let mut stars: BTreeMap<&str, Value> = BTreeMap::new();
    for y in 0..v.height {
        for x in 0..v.width {
            let t = tid(x, y);
            stars.entry(tile_type(t)).or_insert_with(|| data().terrain[t.to_string()]["defense"].clone());
        }
    }
    let mut order: Vec<_> = v.players.iter().collect();
    order.sort_by_key(|p| p.id);
    let players: Vec<Value> = order.iter().map(|q| {
        let name = q.co.name();
        let base = data().cos[name]["scop"]["PowerStars"].as_i64().unwrap_or(0) * 90_000;
        let uses = if base > 0 && q.scop_cost > base { ((q.scop_cost as f64 / base as f64 - 1.0) * 5.0).round() as i64 } else { 0 };
        json!({"id": p(q.id), "coId": co_id(name), "funds": q.funds, "powerMeter": q.meter / 10, "powerState": match q.power { Power::None => "NONE", Power::Cop => "COP", Power::Scop => "SCOP" },
            "powerUses": uses, "teamId": null, "eliminated": q.eliminated, "co": co_doc(name)})
    }).collect();
    let mut sorted: Vec<_> = v.units.values().collect();
    sorted.sort_by_key(|u| u.id.to_string());
    // The view has an enemy's carried units without fog, and not in it. None is named without its transport.
    let units: Vec<Value> = sorted.into_iter().filter(|u| u.owner == me || u.carried_by.is_none_or(|t| v.units.contains_key(&t))).map(|u| {
        let (x, y) = u.carried_by.and_then(|t| v.units.get(&t)).map_or((u.x, u.y), |t| (t.x, t.y));
        let mut o = json!({"id": unit_id(v, u.id), "type": unit_type(u.kind.name()), "ownerId": p(u.owner), "x": x, "y": y, "hp": u.hp.display().map(|h| 10 * h as u32), "fuel": u.fuel,
            "ammo": if tables().unit(u.kind).ammo == 0 { -1 } else { u.ammo }, "hasActed": u.moved || u.stunned, "ghost": false, "stunned": u.stunned,
            "cannotAttackThisTurn": false, "infantryLockedNextTurn": false});
        if let Some(t) = u.carried_by.filter(|t| v.units.contains_key(t)) {
            o["carriedBy"] = json!(unit_id(v, t));
        }
        // A hidden unit's number stays in its transport's list, so an enemy's list is of those in the view. An
        // empty one is left out: it can't tell "carries nothing" from "can't be seen".
        let seen: Vec<String> = u.cargo.iter().filter(|c| u.owner == me || v.units.contains_key(c)).map(|c| unit_id(v, *c)).collect();
        if u.owner == me || !seen.is_empty() {
            o["cargo"] = json!(seen);
        }
        if u.owner == me {
            o["submerged"] = json!(u.dived && u.kind.name() == "Sub");
            o["cloaked"] = json!(u.dived && u.kind.name() == "Stealth");
            o["combatAttackBonus"] = json!(0);
            o["combatDefenseBonus"] = json!(0);
        }
        o
    }).collect();
    let (damage, reference) = reference();
    let names = |l: &[libaw::data::UnitType]| l.iter().map(|u| unit_type(u.name())).collect::<Vec<_>>();
    json!({"day": v.day, "currentPlayerId": current, "viewerPlayerId": p(me), "map": {"width": v.width, "height": v.height, "tiles": tiles, "keyLabPropertyIds": []},
        "rules": {"weather": match v.weather { 'R' => "RAIN", 'S' => "SNOW", _ => "CLEAR" }, "incomePerProperty": v.funds_per_property, "unitLimit": v.unit_limit.unwrap_or(50),
                  "disabledUnitTypes": names(&v.banned), "powersEnabled": v.powers, "unitCapsRule": "STANDARD", "labUnitTypes": names(&v.lab_units), "allowOoziumProduction": false,
                  "captureLimit": null, "daysLimit": DAYS},
        "players": players, "units": units, "properties": props, "structures": structures, "damageReference": damage, "unitReference": reference,
        "terrainReference": stars.iter().map(|(t, d)| json!({"type": t, "defenseStars": d})).collect::<Vec<_>>()})
}

/// What an option does, in order: battle-lab docs/bot-api.md, "Actions".
fn actions_of(v: &State, a: &Action) -> Value {
    let xy = |p: (u16, u16)| json!({"x": p.0, "y": p.1});
    let (unit, path, then) = match a {
        Action::EndTurn => return json!([]),
        Action::Build { at, kind } => return json!([{"type": "BUILD", "propertyId": place_id(v, *at), "unitType": unit_type(kind.name())}]),
        Action::Power { kind } => return json!([{"type": "ACTIVATE_POWER", "power": if *kind == Power::Scop { "SCOP" } else { "COP" }}]),
        Action::Move { unit, path, then } => (unit_id(v, *unit), path, then),
    };
    let end = path.last().copied().unwrap_or_default();
    let steps: Vec<Value> = path.iter().map(|p| xy(*p)).collect();
    let sub = matches!(a, Action::Move { unit, .. } if v.units[unit].kind.name() == "Sub");
    let what = match then {
        Then::Attack { target } => return json!([{"type": "ATTACK", "unitId": unit, "path": steps, "targetId": at_id(v, *target)}]),
        Then::AttackSeam { target } => return json!([{"type": "ATTACK_STRUCTURE", "unitId": unit, "path": steps, "targetId": place_id(v, *target)}]),
        Then::Load => return json!([{"type": "LOAD", "unitId": unit, "transportId": at_id(v, end), "path": steps}]),
        Then::Join => return json!([{"type": "JOIN", "unitId": unit, "targetId": at_id(v, end), "path": steps}]),
        Then::Wait => json!({"type": "WAIT", "unitId": unit}),
        Then::Capture => json!({"type": "CAPTURE", "unitId": unit}),
        Then::Supply => json!({"type": "SUPPLY", "unitId": unit}),
        Then::Delete => json!({"type": "DELETE_UNIT", "unitId": unit}),
        Then::Hide => json!({"type": if sub { "DIVE" } else { "CLOAK" }, "unitId": unit}),
        Then::Unhide => json!({"type": if sub { "SURFACE" } else { "DECLOAK" }, "unitId": unit}),
        Then::Launch { target } => json!({"type": "LAUNCH_MISSILE", "unitId": unit, "target": xy(*target)}),
        Then::Repair { target } => json!({"type": "BLACK_BOAT_REPAIR", "unitId": unit, "targetId": at_id(v, *target)}),
        Then::Unload { cargo, to } => json!({"type": "UNLOAD", "transportId": unit, "unitId": unit_id(v, *cargo), "to": xy(*to)}),
    };
    if path.len() > 1 { json!([{"type": "MOVE", "unitId": unit, "path": steps}, what]) } else { json!([what]) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libaw::{data::UnitType, obs::{observation_bytes, ObsSettings}};

    /// A loaded transport on each side, next to each other, one of theirs with a hidden Stealth too: what the API shows
    /// without fog and in it, and that nothing aboard is a target.
    #[test]
    fn what_a_transport_carries() {
        let mut s = arena::load_state(include_str!("../../../maps/skirmish.json")).unwrap();
        (s.powers, s.dives) = (true, true);
        let (me, them) = (s.current, s.players.iter().find(|p| p.id != s.current).unwrap().id);
        s.units.clear();
        let free: Vec<_> = (0..s.height).flat_map(|y| (0..s.width).map(move |x| (x, y))).filter(|p| !s.buildings.contains_key(p)).collect();
        let row = *free.iter().find(|(x, y)| (1..5).all(|d| free.contains(&(x + d, *y)))).unwrap();
        let mut put = |id, owner, kind, d, by: Option<UnitId>, cargo: Vec<UnitId>, dived| {
            s.units.insert(id, libaw::Unit { id, owner, kind: UnitType::from_name(kind).unwrap(), x: row.0 + d, y: row.1, hp: libaw::Hp { lo: 100, hi: 100 }, fuel: 50, ammo: 6,
                moved: false, stunned: false, carried_by: by, cargo, dived });
        };
        put(9001, me, "APC", 0, None, vec![9002], false);
        put(9002, me, "Infantry", 0, Some(9001), vec![], false);
        put(9003, them, "APC", 1, None, vec![9004], false);
        put(9004, them, "Mech", 1, Some(9003), vec![], false);
        put(9005, me, "Tank", 2, None, vec![], false);
        put(9006, them, "Carrier", 4, None, vec![9007], false);
        put(9007, them, "Stealth", 4, Some(9006), vec![], true);
        for fog in [false, true] {
            s.fog = fog;
            let obs: Value = serde_json::from_slice(&observation_bytes(&s, me, &ObsSettings { game: "g".into(), think_ms: 1000, turn_ms: None })).unwrap();
            let api = Arc::new(Api::default());
            let ask = |m: &str, p: &str, b: Value| api.request(m, p, if b.is_null() { String::new() } else { b.to_string() }.as_bytes());
            let a = api.clone();
            std::thread::spawn(move || a.decide_timed(&obs));
            let game = loop {
                if let Some(g) = ask("GET", "/games", Value::Null).1["games"].as_array().unwrap().iter().find(|g| g["currentPlayerId"] == g["playerId"]) {
                    break g.clone();
                }
            };
            let at = format!("/games/{}", game["gameId"].as_str().unwrap());
            let (_, o) = ask("GET", &format!("{at}/observation"), Value::Null);
            let units = o["battlefield"]["units"].as_array().unwrap();
            let unit = |n: u32| units.iter().find(|u| u["id"].as_str().unwrap().ends_with(&format!("_{n}")));
            let id = |n: u32| unit(n).unwrap()["id"].clone();
            assert!(!o.to_string().contains("9007"), "a hidden unit's number, fog {fog}");
            assert!(unit(9006).is_none_or(|u| u.get("cargo").is_none()));
            assert_eq!((&unit(9001).unwrap()["cargo"], &unit(9002).unwrap()["carriedBy"]), (&json!([id(9002)]), &id(9001)));
            assert_eq!((&unit(9005).unwrap()["cargo"], unit(9005).unwrap().get("carriedBy")), (&json!([]), None));
            if fog {
                assert!(unit(9004).is_none() && !o.to_string().contains("9004") && unit(9003).unwrap().get("cargo").is_none());
            } else {
                let (apc, mech) = (unit(9003).unwrap(), unit(9004).unwrap());
                assert_eq!((&apc["cargo"], &mech["carriedBy"]), (&json!([id(9004)]), &id(9003)));
                assert_eq!((&mech["x"], &mech["y"], mech.get("cargo"), mech.get("submerged")), (&apc["x"], &apc["y"], None, None));
                let (status, no) = ask("POST", &format!("{at}/options"), json!({"expectedVersion": game["version"], "query": "UNIT", "args": {"unitId": id(9004)}}));
                assert!(status != 200 && no.to_string().contains("BOT_UNIT_NOT_OWNED"), "{no}");
            }
            let (_, l) = ask("POST", &format!("{at}/options"), json!({"expectedVersion": game["version"], "query": "UNIT", "args": {"unitId": id(9005)}}));
            let targets: Vec<&Value> = l["options"].as_array().unwrap().iter().flat_map(|o| o["actions"].as_array().unwrap()).filter(|a| a["type"] == "ATTACK").map(|a| &a["targetId"]).collect();
            assert!(targets.contains(&&id(9003)), "{targets:?}");
            assert!(targets.iter().all(|t| units.iter().any(|u| u["id"] == **t && u.get("carriedBy").is_none())), "{targets:?}");
        }
    }

    /// The bot's time runs while it sleeps or thinks, and not while the API works for it (../CONTRACT.md, "The clock").
    #[test]
    fn the_clock_is_the_bots() {
        let s = arena::load_state(include_str!("../../../maps/skirmish.json")).unwrap();
        let obs: Value = serde_json::from_slice(&observation_bytes(&s, s.current, &ObsSettings { game: "g".into(), think_ms: 1000, turn_ms: None })).unwrap();
        let api = Arc::new(Api::default());
        let ask = |m: &str, p: &str, b: Value| api.request(m, p, if b.is_null() { String::new() } else { b.to_string() }.as_bytes());
        for (nap, busy) in [(300, 0), (0, 400), (200, 200)] {
            // Asked before there is a position: this wait is the referee's.
            let (a, o) = (api.clone(), obs.clone());
            let decide = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(250));
                a.decide_timed(&o)
            });
            let game = loop {
                let (_, v) = ask("GET", "/games", Value::Null);
                if let Some(g) = v["games"].as_array().unwrap().iter().find(|g| g["currentPlayerId"] == g["playerId"]) {
                    break g.clone();
                }
            };
            let id = game["gameId"].as_str().unwrap();
            let (_, lease) = ask("POST", &format!("/games/{id}/lease"), json!({"workerId": "w"}));
            std::thread::sleep(Duration::from_millis(nap));
            // Two at once, for as long as `busy`: they take turns, and the same moment isn't counted twice.
            let until = Instant::now() + Duration::from_millis(busy);
            std::thread::scope(|t| {
                for _ in 0..2 {
                    t.spawn(|| while Instant::now() < until {
                        let _held = api.lock();
                        let _work = Working(Some(Instant::now()), &api.worked);
                        std::thread::sleep(Duration::from_millis(20));
                    });
                }
            });
            let sub = json!({"submissionId": format!("s{}", game["version"]), "expectedVersion": game["version"], "workerId": "w", "generation": lease["generation"], "operation": "END_TURN"});
            let (status, v) = ask("POST", &format!("/games/{id}/actions"), sub);
            assert_eq!(status, 200, "{v}");
            let (action, bot) = decide.join().unwrap();
            assert_eq!(action["type"], "end_turn");
            let bot = bot.as_millis() as u64;
            assert!((nap..nap + 120).contains(&bot), "slept {nap} ms, the API worked {busy} ms, and the clock says {bot} ms");
        }
    }
}
