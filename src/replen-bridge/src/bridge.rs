//! The bridge: the one door between a Python cell and a native capability.
//!
//! A cell calls `ai.fs.read(path="a.txt")`. The Python half of the bridge writes
//! one `call` frame, the supervisor asks this type, and this type asks the
//! kernel's [`CapabilityRegistry`]. That is the whole route, and there is no
//! second one: [`Bridge`] is the only owner of a registry in the tree, its
//! fields are private, and [`Bridge::call`] is the only function that calls
//! `invoke`. A capability a cell could reach another way would be a capability
//! whose determinism declaration nobody proved, which is what `ADR-0002`'s
//! boundary is for.
//!
//! Four things this type decides, and nothing else does.
//!
//! - **An unknown capability is refused with the list.** `tool.unknown` carries
//!   the names that *were* declared, because `docs/errors.md` says the refusal
//!   returns the listing that was consulted. A model told "no such capability"
//!   has to guess; one told `[capability.describe, capability.list, fs.read]`
//!   does not.
//! - **Arguments are checked before the handler sees them.** The schema is the
//!   source, the violation names the parameter, and the code is
//!   `tool.invalid_argument`. A handler is still free to refuse a well-typed
//!   argument: types are not policy.
//! - **A refusal keeps its code.** The registry reports a failed invocation as a
//!   sentence, because a determinism violation is about bytes and not about
//!   codes. So the closure below stores the handler's [`ErrorEnvelope`] beside
//!   the sentence and restores it, which is the difference between
//!   `permission.denied` arriving in Python and the word "denied" arriving in
//!   Python. The id is not the handler's: the restored envelope's
//!   `correlation_id` is overwritten from the call being answered, because a
//!   handler is given the cell and the deadline and cannot see the call id.
//! - **A deadline is checked, not waited on.** A handler is a Rust function and
//!   is not preempted, so the bridge refuses to start one after the cell's
//!   deadline and refuses to deliver a value produced past it. A handler that
//!   takes a while asks [`CallContext`] for itself; the ones that do not are not
//!   lied to afterwards.
//!
//! # What the bridge does not do
//!
//! It does not enforce permissions and it does not sandbox anything. A handler
//! asks `replen-permissions` and acts through `replen-sandbox`; the bridge is the
//! seam, and a seam that also made policy decisions would be the second place
//! to look for why a call was refused.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::replen_kernel::capability::{
    CallContext, CallHost, CapabilityDescriptor, CapabilityRegistry, Job, JobObserver, JobOutcome,
    JobShutdown, JobWaitError,
};
use crate::replen_kernel::deadline::Deadline;
use crate::replen_kernel::protocol::{
    CallEvent, CallId, CapabilityErrorObject, RESULT_INLINE_CAP_CHARS,
};
use serde_json::{Value, json};

use crate::replen_bridge::error::{ErrorCode, ErrorEnvelope};
use crate::replen_bridge::schema::{CapabilitySchema, SchemaError};

use crate::replen_errors::{Catalog, Category};

/// What a native capability is: a function from arguments to a value.
///
/// `Send + Sync` because the daemon owns a bridge per agent run and a run may be
/// driven from a blocking worker rather than the thread that built it.
pub type NativeHandler =
    Box<dyn Fn(&Value, &CallContext) -> Result<Value, ErrorEnvelope> + Send + Sync>;

/// Whether a deferred job promised that it can be cancelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum JobCancellation {
    /// The descriptor promises the job can be stopped.
    Allowed,
    /// The descriptor does not promise a stop.
    NotAllowed,
}

/// What the bridge tells when a deferred call becomes a job it may stop.
///
/// The daemon registers a running job with its run here, so a second client can
/// cancel that job by the call id it was given without touching the run's own
/// cancel token. The handle is the kernel's [`Job`], not a copy of the call:
/// cancelling it records the one typed terminal state and wakes the cell's
/// wait, which is the same finish a worker's own return produces.
///
/// Only a capability whose declaration says `cancellable` is offered. The flag
/// is a promise about what an operator may stop, and a tracker that handed out
/// every job would make the flag a suggestion.
pub trait JobTracker: Send + Sync + std::fmt::Debug {
    /// One deferred call registered under `job.call()`.
    ///
    /// `cancellable` is the descriptor's flag, so the tracker can refuse a
    /// stop the declaration never promised instead of guessing.
    fn started(&self, job: Arc<Job>, cancellation: JobCancellation);
}

/// What answers one capability name.
pub(crate) enum Handler {
    /// A capability the host implements.
    Native(NativeHandler),
    /// `capability.list`: the catalog, built from the schemas.
    DescriptorTable,
    /// `capability.describe`: one schema, in full.
    Describe,
    /// `error.catalog`: the codes this host can emit, and what to do about each.
    ErrorCatalog,
}

/// The declared capabilities, and the one route to them.
pub struct Bridge {
    registry: CapabilityRegistry,
    /// The schemas, shared with a job thread so a background call reads the
    /// same table the synchronous route reads.
    schemas: Arc<BTreeMap<String, CapabilitySchema>>,
    /// The handlers, shared the same way. `Handler` is `Send + Sync` because
    /// every native handler already is, so the only change a job needs is the
    /// `Arc`.
    handlers: Arc<BTreeMap<String, Arc<Handler>>>,
    /// Hand-written prompts for namespaces, keyed by namespace. The model reads
    /// these in the compiled request's `repl` section and as
    /// `ai.<namespace>.__prompt__`; they are not capability schemas.
    prompts: BTreeMap<String, String>,
    /// Where a deferred call this host may stop is registered with its run.
    tracker: Option<Arc<dyn JobTracker>>,
    calls: u64,
}

impl std::fmt::Debug for Bridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Bridge")
            .field("capabilities", &self.schemas.len())
            .field("calls", &self.calls)
            .finish_non_exhaustive()
    }
}

impl Bridge {
    /// A bridge with the capabilities this crate declares by default.
    ///
    /// Fallible because declaring is: the schemas are constants in this crate,
    /// so a failure here is a bug in the constants, and `Bridge::new()` returning
    /// a `Result` means the bug is reported rather than swallowed. A test
    /// declares a fresh bridge and walks its own catalog, so the constants are
    /// checked on every run.
    ///
    /// # Errors
    ///
    /// [`DeclareError`] when one of this crate's built-in declarations is
    /// refused: a name that is not `namespace.member`, a name declared twice, or
    /// a schema whose descriptor cannot be built. The declarations are
    /// constants, so a failure is a bug in them.
    pub fn new() -> Result<Self, DeclareError> {
        let mut bridge = Self {
            registry: CapabilityRegistry::new(),
            schemas: Arc::new(BTreeMap::new()),
            handlers: Arc::new(BTreeMap::new()),
            prompts: BTreeMap::new(),
            tracker: None,
            calls: 0,
        };
        for (schema, handler) in crate::replen_bridge::capabilities::declared()? {
            bridge.install(schema, handler)?;
        }
        for (namespace, prompt) in crate::replen_bridge::capabilities::prompts() {
            bridge.declare_namespace_prompt(namespace, prompt)?;
        }
        Ok(bridge)
    }

