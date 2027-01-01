//! The clean room: a draft proven in an environment that has none of the session.
//!
//! A skill written in a session can depend on that session without saying so: a
//! name only the cell defined, a module only the kernel bound, a file only the
//! caller had opened. [`run`] answers whether the skill still works when all of
//! that is gone. It starts a **fresh interpreter** in a temporary workspace,
//! copies the skill and its declared dependencies into a private root, installs
//! only the declared pinned requirements into a private overlay, and gives the
//! interpreter only the permissions the declaration asks for. The root of that
//! workspace is the caller's session scratch: the room never invents a
//! production temporary directory, and a spec without a root is
//! [`CleanRoomError::NoRoot`].
//!
//! # What the room does not have
//!
//! The room builds no cell namespace. There is no `ai`, no `bash()`, no
//! `audit`, no `ui`, and no `session` name: the interpreter starts from the
//! skill's declared dependencies and the standard library, and the child
//! environment is `env_clear`ed before the room's own variables are set. The
//! session namespace is absent rather than filtered, and
//! [`RoomSpec::with_dependency`] is how a caller states a dependency that does
//! not sit beside the skill.
//!
//! # One permission model
//!
//! [`crate::replen_skills::worker::PermissionSet`] is the model. The declaration is
//! [`PermissionSet::from_skill`] resolved against the room's workspace, and the
//! room is the caller: it holds the workspace and, by default, network and
//! subprocess, so the intersection is the strongest set the skill may have in
//! this room. A declaration outside the workspace is narrowed away by the same
//! `meet` the worker uses; this module has no second grant table. The effective
//! set travels to the child as paths and two booleans, not as a switch:
//! `REPLEN_CLEANROOM_NETWORK` is `PermissionSet::network`, the value the worker
//! host maps to the capability broker's network decision.
//!
//! # The audit hook is a guardrail
//!
//! The fresh interpreter installs an audit hook before it imports anything the
//! skill ships. The hook refuses an undeclared `open`, `socket.connect`,
//! `subprocess.Popen` and the rest of the file and process family, and it
//! records the refusal even when the skill catches the exception, so a test
//! that swallows a `PermissionError` still fails the room. A declared access is
//! allowed. This is a guardrail, not the boundary: a caller that needs the
//! boundary passes [`RoomSpec::with_launcher`] the argv prefix `replen-sandbox`
//! built, and landlock and the configured network mode apply to the process
//! outside the hook. The room does not assemble a profile of its own, because a
//! second mapping from permissions to a sandbox would be a second model.
//!
//! # Failures are typed
//!
//! Every refusal names the skill and what it saw:
//!
//! - [`CleanRoomError::SessionBound`] - the module did not import without
//!   session state. A `ModuleNotFoundError` for `ai` or for a module only the
//!   caller had is the ordinary shape.
//! - [`CleanRoomError::Captured`] - a free variable was captured from the
//!   session. The room defines no name it did not declare, so an undefined name
//!   is the capture.
//! - [`CleanRoomError::Undeclared`] - an undeclared file, socket or process
//!   access occurred. The access and its subject are named.
//! - [`CleanRoomError::NoRoot`] - the specification supplied no root; the caller
//!   owns it and passes it with [`RoomSpec::with_root`].
//! - [`CleanRoomError::EmptySuite`] - a collected test file defines no `test_*`
//!   function, so the run measured nothing. A suite of zero tests is not
//!   evidence.
//! - [`CleanRoomError::Cleanup`] - the room could not be removed. A cleanup
//!   that cannot remove its fixture is never silent.
//!
//! # The test-file pattern
//!
//! `crate::replen_skills::author::test_files` is the one pattern: a `.py` file is a test
//! when its name starts with `test_`, when it ends with `_test`, or when it
//! sits under a `tests/` directory. The clean room calls it rather than
//! keeping a second copy.
//!
//! # A result is an event
//!
//! One run produces one [`RoomResult`] per test, then one per configured
//! linter. A result is the event: its name, its [`TestStatus`], its duration in
//! milliseconds, and, when it did not pass, a typed [`TestRefusal`] whose code
//! and class come from `docs/errors.md`. The caller appends the results to the
//! session's existing event log; this crate has no store, no second log and no
//! background job. The call is synchronous, and it returns when the room does.
//!
//! `ruff` and `pyright` run only when [`RoomSpec::with_linter`] configures them,
//! each as its own named result. A linter that is not installed is
//! [`TestStatus::Skipped`] with a `gate.cannot_run` refusal: a skip is not a
//! pass, so it never leaves [`RoomReport::is_clean`] true. A test that fails is
//! [`TestStatus::Fail`]; one that exceeds [`RoomSpec::with_timeout`] is
//! [`TestStatus::Error`] carrying the bound. Both red the suite.

use core::fmt;
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use crate::replen_errors::MAX_MESSAGE_LEN;

use crate::replen_skills::author::{self, AuthorError};
use crate::replen_skills::catalog::{Catalog, Layers};
use crate::replen_skills::error::SkillError;
use crate::replen_skills::manifest::{self, MANIFEST};
use crate::replen_skills::overlay::{
    Notice, NoticeKind, OverlayError, OverlaySpec, Overlays, PinnedOverlays,
};
use crate::replen_skills::python::ReservedNamespaces;
use crate::replen_skills::schema::{Access, Layer, Skill, SkillName};
use crate::replen_skills::worker::{EffectivePermissions, PermissionError, PermissionSet};

/// The interpreter variable, the same one the worker tests honour.
pub const PYTHON_ENV: &str = "REPLEN_PYTHON";

/// The marker every result line starts with.
///
/// A test that prints the marker and a plausible line is a test that can forge a
/// result, which is why the room is a proof of behavior and not a proof of
/// honesty. The marker is a record separator, so ordinary output does not
/// collide with it.
const MARKER: &str = "\u{1e}REPLEN-CLEANROOM\t";

/// The most stderr one crashed-room refusal carries.
const STDERR_MAX_CHARS: usize = 2000;

/// The per-test bound the room passes to the fresh interpreter, in milliseconds.
///
/// It is the child that enforces the bound, because the room has no `nix` and a
/// second process-group implementation would be a second kill policy. The
/// bootstrap arms a `SIGALRM` around each test and records the timeout even
/// when the test swallows it.
const TIMEOUT_ENV: &str = "REPLEN_CLEANROOM_TIMEOUT_MS";

/// The clean room's bootstrap, embedded because it must run in a process that
/// has no `replen_runtime` on `sys.path` and no session namespace to import from.
///
/// It is deliberately a script and not a runtime module: the runtime's own cell
/// namespace is the thing the room proves absent. The script installs the audit
/// hook, imports the declared module, runs the discovered test functions, and
/// writes one tab-separated line per fact. The format is read by
/// [`parse_output`].
const BOOTSTRAP: &str = r#"
import importlib
import importlib.util
import os
import signal
import sys
import sysconfig
import time
import traceback

MARKER = "\x1eREPLEN-CLEANROOM\t"
RESULT_FD = os.dup(1)
TIMEOUT_MS = int(os.environ.get("REPLEN_CLEANROOM_TIMEOUT_MS", "0") or "0")

FS_READ = frozenset({"os.listdir", "os.scandir", "os.getxattr", "os.listxattr"})
FS_WRITE = frozenset(
    {
        "os.chflags",
        "os.chmod",
        "os.chown",
        "os.link",
        "os.mkdir",
        "os.remove",
        "os.removexattr",
        "os.rename",
        "os.rmdir",
        "os.setxattr",
        "os.symlink",
        "os.truncate",
        "os.utime",
    }
)
FS_PAIR = frozenset({"os.link", "os.rename"})


def field(value):
    return str(value).replace("\t", " ").replace("\n", " ").replace("\r", " ")[:500]


def emit(*parts):
    line = MARKER + "\t".join(field(part) for part in parts) + "\n"
    try:
        os.write(RESULT_FD, line.encode("utf-8", "replace"))
    except OSError:
        pass


def paths(name):
    raw = os.environ.get(name, "")
    out = []
    for line in raw.split("\n"):
        if not line:
            continue
        try:
            out.append(os.path.realpath(line))
        except OSError:
            out.append(line)
    return out


WORKSPACE = os.path.realpath(os.environ["REPLEN_CLEANROOM_WORKSPACE"])
READ = paths("REPLEN_CLEANROOM_READ")
WRITE = paths("REPLEN_CLEANROOM_WRITE")
PRIVATE = paths("REPLEN_CLEANROOM_PRIVATE")
SYS_PATH = paths("REPLEN_CLEANROOM_SYS_PATH")
TESTS = paths("REPLEN_CLEANROOM_TESTS")
MODULE = os.environ.get("REPLEN_CLEANROOM_MODULE", "")
SKILL = os.environ.get("REPLEN_CLEANROOM_SKILL", "the skill")
NETWORK = os.environ.get("REPLEN_CLEANROOM_NETWORK") == "1"
SUBPROCESS = os.environ.get("REPLEN_CLEANROOM_SUBPROCESS") == "1"


def baseline_read():
    values = []
    for name in ("stdlib", "platstdlib", "purelib", "platlib"):
        try:
            value = sysconfig.get_path(name)
        except KeyError:
            value = None
        if value:
            values.append(value)
    values.append(os.path.dirname(os.__file__))
    values.append(sys.executable)
    out = []
    for value in values:
        try:
            out.append(os.path.realpath(value))
        except OSError:
            out.append(value)
    return out


BASELINE_READ = baseline_read()
BASELINE_WRITE = ["/dev/null", "/dev/zero", "/dev/urandom", "/dev/random"]
READ_ROOTS = BASELINE_READ + PRIVATE + READ + WRITE
WRITE_ROOTS = BASELINE_WRITE + WRITE


def under(path, roots):
    for root in roots:
        if path == root or path.startswith(root.rstrip("/") + "/"):
            return True
    return False


class Refused(PermissionError):
    def __init__(self, access, subject):
        self.access = access
        self.subject = subject
        super().__init__(
            f"{access} on {subject!r} is not declared by skill {SKILL!r}; "
            "the clean room grants only the declarations in SKILL.toml"
        )


STATE = {"busy": False, "denied": [], "timeout": 0, "armed": False}


def arm():
    if TIMEOUT_MS > 0:
        seconds = TIMEOUT_MS / 1000.0
        STATE["armed"] = True
        signal.setitimer(signal.ITIMER_REAL, seconds, seconds)


def disarm():
    STATE["armed"] = False
    if TIMEOUT_MS > 0:
        signal.setitimer(signal.ITIMER_REAL, 0)


def timed_out(signum, frame):
    if not STATE["armed"]:
        return
    STATE["timeout"] = TIMEOUT_MS
    raise TimeoutError(f"the test exceeded the clean room's {TIMEOUT_MS} ms bound")


def text(value):
    if isinstance(value, bytes):
        return value.decode("utf-8", "replace")
    return str(value)


def address(value):
    if isinstance(value, tuple):
        return ":".join(text(part) for part in value[:2])
    return text(value)


def write_open(mode, flags):
    if isinstance(mode, str) and any(ch in mode for ch in "wax+"):
        return True
    if isinstance(flags, int):
        bits = os.O_WRONLY | os.O_RDWR | os.O_CREAT | os.O_TRUNC | os.O_APPEND
        if flags & bits:
            return True
    return False


def resolve(value):
    if isinstance(value, int):
        return None
    try:
        return os.path.realpath(os.fsdecode(value))
    except (TypeError, ValueError, OSError):
        return None


def decide(event, args):
    if event == "open":
        if not args:
            return None
        path = resolve(args[0])
        if path is None:
            return None
        mode = args[1] if len(args) > 1 else None
        flags = args[2] if len(args) > 2 else 0
        if under(path, WRITE_ROOTS):
            return None
        if not write_open(mode, flags) and under(path, READ_ROOTS):
            return None
        return ("open", path)
    if event in FS_READ:
        path = resolve(args[0] if args else WORKSPACE)
        if path is not None and under(path, READ_ROOTS):
            return None
        return (event, path or WORKSPACE)
    if event in FS_WRITE:
        if event == "os.symlink":
            discussed = args[1:2]
        elif event in FS_PAIR:
            discussed = args[:2]
        else:
            discussed = args[:1]
        for value in discussed:
            path = resolve(value)
            if path is not None and under(path, WRITE_ROOTS):
                continue
            return (event, path or text(value))
        return None
    if event in ("ctypes.dlopen", "ctypes.dlsym"):
        return (event, text(args[0] if args else ""))
    if event == "socket.connect":
        if NETWORK:
            return None
        return ("socket.connect", address(args[1] if len(args) > 1 else ""))
    if event == "socket.getaddrinfo":
        if NETWORK:
            return None
        return ("socket.getaddrinfo", text(args[0] if args else ""))
    if event == "subprocess.Popen" or event in {
        "os.system",
        "os.exec",
        "os.posix_spawn",
        "os.spawn",
        "os.fork",
        "os.forkpty",
        "os.kill",
        "os.killpg",
    }:
        if SUBPROCESS:
            return None
        subject = event
        if event == "subprocess.Popen":
            executable = args[0] if args else ""
            argv = args[1] if len(args) > 1 else ""
            subject = text(executable) or (
                text(argv[0])
                if isinstance(argv, (list, tuple)) and argv
                else text(argv)
            )
        elif args:
            subject = text(args[0])
        return (event, subject)
    return None


def audit(event, args):
    if STATE["busy"]:
        return
    STATE["busy"] = True
    try:
        decision = decide(event, args)
    finally:
        STATE["busy"] = False
    if decision is None:
        return
    access, subject = decision
    STATE["denied"].append((access, subject))
    emit("denied", access, subject)
    raise Refused(access, subject)


def message(exc):
    try:
        rendered = "".join(traceback.format_exception_only(type(exc), exc)).strip()
    except Exception:
        rendered = f"{type(exc).__name__}: {exc}"
    return field(rendered)


def classify(exc):
    if isinstance(exc, Refused):
        return ("undeclared", exc.access, exc.subject)
    if isinstance(exc, NameError):
        name = getattr(exc, "name", None)
        if not isinstance(name, str):
            name = ""
        return ("captured", name, message(exc))
    if isinstance(exc, ModuleNotFoundError):
        name = getattr(exc, "name", None)
        return ("session_bound", name if isinstance(name, str) else "", message(exc))
    if isinstance(exc, ImportError):
        name = getattr(exc, "name", None)
        return ("session_bound", name if isinstance(name, str) else "", message(exc))
    if isinstance(exc, SyntaxError):
        return ("syntax", "", message(exc))
    if isinstance(exc, AssertionError):
        return ("assert", "", message(exc))
    if isinstance(exc, TimeoutError):
        return ("timeout", "", message(exc))
    return ("failed", "", message(exc))


def fatal(exc):
    kind, where, detail = classify(exc)
    emit("fatal", kind, where, detail)


def import_root():
    if not MODULE:
        return True
    try:
        importlib.import_module(MODULE)
    except BaseException as exc:
        fatal(exc)
        return False
    return True


