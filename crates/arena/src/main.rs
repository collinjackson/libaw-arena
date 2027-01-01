//! arena: play, check and rank sandboxed bot games.
//!
//!   arena play  --map MAP.json --bot NAME=BOT.wasm --bot NAME=BOT.wasm [--seed N] [--days N] [--fuel N] --out GAME.json
//!   arena verify GAME.json...
//!   arena storyboards GAME.json --out DIR       (one libaw storyboard per turn, for libaw's replay viewer)
//!   arena page RR_DIR... --out SITE             (the site: one round-robin per mode; see src/page.rs)
//!   arena round-robin --map MAP.json --bot NAME=BOT.wasm... [--seed N] [--days N] [--fuel N] --out DIR
//!   arena start --map MAP.json [--mode NAME] --out STATE.json      (a game's first state)
//!   arena turn --state STATE.json --bot NAME=BOT.wasm --seed N --out TURN.json [--after STATE.json]
//!   arena check-turn --state STATE.json TURN.json [--out STATE.json]
//!   arena predict check|run|dump|score ...      (win-chance models: src/predict_cli.rs, docs/predict-abi.md)
//!   arena spot-check GAME.json --seat ID --beacon ROUND:RANDOMNESS [--k N] --out DIR
//!
//!   arena rerun RECORD.json --transcript SEAT=TRANSCRIPT.json... [--jwks JWKS.json]
//!               [--digest sha256:...] [--commitment HEX] [--verify BIN | --no-signatures]
//!               [--bots --bot SEAT=MODULE.wasm[@SHA256]... [--fuel N]]
//!
//! `rerun` replays a verified game from the referee's record (src/rerun.rs), recomputes every
//! observation each verified seat should have been sent and checks it against the hash the seat
//! signed, checks every action and state, and runs sealed/verify on each transcript for the
//! signatures and their binding to the commitment, game and seat (`go run ./verify` in this
//! checkout's sealed/, or --verify BIN, a built verify). Exit 0: every check passed; 1: a check
//! failed (the report names the first divergence); 3: the replay passed but the signatures
//! weren't checked (--no-signatures, or no verify found). With --bots it also re-executes each
//! open seat's module (refused unless its sha256 is the @SHA256 pin, when given) at every one of
//! the seat's decisions, and checks it picks the action the record applied.
//!
//! `spot-check` picks N (default 1) of a seat's decisions with a drand round drawn after the
//! game and writes each one's view (postcard, decision-J.view) and what its proof must show
//! (decision-J.json: the move, the pick, the view's sha256), for the bot's owner to prove.
//!
//! `turn` plays the seat to move's turn of an asynchronous game, the step a bot's owner runs (and,
//! for a private bot, will prove); `check-turn` is the arena's side: it replays the turn record on
//! the state and writes the state after.
//!
//! --manifest bots/out/manifest.json (from scripts/build_registry.py) adds its bots, and each
//! game record names the repo and commit a bot was built from.
//!
//! --mode NAME applies one of modes.json's settings (fog, starting funds, funds per property) to
//! the map; records and standings.json say which. `arena page` takes one round-robin per mode.
//!
//! --beacon ROUND:RANDOMNESS (a drand quicknet round, fetched before the games) replaces --seed:
//! game i's seed is referee::beacon_seed(RANDOMNESS, i), and the record says so for verify.
//!
//! Bots take the seats in turn order (the first --bot moves first). round-robin plays every pair
//! twice, once from each seat, with seeds seed, seed+1, ...; it writes each game and standings.json.

mod predict_cli;

use arena::bot::{Limits, WasmBot};
use arena::referee::{self, Rules};
use libaw::{PlayerId, State};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::process::exit;

fn die(msg: &str) -> ! {
    eprintln!("arena: {msg}");
    exit(2)
}

struct Opts {
    map: Option<String>,
    bots: Vec<(String, String)>,
    seed: u64,
    rules: Rules,
    limits: Limits,
    out: Option<String>,
    state: Option<String>,
    after: Option<String>,
    seat: Option<PlayerId>,
    k: usize,
    beacon: Option<(u64, String)>,
    /// Bot name -> {repo, commit}, from --manifest.
    sources: BTreeMap<String, Value>,
    /// The mode's entry from modes.json, if --mode was given.
    mode: Option<Value>,
    rest: Vec<String>,
}

