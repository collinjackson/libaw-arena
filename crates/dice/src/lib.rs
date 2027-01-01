//! The dice of a game whose record says `"luck": "chacha20"` (docs/observations.md, "The dice"), and how its seed is drawn.
#![no_std]
extern crate alloc;
use alloc::{format, string::String};
use rand_chacha::ChaCha20Rng;
use rand_core::{RngCore, SeedableRng};
use sha2::{Digest, Sha256};

/// What a record calls these dice.
pub const LUCK: &str = "chacha20";

/// ChaCha20's key stream under the game's 32-byte seed (nonce 0), read as little-endian 32-bit words.
#[derive(Clone, Debug)]
pub struct Dice(ChaCha20Rng);

impl Dice {
    pub fn new(seed: [u8; 32]) -> Dice {
        Dice(ChaCha20Rng::from_seed(seed))
    }
    /// From `seed`'s 64 lowercase hex digits.
    pub fn from_hex(seed: &str) -> Option<Dice> {
        unhex(seed).map(Dice::new)
    }
    /// The dice after `words` words, as `words()` gives them.
    pub fn at(seed: [u8; 32], words: u64) -> Dice {
        let mut d = Dice::new(seed);
        d.0.set_word_pos(words.into());
        d
    }
    /// How many words have been read.
    pub fn words(&self) -> u64 {
        self.0.get_word_pos() as u64
    }
    pub fn seed(&self) -> [u8; 32] {
        self.0.get_seed()
    }
    /// A roll in `lo..=hi`, each value as likely as the next: words past the last whole multiple of the range are skipped.
    /// A range of one value reads nothing.
    pub fn roll(&mut self, lo: i32, hi: i32) -> i32 {
        if hi <= lo {
            return lo;
        }
        let n = (hi as i64 - lo as i64 + 1) as u64;
        let whole = (1u64 << 32) / n * n;
        loop {
            let x = self.0.next_u32() as u64;
            if x < whole {
                return (lo as i64 + (x % n) as i64) as i32;
            }
        }
    }
}

/// 32 bytes from 64 lowercase hex digits.
pub fn unhex(s: &str) -> Option<[u8; 32]> {
    let b = s.as_bytes();
    if b.len() != 64 {
        return None;
    }
    let digit = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    };
    let mut out = [0; 32];
    for (o, p) in out.iter_mut().zip(b.chunks(2)) {
        *o = digit(p[0])? << 4 | digit(p[1])?;
    }
    Some(out)
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// What is published before the game: SHA-256 of the secret's 32 bytes.
pub fn commitment(secret: [u8; 32]) -> String {
    hex(&Sha256::digest(secret))
}

/// A drawn game's seed: SHA-256 of `libaw-arena/draw/SECRET/RANDOMNESS/NAME`, SECRET and RANDOMNESS (a drand round's) in lowercase hex.
pub fn drawn(secret: [u8; 32], randomness: [u8; 32], name: &str) -> [u8; 32] {
    Sha256::digest(format!("libaw-arena/draw/{}/{}/{name}", hex(&secret), hex(&randomness))).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 8439, A.1, test vectors 1 and 2: the key stream under a zero key and nonce, blocks 0 and 1.
    #[test]
    fn the_stream_is_chacha20s() {
        let mut d = Dice::new([0; 32]);
        let mut block = [0u8; 128];
        d.0.fill_bytes(&mut block);
        assert_eq!(hex(&block), "76b8e0ada0f13d90405d6ae55386bd28bdd219b8a08ded1aa836efcc8b770dc7da41597c5157488d7724e03fb8d84a376a43b8f41518a11cc387b669b2ee6586\
                                 9f07e7be5551387a98ba977c732d080dcb0f29a048e3656912c6533e32ee7aed29b721769ce64e43d57133b074d839d531ed1f28510afb45ace10a1f4b794d6f");
    }

    #[test]
    fn rolls_are_fixed_for_good() {
        let mut d = Dice::from_hex("000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f").unwrap();
        let rolls: alloc::vec::Vec<i32> = (0..24).map(|_| d.roll(0, 9)).collect();
        assert_eq!((rolls, d.words()), (ROLLS.into(), 24));
        // The same, worked out by hand from the stream.
        let mut stream = Dice::new(d.seed());
        for r in ROLLS {
            assert_eq!(r, (stream.0.next_u32() % 10) as i32);
        }
    }
    const ROLLS: [i32; 24] = [3, 5, 7, 6, 8, 0, 8, 2, 3, 4, 1, 0, 9, 7, 6, 0, 8, 3, 5, 9, 8, 1, 4, 4];

    #[test]
    fn a_position_picks_up_where_it_was() {
        let mut d = Dice::new([7; 32]);
        for i in 0..40 {
            let mut e = Dice::at(d.seed(), d.words());
            assert_eq!(d.roll(-i, 9), e.roll(-i, 9));
            assert_eq!(d.words(), e.words());
        }
        // Across the generator's buffer, and where the block counter passes 32 bits.
        for from in [0, (1 << 36) - 100] {
            let mut d = Dice::at([7; 32], from);
            for i in 0..3000 {
                if i % 7 == 0 {
                    d = Dice::at(d.seed(), d.words());
                }
                let mut e = Dice::at([7; 32], from + i);
                assert_eq!((d.roll(0, 15), d.words()), (e.roll(0, 15), from + i + 1));
            }
        }
        let n = d.words();
        assert_eq!((d.roll(3, 3), d.roll(0, 0), d.words()), (3, 0, n));
    }

    #[test]
    fn no_value_is_favored() {
        // Three quarters of all words: `mod` alone would give the first third of this range half the time.
        let (lo, hi) = (i32::MIN, (1 << 30) - 1);
        let mut d = Dice::new([1; 32]);
        let low = (0..30_000).filter(|_| (d.roll(lo, hi) as i64 - lo as i64) < 1 << 30).count();
        assert!((9_500..10_500).contains(&low), "{low}");
        assert!(d.words() > 30_000);
        let mut d = Dice::new([2; 32]);
        let mut seen = [0; 10];
        (0..100_000).for_each(|_| seen[d.roll(0, 9) as usize] += 1);
        assert!(seen.iter().all(|n| (9_600..10_400).contains(n)), "{seen:?}");
    }

    #[test]
    fn hex_is_strict() {
        assert!(unhex(&"ab".repeat(32)).is_some());
        for bad in ["", "ab", &"AB".repeat(32), &"zz".repeat(32), &"ab".repeat(33)] {
            assert!(unhex(bad).is_none());
        }
    }

    #[test]
    fn a_draw() {
        assert_eq!(commitment([0; 32]), "66687aadf862bd776c8fc18b8e9f8e20089714856ee233b3902a591d0d5f2925");
        assert_eq!(hex(&drawn([0; 32], [1; 32], "league/51")), DRAWN);
        assert_ne!(drawn([0; 32], [1; 32], "league/51"), drawn([0; 32], [1; 32], "league/52"));
        assert_ne!(drawn([0; 32], [1; 32], "league/51"), drawn([3; 32], [1; 32], "league/51"));
    }
    const DRAWN: &str = "b214f6f4ebad6720710f8bef745ba2a233873c14ab67acb763a3bd1a13b9aadf";
}
