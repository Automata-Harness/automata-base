//! The runner: one engine, one store per run, one linker with `host.wit` and
//! nothing else.
//!
//! The engine is built once. Every run gets a fresh [`Store`],
//! a fresh `HostState` and a fresh grant, so one component cannot leave a
//! capability behind for the next and a trap cannot poison the engine. The
//! linker is rebuilt per run because its imports carry the store's data type;
//! it is the same closed interface every time.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::Read as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use crate::replen_addons::{AddonName, State};
use wasmtime::component::{Component, HasSelf, Linker};
use wasmtime::{Config, Engine, Store, StoreLimits, StoreLimitsBuilder, Trap};

use crate::replen_wasm::error::WasmError;
use crate::replen_wasm::grant::{Grant, HostCapability};
use crate::replen_wasm::limits::{LimitKind, Limits};
use crate::replen_wasm::run::{
    EventRecord, Failure, FailureKind, LogLevel, LogRecord, Refusal, RunReport, RunResult,
    RunStatus, ToolCallRecord,
};
use crate::replen_wasm::tool::ToolHost;

/// The tool world: one `Host` trait for the imports and one typed export for
/// `run`. Every addon world imports the same `replen:addon/host` interface, so the
/// linker generated here is the one every kind is instantiated through.
mod bindings {
    wasmtime::component::bindgen!({
        path: "src/replen-wasm/wit",
        world: "tool-addon",
    });
}

// The other three worlds export their own interface. Each bindgen expansion
// also generates an import trait, which only the tool world uses; the exports
// are the part these modules are for.
mod command_world {
    wasmtime::component::bindgen!({
        path: "src/replen-wasm/wit",
        world: "command-addon",
    });
}

mod render_world {
    wasmtime::component::bindgen!({
        path: "src/replen-wasm/wit",
        world: "render-addon",
    });
}

mod event_world {
    wasmtime::component::bindgen!({
        path: "src/replen-wasm/wit",
        world: "event-addon",
    });
}

use bindings::replen::addon::host as api;

/// What one run asks the component to do, and with which arguments.
///
/// The world is chosen here rather than by inspecting the component: an addon
/// manifest says which kind it is, and a component whose export does not match
/// the kind is refused at instantiation instead of guessed at.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum AddonCall {
    /// A tool handler: the model's arguments as one string.
    Tool {
        /// The arguments, exactly as the model supplied them.
        arguments: String,
    },
    /// A slash-command handler: the words the user typed after the name.
    Command {
        /// The words, without the command name.
        arguments: Vec<String>,
    },
    /// A render hook: the block the client asked the addon to render.
    Render {
        /// The block's content.
        block: String,
    },
    /// An event reaction: one session event.
    Event {
        /// The event name.
        name: String,
        /// The event payload.
        payload: String,
    },
}

/// The one import this host provides. A component that imports anything else -
/// WASI, a second WIT package, a future host interface - is refused before it
/// is instantiated. Kept in step with `wit/host.wit`'s package and interface
/// names; a version bump there is a change here and to the fixtures.
const HOST_INTERFACE: &str = "replen:addon/host@1.0.0";

/// The catalogue's code for a path that does not exist.
///
/// `docs/errors.md` is the closed set; the host's read names a row rather than
/// inventing a spelling. `path.not_found` is the missing-file row and
/// `path.invalid` the "refuse the request, do not normalise it silently" row.
const READ_NOT_FOUND: &str = "path.not_found";

/// The catalogue's code for a path that cannot be read as requested.
const READ_INVALID: &str = "path.invalid";

/// `O_NOFOLLOW` on Linux: refuse a symlink at the last component.
///
/// `std` has no spelling for it without a libc crate, and this crate's manifest
/// is census-owned with none, so the Linux value is named here with the two
/// other flags the read needs. The crate is Linux-only, like the rest of the
/// harness, and `crates/replen-store/src/verified.rs` names the same three values
/// for the same reason.
const O_NOFOLLOW: i32 = 0o400_000;

/// `O_CLOEXEC`: the descriptor does not follow this process into a child.
const O_CLOEXEC: i32 = 0o2_000_000;

/// `O_NONBLOCK`: a FIFO opened for a read does not wait for a writer.
const O_NONBLOCK: i32 = 0o4_000;

