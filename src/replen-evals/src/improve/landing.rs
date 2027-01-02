//! Land a `better` candidate as a commit that carries the verifier's report.
//!
//! A candidate is applied only on [`Verdict::Better`], and only as a commit
//! whose files are exactly the candidate's changes, the verifier's report and
//! the improvement board. `equal` and `worse` never reach this module: the round
//! records a rejected round instead.
//!
//! # The report is attached, not summarised
//!
//! The report document under `<marker>/improve/verdicts/round-<n>.json` carries the
//! four numbers for both sides, every task's row, the run id, the host, the
//! frozen digest and the candidate's evidence. The commit message names that
//! path, so a later audit can ask why an instruction changed and get the
//! measurement rather than a sentence.
//!
//! # What is committed
//!
//! `git commit -- <paths>` commits the current content of the named paths and
//! nothing else. A dirty tree elsewhere is left dirty: the landing cannot sweep
//! an unrelated change into a self-improvement commit.
//!
//! # The agent declaration is refused here
//!
//! A new role declaration belongs to `replen-roles`' table, and this build has no
//! typed applier for it. Writing a text diff to the role table would be able to
//! widen an existing grant, which the item forbids. [`Refusal::AgentDeclaration`]
//! is the honest answer; a broadened diff is not.

use std::fs;
use std::io;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::{Value, json};

use crate::replen_evals::improve::{
    Board, Candidate, Comparison, ImproveError, Numbers, Proposal, Refusal, Round, Verdict,
    Verified, board_file, verdict_dir,
};

/// The schema the verifier's report declares.
pub const REPORT_SCHEMA: &str = "replen.improve-verdict/1";

/// A landing that happened, or the candidate commit that will exist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    sha: String,
    board: String,
    message: String,
}

impl Commit {
    /// The candidate commit's sha: the commit that carries the report.
    #[must_use]
    pub fn sha(&self) -> &str {
        &self.sha
    }

    /// The follow-up board commit's sha.
    #[must_use]
    pub fn board(&self) -> &str {
        &self.board
    }

