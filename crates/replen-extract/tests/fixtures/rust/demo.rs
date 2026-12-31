//! Fixture: a small Rust module for the extractor's golden outline.

use std::collections::HashMap;
use std::fmt::{self, Display};

/// A counter that counts.
pub struct Counter {
    /// How many.
    pub total: u64,
    step: u64,
}

/// The step a counter starts with.
pub const DEFAULT_STEP: u64 = 1;

static NAME: &str = "counter";

impl Counter {
    /// A counter that has counted nothing.
    pub fn new() -> Self {
        Counter {
            total: 0,
            step: DEFAULT_STEP,
        }
    }

    fn bump(&mut self) {
        self.total += self.step;
    }
}

impl Display for Counter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", NAME)
    }
}

/// Adds two numbers.
pub fn add(left: u64, right: u64) -> u64 {
    left + right
}

mod inner {
    pub fn helper() -> u64 {
        1
    }
}

/// How fast a counter moves.
pub enum Mode {
    Fast,
    Slow,
}

pub trait Bump {
    fn bump(&mut self);
}

pub type Index = HashMap<String, u64>;

macro_rules! twice {
    ($x:expr) => {
        $x + $x
    };
}

fn main() {
    let mut counter = Counter::new();
    counter.bump();
    let total = add(counter.total, inner::helper());
    println!("{total}");
}