/// One component run's state: the grant, the counters, the records and the
/// tool table the host functions see.
struct HostState {
    addon: AddonName,
    session: String,
    workspace: PathBuf,
    grant: Grant,
    limits: Limits,
    output_used: usize,
    limit_hit: Option<Refusal>,
    kv: BTreeMap<String, String>,
    logs: Vec<LogRecord>,
    events: Vec<EventRecord>,
    blocks: Vec<String>,
    tool_calls: Vec<ToolCallRecord>,
    refusals: Vec<Refusal>,
    tools: Box<dyn ToolHost>,
    store_limits: StoreLimits,
}

impl HostState {
    fn new(
        addon: AddonName,
        session: String,
        workspace: PathBuf,
        grant: Grant,
        limits: Limits,
        tools: Box<dyn ToolHost>,
    ) -> Self {
        let store_limits = StoreLimitsBuilder::new()
            .memory_size(limits.memory())
            .build();
        Self {
            addon,
            session,
            workspace,
            grant,
            limits,
            output_used: 0,
            limit_hit: None,
            kv: BTreeMap::new(),
            logs: Vec::new(),
            events: Vec::new(),
            blocks: Vec::new(),
            tool_calls: Vec::new(),
            refusals: Vec::new(),
            tools,
            store_limits,
        }
    }

    /// Count `bytes` against the output budget, refusing with the typed limit
    /// when it would cross it.
    fn spend(&mut self, bytes: usize, what: &str) -> Result<(), Refusal> {
        let used = self.output_used.saturating_add(bytes);
        if used > self.limits.output() {
            return Err(self.output_limit(format!(
                "{what} needs {used} bytes and the output budget is {}",
                self.limits.output()
            )));
        }
        self.output_used = used;
        Ok(())
    }

    /// The typed output-limit refusal, recorded as the one that stops the run.
    fn output_limit(&mut self, detail: String) -> Refusal {
        let refusal = Refusal::limit(LimitKind::OutputSize, detail);
        if self.limit_hit.is_none() {
            self.limit_hit = Some(refusal.clone());
        }
        self.refuse(refusal)
    }

    fn refuse(&mut self, refusal: Refusal) -> Refusal {
        self.refusals.push(refusal.clone());
        refusal
    }

    fn require(&mut self, capability: HostCapability) -> Result<(), Refusal> {
        if self.grant.allows(capability) {
            return Ok(());
        }
        Err(self.refuse(Refusal::denied(self.addon.as_str(), capability.tag())))
    }

    fn host_log(&mut self, level: LogLevel, message: String) -> Result<(), Refusal> {
        self.spend(message.len(), "log")?;
        self.logs.push(LogRecord { level, message });
        Ok(())
    }

    fn host_kv_get(&self, key: &str) -> Option<String> {
        self.kv.get(key).cloned()
    }

    fn host_kv_set(&mut self, key: String, value: String) -> Result<(), Refusal> {
        self.spend(key.len().saturating_add(value.len()), "kv-set")?;
        self.kv.insert(key, value);
        Ok(())
    }

    fn host_emit_event(&mut self, name: String, payload: String) -> Result<(), Refusal> {
        self.require(HostCapability::EmitEvent)?;
        self.spend(name.len().saturating_add(payload.len()), "emit-event")?;
        self.events.push(EventRecord { name, payload });
        Ok(())
    }

    fn host_call_tool(&mut self, tool: String, arguments: String) -> Result<String, Refusal> {
        if !self.grant.allows_tool(&tool) {
            return Err(self.refuse(Refusal::denied(
                self.addon.as_str(),
                HostCapability::CallTool.tag(),
            )));
        }
        self.spend(arguments.len(), "call-tool arguments")?;
        let result = self.tools.call(&tool, &arguments);
        self.tool_calls.push(ToolCallRecord {
            tool,
            arguments,
            result: result.clone(),
        });
        match result {
            Ok(answer) => {
                self.spend(answer.len(), "call-tool result")?;
                Ok(answer)
            }
            Err(failure) => Err(self.refuse(Refusal::failed(failure.code, failure.message))),
        }
    }

    fn host_read_file(&mut self, path: &str) -> Result<String, Refusal> {
        self.require(HostCapability::ReadFile)?;
        let candidate = if Path::new(path).is_absolute() {
            PathBuf::from(path)
        } else {
            self.workspace.join(path)
        };
        let resolved = std::fs::canonicalize(&candidate).map_err(|source| {
            let code = if source.kind() == std::io::ErrorKind::NotFound {
                READ_NOT_FOUND
            } else {
                READ_INVALID
            };
            self.refuse(Refusal::failed(
                code,
                format!("`{path}` cannot be resolved: {source}"),
            ))
        })?;
        if !self.grant.allows_resolved(&resolved) {
            return Err(self.refuse(Refusal::denied(
                self.addon.as_str(),
                HostCapability::ReadFile.tag(),
            )));
        }
        self.read_resolved(path, &resolved)
    }

