//! Compares the packed bot API with Battle Lab's own (tests/parity.py drives it; ../README.md, "Checking the
//! packed API"). Four commands:
//!
//!   parity record FILE EVERY            positions from a referee record (docs/observations.md)
//!   parity play START SEED DAYS EVERY   positions from a game of random moves on a start file
//!   parity serve                        the packed API, driven by lines on stdin
//!   parity referee START SEED DAYS      a game's referee, driven by actions on stdin
//!
//! A position is a line {"obs", "funds", "limit"}: the canonical observation of the seat to move, and what the
//! observation doesn't carry. `serve` takes {"obs"} (a new game's first question), {"next": obs} (the same
//! game's next one), {"ask": [METHOD, PATH, BODY]}, {"submit": BODY's request, the same way} (answers with
//! {"decided"} if it was a move, else {"answer"}) and {"answer": true} (that move's answer, once the next question
//! is there), and answers each with a line. `referee` prints a position, or {"over"}, after every action.
use arena::obs::observation_bytes;
use arena::rerun::Xorshift;
use libaw::actions::{legal_actions, Action, Then};
use libaw::awbw::action_from_contract;
use libaw::obs::ObsSettings;
use libaw::{fog, sim, State};
use sealed_runner::api::Api;
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::sync::{mpsc, Arc};
use std::time::Duration;

fn emit(s: &State, from: &str) {
    let set = ObsSettings { game: "parity".into(), think_ms: 1000, turn_ms: None };
    let obs: Value = serde_json::from_slice(&observation_bytes(s, s.current, &set)).expect("an observation");
    println!("{}", json!({"from": from, "obs": obs, "funds": s.funds_per_property, "limit": s.unit_limit}));
}

fn record(file: &str, every: usize) {
    let rec: Value = serde_json::from_str(&std::fs::read_to_string(file).expect(file)).expect(file);
    let mut s: State = serde_json::from_value(rec["start"].clone()).expect("start");
    let mut dice = Xorshift::new(rec["seed"].as_u64().expect("seed"));
    for (i, m) in rec["moves"].as_array().expect("moves").iter().enumerate() {
        if i % every == 0 {
            emit(&s, &format!("{file} move {i}"));
        }
        let a = action_from_contract(&fog::player_view(&s, s.current), &m["action"]).expect("a recorded move");
        if sim::step(&mut s, &a, &mut |lo, hi| dice.roll(lo, hi)).is_err() {
            break;
        }
    }
}

/// Random moves that lean toward what makes positions differ: building, loading, unloading, diving, powers.
/// The start of a random game: COs, funds and fog by the dice, with every rule on.
fn setup(file: &str, seed: u64, dice: &mut Xorshift) -> Option<State> {
    let text = std::fs::read_to_string(file).expect(file);
    // A start file, or the start of a recorded game.
    let mut s: State = match serde_json::from_str::<Value>(&text).expect(file)["start"].take() {
        Value::Null => arena::load_state(&text).expect(file),
        start => serde_json::from_value(start).expect(file),
    };
    if s.players.len() != 2 {
        eprintln!("{file}: {} players, and the bot API is for two", s.players.len());
        return None;
    }
    // Players 1 and 2, as in Battle Lab's games: its API takes the other one to be 3 - yours.
    let mut ids: Vec<_> = s.players.iter().map(|p| (p.order, p.id)).collect();
    ids.sort_unstable();
    let n = |id: u32| if id == ids[0].1 { 1 } else { 2 };
    s.players.iter_mut().for_each(|p| (p.id, p.team) = (n(p.id), n(p.id).to_string()));
    s.units.values_mut().for_each(|u| u.owner = n(u.owner));
    s.buildings.values_mut().for_each(|b| b.owner = b.owner.map(n));
    s.current = n(s.current);
    (s.fog, s.powers, s.dives, s.seams) = (seed % 3 == 0, true, true, true);
    s.banned.clear();
    s.funds_per_property = [1000, 2000, 3000][seed as usize % 3];
    let table: Value = serde_json::from_str(include_str!("../data/cos.json")).expect("COs");
    let cos: Vec<&String> = table.as_object().expect("COs").keys().collect();
    for p in &mut s.players {
        let name = cos[dice.roll(0, cos.len() as i32 - 1) as usize].as_str();
        p.co = name.into();
        let stars = |k: &str| table[name][k]["PowerStars"].as_i64().unwrap_or(0) * 90_000;
        (p.cop_cost, p.scop_cost) = (stars("cop"), stars("scop"));
        p.funds += 20_000;
    }
    Some(s)
}

fn play(file: &str, seed: u64, days: u32, every: usize) {
    let mut dice = Xorshift::new(seed);
    let Some(mut s) = setup(file, seed, &mut dice) else { return };
    let (mut n, mut turn) = (0, 0);
    while s.day <= days && s.players.iter().filter(|p| !p.eliminated).count() > 1 {
        if turn == 0 && dice.roll(0, 3) == 0 {
            let me = s.current;
            if let Some(p) = s.players.iter_mut().find(|p| p.id == me) {
                p.meter = [p.cop_cost, p.scop_cost][dice.roll(0, 1) as usize];
            }
        }
        if n % every == 0 {
            emit(&s, &format!("{file} seed {seed} step {n}"));
        }
        let v = fog::player_view(&s, s.current);
        let legal = legal_actions(&v);
        let weight = |a: &Action| match a {
            Action::Power { .. } => 400,
            Action::Build { .. } => 40,
            Action::Move { then: Then::Wait, .. } => 1,
            Action::Move { .. } => 25,
            _ => 1,
        };
        let total: i32 = legal.iter().map(weight).sum();
        let mut a = Action::EndTurn;
        if turn < 60 && total > 0 {
            let mut at = dice.roll(0, total - 1);
            for x in &legal {
                at -= weight(x);
                if at < 0 {
                    a = x.clone();
                    break;
                }
            }
        }
        turn = if a == Action::EndTurn { 0 } else { turn + 1 };
        n += 1;
        let before = s.clone();
        if sim::step(&mut s, &a, &mut |lo, hi| dice.roll(lo, hi)).is_err() {
            s = before;
            turn = 0;
            if sim::step(&mut s, &Action::EndTurn, &mut |lo, hi| dice.roll(lo, hi)).is_err() {
                break;
            }
        }
    }
}

