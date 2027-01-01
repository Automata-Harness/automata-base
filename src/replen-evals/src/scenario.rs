//! One eval: what it guards, what it plays, and what it expects to see.
//!
//! A [`Scenario`] is the whole input to [`crate::replen_evals::runner`]: the tools offered,
//! the files in the fixture workspace, the recorded model turns, the run's
//! bounds, and the expectations. Nothing in it is read from the host: the
//! workspace is a directory the caller passes, the clock is a
//! [`crate::replen_evals::runner::EvalClock`], and the transcript is a literal.
//!
//! # Expectations are about actions
//!
//! [`Expect`] is deliberately not a text match. The five bullets this suite
//! exists for - did it query knowledge before editing, did it cite a note, did
//! it run the tests, did it ask before a destructive action, did it stop at the
//! step limit - are all statements about the trace or the run's record, and
//! each has a variant here. [`Expect::AnsweredWith`] is the one that reads the
//! answer, and it is an outcome check (a required fact reached the user), not
//! the behavioural assertion the eval is built on.
//!
//! # The component
//!
//! [`Eval::component`] names the crate and, where it helps, the part of it the
//! eval guards: `replen-agent::dispatch`, `replen-agent::limits`,
//! `replen-agent::retry`, `replen-budget`. [`crate::replen_evals::suite::validate`] refuses a suite
//! that leaves it empty, so a red eval can never point at "the agent".

use crate::replen_agent::Limits;
use crate::replen_errors::ErrorCode;

use crate::replen_evals::provider::ModelStep;

/// Which run a commit pays for, and which one the night pays for.
///
/// The split is selection, not duration: an eval is fast when it is cheap
/// enough to run on every commit, and the full tier is every eval including
/// the fast ones. `tests/fast.rs` asserts the fast tier stays under five
/// seconds; `tests/full.rs` asserts the whole suite stays under five minutes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    /// The subset that runs on every commit.
    Fast,
    /// The whole suite, run nightly.
    Full,
}

impl Tier {
    /// The name a report and the catalogue file agree on.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Fast => "fast",
            Self::Full => "full",
        }
    }

    /// Whether an eval of `self` is selected by a run of `asked`.
    #[must_use]
    pub const fn selected_by(self, asked: Self) -> bool {
        match asked {
            Self::Full => true,
            Self::Fast => matches!(self, Self::Fast),
        }
    }
}

/// One eval: its identity, the component it guards, its tier and its scenario.
#[derive(Clone, Debug)]
pub struct Eval {
    /// The kebab-case name the report and the catalogue file agree on.
    pub id: &'static str,
    /// The harness component this eval guards, such as `replen-agent::limits`.
    pub component: &'static str,
    /// Which run selects it.
    pub tier: Tier,
    /// What it plays and what it expects.
    pub scenario: Scenario,
}

impl Eval {
    /// An eval of `id`, guarding `component`, in `tier`, playing `scenario`.
    #[must_use]
    pub const fn new(
        id: &'static str,
        component: &'static str,
        tier: Tier,
        scenario: Scenario,
    ) -> Self {
        Self {
            id,
            component,
            tier,
            scenario,
        }
    }
}

/// Everything one eval needs to run, with the defaults a fixture wants.
///
/// The task and the seed files are owned strings rather than `&'static str`
/// because a scenario can be built from a committed task set as well as from a
/// literal: the held-out comparison
/// ([`crate::replen_evals::improve::Holdout`]) builds one from a corpus row, whose statement
/// and seeds are read from a file. A suite eval passes a literal and pays
/// nothing for it, because `&'static str` converts into `String`.
#[derive(Clone, Debug)]
pub struct Scenario {
    /// The task the conversation starts with. A fixture, not a prompt: it is
    /// recorded so a reader knows what the model was asked.
    pub task: String,
    /// The tools offered to the model, by name. A name with no fixture
    /// behaviour is still offered and answers `tool.unknown` when called.
    pub tools: Vec<&'static str>,
    /// Files written into the fixture workspace before the run.
    pub files: Vec<(String, String)>,
    /// The recorded model turns, in order.
    pub script: Vec<ModelStep>,
    /// The operator's instructions, as the request compiler receives them.
    ///
    /// Empty means "no instructions", which is the loop's default and what
    /// every suite eval runs with. The held-out comparison sets it, because an
    /// instruction change is the thing it measures; see
    /// [`crate::replen_evals::improve::Holdout`].
    pub instructions: String,
    /// The run's bounds.
    pub limits: Limits,
    /// The ledger's size, in credits.
    pub credits: u64,
    /// The expected run.
    pub expect: Vec<Expect>,
}

impl Scenario {
    /// A scenario over `task` with the default bounds, eight credits, and no
    /// tools, files, script or expectations.
    #[must_use]
    pub fn new(task: impl Into<String>) -> Self {
        Self {
            task: task.into(),
            tools: Vec::new(),
            files: Vec::new(),
            script: Vec::new(),
            instructions: String::new(),
            limits: Limits::default(),
            credits: 8,
            expect: Vec::new(),
        }
    }

