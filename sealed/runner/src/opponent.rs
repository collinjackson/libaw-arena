//! The local check's referee and other seat (libaw's baseline policy), for `author check`. It sends the seat
//! being checked the canonical observations a real referee sends, one a line, and reads one action a line.
//! Then `{"strike": why, ...}` for each reply a referee would refuse, and last `{"result": ...}`.
//!
//!   opponent [--seat 1|2] [--fog] [--days N] [--map FILE]
use arena::obs::observation_bytes;
use arena::referee::{action_for_mover, legal_for_mover, Dice};
use arena::rerun::outcome;
use libaw::actions::Action;
use libaw::awbw::action_to_contract;
use libaw::obs::ObsSettings;
use libaw::{baseline, fog};
use serde_json::{json, Value};
use std::io::{BufRead, Write};

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let opt = |n: &str| a.iter().position(|x| x == n).and_then(|i| a.get(i + 1)).cloned();
    let seat: usize = opt("--seat").and_then(|s| s.parse().ok()).unwrap_or(1);
    let days: u32 = opt("--days").and_then(|s| s.parse().ok()).unwrap_or(12);
    let map = match opt("--map") {
        Some(f) => std::fs::read_to_string(&f).unwrap_or_else(|e| panic!("{f}: {e}")),
        None => include_str!("../../../maps/skirmish.json").to_string(),
    };
    let mut s = arena::load_state(&map).expect("a map");
    (s.fog, s.powers, s.dives) = (a.iter().any(|x| x == "--fog"), true, true);
    let mut order: Vec<_> = s.players.iter().map(|p| (p.order, p.id)).collect();
    order.sort_unstable();
    let me = order[(seat - 1).min(order.len() - 1)].1;
    let set = ObsSettings { game: "check-1".into(), think_ms: 1000, turn_ms: None };
    let mut dice = Dice::new(seat as u64);
    let (mut out, mut input) = (std::io::stdout().lock(), std::io::stdin().lock().lines());
    let mut this_turn = 0;
    let result = loop {
        if let Some(r) = outcome(&s, days) {
            break r;
        }
        let action = if s.current != me {
            let a = baseline::choose(&fog::player_view(&s, s.current));
            if legal_for_mover(&s, &a) { a } else { Action::EndTurn }
        } else {
            let mut line = observation_bytes(&s, me, &set);
            line.push(b'\n');
            if out.write_all(&line).and_then(|_| out.flush()).is_err() {
                return;
            }
            let Some(Ok(reply)) = input.next() else { return };
            let v: Value = serde_json::from_str(&reply).unwrap_or(Value::Null);
            let mut strike = |why: String| {
                let _ = writeln!(out, "{}", json!({"strike": why, "day": s.day, "reply": v}));
            };
            match action_for_mover(&s, &v) {
                Ok(a) if legal_for_mover(&s, &a) => {
                    if let Some(e) = v["error"].as_str().filter(|_| a == Action::EndTurn) {
                        strike(e.to_string());
                    }
                    a
                }
                Ok(_) => { strike("not a legal action here".into()); Action::EndTurn }
                Err(e) => { strike(e); Action::EndTurn }
            }
        };
        this_turn = if action == Action::EndTurn { 0 } else { this_turn + 1 };
        let action = if this_turn > 400 { this_turn = 0; Action::EndTurn } else { action };
        let before = s.clone();
        if let Err(e) = dice.step(&mut s, &action) {
            s = before;
            let _ = writeln!(out, "{}", json!({"strike": format!("the engine refused it: {e}"), "day": s.day, "reply": action_to_contract(&action)}));
            let _ = dice.step(&mut s, &Action::EndTurn);
        }
    };
    let won = result["winners"].as_array().is_some_and(|w| w.contains(&json!(me.to_string())));
    let _ = writeln!(out, "{}", json!({"result": result, "won": won}));
}