def run_tests():
    for index, path in enumerate(TESTS):
        name = f"_replen_cleanroom_test_{index}"
        spec = importlib.util.spec_from_file_location(name, path)
        if spec is None or spec.loader is None:
            emit("fatal", "failed", "", f"{path} is not a loadable Python file")
            return
        module = importlib.util.module_from_spec(spec)
        sys.modules[name] = module
        try:
            spec.loader.exec_module(module)
        except BaseException as exc:
            fatal(exc)
            return
        tests = []
        for attribute in sorted(vars(module)):
            if not attribute.startswith("test_"):
                continue
            function = getattr(module, attribute)
            if callable(function):
                tests.append((attribute, function))
        if not tests:
            emit("fatal", "empty", path, "")
            return
        for attribute, function in tests:
            started = time.perf_counter()
            label = f"{os.path.basename(path)}::{attribute}"
            STATE["timeout"] = 0
            caught = None
            try:
                arm()
                function()
            except BaseException as exc:
                caught = exc
            finally:
                disarm()
            elapsed = int((time.perf_counter() - started) * 1000)
            if STATE["timeout"]:
                bound = STATE["timeout"]
                emit(
                    "test",
                    "error",
                    label,
                    elapsed,
                    "timeout",
                    bound,
                    f"the test exceeded the clean room's {bound} ms bound",
                )
            elif caught is None:
                emit("test", "pass", label, elapsed, "-", "-", "")
            else:
                kind, where, detail = classify(caught)
                status = "fail" if kind == "assert" else "error"
                emit("test", status, label, elapsed, kind, where, detail)


def main():
    sys.path[:] = [entry for entry in sys.path if entry not in ("", WORKSPACE)]
    for entry in reversed(SYS_PATH):
        if entry not in sys.path:
            sys.path.insert(0, entry)
    os.chdir(WORKSPACE)
    sys.addaudithook(audit)
    if not import_root():
        return 0
    if TIMEOUT_MS > 0:
        signal.signal(signal.SIGALRM, timed_out)
    run_tests()
    emit("done", len(TESTS))
    return 0


if __name__ == "__main__":
    sys.exit(main())
"#;

/// Run one skill in a clean room rooted at `root`.
///
/// `root` is the caller's session scratch: it must be outside the checkout, it
/// must not exist yet, and the caller owns both the choice and its removal. The
/// room removes the tree it creates before returning, on success and on
/// failure; a failed removal is [`CleanRoomError::Cleanup`], never silent.
///
/// # This entry point is the hook-only room
///
/// `run` builds [`RoomSpec::new()`] and passes no launcher, so the audit hook is
/// the only guardrail. A caller that needs landlock or the configured network
/// mode must call [`run_with`] with [`RoomSpec::with_launcher`] and the
/// `replen-sandbox-exec` argv the worker host built; `run` cannot compose one for
/// it.
///
/// # Errors
///
/// Every [`CleanRoomError`]: the skill ships no Python, a declared dependency
/// cannot be found, the catalog or the overlay refuses it, the interpreter is
/// not a Python 3.14, the module is session-bound, a free variable was
/// captured, an undeclared access occurred, or the room could not be removed. A
/// test that fails is not an error: it is a [`TestStatus::Fail`] result and the
/// report is red, so every test in the run keeps its event.
///
/// # Panics
///
/// Panics only if the room cannot be removed while the thread is already
/// unwinding from another panic; the ordinary failed removal is returned as
/// [`CleanRoomError::Cleanup`].
pub fn run(skill: &Skill, root: impl Into<PathBuf>) -> Result<RoomReport, CleanRoomError> {
    run_with(skill, &RoomSpec::new().with_root(root))
}

/// Run one skill in a clean room described by `spec`.
///
/// `spec` can choose the root, the interpreter, the `uv`, the caller's
/// permissions, the launcher prefix, dependency overrides, the configured
/// linters and the per-test bound. The root is not a
/// default: a spec without one is [`CleanRoomError::NoRoot`], because the room
/// never invents a production temporary directory. The caller owns the root and
/// its removal; the room removes the tree it creates.
///
/// # Errors
///
/// As [`run`], plus [`CleanRoomError::NoRoot`] when `spec` names no root.
///
/// # Panics
///
/// As [`run`].
pub fn run_with(skill: &Skill, spec: &RoomSpec) -> Result<RoomReport, CleanRoomError> {
    let name = skill.name().clone();
    if skill.python().is_none() {
        return Err(CleanRoomError::NoPython { skill: name });
    }
    let Some(root) = spec.root.clone() else {
        return Err(CleanRoomError::NoRoot { skill: name });
    };
    let mut temporary = Room::create(&root, &name)?;
    let outcome = execute(skill, spec, &temporary);
    let path = temporary.root().to_path_buf();
    match temporary.remove() {
        Ok(()) => outcome,
        Err(error) => Err(CleanRoomError::Cleanup {
            skill: name,
            path,
            reason: cleanup_reason(&outcome, &error),
        }),
    }
}

/// A linter the clean room can run over a skill's private copy.
///
/// The set is closed: these are the two the epic names, and a third linter is a
/// change to the vocabulary rather than a string a caller invents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Linter {
    /// `ruff check`.
    Ruff,
    /// `pyright`.
    Pyright,
}

impl Linter {
    /// Every linter, in the order a report lists them.
    pub const ALL: [Self; 2] = [Self::Ruff, Self::Pyright];

    /// The name the result carries.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ruff => "ruff",
            Self::Pyright => "pyright",
        }
    }
}

/// What one clean-room run is allowed to choose.
///
/// The root is the caller's and is required: [`RoomSpec::with_root`] supplies
/// it, and a spec without one is [`CleanRoomError::NoRoot`]. The other defaults
/// are the caller's set that holds the room's workspace with network and
/// subprocess, the Python 3.14 interpreter, `uv` from `PATH`, no launcher,
/// dependencies beside the declaring skill, no linter and no test bound.
#[derive(Debug, Clone, Default)]
pub struct RoomSpec {
    root: Option<PathBuf>,
    caller: Option<PermissionSet>,
    python: Option<PathBuf>,
    uv: Option<PathBuf>,
    launcher: Option<(PathBuf, Vec<OsString>)>,
    dependencies: BTreeMap<SkillName, PathBuf>,
    linters: BTreeMap<Linter, PathBuf>,
    timeout: Option<Duration>,
}

impl RoomSpec {
    /// The default spec with no root, so it is not yet runnable.
    ///
    /// [`RoomSpec::with_root`] supplies the one required field; a spec without
    /// a root is refused as [`CleanRoomError::NoRoot`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Supply the required `root`; it must not exist.
    ///
    /// The room never generates a directory: this is the caller's session
    /// scratch, and the caller owns the choice and its removal.
    #[must_use]
    pub fn with_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.root = Some(root.into());
        self
    }

    /// Use `caller` as the profile the declaration is met with.
    ///
    /// The room is the caller: a declaration outside the caller's set is
    /// narrowed away, and network or subprocess survives only when the caller
    /// holds it. The default holds the room's workspace with both.
    #[must_use]
    pub fn with_caller(mut self, caller: PermissionSet) -> Self {
        self.caller = Some(caller);
        self
    }

    /// Use `python` as the interpreter that runs the room.
    #[must_use]
    pub fn with_python(mut self, python: impl Into<PathBuf>) -> Self {
        self.python = Some(python.into());
        self
    }

    /// Use `uv` for a declared requirement instead of `uv` from `PATH`.
    #[must_use]
    pub fn with_uv(mut self, uv: impl Into<PathBuf>) -> Self {
        self.uv = Some(uv.into());
        self
    }

    /// Put `program` and `args` before the interpreter.
    ///
    /// This is where a caller composes the boundary: pass the `replen-sandbox-exec`
    /// profile argv the worker host built, ending with the launcher's `--`, and
    /// landlock and the network mode apply to the interpreter outside the audit
    /// hook. The room does not build a profile itself.
    #[must_use]
    pub fn with_launcher(mut self, program: impl Into<PathBuf>, args: Vec<OsString>) -> Self {
        self.launcher = Some((program.into(), args));
        self
    }

    /// Resolve `name` from `directory` instead of beside the declaring skill.
    #[must_use]
    pub fn with_dependency(mut self, name: SkillName, directory: impl Into<PathBuf>) -> Self {
        self.dependencies.insert(name, directory.into());
        self
    }

    /// Run `linter` over the skill's private copy and record its result.
    ///
    /// `program` is the linter's path, or its name on the host's `PATH`. The
    /// two linters are [`Linter::Ruff`] and [`Linter::Pyright`]; a spec that
    /// names neither runs none. A configured linter that is not installed is a
    /// [`TestStatus::Skipped`] result with the reason, never a pass.
    #[must_use]
    pub fn with_linter(mut self, linter: Linter, program: impl Into<PathBuf>) -> Self {
        self.linters.insert(linter, program.into());
        self
    }

    /// Bound every test at `timeout`; a longer test is an error carrying it.
    ///
    /// The bound is enforced inside the fresh interpreter with one interval
    /// timer per test, so the wait stays synchronous: there is no poll loop and
    /// no background job. The event carries whole milliseconds, so a non-zero
    /// bound under one millisecond is rounded up to one rather than disabling
    /// the timer; a zero bound disables it.
    #[must_use]
    pub const fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }
}

/// What one clean-room run proved.
#[derive(Debug, Clone)]
pub struct RoomReport {
    skill: SkillName,
    tests: Vec<RoomResult>,
    linters: Vec<RoomResult>,
    permissions: EffectivePermissions,
}

impl RoomReport {
    /// The skill the room ran.
    #[must_use]
    pub const fn skill(&self) -> &SkillName {
        &self.skill
    }

    /// Every test result, in the order the room ran it.
    ///
    /// One test is one event: the caller appends each result to the session's
    /// event log, which is the only log this crate touches.
    #[must_use]
    pub fn tests(&self) -> &[RoomResult] {
        &self.tests
    }

    /// Every configured linter's result, in [`Linter::ALL`] order.
    #[must_use]
    pub fn linters(&self) -> &[RoomResult] {
        &self.linters
    }

    /// Every result: the tests first, then the linters.
    pub fn results(&self) -> impl Iterator<Item = &RoomResult> {
        self.tests.iter().chain(self.linters.iter())
    }

    /// The permissions the room actually held after the intersection.
    #[must_use]
    pub const fn permissions(&self) -> &EffectivePermissions {
        &self.permissions
    }

    /// Whether every test and every configured linter passed.
    ///
    /// A failed test or linter reds the suite, and so does a skipped result:
    /// `docs/errors.md` rule 5 says a skip is not a pass, and a configured
    /// linter that did not run leaves the proof incomplete. A room-level refusal
    /// is an error from [`run`]; a report exists only when the room ran. A
    /// report with no test result is never clean: `all` over an empty suite is
    /// vacuously true, and a suite of zero tests is not evidence.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        !self.tests.is_empty() && self.results().all(RoomResult::is_passed)
    }
}

/// One result the clean room produced: a test, or a configured linter.
///
/// A result is the event a session records: its name, its [`TestStatus`], its
/// duration in whole milliseconds, and the typed [`TestRefusal`] when it did not
/// pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomResult {
    name: String,
    status: TestStatus,
    duration_ms: u64,
    refusal: Option<TestRefusal>,
}

impl RoomResult {
    const fn new(
        name: String,
        status: TestStatus,
        duration_ms: u64,
        refusal: Option<TestRefusal>,
    ) -> Self {
        Self {
            name,
            status,
            duration_ms,
            refusal,
        }
    }

    /// The `file::function` label, or the linter's name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The result's status, one of `pass`, `fail`, `error` and `skipped`.
    #[must_use]
    pub const fn status(&self) -> TestStatus {
        self.status
    }

    /// Whether the result passed. A skipped result did not.
    #[must_use]
    pub fn is_passed(&self) -> bool {
        self.status == TestStatus::Pass
    }

    /// How long the result took, in whole milliseconds.
    #[must_use]
    pub const fn duration_ms(&self) -> u64 {
        self.duration_ms
    }

    /// The typed refusal when the result did not pass.
    #[must_use]
    pub const fn refusal(&self) -> Option<&TestRefusal> {
        self.refusal.as_ref()
    }

    /// The refusal's one-line message, or the empty string for a pass.
    #[must_use]
    pub fn message(&self) -> String {
        self.refusal.as_ref().map_or_default(TestRefusal::message)
    }
}

/// The old name for [`RoomResult`], kept because S5.5b's report called a test a
/// `TestOutcome`.
pub type TestOutcome = RoomResult;

/// The status of one clean-room result.
///
/// The four words are the event's wire form: `pass`, `fail`, `error`,
/// `skipped`. `pass` is the only status that leaves a suite clean.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TestStatus {
    /// The test returned, or the linter exited zero.
    Pass,
    /// The test raised an assertion, or the linter reported a finding.
    Fail,
    /// The result could not complete: a timeout, or an exception that is not an
    /// assertion.
    Error,
    /// The result did not run because its tool is missing. A skip is not a
    /// pass.
    Skipped,
}

impl TestStatus {
    /// The status as the event spells it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
            Self::Error => "error",
            Self::Skipped => "skipped",
        }
    }

    /// Parse the event's spelling, which the bootstrap writes.
    fn parse(text: &str) -> Option<Self> {
        match text {
            "pass" => Some(Self::Pass),
            "fail" => Some(Self::Fail),
            "error" => Some(Self::Error),
            "skipped" => Some(Self::Skipped),
            _ => None,
        }
    }
}

/// Why a clean-room result did not pass.
///
/// The refusal carries the stable code and class from `docs/errors.md`, so a
/// session records the same shape the rest of the harness refuses with. The
/// message is one line; a traceback is not copied into it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TestRefusal {
    /// The test raised an assertion, or the linter reported a finding.
    Failed {
        /// What the interpreter or the linter said.
        message: String,
    },
    /// The result could not complete.
    Error {
        /// What the interpreter or the operating system said.
        message: String,
    },
    /// The test outlived the room's bound.
    Timeout {
        /// The bound the test exceeded, in whole milliseconds.
        bound_ms: u64,
    },
    /// The result did not run because its tool is missing.
    Unavailable {
        /// What is missing, and where the room looked.
        reason: String,
    },
}

impl TestRefusal {
    /// The stable, machine-readable code, from the set in `docs/errors.md`.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Failed { .. } | Self::Error { .. } => "gate.failed",
            Self::Timeout { .. } => "kernel.timeout",
            Self::Unavailable { .. } => "gate.cannot_run",
        }
    }

    /// The error class, as `docs/errors.md` defines it.
    #[must_use]
    pub const fn class(&self) -> &'static str {
        match self {
            Self::Unavailable { .. } => "needs-human",
            Self::Timeout { .. } => "retryable",
            Self::Failed { .. } | Self::Error { .. } => "terminal",
        }
    }

    /// The one-line message the event carries.
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::Failed { message } | Self::Error { message } => message.clone(),
            Self::Timeout { bound_ms } => {
                format!("the test exceeded the clean room's {bound_ms} ms bound")
            }
            Self::Unavailable { reason } => reason.clone(),
        }
    }
}

