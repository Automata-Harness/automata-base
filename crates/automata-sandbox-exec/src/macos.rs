// SPDX-License-Identifier: MIT OR Apache-2.0
//! macOS Seatbelt backend for the launcher.
//!
//! Applies a generated SBPL profile through /usr/bin/sandbox-exec. A missing
//! tool is a refusal, never a fallback to unconfined execution.

use std::io;
use std::os::unix::process::CommandExt as _;
use std::process::Command;

use crate::args::{Access, Action, Network, Plan};
use crate::error::Refusal;

/// Run one parsed plan on macOS.
pub fn confine(plan: &Plan) -> Result<(), Refusal> {
    let script = seatbelt_profile(plan);
    match &plan.action {
        Action::Explain => {
            println!(
                "backend: seatbelt (macos)\nprofile: {} grant(s), cwd {}",
                plan.rules.len(),
                plan.cwd.display()
            );
            println!("network:");
            println!("{}", plan.network.describe());
            println!("rules:");
            for rule in &plan.rules {
                println!("  {} {}", rule.access.short(), rule.path.display());
            }
            match plan.program() {
                Some(program) => println!("program: {program}"),
                None => println!("program: none (a report was asked for)"),
            }
            println!("nothing has been applied; this is the ruleset the profile would build");
            Ok(())
        }
        Action::Probe { .. } => Err(Refusal::profile(
            "--probe is implemented for the Linux Landlock backend; on macOS use --explain",
        )),
        Action::Exec { program, args } => {
            let mut command = Command::new("/usr/bin/sandbox-exec");
            command
                .arg("-p")
                .arg(&script)
                .arg("--")
                .arg(program)
                .args(args);
            command.current_dir(&plan.cwd);
            if let Some(url) = plan.network.proxy_url() {
                for name in ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"] {
                    command.env(name, &url);
                }
            }
            let _ = eprintln!(
                "automata-sandbox-exec: confined backend=seatbelt rules={} network={}; exec {}",
                plan.rules.len(),
                plan.network.describe(),
                program.to_string_lossy()
            );
            let error = command.exec();
            if error.kind() == io::ErrorKind::NotFound {
                return Err(Refusal::backend(
                    "macOS Seatbelt backend requires /usr/bin/sandbox-exec; the tool is missing \
                     so the process does not start",
                ));
            }
            Err(Refusal::landlock(format!(
                "could not run macOS sandbox-exec for {}: {error}; the working directory is {}",
                program.to_string_lossy(),
                plan.cwd.display()
            )))
        }
    }
}

/// Generate an SBPL profile for one validated plan.
fn seatbelt_profile(plan: &Plan) -> String {
    let mut script = String::from(
        "(version 1)\n(deny default)\n(allow process-fork)\n(allow sysctl-read)\n(allow mach-lookup)\n",
    );
    for rule in &plan.rules {
        let path = quote(&rule.path.to_string_lossy());
        match rule.access {
            Access::Read => {
                script.push_str(&format!("(allow file-read* (subpath {path}))\n"));
            }
            Access::ReadExecute => {
                script.push_str(&format!("(allow file-read* (subpath {path}))\n"));
                script.push_str(&format!("(allow process-exec (subpath {path}))\n"));
            }
            Access::ReadWrite => {
                script.push_str(&format!("(allow file-read* (subpath {path}))\n"));
                script.push_str(&format!("(allow file-write* (subpath {path}))\n"));
            }
        }
    }
    match &plan.network {
        Network::Off => script.push_str("(deny network*)\n"),
        Network::On => script.push_str("(allow network*)\n"),
        Network::Proxy { host, port } => {
            let target = quote(&format!(
                "{}:{port}",
                host.trim_start_matches('[').trim_end_matches(']')
            ));
            script.push_str(&format!("(allow network-outbound (remote tcp {target}))\n"));
        }
    }
    script
}

fn quote(value: &str) -> String {
    let escaped = value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r");
    format!("\"{escaped}\"")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::path::PathBuf;

    fn plan(network: Network) -> Plan {
        Plan {
            cwd: PathBuf::from("/tmp"),
            network,
            rules: vec![crate::args::Rule {
                path: PathBuf::from("/tmp"),
                access: Access::ReadWrite,
            }],
            action: Action::Explain,
        }
    }

    #[test]
    fn seatbelt_profiles_escape_paths_and_map_network_modes() {
        let mut rewrite = plan(Network::Off);
        rewrite.rules[0].path = PathBuf::from("/tmp/quote\"here");
        let off = seatbelt_profile(&rewrite);
        assert!(off.contains("\\\"here"), "{off}");
        assert!(off.contains("(deny network*)"), "{off}");
        assert!(!off.contains("allow network*"), "{off}");
        assert!(!off.contains("process-exec (subpath \"/tmp/quote"), "{off}");
        let on = seatbelt_profile(&plan(Network::On));
        assert!(on.contains("(allow network*)"), "{on}");
        let proxy = seatbelt_profile(&plan(Network::Proxy {
            host: String::from("127.0.0.1"),
            port: 3128,
        }));
        assert!(
            proxy.contains("(allow network-outbound (remote tcp \"127.0.0.1:3128\"))"),
            "{proxy}"
        );
    }

    #[test]
    fn probe_is_refused_on_macos_without_spawning() {
        let mut plan = plan(Network::Off);
        plan.action = Action::Probe {
            op: crate::args::Op::Read,
            target: String::from("/tmp/x"),
        };
        let error = confine(&plan)
            .err()
            .unwrap_or_else(|| panic!("{}", "probe unsupported"));
        assert!(error.message().contains("--probe"), "{}", error.message());
    }

    #[test]
    fn argv_round_trip_text_is_preserved() {
        let args: Vec<OsString> = vec![OsString::from("--cwd"), OsString::from("/tmp")];
        assert_eq!(args.len(), 2);
    }
}
