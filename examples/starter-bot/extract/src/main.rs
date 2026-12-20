//! Recorded AWBW games in, training data out. Reads games on stdin as replay-API turn records,
//! one JSON record per line, each game ended by a line `END` (train.py writes them, converting
//! AWBW's replay zips with libaw's tools/awbw_zip.py). Every recorded action is replayed through
//! libaw's engine (`awbw_actions::replay_turn`), and at each one the seat's view is asked the
//! same questions the arena answers a bot, so the features match what the bot sees in play.
//!
//!     starter-extract data OUT_DIR [--negatives K] [--keep P] [--seed S]
//!         writes OUT_DIR/x.f32: per kept decision, 1 + K rows of features, the move the player
//!         chose first and then K other legal actions drawn at random (with replacement);
//!         OUT_DIR/n.u32: each decision's number of legal actions. --keep P keeps that share
//!         of decisions (default 0.25), so a few thousand games fit in memory.
//!     starter-extract explain WEIGHTS STATE.json
//!         prints the model's top moves for a position (`arena start` or `arena turn --after` writes one).
//!     starter-extract eval WEIGHTS
//!         plays the model over every decision of the games and prints how often its pick is the
//!         move the player made (top-1 over the whole legal list), as JSON.
use arena_abi::libaw::actions::Action;
use arena_abi::libaw::awbw_actions::{replay_turn, TurnLog};
use arena_abi::libaw::{fog, State};
use arena_abi::{answer, legal, BUILDINGS, GAME, LEGAL, TERRAIN, UNITS};
use serde_json::Value;
use starter_features::{Model, Position, N_FEATURES};
use std::io::{BufRead, BufWriter, Write};

fn die(msg: &str) -> ! {
    eprintln!("starter-extract: {msg}");
    std::process::exit(2)
}

/// The same action for our purposes: the same unit going to the same tile to do the same
/// thing (the path a person took and the engine's cheapest path may differ).
fn same(a: &Action, b: &Action) -> bool {
    match (a, b) {
        (Action::Move { unit: u1, path: p1, then: t1 }, Action::Move { unit: u2, path: p2, then: t2 }) => {
            u1 == u2 && p1.last() == p2.last() && t1 == t2
        }
        _ => a == b,
    }
}

/// A small, fixed random number generator, so the same games give the same data.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// One decision: the position as the arena would show it to the seat, and the index of the
/// action the player chose in its legal list (None if the engine didn't offer it).
fn decision(s: &State, chosen: &Action) -> Option<(Position, usize)> {
    let view = fog::player_view(s, s.current);
    let list = legal(&view);
    let i = list.iter().position(|a| same(a, chosen))?;
    let ask = |k| answer(&view, &list, k, 0);
    Some((Position::new(&ask(LEGAL), &ask(UNITS), &ask(BUILDINGS), &ask(GAME), &ask(TERRAIN)), i))
}

/// Replays one game's turn records, calling `f` at every decision that `want` picks (asking it
/// first saves describing the decisions we skip). Returns (decisions seen, decisions the engine
/// couldn't match, turns it couldn't replay).
fn game(turns: &[Value], want: &mut dyn FnMut() -> bool, f: &mut dyn FnMut(Position, usize)) -> (u64, u64, u64) {
    let (mut seen, mut missed, mut bad) = (0, 0, 0);
    let mut prev: Option<State> = None;
    for w in turns.windows(2) {
        let mut log = TurnLog::default();
        let res = replay_turn(&w[0], &w[1], prev.as_ref(), false, &mut log, &mut |s, a| {
            seen += 1;
            if !want() {
                return;
            }
            match decision(s, a) {
                Some((p, i)) => f(p, i),
                None => missed += 1,
            }
        });
        match res {
            Ok(s) => prev = Some(s),
            Err(_) => {
                bad += 1;
                prev = None;
            }
        }
    }
    (seen, missed, bad)
}