/// Why a clean-room run refused.
#[derive(Debug)]
pub enum CleanRoomError {
    /// The skill declares no `[python]` module, so there is nothing to run.
    NoPython {
        /// The skill.
        skill: SkillName,
    },
    /// The specification names no root for the temporary room.
    NoRoot {
        /// The skill.
        skill: SkillName,
    },
    /// The skill ships no file the clean room's test pattern collects.
    NoTest {
        /// The skill.
        skill: SkillName,
        /// The private skill directory that was searched.
        directory: PathBuf,
    },
    /// A collected test file defines no `test_*` function, so the run measured
    /// nothing.
    EmptySuite {
        /// The skill.
        skill: SkillName,
        /// The collected file, named in the declaration the author edits.
        file: PathBuf,
    },
    /// No Python 3.14 interpreter could be found.
    NoInterpreter {
        /// The skill.
        skill: SkillName,
        /// What was tried.
        detail: String,
    },
    /// A declared dependency is not beside the skill and was not overridden.
    MissingDependency {
        /// The skill.
        skill: SkillName,
        /// The dependency that could not be found.
        dependency: SkillName,
    },
    /// The copied declaration could not be parsed or the catalog refused it.
    Catalog {
        /// The skill.
        skill: SkillName,
        /// The parser's refusal.
        source: SkillError,
    },
    /// The shared test-file rule could not read the skill directory.
    TestFiles {
        /// The skill.
        skill: SkillName,
        /// The authoring surface's collection refusal.
        source: Box<AuthorError>,
    },
    /// A declared permission could not be resolved or met.
    Permission {
        /// The skill.
        skill: SkillName,
        /// The permission model's refusal.
        source: PermissionError,
    },
    /// The private overlay could not be prepared.
    Overlay {
        /// The skill.
        skill: SkillName,
        /// The overlay's refusal.
        source: OverlayError,
    },
    /// The skill or one of its dependencies was not installed.
    Install {
        /// The skill.
        skill: SkillName,
        /// What the install reported.
        detail: String,
    },
    /// The room's tree could not be created or read.
    Setup {
        /// The skill.
        skill: SkillName,
        /// The path involved.
        path: PathBuf,
        /// The operating system's reason.
        source: io::Error,
    },
    /// The fresh interpreter could not be started.
    Spawn {
        /// The skill.
        skill: SkillName,
        /// The operating system's reason.
        source: io::Error,
    },
    /// The module did not import without the session's state.
    SessionBound {
        /// The skill.
        skill: SkillName,
        /// The module or name that could not be imported.
        module: String,
        /// The interpreter's message.
        detail: String,
    },
    /// A free variable was captured from the session.
    Captured {
        /// The skill.
        skill: SkillName,
        /// The undefined name.
        name: String,
        /// The interpreter's message.
        detail: String,
    },
    /// An undeclared file, socket or process access occurred.
    Undeclared {
        /// The skill.
        skill: SkillName,
        /// The audited event, such as `open` or `socket.connect`.
        access: String,
        /// The path, endpoint or program the access named.
        subject: String,
    },
    /// The module or a test file failed to load for a reason that is not a
    /// captured variable or a session-bound import.
    Broken {
        /// The skill.
        skill: SkillName,
        /// The interpreter's message.
        detail: String,
    },
    /// The fresh interpreter ended without reporting a result.
    Crashed {
        /// The skill.
        skill: SkillName,
        /// The process status.
        status: String,
        /// The tail of its stderr.
        detail: String,
    },
    /// The temporary workspace could not be removed.
    Cleanup {
        /// The skill.
        skill: SkillName,
        /// The room root that remains.
        path: PathBuf,
        /// The removal failure, and the run's own failure when there was one.
        reason: String,
    },
}

impl CleanRoomError {
    /// The stable, machine-readable code, from the set in `docs/errors.md`.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Undeclared { .. } | Self::Permission { .. } => "permission.denied",
            Self::Catalog { source, .. } => source.code(),
            Self::TestFiles { source, .. } => source.code(),
            Self::Crashed { .. } => "kernel.crashed",
            Self::SessionBound { .. }
            | Self::Captured { .. }
            | Self::Broken { .. }
            | Self::NoPython { .. }
            | Self::NoTest { .. }
            | Self::EmptySuite { .. }
            | Self::MissingDependency { .. } => "schema.invalid",
            Self::NoRoot { .. }
            | Self::NoInterpreter { .. }
            | Self::Overlay { .. }
            | Self::Install { .. }
            | Self::Setup { .. }
            | Self::Spawn { .. }
            | Self::Cleanup { .. } => "internal.unexpected",
        }
    }

    /// The error class, as `docs/errors.md` defines it.
    ///
    /// `kernel.crashed` is retryable there and in
    /// [`crate::replen_errors::ErrorCode::class`]: the session survives a crashed kernel
    /// and a retry against the restored snapshot is the documented next action.
    #[must_use]
    pub fn class(&self) -> &'static str {
        match self {
            Self::TestFiles { source, .. } => source.class(),
            Self::Crashed { .. } => "retryable",
            Self::NoRoot { .. }
            | Self::NoInterpreter { .. }
            | Self::Catalog { .. }
            | Self::Overlay { .. }
            | Self::Install { .. }
            | Self::Setup { .. }
            | Self::Spawn { .. }
            | Self::Cleanup { .. } => "needs-human",
            _ => "terminal",
        }
    }
}

impl fmt::Display for CleanRoomError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoPython { skill } => write!(
                f,
                "skill `{skill}` ships no Python module, so there is nothing to prove in the clean \
                 room"
            ),
            Self::NoTest { skill, directory } => write!(
                f,
                "skill `{skill}` has no test file under {}; a clean-room proof needs one",
                directory.display()
            ),
            Self::EmptySuite { skill, file } => write!(
                f,
                "skill `{skill}` collected {} but it defines no `test_*` function; a clean-room \
                 suite of zero tests is not evidence",
                file.display()
            ),
            Self::NoRoot { skill } => write!(
                f,
                "skill `{skill}` has no clean-room root; pass the caller's session scratch with \
                 `RoomSpec::with_root`"
            ),
            Self::NoInterpreter { skill, detail } => {
                write!(f, "skill `{skill}` cannot run in the clean room: {detail}")
            }
            Self::MissingDependency { skill, dependency } => write!(
                f,
                "skill `{skill}` declares dependency `{dependency}`, which is not beside it and \
                 was not overridden"
            ),
            Self::Catalog { skill, source } => write!(
                f,
                "skill `{skill}` was refused by the catalog in the clean room: {source}"
            ),
            Self::TestFiles { skill, source } => write!(
                f,
                "skill `{skill}` could not collect its test files: {source}"
            ),
            Self::Permission { skill, source } => write!(
                f,
                "skill `{skill}` declares a permission the clean room cannot meet: {source}"
            ),
            Self::Overlay { skill, source } => write!(
                f,
                "skill `{skill}` could not be installed into the clean room: {source}"
            ),
            Self::Install { skill, detail } => {
                write!(
                    f,
                    "skill `{skill}` was not installed in the clean room: {detail}"
                )
            }
            Self::Setup {
                skill,
                path,
                source,
            } => write!(
                f,
                "cannot prepare the clean room for skill `{skill}` at {}: {source}",
                path.display()
            ),
            Self::Spawn { skill, source } => write!(
                f,
                "cannot start the clean-room interpreter for skill `{skill}`: {source}"
            ),
            Self::SessionBound {
                skill,
                module,
                detail,
            } => write_session(f, skill, module, detail),
            Self::Captured {
                skill,
                name,
                detail,
            } => write_captured(f, skill, name, detail),
            Self::Undeclared {
                skill,
                access,
                subject,
            } => write_undeclared(f, skill, access, subject),
            Self::Broken { skill, detail } => {
                write!(f, "skill `{skill}` did not run in the clean room: {detail}")
            }
            Self::Crashed {
                skill,
                status,
                detail,
            } => write!(
                f,
                "skill `{skill}` ended in the clean room with {status}: {detail}"
            ),
            Self::Cleanup {
                skill,
                path,
                reason,
            } => write_cleanup(f, skill, path, reason),
        }
    }
}

/// The session-bound refusal, which may or may not name a module.
fn write_session(
    f: &mut fmt::Formatter<'_>,
    skill: &SkillName,
    module: &str,
    detail: &str,
) -> fmt::Result {
    if module.is_empty() {
        write!(
            f,
            "skill `{skill}` does not import without session state: {detail}"
        )
    } else {
        write!(
            f,
            "skill `{skill}` does not import without session state: `{module}` is not a declared \
             dependency ({detail})"
        )
    }
}

/// The captured-variable refusal.
fn write_captured(
    f: &mut fmt::Formatter<'_>,
    skill: &SkillName,
    name: &str,
    detail: &str,
) -> fmt::Result {
    write!(
        f,
        "skill `{skill}` captured `{name}` from outside the clean room; a free variable from the \
         session cannot be tested ({detail})"
    )
}

/// The undeclared-access refusal.
fn write_undeclared(
    f: &mut fmt::Formatter<'_>,
    skill: &SkillName,
    access: &str,
    subject: &str,
) -> fmt::Result {
    write!(
        f,
        "skill `{skill}` performed undeclared `{access}` on `{subject}`; the clean room grants \
         only the declarations in SKILL.toml"
    )
}

/// The cleanup refusal, which names the path that remains.
fn write_cleanup(
    f: &mut fmt::Formatter<'_>,
    skill: &SkillName,
    path: &Path,
    reason: &str,
) -> fmt::Result {
    write!(
        f,
        "the clean room for skill `{skill}` at {} could not be removed: {reason}",
        path.display()
    )
}

impl std::error::Error for CleanRoomError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Catalog { source, .. } => Some(source),
            Self::TestFiles { source, .. } => Some(source.as_ref()),
            Self::Permission { source, .. } => Some(source),
            Self::Overlay { source, .. } => Some(source),
            Self::Setup { source, .. } | Self::Spawn { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// The temporary tree one run owns.
#[derive(Debug)]
struct Room {
    root: Option<PathBuf>,
    workspace: PathBuf,
    catalog: PathBuf,
    session: PathBuf,
    private: PathBuf,
    skill: SkillName,
}

/// The production resolver, named so `Room::create_with` can take a
/// higher-ranked function pointer rather than a generic `FnOnce`.
fn canonical_root(root: &Path) -> io::Result<PathBuf> {
    fs::canonicalize(root)
}

impl Room {
    /// Create a room at `root`, which must not exist.
    fn create(root: &Path, skill: &SkillName) -> Result<Self, CleanRoomError> {
        Self::create_with(root, skill, canonical_root)
    }

    /// Create a room, resolving `root` with `canonicalize`.
    ///
    /// The resolver is a parameter because a canonicalize failure after
    /// `fs::create_dir` is the one setup failure a test cannot provoke on a
    /// healthy filesystem: the directory exists and belongs to the test, so
    /// `realpath` succeeds. The failure path is exercised with a refusing
    /// resolver; the room must not outlive it.
    fn create_with(
        root: &Path,
        skill: &SkillName,
        canonicalize: fn(&Path) -> io::Result<PathBuf>,
    ) -> Result<Self, CleanRoomError> {
        if root.exists() {
            return Err(CleanRoomError::Setup {
                skill: skill.clone(),
                path: root.to_path_buf(),
                source: io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "the clean-room root already exists",
                ),
            });
        }
        if let Some(parent) = root.parent()
            && let Err(source) = fs::create_dir_all(parent)
        {
            return Err(CleanRoomError::Setup {
                skill: skill.clone(),
                path: parent.to_path_buf(),
                source,
            });
        }
        fs::create_dir(root).map_err(|source| CleanRoomError::Setup {
            skill: skill.clone(),
            path: root.to_path_buf(),
            source,
        })?;
        let canonical = match canonicalize(root) {
            Ok(canonical) => canonical,
            Err(source) => {
                // The root exists because this call made it. A setup refusal
                // must not leave a fixture behind, and the room is not built
                // yet, so its Drop cannot be the cleanup.
                let source = match fs::remove_dir_all(root) {
                    Ok(()) => source,
                    Err(removal) => io::Error::other(format!(
                        "{source}; and the directory could not be removed: {removal}"
                    )),
                };
                return Err(CleanRoomError::Setup {
                    skill: skill.clone(),
                    path: root.to_path_buf(),
                    source,
                });
            }
        };
        Ok(Self {
            root: Some(canonical.clone()),
            workspace: canonical.join("workspace"),
            catalog: canonical.join("catalog"),
            session: canonical.join("session"),
            private: canonical.join("private"),
            skill: skill.clone(),
        })
    }

    fn root(&self) -> &Path {
        self.root.as_deref().unwrap_or_else(|| Path::new(""))
    }

    fn workspace(&self) -> &Path {
        &self.workspace
    }

    fn catalog_skills(&self) -> PathBuf {
        self.catalog.join("skills")
    }

    fn session(&self) -> &Path {
        &self.session
    }

    fn private(&self) -> &Path {
        &self.private
    }

    /// Remove the tree, leaving the guard unable to try again.
    fn remove(&mut self) -> io::Result<()> {
        let Some(root) = self.root.take() else {
            return Ok(());
        };
        match fs::remove_dir_all(&root) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        if let Some(root) = self.root.take()
            && let Err(error) = fs::remove_dir_all(&root)
        {
            if error.kind() == io::ErrorKind::NotFound {
                return;
            }
            if std::thread::panicking() {
                eprintln!(
                    "replen-skills: left the clean room for `{}` at {} behind: {error}",
                    self.skill,
                    root.display()
                );
            } else {
                panic!(
                    "cannot remove the clean room for `{}` at {}: {error}",
                    self.skill,
                    root.display()
                );
            }
        }
    }
}

/// Everything the child needs, bundled so the spawn is one argument.
struct Launch<'a> {
    room: &'a Room,
    spec: &'a RoomSpec,
    skill: &'a SkillName,
    python: &'a Path,
    module: &'a str,
    sys_path: &'a [PathBuf],
    tests: &'a [PathBuf],
    effective: &'a EffectivePermissions,
}

/// The child's report, still in the protocol's shape.
struct Child {
    parsed: ChildOutcome,
    status: String,
    stderr: String,
}

#[derive(Default)]
struct ChildOutcome {
    tests: Vec<ParsedTest>,
    denied: Option<(String, String)>,
    fatal: Option<Fatal>,
    done: bool,
}

struct ParsedTest {
    result: RoomResult,
    classification: String,
    field: String,
}

enum Fatal {
    SessionBound { module: String, detail: String },
    Captured { name: String, detail: String },
    Syntax { detail: String },
    Empty { file: String },
    Failed { detail: String },
}

