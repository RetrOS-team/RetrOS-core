//! Per-app random number generation (plans.md §3.4).
//!
//! Each app owns its own generator, so one app drawing numbers can never perturb another
//! app's sequence. That matters for anything that seeds deliberately to get reproducible
//! behaviour — a screensaver, a game, a test app.

use rand::rngs::SmallRng;
use rand::{RngExt, SeedableRng};

#[derive(Debug)]
pub struct AppRandom {
    rng: SmallRng,
}

impl AppRandom {
    /// Seeded from the OS entropy pool, so apps that never call `rand_seed` still differ
    /// run to run.
    pub fn new() -> Self {
        Self { rng: SmallRng::from_rng(&mut rand::rng()) }
    }

    pub fn from_seed(seed: u64) -> Self {
        Self { rng: SmallRng::seed_from_u64(seed) }
    }

    pub fn reseed(&mut self, seed: u64) {
        self.rng = SmallRng::seed_from_u64(seed);
    }

    /// Inclusive on both ends. A reversed range is tolerated rather than fatal: an app
    /// passing `(10, 0)` gets `0..=10`, not a crashed interpreter.
    pub fn int(&mut self, min: i64, max: i64) -> i64 {
        let (lo, hi) = if min <= max { (min, max) } else { (max, min) };
        if lo == hi {
            return lo;
        }
        self.rng.random_range(lo..=hi)
    }

    /// Uniform in `[0.0, 1.0)`.
    pub fn float(&mut self) -> f64 {
        self.rng.random::<f64>()
    }
}

impl Default for AppRandom {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_seed_gives_the_same_sequence() {
        let mut a = AppRandom::from_seed(42);
        let mut b = AppRandom::from_seed(42);
        for _ in 0..32 {
            assert_eq!(a.int(0, 1_000_000), b.int(0, 1_000_000));
            assert_eq!(a.float(), b.float());
        }
    }

    #[test]
    fn reseeding_restarts_the_sequence() {
        let mut r = AppRandom::from_seed(7);
        let first: Vec<i64> = (0..5).map(|_| r.int(0, 999)).collect();
        r.reseed(7);
        let again: Vec<i64> = (0..5).map(|_| r.int(0, 999)).collect();
        assert_eq!(first, again);
    }

    #[test]
    fn int_stays_within_inclusive_bounds() {
        let mut r = AppRandom::from_seed(1);
        for _ in 0..500 {
            let v = r.int(-5, 5);
            assert!((-5..=5).contains(&v));
        }
    }

    #[test]
    fn reversed_and_degenerate_ranges_do_not_panic() {
        let mut r = AppRandom::from_seed(1);
        assert_eq!(r.int(3, 3), 3);
        for _ in 0..50 {
            assert!((0..=10).contains(&r.int(10, 0)));
        }
    }

    #[test]
    fn float_is_in_the_unit_interval() {
        let mut r = AppRandom::from_seed(9);
        for _ in 0..500 {
            let f = r.float();
            assert!((0.0..1.0).contains(&f));
        }
    }
}
