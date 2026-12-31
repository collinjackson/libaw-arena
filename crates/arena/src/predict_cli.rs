//! `arena predict`: runs, dumps and scores win-chance models (src/predict.rs has the sandbox, the
//! scoring and the board; the spec is battle-lab's docs/predict-abi.md), and adds `history`, the
//! turns before this one, to each board.
//!
//! This is only in the `arena` program, not in the library, because the sealed runner's programs are
//! built from the library and sealed/RUNNERS pins their hashes: any change to the library changes
//! them. The library's own `predict::cli` is from before `history` and nothing calls it; when new
//! runner programs are published, it can go, and this can move there.
use arena::predict::*;
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// How many rounds back a board's `history` goes: every turn since the mover's 5th-last one.
pub const HISTORY_ROUNDS: usize = 5;

/// Each unit's owner and value (cost x HP/100, the middle of its HP range), by unit id.
fn unit_values(state: &Value) -> BTreeMap<String, (u64, f64)> {
    let mut out = BTreeMap::new();
    for (id, u) in state["units"].as_object().into_iter().flatten() {
        let hp = match &u["hp"] {
            Value::Object(h) => (h.get("lo").and_then(Value::as_f64).unwrap_or(0.0) + h.get("hi").and_then(Value::as_f64).unwrap_or(0.0)) / 2.0,
            v => v.as_f64().unwrap_or(100.0),
        };
        let cost = u["kind"].as_str().and_then(libaw::data::UnitType::from_name).map_or(0, |k| k.info().cost);
        if let Some(o) = u["owner"].as_u64() {
            out.insert(id.clone(), (o, cost as f64 * hp / 100.0));
        }
    }
    out
}

/// One turn of `history`: each player's totals on the board the turn started from, and what each lost
/// in the turn, up to the board after it (`next`).
fn turn_totals(state: &Value, next: &Value) -> Value {
    let fpp = state["funds_per_property"].as_f64().unwrap_or(1000.0);
    let mut income: BTreeMap<u64, f64> = BTreeMap::new();
    for b in state["buildings"].as_array().into_iter().flatten() {
        let (Some(o), Some(t)) = (b[2]["owner"].as_u64(), b[2]["terrain"].as_u64()) else { continue };
        let pays = libaw::data::tables().try_tile(t as u16).is_some() && libaw::rules::is_income_property(t as u16);
        *income.entry(o).or_default() += if pays { fpp } else { 0.0 };
    }
    let (now, then) = (unit_values(state), unit_values(next));
    let mover = state["current"].as_u64();
    let players: Vec<Value> = state["players"].as_array().into_iter().flatten().filter_map(|p| {
        let id = p["id"].as_u64()?;
        let mine = || now.iter().filter(|(_, (o, _))| *o == id);
        let (mut down, mut up) = (0.0, 0.0);
        for (u, (_, v)) in mine() {
            let after = then.get(u).filter(|(o, _)| *o == id).map_or(0.0, |x| x.1);
            down += (v - after).max(0.0);
            up += (after - v).max(0.0);
        }
        // The mover's joined units leave the board, but their value goes to the unit they joined.
        let lost = if mover == Some(id) { (down - up).max(0.0) } else { down };
        Some(json!({"id": id, "eliminated": p["eliminated"].as_bool().unwrap_or(false), "funds": p["funds"],
                    "army": mine().map(|(_, (_, v))| v).sum::<f64>(), "income": income.get(&id).copied().unwrap_or(0.0), "lost": lost}))
    }).collect();
    json!({"day": state["day"], "player": state["current"], "players": players})
}

