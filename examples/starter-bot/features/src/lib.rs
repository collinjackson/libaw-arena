//! The starter bot's features and model, shared by the bot (in WebAssembly) and the extractor
//! (which turns recorded games into training data), so both see a position the same way.
//!
//! Everything here reads only the arena's binary answers (docs/bot-abi.md): the legal list, the
//! units, buildings, game and terrain the seat can see. Each legal action becomes a row of
//! [`N_FEATURES`] numbers; the model gives each row a score, and the bot plays the best one.
//!
//! The features describe an action and the position; they don't say which action is good. The
//! model learns that from people's games.
#![no_std]
extern crate alloc;

use alloc::vec::Vec;

pub mod tables;
use tables::*;

// -- The arena's answers, read from bytes --------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub struct Legal {
    pub kind: u8,
    pub then: u8,
    pub unit_type: u8,
    pub path_len: u8,
    pub unit: u32,
    pub from: Option<(u8, u8)>,
    pub to: Option<(u8, u8)>,
    pub target: Option<(u8, u8)>,
}

#[derive(Clone, Copy, Debug)]
pub struct Unit {
    pub id: u32,
    pub owner: u32,
    pub unit_type: u8,
    pub x: u8,
    pub y: u8,
    pub hp: u8,
    pub ammo: u8,
    pub fuel: u8,
    pub flags: u8,
}

#[derive(Clone, Copy, Debug)]
pub struct Building {
    pub x: u8,
    pub y: u8,
    pub terrain: u16,
    pub owner: u32,
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}
fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}
fn records(b: &[u8], size: usize) -> impl Iterator<Item = &[u8]> {
    let n = if b.len() >= 4 { u32_at(b, 0) as usize } else { 0 };
    b.get(4..4 + n * size).unwrap_or(&[]).chunks_exact(size)
}
fn pos(x: u8, y: u8) -> Option<(u8, u8)> {
    (x != 255).then_some((x, y))
}

pub fn parse_legal(b: &[u8]) -> Vec<Legal> {
    records(b, 20).map(|r| Legal {
        kind: r[0], then: r[1], unit_type: r[2], path_len: r[3], unit: u32_at(r, 4),
        from: pos(r[8], r[9]), to: pos(r[10], r[11]), target: pos(r[12], r[13]),
    }).collect()
}

pub fn parse_units(b: &[u8]) -> Vec<Unit> {
    records(b, 16).map(|r| Unit {
        id: u32_at(r, 0), owner: u32_at(r, 4), unit_type: r[8], x: r[9], y: r[10], hp: r[11],
        ammo: r[12], fuel: r[13], flags: r[14],
    }).collect()
}

pub fn parse_buildings(b: &[u8]) -> Vec<Building> {
    records(b, 8).map(|r| Building { x: r[0], y: r[1], terrain: u16_at(r, 2), owner: u32_at(r, 4) }).collect()
}

// -- Features --------------------------------------------------------------------------------

/// Kind (4), then (13), unit type (25), power (2), terrain kind (8), building kind (10),
/// owner of the destination (3), 13 numbers about the move, 6 about the target and 11 about the
/// position.
pub const N_FEATURES: usize = 4 + 13 + UNIT_TYPES + 2 + TERRAIN_KINDS + BUILDING_KINDS + 3 + 13 + 6 + 11;

const KIND: usize = 0;
const THEN: usize = KIND + 4;
const UTYPE: usize = THEN + 13;
const POWER: usize = UTYPE + UNIT_TYPES;
const TKIND: usize = POWER + 2;
const BKIND: usize = TKIND + TERRAIN_KINDS;
const OWNER: usize = BKIND + BUILDING_KINDS;
const MOVE: usize = OWNER + 3;
const TARGET: usize = MOVE + 13;
const POSITION: usize = TARGET + 6;

fn terrain_info(id: u16) -> (u8, u8, u8) {
    TERRAIN.get(id as usize).copied().unwrap_or((0, 0, 0))
}

fn cost(t: u8) -> f32 {
    UNIT_COST.get(t as usize).copied().unwrap_or(0) as f32
}

fn dist(a: (u8, u8), b: (u8, u8)) -> i32 {
    (a.0 as i32 - b.0 as i32).abs() + (a.1 as i32 - b.1 as i32).abs()
}

