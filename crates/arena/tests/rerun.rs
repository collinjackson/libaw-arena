//! `arena rerun` (src/rerun.rs) on games made here by a small honest referee, then on the same
//! games with one thing changed: an observation the verified seat wasn't owed (a peek through
//! the fog), an action other than the one it signed, a state the moves don't lead to.
use arena::bot::{Limits, WasmBot};
use arena::obs::observation_bytes;
use arena::rerun::{chain_next, outcome, rerun, rerun_with_bots, Xorshift, RECORD_FORMAT};
use libaw::actions::Action;
use libaw::awbw::action_to_contract;
use libaw::obs::{canonical_json, ObsSettings, OBS_VERSION};
use libaw::{fog, sim, view};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

const GAME: &str = "test-1";
const MAX_DAYS: u32 = 8;

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Plays a short game: seat 1 verified (its observations hashed, its actions signed into a
/// transcript chain; no real signatures), seat 2 open, both the engine's greedy baseline. `peek`:
/// the referee shows seat 1 the whole board at its decision `peek` (fog games).
fn game(fog_on: bool, peek: Option<usize>) -> (Value, Value) {
    game_with(fog_on, peek, false)
}

/// `game`, and with `open_passes` the open seat (2) ends every turn at once, as a bot that always
/// picks -1 would.
fn game_with(fog_on: bool, peek: Option<usize>, open_passes: bool) -> (Value, Value) {
    let mut s = arena::load_state(include_str!("../../../maps/skirmish.json")).unwrap();
    s.fog = fog_on;
    game_from(s, peek, open_passes)
}

fn game_from(mut s: libaw::State, peek: Option<usize>, open_passes: bool) -> (Value, Value) {
    let start = serde_json::to_value(&s).unwrap();
    let (p1, p2) = (s.players[0].id, s.players[1].id);
    let set = ObsSettings { game: GAME.into(), think_ms: 1000, turn_ms: None };
    let mut dice = Xorshift::new(42);
    let (mut moves, mut entries, mut prev) = (vec![], vec![], vec![0u8; 32]);
    let mut in_turn = 0;
    while outcome(&s, MAX_DAYS).is_none() {
        let me = s.current;
        let v = fog::player_view(&s, me);
        let a = if in_turn >= 20 || (open_passes && me != p1) { Action::EndTurn } else { libaw::baseline::ranked(&v).first().map(|x| x.1.clone()).unwrap_or(Action::EndTurn) };
        let mut m = json!({"seat": me, "action": action_to_contract(&a)});
        if me == p1 {
            let i = entries.len();
            let mut shown = s.clone();
            if peek == Some(i) {
                shown.fog = false;
            }
            let obs = Sha256::digest(observation_bytes(&shown, me, &set));
            let act = canonical_json(&action_to_contract(&a)).unwrap();
            let head = chain_next(&prev, i as u64, &obs, act.as_bytes());
            entries.push(json!({"i": i, "obs_sha256": hex(&obs), "action": act, "chain": hex(&head), "sig": ""}));
            prev = head.to_vec();
            m["decision"] = json!(i);
        }
        sim::step(&mut s, &a, &mut |l, h| dice.roll(l, h)).unwrap();
        in_turn = if s.current != me { 0 } else { in_turn + 1 };
        m["state"] = json!(view::state_hash(&s));
        moves.push(m);
    }
    let rec = json!({
        "format": RECORD_FORMAT, "version": 1, "game": GAME, "obs": OBS_VERSION, "think_ms": 1000, "turn_ms": null,
        "seed": 42, "luck": "xorshift64*", "max_days": MAX_DAYS, "day_limit": "most-properties",
        "seats": {p1.to_string(): {"kind": "verified", "name": "A"}, p2.to_string(): {"kind": "open", "name": "B"}},
        "start": start, "moves": moves, "result": outcome(&s, MAX_DAYS), "final_state": view::state_hash(&s),
    });
    let tx = json!({"version": "awbw-cs-transcript-v1", "game": GAME, "seat": p1.to_string(), "entries": entries, "chain": hex(&prev), "end": "finish"});
    (rec, tx)
}

/// The same transcript as the newer loader signs it, with a time for each decision.
fn timed(tx: &Value, ms: impl Fn(usize) -> u64) -> Value {
    let mut tx = tx.clone();
    let mut prev = vec![0u8; 32];
    for (i, e) in tx["entries"].as_array_mut().unwrap().iter_mut().enumerate() {
        let obs: Vec<u8> = (0..32).map(|k| u8::from_str_radix(&e["obs_sha256"].as_str().unwrap()[2 * k..2 * k + 2], 16).unwrap()).collect();
        let head = arena::rerun::chain_next_timed(&prev, i as u64, &obs, e["action"].as_str().unwrap().as_bytes(), ms(i), 7);
        (e["ms"], e["api_ms"], e["chain"]) = (json!(ms(i)), json!(7), json!(hex(&head)));
        prev = head.to_vec();
    }
    (tx["version"], tx["chain"]) = (json!("awbw-cs-transcript-v2"), json!(hex(&prev)));
    ended(&tx, "finish", None)
}

#[test]
fn without_a_clock_times_are_checked_and_not_judged() {
    let (rec, tx) = game(false, None);
    for t in [timed(&tx, |i| i as u64 * 10), timed(&tx, |_| 9_000_000)] {
        assert!(run(&rec, &t).first_divergence.is_none());
    }
    let mut t = timed(&tx, |_| 5000);
    t["entries"][1]["ms"] = json!(1);
    assert!(run(&rec, &t).first_divergence.unwrap().contains("chain"));
    t["entries"][1].as_object_mut().unwrap().remove("ms");
    assert!(run(&rec, &t).first_divergence.unwrap().contains("chain"));
    let mut old = tx.clone();
    old["entries"][1]["ms"] = json!(1);
    assert!(run(&rec, &old).first_divergence.unwrap().contains("chain"), "version 1 signs no times, so it may not show any");
    let mut renamed = timed(&tx, |_| 1);
    renamed["version"] = json!("awbw-cs-transcript-v1");
    assert!(run(&rec, &renamed).first_divergence.is_some());
}

#[test]
fn what_the_referee_said_before_the_game_is_held_against_the_record() {
    let (rec, tx) = game(false, None);
    let (rec, mut tx) = (clocked(&rec, 3_600_000), timed(&tx, |_| 10));
    for (limit, ok) in [(3_600_000, true), (60_000, false)] {
        tx["summary"] = json!(json!({"end": "finish", "terms": {"clock": {"limit_ms": limit, "api_free_ms": 1_000_000}}}).to_string());
        let r = run(&rec, &tx);
        assert_eq!(r.ok(), ok, "{:#?}", r.lines);
        assert!(ok || r.first_divergence.unwrap().contains("before the first decision"));
    }
}

/// `rec` as the referee writes it with a time limit.
fn clocked(rec: &Value, limit_ms: u64) -> Value {
    let mut rec = rec.clone();
    rec["clock"] = json!({"limit_ms": limit_ms, "api_free_ms": 1_000_000});
    rec
}

/// The same with a fuel limit for the open seat, whose moves take `each`.
fn fuelled(rec: &Value, limit: u64, each: u64) -> Value {
    let mut rec = rec.clone();
    rec["open_fuel"] = json!(limit);
    let open = open_seat(&rec);
    for m in rec["moves"].as_array_mut().unwrap().iter_mut().filter(|m| m["seat"] == open) {
        m["fuel"] = json!(each);
    }
    rec
}

fn open_seat(rec: &Value) -> libaw::PlayerId {
    rec["seats"].as_object().unwrap().iter().find(|(_, v)| v["kind"] == "open").unwrap().0.parse().unwrap()
}

/// `rec` and `tx` cut after move `k`, where `loser` ran out of time, as an honest referee ends them.
fn lost_on_time(rec: &Value, tx: &Value, k: usize, loser: libaw::PlayerId) -> (Value, Value) {
    let (mut rec, mut tx) = (rec.clone(), tx.clone());
    let mut s: libaw::State = serde_json::from_value(rec["start"].clone()).unwrap();
    let mut dice = Xorshift::new(42);
    rec["moves"].as_array_mut().unwrap().truncate(k + 1);
    for m in rec["moves"].as_array().unwrap() {
        let a = libaw::awbw::action_from_contract(&s, &m["action"]).unwrap();
        sim::step(&mut s, &a, &mut |l, h| dice.roll(l, h)).unwrap();
    }
    rec["result"] = arena::rerun::loss(&s, loser, "time");
    rec["final_state"] = json!(view::state_hash(&s));
    let n = rec["moves"].as_array().unwrap().iter().filter(|m| m.get("decision").is_some()).count();
    tx["entries"].as_array_mut().unwrap().truncate(n);
    tx["chain"] = tx["entries"][n - 1]["chain"].clone();
    (rec, tx)
}

fn sealed_move(rec: &Value, decision: usize) -> usize {
    rec["moves"].as_array().unwrap().iter().position(|m| m["decision"] == decision).unwrap()
}

#[test]
fn a_sealed_bot_loses_on_its_signed_time() {
    let (rec, tx) = game(false, None);
    let seat: libaw::PlayerId = tx["seat"].as_str().unwrap().parse().unwrap();
    // 1 s a decision and a limit of 5 s: exactly 5 s isn't over it, so the sixth decision loses.
    let (rec, tx) = (clocked(&rec, 5000), timed(&tx, |_| 1000));
    let k = sealed_move(&rec, 5);
    let (lost, cut) = lost_on_time(&rec, &tx, k, seat);
    let r = run(&lost, &cut);
    assert!(r.ok(), "{:#?}", r.lines);
    assert_eq!(lost["result"]["reason"], "time");

    // The game went on past the limit, or stopped a decision before it.
    assert!(run(&rec, &tx).first_divergence.unwrap().contains("after the game ended (time)"));
    let (early, short) = lost_on_time(&rec, &tx, sealed_move(&rec, 4), seat);
    assert!(run(&early, &short).first_divergence.unwrap().contains("no seat had passed"));
    // The wrong loser.
    let mut other = lost.clone();
    (other["result"]["winners"], other["result"]["losers"]) = (lost["result"]["losers"].clone(), lost["result"]["winners"].clone());
    assert!(run(&other, &cut).first_divergence.unwrap().contains("result"));
    // A changed time breaks the chain, up or down; with the chain redone, the head is no longer the signed one.
    for ms in [1, 900_000] {
        let mut t = cut.clone();
        t["entries"][2]["ms"] = json!(ms);
        assert!(run(&lost, &t).first_divergence.unwrap().contains("chain"));
    }
    assert_ne!(timed(&cut, |i| if i == 2 { 1 } else { 1000 })["chain"], cut["chain"]);
    // A loss on time needs the limit in the record, and the limit it names.
    for clock in [Value::Null, json!({"limit_ms": 60_000, "api_free_ms": 0})] {
        let mut c = lost.clone();
        c["clock"] = clock;
        assert!(run(&c, &cut).first_divergence.unwrap().contains("no seat had passed"));
    }
    let mut c = lost.clone();
    c["clock"] = json!({"limit_ms": "5000"});
    assert!(run(&c, &cut).first_divergence.unwrap().contains("clock"));
}

#[test]
fn the_apis_time_counts_only_over_its_free_part() {
    let (rec, tx) = game(false, None);
    let seat = tx["seat"].as_str().unwrap().parse().unwrap();
    let mut rec = clocked(&rec, 20);
    let tx = timed(&tx, |_| 0); // 7 ms of API work a decision
    assert!(run(&rec, &tx).ok());
    rec["clock"]["api_free_ms"] = json!(10); // 35 - 10 passes 20 at the fifth
    let (lost, cut) = lost_on_time(&rec, &tx, sealed_move(&rec, 4), seat);
    let r = run(&lost, &cut);
    assert!(r.ok(), "{:#?}", r.lines);
}

#[test]
fn an_open_bot_loses_on_fuel_and_the_first_loader_never_on_time() {
    let (rec, old) = game(false, None);
    let open = open_seat(&rec);
    // A time limit of 1 ms: the first loader signs no times and an open seat has none, so nobody loses on it.
    let r = run(&clocked(&rec, 1), &old);
    assert!(r.ok() && r.lines.iter().any(|l| l.contains("signs no times")) && r.lines.iter().any(|l| l.contains("no fuel limit")), "{:#?}", r.lines);
    let rec = fuelled(&rec, 2500, 1000);
    let k = rec["moves"].as_array().unwrap().iter().enumerate().filter(|(_, m)| m["seat"] == open).nth(2).unwrap().0;
    let (mut lost, cut) = lost_on_time(&rec, &old, k, open);
    lost["result"]["reason"] = json!("fuel");
    let r = run(&lost, &cut);
    assert!(r.ok() && r.lines.iter().any(|l| l.contains("which --bots confirms")), "{:#?}", r.lines);
    // The game went on, stopped too early, or hides a move's fuel.
    assert!(run(&rec, &old).first_divergence.unwrap().contains("after the game ended (fuel)"));
    let mut more = lost.clone();
    more["open_fuel"] = json!(3000);
    assert!(run(&more, &cut).first_divergence.unwrap().contains("no seat had passed"));
    lost["moves"][k].as_object_mut().unwrap().remove("fuel");
    assert!(run(&lost, &cut).first_divergence.unwrap().contains("no fuel"));
}

#[test]
fn with_bots_the_fuel_itself_is_confirmed() {
    let (rec, tx) = game_with(false, None, true);
    let (seat, open): (libaw::PlayerId, _) = (tx["seat"].as_str().unwrap().parse().unwrap(), open_seat(&rec));
    let go = |rec: &Value, tx: &Value| rerun_with_bots(rec, &BTreeMap::from([(seat, tx.clone())]), &mut BTreeMap::from([(open, module(PASS))]));
    let s: libaw::State = serde_json::from_value(rec["start"].clone()).unwrap();
    let each = module(PASS).act(s).fuel_used;
    assert!(each > 0);
    let good = fuelled(&rec, each * 1000, each);
    let r = go(&good, &tx);
    assert!(r.ok(), "{:#?}", r.lines);
    // A loss on fuel that really happened, and one made up by writing more fuel than the module takes.
    let k = rec["moves"].as_array().unwrap().iter().enumerate().filter(|(_, m)| m["seat"] == open).nth(2).unwrap().0;
    for (each_said, ok) in [(each, true), (each * 2, false)] {
        let (mut lost, cut) = lost_on_time(&fuelled(&rec, each_said * 5 / 2, each_said), &tx, k, open);
        lost["result"]["reason"] = json!("fuel");
        assert!(run(&lost, &cut).ok(), "without the module both look right");
        let r = go(&lost, &cut);
        assert_eq!(r.ok(), ok, "{:#?}", r.lines);
        assert!(ok || r.first_divergence.unwrap().contains("re-executed, takes"));
        lost["libaw"] = json!("0123456789012345678901234567890123456789");
        assert!(ok || go(&lost, &cut).first_divergence.unwrap().contains("for certain only on the same one"));
    }
}

#[test]
fn a_move_that_ends_the_game_counts_however_long_it_took() {
    let (rec, tx) = game(false, None);
    let last = rec["moves"].as_array().unwrap().last().unwrap().clone();
    let n = tx["entries"].as_array().unwrap().len();
    let mut rec = clocked(&rec, 5000);
    let tx = timed(&tx, |i| if last["decision"] == i && i + 1 == n { 9000 } else { 0 });
    if last.get("decision").is_none() {
        rec = fuelled(&rec, 5000, 0);
        rec["moves"].as_array_mut().unwrap().last_mut().unwrap()["fuel"] = json!(9000);
    }
    let r = run(&rec, &tx);
    assert!(r.ok(), "{:#?}", r.lines);
}

/// The league's published rules, with this game's day limit and a commitment that may go untimed.
fn ruled(rec: &Value, tx: &Value) -> arena::rerun::Report {
    let seat = tx["seat"].as_str().unwrap().parse().unwrap();
    let rules = r#"{"rules": [{"games": [70, 79], "max_days": 8, "think_ms": 1000, "clock": {"limit_ms": 3600000, "api_free_ms": 1000000}, "open_fuel": 5000000, "untimed": {"aa": "ours"}}]}"#;
    let rules = arena::rerun::Rules::read(rules).unwrap();
    let mut r = run(rec, tx);
    assert!(rules[0].cover(&json!({"game": "exhibit-70"})) && !rules[0].cover(&json!({"game": "exhibit-80"})) && !rules[0].cover(&json!({"game": "x"})));
    rules[0].check(rec, &BTreeMap::from([(seat, tx.clone())]), &mut r);
    r
}

#[test]
fn a_league_game_is_held_to_the_published_rules() {
    let (rec, old) = game(false, None);
    let tx = timed(&old, |_| 10);
    let good = fuelled(&clocked(&rec, 3_600_000), 5_000_000, 1);
    let r = ruled(&good, &tx);
    assert!(r.ok(), "{:#?}", r.lines);
    for (k, v) in [("obs", json!("pre-canonical")), ("turn_ms", json!(5))] {
        let mut other = good.clone();
        other[k] = v;
        assert!(ruled(&other, &old).lines.iter().any(|l| l.starts_with("FAIL") && l.contains(&format!("the published rules: {k}"))), "{k}");
    }
    // The referee left the limit out, or chose another.
    assert!(run(&rec, &tx).ok() && run(&rec, &tx).lines.iter().any(|l| l.contains("no time limit")));
    assert!(ruled(&rec, &tx).first_divergence.unwrap().contains("clock"));
    assert!(ruled(&clocked(&rec, 7_200_000), &tx).first_divergence.unwrap().contains("clock"));
    assert!(ruled(&clocked(&rec, 3_600_000), &tx).first_divergence.unwrap().contains("open_fuel"));
    assert!(ruled(&fuelled(&good, 9_000_000, 1), &tx).first_divergence.unwrap().contains("open_fuel"));
    // The first loader: only for a commitment that the rules name.
    assert!(ruled(&good, &old).first_divergence.unwrap().contains("no time limit"));
    let mut ours = old.clone();
    ours["commitment"] = json!("aa");
    let r = ruled(&good, &ours);
    assert!(r.ok() && r.lines.iter().any(|l| l.contains("which the published rules allow it: ours")), "{:#?}", r.lines);
    // A seat of another kind.
    let mut other = good.clone();
    let open = open_seat(&good).to_string();
    other["seats"][&open]["kind"] = json!("other");
    let r = ruled(&other, &tx);
    assert!(r.first_divergence.as_ref().unwrap().contains("which the published rules don't allow"), "{:#?}", r.lines);
}

#[test]
fn the_leagues_published_rules_can_be_read() {
    let rules = arena::rerun::Rules::read(include_str!("../../../seasons/league.json")).unwrap();
    assert!(rules.iter().any(|x| x.cover(&json!({"game": "exhibit-7000000011"}))) && !rules.iter().any(|x| x.cover(&json!({"game": "exhibit-6000000251"}))));
}

/// `rec` and `tx` stopped before the sealed seat's decision `i`, which it never answered.
fn no_answer(rec: &Value, tx: &Value, i: usize) -> (Value, Value) {
    let seat = tx["seat"].as_str().unwrap().parse().unwrap();
    let (mut rec, mut tx) = lost_on_time(rec, tx, sealed_move(rec, i) - 1, seat);
    rec["result"]["reason"] = json!("no answer");
    tx["end"] = json!("bot");
    let mut s: libaw::State = serde_json::from_value(rec["start"].clone()).unwrap();
    let mut dice = Xorshift::new(42);
    for m in rec["moves"].as_array().unwrap() {
        let a = libaw::awbw::action_from_contract(&s, &m["action"]).unwrap();
        sim::step(&mut s, &a, &mut |l, h| dice.roll(l, h)).unwrap();
    }
    (rec, ended(&tx, "bot", Some(&s)))
}

/// `tx` with the summary its loader signs: the end, and the position `asked` that got no answer.
fn ended(tx: &Value, end: &str, asked: Option<&libaw::State>) -> Value {
    let mut tx = tx.clone();
    let mut sum = json!({"end": end});
    if let Some(s) = asked {
        let set = ObsSettings { game: GAME.into(), think_ms: 1000, turn_ms: None };
        sum["unanswered"] = json!({"obs_sha256": hex(&Sha256::digest(observation_bytes(s, s.current, &set))), "why": "silent", "ms": 150_000, "api_ms": 0});
    }
    (tx["end"], tx["summary"]) = (json!(end), json!(sum.to_string()));
    tx
}

#[test]
fn a_bot_that_gives_no_answer_loses_if_its_loader_signed_that() {
    let (rec, tx) = game(false, None);
    let (rec, tx) = (clocked(&rec, 3_600_000), timed(&tx, |_| 10));
    let (lost, cut) = no_answer(&rec, &tx, 5);
    let r = run(&lost, &cut);
    assert!(r.ok(), "{:#?}", r.lines);
    for end in ["finish", "idle", "expired"] {
        assert!(run(&lost, &ended(&cut, end, None)).first_divergence.unwrap().contains("gave no answer"), "{end}");
        let mut t = cut.clone(); // only the copy outside the signed summary
        t["end"] = json!(end);
        assert!(run(&lost, &t).first_divergence.unwrap().contains("signed summary"), "{end}");
    }
    // The referee asked with a position that isn't the game's, or the loader signed none.
    let mut s: libaw::State = serde_json::from_value(rec["start"].clone()).unwrap();
    s.day = 7;
    for asked in [Some(&s), None] {
        let r = run(&lost, &ended(&cut, "bot", asked));
        assert!(r.first_divergence.as_ref().unwrap().contains("the position it gave no answer to"), "{:#?}", r.lines);
    }
    // Called pre-canonical, the doctored position would go unchecked.
    let mut pre = lost.clone();
    pre["obs"] = json!("pre-canonical");
    for t in [&cut, &ended(&cut, "bot", Some(&s))] {
        assert!(run(&pre, t).first_divergence.unwrap().contains("pre-canonical"));
    }
    // One more position, after a game that ended otherwise.
    assert!(run(&rec, &tx).ok());
    let r = run(&rec, &ended(&tx, "bot", Some(&s)));
    assert!(r.first_divergence.as_ref().unwrap().contains("doesn't say that it lost"), "{:#?}", r.lines);
    // The first loader signs no position, so the rerun says that it can't check it.
    let mut old = game(false, None).1;
    (old["entries"], old["chain"], old["end"]) = (json!(old["entries"].as_array().unwrap()[..5]), json!(old["entries"][4]["chain"]), json!("bot"));
    let r = run(&lost, &old);
    assert!(r.ok() && r.lines.iter().any(|l| l.contains("referee's word")), "{:#?}", r.lines);
    // Blaming the other seat.
    let mut other = lost.clone();
    (other["result"]["winners"], other["result"]["losers"]) = (lost["result"]["losers"].clone(), lost["result"]["winners"].clone());
    assert!(run(&other, &cut).first_divergence.unwrap().contains("doesn't say that it lost"));
}

#[test]
fn a_late_strike_is_held_against_the_signed_time() {
    // The sealed seat's last decision of a turn is an end of turn; struck, the game is the same, so only the strike is judged.
    let (rec, tx) = game(false, None);
    let i = tx["entries"].as_array().unwrap().iter().position(|e| !e["action"].as_str().unwrap().contains("end_turn")).unwrap();
    let k = sealed_move(&rec, i);
    // The referee ends the turn in place of a legal, signed move. What follows differs, so the game stops there.
    let seat: libaw::PlayerId = tx["seat"].as_str().unwrap().parse().unwrap();
    let mut struck = rec.clone();
    struck["moves"][k]["action"] = json!({"type": "end_turn"});
    struck["moves"][k]["strike"] = json!("timed out");
    let (mut struck, cut) = lost_on_time(&struck, &tx, k, seat);
    struck["moves"][k]["state"] = struck["final_state"].clone();
    for (ms, early) in [(2000, true), (130_000, false)] {
        let r = run(&struck, &timed(&cut, |_| ms));
        assert!(r.lines.iter().any(|l| l.contains(&format!("signed after {:.3} s", (ms + 7) as f64 / 1000.0))), "{:#?}", r.lines);
        assert_eq!(r.lines.iter().any(|l| l.contains("evidence against the referee")), early, "{:#?}", r.lines);
        assert!(r.first_divergence.unwrap().contains("no seat had passed"), "nothing but the made-up result is wrong with it");
    }
    // With a time limit there are no late strikes: a bot has its whole time, or loses.
    assert!(run(&clocked(&struck, 3_600_000), &timed(&cut, |_| 2000)).first_divergence.unwrap().contains("has no such strikes"));
}

fn run(rec: &Value, tx: &Value) -> arena::rerun::Report {
    let seat = tx["seat"].as_str().unwrap().parse().unwrap();
    rerun(rec, &BTreeMap::from([(seat, tx.clone())]))
}

#[test]
fn an_honest_game_reruns() {
    for fog_on in [false, true] {
        let (rec, tx) = game(fog_on, None);
        let r = run(&rec, &tx);
        assert!(r.ok(), "fog {fog_on}: {:#?}", r.lines);
        assert!(r.observations_checked > 10);
        assert_eq!(r.observations_checked, tx["entries"].as_array().unwrap().len());
        assert!(r.moves > 20, "{} moves: {:?}", r.moves, rec["moves"].as_array().unwrap().iter().map(|m| m["action"]["type"].clone()).collect::<Vec<_>>());
    }
}

/// A Pipe Seam beside seat 1's Tank: with seam attacks on, its attack is taken and the seat's
/// observations say that seams can be attacked; with them off, both are caught.
#[test]
fn seam_attacks_are_played_and_told() {
    let mut s = arena::load_state(include_str!("../../../maps/skirmish.json")).unwrap();
    s.seams = true;
    let (w, me, unit) = (s.width as usize, s.current, 9001);
    let free = |x: u16, y: u16| x < s.width && y < s.height && s.unit_at(x, y).is_none() && !s.buildings.contains_key(&(x, y));
    let at = (0..s.height).flat_map(|y| (0..s.width).map(move |x| (x, y))).find(|&(x, y)| free(x, y) && free(x + 1, y)).unwrap();
    let seam = (at.0 + 1, at.1);
    s.units.insert(unit, libaw::Unit { id: unit, owner: me, kind: libaw::data::UnitType::from_name("Tank").unwrap(), x: at.0, y: at.1, hp: libaw::Hp { lo: 100, hi: 100 },
        fuel: 50, ammo: 6, moved: false, stunned: false, carried_by: None, cargo: vec![], dived: false });
    s.terrain[seam.1 as usize * w + seam.0 as usize] = 113;
    s.buildings.insert(seam, libaw::Building { terrain: 113, owner: None, capture: 99 });
    let (mut rec, tx) = game_from(s.clone(), None, false);
    let r = run(&rec, &tx);
    assert!(r.ok(), "{:#?}", r.lines);
    let hit = json!({"type": "move", "unit_id": unit, "path": [[at.0, at.1]], "then": {"type": "attack_seam", "target": [seam.0, seam.1]}});
    assert!(libaw::awbw::action_from_contract(&fog::player_view(&s, me), &hit).is_ok());
    s.seams = false;
    assert!(libaw::awbw::action_from_contract(&fog::player_view(&s, me), &hit).is_err());
    rec["start"]["banned"] = json!(["Stealth", "Black Bomb"]);
    // The published rules can say whether a game has them, and which units it bans, in any order.
    let by = |want: Value| {
        let (mut r, mut x) = (run(&rec, &tx), json!({"games": [0, 9], "max_days": 8, "think_ms": 1000, "clock": {"limit_ms": 1, "api_free_ms": 1}, "open_fuel": 1, "untimed": {}}));
        x.as_object_mut().unwrap().extend(want.as_object().unwrap().clone());
        arena::rerun::Rules::read(&json!({"rules": [x]}).to_string()).unwrap()[0].check(&rec, &BTreeMap::new(), &mut r);
        r.lines.iter().filter(|l| l.starts_with("FAIL") && (l.contains("rules: seams") || l.contains("rules: banned"))).count()
    };
    assert_eq!(by(json!({})), 0);
    assert_eq!(by(json!({"seams": true, "banned": ["Black Bomb", "Stealth"]})), 0);
    assert_eq!(by(json!({"seams": false, "banned": ["Stealth"]})), 2);
    rec["start"]["seams"] = json!(false);
    assert!(run(&rec, &tx).first_divergence.is_some(), "the seat was told of seam attacks that the record doesn't have");
}

#[test]
fn a_peek_through_the_fog_is_caught() {
    let (rec, tx) = game(true, Some(3));
    let r = run(&rec, &tx);
    let d = r.first_divergence.expect("caught");
    assert!(d.contains("decision 3") && d.contains("observation"), "{d}");
}

#[test]
fn an_action_the_seat_didnt_sign_is_caught() {
    let (mut rec, tx) = game(false, None);
    // The referee plays seat 1's first decision as an end of turn instead of what it signed.
    let k = rec["moves"].as_array().unwrap().iter().position(|m| m["decision"] == 0).unwrap();
    assert_ne!(rec["moves"][k]["action"], json!({"type": "end_turn"}));
    rec["moves"][k]["action"] = json!({"type": "end_turn"});
    let d = run(&rec, &tx).first_divergence.expect("caught");
    assert!(d.contains("signed"), "{d}");
}

#[test]
fn a_wrong_state_or_result_is_caught() {
    let (mut rec, tx) = game(false, None);
    rec["moves"][5]["state"] = json!("0000000000000000");
    assert!(run(&rec, &tx).first_divergence.unwrap().contains("move 5"));
    let (mut rec, tx) = game(false, None);
    rec["result"]["winners"] = json!(["9"]);
    assert!(run(&rec, &tx).first_divergence.unwrap().contains("result"));
}

#[test]
fn a_cut_or_spliced_transcript_is_caught() {
    let (rec, mut tx) = game(false, None);
    tx["entries"][2]["obs_sha256"] = json!("00".repeat(32));
    assert!(run(&rec, &tx).first_divergence.unwrap().contains("chain"));
    let (rec, mut tx) = game(false, None);
    tx["entries"].as_array_mut().unwrap().pop();
    assert!(!run(&rec, &tx).ok());
}

/// A module that ends its turn at every decision.
const PASS: &str = r#"(module
  (memory (export "memory") 1)
  (func (export "arena_alloc") (param i32) (result i32) (i32.const 4096))
  (func (export "arena_pick") (param i32) (result i32) (i32.const -1)))"#;