/// Adds `history` to a game's boards: the turns before each one, newest first, back to the mover's
/// HISTORY_ROUNDS-th last turn (or to the game's first turn). The first board gets none.
fn add_history(boards: &mut [Value]) {
    let turns: Vec<Value> = boards.windows(2).map(|w| turn_totals(&w[0]["state"], &w[1]["state"])).collect();
    for (i, b) in boards.iter_mut().enumerate().skip(1) {
        let (mut rounds, mut h) = (0, vec![]);
        for t in turns[..i].iter().rev() {
            h.push(t.clone());
            rounds += (t["player"] == b["player"]) as usize;
            if rounds == HISTORY_ROUNDS {
                break;
            }
        }
        b["history"] = json!(h);
    }
}

/// A game folder's boards, as `arena::predict::read_game` reads them, with `history`.
fn read_game(dir: &std::path::Path) -> Result<Game, String> {
    let mut g = arena::predict::read_game(dir)?;
    add_history(&mut g.boards);
    Ok(g)
}

fn read_maybe_gz(p: &std::path::Path) -> std::io::Result<Vec<u8>> {
    let b = std::fs::read(p)?;
    if b.starts_with(&[0x1f, 0x8b]) {
        use std::io::Read;
        let mut out = vec![];
        flate2::read::GzDecoder::new(&b[..]).read_to_end(&mut out)?;
        return Ok(out);
    }
    Ok(b)
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

// ---------------------------------------------------------------------------------------------
// The command line: arena predict check | run | dump | score

fn die(msg: &str) -> ! {
    eprintln!("arena predict: {msg}");
    std::process::exit(2)
}

fn read_json(path: &str) -> Value {
    let b = std::fs::read(path).unwrap_or_else(|e| die(&format!("{path}: {e}")));
    serde_json::from_slice(&b).unwrap_or_else(|e| die(&format!("{path}: {e}")))
}

fn game_dirs(root: &str) -> Vec<std::path::PathBuf> {
    let p = std::path::Path::new(root);
    if p.join("meta.json").exists() {
        return vec![p.to_path_buf()];
    }
    let mut v: Vec<_> = std::fs::read_dir(p).unwrap_or_else(|e| die(&format!("{root}: {e}")))
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|d| d.join("meta.json").exists())
        .collect();
    v.sort();
    v
}

/// A registry: a JSON list of entrants, each {"name", "author", "wasm" (path, relative to the
/// registry's folder unless absolute), "sha256", "submitted" (RFC 3339), "kind" ("entry" or
/// "baseline"), "source", "note"}.
fn registry(path: &str) -> Vec<Value> {
    let base = std::path::Path::new(path).parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let v = read_json(path);
    let mut out = vec![];
    for mut e in v.as_array().cloned().unwrap_or_else(|| die(&format!("{path}: a registry is a list"))) {
        if let Some(w) = e["wasm"].as_str() {
            let p = std::path::Path::new(w);
            let full = if p.is_absolute() { p.to_path_buf() } else { base.join(p) };
            e["wasm_path"] = json!(full.to_string_lossy());
        }
        out.push(e);
    }
    out
}

