//! Resume a session from the command line, and continue it.
//!
//! The library is the contract; this is the driver that shows it working on a
//! real file, which is what `cargo run -p replen-cli -- replay` needs in order to
//! fold a *resumed* session rather than one that was only ever written.
//!
//! Two modes, and the first one is a fixture writer rather than a harness verb:
//!
//! ```text
//! cargo run -q -p replen-session --example resume -- --seed --root /tmp/opencode/P1.9
//! cargo run -q -p replen-session --example resume -- --root /tmp/opencode/P1.9
//! ```
//!
//! `--seed` writes the log of a session that was working when its process died:
//! a creation, a prompt and a `model_call.started` with no finish. That is the
//! shape a kill inside a turn leaves behind, and it is the case the resume has
//! to report rather than gloss over. Seeding is refused when the log already
//! holds a fact, so running it twice is not two sessions.
//!
//! The second run resumes the log, prints what came back, and appends
//! `session.resumed` caused by the position it folded to - so a third run sees
//! one more fact in the same file.
//!
//! # Why the directory and the identifier are separate flags
//!
//! `replen run --session <name>` derives a `SessionId` from an operator's name by
//! packing it into 128 bits, and `replen replay --session <name>` treats the name
//! as a directory. This example keeps the two apart on purpose: `--name` is the
//! directory, `--id` is the identity, and a reader can see that resuming is a
//! fold over whatever the log says rather than a second derivation of the same
//! packing.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use replen_base::replen_core::{RunId, SessionId};
use replen_base::replen_events::{Actor, EventDraft, Payload, Seq, Timestamp};
use replen_base::replen_session::{Entry, LOG_FILE, Notice, Session};
use replen_base::replen_store::Store;

/// The default session directory.
const DEFAULT_NAME: &str = "fixture";

/// The default session identifier.
const DEFAULT_ID: &str = "sess_0000000000000000000000000a";

/// The default run the seeded turn belongs to.
const DEFAULT_RUN: &str = "run_0000000000000000000000000a";

/// The usage text.
const USAGE: &str = "\
usage: resume [options]

Resume one session from its event log and print what came back.

options:
  --root <dir>    the workspace root (default: /tmp/opencode/P1.9)
  --name <name>   the session directory under the marker's sessions (default: fixture)
  --id <sess_..>  the session identifier inside the log (default: a fixed one)
  --seed          write the log of a session that died mid-turn, then resume it
  -h, --help      this text

exit codes:
  0  the session resumed
  2  it could not: no log, a log that does not fold, or a bad argument
";

fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("resume: {error}");
            ExitCode::from(2)
        }
    }
}

/// The arguments, parsed by hand: one example does not need a parser crate.
struct Args {
    root: PathBuf,
    name: String,
    id: String,
    seed: bool,
}

fn parse(args: Vec<String>) -> Result<Option<Args>, String> {
    let mut root = PathBuf::from("/tmp/opencode/P1.9");
    let mut name = String::from(DEFAULT_NAME);
    let mut id = String::from(DEFAULT_ID);
    let mut seed = false;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--seed" => seed = true,
            "--root" => {
                root = PathBuf::from(args.next().ok_or("--root needs a directory")?);
            }
            "--name" => name = args.next().ok_or("--name needs a name")?,
            "--id" => id = args.next().ok_or("--id needs a session id")?,
            other => return Err(format!("unknown argument `{other}`")),
        }
    }
    Ok(Some(Args {
        root,
        name,
        id,
        seed,
    }))
}

fn run(args: Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    let Some(args) = parse(args).map_err(|error| format!("{error}\n\n{USAGE}"))? else {
        print!("{USAGE}");
        return Ok(());
    };
    let session = SessionId::parse(&args.id)?;
    let directory = args
        .root
        .join(replen_base::replen_core::WORKSPACE_MARKER)
        .join("sessions")
        .join(&args.name);

    if args.seed {
        seed(&directory, session)?;
    }
    let mut resumed = Session::resume(&directory, session)?;
    print(&resumed);

    // The continuation: one fact, caused by the position that was folded, in
    // the same file. The timestamp is the only thing this driver adds that the
    // log cannot supply, and a daemon would take it from its clock.
    let receipt = resumed.append(
        Actor::System,
        Timestamp::from_millis(1_700_000_000_000),
        Payload::SessionResumed { session },
    )?;
    println!(
        "\nappended  session.resumed at {} (duplicate: {})",
        receipt.seq, receipt.duplicate
    );
    println!("cursor    {}", resumed.cursor());
    Ok(())
}