    /// Read `resolved`, which [`Self::host_read_file`] resolved and the grant
    /// checked, and spend it against the output budget.
    ///
    /// The open refuses a symlink at the last component (`O_NOFOLLOW`) and a
    /// non-regular file, so a link swapped in after the resolution cannot reach
    /// its target and a FIFO substituted for the file cannot block. The read is
    /// bounded by what is left of the budget, so a file that grows after it was
    /// measured is refused instead of allocated.
    fn read_resolved(&mut self, path: &str, resolved: &Path) -> Result<String, Refusal> {
        let (file, length) = match open_regular(path, resolved) {
            Ok(opened) => opened,
            Err(refusal) => return Err(self.refuse(refusal)),
        };
        // Check the size the descriptor actually has, before reading, so a
        // granted root holding a file larger than the output budget cannot make
        // the host allocate it first and refuse afterwards.
        let length = usize::try_from(length).unwrap_or(usize::MAX);
        let remaining = self.limits.output().saturating_sub(self.output_used);
        if length > remaining {
            return Err(self.output_limit(format!(
                "read-file needs {} bytes and the output budget is {}",
                self.output_used.saturating_add(length),
                self.limits.output()
            )));
        }
        // The length was measured on the descriptor, but the file can grow
        // before the read. `take` bounds the allocation to one byte past the
        // budget, so growth becomes a refusal rather than a read.
        let cap = u64::try_from(remaining).unwrap_or(u64::MAX);
        let mut bytes = Vec::with_capacity(length);
        file.take(cap.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|source| {
                self.refuse(Refusal::failed(
                    READ_INVALID,
                    format!("`{path}` cannot be read: {source}"),
                ))
            })?;
        if bytes.len() > remaining {
            return Err(self.output_limit(format!(
                "read-file grew past the {length} bytes it measured and the output budget is {}",
                self.limits.output()
            )));
        }
        let text = String::from_utf8(bytes).map_err(|error| {
            self.refuse(Refusal::failed(
                READ_INVALID,
                format!("`{path}` is not UTF-8: {error}"),
            ))
        })?;
        self.spend(text.len(), "read-file")?;
        Ok(text)
    }

    fn session_facts(&self) -> api::SessionFacts {
        api::SessionFacts {
            session: self.session.clone(),
            addon: self.addon.as_str().to_owned(),
            workspace: self.workspace.display().to_string(),
        }
    }

    fn host_render_block(&mut self, block: String) -> Result<(), Refusal> {
        self.require(HostCapability::RenderBlock)?;
        self.spend(block.len(), "render-block")?;
        self.blocks.push(block);
        Ok(())
    }

    fn into_report(self) -> RunReport {
        RunReport {
            addon: self.addon.as_str().to_owned(),
            answer: None,
            logs: self.logs,
            events: self.events,
            tool_calls: self.tool_calls,
            blocks: self.blocks,
            kv: self.kv,
            output_bytes: self.output_used,
            refusals: self.refusals,
        }
    }

    /// The first output-limit refusal, if one was handed back.
    const fn limit_refusal(&self) -> Option<&Refusal> {
        self.limit_hit.as_ref()
    }
}

impl api::Host for HostState {
    fn log(&mut self, level: api::LogLevel, message: String) -> Result<(), api::Refusal> {
        self.host_log(level.into(), message).map_err(Into::into)
    }

    fn kv_get(&mut self, key: String) -> Option<String> {
        self.host_kv_get(&key)
    }

    fn kv_set(&mut self, key: String, value: String) -> Result<(), api::Refusal> {
        self.host_kv_set(key, value).map_err(Into::into)
    }

    fn emit_event(&mut self, name: String, payload: String) -> Result<(), api::Refusal> {
        self.host_emit_event(name, payload).map_err(Into::into)
    }

    fn call_tool(&mut self, tool: String, arguments: String) -> Result<String, api::Refusal> {
        self.host_call_tool(tool, arguments).map_err(Into::into)
    }

    fn read_file(&mut self, path: String) -> Result<String, api::Refusal> {
        self.host_read_file(&path).map_err(Into::into)
    }

    fn session_info(&mut self) -> api::SessionFacts {
        self.session_facts()
    }

