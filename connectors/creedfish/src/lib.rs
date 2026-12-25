//! Creedfish's front end for the Arena's sealed `bot stdio` contract. It is linked into Commander
//! Wars (the `creedfish-fair` branch, built by its `sealed/Dockerfile`) as a static library.
//! In sealed mode Commander Wars reads each `libaw-obs-v1` line from stdin and hands it to
//! [`cfg_decide`], which:
//!
//! 1. lists the legal actions by libaw's rules;
//! 2. turns the observation into the bridge's position JSON and asks Commander Wars' AI for its
//!    action through the `ask` callback (the bridge's `decide`);
//! 3. maps that action to a strict Arena action. If AWBW doesn't allow it, it falls back to the
//!    same move by a legal path, the attack from another tile, or a wait part way. Failing those,
//!    it asks again with that unit done, no funds or no power.
//!
//! Returns one JSON line for stdout. Nothing here reads the clock, files or the network.
use libaw::awbw::{action_to_contract, state_from};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::ffi::{c_char, CStr, CString};
use std::sync::Mutex;

const MAX_ASKS: usize = 8;

/// Per game: actions queued from one answer (a multi-drop unload, a batch of builds).
static PENDING: Mutex<Vec<Value>> = Mutex::new(Vec::new());
/// The (day, player) the queue belongs to: a queue left over when the referee ended a turn early (a
/// strike or the time limit) is dropped, never played into the next turn.
static PENDING_TURN: Mutex<(i64, i64)> = Mutex::new((-1, -1));

fn log(msg: &str) {
    eprintln!("[creedfish-glue] {msg}");
}

fn items(v: &Value) -> Vec<&Value> {
    match v {
        Value::Object(m) => m.values().collect(),
        Value::Array(a) => a.iter().collect(),
        _ => vec![],
    }
}

/// AWBW's nested x -> y containers (dicts or lists), flattened to the tile objects.
fn cells(v: &Value) -> Vec<&Value> {
    let mut out = vec![];
    for c in items(v) {
        if c.is_object() && (c.get("tiles_x").is_some() || c.get("buildings_x").is_some()) {
            out.push(c);
        } else {
            out.extend(items(c).into_iter().filter(|x| x.is_object()));
        }
    }
    out
}

fn num(v: Option<&Value>, d: i64) -> i64 {
    match v {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)).unwrap_or(d),
        Some(Value::String(s)) => s.trim().parse::<f64>().map(|f| f as i64).unwrap_or(d),
        Some(Value::Bool(b)) => *b as i64,
        _ => d,
    }
}

fn s(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(x)) => x.clone(),
        Some(Value::Null) | None => String::new(),
        Some(x) => x.to_string(),
    }
}

fn co_id(name: &str) -> String {
    let n = if name.is_empty() { "Andy" } else { name };
    format!("CO_{}", n.to_uppercase().replace(' ', "_").replace('.', ""))
}

const UNITS: [(&str, &str); 25] = [
    ("Infantry", "INFANTRY"), ("Mech", "MECH"), ("Md.Tank", "HEAVY_TANK"), ("Tank", "LIGHT_TANK"), ("Recon", "RECON"),
    ("APC", "APC"), ("Artillery", "ARTILLERY"), ("Rocket", "ROCKETTHROWER"), ("Anti-Air", "FLAK"), ("Missile", "MISSILE"),
    ("Fighter", "FIGHTER"), ("Bomber", "BOMBER"), ("B-Copter", "K_HELI"), ("T-Copter", "T_HELI"), ("Battleship", "BATTLESHIP"),
    ("Cruiser", "CRUISER"), ("Lander", "LANDER"), ("Sub", "SUBMARINE"), ("Black Boat", "BLACK_BOAT"),
    ("Carrier", "AIRCRAFTCARRIER"), ("Stealth", "STEALTHBOMBER"), ("Neotank", "NEOTANK"), ("Piperunner", "PIPERUNNER"),
    ("Black Bomb", "BLACK_BOMB"), ("Mega Tank", "MEGATANK"),
];

fn awbw_unit(cw: &str) -> String {
    UNITS.iter().find(|(_, c)| *c == cw).map(|(a, _)| a.to_string()).unwrap_or_else(|| cw.to_string())
}

struct Ctx {
    at: HashMap<(i64, i64), i64>,
    cargo_of: HashMap<i64, Vec<i64>>,
}

