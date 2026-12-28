//! The floor every other test stands on: fakes for the model, the network and
//! the clock.
//!
//! `SPEC.md` section 4 says a run is reproducible when the same event log
//! yields the same state twice, and section 12 says the offline gate runs with
//! no network and no model. Both claims are only worth something if a test
//! cannot reach a model, a socket or the host clock *by accident*. This crate
//! is where that is made true once, instead of being re-invented, differently
//! and worse, in every lane.
//!
//! # The four fakes
//!
//! - [`clock`]: [`clock::FakeClock`] is the only clock a test reads, and
//!   [`clock::NoClock`] makes the real one panic while it is armed.
//! - [`rng`]: [`rng::SeededRng`] is a `SplitMix64` generator with a pinned
//!   sequence, so a failing case reproduces from its seed on any machine.
//! - [`provider`]: [`provider::ScriptedProvider`] plays a transcript frame by
//!   frame, and [`provider::Quirk`] names every provider defect the adapters
//!   must survive.
//! - [`workspace`]: [`workspace::TempWorkspace`] is a throwaway tree under the
//!   marker directory with a fixture vault, repo and skills.
//!
//! Plus [`cassette`], a JSON-lines recording of HTTP that replays without a
//! socket, [`executable`], which installs a fixture a test will run,
//! [`fixtures`], fixed identifiers and timestamps so a golden file is the same
//! on every machine, and [`socket`], a socket fixture directory short enough
//! for the kernel's `SUN_LEN` whatever the caller's `TMPDIR` says.
//!
//! # The faults, and what they are worth
//!
//! [`faults`] is the catalogue of the eleven ways this harness is expected to
//! break, read from `fixtures/faults/`; [`faults_stream`], [`faults_disk`],
//! [`faults_git`], [`faults_kill`] and [`faults_index`] are the injectors. Seven
//! of the eleven are produced for real: a killed process is a real `SIGKILL`, a
//! full disk is the kernel's `ENOSPC` from `/dev/full`, a merge conflict is git's
//! own, a damaged index is a real flipped byte, and the addon trap is a real
//! `SIGTERM` handler. The other four are not, and [`faults`]'s module
//! documentation says which is which: provider-429, provider-500 and
//! truncated-stream are described values, and the watcher storm writes the burst
//! without attaching a watcher. The reason for the seven is the same as
//! everywhere else here - a fault the test cannot actually cause is a fault whose
//! recovery path was never walked - and the reason for naming the other four is
//! that a corpus which read as eleven real injections would be claiming three
//! recoveries it never walked.
//!
//! The determinism rule applies to them without exception: a test that kills a
//! child waits on a byte the child writes ([`faults::Child::wait_for_line`]),
//! never on a `sleep` and never on a hope. Where a race is the subject, the
//! barrier is the subject.
//!
//! # The three guards, and what they are worth
//!
//! [`guard::NoNetwork`], [`clock::NoClock`] and
//! [`provider::CountingProvider`] are tripwires: each one counts a forbidden
//! act through the sanctioned entry point and fails the test when the count is
//! not zero. A guard nobody has proved to catch anything is decoration, so
//! each of the three has a test that trips it and a control test showing the
//! entry point works when permitted (`tests/guards.rs`).
//!
//! Their limit is stated once, here, because a guard that overstates itself is
//! worse than no guard:
//!
//! - They are guardrails against accident, not containment. The actual boundary
//!   is Landlock in `automata-sandbox-exec` and the permission broker (`SPEC.md`
//!   section 4 and 13, `AGENTS.md`); this check catches accidents.
//! - Safe Rust cannot intercept a raw `std::net::TcpStream::connect` or a direct
//!   `std::time::SystemTime::now`, so a runtime guard cannot see either. The
//!   crate's own sources are checked instead, for the ordinary spellings:
//!   `tests/source_checks.rs` refuses the ordinary `std::net` spelling outside
//!   [`net`] and the required real-listener control in `tests/guards.rs`,
//!   allows one ordinary `TcpStream::connect` / `<TcpStream>::connect` site
//!   line (the policy-gated handle in `Net::with`), and refuses the platform
//!   clock outside [`clock`] and the two fixture-naming functions (`tempdir.rs`
//!   and `socket.rs`, `new` in each). That scanner tracks strings, block
//!   comments and doc-comment code fences, so a call hidden after `*/` or
//!   inside a `///` fence is still a call site. It covers the scanned files of
//!   this crate, not the rest of the tree: discipline made mechanical, not a
//!   sandbox.
//! - The check has accepted limits, listed with it in
//!   `tests/source_checks.rs`: a fully qualified
//!   `<std::net::TcpStream>::connect`, two connects on one line,
//!   `r#connect`/`r#TcpStream`, a `/** */` doc comment, a `#[doc]` attribute
//!   split by a comment or a newline, a spaced `std :: net`, and
//!   macro/`include!`/`#[path]` indirection. They are deliberate evasions, not
//!   accidents, and none is tested: a test that asserts a hole would guard the
//!   defect.
//! - The wall-clock property is proved twice. [`clock::NoClock`] is armed around
//!   the determinism run, so a `SystemClock` handed to the code under test
//!   panics; and the source check refuses `SystemTime` in every test file, so a
//!   host-clock read folded into the state reds the suite instead of passing on
//!   the timing of two runs (`tests/determinism.rs`).
//! - The provider quirks are pinned the same way: `Quirk::all()` is compared to
//!   a written-out golden label list, and the `exhibited_by` near-miss table is
//!   pinned exactly, one case per conjunct, in `tests/quirks.rs`; removing a
//!   variant or a conjunct reds.

pub mod cassette;
pub mod clock;
pub mod executable;
pub mod faults;
pub mod faults_disk;
pub mod faults_git;
pub mod faults_index;
pub mod faults_kill;
pub mod faults_stream;
pub mod fixtures;
pub mod guard;
pub mod hash;
pub mod net;
pub mod provider;
pub mod rng;
pub mod socket;
pub mod tempdir;
pub mod workspace;

pub use cassette::{Cassette, CassetteError, Record, RecordedRequest, RecordedResponse, Replay};
pub use clock::{Clock, FakeClock, Millis, NoClock, SystemClock};
pub use faults::{
    Child, ChildOutcome, Exclusive, Expected, Fault, FaultError, Fixture, LockError, Shared,
};
pub use faults_kill::{Journal, Recovery, Report, Role, Snapshot, SnapshotError, TurnRecord};
pub use faults_stream::{Decision, ProviderFault, Reply, RetryPolicy, Scripted, Truncated};
pub use guard::{GuardError, NoNetwork};
pub use net::{Net, NetError, Policy};
pub use provider::{
    Completion, CountingProvider, Frame, Provider, ProviderError, Quirk, Request, ScriptedProvider,
    Step, StopReason, Tokens, ToolCall, Turn,
};
pub use rng::SeededRng;
pub use socket::SocketDir;
pub use tempdir::TempDir;
pub use workspace::{TempWorkspace, WorkspaceError};