/// Write the log of a session that died inside its first turn.
fn seed(directory: &Path, session: SessionId) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(directory)?;
    let mut store = Store::open(directory.join(LOG_FILE))?;
    if !store.is_empty()? {
        println!(
            "seed      skipped: {} already holds a session",
            directory.display()
        );
        return Ok(());
    }
    let run = RunId::parse(DEFAULT_RUN)?;
    let ts = Timestamp::from_millis(1_700_000_000_000);
    let mut cause: Option<Seq> = None;
    let mut facts = 0_u64;
    for (actor, payload) in [
        (
            Actor::User,
            Payload::SessionCreated {
                session,
                title: String::from("a session that outlived its process"),
            },
        ),
        (
            Actor::User,
            Payload::PromptSubmitted {
                session,
                run,
                text: String::from("list the files"),
            },
        ),
        // A boundary, so the resumed transcript has one to draw and the log
        // that `replen replay` folds holds the kind this item added.
        (
            Actor::System,
            Payload::ContextCompacted {
                session,
                dropped: 6,
                elided: 2,
                bytes_withheld: 8_192,
                kept: vec![String::from("crates/replen-session/src/lib.rs")],
                restored: Vec::new(),
                lost: Vec::new(),
                identifiers_withheld: 0,
                summary_lines_withheld: 0,
            },
        ),
        (
            Actor::Model {
                model: String::from("mock-model"),
            },
            Payload::ModelCallStarted {
                run,
                provider: String::from("mock"),
                model: String::from("mock-model"),
            },
        ),
    ] {
        let mut draft = EventDraft::new(ts, actor, payload);
        if let Some(seq) = cause {
            draft = draft.caused_by(seq);
        }
        cause = Some(store.append(&draft)?.seq);
        facts = facts.saturating_add(1);
    }
    println!("seed      {facts} facts in {}", directory.display());
    Ok(())
}

/// Print what the resume restored.
fn print(session: &Session) {
    println!("session   {}", session.id());
    println!("log       {}", session.log().display());
    println!(
        "cursor    {} of {} events",
        session.cursor(),
        session.projections().audit.len()
    );
    println!("said      {} entries", session.transcript().len());
    for entry in session.transcript() {
        match entry {
            Entry::Prompt { seq, text } => println!("  {seq} prompt  {text}"),
            Entry::ModelCall {
                seq,
                run,
                model,
                stop_reason,
                ..
            } => println!("  {seq} model   {run} {model} {stop_reason}"),
            Entry::ToolCall { seq, tool, ok, .. } => println!("  {seq} tool    {tool} ok={ok}"),
            Entry::Compaction { seq, dropped, kept } => {
                println!("  {seq} compact dropped {dropped}, kept {}", kept.join(" "));
            }
            Entry::Failure { seq, code, .. } => println!("  {seq} failure {code}"),
        }
    }
    println!(
        "plan      {} item(s), budget {}",
        session.plan().len(),
        session.budget().map_or_else(
            || String::from("none"),
            |budget| format!("{} reserved", budget.reserved)
        )
    );
    match session.namespace() {
        replen_base::replen_session::Namespace::Snapshot { path, bytes } => {
            println!("namespace {} ({bytes} bytes)", path.display());
        }
        replen_base::replen_session::Namespace::Lost { why } => println!("namespace lost: {why}"),
    }
    for notice in session.notices() {
        let tag = match notice {
            Notice::KernelLost { .. } => "lost",
            Notice::ModelCallUnfinished { .. } | Notice::ToolCallUnfinished { .. } => "open",
        };
        println!("notice    {tag}  {notice}");
    }
}