/// One decision's position, as the seat sees it, ready to describe any of its legal actions.
pub struct Position {
    pub legal: Vec<Legal>,
    units: Vec<Unit>,
    width: usize,
    terrain: Vec<u16>,
    /// The unit standing on each tile (index into `units`), if any.
    at: Vec<Option<u16>>,
    /// Building owner by tile: 0 none or not a building.
    owner: Vec<u32>,
    enemies: Vec<(u8, u8)>,
    friends: Vec<(u8, u8)>,
    enemy_hqs: Vec<(u8, u8)>,
    /// Buildings that aren't the seat's (neutral or enemy).
    others: Vec<(u8, u8)>,
    me: u32,
    funds: f32,
    position: [f32; 11],
}

impl Position {
    /// From the raw answers to LEGAL, UNITS, BUILDINGS, GAME and TERRAIN.
    pub fn new(legal: &[u8], units: &[u8], buildings: &[u8], game: &[u8], terrain: &[u8]) -> Position {
        let legal = parse_legal(legal);
        let units = parse_units(units);
        let buildings = parse_buildings(buildings);
        let (width, height) = (u16_at(game, 0) as usize, u16_at(game, 2) as usize);
        let day = u32_at(game, 4);
        let me = u32_at(game, 8);
        let np = u32_at(game, 12) as usize;
        let (mut funds, mut enemy_funds, mut power_on) = (0f32, 0f32, 0f32);
        for r in game.get(16..16 + np * 16).unwrap_or(&[]).chunks_exact(16) {
            if u32_at(r, 0) == me {
                funds = u32_at(r, 4) as f32;
                power_on = (r[14] != 0) as u8 as f32;
            } else if r[13] == 0 {
                enemy_funds = enemy_funds.max(u32_at(r, 4) as f32);
            }
        }
        let mut terrain: Vec<u16> = terrain.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        terrain.resize(width * height, 0);
        let mut at = alloc::vec![None; width * height];
        let mut owner = alloc::vec![0u32; width * height];
        let (mut enemies, mut friends) = (Vec::new(), Vec::new());
        let (mut my_value, mut enemy_value) = (0f32, 0f32);
        for (i, u) in units.iter().enumerate() {
            if u.flags & 2 != 0 {
                continue; // carried
            }
            let t = u.y as usize * width + u.x as usize;
            if t < at.len() {
                at[t] = Some(i as u16);
            }
            let v = cost(u.unit_type) * u.hp as f32 / 10.0;
            if u.owner == me {
                friends.push((u.x, u.y));
                my_value += v;
            } else {
                enemies.push((u.x, u.y));
                enemy_value += v;
            }
        }
        let (mut enemy_hqs, mut others) = (Vec::new(), Vec::new());
        let (mut mine, mut theirs, mut neutral) = (0f32, 0f32, 0f32);
        for b in &buildings {
            let t = b.y as usize * width + b.x as usize;
            if t < owner.len() {
                owner[t] = b.owner;
                // A building's own terrain id: the terrain grid may show what's under it instead
                // (recorded games do), so the buildings list is the one to trust.
                terrain[t] = b.terrain;
            }
            if b.owner == me {
                mine += 1.0;
            } else {
                others.push((b.x, b.y));
                if b.owner == 0 {
                    neutral += 1.0;
                } else {
                    theirs += 1.0;
                    if terrain_info(b.terrain).2 == HQ {
                        enemy_hqs.push((b.x, b.y));
                    }
                }
            }
        }
        let position = [
            (day as f32 / 20.0).min(2.0),
            funds / 20000.0,
            enemy_funds / 20000.0,
            friends.len() as f32 / 20.0,
            enemies.len() as f32 / 20.0,
            my_value / 100000.0,
            enemy_value / 100000.0,
            mine / 20.0,
            theirs / 20.0,
            neutral / 20.0,
            power_on,
        ];
        Position { legal, units, width, terrain, at, owner, enemies, friends, enemy_hqs, others, me, funds, position }
    }

    fn tile(&self, p: (u8, u8)) -> usize {
        p.1 as usize * self.width + p.0 as usize
    }

    fn unit_at(&self, p: (u8, u8)) -> Option<&Unit> {
        self.at.get(self.tile(p)).copied().flatten().map(|i| &self.units[i as usize])
    }

