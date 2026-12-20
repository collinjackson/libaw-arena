//! Baseline: even odds for every side, every turn. Nothing to fit. Its log loss is ln(sides)
//! (0.693 for two sides) on every game: any model worth entering beats it.
fn predict(b: &arena_predict::Board) -> Vec<f64> {
    vec![1.0 / b.sides.len() as f64; b.sides.len()]
}
arena_predict::model!(predict);
