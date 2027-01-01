//! What a seat is sent for one decision (docs/observations.md): libaw's canonical observation, and `"seams": true`
//! in a game where units may attack Pipe Seams. In any other game the bytes are libaw's, as they always were.

use libaw::obs::{canonical_json, observation, ObsSettings};
use libaw::{PlayerId, State};

/// The bytes the referee sends `pid`, which the seat's transcript commits to.
pub fn observation_bytes(s: &State, pid: PlayerId, set: &ObsSettings) -> Vec<u8> {
    let mut o = observation(s, pid, set);
    if s.seams {
        o["seams"] = true.into();
    }
    canonical_json(&o).expect("observations hold no fractional numbers").into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_game_with_seam_attacks_says_so() {
        let mut s = crate::load_state(include_str!("../../../maps/skirmish.json")).unwrap();
        let set = ObsSettings { game: "g".into(), think_ms: 1, turn_ms: None };
        let plain = observation_bytes(&s, s.current, &set);
        assert_eq!(plain, libaw::obs::observation_bytes(&s, s.current, &set));
        s.seams = true;
        let seams = String::from_utf8(observation_bytes(&s, s.current, &set)).unwrap();
        assert_eq!(seams.replacen("\"powers\":false,\"seams\":true,", "\"powers\":false,", 1).into_bytes(), plain);
    }
}