    /// The candidate commit's full message.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

/// Apply a verified round whose verdict is `better`.
///
/// Steps, in order: refuse a non-better verdict, materialise the candidate's
/// files (refusing a `before` that has drifted), write the report, commit the
/// candidate's paths and the report, then record the round on the board and
/// commit the board as a follow-up.
///
/// The board is a second commit on purpose: if the candidate commit is refused
/// (a stale `before`, a commit-msg hook, a full disk), the board file on disk
/// still says the round was only tested, not landed. Writing the board first
/// would leave a record of a landing that never happened.
///
/// # Errors
///
/// [`ImproveError::Refused`] for a non-better verdict, an agent declaration or a
/// drifted file; [`ImproveError::Io`] for a write; and [`ImproveError::Git`] when
/// git refuses the commit.
pub fn land(
    round: &Round<Verified>,
    root: &Path,
    board: &mut Board,
) -> Result<Commit, ImproveError> {
    let Some(comparison) = round.comparison() else {
        return Err(ImproveError::Refused(Refusal::Round {
            reason: String::from("a verified round has no comparison"),
        }));
    };
    if comparison.verdict() != Verdict::Better {
        return Err(ImproveError::Refused(Refusal::NotBetter {
            verdict: comparison.verdict().as_str().to_owned(),
        }));
    }
    let Some(candidate) = round.candidate() else {
        return Err(ImproveError::Refused(Refusal::Round {
            reason: String::from("a verified round has no candidate"),
        }));
    };
    if candidate
        .proposals()
        .iter()
        .any(|proposal| matches!(proposal, Proposal::Agent(_)))
    {
        return Err(ImproveError::Refused(Refusal::AgentDeclaration));
    }
    let report_path = format!("{}/round-{:03}.json", verdict_dir(), round.number());
    let report = report_document(round, candidate, &comparison, &report_path);
    apply_edits(candidate, root)?;
    write_report(root, &report_path, &report)?;
    let message = commit_message(round, candidate, &comparison, &report_path);
    let mut paths = candidate.paths();
    paths.push(report_path.clone());
    paths.sort();
    paths.dedup();
    let sha = commit(root, &message, &paths)?;
    board.attach_report(round.number(), &report_path)?;
    board.write(root)?;
    let board_message = format!(
        "chore(improve): record round {} as {}",
        round.number(),
        comparison.verdict().as_str()
    );
    let board_commit = commit(root, &board_message, &[board_file()])?;
    Ok(Commit {
        sha,
        board: board_commit,
        message,
    })
}

/// Write every textual proposal, refusing a `before` that no longer matches.
fn apply_edits(candidate: &Candidate, root: &Path) -> Result<(), ImproveError> {
    for proposal in candidate.proposals() {
        let Some(path) = proposal.path() else {
            continue;
        };
        let target = root.join(&path);
        let current = match fs::read_to_string(&target) {
            Ok(current) => current,
            Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
            Err(source) => {
                return Err(ImproveError::Io {
                    path: target,
                    source,
                });
            }
        };
        let Some(new_text) = proposal.apply_to(&current)? else {
            return Err(ImproveError::Refused(Refusal::AgentDeclaration));
        };
        if let Some(parent) = target.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|source| ImproveError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        fs::write(&target, new_text).map_err(|source| ImproveError::Io {
            path: target,
            source,
        })?;
    }
    Ok(())
}

/// The verifier's report document.
fn report_document(
    round: &Round<Verified>,
    candidate: &Candidate,
    comparison: &Comparison,
    report_path: &str,
) -> Value {
    let pair = round.pair();
    let tasks: Vec<Value> = pair.map_or_else(Vec::new, |pair| {
        pair.tasks()
            .into_iter()
            .map(|(task, baseline, candidate)| {
                json!({
                    "task": task,
                    "baseline": observation_json(baseline),
                    "candidate": observation_json(candidate),
                })
            })
            .collect()
    });
    json!({
        "schema": REPORT_SCHEMA,
        "round": round.number(),
        "verdict": comparison.verdict().as_str(),
        "frozen": pair.map(|pair| pair.frozen().to_owned()),
        "run": pair.map(crate::replen_evals::improve::Pair::run),
        "host": pair.map(|pair| pair.host().to_owned()),
        "baseline_digest": pair.map(|pair| pair.baseline_digest().to_owned()),
        "candidate_digest": pair.map(|pair| pair.candidate_digest().to_owned()),
        "baseline": numbers_json(&comparison.baseline()),
        "candidate": numbers_json(&comparison.candidate()),
        "tasks": tasks,
        "summary": candidate.summary(),
        "rationale": candidate.rationale(),
        "evidence": candidate.evidence(),
        "report": report_path,
    })
}

/// One side's aggregate numbers as JSON.
///
/// The four measures come first: they are what the verdict was reached from,
/// and the reported numbers after them are what a reader compares across runs.
fn numbers_json(numbers: &Numbers) -> Value {
    json!({
        "passes": numbers.passes,
        "tasks": numbers.tasks,
        "calls": numbers.calls,
        "failures": numbers.failures,
        "context_bytes": numbers.context_bytes,
        "cache_read": numbers.cache_read,
        "cache_ratio": numbers.cache_ratio(),
        "cost_micros": numbers.cost_micros,
        "wall_ms": numbers.wall_ms,
        "input_tokens": numbers.input_tokens,
        "output_tokens": numbers.output_tokens,
    })
}

/// One observation as JSON.
fn observation_json(observation: &crate::replen_evals::improve::Observation) -> Value {
    json!({
        "passed": observation.passed,
        "calls": observation.calls,
        "failures": observation.failures,
        "context_bytes": observation.context_bytes,
        "cache_read": observation.cache_read,
        "cache_ratio": observation.cache_ratio(),
        "cost_micros": observation.cost_micros,
        "wall_ms": observation.wall_ms,
        "input_tokens": observation.input_tokens,
        "output_tokens": observation.output_tokens,
    })
}

/// Write the report under `root`, creating its directory.
fn write_report(root: &Path, path: &str, report: &Value) -> Result<(), ImproveError> {
    let target = root.join(path);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|source| ImproveError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let mut text = serde_json::to_string_pretty(report).map_err(|error| ImproveError::Set {
        path: target.clone(),
        reason: error.to_string(),
    })?;
    text.push('\n');
    fs::write(&target, text).map_err(|source| ImproveError::Io {
        path: target,
        source,
    })
}

/// The commit message: a legal subject and a body wrapped at 80.
fn commit_message(
    round: &Round<Verified>,
    candidate: &Candidate,
    comparison: &Comparison,
    report_path: &str,
) -> String {
    let subject = format!("chore(improve): {}", candidate.summary());
    let pair = round.pair();
    let mut body = String::new();
    // Every labelled line goes through the same wrapper. The body limit is 80
    // and the landing builds the message itself, so the commit-msg hook that
    // would refuse a longer line never sees it; a run id, a host or a token
    // count that pushed a fixed line past the limit would land unwrapped.
    let mut line = |prefix: &str, text: &str| {
        body.push_str(&wrap(prefix, text, 80));
        body.push('\n');
    };
    line("Verdict: ", comparison.verdict().as_str());
    line("Round: ", &round.number().to_string());
    line("Scope: ", candidate.scope());
    if let Some(pair) = pair {
        line("Run: ", &format!("{} on {}", pair.run(), pair.host()));
        line("Frozen: ", pair.frozen());
    }
    line("Baseline: ", &side(&comparison.baseline()));
    line("Candidate: ", &side(&comparison.candidate()));
    line("Report: ", report_path);
    line("Rationale: ", candidate.rationale());
    let evidence = candidate.evidence().join(", ");
    line("Evidence: ", &evidence);
    let mut message = subject;
    message.push_str("\n\n");
    message.push_str(body.trim_end());
    message
}

/// One side of the comparison, as a commit body line.
fn side(numbers: &Numbers) -> String {
    format!(
        "{}/{} pass, calls {}, failures {}, context {} B, cache {}, cost {}, wall {} ms, \
         tokens {}",
        numbers.passes,
        numbers.tasks,
        numbers.calls,
        numbers.failures,
        numbers.context_bytes,
        numbers
            .cache_ratio()
            .map_or_else(|| String::from("-"), |percent| format!("{percent}%")),
        numbers.cost_micros,
        numbers.wall_ms,
        numbers.tokens()
    )
}

/// Wrap `text` at `width` columns, with `prefix` on the first line and spaces
/// of the same width on continuation lines.
fn wrap(prefix: &str, text: &str, width: usize) -> String {
    let mut lines = Vec::new();
    let mut current = String::from(prefix);
    let mut current_len = prefix.len();
    for word in text.split_whitespace() {
        let extra = if current_len == prefix.len() {
            word.len()
        } else {
            word.len().saturating_add(1)
        };
        if current_len > prefix.len() && current_len.saturating_add(extra) > width {
            lines.push(current);
            current = " ".repeat(prefix.len());
            current.push_str(word);
            current_len = prefix.len().saturating_add(word.len());
        } else {
            if current_len > prefix.len() {
                current.push(' ');
                current_len = current_len.saturating_add(1);
            }
            current.push_str(word);
            current_len = current_len.saturating_add(word.len());
        }
    }
    if !current.trim().is_empty() {
        lines.push(current);
    }
    lines.join("\n")
}

/// Commit exactly `paths` with `message`, and return the new sha.
fn commit(root: &Path, message: &str, paths: &[String]) -> Result<String, ImproveError> {
    let mut add = Command::new("git");
    add.arg("-C").arg(root).arg("add").arg("--");
    for path in paths {
        add.arg(path);
    }
    let output = add.output().map_err(|source| ImproveError::Io {
        path: root.to_path_buf(),
        source,
    })?;
    ensure_git(output, &add)?;
    let mut parts = message.splitn(2, "\n\n");
    let subject = parts.next().unwrap_or(message);
    let body = parts.next().unwrap_or("");
    let mut command = Command::new("git");
    command.arg("-C").arg(root).arg("commit").arg("-q");
    command.arg("-m").arg(subject);
    if !body.is_empty() {
        command.arg("-m").arg(body);
    }
    command.arg("--");
    for path in paths {
        command.arg(path);
    }
    let output = command.output().map_err(|source| ImproveError::Io {
        path: root.to_path_buf(),
        source,
    })?;
    ensure_git(output, &command)?;
    let mut rev = Command::new("git");
    rev.arg("-C").arg(root).args(["rev-parse", "HEAD"]);
    let output = rev.output().map_err(|source| ImproveError::Io {
        path: root.to_path_buf(),
        source,
    })?;
    let output = ensure_git(output, &rev)?;
    let sha = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if sha.is_empty() {
        return Err(ImproveError::Git {
            command: String::from("git rev-parse HEAD"),
            stderr: String::from("printed no sha"),
        });
    }
    Ok(sha)
}

/// Turn a failed git process into the error the landing reports.
fn ensure_git(output: Output, command: &Command) -> Result<Output, ImproveError> {
    if output.status.success() {
        return Ok(output);
    }
    let rendered = format!(
        "{} {}",
        command.get_program().to_string_lossy(),
        command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(" ")
    );
    Err(ImproveError::Git {
        command: rendered,
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}
