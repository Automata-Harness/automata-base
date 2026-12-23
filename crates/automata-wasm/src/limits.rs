//! The four budgets every addon run carries.
//!
//! The defaults are deliberately small enough to be a ceiling an addon author
//! notices in development and large enough that an ordinary addon never hits
//! one. A limit is configuration, not a suggestion: `Limits` is read once when
//! the host is built and copied into every run, so a caller cannot change it
//! halfway through a component.

use core::fmt;
use std::time::Duration;

/// Which budget stopped a run.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum LimitKind {
    /// The component consumed its fuel.
    Fuel,
    /// The component asked for more linear memory than the store allows.
    Memory,
    /// The component ran past its epoch deadline.
    WallClock,
    /// The component wrote more bytes than the host accepts.
    OutputSize,
}

impl LimitKind {
    /// Every limit, in declaration order.
    pub const ALL: &'static [Self] = &[Self::Fuel, Self::Memory, Self::WallClock, Self::OutputSize];

    /// The tag the WIT `limit-kind` enum spells, and the word a report uses.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Fuel => "fuel",
            Self::Memory => "memory",
            Self::WallClock => "wall-clock",
            Self::OutputSize => "output-size",
        }
    }
}

impl fmt::Display for LimitKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.tag())
    }
}

/// The budgets one addon run must stay inside.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Limits {
    fuel: u64,
    memory: usize,
    wall_clock: Duration,
    output: usize,
}

impl Limits {
    /// The default budget: ten million fuel units, 64 MiB of linear memory, five
    /// seconds of wall clock and 64 KiB of output.
    ///
    /// Ten million fuel units is enough for a component that parses a document
    /// and not enough for a loop; 64 MiB is larger than a normal addon's heap
    /// and smaller than the daemon's address space; five seconds is longer than
    /// a render hook and shorter than a user's patience; 64 KiB is a full
    /// markdown block and not a file.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            fuel: 10_000_000,
            memory: 64 * 1024 * 1024,
            wall_clock: Duration::from_secs(5),
            output: 64 * 1024,
        }
    }

    /// The same limits with another fuel budget.
    #[must_use]
    pub const fn with_fuel(mut self, fuel: u64) -> Self {
        self.fuel = fuel;
        self
    }

    /// The same limits with another linear-memory ceiling, in bytes.
    #[must_use]
    pub const fn with_memory(mut self, memory: usize) -> Self {
        self.memory = memory;
        self
    }

    /// The same limits with another wall-clock deadline. [`Duration::ZERO`]
    /// means the first epoch check traps, which is how the test drives the
    /// deadline deterministically.
    #[must_use]
    pub const fn with_wall_clock(mut self, wall_clock: Duration) -> Self {
        self.wall_clock = wall_clock;
        self
    }

    /// The same limits with another output budget, in bytes.
    #[must_use]
    pub const fn with_output(mut self, output: usize) -> Self {
        self.output = output;
        self
    }

    /// The fuel budget.
    #[must_use]
    pub const fn fuel(self) -> u64 {
        self.fuel
    }

    /// The linear-memory ceiling, in bytes.
    #[must_use]
    pub const fn memory(self) -> usize {
        self.memory
    }

    /// The wall-clock deadline.
    #[must_use]
    pub const fn wall_clock(self) -> Duration {
        self.wall_clock
    }

    /// The output budget, in bytes.
    #[must_use]
    pub const fn output(self) -> usize {
        self.output
    }

    /// The watchdog tick, and therefore the unit of the epoch deadline.
    ///
    /// Ten milliseconds is short enough that a five-second deadline is accurate
    /// to a percent and long enough that a host running a thousand addons does
    /// not wake a thousand threads every millisecond.
    #[must_use]
    pub(crate) const fn tick() -> Duration {
        Duration::from_millis(10)
    }

    /// How many watchdog ticks the deadline is worth, or zero when no time is
    /// allowed at all.
    #[must_use]
    pub(crate) fn epoch_deadline(self) -> u64 {
        let millis = self.wall_clock.as_millis();
        if millis == 0 {
            return 0;
        }
        let tick = Self::tick().as_millis();
        let ticks = millis.div_ceil(tick);
        u64::try_from(ticks).unwrap_or(u64::MAX).max(1)
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::new()
    }
}
