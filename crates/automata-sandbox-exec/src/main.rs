//! Applies a landlock ruleset, then execs.
//!
//! This is the harness's containment boundary for a kernel process. It is a
//! separate binary, in front of the interpreter, for three reasons.
//!
//! 1. **The ruleset is applied before any user code runs.** Landlock is
//!    irreversible and inherited: `landlock_restrict_self` binds the calling
//!    process and everything it execs or forks. Applying it from the supervisor
//!    would confine the supervisor; applying it from Python would confine a
//!    Python that had already imported, read and parsed. So a small launcher
//!    applies it and then `exec`s, and the program it execs cannot run before
//!    the ruleset is on, because `exec` is the last thing this file does.
//! 2. **A failure is a refusal, not a warning.** If landlock is missing, if a
//!    grant cannot become a rule, if the network mode needs a port rule the ABI
//!    does not have, the launcher exits 2 and the program is never started. A
//!    kernel that cannot be confined does not run. `docs/errors.md` gives that
//!    two codes - `sandbox.landlock_failed` and `sandbox.profile_missing` - and
//!    both are terminal.
//! 3. **The refusal can name a path.** Landlock's refusal is `EPERM` with no
//!    detail. The launcher knows what it asked for, so `--probe` performs one
//!    operation inside the ruleset and reports the path, the operation, the
//!    errno and every grant that was allowed. `automata_sandbox::Profile::decide` is
//!    the same attribution as a pure function, for the layer that answers a
//!    tool call.
//!
//! # The order, which is the whole point
//!
//! ```text
//! parse and validate the profile   (the caller's own data, not user code)
//! network namespace                (off only; before the ruleset, which would
//!                                   otherwise confine the /proc writes it needs)
//! landlock ruleset                 (built, every rule added, then restrict_self)
//! audit line                       (stderr, before control leaves this file)
//! exec                             (the program, which has never run unconfined)
//! ```
//!
//! There is no branch from the top of that list to the last line. A refusal at
//! any step returns, and `main` turns it into exit 2.
//!
//! # What it is not
//!
//! It is not a container and it does not claim to be. Landlock confines a
//! filesystem allowlist, TCP and (from ABI 10) UDP ports, and from ABI 9 the
//! resolution of pathname unix sockets outside the domain - which `off` mode
//! handles, so a cell cannot reach a daemon's socket. It does not inspect what a
//! connection carries, and it says nothing about what a process does with a
//! descriptor it already holds. `docs/permissions.md` ends with that sentence and
//! the advice that follows from it: if the blast radius of a run is unknown, run
//! it in a container.
//!
//! The import policy, the audit hook and the interpreter's own restrictions are
//! guardrails against accident. They are not this, and nothing here may be read
//! as saying they are.

mod args;
mod error;
#[cfg(target_os = "linux")]
mod landlock;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "linux")]
mod netns;
#[cfg(target_os = "linux")]
mod probe;

#[cfg(target_os = "linux")]
use std::ffi::OsStr;
use std::ffi::OsString;
#[cfg(target_os = "linux")]
use std::os::unix::process::CommandExt;
#[cfg(target_os = "linux")]
use std::process::Command;
use std::process::ExitCode;

#[cfg(target_os = "linux")]
use crate::args::Action;
use crate::args::Plan;
use crate::error::Refusal;

/// The exit code for a refusal. `docs/errors.md` and `scripts/gates` both use 2
/// for "could not run", and a refusal here is exactly that.
const REFUSED: u8 = 2;

fn main() -> ExitCode {
    let argv: Vec<OsString> = std::env::args_os().skip(1).collect();
    match confine(&argv) {
        Ok(()) => ExitCode::SUCCESS,
        Err(refusal) => {
            eprintln!(
                "automata-sandbox-exec: {}: {}",
                refusal.code(),
                refusal.message()
            );
            eprintln!(
                "automata-sandbox-exec: refusing to run: a process that cannot be confined does not start"
            );
            ExitCode::from(REFUSED)
        }
    }
}

