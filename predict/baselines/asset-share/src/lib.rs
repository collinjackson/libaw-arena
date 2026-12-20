//! Baseline: funds + unit value share, squashed. Each side's assets are its funds (with today's
//! income for players still to move today) plus its army's value (unit cost x HP/100); its chance
//! is softmax(K x asset share) over the sides. For two sides that is a logistic curve in the
//! share: an even split gives 50%.
//!
//! Fitting note: K was fit by predict/fit (`predict-fit asset`, Newton's method on log loss, every
//! game weighted the same) on human AWBW games that ended before the model was entered; see
//! models/models.json for the date and the numbers.
//! Fit 2026-12-19 on 400 human AWBW games (no fog, 2026-11-01 to 2026-11-29, 11,414 turns): K = 5.8356,
//! in-sample log loss 0.645, Brier 0.228 (even odds: 0.693, 0.25). On 25 games held out of an
//! earlier fit, 0.592 / 0.203.
use arena_predict::{rows, Board};

const K: [f64; 1] = [5.8356];

fn predict(b: &Board) -> Vec<f64> {
    rows::score(&rows::asset(b), &K, &rows::out(b))
}
arena_predict::model!(predict);