fn opts(args: &[String]) -> Opts {
    let mut o = Opts { map: None, bots: vec![], seed: 1, rules: Rules::default(), limits: Limits::default(), out: None, state: None, after: None, seat: None, k: 1, beacon: None, sources: BTreeMap::new(), mode: None, rest: vec![] };
    let mut i = 0;
    let val = |i: usize| args.get(i + 1).cloned().unwrap_or_else(|| die(&format!("{} needs a value", args[i])));
    while i < args.len() {
        match args[i].as_str() {
            "--map" => { o.map = Some(val(i)); i += 1; }
            "--bot" => {
                let v = val(i);
                let (n, p) = v.split_once('=').unwrap_or_else(|| die("--bot NAME=PATH.wasm"));
                o.bots.push((n.to_string(), p.to_string()));
                i += 1;
            }
            "--seed" => { o.seed = val(i).parse().unwrap_or_else(|_| die("--seed N")); i += 1; }
            "--days" => { o.rules.max_days = val(i).parse().unwrap_or_else(|_| die("--days N")); i += 1; }
            "--fuel" => { o.limits.fuel_per_action = val(i).parse().unwrap_or_else(|_| die("--fuel N")); i += 1; }
            "--out" => { o.out = Some(val(i)); i += 1; }
            "--state" => { o.state = Some(val(i)); i += 1; }
            "--after" => { o.after = Some(val(i)); i += 1; }
            "--seat" => { o.seat = Some(val(i).parse().unwrap_or_else(|_| die("--seat ID"))); i += 1; }
            "--k" => { o.k = val(i).parse().unwrap_or_else(|_| die("--k N")); i += 1; }
            "--manifest" => {
                let f = val(i);
                let m: Value = serde_json::from_slice(&read(&f)).unwrap_or_else(|e| die(&format!("{f}: {e}")));
                for b in m.as_array().unwrap_or_else(|| die("a manifest is a list of bots")) {
                    let (Some(n), Some(w)) = (b["name"].as_str(), b["wasm"].as_str()) else { die("manifest entries need name and wasm") };
                    o.bots.push((n.to_string(), w.to_string()));
                    o.sources.insert(n.to_string(), json!({"repo": b["repo"], "commit": b["commit"]}));
                }
                i += 1;
            }
            "--mode" => {
                let name = val(i);
                let modes: Value = serde_json::from_slice(&read("modes.json")).unwrap_or_else(|e| die(&format!("modes.json: {e}")));
                let all = modes.as_array().cloned().unwrap_or_default();
                let k = all.iter().position(|m| m["name"] == name.as_str()).unwrap_or_else(|| die(&format!("no mode {name:?} in modes.json")));
                let mut m = all[k].clone();
                m["index"] = json!(k);
                o.mode = Some(m);
                i += 1;
            }
            "--beacon" => {
                let v = val(i);
                let (r, x) = v.split_once(':').unwrap_or_else(|| die("--beacon ROUND:RANDOMNESS"));
                let r = r.parse().unwrap_or_else(|_| die("--beacon ROUND:RANDOMNESS"));
                if x.len() != 64 || !x.chars().all(|c| c.is_ascii_hexdigit()) {
                    die("drand randomness is 64 hex digits");
                }
                o.beacon = Some((r, x.to_ascii_lowercase()));
                i += 1;
            }
            a => o.rest.push(a.to_string()),
        }
        i += 1;
    }
    o
}

fn read(path: &str) -> Vec<u8> {
    std::fs::read(path).unwrap_or_else(|e| die(&format!("{path}: {e}")))
}

fn write_json(path: &str, v: &Value) {
    std::fs::write(path, serde_json::to_vec(v).unwrap()).unwrap_or_else(|e| die(&format!("{path}: {e}")));
}

/// The state from --state STATE.json (as `arena start` or `--after` wrote it).
fn load(o: &Opts) -> State {
    let f = o.state.clone().unwrap_or_else(|| die("--state STATE.json"));
    serde_json::from_slice(&read(&f)).unwrap_or_else(|e| die(&format!("{f}: {e}")))
}

fn seats(start: &State) -> Vec<PlayerId> {
    let mut ps: Vec<_> = start.players.iter().collect();
    ps.sort_by_key(|p| p.order);
    ps.iter().map(|p| p.id).collect()
}

