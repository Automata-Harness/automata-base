//! `serve --selftest`'s harness half: start the daemon, handshake, stop it.
//!
//! ```sh
//! cargo run -p automata-client --example selftest -- \
//!     --socket "$HOME/.local/state/automata/run/automata.sock" --daemon target/debug/automatad
//! ```
//!
//! This is the check a runner runs before it drives a workspace: it starts
//! **the shipped `automatad`** through [`automata_client::launch`], waits for the socket
//! to answer, completes `hello` and stops the daemon it started. Which binary
//! answered is printed, so the line says what was proved.
//!
//! `--daemon` defaults to the daemon beside this program (`AUTOMATA_DAEMON`, else
//! the sibling `automatad`). A `cargo run --example` binary lives in
//! `target/debug/examples/`, where that sibling does not exist, so pass
//! `--daemon` - or build first and name the path:
//!
//! ```sh
//! cargo build -p automata-daemon --locked
//! cargo run -q -p automata-client --example selftest -- \
//!     --socket "$HOME/.local/state/automata/run/automata.sock" --daemon target/debug/automatad
//! ```
//!
//! # Two paths a person will type
//!
//! `--daemon` may be **relative**: it is resolved against the current
//! directory here, because `launch` refuses a relative program on purpose (a
//! bare name would be an `execvp` search on `PATH`). Resolving it at the entry
//! keeps the launcher's absolute-path rule as the thing that spawns, and lets
//! `--daemon target/debug/automatad` mean what a person expects.
//!
//! `--socket` must name a path whose **directory the daemon may own**. The
//! daemon tightens the run directory to `0700` and refuses a world-writable
//! one, so `--socket /tmp/automata.sock` is a refusal that names `/tmp`; use a
//! private directory such as `"$HOME/.local/state/automata/run/automata.sock"`, which
//! the self-test creates `0700` for you.
//!
//! The `automata serve` verb itself is `crates/automata-cli`'s and is still `Later` in
//! this build (`H8.118` owns it); this example is the same self-test, runnable
//! from the crate that owns the client side, so the handshake is evidence
//! without a CLI change. Exit codes follow the gates': 0 clean, 1 the check
//! failed, 2 the check could not run.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use automata_client::launch;
use automata_client::selftest::daemon_selftest;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let mut socket: Option<PathBuf> = None;
    let mut daemon: Option<PathBuf> = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => {
                let Some(path) = args.next() else {
                    eprintln!("selftest: --socket needs a path");
                    return ExitCode::from(2);
                };
                socket = Some(PathBuf::from(path));
            }
            "--daemon" => {
                let Some(path) = args.next() else {
                    eprintln!("selftest: --daemon needs a path");
                    return ExitCode::from(2);
                };
                daemon = Some(PathBuf::from(path));
            }
            "-h" | "--help" => {
                println!(
                    "usage: selftest --socket <path> [--daemon <path>]\n\n  \
                     --socket  where the self-test's daemon listens; its directory\n            \
                     must be one the daemon may own (0700), not /tmp\n  \
                     --daemon  the automatad binary, absolute or relative to the current\n            \
                     directory (default: the sibling of this program)"
                );
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("selftest: unknown argument `{other}`");
                return ExitCode::from(2);
            }
        }
    }
    let Some(socket) = socket else {
        eprintln!("selftest: --socket <path> is required");
        return ExitCode::from(2);
    };
    let named = match daemon {
        Some(program) => program,
        None => match launch::daemon_program() {
            Ok(program) => program,
            Err(error) => {
                eprintln!("selftest: {error}");
                return ExitCode::from(2);
            }
        },
    };
    // The launcher refuses a relative program, because a bare name is an
    // `execvp` search on `PATH`. Resolving a relative `--daemon` here - at the
    // entry a person types - keeps that rule as the thing that spawns while
    // letting `--daemon target/debug/automatad` mean the file beside the tree.
    let program = match absolute(&named) {
        Ok(program) => program,
        Err(reason) => {
            eprintln!("selftest: --daemon {}: {reason}", named.display());
            return ExitCode::from(2);
        }
    };
    match daemon_selftest(&socket, &program) {
        Ok(report) => {
            println!("{}", report.summary());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("selftest: {error}");
            ExitCode::from(error.exit_code())
        }
    }
}

/// `program` joined to the current directory when it is relative.
///
/// An absolute path is returned unchanged, so the rule is "resolved here, then
/// checked by the launcher", not a second absolute-path policy.
fn absolute(program: &Path) -> Result<PathBuf, std::io::Error> {
    if program.is_absolute() {
        return Ok(program.to_path_buf());
    }
    Ok(std::env::current_dir()?.join(program))
}