    fn render_block(&mut self, block: String) -> Result<(), api::Refusal> {
        self.host_render_block(block).map_err(Into::into)
    }
}

impl From<api::LogLevel> for LogLevel {
    fn from(level: api::LogLevel) -> Self {
        match level {
            api::LogLevel::Trace => Self::Trace,
            api::LogLevel::Debug => Self::Debug,
            api::LogLevel::Info => Self::Info,
            api::LogLevel::Warn => Self::Warn,
            api::LogLevel::Error => Self::Error,
        }
    }
}

impl From<LimitKind> for api::LimitKind {
    fn from(kind: LimitKind) -> Self {
        match kind {
            LimitKind::Fuel => Self::Fuel,
            LimitKind::Memory => Self::Memory,
            LimitKind::WallClock => Self::WallClock,
            LimitKind::OutputSize => Self::OutputSize,
        }
    }
}

impl From<Refusal> for api::Refusal {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::Denied { addon, capability } => {
                Self::Denied(api::DeniedRefusal { addon, capability })
            }
            Refusal::Limit { kind, detail } => Self::Limit(api::LimitRefusal {
                kind: kind.into(),
                detail,
            }),
            Refusal::Failed { code, message } => Self::Failed(api::FailedRefusal { code, message }),
        }
    }
}

/// The four worlds each generate their own copy of the `refusal` type because
/// bindgen expands one module per world. The WIT type is the same in the same
/// package; this is the one place the duplication is converted back to ours.
macro_rules! refusal_from_world {
    ($module:ident) => {
        impl From<$module::replen::addon::host::Refusal> for Refusal {
            fn from(refusal: $module::replen::addon::host::Refusal) -> Self {
                use $module::replen::addon::host as other;
                match refusal {
                    other::Refusal::Denied(payload) => Self::Denied {
                        addon: payload.addon,
                        capability: payload.capability,
                    },
                    other::Refusal::Limit(payload) => Self::Limit {
                        kind: match payload.kind {
                            other::LimitKind::Fuel => LimitKind::Fuel,
                            other::LimitKind::Memory => LimitKind::Memory,
                            other::LimitKind::WallClock => LimitKind::WallClock,
                            other::LimitKind::OutputSize => LimitKind::OutputSize,
                        },
                        detail: payload.detail,
                    },
                    other::Refusal::Failed(payload) => Self::Failed {
                        code: payload.code,
                        message: payload.message,
                    },
                }
            }
        }
    };
}

refusal_from_world!(bindings);
refusal_from_world!(command_world);
refusal_from_world!(render_world);
refusal_from_world!(event_world);

/// The result of compiling and vetting a component before a store exists.
enum Preflight {
    /// The component may run.
    Ready(Component),
    /// The addon is already failed, or the component is refused; the run is
    /// over before it started.
    Disabled(Box<RunResult>),
}

/// The component host: one engine, the limits every run uses, and the failures
/// that have disabled an addon.
pub struct WasmHost {
    engine: Engine,
    limits: Limits,
    workspace: PathBuf,
    failures: BTreeMap<AddonName, Failure>,
}

impl WasmHost {
    /// Build the host for `workspace` with `limits`.
    ///
    /// The engine is built with fuel and epoch interruption enabled and with
    /// the component model on. The default wasmtime features are off in the
    /// census, so there is no cache, no profiler and no async runtime behind a
    /// component that can reach the network.
    ///
    /// # Errors
    ///
    /// Returns [`WasmError::Workspace`] when `workspace` cannot be resolved,
    /// and [`WasmError::Engine`] when wasmtime refuses the configuration.
    pub fn new(limits: Limits, workspace: impl AsRef<Path>) -> Result<Self, WasmError> {
        let path = workspace.as_ref();
        let resolved = std::fs::canonicalize(path).map_err(|source| WasmError::Workspace {
            path: path.to_path_buf(),
            source,
        })?;
        let mut config = Config::new();
        config.consume_fuel(true);
        config.epoch_interruption(true);
        config.wasm_component_model(true);
        let engine = Engine::new(&config).map_err(WasmError::Engine)?;
        Ok(Self {
            engine,
            limits,
            workspace: resolved,
            failures: BTreeMap::new(),
        })
    }

    /// The limits every run uses.
    #[must_use]
    pub const fn limits(&self) -> Limits {
        self.limits
    }