/// Game number `n` of this run: its seed, from the beacon if there is one, and the record's
/// "beacon" entry.
fn seed_for(o: &Opts, n: u64) -> (u64, Value) {
    // Each mode numbers its games from 1000 x its place in modes.json, so modes never share dice.
    let n = n + 1000 * o.mode.as_ref().and_then(|m| m["index"].as_u64()).unwrap_or(0);
    match &o.beacon {
        Some((round, x)) => (
            referee::beacon_seed(x, n),
            json!({"chain": referee::DRAND_CHAIN, "round": round, "randomness": x, "game": n}),
        ),
        None => (o.seed + n, Value::Null),
    }
}

fn game(start: &State, names: &[(String, String)], n: u64, o: &Opts) -> Value {
    let (seed, beacon) = seed_for(o, n);
    let order = seats(start);
    if order.len() != names.len() {
        die(&format!("the map has {} seats, {} bots given", order.len(), names.len()));
    }
    let mut bots = BTreeMap::new();
    for (p, (n, path)) in order.iter().zip(names) {
        bots.insert(*p, WasmBot::new(n, &read(path), o.limits).unwrap_or_else(|e| die(&format!("{n}: {e}"))));
    }
    let mut rec = referee::play(start, &mut bots, seed, o.rules);
    if !beacon.is_null() {
        rec["beacon"] = beacon;
    }
    if let Some(m) = &o.mode {
        rec["mode"] = m["name"].clone();
    }
    if let Some(bs) = rec["bots"].as_array_mut() {
        for b in bs {
            if let Some(src) = b["name"].as_str().and_then(|n| o.sources.get(n)) {
                b["source"] = src.clone();
            }
        }
    }
    rec
}

/// Links for the page from the Actions environment (GITHUB_*), or ARENA_REPO locally.
fn page_links() -> arena::page::Links {
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let server = env("GITHUB_SERVER_URL").unwrap_or_else(|| "https://github.com".into());
    let repo = env("ARENA_REPO")
        .or_else(|| env("GITHUB_REPOSITORY").map(|r| format!("{server}/{r}")))
        .unwrap_or_else(|| "https://github.com/collinjackson/libaw-arena".into());
    let run = env("GITHUB_RUN_ID").map(|id| format!("{repo}/actions/runs/{id}"));
    arena::page::Links { repo, run, when: env("ARENA_WHEN") }
}