/// A module that never returns: it runs out of fuel, which the referee plays as the end of its turn.
const SPIN: &str = r#"(module
  (memory (export "memory") 1)
  (func (export "arena_alloc") (param i32) (result i32) (i32.const 4096))
  (func (export "arena_pick") (param i32) (result i32) (loop $l (br $l)) (i32.const 0)))"#;

fn module(wat: &str) -> WasmBot {
    WasmBot::new("m", wat.as_bytes(), Limits { fuel_per_action: 100_000, ..Limits::default() }).unwrap()
}

#[test]
fn with_bots_the_open_seat_is_re_executed() {
    let (rec, tx) = game_with(false, None, true);
    let seat: libaw::PlayerId = tx["seat"].as_str().unwrap().parse().unwrap();
    let txs = BTreeMap::from([(seat, tx.clone())]);
    let open: libaw::PlayerId = rec["seats"].as_object().unwrap().iter().find(|(_, v)| v["kind"] == "open").unwrap().0.parse().unwrap();
    let theirs = rec["moves"].as_array().unwrap().iter().filter(|m| m["seat"] == open).count();
    let r = rerun_with_bots(&rec, &txs, &mut BTreeMap::from([(open, module(PASS))]));
    assert!(r.ok(), "{:#?}", r.lines);
    assert_eq!(r.bot_decisions_checked, theirs);
    // A module that faults at every decision ends every turn too, which is what the record has.
    let r = rerun_with_bots(&rec, &txs, &mut BTreeMap::from([(open, module(SPIN))]));
    assert!(r.ok(), "{:#?}", r.lines);
    assert!(r.lines.iter().any(|l| l.contains("faulted")), "{:#?}", r.lines);
    // Without modules the open seat's moves are only checked for legality, as before.
    assert_eq!(rerun(&rec, &txs).bot_decisions_checked, 0);
}

