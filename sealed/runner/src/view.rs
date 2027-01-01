//! A canonical observation (docs/observations.md) as the position it describes.
use libaw::awbw::state_from;
use libaw::data::UnitType;
use libaw::{co, combat, fog, rules, State, UnitId};
use serde_json::Value;

/// The seat's view, with the settings the observation gives beside the turn file.
pub fn view_of(obs: &Value) -> Option<State> {
    if !obs["state"]["gameState"].is_object() {
        return None;
    }
    let mut s = state_from(&obs["state"]);
    s.player(s.current)?;
    s.powers = obs["powers"].as_bool().unwrap_or(false);
    s.dives = obs["dives"].as_bool().unwrap_or(false);
    s.seams = obs["seams"].as_bool().unwrap_or(false);
    let kinds = |k: &str| obs[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str().and_then(UnitType::from_name)).collect::<Vec<_>>());
    if let Some(b) = kinds("banned") {
        s.banned = b;
    }
    if let Some(l) = kinds("lab_units") {
        s.lab_units = l;
    }
    power_moves(&mut s);
    let v = fog::player_view(&s, s.current);
    if !s.fog || is_view(&s, &v) {
        return Some(v);
    }
    // An observation is marked the same way in fog and when a dived Sub or hidden Stealth is left out of a
    // game without fog. This one shows what fog would hide, so it is the second.
    s.fog = false;
    Some(fog::player_view(&s, s.current))
}

/// Whether taking the view of `s` again, in fog, changed nothing that a player sees.
fn is_view(s: &State, v: &State) -> bool {
    s.units.len() == v.units.len()
        && s.players.iter().zip(&v.players).all(|(a, b)| a.funds == b.funds)
        && s.buildings.iter().zip(&v.buildings).all(|((_, a), (_, b))| (a.owner, a.capture) == (b.owner, b.capture))
}

#[cfg(test)]
mod tests {
    use super::*;
    use libaw::obs::{observation_bytes, ObsSettings};

    /// Seam attacks are legal only when the observation says so.
    #[test]
    fn seams_as_told() {
        let s = arena::load_state(include_str!("../../../maps/skirmish.json")).unwrap();
        let mut obs: Value = serde_json::from_slice(&observation_bytes(&s, s.current, &ObsSettings { game: "g".into(), think_ms: 1, turn_ms: None })).unwrap();
        for (told, want) in [(Value::Null, false), (false.into(), false), (true.into(), true)] {
            obs["seams"] = told;
            assert_eq!(view_of(&obs).unwrap().seams, want);
        }
    }

    /// A hidden enemy Stealth is all that the view leaves out: the rest of the board stays.
    #[test]
    fn a_hidden_unit_isnt_fog() {
        let mut s = arena::load_state(include_str!("../../../maps/skirmish.json")).unwrap();
        (s.powers, s.dives) = (true, true);
        let (me, them) = (s.current, s.players.iter().find(|p| p.id != s.current).unwrap().id);
        s.players.iter_mut().for_each(|p| p.funds = 7000);
        let mut put = |id, owner, kind, dived| {
            // Mine in the first free place, theirs in the last one: out of each other's sight.
            let mut free = (0..s.width).flat_map(|x| (0..s.height).map(move |y| (x, y))).filter(|&(x, y)| s.unit_at(x, y).is_none());
            let (x, y) = if owner == me { free.next() } else { free.last() }.unwrap();
            s.units.insert(id, libaw::Unit { id, owner, kind: UnitType::from_name(kind).unwrap(), x, y, hp: libaw::Hp { lo: 100, hi: 100 }, fuel: 50, ammo: 6,
                moved: false, stunned: false, carried_by: None, cargo: vec![], dived });
        };
        put(9001, me, "Infantry", false);
        put(9002, them, "Stealth", true);
        let id = 9002;
        for fog in [false, true] {
            s.fog = fog;
            let seen = fog::player_view(&s, me);
            let obs = observation_bytes(&s, me, &ObsSettings { game: "g".into(), think_ms: 1, turn_ms: None });
            let got = view_of(&serde_json::from_slice(&obs).unwrap()).unwrap();
            assert!(!got.units.contains_key(&id) && got.partial, "fog {fog}");
            assert_eq!(got.units.keys().collect::<Vec<_>>(), seen.units.keys().collect::<Vec<_>>(), "fog {fog}");
            assert_eq!(got.players.iter().map(|p| p.funds).collect::<Vec<_>>(), seen.players.iter().map(|p| p.funds).collect::<Vec<_>>(), "fog {fog}");
            assert_eq!(got.buildings.values().map(|b| b.owner).collect::<Vec<_>>(), seen.buildings.values().map(|b| b.owner).collect::<Vec<_>>(), "fog {fog}");
        }
    }
}

/// The extra movement of a power that is on, which a turn file doesn't carry (libaw's
/// `sim::power_moves`, newer than the libaw the arena pins).
fn power_moves(s: &mut State) {
    let me = s.current;
    let Some(e) = co::instant(combat::co_of(s, me), combat::pw(s, me)).filter(|e| e.moves != 0) else { return };
    let own: Vec<UnitId> = s.units.values()
        .filter(|u| u.owner == me && co::moves_apply(u.kind, e.moves_for) && (e.moves_for == "all" || u.carried_by.is_none()))
        .map(|u| u.id).collect();
    for id in own {
        let m = rules::movement_range(s, &s.units[&id]) as i32 + e.moves;
        s.move_override.insert(id, m.max(0) as u32);
    }
}
