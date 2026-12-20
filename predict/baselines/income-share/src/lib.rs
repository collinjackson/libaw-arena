//! Baseline: assets, income and properties. Each side's chance is softmax(c . x) over the sides,
//! with x = [asset share, income share, property share, asset share x t, income share x t] and
//! t = min(day, 30) / 30, so a lead in income counts for more as the game goes on. Asset share is
//! the asset-share baseline's; income is income properties x funds per property; properties
//! count Com Towers and Labs too.
//!
//! Fitting note: c was fit by predict/fit (`predict-fit income`, Newton's method on log loss,
//! every game weighted the same) on human AWBW games that ended before the model was entered;
//! see models/models.json for the date and the numbers.
//!
//! Fit 2026-12-19 on the same 400 human AWBW games (2026-11-01 to 2026-11-29): in-sample log
//! loss 0.617, Brier 0.218. On 25 games held out of an earlier fit, 0.546 / 0.189. The shares are
//! collinear, so read the coefficients together, not one by one: the day-scaled terms carry it.
use arena_predict::{rows, Board};

const C: [f64; 5] = [-0.5364, 0.3727, -0.0361, 23.9355, 10.8522];

fn predict(b: &Board) -> Vec<f64> {
    rows::score(&rows::income(b), &C, &rows::out(b))
}
arena_predict::model!(predict);
