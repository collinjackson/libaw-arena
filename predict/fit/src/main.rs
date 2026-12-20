//! Fits a baseline's coefficients: a conditional logit (softmax over sides of coef . row) by
//! Newton's method, every game weighted the same (each turn 1/turns), on boards from
//! `arena predict dump GAMES --out BOARDS.jsonl`. Reports the fit's in-sample log loss and Brier
//! and, with --holdout DATE, the same on games that ended on or after DATE (not used in fitting).
//!
//!     predict-fit asset|income BOARDS.jsonl [--before YYYY-MM-DD]
use arena_predict::{rows, Board};
use serde_json::Value;

struct Row {
    x: Vec<Vec<f64>>,
    out: Vec<bool>,
    t: Vec<f64>,
    w: f64,
    game: String,
}

fn probs(r: &Row, c: &[f64]) -> Vec<f64> {
    rows::score(&r.x, c, &r.out)
}

fn eval(rs: &[&Row], c: &[f64]) -> (f64, f64, usize) {
    let mut games = std::collections::BTreeMap::<&str, (f64, f64, f64)>::new();
    for r in rs {
        let p = probs(r, c);
        let ll: f64 = p.iter().zip(&r.t).filter(|(_, t)| **t > 0.0).map(|(p, t)| -t * p.max(1e-4).ln()).sum();
        let br: f64 = p.iter().zip(&r.t).map(|(p, t)| (p - t) * (p - t)).sum::<f64>() / 2.0;
        let e = games.entry(&r.game).or_default();
        e.0 += ll;
        e.1 += br;
        e.2 += 1.0;
    }
    let n = games.len() as f64;
    (games.values().map(|g| g.0 / g.2).sum::<f64>() / n, games.values().map(|g| g.1 / g.2).sum::<f64>() / n, games.len())
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let which = a.first().expect("asset|income").clone();
    let path = a.get(1).expect("BOARDS.jsonl");
    let before = a.iter().position(|x| x == "--before").and_then(|i| a.get(i + 1)).cloned();
    let f = |b: &Board| if which == "asset" { rows::asset(b) } else { rows::income(b) };
    let mut train: Vec<Row> = vec![];
    let mut test: Vec<Row> = vec![];
    let text = std::fs::read_to_string(path).unwrap();
    for l in text.lines() {
        let v: Value = serde_json::from_str(l).unwrap();
        let b = Board::parse(&serde_json::to_vec(&v["board"]).unwrap()).unwrap();
        let n = b.sides.len();
        if n < 2 {
            continue;
        }
        let w: Vec<usize> = v["winners"].as_array().unwrap().iter().filter_map(|x| x.as_u64()).map(|x| x as usize).collect();
        let mut t = vec![0.0; n];
        if w.is_empty() {
            t.iter_mut().for_each(|x| *x = 1.0 / n as f64);
        } else {
            for &i in &w {
                t[i] = 1.0 / w.len() as f64;
            }
        }
        let row = Row { x: f(&b), out: rows::out(&b), t, w: 1.0 / v["turns"].as_f64().unwrap_or(1.0), game: v["game"].to_string() };
        let ended = v["ended"].as_str().unwrap_or("");
        match &before {
            Some(d) if ended >= d.as_str() => test.push(row),
            _ => train.push(row),
        }
    }
    let k = train[0].x[0].len();
    let mut c = vec![0.0; k];
    for it in 0..50 {
        let mut g = vec![0.0; k];
        let mut h = vec![vec![0.0; k]; k];
        for r in &train {
            let p = probs(r, &c);
            let mean: Vec<f64> = (0..k).map(|j| r.x.iter().zip(&p).map(|(x, p)| p * x[j]).sum()).collect();
            for (i, x) in r.x.iter().enumerate() {
                for j in 0..k {
                    g[j] += r.w * (r.t[i] - p[i]) * x[j];
                    for l in 0..k {
                        h[j][l] += r.w * p[i] * x[j] * x[l];
                    }
                }
            }
            for j in 0..k {
                for l in 0..k {
                    h[j][l] -= r.w * mean[j] * mean[l];
                }
            }
        }
        for j in 0..k {
            h[j][j] += 1e-6;
        }
        let step = solve(h, g);
        let size: f64 = step.iter().map(|s| s * s).sum::<f64>().sqrt();
        for j in 0..k {
            c[j] += step[j];
        }
        if size < 1e-9 {
            eprintln!("converged after {} iterations", it + 1);
            break;
        }
    }
    let tr: Vec<&Row> = train.iter().collect();
    let te: Vec<&Row> = test.iter().collect();
    let (ll, br, n) = eval(&tr, &c);
    println!("coef {:?}", c.iter().map(|x| (x * 1e4).round() / 1e4).collect::<Vec<_>>());
    println!("train: {n} games, {} turns, log loss {ll:.4}, Brier {br:.4}", train.len());
    if !te.is_empty() {
        let (ll, br, n) = eval(&te, &c);
        println!("holdout: {n} games, {} turns, log loss {ll:.4}, Brier {br:.4}", test.len());
    }
}

/// Solves h x = g (Gaussian elimination with partial pivoting).
fn solve(mut h: Vec<Vec<f64>>, mut g: Vec<f64>) -> Vec<f64> {
    let n = g.len();
    for i in 0..n {
        let p = (i..n).max_by(|&a, &b| h[a][i].abs().partial_cmp(&h[b][i].abs()).unwrap()).unwrap();
        h.swap(i, p);
        g.swap(i, p);
        for r in i + 1..n {
            let f = h[r][i] / h[i][i];
            for c in i..n {
                h[r][c] -= f * h[i][c];
            }
            g[r] -= f * g[i];
        }
    }
    let mut x = vec![0.0; n];
    for i in (0..n).rev() {
        x[i] = (g[i] - (i + 1..n).map(|c| h[i][c] * x[c]).sum::<f64>()) / h[i][i];
    }
    x
}