    fn nearest(list: &[(u8, u8)], p: (u8, u8)) -> i32 {
        list.iter().map(|&q| dist(p, q)).min().unwrap_or(40).min(40)
    }

    /// Writes legal action `i`'s features into `out` (length [`N_FEATURES`]).
    pub fn features(&self, i: usize, out: &mut [f32]) {
        out.fill(0.0);
        let a = self.legal[i];
        out[KIND + (a.kind as usize).min(3)] = 1.0;
        out[POSITION..POSITION + 11].copy_from_slice(&self.position);
        match a.kind {
            1 | 2 => {
                if (a.unit_type as usize) < UNIT_TYPES {
                    out[UTYPE + a.unit_type as usize] = 1.0;
                }
            }
            3 => out[POWER + (a.unit_type as usize).clamp(1, 2) - 1] = 1.0,
            _ => return,
        }
        if a.kind == 1 {
            out[THEN + (a.then as usize).min(12)] = 1.0;
        }
        let Some(to) = a.to else { return };
        let from = a.from.unwrap_or(to);
        // Where it ends up.
        let (def, tkind, bkind) = terrain_info(self.terrain.get(self.tile(to)).copied().unwrap_or(0));
        if tkind > 0 {
            out[TKIND + tkind as usize - 1] = 1.0;
        }
        if bkind > 0 {
            out[BKIND + bkind as usize - 1] = 1.0;
            let o = self.owner.get(self.tile(to)).copied().unwrap_or(0);
            out[OWNER + if o == self.me { 0 } else if o == 0 { 1 } else { 2 }] = 1.0;
        }
        let m = &mut out[MOVE..MOVE + 13];
        m[0] = def as f32 / 4.0;
        m[1] = a.path_len as f32 / 8.0;
        m[2] = cost(a.unit_type) / 20000.0;
        if a.kind == 2 {
            m[3] = if self.funds > 0.0 { cost(a.unit_type) / self.funds } else { 1.0 };
        }
        let mover = if a.kind == 1 { self.unit_at(from) } else { None };
        if let Some(u) = mover {
            m[4] = u.hp as f32 / 10.0;
            m[5] = (u.ammo == 0) as u8 as f32;
            m[6] = (u.fuel < 20) as u8 as f32;
        }
        let (ne_to, ne_from) = (Self::nearest(&self.enemies, to), Self::nearest(&self.enemies, from));
        m[7] = ne_to as f32 / 20.0;
        m[8] = (ne_to - ne_from) as f32 / 10.0;
        let (hq_to, hq_from) = (Self::nearest(&self.enemy_hqs, to), Self::nearest(&self.enemy_hqs, from));
        m[9] = (hq_to - hq_from) as f32 / 10.0;
        let (pr_to, pr_from) = (Self::nearest(&self.others, to), Self::nearest(&self.others, from));
        m[10] = pr_to as f32 / 20.0;
        m[11] = (pr_to - pr_from) as f32 / 10.0;
        m[12] = self.enemies.iter().filter(|&&e| dist(e, to) <= 3).count() as f32 / 5.0
            - self.friends.iter().filter(|&&f| dist(f, to) <= 2).count() as f32 / 10.0;
        // What it aims at.
        if let (Some(t), Some(u)) = (a.target, mover) {
            if let Some(d) = self.unit_at(t).filter(|d| d.owner != self.me) {
                let g = &mut out[TARGET..TARGET + 6];
                let base = |x: u8, y: u8| BASE_DAMAGE.get(x as usize).and_then(|r| r.get(y as usize)).copied().unwrap_or(0) as f32;
                let (tdef, _, _) = terrain_info(self.terrain.get(self.tile(t)).copied().unwrap_or(0));
                g[0] = d.hp as f32 / 10.0;
                g[1] = cost(d.unit_type) / 20000.0;
                g[2] = base(u.unit_type, d.unit_type) / 100.0;
                g[3] = base(d.unit_type, u.unit_type) / 100.0;
                g[4] = tdef as f32 / 4.0;
                // Damage it would do, roughly, in funds.
                g[5] = (g[2] * u.hp as f32 / 10.0).min(d.hp as f32 / 10.0) * g[1];
            }
        }
    }
}