    /// Declare one native capability.
    ///
    /// The descriptor the registry enforces and the schema the stub is generated
    /// from are the same declaration, so a capability cannot be documented one
    /// way and proved another.
    ///
    /// # Errors
    ///
    /// [`DeclareError`] when the schema's name is not a valid capability name, or
    /// when a capability of that name is already declared.
    pub fn declare(
        &mut self,
        schema: CapabilitySchema,
        handler: NativeHandler,
    ) -> Result<(), DeclareError> {
        self.install(schema, Handler::Native(handler))
    }

    fn install(&mut self, schema: CapabilitySchema, handler: Handler) -> Result<(), DeclareError> {
        let descriptor = schema.descriptor()?;
        let name = schema.name.clone();
        self.registry.declare(descriptor)?;
        Arc::make_mut(&mut self.schemas).insert(name.clone(), schema);
        Arc::make_mut(&mut self.handlers).insert(name, Arc::new(handler));
        Ok(())
    }

    /// Declare the hand-written prompt for one namespace.
    ///
    /// The prompt is the module guide injected into the compiled request's
    /// `--- repl ---` section and exposed to a cell as
    /// `ai.<namespace>.__prompt__`. It is separate from a capability schema:
    /// the schema documents one call and its arguments, while this describes
    /// the namespace, its tools and how to use them.
    ///
    /// # Errors
    ///
    /// [`DeclareError::Prompt`] when `namespace` is not a lowercase ASCII
    /// identifier, when `prompt` is empty, or when the namespace already has a
    /// prompt.
    pub fn declare_namespace_prompt(
        &mut self,
        namespace: &str,
        prompt: &str,
    ) -> Result<(), DeclareError> {
        if !is_namespace(namespace) {
            return Err(DeclareError::Prompt {
                namespace: namespace.to_owned(),
                reason: "must be a lowercase ASCII identifier".to_owned(),
            });
        }
        if prompt.trim().is_empty() {
            return Err(DeclareError::Prompt {
                namespace: namespace.to_owned(),
                reason: "must not be empty".to_owned(),
            });
        }
        if self.prompts.contains_key(namespace) {
            return Err(DeclareError::Prompt {
                namespace: namespace.to_owned(),
                reason: "already has a prompt".to_owned(),
            });
        }
        self.prompts.insert(namespace.to_owned(), prompt.to_owned());
        Ok(())
    }

    /// The hand-written namespace prompts, in namespace order.
    pub fn module_prompts(&self) -> impl Iterator<Item = (&str, &str)> {
        self.prompts
            .iter()
            .map(|(namespace, prompt)| (namespace.as_str(), prompt.as_str()))
    }

    /// Keep only the capabilities `keep` admits, removing the rest from the
    /// catalog and dispatch tables before a run's kernel starts.
    pub fn restrict_capabilities<F>(&mut self, keep: F)
    where
        F: Fn(&str) -> bool,
    {
        let schemas = self
            .schemas
            .iter()
            .filter(|(name, _)| keep(name.as_str()))
            .map(|(name, schema)| (name.clone(), schema.clone()))
            .collect();
        let handlers = self
            .handlers
            .iter()
            .filter(|(name, _)| keep(name.as_str()))
            .map(|(name, handler)| (name.clone(), Arc::clone(handler)))
            .collect();
        self.schemas = Arc::new(schemas);
        self.handlers = Arc::new(handlers);
    }

    /// Every schema, in name order: what the stubs are generated from.
    pub fn schemas(&self) -> impl Iterator<Item = &CapabilitySchema> {
        self.schemas.values()
    }

