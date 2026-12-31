//! A test bot that is one static program and speaks `bot stdio` (../../CONTRACT.md). It plays the baseline's moves, and it is
//! set up only by its environment. A name with the game's number after it, like BOT_THINK_MS_12, is for that game alone:
//!
//! - BOT_THINK_MS, BOT_THREADS: it searches so long on so many threads before each move.
//! - BOT_SLOW_DAY, BOT_SLOW_MS: on that day it searches for this time instead.
//! - BOT_STOP: after this many moves it stops reading and answering.
use libaw::{awbw::action_to_contract, baseline};
use std::io::{BufRead, Write};
use std::time::{Duration, Instant};

fn main() {
    let mut out = std::io::stdout().lock();
    for (n, line) in std::io::stdin().lock().lines().map_while(Result::ok).enumerate() {
        let start = Instant::now();
        let o: serde_json::Value = serde_json::from_str(&line).expect("JSON");
        let game = o["game"].as_str().and_then(|g| g.rsplit('-').next()).unwrap_or("");
        let setting = |k: &str| std::env::var(format!("{k}_{game}")).or_else(|_| std::env::var(k)).ok().and_then(|v| v.parse::<u64>().ok());
        let needed = |k: &str| setting(k).unwrap_or_else(|| panic!("{k} isn't set"));
        while setting("BOT_STOP").is_some_and(|after| n as u64 >= after) {
            std::thread::sleep(Duration::from_secs(60));
        }
        let slow = setting("BOT_SLOW_DAY").is_some_and(|day| o["state"]["day"].as_u64() == Some(day));
        let (think, threads) = (Duration::from_millis(needed(if slow { "BOT_SLOW_MS" } else { "BOT_THINK_MS" })), needed("BOT_THREADS"));
        let v = sealed_runner::view::view_of(&o).expect("a position");
        let work: u64 = std::thread::scope(|s| {
            let all: Vec<_> = (0..threads).map(|_| s.spawn(|| (0u64..).take_while(|_| start.elapsed() < think).map(|_| (!baseline::ranked(&v).is_empty()) as u64).sum::<u64>())).collect();
            all.into_iter().map(|t| t.join().unwrap()).sum()
        });
        eprintln!("{work} searches in {:?}", start.elapsed());
        writeln!(out, "{}", action_to_contract(&baseline::choose(&v))).and_then(|_| out.flush()).unwrap();
    }
}