/// The observation -> the bridge's position.
fn position(req: &Value, ai: i64, behavior: i64) -> (Value, Ctx) {
    let st = &req["state"];
    let gs = &st["gameState"];
    let terrain = cells(&gs["terrain"]);
    let w = 1 + terrain.iter().map(|t| num(t.get("tiles_x"), 0)).max().unwrap_or(0);
    let h = 1 + terrain.iter().map(|t| num(t.get("tiles_y"), 0)).max().unwrap_or(0);
    let mut grid = vec![vec![1i64; w as usize]; h as usize];
    for t in &terrain {
        grid[num(t.get("tiles_y"), 0) as usize][num(t.get("tiles_x"), 0) as usize] = num(t.get("terrain_id"), 1);
    }
    let mut players: Vec<&Value> = items(&gs["players"]);
    players.sort_by_key(|p| num(p.get("players_order"), num(p.get("players_id"), 0)));
    let idx: HashMap<i64, i64> = players.iter().enumerate().map(|(i, p)| (num(p.get("players_id"), 0), i as i64)).collect();
    let team_of = |p: &Value| {
        let t = s(p.get("players_team"));
        if t.is_empty() { s(p.get("players_id")) } else { t }
    };
    let mut teams: Vec<String> = vec![];
    for p in &players {
        let t = team_of(p);
        if !teams.contains(&t) {
            teams.push(t);
        }
    }
    let mut buildings = vec![];
    let mut bcap: HashMap<(i64, i64), i64> = HashMap::new();
    let mut owned: HashMap<i64, i64> = HashMap::new();
    let mut lab_owners: Vec<i64> = vec![];
    for b in cells(&gs["buildings"]) {
        let (x, y) = (num(b.get("buildings_x"), 0), num(b.get("buildings_y"), 0));
        grid[y as usize][x as usize] = num(b.get("terrain_id"), grid[y as usize][x as usize]);
        let o = b.get("buildings_players_id");
        let none = matches!(o, None | Some(Value::Null)) || s(o).is_empty() || s(o) == "0";
        let oi = if none { -1 } else { *idx.get(&num(o, 0)).unwrap_or(&-1) };
        buildings.push(json!({"x": x, "y": y, "owner": oi}));
        bcap.insert((x, y), num(b.get("buildings_capture"), 20));
        if oi >= 0 {
            *owned.entry(oi).or_default() += 1;
            if s(b.get("terrain_name")).contains("Lab") {
                lab_owners.push(oi);
            }
        }
    }
    // Funds per property from income (AWBW lists it per player); 1000 when it can't be told.
    let mut fpb = 1000;
    for (i, p) in players.iter().enumerate() {
        let (inc, n) = (num(p.get("players_income"), 0), *owned.get(&(i as i64)).unwrap_or(&0));
        if inc > 0 && n > 0 {
            fpb = 1000.max(((inc as f64 / n as f64 / 1000.0).round() as i64) * 1000);
            break;
        }
    }
    let units = items(&gs["units"]);
    let by_id: HashMap<i64, &Value> = units.iter().map(|u| (num(u.get("units_id"), 0), *u)).collect();
    let stats = |u: &Value| {
        let dive = s(u.get("units_sub_dive")).to_uppercase();
        json!({"name": s(u.get("units_name")), "uid": num(u.get("units_id"), 0), "hp": num(u.get("units_hit_points"), 10),
               "fuel": num(u.get("units_fuel"), 99), "ammo": num(u.get("units_ammo"), 0),
               "moved": num(u.get("units_moved"), 0) != 0, "hidden": dive == "Y" || dive == "D"})
    };
    let mut out_units = vec![];
    let mut ctx = Ctx { at: HashMap::new(), cargo_of: HashMap::new() };
    for u in &units {
        if s(u.get("units_carried")).to_uppercase() == "Y" {
            continue;
        }
        let (x, y) = (num(u.get("units_x"), 0), num(u.get("units_y"), 0));
        let mut o = stats(u);
        let m = o.as_object_mut().unwrap();
        m.insert("x".into(), json!(x));
        m.insert("y".into(), json!(y));
        m.insert("owner".into(), json!(*idx.get(&num(u.get("units_players_id"), 0)).unwrap_or(&0)));
        let cap = *bcap.get(&(x, y)).unwrap_or(&20);
        if cap < 20 {
            m.insert("capture".into(), json!(20 - cap));
        }
        let cids: Vec<i64> = ["units_cargo1_units_id", "units_cargo2_units_id"].iter()
            .map(|k| num(u.get(*k), 0)).filter(|c| by_id.contains_key(c)).collect();
        m.insert("cargo".into(), Value::Array(cids.iter().map(|c| stats(by_id[c])).collect()));
        out_units.push(o);
        let id = num(u.get("units_id"), 0);
        ctx.at.insert((x, y), id);
        ctx.cargo_of.insert(id, cids);
    }
    let weather = match &gs["gameWeather"] {
        Value::Object(m) => s(m.get("code")),
        _ => "C".into(),
    };
    let fog = !matches!(&gs["fog_array"], Value::Null)
        && gs["fog_array"] != json!("") && gs["fog_array"] != json!([]) && gs["fog_array"] != json!({});
    let pl: Vec<Value> = players.iter().map(|p| {
        let on = s(p.get("players_co_power_on"));
        json!({
            "co": co_id(&s(p.get("co_name"))), "funds": num(p.get("players_funds"), 0),
            "power": num(p.get("players_co_power"), 0), "max_power": num(p.get("players_co_max_power"), 0),
            "power_on": if on.is_empty() { "N".to_string() } else { on },
            "team": teams.iter().position(|t| *t == team_of(p)).unwrap_or(0),
            "eliminated": s(p.get("players_eliminated")).to_uppercase() == "Y"})
    }).collect();
    // Lab units (Mega Tank, Piperunner on some maps) need a Lab of the player's own: banned for
    // Commander Wars, which has no such rule, while the player to move owns none.
    let current = *idx.get(&num(gs.get("currentTurnPId"), 0)).unwrap_or(&0);
    let mut banned: Vec<Value> = req.get("banned").and_then(Value::as_array).cloned().unwrap_or_default();
    if !lab_owners.contains(&current) {
        banned.extend(req.get("lab_units").and_then(Value::as_array).cloned().unwrap_or_default());
    }
    let pos = json!({
        "tiles": grid, "buildings": buildings, "units": out_units,
        "players": pl,
        "current": *idx.get(&num(gs.get("currentTurnPId"), 0)).unwrap_or(&0), "day": num(st.get("day"), 1),
        "weather": if weather.is_empty() { "C".to_string() } else { weather }, "fog": fog,
        "powers": req.get("powers").and_then(Value::as_bool).unwrap_or(true),
        "banned": banned, "funds_per_building": fpb,
        "ai": ai, "behavior": behavior, "game": s(req.get("game")),
    });
    (pos, ctx)
}