/// Writes a record's storyboards into `dir` as turn-NNN.json and returns them.
fn storyboards(rec: &Value, dir: &str) -> Vec<Value> {
    let sbs = arena::storyboard::turns(rec).unwrap_or_else(|e| die(&e));
    std::fs::create_dir_all(dir).unwrap_or_else(|e| die(&e.to_string()));
    for (i, sb) in sbs.iter().enumerate() {
        std::fs::write(format!("{dir}/turn-{:03}.json", i + 1), serde_json::to_vec(sb).unwrap()).unwrap_or_else(|e| die(&e.to_string()));
    }
    sbs
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().cloned() else { die("usage: arena play|verify|round-robin ... (see src/main.rs)") };
    if cmd == "predict" {
        exit(predict_cli::cli(&args[1..]));
    }
    let o = opts(&args[1..]);
    let start = || {
        let m = o.map.clone().unwrap_or_else(|| die("--map MAP.json"));
        let mut s = arena::load_state(&String::from_utf8_lossy(&read(&m))).unwrap_or_else(|e| die(&format!("{m}: {e}")));
        if let Some(mode) = &o.mode {
            arena::apply_mode(&mut s, mode);
        }
        s
    };
    match cmd.as_str() {
        "play" => {
            let rec = game(&start(), &o.bots, 0, &o);
            let out = o.out.clone().unwrap_or_else(|| die("--out GAME.json"));
            std::fs::write(&out, serde_json::to_vec(&rec).unwrap()).unwrap_or_else(|e| die(&e.to_string()));
            println!("{} moves; result {}; strikes {}", rec["moves"].as_array().map_or(0, |m| m.len()), rec["result"], rec["strikes"]);
        }
        "verify" => {
            let mut bad = 0;
            for f in &o.rest {
                let rec: Value = serde_json::from_slice(&read(f)).unwrap_or_else(|e| die(&format!("{f}: {e}")));
                match referee::verify(&rec) {
                    Ok(r) => println!("{f}: ok, {r}"),
                    Err(e) => { println!("{f}: FAILED: {e}"); bad += 1; }
                }
            }
            exit(if bad > 0 { 1 } else { 0 });
        }
        "rerun" => exit(rerun_cmd(&args[1..])),
        "storyboards" => {
            let f = o.rest.first().unwrap_or_else(|| die("arena storyboards GAME.json --out DIR"));
            let dir = o.out.clone().unwrap_or_else(|| die("--out DIR"));
            let rec: Value = serde_json::from_slice(&read(f)).unwrap_or_else(|e| die(&format!("{f}: {e}")));
            let n = storyboards(&rec, &dir).len();
            println!("{n} turns in {dir}");
        }
        "page" => {
            if o.rest.is_empty() {
                die("arena page RR_DIR... --out SITE (one round-robin per mode)");
            }
            let site = o.out.clone().unwrap_or_else(|| die("--out SITE"));
            let mut events = vec![];
            for rr in &o.rest {
                let st: Value = serde_json::from_slice(&read(&format!("{rr}/standings.json"))).unwrap_or_else(|e| die(&e.to_string()));
                let mode = st["mode"].as_str().unwrap_or("games").to_string();
                std::fs::create_dir_all(format!("{site}/games/{mode}")).unwrap_or_else(|e| die(&e.to_string()));
                let mut games = vec![];
                for g in st["games"].as_array().into_iter().flatten() {
                    let name = g["file"].as_str().unwrap_or_else(|| die("standings.json: a game without a file")).to_string();
                    let bytes = read(&format!("{rr}/{name}"));
                    let file = format!("{mode}/{name}");
                    std::fs::write(format!("{site}/games/{file}"), &bytes).unwrap_or_else(|e| die(&e.to_string()));
                    let rec: Value = serde_json::from_slice(&bytes).unwrap_or_else(|e| die(&format!("{name}: {e}")));
                    let sbs = storyboards(&rec, &format!("{site}/games/{}", file.trim_end_matches(".json")));
                    let start: State = serde_json::from_value(rec["start"].clone()).unwrap_or_else(|e| die(&e.to_string()));
                    let teams = seats(&start).iter().map(|p| start.player(*p).map(|x| x.team.clone()).unwrap_or_default()).collect();
                    let turns = sbs.iter().map(|sb| (sb["day"].as_u64().unwrap_or(0), sb["names"][sb["player"].to_string()].as_str().unwrap_or("?").to_string())).collect();
                    games.push(arena::page::Game {
                        file, first: g["first"].as_str().unwrap_or("").into(), second: g["second"].as_str().unwrap_or("").into(),
                        result: g["result"].clone(), teams, turns,
                    });
                }
                events.push(arena::page::Event { standings: st, games });
            }
            std::fs::write(format!("{site}/index.html"), arena::page::render(&events, &page_links())).unwrap_or_else(|e| die(&e.to_string()));
            println!("{} modes, {} games in {site}/index.html", events.len(), events.iter().map(|e| e.games.len()).sum::<usize>());
        }
        "round-robin" => {
            let s = start();
            let dir = o.out.clone().unwrap_or_else(|| die("--out DIR"));
            std::fs::create_dir_all(&dir).unwrap_or_else(|e| die(&e.to_string()));
            let order = seats(&s);
            if order.len() != 2 {
                die("round-robin needs a two-player map");
            }
            let mut table: BTreeMap<String, [u32; 3]> = o.bots.iter().map(|(n, _)| (n.clone(), [0; 3])).collect();
            let mut games = vec![];
            let mut n = 0u64;
            for i in 0..o.bots.len() {
                for j in 0..o.bots.len() {
                    if i == j {
                        continue;
                    }
                    let pair = [o.bots[i].clone(), o.bots[j].clone()];
                    let rec = game(&s, &pair, n, &o);
                    let seed = rec["seed"].as_u64().unwrap_or(0);
                    let w = rec["result"]["winner"].as_str().map(str::to_string);
                    let team_of = |k: usize| s.player(order[k]).map(|p| p.team.clone()).unwrap_or_default();
                    for k in 0..2 {
                        let e = table.get_mut(&pair[k].0).unwrap();
                        match &w {
                            None => e[1] += 1,
                            Some(t) if *t == team_of(k) => e[0] += 1,
                            Some(_) => e[2] += 1,
                        }
                    }
                    let file = format!("{dir}/game-{:02}-{}-vs-{}.json", n + 1, pair[0].0, pair[1].0);
                    std::fs::write(&file, serde_json::to_vec(&rec).unwrap()).unwrap();
                    println!("game {} (seed {seed}): {} vs {}: {}", n + 1, pair[0].0, pair[1].0, rec["result"]);
                    games.push(json!({"file": file.rsplit('/').next(), "seed": seed, "first": pair[0].0, "second": pair[1].0, "result": rec["result"]}));
                    n += 1;
                }
            }
            let mut rows: Vec<_> = table.iter().map(|(n, [w, d, l])| json!({"bot": n, "won": w, "drawn": d, "lost": l, "points": 2 * w + d})).collect();
            rows.sort_by_key(|r| std::cmp::Reverse(r["points"].as_u64().unwrap_or(0)));
            let beacon = seed_for(&o, 0).1;
            std::fs::write(format!("{dir}/standings.json"), serde_json::to_vec_pretty(&json!({"mode": o.mode.as_ref().map(|m| m["name"].clone()), "title": o.mode.as_ref().map(|m| m["title"].clone()), "beacon": beacon, "games": games, "standings": rows})).unwrap()).unwrap();
            for r in &rows {
                println!("{:<16} {:>3} won {:>3} drawn {:>3} lost  {} pts", r["bot"].as_str().unwrap(), r["won"], r["drawn"], r["lost"], r["points"]);
            }
        }
        "start" => {
            let out = o.out.clone().unwrap_or_else(|| die("--out STATE.json"));
            write_json(&out, &serde_json::to_value(start()).unwrap());
        }
        "turn" => {
            let s = load(&o);
            let [(n, path)] = &o.bots[..] else { die("turn takes one --bot NAME=BOT.wasm") };
            let mut bot = WasmBot::new(n, &read(path), o.limits).unwrap_or_else(|e| die(&format!("{n}: {e}")));
            let (rec, after) = referee::play_turn(&s, &mut bot, o.seed, o.rules);
            write_json(&o.out.clone().unwrap_or_else(|| die("--out TURN.json")), &rec);
            if let Some(f) = &o.after {
                write_json(f, &serde_json::to_value(&after).unwrap());
            }
            println!("seat {} day {}: {} actions, {} strikes, result {}", rec["seat"], rec["day"], rec["moves"].as_array().map_or(0, |m| m.len()), rec["strikes"], rec["result"]);
        }
        "check-turn" => {
            let s = load(&o);
            let f = o.rest.first().unwrap_or_else(|| die("arena check-turn --state STATE.json TURN.json"));
            let rec: Value = serde_json::from_slice(&read(f)).unwrap_or_else(|e| die(&format!("{f}: {e}")));
            match referee::check_turn(&s, &rec) {
                Ok(after) => {
                    if let Some(out) = &o.out {
                        write_json(out, &serde_json::to_value(&after).unwrap());
                    }
                    println!("{f}: ok, {} actions by {}, after {}", rec["moves"].as_array().map_or(0, |m| m.len()), rec["bot"]["sha256"], rec["after_hash"]);
                }
                Err(e) => {
                    println!("{f}: FAILED: {e}");
                    exit(1);
                }
            }
        }
        "spot-check" => {
            let f = o.rest.first().unwrap_or_else(|| die("arena spot-check GAME.json --seat ID --beacon ROUND:RANDOMNESS --out DIR"));
            let rec: Value = serde_json::from_slice(&read(f)).unwrap_or_else(|e| die(&format!("{f}: {e}")));
            if let Err(e) = referee::verify(&rec) {
                die(&format!("{f} doesn't verify: {e}"));
            }
            let seat = o.seat.unwrap_or_else(|| die("--seat ID"));
            let (round, x) = o.beacon.clone().unwrap_or_else(|| die("--beacon ROUND:RANDOMNESS (a drand round after the game)"));
            let dir = o.out.clone().unwrap_or_else(|| die("--out DIR"));
            std::fs::create_dir_all(&dir).unwrap_or_else(|e| die(&e.to_string()));
            let ds = arena::spot::decisions(&rec, seat).unwrap_or_else(|e| die(&e));
            let module = rec["bots"].as_array().into_iter().flatten().find(|b| b["seat"].as_u64() == Some(seat as u64)).map(|b| b["sha256"].clone()).unwrap_or(Value::Null);
            for (j, i) in arena::spot::sample(ds.len(), &x, o.k).into_iter().enumerate() {
                let d = &ds[i];
                std::fs::write(format!("{dir}/decision-{j}.view"), arena_abi::view_bytes(&d.view)).unwrap_or_else(|e| die(&e.to_string()));
                let spec = json!({"game": f, "seat": seat, "module_sha256": module, "beacon": {"chain": referee::DRAND_CHAIN, "round": round, "randomness": x},
                                  "decision": i, "of": ds.len(), "move_index": d.move_index, "pick": d.pick, "view_sha256": arena::spot::view_hash(&d.view)});
                write_json(&format!("{dir}/decision-{j}.json"), &spec);
                println!("decision {i} of {} (move {}): pick {}, view sha256 {}", ds.len(), d.move_index, d.pick, spec["view_sha256"]);
            }
        }
        _ => die("usage: arena play|verify|round-robin|start|turn|check-turn|spot-check ..."),
    }
}