    /// Every descriptor, in name order: the table `capability.list` publishes.
    pub fn descriptors(&self) -> impl Iterator<Item = CapabilityDescriptor> + '_ {
        self.registry.descriptors().cloned()
    }

    /// Ask every job this bridge starts to report its terminal state.
    ///
    /// The host that owns the turn installs one observer here, so a completion
    /// is published exactly once and delivered by the turn loop rather than by
    /// a poll in the cell. A synchronous call has no job and reports nothing.
    pub fn observe_jobs(&mut self, observer: Arc<dyn JobObserver>) {
        self.registry.observe_jobs(observer);
    }

    /// Install the tracker a cancellable deferred call registers its job with.
    ///
    /// One tracker per bridge, set once by the host that owns the run. The
    /// tracker is told after the registry has created the job, so the handle is
    /// live and a stop reaches a worker that has already started.
    pub fn track_jobs(&mut self, tracker: Arc<dyn JobTracker>) {
        self.tracker = Some(tracker);
    }

    /// How many calls this bridge has answered, for a log line and a test.
    #[must_use]
    pub const fn calls(&self) -> u64 {
        self.calls
    }

    /// Run one capability call, or refuse it with the envelope `docs/errors.md`
    /// defines.
    ///
    /// # Errors
    ///
    /// [`ErrorEnvelope`] when the capability is not declared, the arguments do
    /// not match its schema, the call's deadline has passed, the registry or the
    /// handler fails, or the handler returns a value larger than one frame
    /// carries.
    pub fn call(
        &mut self,
        request: &CallEvent,
        context: &CallContext,
    ) -> Result<Value, ErrorEnvelope> {
        let correlation = request.call.to_string();
        let name = request.capability.clone();
        {
            let Some(schema) = self.schemas.get(&name) else {
                let declared: Vec<String> = self.schemas.keys().cloned().collect();
                return Err(ErrorEnvelope::new(
                    ErrorCode::ToolUnknown,
                    format!(
                        "`{name}` is not a capability this host declares; call `ai.capability.list()` for the names or `ai.capability.describe(name=...)` for one"
                    ),
                    json!({"capability": name, "declared": declared}),
                    correlation,
                ));
            };
            if let Err(violation) = schema.validate_arguments(&request.arguments) {
                return Err(ErrorEnvelope::new(
                    ErrorCode::ToolInvalidArgument,
                    violation.reason,
                    json!({
                        "capability": name,
                        "parameter": violation.parameter,
                        "accepted": schema.accepted(),
                        "documentation": crate::replen_bridge::stub::documentation(schema),
                    }),
                    correlation,
                ));
            }
        }
        if context.expired() {
            return Err(expired(&name, &correlation));
        }
        if request.background {
            return self.spawn(request, context);
        }
        // The fields are borrowed apart on purpose: the registry is mutable
        // while the handler and the schemas are read, which is only expressible
        // as one destructuring of `self`.
        let Self {
            registry,
            schemas,
            handlers,
            calls,
            ..
        } = self;
        *calls += 1;
        let Some(handler) = handlers.get(&name) else {
            return Err(ErrorEnvelope::new(
                ErrorCode::InternalUnexpected,
                format!("`{name}` is declared and has no handler"),
                json!({"capability": name}),
                correlation,
            ));
        };
        let mut failure: Option<ErrorEnvelope> = None;
        let outcome = registry.invoke(&name, &request.arguments, |arguments| {
            match answer(handler, schemas, arguments, context, &correlation) {
                Ok(value) => Ok(value),
                Err(envelope) => {
                    let message = envelope.message.clone();
                    failure = Some(envelope);
                    Err(message)
                }
            }
        });
        match outcome {
            Ok(value) => {
                if context.expired() {
                    return Err(expired(&name, &correlation));
                }
                let chars = encoded_chars(&value);
                if chars > RESULT_INLINE_CAP_CHARS {
                    return Err(ErrorEnvelope::new(
                        ErrorCode::InternalUnexpected,
                        format!(
                            "`{name}` returned {chars} characters, past the \
                             {RESULT_INLINE_CAP_CHARS} a frame carries; it must return a path"
                        ),
                        json!({"capability": name, "chars": chars}),
                        correlation,
                    ));
                }
                Ok(value)
            }
            Err(error) => Err(ErrorEnvelope::from_invoke(&correlation, &error, failure)),
        }
    }
    /// Register a deferred call and answer with its job id.
    ///
    /// The caller has already been checked against the schema by [`Bridge::call`]:
    /// the name is declared, the arguments are valid, and the cell's deadline has
    /// not passed. What is left is the deferral class, the handler and the job.
    /// The worker thread runs the same [`answer`] the synchronous route runs, so
    /// a job is not a second implementation of the capability.
    fn spawn(
        &mut self,
        request: &CallEvent,
        context: &CallContext,
    ) -> Result<Value, ErrorEnvelope> {
        let name = request.capability.clone();
        let correlation = request.call.to_string();
        let Some(handler) = self.handlers.get(&name).cloned() else {
            return Err(ErrorEnvelope::new(
                ErrorCode::InternalUnexpected,
                format!("`{name}` is declared and has no handler"),
                json!({"capability": name}),
                correlation,
            ));
        };
        let schemas = Arc::clone(&self.schemas);
        let arguments = request.arguments.clone();
        let context = context.clone();
        let correlation_for_job = correlation.clone();
        let cancellable = self
            .schemas
            .get(&name)
            .is_some_and(|schema| schema.cancellable);
        self.calls += 1;
        let job = self
            .registry
            .invoke_background(request.call.clone(), &name, move |job| {
                // The handler is the one thing that knows what it started. The
                // job is in the context so it can register the process group or
                // request that owns the work before the work begins.
                let context = context.with_job(Arc::clone(&job));
                match answer(
                    handler.as_ref(),
                    schemas.as_ref(),
                    &arguments,
                    &context,
                    &correlation_for_job,
                ) {
                    Ok(value) => JobOutcome::Returned(value),
                    Err(envelope) => JobOutcome::Refused(envelope.to_object()),
                }
            })
            .map_err(|error| ErrorEnvelope::from_invoke(&correlation, &error, None))?;
        // The job exists now, so the run can find it by the call id the cell
        // was answered with. A capability that never promised a stop is not
        // offered, because a handle is a promise an operator may use it.
        if let Some(tracker) = &self.tracker {
            let cancellation = if cancellable {
                JobCancellation::Allowed
            } else {
                JobCancellation::NotAllowed
            };
            tracker.started(job, cancellation);
        }
        Ok(json!({"job": request.call.to_string()}))
    }

    /// Wait for one deferred call and return its value or its refusal.
    ///
    /// A wait is the host's, not a poll loop in the cell: the registry's job
    /// condition variable is notified once when the worker records its outcome,
    /// and the deadline is the cell's. A timeout does not consume the job, so a
    /// later cell can wait again. A wait that is itself interrupted does not
    /// cancel the job; that hook is `R2.26d`'s.
    ///
    /// # Errors
    ///
    /// [`ErrorEnvelope`] when the job is unknown, the wait's deadline passes, the
    /// job refused, or its value is past one frame's inline cap.
    pub fn wait(&mut self, call: &CallId, deadline: Deadline) -> Result<Value, ErrorEnvelope> {
        self.calls += 1;
        match self.registry.wait_job(call, deadline) {
            Ok(JobOutcome::Returned(value)) => {
                let chars = encoded_chars(&value);
                if chars > RESULT_INLINE_CAP_CHARS {
                    return Err(ErrorEnvelope::new(
                        ErrorCode::InternalUnexpected,
                        format!(
                            "`{call}` returned {chars} characters, past the \
                             {RESULT_INLINE_CAP_CHARS} a frame carries; it must return a path"
                        ),
                        json!({"job": call.as_str(), "chars": chars}),
                        call.to_string(),
                    ));
                }
                Ok(value)
            }
            Ok(JobOutcome::Refused(object)) => Err(ErrorEnvelope::from_object(object)),
            Err(JobWaitError::Unknown { call }) => Err(ErrorEnvelope::new(
                ErrorCode::ToolUnknown,
                format!("`{call}` is not a job this host registered"),
                json!({"job": call.as_str()}),
                call.to_string(),
            )),
            Err(JobWaitError::Timeout { call }) => Err(ErrorEnvelope::new(
                ErrorCode::KernelTimeout,
                format!("`{call}` did not finish within the cell's deadline"),
                json!({"job": call.as_str()}),
                call.to_string(),
            )),
        }
    }
}

impl CallHost for Bridge {
    fn call(
        &mut self,
        call: &CallEvent,
        context: &CallContext,
    ) -> Result<Value, CapabilityErrorObject> {
        Self::call(self, call, context).map_err(|envelope| envelope.to_object())
    }

    fn wait(&mut self, call: &CallId, deadline: Deadline) -> Result<Value, CapabilityErrorObject> {
        Self::wait(self, call, deadline).map_err(|envelope| envelope.to_object())
    }

    fn shutdown_jobs(&mut self, deadline: Deadline) -> JobShutdown {
        self.registry.shutdown_jobs(deadline)
    }
}