/// The bridge's action -> a strict Arena action (and any further unloads into `pending`).
fn to_act(a: &Value, ctx: &Ctx, pending: &mut Vec<Value>) -> Result<Value, String> {
    let k = s(a.get("id"));
    match k.as_str() {
        "ACTION_NEXT_PLAYER" => return Ok(json!({"type": "end_turn"})),
        "ACTION_BUILD_UNITS" => return Ok(json!({"type": "build", "at": a["target"], "unit": awbw_unit(&s(a.get("unit")))})),
        "ACTION_ACTIVATE_POWER_CO_0" => return Ok(json!({"type": "power", "power": "Y"})),
        "ACTION_ACTIVATE_SUPERPOWER_CO_0" => return Ok(json!({"type": "power", "power": "S"})),
        _ => {}
    }
    let pt = |v: &Value| (num(v.get(0), 0), num(v.get(1), 0));
    let start = pt(&a["target"]);
    let mut path: Vec<(i64, i64)> = a["path"].as_array().map(|p| p.iter().map(pt).collect()).unwrap_or_default();
    if !path.is_empty() && path[0] != start && *path.last().unwrap() == start {
        path.reverse();
    }
    if path.is_empty() {
        path.push(start);
    }
    let uid = *ctx.at.get(&start).ok_or_else(|| format!("{k}: no unit at {start:?}"))?;
    let pj = |p: &[(i64, i64)]| Value::Array(p.iter().map(|(x, y)| json!([x, y])).collect());
    let mv = |then: Value| json!({"type": "move", "unit_id": uid, "path": pj(&path), "then": then});
    let simple = [("ACTION_WAIT", "wait"), ("ACTION_CAPTURE", "capture"), ("ACTION_LOAD", "load"), ("ACTION_JOIN", "join"),
                  ("ACTION_SUPPORTALL_RATION", "supply"), ("ACTION_STEALTH", "hide"), ("ACTION_UNSTEALTH", "unhide"),
                  ("ACTION_DELETE_UNIT", "delete")];
    if let Some((_, t)) = simple.iter().find(|(c, _)| *c == k) {
        return Ok(mv(json!({"type": t})));
    }
    let targeted = [("ACTION_FIRE", "attack"), ("ACTION_MISSILE", "launch"), ("ACTION_SUPPORTSINGLE_REPAIR", "repair")];
    if let Some((_, t)) = targeted.iter().find(|(c, _)| *c == k) {
        return Ok(mv(json!({"type": t, "target": a["at"]})));
    }
    if k == "ACTION_UNLOAD" {
        let cargo = ctx.cargo_of.get(&uid).cloned().unwrap_or_default();
        let mut acts: Vec<Value> = a["drops"].as_array().map(|d| d.iter().filter_map(|d| {
            let i = num(d.get("index"), 99) as usize;
            cargo.get(i).map(|c| mv(json!({"type": "unload", "cargo_id": c, "to": d["to"]})))
        }).collect()).unwrap_or_default();
        if acts.is_empty() {
            return Ok(mv(json!({"type": "wait"})));
        }
        let last = pj(&path[path.len() - 1..]);
        for later in acts.iter_mut().skip(1) {
            later["path"] = last.clone();
        }
        let first = acts.remove(0);
        pending.extend(acts);
        return Ok(first);
    }
    log(&format!("untranslated {k}: playing it as move+wait"));
    Ok(mv(json!({"type": "wait"})))
}

