//! Compares the packed bot API with Battle Lab's own (tests/parity.py drives it; ../README.md, "Checking the
//! packed API"). Three commands:
//!
//!   parity record FILE EVERY            positions from a referee record (docs/observations.md)
//!   parity play START SEED DAYS EVERY   positions from a game of random moves on a start file
//!   parity serve                        the packed API, driven by lines on stdin
//!
//! A position is a line {"obs", "funds", "limit"}: the canonical observation of the seat to move, and what the
//! observation doesn't carry. `serve` takes {"obs"} (a new game's first question), {"next": obs} (the same
//! game's next one) and {"ask": [METHOD, PATH, BODY]}, and answers each with a line.
use arena::rerun::Xorshift;
use libaw::actions::{legal_actions, Action, Then};
use libaw::awbw::action_from_contract;
use libaw::obs::{observation_bytes, ObsSettings};
use libaw::{fog, sim, State};
use sealed_runner::api::Api;
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::sync::{mpsc, Arc};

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
fn play(file: &str, seed: u64, days: u32, every: usize) {
    let mut dice = Xorshift::new(seed);
    let text = std::fs::read_to_string(file).expect(file);
    // A start file, or the start of a recorded game.
    let mut s: State = match serde_json::from_str::<Value>(&text).expect(file)["start"].take() {
        Value::Null => arena::load_state(&text).expect(file),
        start => serde_json::from_value(start).expect(file),
    };
    if s.players.len() != 2 {
        return eprintln!("{file}: {} players, and the bot API is for two", s.players.len());
    }
    (s.fog, s.powers, s.dives) = (seed % 3 == 0, true, true);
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
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        let q: Value = serde_json::from_str(&line).expect("a command");
        let answer = if let Some(ask) = q["ask"].as_array() {
            let body = if ask[2].is_null() { vec![] } else { ask[2].to_string().into_bytes() };
            let (status, body) = api.request(ask[0].as_str().unwrap_or(""), ask[1].as_str().unwrap_or(""), &body);
            json!([status, body])
        } else {
            let obs = if q["obs"].is_object() {
                api = Arc::new(Api::default());
                q["obs"].clone()
            } else {
                q["next"].clone()
            };
            let last = decided.take().and_then(|d| d.try_recv().ok());
            let (tx, rx) = mpsc::channel();
            let (a, before) = (api.clone(), api.request("GET", "/games", b"").1["games"][0]["version"].clone());
            std::thread::spawn(move || tx.send(a.decide(&obs)));
            decided = Some(rx);
            while api.request("GET", "/games", b"").1["games"][0]["version"] == before {
                std::thread::yield_now();
            }
            json!({"decided": last})
        };
        writeln!(out, "{answer}").and_then(|_| out.flush()).expect("stdout");
    }
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let n = |i: usize| a[i].parse::<u64>().expect("a number");
    match a.first().map(String::as_str) {
        Some("record") => record(&a[1], n(2) as usize),
        Some("play") => play(&a[1], n(2), n(3) as u32, n(4) as usize),
        Some("serve") => serve(),
        _ => eprintln!("parity record FILE EVERY | play START SEED DAYS EVERY | serve"),
    }
}