    /// Whether `addon` is loaded. An addon with no recorded failure is enabled;
    /// a trapped or limited one is failed.
    #[must_use]
    pub fn state(&self, addon: &AddonName) -> State {
        if self.failures.contains_key(addon) {
            State::Failed
        } else {
            State::Enabled
        }
    }

    /// Why `addon` was disabled, when it was.
    #[must_use]
    pub fn failure(&self, addon: &AddonName) -> Option<&Failure> {
        self.failures.get(addon)
    }

    /// Run one component.
    ///
    /// `call` selects the world and carries its arguments. The grant must name
    /// `addon`; a mismatch is a caller defect and returns
    /// [`WasmError::GrantMismatch`] before any wasm is compiled. A component
    /// that traps, runs out of fuel, exceeds a limit or cannot be loaded is
    /// reported through [`RunStatus::Disabled`] and remembered, so the next
    /// call refuses without running it. A component that returns a typed
    /// refusal is [`RunStatus::Refused`] and stays enabled.
    ///
    /// # Errors
    ///
    /// Returns [`WasmError::Store`] or [`WasmError::Link`] when the host itself
    /// cannot configure the run. An addon's own failure is a
    /// [`RunStatus::Disabled`] value, not an error.
    pub fn run(
        &mut self,
        addon: &AddonName,
        component: &[u8],
        grant: Grant,
        session: &str,
        tools: Box<dyn ToolHost>,
        call: AddonCall,
    ) -> Result<RunResult, WasmError> {
        let compiled = match self.preflight(addon, component, &grant)? {
            Preflight::Ready(compiled) => compiled,
            Preflight::Disabled(result) => return Ok(*result),
        };
        self.invoke(addon, &compiled, grant, session, tools, call)
    }

    /// Compile the component and refuse it before any store exists.
    fn preflight(
        &mut self,
        addon: &AddonName,
        component: &[u8],
        grant: &Grant,
    ) -> Result<Preflight, WasmError> {
        if grant.addon() != addon {
            return Err(WasmError::GrantMismatch {
                addon: addon.clone(),
                grant: grant.addon().clone(),
            });
        }
        if let Some(failure) = self.failures.get(addon) {
            return Ok(Preflight::Disabled(Box::new(RunResult {
                report: RunReport::new(addon.as_str()),
                status: RunStatus::Disabled(failure.clone()),
            })));
        }
        let compiled = match Component::new(&self.engine, component) {
            Ok(compiled) => compiled,
            Err(error) => {
                let failure = Failure::new(FailureKind::Load, error.to_string());
                self.failures.insert(addon.clone(), failure.clone());
                return Ok(Preflight::Disabled(Box::new(RunResult {
                    report: RunReport::new(addon.as_str()),
                    status: RunStatus::Disabled(failure),
                })));
            }
        };
        // The linker has no WASI, but a component that imports it would fail
        // with a generic "unknown import" only after instantiation. Check the
        // type first, so the refusal names the import that is not allowed and
        // so no future linker addition can quietly widen the world.
        let foreign = compiled
            .component_type()
            .imports(&self.engine)
            .map(|(name, _)| name.to_owned())
            .find(|name| name != HOST_INTERFACE);
        if let Some(import) = foreign {
            let failure = Failure::new(
                FailureKind::Load,
                format!(
                    "the component imports `{import}`; this host provides only `{HOST_INTERFACE}`"
                ),
            );
            self.failures.insert(addon.clone(), failure.clone());
            return Ok(Preflight::Disabled(Box::new(RunResult {
                report: RunReport::new(addon.as_str()),
                status: RunStatus::Disabled(failure),
            })));
        }
        Ok(Preflight::Ready(compiled))
    }

