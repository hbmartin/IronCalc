#![deny(missing_docs)]

//! Runtime hooks that make calculations reproducible: a pinned instant for
//! TODAY and NOW, and seeded RAND, RANDBETWEEN and RANDARRAY draws keyed by
//! cell. Neither is serialized; forks inherit both and loading resets both.

use crate::evaluation::CalculationTimeGuard;
use crate::expressions::types::CellReferenceIndex;
use crate::model::Model;

/// State of the seeded random draws. Plain data, so a model stays `Send + Sync`.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct RandomState {
    /// `None` keeps the platform generator.
    pub(crate) seed: Option<u64>,
    /// Outermost calculations since the seed was set.
    pub(crate) calculation: u64,
    /// Draws so far in the current formula or conditional-formatting rule.
    pub(crate) draws: u32,
}

impl RandomState {
    /// A rule starts a separate stream under its storage index. Changing
    /// priority changes when the rule runs without changing its draw keys.
    pub(crate) fn for_formatting_rule(self, sheet: u32, index: usize) -> Self {
        let domain = u64::from_le_bytes(*b"CF rule ");
        let seed = self.seed.map(|seed| {
            let sheet_seed = mix64(seed ^ domain ^ u64::from(sheet));
            mix64(sheet_seed ^ index as u64)
        });
        Self {
            seed,
            draws: 0,
            ..self
        }
    }
}

/// The splitmix64 increment, `2^64 / φ`.
const GOLDEN_GAMMA: u64 = 0x9E37_79B9_7F4A_7C15;

/// `2^-53`: maps the top 53 bits of a hash onto `[0, 1)`.
const UNIT: f64 = 1.0 / (1u64 << 53) as f64;

/// The splitmix64 finalizer, a bijection on `u64`.
fn mix64(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// One seeded draw in `[0, 1)`, a function of its key alone. Each word is
/// absorbed by a splitmix64 step, which is a bijection in the word, so two keys
/// that differ only in their last word never share a hash. Integer arithmetic
/// only: every target gives the same bits.
pub(crate) fn seeded_draw(seed: u64, calculation: u64, cell: CellReferenceIndex, draw: u32) -> f64 {
    let key = [
        seed,
        calculation,
        u64::from(cell.sheet),
        u64::from(cell.row as u32),
        u64::from(cell.column as u32),
        u64::from(draw),
    ];
    let hash = key.into_iter().fold(0, |state, word| {
        mix64((state ^ word).wrapping_add(GOLDEN_GAMMA))
    });
    (hash >> 11) as f64 * UNIT
}

impl Model<'_> {
    /// Pins the instant TODAY and NOW calculate with, in milliseconds since the
    /// Unix epoch, so calculations stop reading the wall clock. `None` restores
    /// the wall clock. The pin applies from the next calculation; formatting
    /// redraws keep the instant of the displayed results. Setting it
    /// invalidates nothing. Runtime only: forks inherit it, loading resets it,
    /// and it is never serialized.
    pub fn set_calculation_time(&mut self, ms: Option<i64>) {
        self.evaluation.pinned_time = ms;
    }

    /// The instant set by [`Model::set_calculation_time`], if any.
    pub fn get_calculation_time(&self) -> Option<i64> {
        self.evaluation.pinned_time
    }

    /// Seeds RAND, RANDBETWEEN and RANDARRAY. A seeded draw is a function of
    /// the seed, the number of calculations since seeding, the cell and the
    /// draw's position within that cell's formula, so it does not depend on
    /// evaluation order: full and incremental calculations, forks and fresh
    /// models given the same seed and edits agree. Iterative passes of one
    /// calculation repeat the same draws. Setting a seed, even the same one,
    /// restarts the calculation count; `None` restores the platform generator.
    /// Setting it invalidates nothing. Runtime only: forks inherit the seed and
    /// count, loading resets them, and they are never serialized.
    pub fn set_random_seed(&mut self, seed: Option<u64>) {
        self.evaluation.random = RandomState {
            seed,
            ..RandomState::default()
        };
    }

    /// The seed set by [`Model::set_random_seed`], if any.
    pub fn get_random_seed(&self) -> Option<u64> {
        self.evaluation.random.seed
    }

    /// Starts the calculation clock. The outermost calculation, the one that
    /// owns the clock, also takes the next calculation number for seeded draws,
    /// so a full fallback inside an incremental call does not take another.
    #[must_use = "bind the guard to keep the calculation timestamp active"]
    pub(crate) fn start_calculation(&mut self) -> Option<CalculationTimeGuard> {
        let clock = self.start_calculation_clock();
        if clock.is_some() {
            let random = &mut self.evaluation.random;
            random.calculation = random.calculation.wrapping_add(1);
            random.draws = 0;
        }
        clock
    }
}