/// `arena rerun`: the replay (src/rerun.rs) and sealed/verify on each transcript.
fn rerun_cmd(args: &[String]) -> i32 {
    let usage = "arena rerun RECORD.json --transcript SEAT=FILE... [--jwks FILE] [--digest sha256:...] [--commitment HEX] [--verify BIN | --no-signatures] [--rules FILE] [--bots --bot SEAT=MODULE.wasm[@SHA256]... [--fuel N]]";
    let (mut record, mut txs, mut jwks, mut digest, mut commitment, mut verify_bin, mut no_sigs) = (None, BTreeMap::new(), None, None, None, None, false);
    let (mut with_bots, mut modules, mut limits) = (false, BTreeMap::<PlayerId, (String, Option<String>)>::new(), Limits::default());
    let mut rules = None;
    let mut i = 0;
    while i < args.len() {
        let val = |i: usize| args.get(i + 1).cloned().unwrap_or_else(|| die(usage));
        match args[i].as_str() {
            "--transcript" => {
                let v = val(i);
                let (seat, f) = v.split_once('=').unwrap_or_else(|| die("--transcript SEAT=FILE"));
                let seat: PlayerId = seat.parse().unwrap_or_else(|_| die("--transcript SEAT=FILE"));
                txs.insert(seat, f.to_string());
                i += 1;
            }
            "--jwks" => { jwks = Some(val(i)); i += 1; }
            "--digest" => { digest = Some(val(i)); i += 1; }
            "--commitment" => { commitment = Some(val(i)); i += 1; }
            "--verify" => { verify_bin = Some(val(i)); i += 1; }
            "--rules" => { rules = Some(val(i)); i += 1; }
            "--no-signatures" => no_sigs = true,
            "--bots" => with_bots = true,
            "--bot" => {
                let v = val(i);
                let (seat, f) = v.split_once('=').unwrap_or_else(|| die("--bot SEAT=MODULE.wasm[@SHA256]"));
                let seat: PlayerId = seat.parse().unwrap_or_else(|_| die("--bot SEAT=MODULE.wasm[@SHA256]"));
                let (f, pin) = match f.rsplit_once('@') {
                    Some((f, h)) => (f.to_string(), Some(h.to_ascii_lowercase())),
                    None => (f.to_string(), None),
                };
                modules.insert(seat, (f, pin));
                i += 1;
            }
            "--fuel" => { limits.fuel_per_action = val(i).parse().unwrap_or_else(|_| die("--fuel N")); i += 1; }
            a if a.starts_with("--") => die(usage),
            a => record = Some(a.to_string()),
        }
        i += 1;
    }
    let record = record.unwrap_or_else(|| die(usage));
    let rec: Value = serde_json::from_slice(&read(&record)).unwrap_or_else(|e| die(&format!("{record}: {e}")));
    let mut docs = BTreeMap::new();
    for (seat, f) in &txs {
        docs.insert(*seat, serde_json::from_slice::<Value>(&read(f)).unwrap_or_else(|e| die(&format!("{f}: {e}"))));
    }
    if with_bots != !modules.is_empty() {
        die("--bots re-executes the open seats: give it with a --bot SEAT=MODULE.wasm for each");
    }
    // Each open seat's module, checked against its pin (the sha256 the season's results.json or
    // bots.json gives for it) before it plays.
    let mut bots = BTreeMap::new();
    for (seat, (f, pin)) in &modules {
        let wasm = read(f);
        let bot = WasmBot::new(f, &wasm, limits).unwrap_or_else(|e| die(&format!("{f}: {e}")));
        if let Some(h) = pin.as_ref().filter(|h| **h != bot.hash) {
            die(&format!("{f}: sha256 {} isn't the pinned {h}", bot.hash));
        }
        bots.insert(*seat, bot);
    }
    println!("rerun {record}");
    let mut rep = arena::rerun::rerun_with_bots(&rec, &docs, &mut bots);
    // The published rules: the league's, for a game with one of its numbers, or --rules FILE's for this game whatever its number.
    let text = rules.as_ref().map(|f| String::from_utf8_lossy(&read(f)).into_owned());
    let all = arena::rerun::Rules::read(text.as_deref().unwrap_or(include_str!("../../../seasons/league.json"))).unwrap_or_else(|e| die(&format!("rules: {e}")));
    match all.iter().rev().find(|x| x.cover(&rec)).or(all.last().filter(|_| rules.is_some())) {
        Some(x) => x.check(&rec, &docs, &mut rep),
        None => println!("note  not a league game by its number (seasons/league.json), so no published rules were compared"),
    }
    for l in &rep.lines {
        println!("{l}");
    }
    // The signatures: sealed/verify on each transcript.
    let (mut sigs, mut no_list) = (Some(true), false);
    if no_sigs {
        println!("note  signatures not checked (--no-signatures)");
        sigs = None;
    }
    for (seat, f) in txs.iter().filter(|_| !no_sigs) {
        let abs = |p: &str| std::fs::canonicalize(p).unwrap_or_else(|e| die(&format!("{p}: {e}"))).to_string_lossy().into_owned();
        let mut flags: Vec<String> = vec![];
        if let Some(j) = &jwks { flags.extend(["-jwks".into(), abs(j)]); }
        if let Some(d) = &digest { flags.extend(["-digest".into(), d.clone()]); }
        if let Some(c) = &commitment { flags.extend(["-commitment".into(), c.trim_start_matches("sha256:").to_string()]); }
        flags.push(abs(f));
        let out = match (&verify_bin, sealed_dir()) {
            (Some(b), _) => std::process::Command::new(b).args(&flags).output(),
            (None, Some(dir)) => std::process::Command::new("go").arg("run").arg("./verify").args(&flags).current_dir(dir).output(),
            (None, None) => {
                println!("note  seat {seat}: signatures not checked: no sealed/verify in this checkout (give --verify BIN)");
                sigs = sigs.filter(|ok| !ok);
                continue;
            }
        };
        match out {
            Ok(o) => {
                let text = String::from_utf8_lossy(&o.stdout);
                for l in text.lines() {
                    println!("      verify seat {seat}: {l}");
                }
                let good = o.status.success() && text.lines().last() == Some("RESULT: OK");
                println!("{}  seat {seat}: sealed/verify: signatures, the seat token and its binding to the commitment, game and seat", if good { "ok  " } else { "FAIL" });
                no_list |= text.contains("no LOADERS list");
                if !good {
                    sigs = Some(false);
                }
            }
            Err(e) => {
                println!("note  seat {seat}: signatures not checked: couldn't run verify ({e})");
                sigs = sigs.filter(|ok| !ok);
            }
        }
    }
    let code = match (rep.ok(), sigs) {
        (false, _) | (_, Some(false)) => 1,
        (true, Some(true)) => 0,
        (true, None) => 3,
    };
    match (&rep.first_divergence, code) {
        (Some(d), _) => println!("RESULT: FAIL (first divergence: {d})"),
        (None, 1) if no_list => println!("RESULT: FAIL (sealed/verify found no LOADERS list, so no transcript was checked: run this in a libaw-arena checkout, with its sealed folder so named)"),
        (None, 1) => println!("RESULT: FAIL (a transcript's signatures don't verify)"),
        (None, 3) => println!("RESULT: INCOMPLETE (the replay passed; the signatures weren't checked)"),
        _ => println!("RESULT: OK"),
    }
    code
}

/// This checkout's sealed/ (holding verify/), found from the current directory upward.
fn sealed_dir() -> Option<std::path::PathBuf> {
    let mut d = std::env::current_dir().ok()?;
    loop {
        if d.join("sealed/verify/main.go").exists() {
            return Some(d.join("sealed"));
        }
        if d.join("verify/main.go").exists() && d.join("LOADERS").exists() {
            return Some(d);
        }
        if !d.pop() {
            return None;
        }
    }
}