pub fn cli(args: &[String]) -> i32 {
    let usage = "usage:\n  arena predict check MODEL.wasm...\n  arena predict run MODEL.wasm GAME_DIR\n  arena predict dump GAMES_DIR --out BOARDS.jsonl\n  arena predict score --registry models/models.json [--registry R2.json] --config models/scoring.json --games DIR [--extra EXHIBITION.json]... [--cache CACHE.jsonl] [--need NEED.txt] --out RESULTS.json\n\n  --need: games whose turns a model still needs but the folder lacks (meta.json alone) are listed there, one id a line.";
    let Some(cmd) = args.first() else { die(usage) };
    let rest = &args[1..];
    match cmd.as_str() {
        "check" => {
            let mut bad = 0;
            for f in rest {
                let wasm = std::fs::read(f).unwrap_or_else(|e| die(&format!("{f}: {e}")));
                match Model::new(&wasm, Limits::default()) {
                    Ok(m) => println!("{f}: ok, sha256 {}", m.sha256),
                    Err(e) => {
                        println!("{f}: refused: {e}");
                        bad += 1;
                    }
                }
            }
            (bad > 0) as i32
        }
        "run" => {
            let (Some(w), Some(d)) = (rest.first(), rest.get(1)) else { die(usage) };
            let m = Model::new(&std::fs::read(w).unwrap_or_else(|e| die(&e.to_string())), Limits::default()).unwrap_or_else(|e| die(&e));
            let g = read_game(std::path::Path::new(d)).unwrap_or_else(|e| die(&e));
            for (i, b) in g.boards.iter().enumerate() {
                let n = b["sides"].as_array().map_or(0, Vec::len);
                let keys: Vec<&str> = b["sides"].as_array().unwrap().iter().map(|s| s["key"].as_str().unwrap_or("?")).collect();
                let r = m.predict_raw(&serde_json::to_vec(b).unwrap(), n);
                match r.as_ref().ok().and_then(|v| normalize(v)) {
                    Some(p) => println!("turn {:>3} day {:>2}: {}", i + 1, b["day"], keys.iter().zip(&p).map(|(k, p)| format!("{k} {:.3}", p)).collect::<Vec<_>>().join("  ")),
                    None => println!("turn {:>3}: fault: {:?}", i + 1, r),
                }
            }
            0
        }
        "dump" => {
            let src = rest.first().unwrap_or_else(|| die(usage));
            let out = rest.iter().position(|a| a == "--out").and_then(|i| rest.get(i + 1)).unwrap_or_else(|| die(usage));
            use std::io::Write;
            let mut f = std::io::BufWriter::new(std::fs::File::create(out).unwrap_or_else(|e| die(&e.to_string())));
            for d in game_dirs(src) {
                let g = match read_game(&d) { Ok(g) => g, Err(e) => { eprintln!("{e}"); continue; } };
                for (i, b) in g.boards.iter().enumerate() {
                    let sides: Vec<Side> = b["sides"].as_array().unwrap().iter().map(|s| Side { key: s["key"].as_str().unwrap_or("").into(), players: s["players"].as_array().unwrap().iter().filter_map(Value::as_u64).collect() }).collect();
                    let w = winners_of(&g.meta, &sides);
                    let line = json!({"game": g.id(), "ended": g.meta["ended"], "turn": i + 1, "turns": g.boards.len(), "winners": w, "board": b});
                    writeln!(f, "{}", line).unwrap();
                }
            }
            0
        }
        "score" => score_cmd(rest),
        _ => die(usage),
    }
}