/// Apply the ruleset and do what the profile asked for.
///
/// Returns only when the action was a report; an `exec` replaces this process.
fn confine(argv: &[OsString]) -> Result<(), Refusal> {
    if argv.is_empty() {
        return Err(Refusal::profile(format!(
            "no arguments were given\n\n{}",
            args::USAGE
        )));
    }
    let plan = Plan::parse(argv)?;
    #[cfg(target_os = "linux")]
    {
        let abi = landlock::abi()?;

        if matches!(plan.action, Action::Explain) {
            explain(&plan, abi);
            return Ok(());
        }

        if plan.network.needs_namespace() {
            netns::isolate()?;
        }
        let applied = landlock::apply(&plan.rules, &plan.network, abi)?;

        match &plan.action {
            Action::Probe { op, target } => {
                let observation = probe::observe(*op, target);
                println!("{}", observation.line(&plan.describe_rules()));
                Ok(())
            }
            Action::Exec { program, args } => hand_over(program, args, &plan, applied),
            Action::Explain => Ok(()),
        }
    }
    #[cfg(target_os = "macos")]
    {
        macos::confine(&plan)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = plan;
        Err(Refusal::backend(
            "no sandbox backend is available on this host; native Windows is unsupported, run \
             Automata inside WSL2 with the WSL host check passing and a Linux Landlock kernel",
        ))
    }
}

#[cfg(target_os = "linux")]
/// Print the ruleset that would be applied, and apply nothing.
///
/// This is the hook `doctor` needs: it answers "can this host confine a kernel,
/// and with what" without starting one. It still refuses when landlock is not
/// there, because a doctor that reports "explainable" on a host that cannot
/// confine anything would be the warning this item exists to forbid.
#[cfg(target_os = "linux")]
fn explain(plan: &Plan, abi: i32) {
    println!(
        "profile: {} grant(s), cwd {}",
        plan.rules.len(),
        plan.cwd.display()
    );
    println!("landlock abi: {abi}");
    println!("network: {}", plan.network.describe());
    if plan.network.needs_landlock_net() && abi < landlock::ABI_NETWORK {
        println!(
            "network: refused, `proxy` needs ABI {} and this kernel has {abi}",
            landlock::ABI_NETWORK
        );
    }
    println!("rules:");
    for rule in &plan.rules {
        println!("  {} {}", rule.access.short(), rule.path.display());
    }
    match plan.program() {
        Some(program) => println!("program: {program}"),
        None => println!("program: none (a report was asked for)"),
    }
    println!("nothing has been applied; this is the ruleset the profile would build");
}

#[cfg(target_os = "linux")]
/// Write the audit line, then replace this process with the program.
///
/// The line is written **after** the ruleset is on and **before** control leaves
/// this file, so a reader of the kernel's stderr log sees the order rather than
/// having to trust a comment.
#[cfg(target_os = "linux")]
fn hand_over(
    program: &OsStr,
    args: &[OsString],
    plan: &Plan,
    applied: landlock::Applied,
) -> Result<(), Refusal> {
    let mut command = Command::new(program);
    command.args(args);
    command.current_dir(&plan.cwd);
    if let Some(url) = plan.network.proxy_url() {
        // `proxy` mode is only a narrowing of TCP unless the process is also
        // told where the proxy is. Landlock cannot tell an address from another,
        // so the environment is what makes the mode mean something. The URL
        // comes from the mode rather than from a second `format!` here, so an
        // IPv6 endpoint is bracketed in the environment and in `--explain`
        // alike.
        for name in ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"] {
            command.env(name, &url);
        }
    }

    eprintln!(
        "automata-sandbox-exec: confined abi={} filesystem_rules={} network_rules={} scoped={} \
         unix_sockets={} network={}; exec {}",
        applied.abi,
        applied.filesystem_rules,
        applied.network_rules,
        applied.scoped,
        if applied.pathname_unix_denied {
            "denied"
        } else {
            "open"
        },
        plan.network.describe(),
        program.to_string_lossy()
    );

    let error = command.exec();
    Err(Refusal::landlock(format!(
        "could not exec {}: {error}; the ruleset allows execute only on the grants marked rx \
         ({}), and the working directory is {}",
        program.to_string_lossy(),
        plan.describe_rules(),
        plan.cwd.display()
    )))
}