    /// Build the store, link the host interface, call the world's export and
    /// turn the outcome into a report and a status.
    fn invoke(
        &mut self,
        addon: &AddonName,
        compiled: &Component,
        grant: Grant,
        session: &str,
        tools: Box<dyn ToolHost>,
        call: AddonCall,
    ) -> Result<RunResult, WasmError> {
        let state = HostState::new(
            addon.clone(),
            session.to_owned(),
            self.workspace.clone(),
            grant,
            self.limits,
            tools,
        );
        let mut store = Store::new(&self.engine, state);
        store
            .set_fuel(self.limits.fuel())
            .map_err(WasmError::Store)?;
        store.set_epoch_deadline(self.limits.epoch_deadline());
        store.limiter(|state| &mut state.store_limits);
        let mut linker = Linker::new(&self.engine);
        bindings::ToolAddon::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)
            .map_err(WasmError::Link)?;
        let watchdog = self.watchdog();
        let mut outcome = call_world(&mut store, compiled, &linker, call);
        if let Some(watchdog) = watchdog {
            watchdog.stop();
        }
        // The exported answer is output like any other: spend it before it can
        // reach the report. A component can return up to its memory ceiling
        // from `run`, and without this the answer would be the one output that
        // never met the output budget. An answer over budget is not delivered.
        if let Ok(Ok(Some(text))) = &mut outcome
            && store.data_mut().spend(text.len(), "the answer").is_err()
        {
            outcome = Ok(Ok(None));
        }
        let limit_hit = store.data().limit_refusal().cloned();
        let mut report = store.into_data().into_report();
        let status = self.settle(addon, outcome, limit_hit, &mut report);
        Ok(RunResult { report, status })
    }

    /// Decide the status from the call's outcome and the first limit refusal.
    fn settle(
        &mut self,
        addon: &AddonName,
        outcome: Result<Result<Option<String>, Refusal>, CallError>,
        limit_hit: Option<Refusal>,
        report: &mut RunReport,
    ) -> RunStatus {
        match outcome {
            Ok(Ok(answer)) => {
                report.answer = answer;
                limit_hit.map_or(RunStatus::Completed, |refusal| {
                    self.disable(addon, failure_from_limit(&refusal))
                })
            }
            Ok(Err(refusal)) => match refusal {
                Refusal::Limit { kind, detail } => {
                    self.disable(addon, Failure::new(FailureKind::from_limit(kind), detail))
                }
                other => RunStatus::Refused(other),
            },
            Err(CallError::Instantiate(error)) => {
                self.disable(addon, classify_instantiation(&error))
            }
            Err(CallError::Trap(error)) => self.disable(addon, classify(&error)),
        }
    }

    /// Record a failure and return the status the caller reports.
    fn disable(&mut self, addon: &AddonName, failure: Failure) -> RunStatus {
        self.failures.insert(addon.clone(), failure.clone());
        RunStatus::Disabled(failure)
    }

    /// A thread that advances the engine's epoch every [`Limits::tick`], so a
    /// component that never calls the host still meets its deadline.
    fn watchdog(&self) -> Option<Watchdog> {
        if self.limits.wall_clock().is_zero() {
            return None;
        }
        let engine = self.engine.clone();
        let done = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&done);
        let tick = Limits::tick();
        let handle = std::thread::spawn(move || {
            while !flag.load(Ordering::Relaxed) {
                std::thread::sleep(tick);
                if flag.load(Ordering::Relaxed) {
                    return;
                }
                engine.increment_epoch();
            }
        });
        Some(Watchdog { done, handle })
    }
}

/// Why a world call produced no WIT value.
///
/// Instantiation is separated from a trap because the two say different things
/// about the addon. A component that does not export the world the call names
/// never ran: the manifest and the component disagree, or the export is
/// missing, and that is a load failure. A trap happened after the guest was
/// running and is classified by [`classify`].
enum CallError {
    /// The component could not be instantiated as the world `call` names.
    Instantiate(wasmtime::Error),
    /// The guest trapped, ran out of fuel or met its epoch deadline.
    Trap(wasmtime::Error),
}