// -- The model -------------------------------------------------------------------------------

/// A small network: N_FEATURES inputs, one hidden layer with ReLU, one score out. The weights
/// file is little-endian: b"SBM1", inputs (u32), hidden (u32), then f32s: W1 (hidden x inputs,
/// row by row), b1 (hidden), w2 (hidden), b2.
pub struct Model {
    n_in: usize,
    n_hidden: usize,
    w: Vec<f32>,
}

impl Model {
    pub fn from_bytes(b: &[u8]) -> Option<Model> {
        if b.get(0..4)? != b"SBM1" {
            return None;
        }
        let (n_in, n_hidden) = (u32_at(b, 4) as usize, u32_at(b, 8) as usize);
        let n = n_hidden * n_in + 2 * n_hidden + 1;
        let w: Vec<f32> = b.get(12..12 + 4 * n)?.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        (n_in == N_FEATURES).then_some(Model { n_in, n_hidden, w })
    }

    pub fn score(&self, x: &[f32]) -> f32 {
        let (n, h) = (self.n_in, self.n_hidden);
        let (w1, rest) = self.w.split_at(h * n);
        let (b1, rest) = rest.split_at(h);
        let (w2, b2) = rest.split_at(h);
        let mut s = b2[0];
        for j in 0..h {
            let row = &w1[j * n..(j + 1) * n];
            let z = b1[j] + row.iter().zip(x).map(|(a, b)| a * b).sum::<f32>();
            if z > 0.0 {
                s += w2[j] * z;
            }
        }
        s
    }

    /// The index of the legal action with the best score (the first, on a tie).
    pub fn pick(&self, p: &Position) -> Option<usize> {
        let mut x = [0f32; N_FEATURES];
        let mut best: Option<(usize, f32)> = None;
        for i in 0..p.legal.len() {
            p.features(i, &mut x);
            let s = self.score(&x);
            if best.is_none_or(|(_, b)| s > b) {
                best = Some((i, s));
            }
        }
        best.map(|(i, _)| i)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The weights the bot builds in fit these features (retrain if the features change).
    #[test]
    fn weights_fit_features() {
        let m = Model::from_bytes(include_bytes!("../../model/weights.bin")).expect("model/weights.bin doesn't fit N_FEATURES");
        assert!(m.score(&[0.0; N_FEATURES]).is_finite());
    }

    /// A position with one unit that can wait or end the turn gets one row per legal action.
    #[test]
    fn features_of_a_small_position() {
        let mut legal = 2u32.to_le_bytes().to_vec();
        let mut mv = [0u8; 20];
        mv[0] = 1; // a move, then wait
        mv[2] = 11; // Infantry
        mv[3] = 2;
        mv[4] = 7; // unit id 7
        mv[8..14].copy_from_slice(&[0, 0, 1, 0, 255, 255]);
        legal.extend_from_slice(&mv);
        let mut end = [0u8; 20];
        end[8..14].fill(255);
        legal.extend_from_slice(&end);
        let mut units = 1u32.to_le_bytes().to_vec();
        units.extend_from_slice(&7u32.to_le_bytes());
        units.extend_from_slice(&101u32.to_le_bytes());
        units.extend_from_slice(&[11, 0, 0, 10, 0, 99, 0, 0]);
        let buildings = 0u32.to_le_bytes().to_vec();
        let mut game = Vec::new();
        for v in [2u16, 1] {
            game.extend_from_slice(&v.to_le_bytes());
        }
        for v in [1u32, 101, 1, 101, 1000, 0] {
            game.extend_from_slice(&v.to_le_bytes());
        }
        game.extend_from_slice(&[1, 0, 0, 0]);
        let terrain: Vec<u8> = [1u16, 1].iter().flat_map(|t| t.to_le_bytes()).collect();
        let p = Position::new(&legal, &units, &buildings, &game, &terrain);
        assert_eq!(p.legal.len(), 2);
        let mut x = [0f32; N_FEATURES];
        p.features(0, &mut x);
        assert_eq!(x[KIND + 1], 1.0);
        assert_eq!(x[UTYPE + 11], 1.0);
        assert_eq!(x[MOVE + 4], 1.0); // full HP
        p.features(1, &mut x);
        assert_eq!(x[KIND], 1.0);
    }
}