/// Reads games from stdin, one at a time.
fn each_game(mut f: impl FnMut(&[Value])) {
    let mut turns = Vec::new();
    for line in std::io::stdin().lock().lines() {
        let line = line.unwrap_or_else(|e| die(&e.to_string()));
        if line.trim() == "END" {
            f(&turns);
            turns.clear();
        } else if !line.trim().is_empty() {
            match serde_json::from_str(&line) {
                Ok(v) => turns.push(v),
                Err(e) => die(&format!("bad turn record: {e}")),
            }
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str, default: &str| -> String {
        args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned().unwrap_or_else(|| default.to_string())
    };
    let (mut games, mut seen, mut missed, mut bad) = (0u64, 0u64, 0u64, 0u64);
    match args.first().map(String::as_str) {
        Some("data") => {
            let dir = args.get(1).unwrap_or_else(|| die("data OUT_DIR"));
            let k: usize = flag("--negatives", "15").parse().unwrap_or_else(|_| die("--negatives K"));
            let keep: f64 = flag("--keep", "0.25").parse().unwrap_or_else(|_| die("--keep P"));
            let mut rng = Rng(flag("--seed", "1").parse::<u64>().unwrap_or(1).wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
            std::fs::create_dir_all(dir).unwrap_or_else(|e| die(&e.to_string()));
            let open = |n: &str| BufWriter::new(std::fs::File::create(format!("{dir}/{n}")).unwrap_or_else(|e| die(&e.to_string())));
            let (mut xs, mut ns) = (open("x.f32"), open("n.u32"));
            let mut row = [0f32; N_FEATURES];
            let mut kept = 0u64;
            each_game(|turns| {
                let rng = std::cell::RefCell::new(&mut rng);
                let (s, m, b) = game(turns, &mut || rng.borrow_mut().unit() < keep, &mut |p, chosen| {
                    let n = p.legal.len();
                    if n < 2 {
                        return;
                    }
                    let mut rng = rng.borrow_mut();
                    let mut put = |i: usize, xs: &mut BufWriter<std::fs::File>| {
                        p.features(i, &mut row);
                        for v in row {
                            xs.write_all(&v.to_le_bytes()).unwrap();
                        }
                    };
                    put(chosen, &mut xs);
                    for _ in 0..k {
                        let mut j = (rng.next() % (n as u64 - 1)) as usize;
                        if j >= chosen {
                            j += 1;
                        }
                        put(j, &mut xs);
                    }
                    ns.write_all(&(n as u32).to_le_bytes()).unwrap();
                    kept += 1;
                });
                games += 1;
                (seen, missed, bad) = (seen + s, missed + m, bad + b);
            });
            xs.flush().unwrap();
            ns.flush().unwrap();
            println!("{}", serde_json::json!({"games": games, "decisions": seen, "unmatched": missed,
                "bad_turns": bad, "kept": kept, "rows_per_decision": 1 + k, "features": N_FEATURES}));
        }
        Some("eval") => {
            let w = std::fs::read(args.get(1).unwrap_or_else(|| die("eval WEIGHTS"))).unwrap_or_else(|e| die(&e.to_string()));
            let model = Model::from_bytes(&w).unwrap_or_else(|| die("not a weights file for these features"));
            let (mut right, mut chance, mut counted) = (0u64, 0f64, 0u64);
            each_game(|turns| {
                let (s, m, b) = game(turns, &mut || true, &mut |p, chosen| {
                    if p.legal.len() < 2 {
                        return;
                    }
                    counted += 1;
                    chance += 1.0 / p.legal.len() as f64;
                    if model.pick(&p) == Some(chosen) {
                        right += 1;
                    }
                });
                games += 1;
                (seen, missed, bad) = (seen + s, missed + m, bad + b);
            });
            let c = counted.max(1) as f64;
            println!("{}", serde_json::json!({"games": games, "decisions": counted, "unmatched": missed, "bad_turns": bad,
                "top1": right as f64 / c, "random_top1": chance / c}));
        }
        Some("explain") => {
            // The model's view of one position: its top moves and their scores.
            let w = std::fs::read(args.get(1).unwrap_or_else(|| die("explain WEIGHTS STATE.json"))).unwrap_or_else(|e| die(&e.to_string()));
            let model = Model::from_bytes(&w).unwrap_or_else(|| die("not a weights file for these features"));
            let f = args.get(2).unwrap_or_else(|| die("explain WEIGHTS STATE.json"));
            let s: State = serde_json::from_slice(&std::fs::read(f).unwrap_or_else(|e| die(&e.to_string()))).unwrap_or_else(|e| die(&e.to_string()));
            let view = fog::player_view(&s, s.current);
            let list = legal(&view);
            let ask = |k| answer(&view, &list, k, 0);
            let p = Position::new(&ask(LEGAL), &ask(UNITS), &ask(BUILDINGS), &ask(GAME), &ask(TERRAIN));
            let mut x = [0f32; N_FEATURES];
            let mut scored: Vec<(f32, usize)> = (0..list.len()).map(|i| { p.features(i, &mut x); (model.score(&x), i) }).collect();
            scored.sort_by(|a, b| b.0.total_cmp(&a.0));
            for (sc, i) in scored.iter().take(15) {
                println!("{sc:8.3}  {}", arena_abi::libaw::view::describe(&view, &list[*i]));
            }
        }
        _ => die("usage: starter-extract data OUT_DIR [--negatives K] [--keep P] [--seed S] | eval WEIGHTS | explain WEIGHTS STATE.json"),
    }
}
