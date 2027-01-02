//! Detect a landing conflict through the real lander, for the board's tests.
//!
//! This is a seam, not a second landing path: it builds the same `Candidate`
//! the queue builds and calls `CoordinatorLander::land`, the only method that
//! moves `replen/dev`. It is run against a fixture whose landing is known to
//! conflict; a clean landing would merge, exactly as the queue would, so a
//! caller must expect the conflict.
//!
//! The wire form is NUL-separated fields on stdout:
//!
//! ```text
//! CONFLICT\0<reviewed>\0<path>\0<path>\0
//! LANDED\0<merge>\0
//! REFUSED\0<error>\0
//! ```
//!
//! Exit codes
//!   0  a detection was printed
//!   1  the lander refused before it could detect a conflict
//!   2  the arguments are wrong, or stdout could not be written

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use replen_base::replen_merge::{
    Candidate, ConflictOperation, CoordinatorLander, Lander, LaneName, MergeError,
};

fn main() -> ExitCode {
    let args = match Args::parse(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(message) => {
            eprintln!("PROBE_BAD_USAGE: {message}");
            return ExitCode::from(2);
        }
    };
    let item = match LaneName::new(&args.item) {
        Ok(item) => item,
        Err(error) => return refuse(&error.to_string()),
    };
    let candidate = match Candidate::new(item, args.title, args.reviewed) {
        Ok(candidate) => candidate,
        Err(error) => return refuse(&error.to_string()),
    };
    let mut lander = match CoordinatorLander::discover(&args.coord) {
        Ok(lander) => lander,
        Err(error) => return refuse(&error.to_string()),
    };
    let message = candidate.merge_message();
    match lander.land(&candidate, &message) {
        Ok(landing) => match write_fields(&["LANDED", landing.commit()]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("PROBE_WRITE_FAILED: {error}");
                ExitCode::from(2)
            }
        },
        Err(MergeError::Conflict {
            operation: ConflictOperation::Land,
            paths,
        }) => {
            let mut fields = vec!["CONFLICT", candidate.reviewed()];
            fields.extend(paths.iter().map(String::as_str));
            match write_fields(&fields) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("PROBE_WRITE_FAILED: {error}");
                    ExitCode::from(2)
                }
            }
        }
        Err(error) => refuse(&error.to_string()),
    }
}

/// The one detection this seams prints.
struct Args {
    coord: PathBuf,
    item: String,
    title: String,
    reviewed: String,
}

impl Args {
    fn parse<I: Iterator<Item = String>>(mut arguments: I) -> Result<Self, String> {
        let mut coord: Option<PathBuf> = None;
        let mut item: Option<String> = None;
        let mut title: Option<String> = None;
        let mut reviewed: Option<String> = None;
        while let Some(argument) = arguments.next() {
            match argument.as_str() {
                "--coord" => {
                    coord = Some(PathBuf::from(
                        arguments.next().ok_or("--coord needs a path")?,
                    ));
                }
                "--item" => item = Some(arguments.next().ok_or("--item needs a value")?),
                "--title" => title = Some(arguments.next().ok_or("--title needs a value")?),
                "--reviewed" => {
                    reviewed = Some(arguments.next().ok_or("--reviewed needs a value")?);
                }
                other => return Err(format!("unknown argument {other:?}")),
            }
        }
        Ok(Self {
            coord: coord.ok_or("--coord is required")?,
            item: item.ok_or("--item is required")?,
            title: title.ok_or("--title is required")?,
            reviewed: reviewed.ok_or("--reviewed is required")?,
        })
    }
}

/// Write the NUL-separated fields, and fail when stdout does.
fn write_fields(fields: &[&str]) -> std::io::Result<()> {
    let mut stdout = std::io::stdout().lock();
    for field in fields {
        stdout.write_all(field.as_bytes())?;
        stdout.write_all(b"\0")?;
    }
    stdout.flush()
}

/// Print the typed refusal and exit 1, or 2 when it could not be printed.
fn refuse(message: &str) -> ExitCode {
    let written = write_fields(&["REFUSED", message]);
    if let Err(error) = &written {
        eprintln!("PROBE_WRITE_FAILED: {error}");
    }
    eprintln!("REFUSED: {message}");
    if written.is_ok() {
        ExitCode::from(1)
    } else {
        ExitCode::from(2)
    }
}