/// Run one skill inside an already-created room.
fn prepare(
    skill: &Skill,
    spec: &RoomSpec,
    room: &Room,
) -> Result<(Catalog, EffectivePermissions, PathBuf), CleanRoomError> {
    let name = skill.name().clone();
    for directory in [room.workspace(), &room.catalog, &room.catalog_skills()] {
        fs::create_dir_all(directory).map_err(|source| CleanRoomError::Setup {
            skill: name.clone(),
            path: directory.to_path_buf(),
            source,
        })?;
    }

    let mut seen = BTreeMap::new();
    stage(
        skill.directory(),
        &name,
        &name,
        spec,
        &room.catalog_skills(),
        &mut seen,
    )?;

    let catalog =
        Catalog::load(&Layers::new().with_global(room.catalog_skills())).map_err(|source| {
            CleanRoomError::Catalog {
                skill: name.clone(),
                source,
            }
        })?;
    let declared = catalog
        .show(name.as_str())
        .ok_or_else(|| CleanRoomError::Install {
            skill: name.clone(),
            detail: format!("the copied skill `{name}` was not installed by the catalog"),
        })?;

    let declared_set = PermissionSet::from_skill(declared.permissions(), room.workspace())
        .map_err(|source| CleanRoomError::Permission {
            skill: name.clone(),
            source,
        })?;
    let caller = spec
        .caller
        .clone()
        .unwrap_or_else(|| default_caller(room.workspace()));
    let effective =
        declared_set
            .intersect(&caller)
            .map_err(|source| CleanRoomError::Permission {
                skill: name.clone(),
                source,
            })?;

    let python = match &spec.python {
        Some(python) => python.clone(),
        None => interpreter(&name)?,
    };
    Ok((catalog, effective, python))
}

fn execute(skill: &Skill, spec: &RoomSpec, room: &Room) -> Result<RoomReport, CleanRoomError> {
    let name = skill.name().clone();
    let (catalog, effective, python) = prepare(skill, spec, room)?;
    let declared = catalog
        .show(name.as_str())
        .ok_or_else(|| CleanRoomError::Install {
            skill: name.clone(),
            detail: format!("the copied skill `{name}` was not installed by the catalog"),
        })?;
    let mut overlay_spec = OverlaySpec::new(room.session(), &python);
    if let Some(uv) = &spec.uv {
        overlay_spec = overlay_spec.with_uv(uv);
    }
    let overlays =
        Overlays::start(&overlay_spec, &catalog, &ReservedNamespaces::new()).map_err(|source| {
            CleanRoomError::Overlay {
                skill: name.clone(),
                source,
            }
        })?;
    if let Some(detail) = failed_notices(overlays.notices()) {
        return Err(CleanRoomError::Install {
            skill: name,
            detail,
        });
    }
    let pinned = overlays
        .pin(room.private())
        .map_err(|source| CleanRoomError::Overlay {
            skill: name.clone(),
            source,
        })?;
    let Some(bound) = pinned.skills().iter().find(|skill| skill.name() == &name) else {
        return Err(CleanRoomError::Install {
            skill: name.clone(),
            detail: "the skill was not installed; see the overlay notices".to_owned(),
        });
    };
    let collected = author::test_files(bound.directory())
        .map_err(|source| test_files_error(&name, source, bound.directory(), skill.directory()))?;
    if collected.is_empty() {
        return Err(CleanRoomError::NoTest {
            skill: name.clone(),
            directory: skill.directory().to_path_buf(),
        });
    }

    let sys_path = private_sys_path(&pinned, &name);
    let module = declared.python().map_or("", |python| python.module());
    let child = launch(&Launch {
        room,
        spec,
        skill: &name,
        python: &python,
        module,
        sys_path: &sys_path,
        tests: &collected,
        effective: &effective,
    })?;
    let tests = evaluate(&name, child, bound.directory(), skill.directory())?;
    let linters = run_linters(spec, bound.directory(), room.workspace());
    Ok(RoomReport {
        skill: name,
        tests,
        linters,
        permissions: effective,
    })
}

/// Run every configured linter over the skill's private copy.
///
/// A linter is host tooling, not skill code: it reads the private copy and
/// never imports the skill, and its environment is the same allowlist the room
/// gives the interpreter so the session's variables do not reach it. Its exit
/// status is the result: zero is `pass`, a non-zero status is `fail` with the
/// linter's own words, and a program that is not installed is `skipped` with
/// the path the room looked at.
fn run_linters(spec: &RoomSpec, directory: &Path, workspace: &Path) -> Vec<RoomResult> {
    let mut results = Vec::new();
    for (linter, program) in &spec.linters {
        let started = Instant::now();
        let mut command = Command::new(program);
        if *linter == Linter::Ruff {
            command.arg("check");
        }
        command
            .arg(directory)
            .current_dir(directory)
            .env_clear()
            .env(
                "PATH",
                std::env::var_os("PATH").unwrap_or_else(|| OsString::from("/usr/bin:/bin")),
            )
            .env("HOME", workspace)
            .env("TMPDIR", workspace)
            .env("LANG", "C.UTF-8")
            .env("LC_ALL", "C.UTF-8");
        let name = linter.as_str().to_owned();
        let result = match command.output() {
            Ok(output) if output.status.success() => {
                RoomResult::new(name, TestStatus::Pass, elapsed(started), None)
            }
            Ok(output) => RoomResult::new(
                name,
                TestStatus::Fail,
                elapsed(started),
                Some(TestRefusal::Failed {
                    message: event_message(&format!(
                        "{}: {}",
                        output.status,
                        linter_detail(&output)
                    )),
                }),
            ),
            Err(error) if error.kind() == io::ErrorKind::NotFound => RoomResult::new(
                name,
                TestStatus::Skipped,
                elapsed(started),
                Some(TestRefusal::Unavailable {
                    reason: event_message(&format!(
                        "`{}` is not installed at {}",
                        linter.as_str(),
                        program.display()
                    )),
                }),
            ),
            Err(error) => RoomResult::new(
                name,
                TestStatus::Error,
                elapsed(started),
                Some(TestRefusal::Error {
                    message: event_message(&error.to_string()),
                }),
            ),
        };
        results.push(result);
    }
    results
}

/// The elapsed milliseconds, saturating rather than wrapping.
fn elapsed(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// The whole-millisecond bound the child arms.
///
/// A non-zero sub-millisecond bound rounds up to one, because zero is the
/// protocol's word for "no bound" and a 500-microsecond bound must not become
/// an unbounded test. Zero stays zero.
fn bound_millis(timeout: Duration) -> u64 {
    if timeout.is_zero() {
        return 0;
    }
    u64::try_from(timeout.as_millis().max(1)).unwrap_or(u64::MAX)
}

/// The linter's own words, stderr first and stdout when stderr is empty.
///
/// A linter prints several lines; an event message is one printable-ASCII line
/// of at most [`MAX_MESSAGE_LEN`], the same bound `docs/errors.md` puts on a
/// refusal. The finding is still the linter's, normalised rather than quoted
/// verbatim.
fn linter_detail(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let detail = if stderr.trim().is_empty() {
        String::from_utf8_lossy(&output.stdout).into_owned()
    } else {
        stderr.into_owned()
    };
    if detail.trim().is_empty() {
        String::from("the linter reported no detail")
    } else {
        event_message(&detail)
    }
}

/// One printable-ASCII line, at most [`MAX_MESSAGE_LEN`] characters.
///
/// This is the `message` shape `docs/errors.md` states for a refusal: the event
/// carries no line break and no character the wire cannot spell. Whitespace is
/// collapsed, a non-printable or non-ASCII character becomes `?`, and a longer
/// line is cut with `...` so the result never exceeds the bound.
fn event_message(text: &str) -> String {
    let mut line = String::new();
    for word in text.split_whitespace() {
        if !line.is_empty() {
            line.push(' ');
        }
        for character in word.chars() {
            line.push(if character.is_ascii_graphic() {
                character
            } else {
                '?'
            });
        }
    }
    if line.chars().count() <= MAX_MESSAGE_LEN {
        return line;
    }
    let mut capped: String = line.chars().take(MAX_MESSAGE_LEN - 3).collect();
    capped.push_str("...");
    capped
}

/// Copy the root skill and its declared dependency closure into the room.
fn stage(
    source: &Path,
    name: &SkillName,
    root: &SkillName,
    spec: &RoomSpec,
    catalog_skills: &Path,
    seen: &mut BTreeMap<SkillName, PathBuf>,
) -> Result<(), CleanRoomError> {
    if let Some(existing) = seen.get(name) {
        if existing != source {
            return Err(CleanRoomError::Install {
                skill: root.clone(),
                detail: format!(
                    "two directories declare `{name}`: {} and {}",
                    existing.display(),
                    source.display()
                ),
            });
        }
        return Ok(());
    }
    let destination = catalog_skills.join(name.as_str());
    copy_tree(source, &destination).map_err(|source_error| CleanRoomError::Setup {
        skill: root.clone(),
        path: source.to_path_buf(),
        source: source_error,
    })?;
    let parsed = manifest::parse(&destination.join(MANIFEST), Layer::Global).map_err(|source| {
        CleanRoomError::Catalog {
            skill: root.clone(),
            source,
        }
    })?;
    seen.insert(name.clone(), source.to_path_buf());
    for dependency in parsed.dependencies() {
        let candidate = spec
            .dependencies
            .get(dependency)
            .cloned()
            .or_else(|| {
                source
                    .parent()
                    .map(|parent| parent.join(dependency.as_str()))
            })
            .filter(|path| path.is_dir())
            .ok_or_else(|| CleanRoomError::MissingDependency {
                skill: root.clone(),
                dependency: dependency.clone(),
            })?;
        stage(&candidate, dependency, root, spec, catalog_skills, seen)?;
    }
    Ok(())
}

/// Copy one skill tree, skipping bytecode and links the way the overlay does.
fn copy_tree(source: &Path, destination: &Path) -> io::Result<()> {
    fs::create_dir_all(destination)?;
    let entries = fs::read_dir(source)?;
    let mut entries: Vec<fs::DirEntry> = entries.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let name = entry.file_name();
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            if name == OsStr::new("__pycache__") {
                continue;
            }
            copy_tree(&entry.path(), &destination.join(&name))?;
        } else if file_type.is_file() {
            if matches!(
                entry.path().extension(),
                Some(extension) if extension == OsStr::new("pyc") || extension == OsStr::new("pyo")
            ) {
                continue;
            }
            fs::copy(entry.path(), destination.join(&name))?;
        }
        // A symlink is not copied. The overlay refuses one too: a link in the
        // private root would point at a file the room did not declare.
    }
    Ok(())
}

/// The caller's default profile: the workspace, with network and subprocess.
fn default_caller(workspace: &Path) -> PermissionSet {
    PermissionSet::empty()
        .write(workspace)
        .with_network(crate::replen_skills::HostPermission::Allowed)
        .with_subprocess(crate::replen_skills::HostPermission::Allowed)
}

/// The pinned skill directories, the root's first.
fn private_sys_path(pinned: &PinnedOverlays, root: &SkillName) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(bound) = pinned.skills().iter().find(|skill| skill.name() == root) {
        paths.extend(bound.sys_path());
    }
    for bound in pinned.skills() {
        if bound.name() != root {
            paths.extend(bound.sys_path());
        }
    }
    paths
}

/// The notices that mean a skill in the closure did not install.
fn failed_notices(notices: &[Notice]) -> Option<String> {
    let failures: Vec<String> = notices
        .iter()
        .filter(|notice| {
            matches!(
                notice.kind(),
                NoticeKind::InstallFailed | NoticeKind::Collision | NoticeKind::Untrusted
            )
        })
        .map(ToString::to_string)
        .collect();
    (!failures.is_empty()).then(|| failures.join("; "))
}

/// Start the fresh interpreter and collect its lines.
fn launch(launch: &Launch<'_>) -> Result<Child, CleanRoomError> {
    let (read, write) = permission_paths(launch.effective);
    let mut command = if let Some((program, args)) = &launch.spec.launcher {
        let mut command = Command::new(program);
        command.args(args);
        command.arg(launch.python);
        command
    } else {
        Command::new(launch.python)
    };
    command
        .arg("-I")
        .arg("-B")
        .arg("-X")
        .arg("utf8")
        .arg("-c")
        .arg(BOOTSTRAP)
        .current_dir(launch.room.workspace())
        .env_clear()
        .env("REPLEN_CLEANROOM_WORKSPACE", launch.room.workspace())
        .env("REPLEN_CLEANROOM_READ", join_paths(&read))
        .env("REPLEN_CLEANROOM_WRITE", join_paths(&write))
        .env("REPLEN_CLEANROOM_PRIVATE", join_paths(launch.sys_path))
        .env("REPLEN_CLEANROOM_SYS_PATH", join_paths(launch.sys_path))
        .env("REPLEN_CLEANROOM_TESTS", join_paths(launch.tests))
        .env("REPLEN_CLEANROOM_MODULE", launch.module)
        .env("REPLEN_CLEANROOM_SKILL", launch.skill.as_str())
        .env(
            TIMEOUT_ENV,
            launch
                .spec
                .timeout
                .map_or_default(|timeout| bound_millis(timeout).to_string()),
        )
        .env(
            "REPLEN_CLEANROOM_NETWORK",
            if launch.effective.granted().network() {
                "1"
            } else {
                "0"
            },
        )
        .env(
            "REPLEN_CLEANROOM_SUBPROCESS",
            if launch.effective.granted().subprocess() {
                "1"
            } else {
                "0"
            },
        )
        .env("HOME", launch.room.workspace())
        .env("TMPDIR", launch.room.workspace())
        .env("LANG", "C.UTF-8")
        .env("LC_ALL", "C.UTF-8");
    if launch.effective.granted().subprocess() {
        command.env("PATH", "/usr/bin:/bin");
    }
    let output = command.output().map_err(|source| CleanRoomError::Spawn {
        skill: launch.skill.clone(),
        source,
    })?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = cap(&String::from_utf8_lossy(&output.stderr), STDERR_MAX_CHARS);
    Ok(Child {
        parsed: parse_output(&stdout),
        status: output.status.to_string(),
        stderr,
    })
}

/// Read every result line the child wrote.
fn parse_output(text: &str) -> ChildOutcome {
    let mut outcome = ChildOutcome::default();
    for line in text.lines() {
        let Some(rest) = line.strip_prefix(MARKER) else {
            continue;
        };
        let fields: Vec<&str> = rest.split('\t').collect();
        match fields.first().copied() {
            Some("denied") if fields.len() == 3 => {
                if outcome.denied.is_none() {
                    outcome.denied = Some((fields[1].to_owned(), fields[2].to_owned()));
                }
            }
            Some("fatal") if fields.len() == 4 => {
                if outcome.fatal.is_none() {
                    outcome.fatal = Some(fatal(fields[1], fields[2], fields[3]));
                }
            }
            Some("test") if fields.len() == 7 => {
                let status = TestStatus::parse(fields[1]).unwrap_or(TestStatus::Error);
                let duration = fields[3].parse::<u64>().unwrap_or(0);
                let classification = fields[4].to_owned();
                let detail = fields[5].to_owned();
                let message = event_message(fields[6]);
                let refusal = match status {
                    TestStatus::Pass => None,
                    TestStatus::Fail => Some(TestRefusal::Failed { message }),
                    TestStatus::Error if classification == "timeout" => {
                        Some(TestRefusal::Timeout {
                            bound_ms: detail.parse::<u64>().unwrap_or(0),
                        })
                    }
                    TestStatus::Error => Some(TestRefusal::Error { message }),
                    TestStatus::Skipped => Some(TestRefusal::Unavailable { reason: message }),
                };
                outcome.tests.push(ParsedTest {
                    result: RoomResult::new(fields[2].to_owned(), status, duration, refusal),
                    classification,
                    field: detail,
                });
            }
            Some("done") => outcome.done = true,
            _ => {}
        }
    }
    outcome
}