/// Instantiate the world named by `call` and invoke its export.
///
/// The outer `Result` says why there is no WIT value: an instantiation failure
/// or a trap. The inner one is the WIT `result<_, refusal>` the guest returned,
/// converted to this crate's refusal. The two are kept apart so a guest's typed
/// refusal is not mistaken for a trap and a missing export is not mistaken for
/// a trap the guest caused.
fn call_world(
    store: &mut Store<HostState>,
    component: &Component,
    linker: &Linker<HostState>,
    call: AddonCall,
) -> Result<Result<Option<String>, Refusal>, CallError> {
    match call {
        AddonCall::Tool { arguments } => {
            match bindings::ToolAddon::instantiate(&mut *store, component, linker) {
                Ok(bindings) => match bindings
                    .replen_addon_tool()
                    .call_run(&mut *store, &arguments)
                {
                    Ok(result) => Ok(result.map(Some).map_err(Refusal::from)),
                    Err(error) => Err(CallError::Trap(error)),
                },
                Err(error) => Err(CallError::Instantiate(error)),
            }
        }
        AddonCall::Command { arguments } => {
            match command_world::CommandAddon::instantiate(&mut *store, component, linker) {
                Ok(bindings) => match bindings
                    .replen_addon_command()
                    .call_run(&mut *store, &arguments)
                {
                    Ok(result) => Ok(result.map(Some).map_err(Refusal::from)),
                    Err(error) => Err(CallError::Trap(error)),
                },
                Err(error) => Err(CallError::Instantiate(error)),
            }
        }
        AddonCall::Render { block } => {
            match render_world::RenderAddon::instantiate(&mut *store, component, linker) {
                Ok(bindings) => {
                    match bindings
                        .replen_addon_render()
                        .call_render_block(&mut *store, &block)
                    {
                        Ok(result) => Ok(result.map(Some).map_err(Refusal::from)),
                        Err(error) => Err(CallError::Trap(error)),
                    }
                }
                Err(error) => Err(CallError::Instantiate(error)),
            }
        }
        AddonCall::Event { name, payload } => {
            match event_world::EventAddon::instantiate(&mut *store, component, linker) {
                Ok(bindings) => {
                    match bindings
                        .replen_addon_event()
                        .call_on_event(&mut *store, &name, &payload)
                    {
                        Ok(result) => Ok(result.map(|()| None).map_err(Refusal::from)),
                        Err(error) => Err(CallError::Trap(error)),
                    }
                }
                Err(error) => Err(CallError::Instantiate(error)),
            }
        }
    }
}

/// Open `resolved` as a regular file for a granted read.
///
/// The open carries `O_NOFOLLOW`, so a symlink swapped in at the last component
/// after `canonicalize` resolved the path is `ELOOP` rather than a read of its
/// target. `O_NONBLOCK` means a FIFO substituted for the file returns from the
/// open instead of waiting for a writer; the descriptor's own type check then
/// refuses it. `O_CLOEXEC` keeps the granted descriptor out of a child.
///
/// `path` is the string the addon sent, which is the name the refusal carries.
fn open_regular(path: &str, resolved: &Path) -> Result<(File, u64), Refusal> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK)
        .open(resolved)
        .map_err(|source| {
            let code = if source.kind() == std::io::ErrorKind::NotFound {
                READ_NOT_FOUND
            } else {
                READ_INVALID
            };
            Refusal::failed(code, format!("`{path}` cannot be opened: {source}"))
        })?;
    let metadata = file.metadata().map_err(|source| {
        Refusal::failed(
            READ_INVALID,
            format!("`{path}` cannot be inspected: {source}"),
        )
    })?;
    if !metadata.file_type().is_file() {
        return Err(Refusal::failed(
            READ_INVALID,
            format!("`{path}` is not a regular file; the host reads only regular files"),
        ));
    }
    Ok((file, metadata.len()))
}

/// The watchdog thread and the flag that stops it.
struct Watchdog {
    done: Arc<AtomicBool>,
    handle: JoinHandle<()>,
}

impl Watchdog {
    fn stop(self) {
        self.done.store(true, Ordering::Relaxed);
        let _ = self.handle.join();
    }
}

/// Map a wasmtime error to the failure the report carries.
fn classify(error: &wasmtime::Error) -> Failure {
    let message = error.to_string();
    if let Some(trap) = error.downcast_ref::<Trap>() {
        return match trap {
            Trap::OutOfFuel => Failure::new(FailureKind::Fuel, message),
            Trap::Interrupt => Failure::new(FailureKind::WallClock, message),
            _ => Failure::new(FailureKind::Trap, message),
        };
    }
    // A store limit is enforced while instantiating or growing a memory, and
    // wasmtime reports it as a plain error rather than a trap. The memory word
    // is the only stable part of the message; the limit itself is the host's,
    // so the category is the store's and not the guest's.
    let lower = message.to_ascii_lowercase();
    if lower.contains("memory") && (lower.contains("limit") || lower.contains("minimum size")) {
        return Failure::new(FailureKind::Memory, message);
    }
    Failure::new(FailureKind::Trap, message)
}

/// Map an instantiation failure to the failure the report carries.
///
/// A missing or wrong export is a load failure: the component never ran, so the
/// trap category would blame the guest for an addon that was built for another
/// world. A store limit or a start function that traps during instantiation
/// keeps its own category, because those are the memory and trap limits rather
/// than a shape mismatch.
fn classify_instantiation(error: &wasmtime::Error) -> Failure {
    let failure = classify(error);
    if failure.kind != FailureKind::Trap || error.downcast_ref::<Trap>().is_some() {
        return failure;
    }
    Failure::new(
        FailureKind::Load,
        format!("the component cannot be instantiated as the world this call names: {error}"),
    )
}

