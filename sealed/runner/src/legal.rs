//! What an action costs, the damage it may do and the damage tables: from libaw's `awbw-replay --legal`
//! (crates/replay/src/legal.rs, same license), which Battle Lab's bot API answers from.

use libaw::combat::{co_of, pw};
use libaw::data::tables;
use libaw::rules::{base_damage_now, can_carry, can_hit_hidden, capacity, dist, is_indirect, mg_damage, secondary_target};
use libaw::*;
use serde_json::{json, Map, Value};

pub type Range = (u8, u8);

/// The damage an attack from `from` may do, and the damage that may come back.
pub fn fight(s: &State, unit: UnitId, from: (u16, u16), target: (u16, u16)) -> (Option<Range>, Option<Range>) {
    let (Some(a), Some(d)) = (s.units.get(&unit), s.unit_at(target.0, target.1)) else { return (None, None) };
    let mut a = a.clone();
    (a.x, a.y) = from;
    if d.hp.display().is_none() {
        return (None, None);
    }
    let strikes_back = dist(from, target) == 1 && !is_indirect(d.kind) && base_damage_now(d, a.kind).is_some()
        && (!a.dived || can_hit_hidden(d.kind, a.kind));
    // Sonja's Super: the defender strikes first, and the attacker answers with what it has left.
    if strikes_back && co_of(s, d.owner) == "Sonja" && pw(s, d.owner) == "S" {
        let first = blow(s, d, &a, false);
        return (Some(left(&a, first).map_or((0, 0), |a| blow(s, &a, d, true))), Some(first));
    }
    let dealt = blow(s, &a, d, false);
    let back = if strikes_back { left(d, dealt).map(|d| blow(s, &d, &a, true)) } else { None };
    // The least comes from a defender that may be gone.
    let back = back.map(|(lo, hi)| (if d.hp.lo <= dealt.1 { 0 } else { lo }, hi));
    (Some(dealt), back)
}

/// One strike's damage: `a` at its least HP with the worst luck to its most HP with the best.
fn blow(s: &State, a: &Unit, d: &Unit, counter: bool) -> Range {
    let (lo, hi) = co::luck(co_of(s, a.owner), pw(s, a.owner));
    let at = |hp: u8, roll: i32| sim::damage(s, &Unit { hp: Hp::exact(hp), ..a.clone() }, d, roll, counter);
    (at(a.hp.lo, lo), at(a.hp.hi, hi))
}

/// A unit's possible HP after a strike, or None when it can't survive one.
fn left(u: &Unit, dealt: Range) -> Option<Unit> {
    let hi = u.hp.hi.saturating_sub(dealt.0);
    (hi > 0).then(|| Unit { hp: Hp { lo: u.hp.lo.saturating_sub(dealt.1).max(1), hi }, ..u.clone() })
}

pub fn reference() -> Value {
    let (mut damage, mut carries) = (Map::new(), Map::new());
    for (a, info) in tables().units() {
        let (mut first, mut second) = (Map::new(), Map::new());
        for (d, _) in tables().units() {
            let Some(n) = tables().base_damage(a, d).filter(|&n| n > 0) else { continue };
            if info.ammo == 0 || secondary_target(a, d) {
                second.insert(d.to_string(), json!(n));
            } else {
                first.insert(d.to_string(), json!(n));
                if let Some(n) = mg_damage(a, d).filter(|_| info.second_weapon) {
                    second.insert(d.to_string(), json!(n));
                }
            }
        }
        let row: Map<String, Value> = [("1", first), ("2", second)].into_iter().filter(|(_, m)| !m.is_empty()).map(|(k, m)| (k.into(), Value::Object(m))).collect();
        if !row.is_empty() {
            damage.insert(a.to_string(), Value::Object(row));
        }
        if capacity(a) > 0 {
            let kinds: Vec<String> = tables().units().filter(|(l, _)| can_carry(a, *l)).map(|(l, _)| l.to_string()).collect();
            carries.insert(a.to_string(), json!({"room": capacity(a), "kinds": kinds}));
        }
    }
    json!({"damage": damage, "carries": carries})
}
