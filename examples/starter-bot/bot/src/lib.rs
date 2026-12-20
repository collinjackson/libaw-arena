//! The starter bot: scores each legal action with a small network trained on people's games
//! (../train.py) and plays the best one. No search, no hand-written strategy.
use starter_features::{Model, Position};

/// The trained weights, built into the module. `python3 train.py` writes this file.
static WEIGHTS: &[u8] = include_bytes!("../../model/weights.bin");

fn pick(_seat: u32) -> i32 {
    let p = Position::new(&arena_bot::raw(0, 0), &arena_bot::raw(1, 0), &arena_bot::raw(2, 0),
        &arena_bot::raw(3, 0), &arena_bot::raw(4, 0));
    match Model::from_bytes(WEIGHTS).and_then(|m| m.pick(&p)) {
        Some(i) => i as i32,
        None => arena_bot::END_TURN,
    }
}
arena_bot::bot!(pick);