/// The failure an output-limit refusal becomes.
fn failure_from_limit(refusal: &Refusal) -> Failure {
    match refusal {
        Refusal::Limit { kind, detail } => {
            Failure::new(FailureKind::from_limit(*kind), detail.clone())
        }
        other => Failure::new(FailureKind::OutputSize, other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::Duration;

    use crate::replen_addons::AddonName;
    use crate::replen_testkit::TempDir;

    use super::{HostState, READ_INVALID, READ_NOT_FOUND};
    use crate::replen_wasm::grant::Grant;
    use crate::replen_wasm::limits::Limits;
    use crate::replen_wasm::run::Refusal;
    use crate::replen_wasm::tool::StaticTools;

    /// A state that may read under `root`, the way `WasmHost::invoke` builds it.
    ///
    /// Takes the root as a path rather than the [`TempDir`] so the FIFO test can
    /// build the state on the thread that performs the read: `HostState` holds a
    /// boxed [`ToolHost`], which is not `Send`, and the whole point of that test
    /// is that the read may not block.
    fn state(root: &Path, label: &str) -> Result<HostState, Box<dyn std::error::Error>> {
        let addon = AddonName::parse("triage")?;
        let grant = Grant::new(addon.clone()).with_read_root(root)?;
        Ok(HostState::new(
            addon,
            format!("session-{label}"),
            root.to_path_buf(),
            grant,
            Limits::new(),
            Box::new(StaticTools::new()),
        ))
    }

    #[test]
    fn the_read_codes_are_in_the_error_catalogue() {
        for code in [READ_NOT_FOUND, READ_INVALID] {
            assert!(
                crate::replen_errors::ErrorCode::parse(code).is_some(),
                "`{code}` is not a row of docs/errors.md"
            );
        }
    }

    #[test]
    fn a_fifo_read_is_refused_instead_of_blocking() -> Result<(), Box<dyn std::error::Error>> {
        let root = TempDir::new("wasm-read-fifo")?;
        let fifo = root.join("inside.txt");
        let status = std::process::Command::new("mkfifo").arg(&fifo).status()?;
        assert!(status.success(), "mkfifo is coreutils");

        // A FIFO with no writer blocks a plain `open`, and the epoch watchdog
        // cannot interrupt host code. The read runs on its own thread so a
        // regression is a failed test rather than a hung gate; the state is
        // built there because it is not `Send`.
        let path = root.path().to_path_buf();
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = match state(&path, "fifo") {
                Ok(mut state) => Ok(state.host_read_file("inside.txt")),
                Err(error) => Err(error.to_string()),
            };
            let _ = sender.send(result);
        });
        let refusal = match receiver.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(Err(refusal))) => refusal,
            Ok(Ok(Ok(text))) => panic!("a FIFO was read as text: {text:?}"),
            Ok(Err(error)) => panic!("the state could not be built: {error}"),
            Err(error) => panic!("the read did not return, so the open blocked: {error}"),
        };
        assert!(
            matches!(&refusal, Refusal::Failed { code, .. } if code == READ_INVALID),
            "{refusal}"
        );
        assert!(
            refusal.to_string().contains("not a regular file"),
            "{refusal}"
        );
        Ok(())
    }

    #[test]
    fn a_symlink_swapped_after_resolution_is_not_followed() -> Result<(), Box<dyn std::error::Error>>
    {
        let root = TempDir::new("wasm-read-swap")?;
        let file = root.join("inside.txt");
        std::fs::write(&file, b"inside")?;
        // `host_read_file` resolves the name and checks the grant before it
        // calls `read_resolved`; this is the resolved path it would hold.
        let resolved = std::fs::canonicalize(&file)?;
        let mut state = state(root.path(), "swap")?;

        // Swap the resolved name for a link out of the granted root in the
        // window between the resolution and the open. The open must refuse the
        // link rather than read what it points at.
        std::fs::remove_file(&file)?;
        std::os::unix::fs::symlink("/etc/passwd", &file)?;
        let refusal = match state.read_resolved("inside.txt", &resolved) {
            Ok(text) => panic!("the swapped symlink was followed: {text:?}"),
            Err(refusal) => refusal,
        };
        assert!(
            matches!(&refusal, Refusal::Failed { code, .. } if code == READ_INVALID),
            "{refusal}"
        );
        assert!(
            refusal.to_string().contains("cannot be opened"),
            "{refusal}"
        );
        Ok(())
    }
}
