//! libaw's baseline policy, with libaw's engine compiled into the bot: a bot can bring its own
//! engine instead of asking the host. It sees only its own view, as every bot does.
//!
//! The view comes as libaw's State in postcard, which has no field names, so this bot's libaw must
//! be the host's: its Cargo.lock pins the same libaw commit as the workspace's (a test checks).

/// Not an index into any legal list: the referee counts it as a strike, so a view this bot can't
/// read shows up in the game's record instead of passing for a bot that chose to end its turn.
const CANT_READ_VIEW: i32 = i32::MAX;

fn pick(_seat: u32) -> i32 {
    let Ok(s) = postcard::from_bytes::<libaw::State>(&arena_bot::view_bytes()) else {
        return CANT_READ_VIEW;
    };
    let a = libaw::baseline::choose(&s);
    // The host's legal list is libaw's legal_actions on the same view, so the index matches.
    libaw::actions::legal_actions(&s).iter().position(|l| *l == a).map_or(arena_bot::END_TURN, |i| i as i32)
}
arena_bot::bot!(pick);