/// Run the handler a name maps to.
///
/// The two capability-surface schemas - `capability.list` and
/// `capability.describe` - are answered from the schema table rather than from a
/// closure, because a closure that wanted the table would have to borrow the
/// same bridge the registry is borrowed from. `error.catalog` is answered from
/// the code catalogue ([`error_catalog`]), not from the table, and
/// `labels.suggest` is a native handler like any other. All of them still go
/// through `CapabilityRegistry::invoke`, which is the point: each is a
/// deterministic capability like any other, proved twice and memoized.
fn answer(
    handler: &Handler,
    schemas: &BTreeMap<String, CapabilitySchema>,
    arguments: &Value,
    context: &CallContext,
    correlation: &str,
) -> Result<Value, ErrorEnvelope> {
    // A handler is a Rust function, and a panic in one is a bug in the host, not
    // an answer the cell can branch on. Catching it here is what turns the panic
    // into the typed refusal both the synchronous route and a job record; a
    // background worker that unwound instead would leave a job nobody could
    // finish and a thread the teardown would report as abandoned.
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match handler {
        Handler::Native(run) => run(arguments, context),
        Handler::DescriptorTable => Ok(descriptor_table(schemas)),
        Handler::Describe => describe(schemas, arguments, correlation),
        Handler::ErrorCatalog => error_catalog(arguments, correlation),
    }));
    match outcome {
        Ok(outcome) => outcome,
        Err(payload) => Err(ErrorEnvelope::new(
            ErrorCode::InternalUnexpected,
            format!("the handler panicked: {}", panic_message(payload.as_ref())),
            json!({"capability": correlation}),
            correlation,
        )),
    }
}

/// The sentence from a panic payload, for a refusal a cell can read.
fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload.downcast_ref::<&str>().map_or_else(
        || {
            payload
                .downcast_ref::<String>()
                .map_or_else(|| "a panic with no message".to_owned(), Clone::clone)
        },
        |text| (*text).to_owned(),
    )
}

fn descriptor_table(schemas: &BTreeMap<String, CapabilitySchema>) -> Value {
    let capabilities: Vec<Value> = schemas
        .values()
        .map(|schema| {
            json!({
                "name": schema.name,
                "determinism": schema.determinism.as_str(),
                "deferral": schema.deferral.as_str(),
                "cancellable": schema.cancellable,
                "summary": schema.summary,
            })
        })
        .collect();
    json!({"count": capabilities.len(), "capabilities": capabilities})
}

fn describe(
    schemas: &BTreeMap<String, CapabilitySchema>,
    arguments: &Value,
    correlation: &str,
) -> Result<Value, ErrorEnvelope> {
    let name = arguments
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let Some(schema) = schemas.get(name) else {
        let declared: Vec<String> = schemas.keys().cloned().collect();
        return Err(ErrorEnvelope::new(
            ErrorCode::ToolUnknown,
            format!("`{name}` is not a capability this host declares"),
            json!({"capability": name, "declared": declared}),
            correlation,
        ));
    };
    let parameters: Vec<Value> = schema
        .parameters
        .iter()
        .map(|parameter| {
            json!({
                "name": parameter.name,
                "annotation": parameter.annotation(),
                "required": !parameter.optional,
                "description": parameter.description,
            })
        })
        .collect();
    Ok(json!({
        "name": schema.name,
        "determinism": schema.determinism.as_str(),
        "deferral": schema.deferral.as_str(),
        "cancellable": schema.cancellable,
        "summary": schema.summary,
        "docstring": schema.docstring,
        "parameters": parameters,
        "returns": schema.returns,
        "returns_doc": schema.returns_doc,
    }))
}

/// The catalogue of error codes, as a capability.
///
/// Two shapes from one declaration: the list when no code is named, and the full
/// row when one is. The list is deliberately short - a code, a class, a category
/// and the flag - because a model reads it to find the one code it is holding, and
/// every hint inline would be a document the model pays for on every call. Naming
/// a code answers the hint and the next actions, which is what the model actually
/// needs to act.
///
/// A code that is not in the catalogue is refused rather than answered with an
/// empty row: `tool.invalid_argument` names the `code` parameter, because the
/// argument is what was wrong, and the list is one call away.
fn error_catalog(arguments: &Value, correlation: &str) -> Result<Value, ErrorEnvelope> {
    let Some(spelling) = arguments.get("code").and_then(Value::as_str) else {
        let codes: Vec<Value> = Catalog::ENTRIES
            .iter()
            .map(|entry| {
                json!({
                    "code": entry.code.as_str(),
                    "class": entry.code.class().as_str(),
                    "category": entry.code.category().as_str(),
                    "retryable": entry.code.retryable(),
                })
            })
            .collect();
        let categories: Vec<&str> = Category::ALL
            .iter()
            .map(|category| category.as_str())
            .collect();
        return Ok(json!({
            "count": codes.len(),
            "categories": categories,
            "codes": codes,
        }));
    };
    let entry = Catalog::lookup(spelling).ok_or_else(|| {
        ErrorEnvelope::new(
            ErrorCode::ToolInvalidArgument,
            format!(
                "`{spelling}` is not a code in docs/errors.md; call `error.catalog` with no \
                 argument for the list"
            ),
            json!({"parameter": "code", "value": spelling}),
            correlation,
        )
    })?;
    Ok(json!({
        "code": entry.code.as_str(),
        "class": entry.code.class().as_str(),
        "category": entry.code.category().as_str(),
        "retryable": entry.code.retryable(),
        "hint": entry.hint,
        "next_actions": entry.next_actions,
        "docs_link": format!("docs/errors.md#{}", entry.code.category().anchor()),
    }))
}

fn expired(name: &str, correlation: &str) -> ErrorEnvelope {
    ErrorEnvelope::new(
        ErrorCode::KernelTimeout,
        format!("`{name}` did not finish within the cell's deadline"),
        json!({"capability": name}),
        correlation,
    )
}

/// The characters a value occupies once encoded, which is what the frame cap
/// measures.
///
/// The serializer writes UTF-8; counting non-continuation bytes gives the
/// Unicode scalar count without allocating the serialized string first.
fn encoded_chars(value: &Value) -> usize {
    struct CharCounter(usize);
    impl std::io::Write for CharCounter {
        fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
            self.0 += buffer.iter().filter(|byte| (*byte & 0xC0) != 0x80).count();
            Ok(buffer.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = CharCounter(0);
    if serde_json::to_writer(&mut counter, value).is_ok() {
        counter.0
    } else {
        usize::MAX
    }
}

/// Why a capability could not be declared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeclareError {
    /// The schema itself is not a capability declaration.
    Schema(SchemaError),
    /// The registry refused the descriptor: a duplicate name.
    Descriptor(crate::replen_kernel::capability::DescriptorError),
    /// The module prompt cannot be declared.
    Prompt {
        /// The namespace the prompt was meant for.
        namespace: String,
        /// One sentence naming what is wrong.
        reason: String,
    },
}

impl From<SchemaError> for DeclareError {
    fn from(error: SchemaError) -> Self {
        Self::Schema(error)
    }
}

impl From<crate::replen_kernel::capability::DescriptorError> for DeclareError {
    fn from(error: crate::replen_kernel::capability::DescriptorError) -> Self {
        Self::Descriptor(error)
    }
}

impl std::fmt::Display for DeclareError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Schema(error) => write!(f, "{error}"),
            Self::Descriptor(error) => write!(f, "{error}"),
            Self::Prompt { namespace, reason } => {
                write!(f, "the prompt for `{namespace}`: {reason}")
            }
        }
    }
}

