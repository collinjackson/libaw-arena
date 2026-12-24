//! Measures what the host's answers cost, to set `bot::ASK_FUEL_*` (docs/bot-abi.md, "What things
//! cost"). Replays games (libaw-arena-game records) and, at every decision, times each ask kind
//! natively and each given bot's decision in wasmtime, then prints the host's time per answer byte
//! (per legal action for BASELINE) and the bots' fuel per nanosecond, and their product: the fuel
//! that buys the same time.
//!
//!   cargo run --release --example ask_cost -- GAME.json... --bot NAME=BOT.wasm...
use arena::bot::{Limits, WasmBot};
use libaw::{fog, State};
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (mut games, mut bots) = (vec![], vec![]);
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--bot" {
            let (n, p) = args[i + 1].split_once('=').expect("--bot NAME=PATH");
            bots.push(WasmBot::new(n, &std::fs::read(p).unwrap(), Limits::default()).unwrap());
            i += 2;
        } else {
            games.push(args[i].clone());
            i += 1;
        }
    }
    let kinds = [("LEGAL", 0), ("UNITS", 1), ("BUILDINGS", 2), ("GAME", 3), ("TERRAIN", 4), ("VIEW", 5), ("BASELINE", 6)];
    // Per kind: total ns, total work units (bytes, or legal actions for BASELINE), calls.
    let mut host = vec![(0u128, 0u128, 0u64); kinds.len()];
    // Per bot: total ns and fuel, of the decisions that used at least 1M fuel (so timing is meaningful).
    let mut wasm: Vec<(u128, u128, u64)> = vec![(0, 0, 0); bots.len()];
    let mut views = 0;
    for g in &games {
        let rec: serde_json::Value = serde_json::from_slice(&std::fs::read(g).unwrap()).unwrap();
        let mut s: State = serde_json::from_value(rec["start"].clone()).unwrap();
        let mut dice = arena::referee::Dice::new(rec["seed"].as_u64().unwrap());
        for (k, m) in rec["moves"].as_array().unwrap().iter().enumerate() {
            if k % 7 == 0 {
                let view = fog::player_view(&s, s.current);
                let legal = arena_abi::legal(&view);
                views += 1;
                for (j, &(_, kind)) in kinds.iter().enumerate() {
                    let reps = if kind == 6 { 1 } else { 20 };
                    let t = Instant::now();
                    let mut n = 0;
                    for _ in 0..reps {
                        n = arena_abi::answer(&view, &legal, kind, 0).len();
                    }
                    host[j].0 += t.elapsed().as_nanos() / reps;
                    host[j].1 += if kind == 6 { legal.len() as u128 } else { n as u128 };
                    host[j].2 += 1;
                }
                for (b, bot) in bots.iter_mut().enumerate() {
                    let t = Instant::now();
                    let r = bot.act(view.clone());
                    let ns = t.elapsed().as_nanos();
                    if r.fuel_used > 1_000_000 {
                        wasm[b].0 += ns;
                        wasm[b].1 += (r.fuel_used - r.ask_fuel) as u128;
                        wasm[b].2 += 1;
                    }
                }
            }
            let a = arena::referee::action_for_mover(&s, &m["action"]).unwrap();
            dice.step(&mut s, &a).unwrap();
        }
    }
    println!("{views} positions");
    for (j, (name, _)) in kinds.iter().enumerate() {
        let (ns, w, c) = host[j];
        println!("{name:10} {:>9.1} ns/call  {:>8.3} ns/{}", ns as f64 / c as f64, ns as f64 / w.max(1) as f64, if j == 6 { "legal action" } else { "byte" });
    }
    for (b, bot) in bots.iter().enumerate() {
        let (ns, f, c) = wasm[b];
        if c > 0 {
            println!("{:20} {:>6.3} fuel/ns over {c} decisions", bot.name, f as f64 / ns as f64);
        }
    }
}
