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
    let kinds = |k: &str| obs[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str().and_then(UnitType::from_name)).collect::<Vec<_>>());
    if let Some(b) = kinds("banned") {
        s.banned = b;
    }
    if let Some(l) = kinds("lab_units") {
        s.lab_units = l;
    }
    power_moves(&mut s);
    Some(fog::player_view(&s, s.current))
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