/// The legal actions of the player to move, by libaw's rules.
fn legal(req: &Value) -> Vec<Value> {
    let mut st = state_from(&req["state"]);
    if let Some(p) = req.get("powers").and_then(Value::as_bool) {
        st.powers = p;
    }
    if let Some(d) = req.get("dives").and_then(Value::as_bool) {
        st.dives = d;
    }
    if let Some(b) = req.get("banned").and_then(Value::as_array) {
        st.banned = b.iter().filter_map(Value::as_str).map(libaw::data::UnitType::from).collect();
    }
    if let Some(b) = req.get("lab_units").and_then(Value::as_array) {
        st.lab_units = b.iter().filter_map(Value::as_str).map(libaw::data::UnitType::from).collect();
    }
    if let Some(v) = req.get("seams").and_then(Value::as_bool) {
        st.seams = v;
    }
    libaw::actions::legal_actions(&st).iter().map(action_to_contract).collect()
}

/// Two actions with the same key are the same move for the referee, whatever their path.
fn akey(a: &Value) -> String {
    if a.get("type") == Some(&json!("move")) {
        if let Some(end) = a["path"].as_array().and_then(|p| p.last()) {
            return format!("move|{}|{}|{}", a["unit_id"], end, a["then"]);
        }
    }
    a.to_string()
}

fn wait_key(uid: &Value, tile: &Value) -> String {
    format!("move|{}|{}|{}", uid, tile, json!({"type": "wait"}))
}

/// A legal stand-in for the illegal proposal, or None.
fn fallback(a: &Value, legal: &[Value], index: &HashMap<String, Value>) -> (Option<Value>, &'static str) {
    if a.get("type") != Some(&json!("move")) {
        return (None, "not a move");
    }
    let uid = &a["unit_id"];
    let path = a["path"].as_array().cloned().unwrap_or_default();
    let then = &a["then"];
    let mine: Vec<&Value> = legal.iter().filter(|b| b.get("type") == Some(&json!("move")) && &b["unit_id"] == uid).collect();
    if mine.is_empty() || path.is_empty() {
        return (None, "unit");
    }
    let end = path.last().unwrap();
    if then.get("type") == Some(&json!("attack")) {
        let d = |b: &Value| {
            let e = b["path"].as_array().and_then(|p| p.last()).cloned().unwrap_or(json!([0, 0]));
            (num(e.get(0), 0) - num(end.get(0), 0)).abs() + (num(e.get(1), 0) - num(end.get(1), 0)).abs()
        };
        if let Some(b) = mine.iter().filter(|b| b["then"].get("type") == Some(&json!("attack")) && b["then"]["target"] == then["target"])
            .min_by_key(|b| d(b)) {
            return (Some((*b).clone()), "attack from another tile");
        }
    }
    if let Some(b) = index.get(&wait_key(uid, end)) {
        return (Some(b.clone()), "wait at the tile");
    }
    // Its path is longer than AWBW allows (movement costs differ): as far along it as AWBW allows.
    if path.len() > 2 {
        for tile in path[1..path.len() - 1].iter().rev() {
            if let Some(b) = index.get(&wait_key(uid, tile)) {
                return (Some(b.clone()), "wait part way");
            }
        }
    }
    if let Some(b) = index.get(&wait_key(uid, &path[0])) {
        return (Some(b.clone()), "wait in place");
    }
    (None, "unit")
}

pub type AskFn = extern "C" fn(*const c_char) -> *mut c_char;
pub type FreeFn = extern "C" fn(*mut c_char);