#[test]
fn with_bots_a_move_the_module_wouldnt_make_is_caught() {
    // Seat 2 played the engine's baseline, not a module that ends every turn.
    let (rec, tx) = game(false, None);
    let seat: libaw::PlayerId = tx["seat"].as_str().unwrap().parse().unwrap();
    let txs = BTreeMap::from([(seat, tx.clone())]);
    let open: libaw::PlayerId = rec["seats"].as_object().unwrap().iter().find(|(_, v)| v["kind"] == "open").unwrap().0.parse().unwrap();
    let r = rerun_with_bots(&rec, &txs, &mut BTreeMap::from([(open, module(PASS))]));
    assert!(!r.ok());
    assert!(r.first_divergence.as_ref().unwrap().contains("re-executed"), "{:?}", r.first_divergence);
    // A module for a seat that isn't open, or none for one that is, is refused.
    let r = rerun_with_bots(&rec, &txs, &mut BTreeMap::from([(seat, module(PASS))]));
    assert!(!r.ok());
    assert!(r.lines.iter().any(|l| l.contains("no module was given")), "{:#?}", r.lines);
}

/// sealed/transcript/transcript_test.go has the same numbers.
#[test]
fn a_timed_link_is_the_loaders() {
    let head = arena::rerun::chain_next_timed(&[0; 32], 3, &Sha256::digest(b"obs"), br#"{"type":"end_turn"}"#, 1234, 5);
    assert_eq!(hex(&head), "0dfb0fe3d50dfd5629df69ea41c487e69d4336609c7eaed46032f57ce1fd448d");
}

/// A game with the new dice, whose seed is drawn for `name`, by number `n` of the league's.
fn drawn_game(n: u64, name: &str) -> Value {
    let (secret, randomness) = ([5u8; 32], [6u8; 32]);
    let seed = arena_dice::drawn(secret, randomness, name);
    let mut s = arena::load_state(include_str!("../../../maps/skirmish.json")).unwrap();
    let start = serde_json::to_value(&s).unwrap();
    let mut dice = arena_dice::Dice::new(seed);
    let (mut moves, mut in_turn) = (vec![], 0);
    while outcome(&s, MAX_DAYS).is_none() {
        let me = s.current;
        let v = fog::player_view(&s, me);
        let a = if in_turn >= 20 { Action::EndTurn } else { libaw::baseline::ranked(&v).first().map(|x| x.1.clone()).unwrap_or(Action::EndTurn) };
        sim::step(&mut s, &a, &mut |l, h| dice.roll(l, h)).unwrap();
        in_turn = if s.current != me { 0 } else { in_turn + 1 };
        moves.push(json!({"seat": me, "action": action_to_contract(&a), "state": view::state_hash(&s), "fuel": 1}));
    }
    assert!(dice.words() > 0, "the game rolled nothing");
    let seats: serde_json::Map<String, Value> = s.players.iter().map(|p| (p.id.to_string(), json!({"kind": "open", "name": "B"}))).collect();
    json!({
        "format": RECORD_FORMAT, "version": 1, "game": format!("exhibit-{n}"), "obs": OBS_VERSION, "think_ms": 1000, "turn_ms": null,
        "seed": hex(&seed), "luck": "chacha20", "max_days": MAX_DAYS, "day_limit": "most-properties", "seats": seats,
        "draw": {"secret": hex(&secret), "secret_sha256": arena_dice::commitment(secret), "chain": arena::referee::DRAND_CHAIN, "round": 9, "randomness": hex(&randomness), "name": name},
        "start": start, "moves": moves, "result": outcome(&s, MAX_DAYS), "final_state": view::state_hash(&s),
    })
}

#[test]
fn the_new_dice_and_a_drawn_seed() {
    let rec = drawn_game(7_000_000_511, "league/51");
    let check = |rec: &Value| rerun(rec, &BTreeMap::new());
    let r = check(&rec);
    assert!(r.ok(), "{:#?}", r.lines);
    assert!(r.lines.iter().any(|l| l.contains("drand round 9, for league/51")), "{:#?}", r.lines);
    for (at, v) in [("secret", json!(hex(&[4; 32]))), ("secret_sha256", json!(hex(&[4; 32]))), ("randomness", json!(hex(&[4; 32]))), ("name", json!("league/52")),
                    ("round", Value::Null), ("chain", json!("x")), ("secret", json!("05")), ("name", Value::Null)] {
        let mut bad = rec.clone();
        bad["draw"][at] = v;
        assert!(check(&bad).first_divergence.is_some_and(|d| d.contains("draw")), "{at}");
    }
    // Another seed plays another game, whatever its draw says; and each kind of dice takes its own kind of seed.
    for (luck, seed) in [("chacha20", json!(hex(&[4; 32]))), ("chacha20", json!(42)), ("chacha20", json!("2a")), ("xorshift64*", rec["seed"].clone()), ("xorshift64*", json!(42)), ("d10", json!(42))] {
        let mut bad = rec.clone();
        (bad["luck"], bad["seed"]) = (json!(luck), seed);
        bad.as_object_mut().unwrap().remove("draw");
        assert!(check(&bad).first_divergence.is_some(), "{luck}");
    }
}

#[test]
fn the_league_says_which_dice_and_which_draw() {
    let rules = arena::rerun::Rules::read(&json!({"rules": [
        {"games": [7_000_000_000u64, 7_000_000_509u64], "max_days": MAX_DAYS, "think_ms": 1000, "turn_ms": null, "clock": {"limit_ms": 1, "api_free_ms": 1}, "open_fuel": 5},
        {"games": [7_000_000_510u64, 7_999_999_999u64], "max_days": MAX_DAYS, "think_ms": 1000, "turn_ms": null, "clock": {"limit_ms": 1, "api_free_ms": 1}, "open_fuel": 5,
         "luck": "chacha20", "draw": {"name": "league", "base": 7_000_000_000u64}}]}).to_string()).unwrap();
    let fits = |rec: &Value| {
        let mut rec = rec.clone();
        (rec["clock"], rec["open_fuel"]) = (json!({"limit_ms": 1, "api_free_ms": 1}), json!(5));
        let mut r = arena::rerun::Report::default();
        rules.iter().find(|x| x.cover(&rec)).unwrap().check(&rec, &BTreeMap::new(), &mut r);
        r.first_divergence
    };
    assert_eq!(fits(&drawn_game(7_000_000_511, "league/51")), None);
    assert_eq!(fits(&drawn_game(7_000_000_512, "league/51")), None, "the same game, played again");
    assert!(fits(&drawn_game(7_000_000_521, "league/51")).unwrap().contains("league/52"));
    assert!(fits(&drawn_game(7_000_000_511, "other/51")).unwrap().contains("league/51"));
    assert!(fits(&drawn_game(7_000_000_501, "league/50")).unwrap().contains("luck"), "too early");
    let mut old = drawn_game(7_000_000_511, "league/51");
    (old["luck"], old["seed"]) = (json!("xorshift64*"), json!(42));
    assert!(fits(&old).unwrap().contains("luck"), "too late for the old dice");
    old.as_object_mut().unwrap().remove("draw");
    old["luck"] = json!("chacha20");
    assert!(fits(&old).unwrap().contains("league/51"), "no draw");
    old["game"] = json!("exhibit-7000000501");
    old["luck"] = json!("xorshift64*");
    assert_eq!(fits(&old), None);
}