fn score_cmd(args: &[String]) -> i32 {
    let mut regs = vec![];
    let mut extras = vec![];
    let (mut config, mut games, mut cache, mut out, mut need) = (None, None, None, None, None);
    let mut i = 0;
    while i < args.len() {
        let v = args.get(i + 1).cloned().unwrap_or_else(|| die(&format!("{} needs a value", args[i])));
        match args[i].as_str() {
            "--registry" => regs.push(v),
            "--extra" => extras.push(v),
            "--config" => config = Some(v),
            "--games" => games = Some(v),
            "--cache" => cache = Some(v),
            "--out" => out = Some(v),
            "--need" => need = Some(v),
            a => die(&format!("unknown option {a}")),
        }
        i += 2;
    }
    let config = read_json(&config.unwrap_or_else(|| die("--config")));
    let games = games.unwrap_or_else(|| die("--games"));
    let out = out.unwrap_or_else(|| die("--out"));
    let snapshot = config["public_dataset_snapshot"].as_str().map(str::to_string);
    let min_games = config["min_games"].as_u64().unwrap_or(50) as usize;

    // Entrants: sandboxed modules from the registries, then exhibition entrants with their own predictions.
    struct Entrant {
        meta: Value,
        model: Option<Model>,
        /// game id -> turn (1-based) -> side key -> p, for exhibition entrants
        preds: BTreeMap<String, BTreeMap<usize, BTreeMap<String, f64>>>,
        scores: Vec<(String, String, GameScore)>, // (source, game id, score)
        error: Option<String>,
    }
    let mut ents: Vec<Entrant> = vec![];
    for r in &regs {
        for e in registry(r) {
            let mut ent = Entrant { meta: e.clone(), model: None, preds: BTreeMap::new(), scores: vec![], error: None };
            match e["wasm_path"].as_str().map(std::fs::read) {
                Some(Ok(b)) => match Model::new(&b, Limits::default()) {
                    Ok(m) if e["sha256"].as_str().map_or(true, |s| s.eq_ignore_ascii_case(&m.sha256)) => ent.model = Some(m),
                    Ok(m) => ent.error = Some(format!("sha256 is {}, the registry says {}", m.sha256, e["sha256"])),
                    Err(err) => ent.error = Some(err),
                },
                Some(Err(err)) => ent.error = Some(format!("{}: {err}", e["wasm_path"])),
                None => ent.error = Some("no wasm".into()),
            }
            if let Some(err) = &ent.error {
                eprintln!("{}: {err}", e["name"]);
            }
            ents.push(ent);
        }
    }
    for x in &extras {
        let v = read_json(x);
        let start = ents.len();
        for e in v["entrants"].as_array().cloned().unwrap_or_default() {
            ents.push(Entrant { meta: e, model: None, preds: BTreeMap::new(), scores: vec![], error: None });
        }
        for p in v["predictions"].as_array().cloned().unwrap_or_default() {
            let Some(k) = ents[start..].iter().position(|e| e.meta["name"] == p["entrant"]) else { continue };
            let game = match &p["game"] { Value::String(s) => s.clone(), v => v.to_string() };
            let probs: BTreeMap<String, f64> = p["probs"].as_object().map(|o| o.iter().filter_map(|(k, v)| v.as_f64().map(|f| (k.clone(), f))).collect()).unwrap_or_default();
            ents[start + k].preds.entry(game).or_default().insert(p["turn"].as_u64().unwrap_or(1) as usize, probs);
        }
    }

    // The cache of (module sha256, game id) -> score, so a nightly run scores only new games.
    let mut cached: BTreeMap<String, GameScore> = BTreeMap::new();
    if let Some(c) = &cache {
        if let Ok(t) = std::fs::read_to_string(c) {
            for l in t.lines() {
                if let Ok(v) = serde_json::from_str::<Value>(l) {
                    if let (Some(k), Some(g)) = (v["key"].as_str(), GameScore::from_json(&v["score"])) {
                        cached.insert(k.to_string(), g);
                    }
                }
            }
        }
    }
    let mut fresh: Vec<(String, GameScore)> = vec![];

    let mut scored_games = vec![];
    let mut needed: Vec<String> = vec![];
    let dirs = game_dirs(&games);
    eprintln!("{} games, {} entrants", dirs.len(), ents.len());
    for d in dirs {
        let meta: Value = match std::fs::read(d.join("meta.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()) { Some(m) => m, None => continue };
        if meta["winners"].as_array().is_none() {
            continue; // no recorded result
        }
        let id = match &meta["id"] { Value::String(s) => s.clone(), v => v.to_string() };
        let wanted: Vec<usize> = (0..ents.len()).filter(|&k| {
            let e = &ents[k];
            e.error.is_none() && eligible(&meta, e.meta["submitted"].as_str().unwrap_or(""), snapshot.as_deref())
                && (e.model.is_some() || e.preds.contains_key(&id))
        }).collect();
        if wanted.is_empty() {
            continue;
        }
        let need_boards = wanted.iter().any(|&k| ents[k].model.as_ref().map_or(false, |m| !cached.contains_key(&format!("{}|{id}", m.sha256))));
        let have_turns = !turn_files(&d).is_empty();
        if need_boards && !have_turns {
            needed.push(id.clone()); // a model still needs this game's turns: the caller fetches them and runs again
        }
        let boards: Vec<Value> = if need_boards && have_turns {
            match read_game(&d) { Ok(g) => g.boards, Err(e) => { eprintln!("{e}"); continue; } }
        } else {
            vec![]
        };
        // The sides, kept in meta.json once known, so a game whose scores are all cached needs no turns.
        let sides: Vec<Side> = match meta["sides"].as_array() {
            Some(a) => a.iter().map(|s| Side { key: s["key"].as_str().unwrap_or("").into(), players: s["players"].as_array().map(|p| p.iter().filter_map(Value::as_u64).collect()).unwrap_or_default() }).collect(),
            None => {
                let first = boards.first().cloned().or_else(|| read_first_board(&d));
                let Some(first) = first else { continue };
                let s = sides_of(&first["state"]);
                let mut m = meta.clone();
                m["sides"] = json!(s.iter().map(|x| json!({"key": x.key, "players": x.players})).collect::<Vec<_>>());
                let _ = std::fs::write(d.join("meta.json"), serde_json::to_vec(&m).unwrap());
                s
            }
        };
        if sides.len() < 2 {
            continue;
        }
        let t = target(sides.len(), &winners_of(&meta, &sides));
        let src = meta["source"].as_str().unwrap_or("other").to_string();
        let mut any = false;
        let bytes: Vec<Vec<u8>> = boards.iter().map(|b| serde_json::to_vec(b).unwrap()).collect();
        for k in wanted {
            let e = &mut ents[k];
            let g = if let Some(m) = &e.model {
                let key = format!("{}|{id}", m.sha256);
                if let Some(g) = cached.get(&key) {
                    g.clone()
                } else if bytes.is_empty() {
                    continue;
                } else {
                    let preds: Vec<Option<Vec<f64>>> = bytes.iter().map(|b| m.predict(b, sides.len())).collect();
                    let g = score_game(&preds, &t);
                    fresh.push((key.clone(), g.clone()));
                    cached.insert(key, g.clone());
                    g
                }
            } else {
                let per = &e.preds[&id];
                let preds: Vec<Option<Vec<f64>>> = per.values().map(|pm| normalize(&sides.iter().map(|s| pm.get(&s.key).copied().unwrap_or(f64::NAN)).collect::<Vec<_>>())).collect();
                score_game(&preds, &t)
            };
            e.scores.push((src.clone(), id.clone(), g));
            any = true;
        }
        if !any {
            continue;
        }
        scored_games.push(json!({"id": id, "source": src, "link": meta["link"], "ended": meta["ended"]}));
    }
    if let Some(n) = &need {
        std::fs::write(n, needed.iter().map(|x| format!("{x}\n")).collect::<String>()).unwrap_or_else(|e| die(&format!("{n}: {e}")));
    }
    if let Some(c) = &cache {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(c).unwrap_or_else(|e| die(&format!("{c}: {e}")));
        for (k, g) in &fresh {
            writeln!(f, "{}", json!({"key": k, "score": g.to_json()})).unwrap();
        }
    }

    let mut entrants = vec![];
    for e in &ents {
        let pairs: Vec<(&str, &GameScore)> = e.scores.iter().map(|(s, _, g)| (s.as_str(), g)).collect();
        let mut s = summarize(&pairs);
        let kind = e.meta["kind"].as_str().unwrap_or(if e.model.is_some() { "entry" } else { "exhibition" });
        s["name"] = e.meta["name"].clone();
        s["author"] = e.meta["author"].clone();
        s["kind"] = json!(kind);
        s["sandboxed"] = json!(e.model.is_some() || e.error.is_some());
        s["submitted"] = e.meta["submitted"].clone();
        s["sha256"] = e.meta["sha256"].clone();
        s["source"] = e.meta["source"].clone();
        s["note"] = e.meta["note"].clone();
        s["via"] = e.meta["via"].clone();
        s["ranked"] = json!(kind == "entry" && e.error.is_none() && e.scores.len() >= min_games);
        if let Some(err) = &e.error {
            s["error"] = json!(err);
        }
        s["games_list"] = json!(e.scores.iter().map(|(_, id, _)| id).collect::<Vec<_>>());
        entrants.push(s);
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let (y, m, d) = civil_from_days(now.div_euclid(86400));
    let secs = now.rem_euclid(86400);
    let doc = json!({
        "format": "libaw-predict-results", "version": 1,
        "generated": format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", secs / 3600, secs / 60 % 60, secs % 60),
        "config": config, "clip": CLIP,
        "entrants": entrants, "games": scored_games,
    });
    std::fs::write(&out, serde_json::to_vec_pretty(&doc).unwrap()).unwrap_or_else(|e| die(&format!("{out}: {e}")));
    eprintln!("wrote {out}: {} games scored, {} new (model, game) scores", doc["games"].as_array().unwrap().len(), fresh.len());
    0
}

/// The first turn's board alone (for a game whose scores are all cached).
fn read_first_board(dir: &std::path::Path) -> Option<Value> {
    let names = turn_files(dir);
    let v: Value = serde_json::from_slice(&read_maybe_gz(&dir.join(names.first()?)).ok()?).ok()?;
    let sb = if v.get("gameState").is_some() { libaw::storyboard::from_awbw_turn(&v) } else { v };
    Some(board_of(&sb).0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn history_is_what_came_before() {
        let board = |day: u64, cur: u64, units: Value| json!({"day": day, "player": cur, "state": {"day": day, "current": cur, "funds_per_property": 1000,
            "players": [{"id": 1, "funds": 3000, "eliminated": false}, {"id": 2, "funds": 500, "eliminated": false}],
            "buildings": [[0, 0, {"owner": 1, "terrain": 34}], [1, 0, {"owner": 2, "terrain": 133}]], "units": units}});
        let u = |o: u64, kind: &str, hp: u64| json!({"owner": o, "kind": kind, "hp": {"lo": hp, "hi": hp}});
        let mut b = vec![
            board(1, 1, json!({"1": u(1, "Tank", 100), "2": u(1, "Infantry", 50), "3": u(1, "Infantry", 40), "4": u(2, "Tank", 100)})),
            // player 1 shot the enemy Tank down to 30 (its own to 90) and joined its Infantry
            board(1, 2, json!({"1": u(1, "Tank", 90), "2": u(1, "Infantry", 90), "4": u(2, "Tank", 30)})),
            board(2, 1, json!({"1": u(1, "Tank", 90), "2": u(1, "Infantry", 90)})),
        ];
        for d in 2..9 {
            b.push(board(d, 2, json!({})));
            b.push(board(d + 1, 1, json!({})));
        }
        let mut with = b.clone();
        add_history(&mut with);
        assert!(with[0].get("history").is_none());
        let h = &with[1]["history"][0];
        assert_eq!((&h["day"], &h["player"]), (&json!(1), &json!(1)));
        let p = |i: usize, k: &str| h["players"][i][k].as_f64().unwrap();
        assert_eq!((p(0, "funds"), p(0, "army"), p(0, "income")), (3000.0, 7900.0, 1000.0));
        assert_eq!((p(1, "army"), p(1, "income")), (7000.0, 0.0)); // a Com Tower pays nothing
        assert!(close(p(0, "lost"), 700.0 + 400.0 - 400.0)); // the join isn't a loss
        assert!(close(p(1, "lost"), 4900.0));
        assert_eq!(with[2]["history"].as_array().unwrap().len(), 2); // newest first
        assert_eq!(with[2]["history"][0]["player"], json!(2));
        // it stops at the mover's own turn, HISTORY_ROUNDS back
        let last = with.last().unwrap()["history"].as_array().unwrap();
        assert_eq!(last.len(), 2 * HISTORY_ROUNDS);
        assert_eq!(last.last().unwrap()["player"], json!(1));
        // the rest of the board is as it was
        for (a, mut c) in b.into_iter().zip(with) {
            c.as_object_mut().unwrap().remove("history");
            assert_eq!(a, c);
        }
    }
}