impl std::error::Error for DeclareError {}

/// A namespace is a lowercase ASCII identifier.
fn is_namespace(name: &str) -> bool {
    let mut chars = name.chars();
    let starts = chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c == '_');
    starts
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && !name.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_kernel::capability::{CallCancels, Deferral, Determinism};
    use crate::replen_kernel::deadline::Deadline;
    use crate::replen_kernel::protocol::{CallId, CellId};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    use crate::replen_bridge::schema::ValueKind;

    /// A bridge with one deterministic capability that counts its runs.
    fn counting() -> Result<(Bridge, Arc<AtomicU64>), Box<dyn std::error::Error>> {
        let mut bridge = Bridge::new()?;
        let runs = Arc::new(AtomicU64::new(0));
        let counter = Arc::clone(&runs);
        bridge.declare(
            CapabilitySchema::new("count.calls", Determinism::Deterministic, "Count.")?
                .parameter("of", ValueKind::String, "What to count.")?
                .returns("dict", "`runs`."),
            Box::new(move |_arguments, _context| {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok(json!({"runs": "constant"}))
            }),
        )?;
        Ok((bridge, runs))
    }

    fn context(cell: CellId, deadline: Deadline) -> CallContext {
        CallContext::new(cell, deadline, Arc::new(CallCancels::new()))
    }

    fn cell(text: &str) -> Result<CellId, Box<dyn std::error::Error>> {
        Ok(CellId::new(text)?)
    }

    fn call(capability: &str, arguments: Value) -> Result<CallEvent, Box<dyn std::error::Error>> {
        Ok(CallEvent {
            id: CellId::new("cell-1")?,
            call: CallId::new("call-1")?,
            capability: capability.to_owned(),
            arguments,
            background: false,
        })
    }

    #[test]
    fn the_error_catalogue_is_reachable_as_a_capability() -> Result<(), Box<dyn std::error::Error>>
    {
        // The review checklist's "the catalogue is queryable from the REPL", as a
        // call: a cell reaches it the same way it reaches any capability, which is
        // the only way a cell reaches anything.
        let (mut bridge, _runs) = counting()?;
        let deadline = Deadline::after(Duration::from_secs(5));
        let listing = bridge.call(
            &call("error.catalog", json!({}))?,
            &context(cell("cell-1")?, deadline),
        )?;
        let count = listing["count"].as_u64().ok_or("no count")?;
        assert_eq!(count, crate::replen_errors::ErrorCode::ALL.len() as u64);
        let codes = listing["codes"].as_array().ok_or("no codes")?;
        assert_eq!(codes.len(), crate::replen_errors::ErrorCode::ALL.len());
        assert!(
            codes
                .iter()
                .any(|entry| entry["code"] == "tool.invalid_argument"),
            "{}",
            listing
        );

        let described = bridge.call(
            &call("error.catalog", json!({"code": "tool.invalid_argument"}))?,
            &context(cell("cell-1")?, deadline),
        )?;
        assert_eq!(described["class"], "terminal");
        assert_eq!(described["category"], "tool");
        assert_eq!(described["retryable"], false);
        assert!(
            described["hint"]
                .as_str()
                .is_some_and(|hint| hint.contains("parameter")),
            "the hint names what to fix: {described}"
        );
        assert!(
            described["next_actions"]
                .as_array()
                .is_some_and(|actions| !actions.is_empty()),
            "{described}"
        );
        assert_eq!(described["docs_link"], "docs/errors.md#tool");
        Ok(())
    }

    #[test]
    fn the_catalogue_carries_one_retryable_flag_and_it_is_the_class()
    -> Result<(), Box<dyn std::error::Error>> {
        // `retryable` is `class == Retryable`, and this is the projection a model
        // reads: the flag it branches on and the class it is derived from, in one
        // object. A second source - a stored flag, a hand-kept list - shows up here
        // as a disagreement, which is the failure the taxonomy exists to make
        // impossible. The record type stores no flag either: `replen-errors` asserts
        // that over its serde form.
        let (mut bridge, _runs) = counting()?;
        let deadline = Deadline::after(Duration::from_secs(5));
        let listing = bridge.call(
            &call("error.catalog", json!({}))?,
            &context(cell("cell-1")?, deadline),
        )?;
        let codes = listing["codes"].as_array().ok_or("no codes")?;
        assert_eq!(codes.len(), crate::replen_errors::ErrorCode::ALL.len());
        for entry in codes {
            let mut keys: Vec<&str> = entry
                .as_object()
                .ok_or("an entry is an object")?
                .keys()
                .map(String::as_str)
                .collect();
            keys.sort_unstable();
            assert_eq!(
                keys,
                ["category", "class", "code", "retryable"],
                "the projection carries exactly the four fields: {entry}"
            );
            let class = entry["class"].as_str().ok_or("no class")?;
            let retryable = entry["retryable"].as_bool().ok_or("no retryable")?;
            assert_eq!(
                retryable,
                class == "retryable",
                "`{}` says `{class}` and retryable={retryable}",
                entry["code"]
            );
        }
        Ok(())
    }

    #[test]
    fn a_code_the_catalogue_does_not_hold_is_an_argument_error()
    -> Result<(), Box<dyn std::error::Error>> {
        let (mut bridge, _runs) = counting()?;
        let deadline = Deadline::after(Duration::from_secs(5));
        let envelope = bridge
            .call(
                &call("error.catalog", json!({"code": "tool.nope"}))?,
                &context(cell("cell-1")?, deadline),
            )
            .err()
            .ok_or("a code that is not in the set was described")?;
        assert_eq!(envelope.code, ErrorCode::ToolInvalidArgument);
        assert_eq!(envelope.details["parameter"], "code");
        assert!(
            envelope.message.contains("error.catalog"),
            "the refusal names the call that lists them: {}",
            envelope.message
        );
        Ok(())
    }

    #[test]
    fn an_unknown_capability_is_refused_with_the_declared_listing()
    -> Result<(), Box<dyn std::error::Error>> {
        let (mut bridge, _runs) = counting()?;
        let deadline = Deadline::after(Duration::from_secs(5));
        let envelope = bridge
            .call(
                &call("fs.write", json!({"of": "runs"}))?,
                &context(cell("cell-1")?, deadline),
            )
            .err()
            .ok_or("an unknown capability was answered")?;
        assert_eq!(envelope.code, ErrorCode::ToolUnknown);
        let declared = envelope.details["declared"]
            .as_array()
            .ok_or("the refusal names the listing")?;
        assert!(
            declared.iter().any(|name| name == "count.calls"),
            "{}",
            envelope.details
        );
        assert_eq!(envelope.correlation_id, "call-1");
        Ok(())
    }

    #[test]
    fn a_call_after_the_deadline_is_refused_without_running_the_handler()
    -> Result<(), Box<dyn std::error::Error>> {
        // A Rust handler is not preempted, so a deadline can only be honoured by
        // refusing to start the work and by refusing to deliver a value that
        // arrived too late.
        let (mut bridge, runs) = counting()?;
        let envelope = bridge
            .call(
                &call("count.calls", json!({"of": "runs"}))?,
                &context(cell("cell-1")?, Deadline::after(Duration::ZERO)),
            )
            .err()
            .ok_or("a call past its deadline was answered")?;
        assert_eq!(envelope.code, ErrorCode::KernelTimeout);
        assert!(
            envelope.retryable(),
            "`kernel.timeout` is a retryable class"
        );
        assert_eq!(runs.load(Ordering::SeqCst), 0, "the handler never ran");
        Ok(())
    }

    #[test]
    fn a_handler_sees_the_cell_it_serves_and_whether_it_was_cancelled()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut bridge = Bridge::new()?;
        let cancels = Arc::new(CallCancels::new());
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = Arc::clone(&seen);
        // Nondeterministic so both calls reach the handler: a memo hit would
        // answer the second without asking the context anything.
        bridge.declare(
            CapabilitySchema::new("fs.read", Determinism::Nondeterministic, "Read.")?,
            Box::new(move |_arguments, context: &CallContext| {
                recorded
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push((context.cell().as_str().to_owned(), context.cancelled()));
                Ok(json!({}))
            }),
        )?;
        let deadline = Deadline::after(Duration::from_secs(5));
        let uncancelled = CallContext::new(CellId::new("cell-1")?, deadline, Arc::clone(&cancels));
        bridge.call(&call("fs.read", json!({}))?, &uncancelled)?;
        cancels.cancel();
        let cancelled = CallContext::new(CellId::new("cell-2")?, deadline, Arc::clone(&cancels));
        bridge.call(&call("fs.read", json!({}))?, &cancelled)?;
        let seen = seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(
            *seen,
            vec![("cell-1".to_owned(), false), ("cell-2".to_owned(), true)],
            "the handler is told which cell asked and whether it was cancelled"
        );
        Ok(())
    }

    #[test]
    fn a_result_past_the_frame_cap_is_refused_rather_than_written()
    -> Result<(), Box<dyn std::error::Error>> {
        // A capability with more than a frame carries returns a path, which is
        // `SPEC.md` section 6 mechanism 4. The bridge refuses the value instead
        // of letting the runtime discover a frame it cannot encode.
        let mut bridge = Bridge::new()?;
        bridge.declare(
            CapabilitySchema::new("fs.read", Determinism::Deterministic, "Read.")?,
            Box::new(|_arguments, _context| {
                Ok(json!({"text": "x".repeat(RESULT_INLINE_CAP_CHARS + 1)}))
            }),
        )?;
        let envelope = bridge
            .call(
                &call("fs.read", json!({}))?,
                &context(cell("cell-1")?, Deadline::after(Duration::from_secs(5))),
            )
            .err()
            .ok_or("an oversized result was delivered")?;
        assert_eq!(envelope.code, ErrorCode::InternalUnexpected);
        assert!(envelope.message.contains("path"), "{}", envelope.message);
        Ok(())
    }

    #[test]
    fn the_catalog_is_memoized_like_any_other_deterministic_capability()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut bridge = Bridge::new()?;
        let deadline = Deadline::after(Duration::from_secs(5));
        let first = bridge.call(
            &call("capability.list", json!({}))?,
            &context(cell("cell-1")?, deadline),
        )?;
        let second = bridge.call(
            &call("capability.list", json!({}))?,
            &context(cell("cell-1")?, deadline),
        )?;
        assert_eq!(first, second);
        assert_eq!(bridge.calls(), 2, "two calls were answered");
        Ok(())
    }

    #[test]
    fn a_capability_declared_after_a_list_appears_in_the_next_list()
    -> Result<(), Box<dyn std::error::Error>> {
        // The item's own work bullet: a new tool appears in Python without a
        // codegen step at runtime. The catalog is the surface that names tools,
        // so it has to see the new one - and it is memoized, which is exactly how
        // it could fail to. The memo is keyed on the declaration generation, so a
        // declaration drops the answers computed before it.
        let mut bridge = Bridge::new()?;
        let deadline = Deadline::after(Duration::from_secs(5));
        // The count is read from the table, never written here: a literal would
        // rot the day another default capability lands, and this test is about
        // the memo key, not about how many capabilities ship.
        let declared = bridge.schemas().count();
        let before = bridge.call(
            &call("capability.list", json!({}))?,
            &context(cell("cell-1")?, deadline),
        )?;
        assert_eq!(before["count"], declared, "{before}");
        bridge.declare(
            CapabilitySchema::new("fs.read", Determinism::Nondeterministic, "Read.")?,
            Box::new(|_arguments, _context| Ok(json!({"text": "hello"}))),
        )?;
        let after = bridge.call(
            &call("capability.list", json!({}))?,
            &context(cell("cell-1")?, deadline),
        )?;
        assert_eq!(
            after["count"],
            declared + 1,
            "the catalog never saw the new capability"
        );
        let names: Vec<&str> = after["capabilities"]
            .as_array()
            .ok_or("the catalog is a list")?
            .iter()
            .filter_map(|entry| entry["name"].as_str())
            .collect();
        assert!(
            names.contains(&"fs.read"),
            "the catalog is the surface that names capabilities: {names:?}"
        );
        Ok(())
    }

    #[test]
    fn a_deferred_call_returns_a_job_and_wait_returns_its_value()
    -> Result<(), Box<dyn std::error::Error>> {
        // The property the item exists for: a call that would hold the cell
        // becomes an id, the cell may end, and a later wait returns the value.
        // The handler blocks on a channel, so the test controls the moment the
        // job becomes terminal instead of racing a sleep.
        let mut bridge = Bridge::new()?;
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let release = std::sync::Mutex::new(release_rx);
        bridge.declare(
            CapabilitySchema::new("slow.run", Determinism::Nondeterministic, "Run.")?
                .deferring(Deferral::Optional)
                .cancellable()
                .returns("dict", "`ran`."),
            Box::new(move |_arguments, _context| {
                let _ = started_tx.send(());
                let _ = release
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .recv();
                Ok(json!({"ran": true}))
            }),
        )?;
        let deadline = Deadline::after(Duration::from_secs(5));
        let mut event = call("slow.run", json!({}))?;
        event.background = true;
        let answer = bridge.call(&event, &context(cell("cell-1")?, deadline))?;
        assert_eq!(answer, json!({"job": "call-1"}));
        started_rx.recv().map_err(|_| "the job did not start")?;
        release_tx.send(()).map_err(|_| "the job stopped waiting")?;
        let value = bridge.wait(&event.call, deadline)?;
        assert_eq!(value, json!({"ran": true}));
        Ok(())
    }

    #[test]
    fn a_background_call_reports_its_completion_to_the_observer()
    -> Result<(), Box<dyn std::error::Error>> {
        // The completion seam the daemon consumes: one report per job, carrying
        // the call, the capability and the terminal value. The observer is on
        // the bridge, so a job the cell never waits for still reaches the host
        // that can start the turn which delivers it.
        use crate::replen_kernel::capability::{JobFinished, JobObserver};

        #[derive(Debug, Default)]
        struct Recording(std::sync::Mutex<Vec<JobFinished>>);

        impl JobObserver for Recording {
            fn finished(&self, job: JobFinished) {
                self.0
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(job);
            }
        }

        let mut bridge = Bridge::new()?;
        let observer = Arc::new(Recording::default());
        bridge.observe_jobs(Arc::clone(&observer) as Arc<dyn JobObserver>);
        bridge.declare(
            CapabilitySchema::new("slow.run", Determinism::Nondeterministic, "Run.")?
                .deferring(Deferral::Optional)
                .returns("dict", "`ran`."),
            Box::new(|_arguments, _context| Ok(json!({"ran": true}))),
        )?;
        let deadline = Deadline::after(Duration::from_secs(5));
        let mut event = call("slow.run", json!({}))?;
        event.background = true;
        let answer = bridge.call(&event, &context(cell("cell-1")?, deadline))?;
        assert_eq!(answer, json!({"job": "call-1"}));
        let value = bridge.wait(&event.call, deadline)?;
        assert_eq!(value, json!({"ran": true}));
        let reports = observer
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(reports.len(), 1, "one job, one report");
        assert_eq!(reports[0].call, event.call);
        assert_eq!(reports[0].capability, "slow.run");
        match &reports[0].outcome {
            JobOutcome::Returned(value) => assert_eq!(value, &json!({"ran": true})),
            JobOutcome::Refused(error) => {
                return Err(format!("the job refused: {error:?}").into());
            }
        }
        drop(reports);
        Ok(())
    }

    #[test]
    fn a_cancellable_job_is_tracked_and_a_stop_wakes_its_wait()
    -> Result<(), Box<dyn std::error::Error>> {
        // The declaration's promise made reachable: a deferred call whose
        // descriptor says `cancellable` is handed to the run's tracker, and the
        // handle stops the worker so the cell's wait returns a typed refusal
        // instead of sitting until the cell deadline.
        use crate::replen_kernel::capability::JobBackend;

        type JobSignal = (Arc<Job>, JobCancellation);
        type JobSender = std::sync::mpsc::Sender<JobSignal>;

        #[derive(Debug, Default)]
        struct Track(std::sync::Mutex<Option<JobSender>>);

        impl JobTracker for Track {
            fn started(&self, job: Arc<Job>, cancellation: JobCancellation) {
                let sender = self
                    .0
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take();
                if let Some(sender) = sender {
                    let _ = sender.send((job, cancellation));
                }
            }
        }

        #[derive(Debug)]
        struct Stop(std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>);
        impl JobBackend for Stop {
            fn cancel(&self) {
                let release = self
                    .0
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take();
                if let Some(release) = release {
                    let _ = release.send(());
                }
            }
            fn describe(&self) -> String {
                "a test backend".to_owned()
            }
        }

        let mut bridge = Bridge::new()?;
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let tracker = Arc::new(Track(std::sync::Mutex::new(Some(started_tx))));
        bridge.track_jobs(Arc::clone(&tracker) as Arc<dyn JobTracker>);
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let release = Arc::new(std::sync::Mutex::new(Some(release_tx)));
        let release_rx = Arc::new(std::sync::Mutex::new(release_rx));
        let release_for_job = Arc::clone(&release);
        bridge.declare(
            CapabilitySchema::new("slow.run", Determinism::Nondeterministic, "Run.")?
                .deferring(Deferral::Optional)
                .cancellable()
                .returns("dict", "`ran`."),
            Box::new(move |_arguments, context| {
                let job = context.job().ok_or_else(|| {
                    ErrorEnvelope::new(
                        ErrorCode::InternalUnexpected,
                        "the deferred handler has no job".to_owned(),
                        json!({}),
                        "",
                    )
                })?;
                job.attach_backend(Arc::new(Stop(std::sync::Mutex::new(Some(
                    release_for_job
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .take()
                        .ok_or_else(|| {
                            ErrorEnvelope::new(
                                ErrorCode::InternalUnexpected,
                                "the backend was installed twice".to_owned(),
                                json!({}),
                                "",
                            )
                        })?,
                )))));
                let _ = release_rx
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .recv();
                Ok(json!({"ran": true}))
            }),
        )?;
        let deadline = Deadline::after(Duration::from_secs(5));
        let mut event = call("slow.run", json!({}))?;
        event.background = true;
        let answer = bridge.call(&event, &context(cell("cell-1")?, deadline))?;
        assert_eq!(answer, json!({"job": "call-1"}));
        // Bounded: a missing registration is a failing assertion, not a hang
        // the harness has to SIGTERM after the test deadline.
        let (job, cancellation) = started_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| "the run's tracker was not told about the job")?;
        assert_eq!(
            cancellation,
            JobCancellation::Allowed,
            "the descriptor's flag is what was promised"
        );
        assert_eq!(job.call(), &event.call);
        job.cancel();
        let refused = bridge
            .wait(&event.call, deadline)
            .err()
            .ok_or("a cancelled job answered a value")?;
        assert_eq!(refused.code, ErrorCode::ToolCancelled);
        assert_eq!(refused.details["reason"], "requested");
        Ok(())
    }

    #[test]
    fn a_session_end_stops_the_backend_the_handler_registered()
    -> Result<(), Box<dyn std::error::Error>> {
        // The job is in the context, so the handler attaches the thing it
        // started; the bridge's shutdown asks that backend to stop and joins
        // the worker. A handler that never sees the job cannot be stopped
        // early, which is the defect the first version had.
        use std::sync::atomic::{AtomicBool, Ordering};

        use crate::replen_kernel::capability::JobBackend;

        #[derive(Debug)]
        struct Stop(
            Arc<AtomicBool>,
            Arc<std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>>,
        );
        impl JobBackend for Stop {
            fn cancel(&self) {
                self.0.store(true, Ordering::SeqCst);
                let release = self
                    .1
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take();
                if let Some(release) = release {
                    let _ = release.send(());
                }
            }
            fn describe(&self) -> String {
                "a test backend".to_owned()
            }
        }

        let mut bridge = Bridge::new()?;
        let stopped = Arc::new(AtomicBool::new(false));
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let release = Arc::new(std::sync::Mutex::new(Some(release_tx)));
        let release_rx = Arc::new(std::sync::Mutex::new(release_rx));
        let stop = Arc::clone(&stopped);
        let release_for_job = Arc::clone(&release);
        bridge.declare(
            CapabilitySchema::new("slow.run", Determinism::Nondeterministic, "Run.")?
                .deferring(Deferral::Optional)
                .cancellable()
                .returns("dict", "`ran`."),
            Box::new(move |_arguments, context| {
                let job = context.job().ok_or_else(|| {
                    ErrorEnvelope::new(
                        ErrorCode::InternalUnexpected,
                        "the deferred handler has no job".to_owned(),
                        json!({}),
                        "",
                    )
                })?;
                job.attach_backend(Arc::new(Stop(
                    Arc::clone(&stop),
                    Arc::clone(&release_for_job),
                )));
                let _ = started_tx.send(());
                let _ = release_rx
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .recv();
                Ok(json!({"ran": true}))
            }),
        )?;
        let deadline = Deadline::after(Duration::from_secs(5));
        let mut event = call("slow.run", json!({}))?;
        event.background = true;
        let answer = bridge.call(&event, &context(cell("cell-1")?, deadline))?;
        assert_eq!(answer, json!({"job": "call-1"}));
        started_rx.recv().map_err(|_| "the job did not start")?;
        let report = bridge.shutdown_jobs(deadline);
        assert_eq!(
            report,
            crate::replen_kernel::capability::JobShutdown {
                running: 1,
                cancelled: 1,
                joined: 1,
                abandoned: 0,
            }
        );
        assert!(
            stopped.load(Ordering::SeqCst),
            "the handler's backend was not cancelled"
        );
        assert_eq!(bridge.registry.jobs_len(), 0);
        Ok(())
    }

    #[test]
    fn a_panicking_handler_finishes_as_a_typed_refusal() -> Result<(), Box<dyn std::error::Error>> {
        let mut bridge = Bridge::new()?;
        bridge.declare(
            CapabilitySchema::new("slow.run", Determinism::Nondeterministic, "Run.")?
                .deferring(Deferral::Optional)
                .cancellable()
                .returns("dict", "`ran`."),
            Box::new(move |_arguments, _context| panic!("the handler broke")),
        )?;
        let deadline = Deadline::after(Duration::from_secs(5));
        let mut event = call("slow.run", json!({}))?;
        event.background = true;
        let _ = bridge.call(&event, &context(cell("cell-1")?, deadline))?;
        let refused = bridge
            .wait(&event.call, deadline)
            .err()
            .ok_or("a panicking handler answered a value")?;
        assert_eq!(refused.code, ErrorCode::InternalUnexpected);
        assert!(
            refused.message.contains("the handler broke"),
            "{}",
            refused.message
        );
        let foreground = bridge.call(
            &event_without_background("slow.run")?,
            &context(cell("cell-2")?, deadline),
        );
        assert!(foreground.is_err(), "the synchronous route lost the panic");
        Ok(())
    }

    fn event_without_background(name: &str) -> Result<CallEvent, Box<dyn std::error::Error>> {
        call(name, json!({}))
    }

    #[test]
    fn a_capability_that_cannot_defer_refuses_a_job() -> Result<(), Box<dyn std::error::Error>> {
        // Deferral is the descriptor's, not `bash`'s: a capability that answers
        // in the cell refuses the job with a typed envelope, not a panic and not
        // a silent foreground call.
        let (mut bridge, _runs) = counting()?;
        let mut event = call("count.calls", json!({"of": "runs"}))?;
        event.background = true;
        let envelope = bridge
            .call(
                &event,
                &context(cell("cell-1")?, Deadline::after(Duration::from_secs(5))),
            )
            .err()
            .ok_or("a job was started for a `never` capability")?;
        assert_eq!(envelope.code, ErrorCode::ToolInvalidArgument);
        assert_eq!(envelope.details["deferral"], "never");
        Ok(())
    }

    #[test]
    fn encoded_chars_matches_the_serialized_character_count() {
        for value in [
            json!(null),
            json!(true),
            json!(12345),
            json!("plain ascii"),
            json!("unicode é 漢字"),
            json!("escaped \"quotes\" and\nnewline"),
            json!({"text": "a\u{1f600}b", "items": [1, 2, "é"]}),
        ] {
            let expected = serde_json::to_string(&value)
                .unwrap_or_else(|error| panic!("{}: {error:?}", "serializable"))
                .chars()
                .count();
            assert_eq!(encoded_chars(&value), expected, "{value}");
        }
    }

    #[test]
    fn help_reports_the_deferral_class_and_the_cancellation_flag()
    -> Result<(), Box<dyn std::error::Error>> {
        // `help(ai.capability)` and `capability.list` read the same schema. The
        // class is in both so a model can see which calls it may defer before it
        // makes one.
        let mut bridge = Bridge::new()?;
        bridge.declare(
            CapabilitySchema::new("slow.run", Determinism::Nondeterministic, "Run.")?
                .deferring(Deferral::Optional)
                .cancellable(),
            Box::new(|_arguments, _context| Ok(json!({}))),
        )?;
        let deadline = Deadline::after(Duration::from_secs(5));
        let listing = bridge.call(
            &call("capability.list", json!({}))?,
            &context(cell("cell-1")?, deadline),
        )?;
        let slow = listing["capabilities"]
            .as_array()
            .ok_or("the listing is a list")?
            .iter()
            .find(|entry| entry["name"] == "slow.run")
            .ok_or("the listing omits slow.run")?;
        assert_eq!(slow["deferral"], "optional");
        assert_eq!(slow["cancellable"], true);
        let described = bridge.call(
            &call("capability.describe", json!({"name": "slow.run"}))?,
            &context(cell("cell-1")?, deadline),
        )?;
        assert_eq!(described["deferral"], "optional");
        assert_eq!(described["cancellable"], true);
        Ok(())
    }

    #[test]
    fn a_namespace_prompt_is_registered_once_and_listed_in_order()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut bridge = Bridge::new()?;
        let before: Vec<String> = bridge
            .module_prompts()
            .map(|(namespace, _)| namespace.to_owned())
            .collect();
        assert!(before.contains(&"capability".to_owned()), "{before:?}");
        assert!(
            before.windows(2).all(|pair| pair[0] <= pair[1]),
            "{before:?}"
        );
        bridge.declare_namespace_prompt("zeta", "### zeta")?;
        let listed: Vec<(&str, &str)> = bridge.module_prompts().collect();
        assert!(listed.contains(&("zeta", "### zeta")), "{listed:?}");
        let duplicate = bridge.declare_namespace_prompt("zeta", "again");
        assert!(matches!(duplicate, Err(DeclareError::Prompt { .. })));
        let empty = bridge.declare_namespace_prompt("empty", "   ");
        assert!(matches!(empty, Err(DeclareError::Prompt { .. })));
        let invalid = bridge.declare_namespace_prompt("Bad-Name", "text");
        assert!(matches!(invalid, Err(DeclareError::Prompt { .. })));
        Ok(())
    }
}