/// One fatal line, in the typed shape the error enum uses.
fn fatal(kind: &str, field: &str, detail: &str) -> Fatal {
    match kind {
        "session_bound" => Fatal::SessionBound {
            module: field.to_owned(),
            detail: detail.to_owned(),
        },
        "captured" => Fatal::Captured {
            name: field.to_owned(),
            detail: detail.to_owned(),
        },
        "syntax" => Fatal::Syntax {
            detail: detail.to_owned(),
        },
        "empty" => Fatal::Empty {
            file: field.to_owned(),
        },
        _ => Fatal::Failed {
            detail: detail.to_owned(),
        },
    }
}

/// Turn the child's report into the typed outcome.
///
/// A test that fails is a [`TestStatus::Fail`] result, not a room-level error:
/// the suite reds through [`RoomReport::is_clean`], and every test in the run
/// keeps its event. A test that captures a session name or performs an
/// undeclared access is still the room refusing the skill, because that is the
/// property S5.5b proves.
fn evaluate(
    skill: &SkillName,
    child: Child,
    private: &Path,
    declared: &Path,
) -> Result<Vec<RoomResult>, CleanRoomError> {
    let Child {
        parsed,
        status,
        stderr,
    } = child;
    if let Some((access, subject)) = parsed.denied {
        return Err(CleanRoomError::Undeclared {
            skill: skill.clone(),
            access,
            subject,
        });
    }
    if let Some(fatal) = parsed.fatal {
        return Err(match fatal {
            Fatal::SessionBound { module, detail } => CleanRoomError::SessionBound {
                skill: skill.clone(),
                module,
                detail,
            },
            Fatal::Captured { name, detail } => CleanRoomError::Captured {
                skill: skill.clone(),
                name,
                detail,
            },
            Fatal::Empty { file } => CleanRoomError::EmptySuite {
                skill: skill.clone(),
                file: declared_path(Path::new(&file), private, declared),
            },
            Fatal::Syntax { detail } | Fatal::Failed { detail } => CleanRoomError::Broken {
                skill: skill.clone(),
                detail,
            },
        });
    }
    let mut outcomes = Vec::new();
    for test in parsed.tests {
        if !test.result.is_passed() {
            match test.classification.as_str() {
                "session_bound" => {
                    return Err(CleanRoomError::SessionBound {
                        skill: skill.clone(),
                        module: test.field,
                        detail: test.result.message(),
                    });
                }
                "captured" => {
                    return Err(CleanRoomError::Captured {
                        skill: skill.clone(),
                        name: test.field,
                        detail: test.result.message(),
                    });
                }
                "undeclared" => {
                    return Err(CleanRoomError::Undeclared {
                        skill: skill.clone(),
                        access: test.field,
                        subject: test.result.message(),
                    });
                }
                _ => {}
            }
        }
        outcomes.push(test.result);
    }
    if !parsed.done {
        return Err(CleanRoomError::Crashed {
            skill: skill.clone(),
            status,
            detail: stderr,
        });
    }
    Ok(outcomes)
}

/// Rewrite a path under the room's private copy to the declaration an author
/// edits.
///
/// The room removes its tree before the refusal is read, so a private path
/// would name a file that no longer exists. `NoTest` already names the
/// declaration; this is the same rule for a path the shared rule reported.
fn declared_path(path: &Path, private: &Path, declared: &Path) -> PathBuf {
    path.strip_prefix(private)
        .map_or_else(|_| path.to_path_buf(), |relative| declared.join(relative))
}

/// The typed [`CleanRoomError::TestFiles`], with its path rewritten to the
/// declaration.
///
/// The shared rule is given the pinned copy, which the room removes before the
/// error is read; a refusal that named that copy would name a file the author
/// cannot open. `NoTest` already names the declaration, and this is the same
/// rule for the path inside the authoring error.
fn test_files_error(
    skill: &SkillName,
    source: AuthorError,
    private: &Path,
    declared: &Path,
) -> CleanRoomError {
    let source = match source {
        AuthorError::Read { path, source } => AuthorError::Read {
            path: declared_path(&path, private, declared),
            source,
        },
        other => other,
    };
    CleanRoomError::TestFiles {
        skill: skill.clone(),
        source: Box::new(source),
    }
}

/// Split the effective set into the read and write paths the child enforces.
fn permission_paths(effective: &EffectivePermissions) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut read = Vec::new();
    let mut write = Vec::new();
    for permission in effective.granted().filesystem() {
        match permission.access() {
            Access::Read => read.push(permission.path().to_path_buf()),
            Access::Write => write.push(permission.path().to_path_buf()),
        }
    }
    (read, write)
}

/// Join paths for one environment value; a newline separates them.
fn join_paths(paths: &[PathBuf]) -> OsString {
    let mut joined = OsString::new();
    for (index, path) in paths.iter().enumerate() {
        if index > 0 {
            joined.push("\n");
        }
        joined.push(path.as_os_str());
    }
    joined
}

/// The reason a cleanup failure carries, with the run's own failure when there
/// was one.
fn cleanup_reason(outcome: &Result<RoomReport, CleanRoomError>, error: &io::Error) -> String {
    match outcome {
        Ok(_) => error.to_string(),
        Err(cause) => format!("{cause}; and the temporary workspace could not be removed: {error}"),
    }
}

/// The probe every interpreter must pass: report the version, then fail unless
/// it is Python 3.14 or newer.
const VERSION_PROBE: &str = "import sys; print('%d.%d.%d' % sys.version_info[:3]); \
     raise SystemExit(0 if sys.version_info >= (3, 14) else 1)";

/// The Python 3.14 interpreter the room runs.
///
/// `REPLEN_PYTHON` is checked like the two fixed candidates: an interpreter older
/// than 3.14 is refused here as [`CleanRoomError::NoInterpreter`], naming the
/// path and the version it reported, rather than being used and failing later
/// as a crash.
fn interpreter(skill: &SkillName) -> Result<PathBuf, CleanRoomError> {
    if let Some(named) = std::env::var_os(PYTHON_ENV) {
        let path = PathBuf::from(named);
        return match probe(&path) {
            Ok(_) => Ok(path),
            Err(reason) => Err(CleanRoomError::NoInterpreter {
                skill: skill.clone(),
                detail: format!("`{PYTHON_ENV}` names {}; {reason}", path.display()),
            }),
        };
    }
    let mut tried = Vec::new();
    for candidate in [Path::new("/usr/bin/python3"), Path::new("python3")] {
        match probe(candidate) {
            Ok(_) => {
                let path = resolve_candidate(candidate, std::env::var_os("PATH").as_deref())
                    .unwrap_or_else(|| candidate.to_path_buf());
                return Ok(path);
            }
            Err(reason) => tried.push(format!("`{}`: {reason}", candidate.display())),
        }
    }
    Err(CleanRoomError::NoInterpreter {
        skill: skill.clone(),
        detail: format!(
            "none of `{PYTHON_ENV}`, `/usr/bin/python3` or `python3` is a Python 3.14 \
             interpreter: {}",
            tried.join("; ")
        ),
    })
}

/// Resolve an interpreter candidate to an absolute path before the child is
/// launched with an emptied environment. A bare command name such as
/// `python3` would otherwise depend on whether the spawn path still carries
/// the caller's `PATH`.
fn resolve_candidate(candidate: &Path, path: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    if candidate.is_absolute() || candidate.components().count() > 1 {
        return std::fs::canonicalize(candidate)
            .ok()
            .or_else(|| Some(candidate.to_path_buf()));
    }
    let path = path?;
    for directory in std::env::split_paths(path) {
        let entry = directory.join(candidate);
        let Ok(metadata) = std::fs::metadata(&entry) else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o111 == 0 {
                continue;
            }
        }
        return std::fs::canonicalize(&entry).ok().or(Some(entry));
    }
    None
}

/// What one candidate reported, or why it cannot be used.
fn probe(path: &Path) -> Result<String, String> {
    let output = Command::new(path)
        .arg("-c")
        .arg(VERSION_PROBE)
        .output()
        .map_err(|error| format!("it could not be run: {error}"))?;
    let version = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if output.status.success() && !version.is_empty() {
        return Ok(version);
    }
    if version.is_empty() {
        Err(format!(
            "it reported no version (it exited with {})",
            output.status
        ))
    } else {
        Err(format!("it is Python {version}, not 3.14"))
    }
}