/// One decision. `ask` is the bridge (a position JSON line in, its reply JSON out, freed with `free`).
pub fn decide(req: &Value, ask: &mut dyn FnMut(&Value) -> Value, ai: i64, behavior: i64) -> Value {
    let legal = legal(req);
    let mut index: HashMap<String, Value> = HashMap::new();
    for b in &legal {
        index.entry(akey(b)).or_insert_with(|| b.clone());
    }
    let mut pending = PENDING.lock().unwrap();
    {
        let st = req.get("state").cloned().unwrap_or(Value::Null);
        let turn = (num(st.get("day"), 0), num(st.get("gameState").and_then(|g| g.get("currentTurnPId")), -1));
        let mut last = PENDING_TURN.lock().unwrap();
        if *last != turn {
            pending.clear();
            *last = turn;
        }
    }
    if !pending.is_empty() {
        let q = pending.remove(0);
        if let Some(b) = index.get(&akey(&q)) {
            return b.clone();
        }
        pending.clear();
    }
    let (mut pos, ctx) = position(req, ai, behavior);
    for _ in 0..MAX_ASKS {
        let d = ask(&pos);
        let Some(act) = d.get("action") else {
            log(&format!("bridge: {}", s(d.get("error"))));
            break;
        };
        pending.clear();
        let a = match to_act(act, &ctx, &mut pending) {
            Ok(a) => a,
            Err(e) => {
                log(&e);
                break;
            }
        };
        if let Some(rest) = d.get("actions").and_then(Value::as_array) {
            if rest.len() > 1 {
                let mut extra = vec![];
                for x in &rest[1..] {
                    if let Ok(q) = to_act(x, &ctx, &mut vec![]) {
                        extra.push(q);
                    }
                }
                *pending = extra;
            }
        }
        if let Some(b) = index.get(&akey(&a)) {
            return b.clone();
        }
        let (b, why) = fallback(&a, &legal, &index);
        pending.clear();
        log(&format!("not legal in AWBW: {a} -> {} ({why})", b.as_ref().map(|b| b.to_string()).unwrap_or("ask again".into())));
        if let Some(b) = b {
            return b;
        }
        // Ask again without that option: the unit done, or no funds / no power.
        match a.get("type").and_then(Value::as_str) {
            Some("move") => {
                let start = &a["path"][0];
                for u in pos["units"].as_array_mut().unwrap() {
                    if u["x"] == start[0] && u["y"] == start[1] {
                        u["moved"] = json!(true);
                    }
                }
            }
            Some("build") => {
                let c = pos["current"].as_u64().unwrap_or(0) as usize;
                pos["players"][c]["funds"] = json!(0);
            }
            Some("power") => {
                let c = pos["current"].as_u64().unwrap_or(0) as usize;
                pos["players"][c]["power"] = json!(0);
            }
            _ => break,
        }
    }
    json!({"type": "end_turn"})
}

/// C entry point: one observation line in, one action line out (free it with `cfg_free`).
/// # Safety
/// `obs` is a NUL-terminated string; `ask` returns a NUL-terminated string that `free` releases.
#[no_mangle]
pub unsafe extern "C" fn cfg_decide(obs: *const c_char, ask: AskFn, free: FreeFn, ai: i64, behavior: i64) -> *mut c_char {
    let line = CStr::from_ptr(obs).to_string_lossy();
    let reply = match serde_json::from_str::<Value>(&line) {
        Ok(req) if req.get("state").is_some_and(Value::is_object) => {
            let mut ask_fn = |pos: &Value| -> Value {
                let c = CString::new(pos.to_string()).unwrap_or_default();
                let r = ask(c.as_ptr());
                if r.is_null() {
                    return json!({"error": "no reply"});
                }
                let v = serde_json::from_str(&CStr::from_ptr(r).to_string_lossy()).unwrap_or(json!({"error": "bad reply"}));
                free(r);
                v
            };
            decide(&req, &mut ask_fn, ai, behavior)
        }
        _ => json!({"type": "end_turn", "error": "unreadable observation"}),
    };
    let mut reply = reply;
    if let Value::Object(m) = &mut reply {
        // The strict schema: only the action's own fields.
        let keep = ["type", "power", "at", "unit", "unit_id", "path", "to", "then", "error"];
        let drop: Vec<String> = m.keys().filter(|k| !keep.contains(&k.as_str())).cloned().collect();
        for k in drop {
            m.remove(&k);
        }
    }
    CString::new(reply.to_string()).unwrap_or_default().into_raw()
}

/// # Safety
/// `p` came from `cfg_decide`.
#[no_mangle]
pub unsafe extern "C" fn cfg_free(p: *mut c_char) {
    if !p.is_null() {
        drop(CString::from_raw(p));
    }
}
