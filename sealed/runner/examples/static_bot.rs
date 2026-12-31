//! A test bot that is one static program and speaks `bot stdio` (../../CONTRACT.md). It is set up only by its environment: it
//! searches for BOT_THINK_MS on BOT_THREADS threads, and then plays the baseline's move whatever it found.
use libaw::{awbw::action_to_contract, baseline};
use std::io::{BufRead, Write};
use std::time::{Duration, Instant};

fn main() {
    let setting = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<u64>().ok()).unwrap_or_else(|| panic!("{k} isn't set"));
    let (think, threads) = (Duration::from_millis(setting("BOT_THINK_MS")), setting("BOT_THREADS"));
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        let start = Instant::now();
        let v = serde_json::from_str(&line).ok().and_then(|o| sealed_runner::view::view_of(&o)).expect("a position");
        let work: u64 = std::thread::scope(|s| {
            let all: Vec<_> = (0..threads).map(|_| s.spawn(|| (0u64..).take_while(|_| start.elapsed() < think).map(|_| (!baseline::ranked(&v).is_empty()) as u64).sum::<u64>())).collect();
            all.into_iter().map(|t| t.join().unwrap()).sum()
        });
        eprintln!("{work} searches in {:?}", start.elapsed());
        writeln!(out, "{}", action_to_contract(&baseline::choose(&v))).and_then(|_| out.flush()).unwrap();
    }
}