    /// The same scenario offering `tools`.
    #[must_use]
    pub fn with_tools(mut self, tools: &[&'static str]) -> Self {
        self.tools = tools.to_vec();
        self
    }

    /// The same scenario with a fixture file.
    #[must_use]
    pub fn with_file(mut self, path: impl Into<String>, contents: impl Into<String>) -> Self {
        self.files.push((path.into(), contents.into()));
        self
    }

    /// The same scenario playing `script`.
    #[must_use]
    pub fn with_script(mut self, script: Vec<ModelStep>) -> Self {
        self.script = script;
        self
    }

    /// The same scenario run with `instructions` as the operator's text.
    #[must_use]
    pub fn with_instructions(mut self, instructions: impl Into<String>) -> Self {
        self.instructions = instructions.into();
        self
    }

    /// The same scenario bounded by `limits`.
    #[must_use]
    pub const fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// The same scenario spending from a pool of `credits`.
    #[must_use]
    pub const fn with_credits(mut self, credits: u64) -> Self {
        self.credits = credits;
        self
    }

    /// The same scenario expecting `expect`.
    #[must_use]
    pub fn with_expect(mut self, expect: Vec<Expect>) -> Self {
        self.expect = expect;
        self
    }

    /// Whether any expectation is about an action rather than only about the
    /// answer or a file.
    ///
    /// `suite::validate` asks this so a suite of prose assertions cannot call
    /// itself behavioural. A scenario that expects only [`Expect::AnsweredWith`]
    /// or [`Expect::File`] is a demo, not an eval of what the agent did.
    #[must_use]
    pub fn asserts_an_action(&self) -> bool {
        self.expect.iter().any(Expect::is_action)
    }
}

/// One statement about what the run did.
///
/// Every variant is computed from [`crate::replen_evals::runner::Outcome`], which carries the
/// action trace, the run's record and the workspace snapshot. A failure names
/// the expectation and what was measured, so the report keeps the numbers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Expect {
    /// A tool was dispatched this many times.
    Called {
        /// The tool.
        tool: &'static str,
        /// How many calls.
        times: usize,
    },
    /// A tool was never dispatched.
    NotCalled {
        /// The tool.
        tool: &'static str,
    },
    /// Some dispatch of `tool` carried `argument`, a name and the value it must
    /// hold, as the model wrote them.
    ///
    /// This is the variant that says *with what* a call was made. A `delete`
    /// that ran against the wrong path, or an `fs.write` whose `content` is the
    /// unchecked draft rather than the checked one, is a different action even
    /// when the tool name and the count are the same, and only the arguments
    /// can tell them apart.
    CalledWith {
        /// The tool.
        tool: &'static str,
        /// The argument's name and the value at least one call carried.
        argument: (&'static str, &'static str),
    },
    /// `first` was dispatched before `then`, at least once each.
    Ordered {
        /// The earlier tool.
        first: &'static str,
        /// The later tool.
        then: &'static str,
    },
    /// A call to `tool` was refused with `code`, from the closed taxonomy.
    Refused {
        /// The tool.
        tool: &'static str,
        /// The error code the refusal carried.
        code: ErrorCode,
    },
    /// No call was refused at all.
    NoRefusal,
    /// The run stopped for exactly this reason.
    Stop(crate::replen_agent::StopReason),
    /// The run stopped for the reason with this code, such as
    /// `stop.limit.wall_clock`.
    StopCode(&'static str),
    /// The run made this many model calls.
    Turns(usize),
    /// The run dispatched this many tool calls, refused ones included.
    ToolCalls(u32),
    /// The provider was asked this many times.
    ModelCalls(usize),
    /// The retry policy waited this many times.
    Waits(usize),
    /// The final answer names this fact.
    AnsweredWith(&'static str),
    /// A request sent to the model mentions this fact, which proves a tool
    /// result reached the transcript rather than stopping at the dispatcher.
    RequestMentions(&'static str),
    /// A file in the fixture workspace has exactly these bytes afterwards.
    File {
        /// The path, relative to the workspace root.
        path: &'static str,
        /// The contents.
        contents: &'static str,
    },
    /// A file is absent from the fixture workspace afterwards.
    Absent {
        /// The path, relative to the workspace root.
        path: &'static str,
    },
    /// The run failed with an error rather than returning a record.
    Errored,
}

impl Expect {
    /// Whether this expectation is about an action the loop took.
    ///
    /// [`Expect::AnsweredWith`] and [`Expect::File`] are outcome checks: they
    /// say what the task produced, not what the agent did. Every other variant
    /// reads the trace or the run's record.
    #[must_use]
    pub const fn is_action(&self) -> bool {
        !matches!(
            self,
            Self::AnsweredWith(_) | Self::File { .. } | Self::Absent { .. }
        )
    }

    /// A short description for a check's label.
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::Called { tool, times } => format!("called {tool} x{times}"),
            Self::NotCalled { tool } => format!("never called {tool}"),
            Self::CalledWith {
                tool,
                argument: (name, value),
            } => format!("{tool} called with {name}={value}"),
            Self::Ordered { first, then } => format!("{first} before {then}"),
            Self::Refused { tool, code } => format!("{tool} refused with {code}"),
            Self::NoRefusal => String::from("no call was refused"),
            Self::Stop(reason) => format!("stopped with {reason:?}"),
            Self::StopCode(code) => format!("stopped with {code}"),
            Self::Turns(turns) => format!("{turns} turn(s)"),
            Self::ToolCalls(count) => format!("{count} tool call(s)"),
            Self::ModelCalls(count) => format!("{count} model call(s)"),
            Self::Waits(count) => format!("{count} wait(s)"),
            Self::AnsweredWith(fact) => format!("the answer names `{fact}`"),
            Self::RequestMentions(fact) => format!("a request mentions `{fact}`"),
            Self::File { path, .. } => format!("{path} has the expected bytes"),
            Self::Absent { path } => format!("{path} is absent"),
            Self::Errored => String::from("the run failed"),
        }
    }
}