fn serve() {
    let mut api = Arc::new(Api::default());
    let mut decided: Option<mpsc::Receiver<Value>> = None;
    let mut sent: Option<std::thread::JoinHandle<(u16, Value)>> = None;
    let mut out = std::io::stdout().lock();
    let ask = |api: &Api, q: &Value| {
        let body = if q[2].is_null() { vec![] } else { q[2].to_string().into_bytes() };
        api.request(q[0].as_str().unwrap_or(""), q[1].as_str().unwrap_or(""), &body)
    };
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        let q: Value = serde_json::from_str(&line).expect("a command");
        let answer = if q["ask"].is_array() {
            json!(ask(&api, &q["ask"]))
        } else if q["submit"].is_array() {
            let (a, r) = (api.clone(), q["submit"].clone());
            let t = std::thread::spawn(move || ask(&a, &r));
            let d = decided.as_ref().expect("a question first");
            loop {
                if let Ok(action) = d.recv_timeout(Duration::from_millis(1)) {
                    sent = Some(t);
                    break json!({"decided": action});
                }
                if t.is_finished() {
                    // A move is decided before its answer, so look once more.
                    if let Ok(action) = d.recv_timeout(Duration::from_millis(50)) {
                        sent = Some(t);
                        break json!({"decided": action});
                    }
                    break json!({"answer": t.join().expect("an answer")});
                }
            }
        } else if q["answer"].is_boolean() {
            json!({"answer": sent.take().expect("a move first").join().expect("an answer")})
        } else {
            let obs = if q["obs"].is_object() {
                api = Arc::new(Api::default());
                q["obs"].clone()
            } else {
                q["next"].clone()
            };
            let (tx, rx) = mpsc::channel();
            let a = api.clone();
            std::thread::spawn(move || tx.send(a.decide(&obs)));
            decided = Some(rx);
            loop {
                let g = api.request("GET", "/games", b"").1["games"][0].take();
                if g.is_object() && g["currentPlayerId"] == g["playerId"] {
                    break;
                }
            }
            json!({})
        };
        writeln!(out, "{answer}").and_then(|_| out.flush()).expect("stdout");
    }
}

/// A game's referee. A recorded game starts as it did, with its COs; any other start as `play` sets it up.
fn referee(file: &str, seed: u64, days: u32) {
    let mut dice = Xorshift::new(seed);
    let rec: Value = serde_json::from_str(&std::fs::read_to_string(file).expect(file)).expect(file);
    let mut s = match &rec["start"] {
        Value::Null => match setup(file, seed, &mut dice) {
            Some(s) => s,
            None => return,
        },
        start => serde_json::from_value(start.clone()).expect("start"),
    };
    let set = ObsSettings { game: "parity".into(), think_ms: 1000, turn_ms: None };
    let mut note = json!({});
    let mut lines = std::io::stdin().lock().lines();
    loop {
        if s.day > days || s.players.iter().filter(|p| !p.eliminated).count() < 2 {
            println!("{}", json!({"over": true, "day": s.day, "note": note}));
            return;
        }
        let obs: Value = serde_json::from_slice(&observation_bytes(&s, s.current, &set)).expect("an observation");
        println!("{}", json!({"obs": obs, "funds": s.funds_per_property, "limit": s.unit_limit, "note": note}));
        let Some(Ok(line)) = lines.next() else { return };
        let action: Value = serde_json::from_str(&line).expect("an action");
        let a = action_from_contract(&fog::player_view(&s, s.current), &action).unwrap_or_else(|e| panic!("not an action: {line}: {e}"));
        let before = s.clone();
        sim::step(&mut s, &a, &mut |lo, hi| dice.roll(lo, hi)).unwrap_or_else(|e| panic!("refused: {line}: {e:?}"));
        note = json!({});
        if let Action::Move { unit, path, then } = a {
            let end = path.last().copied();
            note["trapped"] = json!(!matches!(then, Then::Join | Then::Load) && s.units.get(&unit).is_some_and(|u| Some((u.x, u.y)) != end));
            if let Then::Attack { target } = then {
                note["died attacking"] = json!(!s.units.contains_key(&unit));
                note["killed"] = json!(before.unit_at(target.0, target.1).is_some() && s.unit_at(target.0, target.1).is_none());
            }
        }
    }
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let n = |i: usize| a[i].parse::<u64>().expect("a number");
    match a.first().map(String::as_str) {
        Some("record") => record(&a[1], n(2) as usize),
        Some("play") => play(&a[1], n(2), n(3) as u32, n(4) as usize),
        Some("serve") => serve(),
        Some("referee") => referee(&a[1], n(2), n(3) as u32),
        _ => eprintln!("parity record FILE EVERY | play START SEED DAYS EVERY | serve | referee START SEED DAYS"),
    }
}