/// Bound one message, keeping the start.
fn cap(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let mut capped: String = text.chars().take(limit).collect();
    capped.push_str("...");
    capped
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use crate::replen_testkit::TempDir;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// The description every fixture carries; the catalog's "says when" rule.
    const DESCRIPTION: &str = "Use when a clean room test runs, so the room is proven.";

    /// Set on the child of a test that must change its own environment.
    ///
    /// Edition 2024 makes `std::env::set_var` unusable here (the workspace
    /// forbids its keyword), so the two environment tests plant their variable
    /// in a re-executed copy of the test binary instead.
    const CHILD_ENV: &str = "REPLEN_CLEANROOM_TEST_CHILD";

    /// The session variable the linter test plants.
    const SESSION_ENV: &str = "REPLEN_SESSION";

    /// Re-run this test binary filtered to `name`, with `env` set.
    fn rerun(name: &str, env: &[(&str, &OsStr)]) -> Result<Output, Box<dyn std::error::Error>> {
        let mut command = Command::new(std::env::current_exe()?);
        command.arg(name).arg("--nocapture").env(CHILD_ENV, "1");
        for (key, value) in env {
            command.env(key, value);
        }
        Ok(command.output()?)
    }

    /// A stand-in interpreter that reports `version` and exits with `status`.
    ///
    /// Installed, not written: the room execs this program, and a launcher
    /// this process wrote holds a write descriptor on the executed inode that
    /// a sibling test thread's `fork` inherits - the exec then fails with
    /// `ETXTBSY`. See [`crate::replen_testkit::executable`].
    fn write_python_stub(
        fixture: &TempDir,
        version: &str,
        status: i32,
    ) -> Result<PathBuf, Box<dyn std::error::Error>> {
        crate::replen_testkit::executable::install(
            fixture,
            "python",
            &format!("#!/bin/sh\nprintf '%s\\n' '{version}'\nexit {status}\n"),
        )
    }

    /// Write one fixture skill and parse it from the global layer.
    fn write_skill(
        root: &Path,
        name: &str,
        permissions: &str,
        dependencies: &[&str],
        requirements: &[&str],
        source: Option<&str>,
        test: Option<&str>,
    ) -> Result<Skill, Box<dyn std::error::Error>> {
        let directory = root.join(name);
        fs::create_dir_all(&directory)?;
        let module = name.replace('-', "_");
        let mut manifest = format!(
            "[skill]\n\
             name = \"{name}\"\n\
             version = \"0.1.0\"\n\
             description = \"{DESCRIPTION}\"\n\
             category = \"test\"\n\
             visibility = \"internal\"\n\
             activation = \"manual\"\n\
             instructions = \"\"\"\n\
             Run the test in the clean room.\n\
             \"\"\"\n"
        );
        if !dependencies.is_empty() {
            let names: Vec<String> = dependencies
                .iter()
                .map(|dep| format!("\"{dep}\""))
                .collect();
            writeln!(manifest, "dependencies = [{}]", names.join(", "))?;
        }
        if source.is_some() {
            writeln!(manifest, "\n[python]\nmodule = \"{module}\"\npure = false")?;
            if !requirements.is_empty() {
                let pins: Vec<String> = requirements
                    .iter()
                    .map(|requirement| format!("\"{requirement}\""))
                    .collect();
                writeln!(manifest, "requirements = [{}]", pins.join(", "))?;
            }
        }
        if !permissions.is_empty() {
            manifest.push_str("\n[permissions]\n");
            manifest.push_str(permissions);
            manifest.push('\n');
        }
        fs::write(directory.join(MANIFEST), manifest)?;
        if let Some(source) = source {
            fs::write(directory.join(format!("{module}.py")), source)?;
        }
        if let Some(test) = test {
            fs::write(directory.join(format!("test_{module}.py")), test)?;
        }
        Ok(manifest::parse(&directory.join(MANIFEST), Layer::Global)?)
    }

    fn run_in(skill: &Skill, root: &Path) -> Result<RoomReport, CleanRoomError> {
        run(skill, root)
    }

    /// Run one skill with its root inside the test's fixture.
    fn run_fixture(skill: &Skill, fixture: &TempDir) -> Result<RoomReport, CleanRoomError> {
        run(skill, fixture.join("room"))
    }

    /// A module whose one function is JSON in, JSON out.
    const PURE_MODULE: &str =
        "def run(args):\n    return {\"value\": args.get(\"value\", 0) + 1}\n";

    /// The test that proves it.
    const PURE_TEST: &str = "from pure_skill import run\n\n\ndef test_run_adds_one():\n    assert run({\"value\": 1})[\"value\"] == 2\n";

    #[test]
    fn cleanroom_a_pure_function_passes() -> TestResult {
        let fixture = TempDir::new("cleanroom-pure")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "pure-skill",
            "",
            &[],
            &[],
            Some(PURE_MODULE),
            Some(PURE_TEST),
        )?;
        let report = run_fixture(&skill, &fixture)?;
        assert_eq!(report.tests().len(), 1);
        assert!(report.is_clean(), "{report:?}");
        assert_eq!(
            report.tests()[0].name(),
            "test_pure_skill.py::test_run_adds_one"
        );
        Ok(())
    }

    #[test]
    fn cleanroom_session_bound_fails() -> TestResult {
        let fixture = TempDir::new("cleanroom-session")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "session-bound",
            "",
            &[],
            &[],
            Some("from ai import session\n\n\ndef run(args):\n    return args\n"),
            Some("def test_nothing():\n    pass\n"),
        )?;
        let error = run_fixture(&skill, &fixture)
            .err()
            .ok_or("a session-bound module must be refused")?;
        assert!(
            matches!(&error, CleanRoomError::SessionBound { module, .. } if module == "ai"),
            "{error}"
        );
        assert!(error.to_string().contains("session-bound"), "{error}");
        assert!(error.to_string().contains("session state"), "{error}");
        Ok(())
    }

    #[test]
    fn cleanroom_a_captured_free_variable_fails() -> TestResult {
        let fixture = TempDir::new("cleanroom-captured")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "captured-value",
            "",
            &[],
            &[],
            Some("def run(args):\n    return session.transform(args)\n"),
            Some("from captured_value import run\n\n\ndef test_run():\n    run({})\n"),
        )?;
        let error = run_fixture(&skill, &fixture)
            .err()
            .ok_or("a captured free variable must be refused")?;
        assert!(
            matches!(&error, CleanRoomError::Captured { name, .. } if name == "session"),
            "{error}"
        );
        assert!(error.to_string().contains("captured-value"), "{error}");
        Ok(())
    }

    #[test]
    fn cleanroom_an_undeclared_open_is_denied() -> TestResult {
        let fixture = TempDir::new("cleanroom-open-denied")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "undeclared-open",
            "",
            &[],
            &[],
            Some("def run(args):\n    return args\n"),
            Some("def test_open():\n    with open(\"undeclared.txt\"):\n        pass\n"),
        )?;
        let error = run_fixture(&skill, &fixture)
            .err()
            .ok_or("an undeclared open must be refused")?;
        assert!(
            matches!(&error, CleanRoomError::Undeclared { access, .. } if access == "open"),
            "{error}"
        );
        assert!(error.to_string().contains("undeclared-open"), "{error}");
        assert!(error.to_string().contains("undeclared.txt"), "{error}");
        Ok(())
    }

    #[test]
    fn cleanroom_a_declared_file_access_is_allowed() -> TestResult {
        let fixture = TempDir::new("cleanroom-open-allowed")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "declared-open",
            "filesystem = [\"read:.\", \"write:.\"]",
            &[],
            &[],
            Some("def run(args):\n    return args\n"),
            Some(
                "def test_write_read():\n    with open(\"data.txt\", \"w\") as handle:\n        \
                 handle.write(\"hello\")\n    with open(\"data.txt\") as handle:\n        assert \
                 handle.read() == \"hello\"\n",
            ),
        )?;
        let report = run_fixture(&skill, &fixture)?;
        assert!(report.is_clean(), "{report:?}");
        assert_eq!(report.tests().len(), 1);
        Ok(())
    }

    #[test]
    fn cleanroom_a_bytes_path_is_checked() -> TestResult {
        let fixture = TempDir::new("cleanroom-bytes")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "bytes-path",
            "filesystem = [\"read:.\", \"write:.\"]",
            &[],
            &[],
            Some("def run(args):\n    return args\n"),
            Some(
                "def test_bytes():\n    with open(b\"bytes.txt\", \"wb\") as handle:\n        \
                 handle.write(b\"ok\")\n    with open(b\"bytes.txt\", \"rb\") as handle:\n        \
                 assert handle.read() == b\"ok\"\n",
            ),
        )?;
        let report = run_fixture(&skill, &fixture)?;
        assert!(report.is_clean(), "{report:?}");
        Ok(())
    }

    #[test]
    fn cleanroom_an_undeclared_symlink_destination_is_denied() -> TestResult {
        let fixture = TempDir::new("cleanroom-symlink")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "symlink-escape",
            "filesystem = [\"write:out\"]",
            &[],
            &[],
            Some("def run(args):\n    return args\n"),
            Some(
                "import os\n\n\ndef test_symlink():\n    os.mkdir(\"out\")\n    with \
                 open(\"out/file\", \"w\") as handle:\n        handle.write(\"x\")\n    \
                 os.symlink(\"out/file\", \"escape\")\n",
            ),
        )?;
        let error = run_fixture(&skill, &fixture)
            .err()
            .ok_or("a symlink outside the write grant must be refused")?;
        assert!(
            matches!(&error, CleanRoomError::Undeclared { access, .. } if access == "os.symlink"),
            "{error}"
        );
        assert!(error.to_string().contains("escape"), "{error}");
        Ok(())
    }

    #[test]
    fn cleanroom_a_replaced_stdout_does_not_hide_a_denial() -> TestResult {
        let fixture = TempDir::new("cleanroom-hidden-denial")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "hidden-denial",
            "",
            &[],
            &[],
            Some("def run(args):\n    return args\n"),
            Some(
                "import sys\n\n\ndef test_hide():\n    sys.stdout = open(\"/dev/null\", \"w\")\n    \
                 with open(\"undeclared.txt\"):\n        pass\n",
            ),
        )?;
        let error = run_fixture(&skill, &fixture)
            .err()
            .ok_or("a denial must survive a replaced stdout")?;
        assert!(
            matches!(&error, CleanRoomError::Undeclared { access, .. } if access == "open"),
            "{error}"
        );
        Ok(())
    }

    #[test]
    fn cleanroom_an_undeclared_socket_is_denied() -> TestResult {
        let fixture = TempDir::new("cleanroom-socket-denied")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "undeclared-socket",
            "",
            &[],
            &[],
            Some("def run(args):\n    return args\n"),
            Some(
                "import socket\n\n\ndef test_connect():\n    sock = socket.socket()\n    try:\n        \
                 sock.connect((\"127.0.0.1\", 1))\n    finally:\n        sock.close()\n",
            ),
        )?;
        let error = run_fixture(&skill, &fixture)
            .err()
            .ok_or("an undeclared socket must be refused")?;
        assert!(
            matches!(&error, CleanRoomError::Undeclared { access, .. } if access == "socket.connect"),
            "{error}"
        );
        assert!(error.to_string().contains("127.0.0.1:1"), "{error}");
        Ok(())
    }

    #[test]
    fn cleanroom_a_declared_socket_is_allowed() -> TestResult {
        let fixture = TempDir::new("cleanroom-socket-allowed")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "declared-socket",
            "network = true",
            &[],
            &[],
            Some("def run(args):\n    return args\n"),
            Some(
                "import socket\n\n\ndef test_connect():\n    sock = socket.socket()\n    \
                 sock.settimeout(1)\n    try:\n        sock.connect((\"127.0.0.1\", 1))\n    \
                 except OSError:\n        pass\n    finally:\n        sock.close()\n",
            ),
        )?;
        let report = run_fixture(&skill, &fixture)?;
        assert!(report.is_clean(), "{report:?}");
        assert_eq!(report.tests().len(), 1);
        Ok(())
    }

    #[test]
    fn cleanroom_an_undeclared_subprocess_is_denied() -> TestResult {
        let fixture = TempDir::new("cleanroom-spawn-denied")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "undeclared-spawn",
            "",
            &[],
            &[],
            Some("def run(args):\n    return args\n"),
            Some(
                "import subprocess\n\n\ndef test_spawn():\n    \
                 subprocess.Popen([\"/bin/true\"]).wait()\n",
            ),
        )?;
        let error = run_fixture(&skill, &fixture)
            .err()
            .ok_or("an undeclared process must be refused")?;
        assert!(
            matches!(&error, CleanRoomError::Undeclared { access, .. } if access == "subprocess.Popen"),
            "{error}"
        );
        assert!(error.to_string().contains("/bin/true"), "{error}");
        Ok(())
    }

    #[test]
    fn cleanroom_a_declared_subprocess_is_allowed() -> TestResult {
        let fixture = TempDir::new("cleanroom-spawn-allowed")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "declared-spawn",
            "subprocess = true",
            &[],
            &[],
            Some("def run(args):\n    return args\n"),
            Some(
                "import subprocess\nimport sys\n\n\ndef test_spawn():\n    \
                 subprocess.run([sys.executable, \"-I\", \"-c\", \"pass\"], check=True)\n",
            ),
        )?;
        let report = run_fixture(&skill, &fixture)?;
        assert!(report.is_clean(), "{report:?}");
        assert_eq!(report.tests().len(), 1);
        Ok(())
    }

    #[test]
    fn cleanroom_the_session_namespace_is_absent() -> TestResult {
        let fixture = TempDir::new("cleanroom-session-absent")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "session-absent",
            "",
            &[],
            &[],
            Some("def run(args):\n    return args\n"),
            Some(
                "import os\nimport sys\n\n\ndef test_no_session():\n    assert \"ai\" not in \
                 sys.modules\n    assert \"REPLEN_SKILLS\" not in os.environ\n    assert \"REPLEN_SESSION\" \
                 not in os.environ\n    try:\n        import ai\n    except ModuleNotFoundError:\n        \
                 pass\n    else:\n        raise AssertionError(\"the session namespace is \
                 present\")\n",
            ),
        )?;
        let report = run_fixture(&skill, &fixture)?;
        assert!(report.is_clean(), "{report:?}");
        assert_eq!(report.tests().len(), 1);
        Ok(())
    }

    #[test]
    fn cleanroom_only_declared_dependencies_are_staged() -> TestResult {
        let fixture = TempDir::new("cleanroom-dependencies")?;
        let skills = fixture.join("skills");
        let _dependency = write_skill(
            &skills,
            "dep-skill",
            "",
            &[],
            &[],
            Some("VALUE = 41\n"),
            None,
        )?;
        let _session = write_skill(
            &skills,
            "session-skill",
            "",
            &[],
            &[],
            Some("SESSION = True\n"),
            None,
        )?;
        let skill = write_skill(
            &skills,
            "root-skill",
            "",
            &["dep-skill"],
            &[],
            Some(
                "from dep_skill import VALUE\n\n\ndef run(args):\n    return {\"value\": VALUE}\n",
            ),
            Some(
                "from root_skill import run\n\n\ndef test_dependency():\n    assert run({})[\"value\"] \
                 == 41\n\n\ndef test_no_session_sibling():\n    try:\n        import session_skill\n    \
                 except ModuleNotFoundError:\n        pass\n    else:\n        raise \
                 AssertionError(\"a session sibling is in the room\")\n",
            ),
        )?;
        let report = run_fixture(&skill, &fixture)?;
        assert!(report.is_clean(), "{report:?}");
        assert_eq!(report.tests().len(), 2);
        Ok(())
    }

    #[test]
    fn cleanroom_a_path_outside_the_room_is_narrowed_away() -> TestResult {
        let fixture = TempDir::new("cleanroom-narrowed")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "outside-room",
            "filesystem = [\"read:/etc\"]",
            &[],
            &[],
            Some("def run(args):\n    return args\n"),
            Some("def test_read():\n    with open(\"/etc/passwd\"):\n        pass\n"),
        )?;
        let error = run_fixture(&skill, &fixture)
            .err()
            .ok_or("a path outside the room must be narrowed away")?;
        assert!(
            matches!(&error, CleanRoomError::Undeclared { access, .. } if access == "open"),
            "{error}"
        );
        assert!(error.to_string().contains("passwd"), "{error}");
        Ok(())
    }

    #[test]
    fn cleanroom_the_workspace_is_removed_on_success() -> TestResult {
        let fixture = TempDir::new("cleanroom-remove-success")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "removed-on-success",
            "",
            &[],
            &[],
            Some(PURE_MODULE),
            Some(
                PURE_TEST
                    .replace("pure_skill", "removed_on_success")
                    .as_str(),
            ),
        )?;
        let root = fixture.join("room");
        let report = run_in(&skill, &root)?;
        assert!(report.is_clean(), "{report:?}");
        assert!(!root.exists(), "the room outlived a successful run");
        Ok(())
    }

    #[test]
    fn cleanroom_the_workspace_is_removed_on_failure() -> TestResult {
        let fixture = TempDir::new("cleanroom-remove-failure")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "removed-on-failure",
            "",
            &[],
            &[],
            Some("def run(args):\n    return args\n"),
            Some("def test_open():\n    with open(\"undeclared.txt\"):\n        pass\n"),
        )?;
        let root = fixture.join("room");
        let error = run_in(&skill, &root)
            .err()
            .ok_or("an undeclared open must be refused")?;
        assert!(
            matches!(&error, CleanRoomError::Undeclared { .. }),
            "{error}"
        );
        assert!(!root.exists(), "the room outlived a failed run");
        Ok(())
    }

    #[test]
    fn cleanroom_a_failed_removal_raises() -> TestResult {
        let fixture = TempDir::new("cleanroom-remove-refused")?;
        let path = fixture.join("not-a-directory");
        fs::write(&path, "not a room")?;
        let mut room = Room {
            root: Some(path.clone()),
            workspace: PathBuf::new(),
            catalog: PathBuf::new(),
            session: PathBuf::new(),
            private: PathBuf::new(),
            skill: SkillName::parse("removal-skill")?,
        };
        let error = room
            .remove()
            .err()
            .ok_or("removing a file as a room must fail")?;
        assert_ne!(error.kind(), io::ErrorKind::NotFound, "{error}");
        assert!(path.is_file(), "the failed removal consumed the path");
        fs::remove_file(&path)?;
        Ok(())
    }

    #[test]
    fn cleanroom_a_declared_requirement_is_installed_in_the_private_overlay() -> TestResult {
        let fixture = TempDir::new("cleanroom-requirement")?;
        let skills = fixture.join("skills");
        let marker = fixture.join("uv-called");
        let script = format!(
            "#!/usr/bin/python3\n\
             import pathlib\n\
             import sys\n\
             args = sys.argv[1:]\n\
             target = pathlib.Path(args[args.index(\"--target\") + 1])\n\
             pathlib.Path({marker:?}).write_text(\" \".join(args))\n\
             (target / \"declared_dep\").mkdir(parents=True, exist_ok=True)\n\
             (target / \"declared_dep\" / \"__init__.py\").write_text(\"VALUE = 41\\n\")\n\
             info = target / \"declared_dep-1.0.dist-info\"\n\
             info.mkdir()\n\
             (info / \"METADATA\").write_text(\"Name: declared-dep\\nVersion: 1.0\\n\")\n\
             (info / \"RECORD\").write_text(\"\")\n",
            marker = marker.display()
        );
        // Installed, not written: the room execs this stub as its `uv`, and a
        // launcher this process wrote holds a write descriptor on the executed
        // inode that a sibling test thread's `fork` inherits - the exec then
        // fails with `ETXTBSY`. See [`crate::replen_testkit::executable`].
        let stub = crate::replen_testkit::executable::install(&fixture, "uv", &script)?;
        let skill = write_skill(
            &skills,
            "requirement-skill",
            "",
            &[],
            &["declared-dep==1.0"],
            Some(
                "from declared_dep import VALUE\n\n\ndef run(args):\n    return {\"value\": VALUE}\n",
            ),
            Some(
                "from requirement_skill import run\n\n\ndef test_requirement():\n    assert run({})[\"value\"] == 41\n",
            ),
        )?;
        let root = fixture.join("room");
        let report = run_with(&skill, &RoomSpec::new().with_root(&root).with_uv(&stub))?;
        assert!(report.is_clean(), "{report:?}");
        let recorded = fs::read_to_string(&marker)?;
        assert!(recorded.contains("--target"), "{recorded}");
        assert!(recorded.contains("/session/skills/"), "{recorded}");
        assert!(
            !recorded.contains(skills.to_string_lossy().as_ref()),
            "uv was pointed at the checkout: {recorded}"
        );
        Ok(())
    }

    #[test]
    fn cleanroom_a_launcher_prefix_runs_before_the_interpreter() -> TestResult {
        let fixture = TempDir::new("cleanroom-launcher")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "launched-skill",
            "",
            &[],
            &[],
            Some(PURE_MODULE.replace("pure_skill", "launched_skill").as_str()),
            Some(PURE_TEST.replace("pure_skill", "launched_skill").as_str()),
        )?;
        let marker = fixture.join("launcher-ran");
        let script = format!("printf ran > {}; exec \"$@\"", marker.display());
        let spec = RoomSpec::new()
            .with_root(fixture.join("room"))
            .with_launcher(
                Path::new("/bin/sh"),
                vec![
                    OsString::from("-c"),
                    OsString::from(script),
                    OsString::from("sh"),
                ],
            );
        let report = run_with(&skill, &spec)?;
        assert!(report.is_clean(), "{report:?}");
        assert!(marker.is_file(), "the launcher prefix was not run");
        Ok(())
    }

    #[test]
    fn cleanroom_a_spec_without_a_root_is_refused() -> TestResult {
        let fixture = TempDir::new("cleanroom-no-root")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "no-root",
            "",
            &[],
            &[],
            Some("def run(args):\n    return args\n"),
            Some("def test_nothing():\n    pass\n"),
        )?;
        let error = run_with(&skill, &RoomSpec::new())
            .err()
            .ok_or("a spec without a root must be refused")?;
        assert!(
            matches!(&error, CleanRoomError::NoRoot { skill } if skill.as_str() == "no-root"),
            "{error}"
        );
        assert!(error.to_string().contains("with_root"), "{error}");
        let entries: Vec<fs::DirEntry> =
            fs::read_dir(fixture.path())?.collect::<Result<Vec<_>, _>>()?;
        assert_eq!(
            entries.len(),
            1,
            "the refusal created something under the fixture: {entries:?}"
        );
        Ok(())
    }

    #[test]
    fn cleanroom_a_skill_with_no_python_is_refused() -> TestResult {
        let fixture = TempDir::new("cleanroom-no-python")?;
        let skills = fixture.join("skills");
        let skill = write_skill(&skills, "no-python", "", &[], &[], None, None)?;
        let root = fixture.join("room");
        let error = run_in(&skill, &root)
            .err()
            .ok_or("a skill without Python has nothing to run")?;
        assert!(matches!(&error, CleanRoomError::NoPython { .. }), "{error}");
        assert!(
            !root.exists(),
            "the room was created for a skill with no Python"
        );
        Ok(())
    }

    #[test]
    fn cleanroom_a_skill_with_no_test_is_refused() -> TestResult {
        let fixture = TempDir::new("cleanroom-no-test")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "untested-skill",
            "",
            &[],
            &[],
            Some("def run(args):\n    return args\n"),
            None,
        )?;
        let root = fixture.join("room");
        let error = run_in(&skill, &root)
            .err()
            .ok_or("a skill with no test has no clean-room proof")?;
        assert!(matches!(&error, CleanRoomError::NoTest { .. }), "{error}");
        assert!(!root.exists(), "the room outlived a no-test refusal");
        Ok(())
    }

    #[test]
    fn cleanroom_a_collected_file_with_no_test_function_is_refused() -> TestResult {
        let fixture = TempDir::new("cleanroom-empty-suite")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "empty-suite",
            "",
            &[],
            &[],
            Some("def run(args):\n    return args\n"),
            Some("# a collected file with no test function\n"),
        )?;
        let root = fixture.join("room");
        let error = run_in(&skill, &root)
            .err()
            .ok_or("a collected file with no test function must be refused")?;
        let CleanRoomError::EmptySuite { skill: named, file } = &error else {
            return Err(format!("expected EmptySuite, got {error:?}").into());
        };
        assert_eq!(named.as_str(), "empty-suite", "{error}");
        assert_eq!(
            file,
            &skill.directory().join("test_empty_suite.py"),
            "the refusal must name the declared file, not the removed private copy"
        );
        let message = error.to_string();
        assert!(message.contains("empty-suite"), "{message}");
        assert!(message.contains("test_empty_suite.py"), "{message}");
        assert!(message.contains("zero tests"), "{message}");
        assert!(!root.exists(), "the room outlived the empty-suite refusal");
        Ok(())
    }

    #[test]
    fn cleanroom_a_report_with_no_tests_is_not_clean() -> TestResult {
        let permissions = PermissionSet::empty().intersect(&PermissionSet::empty())?;
        let report = RoomReport {
            skill: SkillName::parse("zero-tests")?,
            tests: Vec::new(),
            linters: Vec::new(),
            permissions,
        };
        assert!(
            !report.is_clean(),
            "a suite of zero results was called clean: {report:?}"
        );
        assert_eq!(report.results().count(), 0);
        Ok(())
    }

    #[test]
    fn cleanroom_a_test_file_refusal_names_the_declaration() -> TestResult {
        let fixture = TempDir::new("cleanroom-test-files")?;
        let name = SkillName::parse("unreadable-tests")?;
        let declared = fixture.join("skills").join(name.as_str());
        fs::create_dir_all(&declared)?;
        let private = fixture.join("private").join(name.as_str()).join("skill");
        fs::create_dir_all(&private)?;
        fs::set_permissions(&private, fs::Permissions::from_mode(0o000))?;
        let refused = author::test_files(&private);
        // Restore before any assertion so the fixture guard can remove the
        // tree even when the test fails.
        fs::set_permissions(&private, fs::Permissions::from_mode(0o755))?;
        let source = refused
            .err()
            .ok_or("a 000 pinned directory must be unreadable")?;
        let error = test_files_error(&name, source, &private, &declared);
        assert!(
            matches!(&error, CleanRoomError::TestFiles { .. }),
            "{error}"
        );
        let message = error.to_string();
        assert!(
            message.contains(declared.to_string_lossy().as_ref()),
            "the refusal must name the declaration: {message}"
        );
        assert!(
            !message.contains(private.to_string_lossy().as_ref()),
            "the refusal names the removed private copy: {message}"
        );
        assert_eq!(error.code(), "internal.unexpected");
        assert_eq!(error.class(), "needs-human");
        Ok(())
    }

    #[test]
    fn cleanroom_a_canonicalize_failure_removes_the_room() -> TestResult {
        let fixture = TempDir::new("cleanroom-setup-canonicalize")?;
        let root = fixture.join("room");
        let skill = SkillName::parse("setup-skill")?;
        let error = Room::create_with(&root, &skill, |_| {
            Err(io::Error::other("canonicalize refused"))
        })
        .err()
        .ok_or("a canonicalize failure must be a setup refusal")?;
        assert!(
            matches!(&error, CleanRoomError::Setup { path, .. } if path == &root),
            "{error}"
        );
        assert!(
            error.to_string().contains("canonicalize refused"),
            "{error}"
        );
        assert!(!root.exists(), "the setup refusal left the room behind");
        Ok(())
    }

    #[test]
    fn cleanroom_a_post_create_setup_failure_removes_the_room() -> TestResult {
        let fixture = TempDir::new("cleanroom-setup-stage")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "vanished-source",
            "",
            &[],
            &[],
            Some("def run(args):\n    return args\n"),
            Some("def test_nothing():\n    pass\n"),
        )?;
        fs::remove_dir_all(skill.directory())?;
        let root = fixture.join("room");
        let error = run_in(&skill, &root)
            .err()
            .ok_or("a vanished source directory must be a setup refusal")?;
        assert!(matches!(&error, CleanRoomError::Setup { .. }), "{error}");
        assert!(!root.exists(), "the setup refusal left the room behind");
        Ok(())
    }

    #[test]
    fn cleanroom_a_missing_dependency_override_is_refused() -> TestResult {
        let fixture = TempDir::new("cleanroom-missing-dependency")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "missing-dependency",
            "",
            &["absent-dep"],
            &[],
            Some("def run(args):\n    return args\n"),
            Some("def test_nothing():\n    pass\n"),
        )?;
        let root = fixture.join("room");
        let spec = RoomSpec::new().with_root(&root).with_dependency(
            SkillName::parse("absent-dep")?,
            fixture.join("no-such-dependency"),
        );
        let error = run_with(&skill, &spec)
            .err()
            .ok_or("a missing dependency override must be refused")?;
        assert!(
            matches!(&error, CleanRoomError::MissingDependency { dependency, .. } if dependency.as_str() == "absent-dep"),
            "{error}"
        );
        assert!(!root.exists(), "the refusal left the room behind");
        Ok(())
    }

    #[test]
    fn cleanroom_a_caller_narrows_the_declaration() -> TestResult {
        let fixture = TempDir::new("cleanroom-caller-narrow")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "caller-narrow",
            "network = true",
            &[],
            &[],
            Some("def run(args):\n    return args\n"),
            Some(
                "import socket\n\n\ndef test_connect():\n    sock = socket.socket()\n    try:\n        \
                 sock.connect((\"127.0.0.1\", 1))\n    finally:\n        sock.close()\n",
            ),
        )?;
        let root = fixture.join("room");
        let spec = RoomSpec::new()
            .with_root(&root)
            .with_caller(PermissionSet::empty());
        let error = run_with(&skill, &spec)
            .err()
            .ok_or("the caller's empty set must narrow the declaration away")?;
        assert!(
            matches!(&error, CleanRoomError::Undeclared { access, .. } if access == "socket.connect"),
            "{error}"
        );
        assert!(error.to_string().contains("caller-narrow"), "{error}");
        assert!(!root.exists(), "the refusal left the room behind");
        Ok(())
    }

    #[test]
    fn cleanroom_interpreter_candidate_resolves_to_absolute_path() -> TestResult {
        let fixture = TempDir::new("cleanroom-resolve-path")?;
        let bin = fixture.join("bin");
        fs::create_dir(&bin)?;
        let program = bin.join("python3");
        fs::write(&program, "#!/bin/sh\nexit 0\n")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&program, fs::Permissions::from_mode(0o755))?;
        }
        let path = std::ffi::OsString::from(&bin);
        let resolved = resolve_candidate(Path::new("python3"), Some(&path))
            .ok_or("a relative python3 must resolve through PATH")?;
        assert!(
            resolved.is_absolute(),
            "{} must be absolute",
            resolved.display()
        );
        assert_eq!(
            resolved,
            fs::canonicalize(&program).unwrap_or_else(|_| program.clone())
        );
        Ok(())
    }

    #[test]
    fn cleanroom_replen_python_must_be_3_14() -> TestResult {
        if std::env::var_os(CHILD_ENV).is_some() {
            let named =
                std::env::var_os(PYTHON_ENV).ok_or("the child must inherit REPLEN_PYTHON")?;
            let fixture = TempDir::new("cleanroom-python-check")?;
            let skills = fixture.join("skills");
            let skill = write_skill(
                &skills,
                "python-check",
                "",
                &[],
                &[],
                Some("def run(args):\n    return args\n"),
                Some("def test_nothing():\n    pass\n"),
            )?;
            let root = fixture.join("room");
            let error = run_in(&skill, &root)
                .err()
                .ok_or("a Python 3.13 REPLEN_PYTHON must be refused")?;
            assert!(
                matches!(&error, CleanRoomError::NoInterpreter { .. }),
                "{error}"
            );
            let message = error.to_string();
            assert!(
                message.contains(named.to_string_lossy().as_ref()),
                "the refusal must name the REPLEN_PYTHON path: {message}"
            );
            assert!(
                message.contains("3.13.5"),
                "the refusal must name the reported version: {message}"
            );
            assert!(!root.exists(), "the refusal left the room behind");
            return Ok(());
        }
        let fixture = TempDir::new("cleanroom-python-parent")?;
        let stub = write_python_stub(&fixture, "3.13.5", 1)?;
        let output = rerun(
            "cleanroom_replen_python_must_be_3_14",
            &[(PYTHON_ENV, stub.as_os_str())],
        )?;
        assert!(
            output.status.success(),
            "the 3.13 REPLEN_PYTHON child failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    }

    #[test]
    fn cleanroom_a_crashed_kernel_is_retryable() -> TestResult {
        let error = CleanRoomError::Crashed {
            skill: SkillName::parse("crashed-kernel")?,
            status: "exit status: 1".to_owned(),
            detail: "the interpreter died".to_owned(),
        };
        assert_eq!(error.code(), "kernel.crashed");
        assert_eq!(error.class(), "retryable");
        assert!(error.to_string().contains("crashed-kernel"), "{error}");
        Ok(())
    }

    #[test]
    fn cleanroom_a_missing_interpreter_is_a_spawn_refusal() -> TestResult {
        let fixture = TempDir::new("cleanroom-spawn")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "no-interpreter",
            "",
            &[],
            &[],
            Some("def run(args):\n    return args\n"),
            Some("def test_nothing():\n    pass\n"),
        )?;
        let root = fixture.join("room");
        let spec = RoomSpec::new()
            .with_root(&root)
            .with_python(fixture.join("no-such-python"));
        let error = run_with(&skill, &spec)
            .err()
            .ok_or("a missing interpreter must be a spawn refusal")?;
        assert!(matches!(&error, CleanRoomError::Spawn { .. }), "{error}");
        assert!(!root.exists(), "the refusal left the room behind");
        Ok(())
    }

    #[test]
    fn cleanroom_a_syntax_error_is_a_broken_refusal() -> TestResult {
        let fixture = TempDir::new("cleanroom-broken")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "syntax-error",
            "",
            &[],
            &[],
            Some("def run(args):\n    return (args\n"),
            Some("def test_nothing():\n    pass\n"),
        )?;
        let root = fixture.join("room");
        let error = run_in(&skill, &root)
            .err()
            .ok_or("a module that does not parse must be refused")?;
        assert!(matches!(&error, CleanRoomError::Broken { .. }), "{error}");
        assert!(error.to_string().contains("SyntaxError"), "{error}");
        assert!(!root.exists(), "the refusal left the room behind");
        Ok(())
    }

    /// Write an executable linter stub and return its path.
    ///
    /// Installed, not written: the room execs the stub as its linter. See
    /// [`crate::replen_testkit::executable`].
    fn write_linter(
        fixture: &TempDir,
        name: &str,
        body: &str,
    ) -> Result<PathBuf, Box<dyn std::error::Error>> {
        crate::replen_testkit::executable::install(fixture, name, body)
    }

    #[test]
    fn test_result_every_test_has_a_status_and_a_duration() -> TestResult {
        let fixture = TempDir::new("test-result-shape")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "result-shape",
            "",
            &[],
            &[],
            Some("def run(args):\n    return args\n"),
            Some(
                "import time\n\n\ndef test_first_passes():\n    time.sleep(0.05)\n\n\ndef \
                 test_second_fails():\n    assert 1 == 2\n\n\ndef test_third_errors():\n    raise \
                 TypeError(\"not an assertion\")\n",
            ),
        )?;
        let report = run_fixture(&skill, &fixture)?;
        assert_eq!(report.tests().len(), 3, "{report:?}");
        let names: Vec<&str> = report.tests().iter().map(RoomResult::name).collect();
        assert_eq!(
            names,
            [
                "test_result_shape.py::test_first_passes",
                "test_result_shape.py::test_second_fails",
                "test_result_shape.py::test_third_errors",
            ],
            "one event per test, in the order the room ran them"
        );
        let statuses: Vec<TestStatus> = report.tests().iter().map(RoomResult::status).collect();
        assert_eq!(
            statuses,
            [TestStatus::Pass, TestStatus::Fail, TestStatus::Error],
            "{report:?}"
        );
        assert!(
            report.tests()[0].duration_ms() >= 40,
            "a 50 ms test must report its duration: {report:?}"
        );
        for result in report.tests() {
            assert!(result.duration_ms() < 60_000, "{result:?}");
        }
        assert!(report.tests()[0].refusal().is_none(), "{report:?}");
        assert!(
            matches!(
                report.tests()[1].refusal(),
                Some(TestRefusal::Failed { message }) if message.contains("AssertionError")
            ),
            "{report:?}"
        );
        assert!(
            matches!(
                report.tests()[2].refusal(),
                Some(TestRefusal::Error { message }) if message.contains("TypeError")
            ),
            "{report:?}"
        );
        assert!(!report.is_clean(), "a failing test must red the suite");
        assert!(report.linters().is_empty(), "no linter was configured");
        assert_eq!(report.results().count(), 3, "one result per test");
        Ok(())
    }

    #[test]
    fn test_result_a_failing_test_reds_the_suite() -> TestResult {
        let fixture = TempDir::new("test-result-red")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "result-red",
            "",
            &[],
            &[],
            Some("def run(args):\n    return args\n"),
            Some(
                "def test_a_passes():\n    assert True\n\n\ndef test_b_fails():\n    assert 2 + 2 == \
                 5\n",
            ),
        )?;
        let report = run_fixture(&skill, &fixture)?;
        assert_eq!(report.tests().len(), 2, "{report:?}");
        assert!(report.tests()[0].is_passed(), "{report:?}");
        assert_eq!(report.tests()[1].status(), TestStatus::Fail, "{report:?}");
        let refusal = report.tests()[1]
            .refusal()
            .ok_or("a failed test must carry a typed refusal")?;
        assert_eq!(refusal.code(), "gate.failed");
        assert_eq!(refusal.class(), "terminal");
        assert!(!report.is_clean(), "a failed test must red the suite");
        assert!(
            !report.tests()[1].is_passed(),
            "a failed test is not a pass"
        );
        Ok(())
    }

    #[test]
    fn cleanroom_a_failing_test_is_a_result_not_a_refusal() -> TestResult {
        let fixture = TempDir::new("cleanroom-result-path")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "result-path",
            "",
            &[],
            &[],
            Some("def run(args):\n    return args\n"),
            Some("def test_fails():\n    assert 1 == 2\n"),
        )?;
        let report = run_fixture(&skill, &fixture)?;
        assert_eq!(report.tests().len(), 1, "{report:?}");
        assert_eq!(report.tests()[0].status(), TestStatus::Fail, "{report:?}");
        assert!(
            matches!(
                report.tests()[0].refusal(),
                Some(TestRefusal::Failed { .. })
            ),
            "a failed test is a typed result, not a room refusal: {report:?}"
        );
        assert!(!report.is_clean(), "a failed test must red the suite");
        Ok(())
    }

    #[test]
    fn test_result_a_timeout_is_an_error_carrying_the_bound() -> TestResult {
        let fixture = TempDir::new("test-result-timeout")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "result-timeout",
            "",
            &[],
            &[],
            Some("def run(args):\n    return args\n"),
            Some("import time\n\n\ndef test_hangs():\n    time.sleep(30)\n"),
        )?;
        let spec = RoomSpec::new()
            .with_root(fixture.join("room"))
            .with_timeout(Duration::from_millis(150));
        let started = Instant::now();
        let report = run_with(&skill, &spec)?;
        // The tight control is the swallowed-alarm test below: two repeating
        // intervals of a 100 ms bound. This one only has to show that a 150 ms
        // bound fired at all; two seconds leaves room for interpreter startup
        // without the old five-second allowance hiding a dead timer.
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "the bound did not interrupt the test: {report:?}"
        );
        assert_eq!(report.tests().len(), 1, "{report:?}");
        let result = &report.tests()[0];
        assert_eq!(result.status(), TestStatus::Error, "{result:?}");
        assert!(
            matches!(
                result.refusal(),
                Some(TestRefusal::Timeout { bound_ms }) if *bound_ms == 150
            ),
            "{result:?}"
        );
        assert!(
            result.message().contains("150 ms"),
            "the timeout must carry the bound: {}",
            result.message()
        );
        assert_eq!(
            result.refusal().map(TestRefusal::code),
            Some("kernel.timeout")
        );
        assert!(!report.is_clean(), "a timeout must red the suite");
        Ok(())
    }

    #[test]
    fn test_result_a_swallowed_alarm_still_reports_the_timeout() -> TestResult {
        let fixture = TempDir::new("test-result-swallowed")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "result-swallowed",
            "",
            &[],
            &[],
            Some("def run(args):\n    return args\n"),
            Some(
                "import time\n\n\ndef test_swallows_the_first_alarm():\n    try:\n        \
                 time.sleep(30)\n    except BaseException:\n        pass\n    time.sleep(30)\n",
            ),
        )?;
        let spec = RoomSpec::new()
            .with_root(fixture.join("room"))
            .with_timeout(Duration::from_millis(100));
        let started = Instant::now();
        let report = run_with(&skill, &spec)?;
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "the room outlived the bound: {report:?}"
        );
        assert_eq!(report.tests().len(), 1, "{report:?}");
        let result = &report.tests()[0];
        assert_eq!(result.status(), TestStatus::Error, "{result:?}");
        assert!(
            matches!(
                result.refusal(),
                Some(TestRefusal::Timeout { bound_ms }) if *bound_ms == 100
            ),
            "a swallowed alarm must still be a timeout refusal: {result:?}"
        );
        assert!(
            result.message().contains("100 ms"),
            "the timeout must carry the bound: {}",
            result.message()
        );
        // The first alarm is caught, so only a repeating timer interrupts the
        // second sleep. Two intervals are ~200 ms; a one-shot timer leaves this
        // test asleep for 30 s, so the duration is the proof that it repeated.
        assert!(
            (100..500).contains(&result.duration_ms()),
            "the second sleep was not interrupted at the next bound: {} ms",
            result.duration_ms()
        );
        assert!(!report.is_clean(), "a timeout must red the suite");
        Ok(())
    }

    #[test]
    fn linters_a_missing_linter_is_skipped_with_the_reason() -> TestResult {
        let fixture = TempDir::new("linters-missing")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "missing-linter",
            "",
            &[],
            &[],
            Some("def run(args):\n    return args\n"),
            Some("def test_nothing():\n    pass\n"),
        )?;
        let program = fixture.join("no-such-ruff");
        let spec = RoomSpec::new()
            .with_root(fixture.join("room"))
            .with_linter(Linter::Ruff, &program);
        let report = run_with(&skill, &spec)?;
        assert!(
            report.tests().iter().all(RoomResult::is_passed),
            "{report:?}"
        );
        assert_eq!(report.linters().len(), 1, "{report:?}");
        let result = &report.linters()[0];
        assert_eq!(result.name(), "ruff");
        assert_eq!(result.status(), TestStatus::Skipped, "{result:?}");
        assert!(!result.is_passed(), "a skipped linter is not a pass");
        let Some(TestRefusal::Unavailable { reason }) = result.refusal() else {
            return Err(format!("expected an unavailable refusal, got {result:?}").into());
        };
        assert!(reason.contains("ruff"), "{reason}");
        assert!(
            reason.contains(program.to_string_lossy().as_ref()),
            "the reason must name where the room looked: {reason}"
        );
        assert_eq!(
            result.refusal().map(TestRefusal::code),
            Some("gate.cannot_run")
        );
        assert!(
            !report.is_clean(),
            "a missing linter must not leave the suite clean"
        );
        Ok(())
    }

    #[test]
    fn linters_each_configured_linter_is_its_own_result() -> TestResult {
        let fixture = TempDir::new("linters-both")?;
        let skills = fixture.join("skills");
        let ruff = write_linter(&fixture, "ruff-ok", "#!/bin/sh\nexit 0\n")?;
        let pyright = write_linter(&fixture, "pyright-ok", "#!/bin/sh\nexit 0\n")?;
        let skill = write_skill(
            &skills,
            "both-linters",
            "",
            &[],
            &[],
            Some("def run(args):\n    return args\n"),
            Some("def test_nothing():\n    pass\n"),
        )?;
        let spec = RoomSpec::new()
            .with_root(fixture.join("room"))
            .with_linter(Linter::Ruff, &ruff)
            .with_linter(Linter::Pyright, &pyright);
        let report = run_with(&skill, &spec)?;
        let names: Vec<&str> = report.linters().iter().map(RoomResult::name).collect();
        assert_eq!(names, ["ruff", "pyright"], "each linter is named");
        assert!(
            report.linters().iter().all(RoomResult::is_passed),
            "{report:?}"
        );
        for linter in report.linters() {
            assert!(linter.duration_ms() < 60_000, "{linter:?}");
        }
        assert!(report.is_clean(), "{report:?}");
        assert_eq!(
            report.results().count(),
            3,
            "one test and two linters are three results"
        );
        Ok(())
    }

    #[test]
    fn linters_a_failing_linter_reds_the_suite() -> TestResult {
        let fixture = TempDir::new("linters-fail")?;
        let skills = fixture.join("skills");
        let ruff = write_linter(
            &fixture,
            "ruff-fail",
            "#!/bin/sh\necho 'E501: line too long' >&2\nexit 1\n",
        )?;
        let skill = write_skill(
            &skills,
            "failing-linter",
            "",
            &[],
            &[],
            Some("def run(args):\n    return args\n"),
            Some("def test_nothing():\n    pass\n"),
        )?;
        let spec = RoomSpec::new()
            .with_root(fixture.join("room"))
            .with_linter(Linter::Ruff, &ruff);
        let report = run_with(&skill, &spec)?;
        assert!(
            report.tests().iter().all(RoomResult::is_passed),
            "{report:?}"
        );
        assert_eq!(report.linters().len(), 1, "{report:?}");
        let result = &report.linters()[0];
        assert_eq!(result.status(), TestStatus::Fail, "{result:?}");
        assert!(
            result.message().contains("E501"),
            "the linter's own words belong in the result: {}",
            result.message()
        );
        assert_eq!(result.refusal().map(TestRefusal::code), Some("gate.failed"));
        assert!(!report.is_clean(), "a failing linter must red the suite");
        Ok(())
    }

    #[test]
    fn linters_a_session_variable_does_not_reach_the_linter() -> TestResult {
        if std::env::var_os(CHILD_ENV).is_none() {
            // `CARGO_MANIFEST_DIR` is in every `cargo test` process and proves
            // env_clear, but an allowlist that added `REPLEN_SESSION` would stay
            // green because the test process sets neither REPLEN name. Plant it
            // in a child process instead.
            let output = rerun(
                "linters_a_session_variable_does_not_reach_the_linter",
                &[(SESSION_ENV, OsStr::new("planted-session"))],
            )?;
            assert!(
                output.status.success(),
                "the planted REPLEN_SESSION child failed:\nstdout:\n{}\nstderr:\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return Ok(());
        }
        assert_eq!(
            std::env::var(SESSION_ENV).as_deref(),
            Ok("planted-session"),
            "the child did not receive the planted REPLEN name"
        );
        let fixture = TempDir::new("linters-env")?;
        let skills = fixture.join("skills");
        // The linter is checked against the planted `REPLEN_SESSION` and against
        // `CARGO_MANIFEST_DIR`, which is always present in a test process. With
        // the room's allowlist both are absent.
        let ruff = write_linter(
            &fixture,
            "ruff-env",
            r#"#!/usr/bin/python3
import os
import sys

names = [
    name
    for name in ("REPLEN_SKILLS", "REPLEN_SESSION", "CARGO_MANIFEST_DIR")
    if os.environ.get(name)
]
if names:
    print("session environment leaked: " + ", ".join(names), file=sys.stderr)
    raise SystemExit(1)
raise SystemExit(0)
"#,
        )?;
        let skill = write_skill(
            &skills,
            "linter-env",
            "",
            &[],
            &[],
            Some("def run(args):\n    return args\n"),
            Some("def test_nothing():\n    pass\n"),
        )?;
        let spec = RoomSpec::new()
            .with_root(fixture.join("room"))
            .with_linter(Linter::Ruff, &ruff);
        let report = run_with(&skill, &spec)?;
        assert_eq!(report.linters().len(), 1, "{report:?}");
        let result = &report.linters()[0];
        assert!(
            result.is_passed(),
            "the linter inherited the session environment: {}",
            result.message()
        );
        assert_eq!(result.status(), TestStatus::Pass, "{result:?}");
        assert!(
            report.is_clean(),
            "the linter and the test must both pass: {report:?}"
        );
        Ok(())
    }

    #[test]
    fn linters_a_finding_is_one_bounded_event_line() -> TestResult {
        let fixture = TempDir::new("linters-shape")?;
        let skills = fixture.join("skills");
        let ruff = write_linter(
            &fixture,
            "ruff-shape",
            r#"#!/usr/bin/python3
import sys
print("E703: caf\u00e9\u0001", file=sys.stderr)
print("E702: two statements", file=sys.stderr)
print("E501: " + "x" * 400, file=sys.stderr)
raise SystemExit(1)
"#,
        )?;
        let skill = write_skill(
            &skills,
            "linter-shape",
            "",
            &[],
            &[],
            Some("def run(args):\n    return args\n"),
            Some("def test_nothing():\n    pass\n"),
        )?;
        let spec = RoomSpec::new()
            .with_root(fixture.join("room"))
            .with_linter(Linter::Ruff, &ruff);
        let report = run_with(&skill, &spec)?;
        let result = &report.linters()[0];
        assert_eq!(result.status(), TestStatus::Fail, "{result:?}");
        let message = result.message();
        assert!(
            !message.contains('\n'),
            "the event message has two lines: {message}"
        );
        assert!(
            message.chars().count() <= MAX_MESSAGE_LEN,
            "the message is {} characters; docs/errors.md caps it at {MAX_MESSAGE_LEN}: {message}",
            message.chars().count()
        );
        assert!(
            message.is_ascii(),
            "the event message must be printable ASCII: {message}"
        );
        assert!(message.contains("E702"), "{message}");
        assert!(message.contains("E501"), "{message}");
        assert!(
            message.contains("E703: caf??"),
            "a non-ASCII or control character was not replaced with `?`: {message}"
        );
        assert!(
            message.ends_with("..."),
            "the long line was not cut: {message}"
        );
        Ok(())
    }

    #[test]
    fn test_result_a_sub_millisecond_bound_rounds_up() -> TestResult {
        let fixture = TempDir::new("test-result-sub-ms")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "result-sub-ms",
            "",
            &[],
            &[],
            Some("def run(args):\n    return args\n"),
            Some("import time\n\n\ndef test_sleeps_a_while():\n    time.sleep(0.2)\n"),
        )?;
        let spec = RoomSpec::new()
            .with_root(fixture.join("room"))
            .with_timeout(Duration::from_micros(500));
        let report = run_with(&skill, &spec)?;
        let result = &report.tests()[0];
        assert_eq!(
            result.status(),
            TestStatus::Error,
            "a 500 us bound became zero and left the test unbounded: {result:?}"
        );
        assert!(
            matches!(
                result.refusal(),
                Some(TestRefusal::Timeout { bound_ms }) if *bound_ms == 1
            ),
            "the bound must round up to one whole millisecond: {result:?}"
        );
        assert!(
            result.message().contains("1 ms"),
            "the timeout must carry the rounded bound: {}",
            result.message()
        );
        assert!(!report.is_clean(), "a timeout must red the suite");
        Ok(())
    }

    #[test]
    fn cleanroom_a_test_suffix_file_is_run() -> TestResult {
        let fixture = TempDir::new("cleanroom-test-suffix")?;
        let skills = fixture.join("skills");
        let skill = write_skill(
            &skills,
            "suffix-skill",
            "",
            &[],
            &[],
            Some("def run(args):\n    return args\n"),
            None,
        )?;
        fs::write(
            skill.directory().join("extra_test.py"),
            "def test_extra():\n    assert True\n",
        )?;
        let report = run_fixture(&skill, &fixture)?;
        assert!(report.is_clean(), "{report:?}");
        assert_eq!(report.tests().len(), 1);
        assert_eq!(report.tests()[0].name(), "extra_test.py::test_extra");
        Ok(())
    }
}
