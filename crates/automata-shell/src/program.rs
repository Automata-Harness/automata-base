//! Whether a program is a shell: the question the nesting refusal asks.
//!
//! A shell is refused as a command because its input is a script this parser
//! has not read: `-c` takes a command string, a non-flag argument is a script
//! file, and no argument at all means standard input. The refusal has one
//! question to answer - is this program a shell? - and the program's spelling
//! cannot answer it. `/usr/bin/rbash` is a link to `bash`; the kernel runs
//! `bash`, and a list of names that does not hold `rbash` waves it through.
//! That was a real defect: a policy allowing exactly `/usr/bin/rbash` ran a
//! `bash -c` string, and the broker had never been asked about `bash`.
//!
//! So the question is asked of the name the program is given - the located
//! `argv[0]`, not the raw word a script wrote - of the file that name resolves
//! to, and, when the program is a multi-call binary, of the arguments it is
//! given. [`shell_named`] matches the located basename and the resolved
//! basename against [`is_shell_name`], so a link to a shell is a shell whatever
//! it is called, and it follows the applet dispatch a multi-call binary
//! performs, so `busybox hush` is a shell. The located name matters for the
//! same reason the arguments do: a multi-call binary dispatches on the name it
//! was invoked as, so a link or copy *named* `hush` runs the hush applet with
//! no `hush` program in existence. Matching only the arguments left that
//! spelling open.
//!
//! # The dispatch is a loop, not one level
//!
//! `busybox_main` shifts one argument and calls `run_applet_and_exit` again, so
//! the name it dispatches on can itself be `busybox`: `busybox busybox hush`
//! reaches `hush` through two steps, and `busybox.static busybox hush` through
//! two as well. A check that read one argument would see `busybox`, find no
//! shell applet of that name, and allow the command. [`dispatched_shell`] is the
//! one model of the loop; the check and the test stand-in both follow it to the
//! first name that is not a prefix.
//!
//! The loop starts from the **located** name: `argv[0]` as the child receives
//! it, which `proc.bash` keeps in `Program::name` rather than the canonical path
//! it executes. The trailing-separator witness is `./sh/` against a multi-call
//! file: a string reader sees an empty last component there, while the kernel
//! sees `sh` after the separator is stripped, and the applet that starts is the
//! shell the check has to refuse.
//!
//! # Names and patterns
//!
//! Exactly one comparison here is a pattern, because exactly one dispatcher
//! reads one. busybox's `libbb/appletlib.c` sends any name whose first seven
//! bytes are `busybox` to `busybox_main`, which takes the applet from its
//! arguments, so [`MULTICALL`] is matched as a **prefix** of the located
//! basename and of every argument the loop consumes. `busybox.static` (a copy)
//! and `busybox-hush` (a hardlink) are the multi-call binary all the same, and
//! their first argument is the applet: `./busybox.static hush -c ...` is a
//! shell. An equality test let both spellings through under one exact
//! `proc.exec` grant.
//!
//! The **resolved** basename is a conservative over-approximation in the prefix
//! test, and it is documented as one rather than sold as kernel behaviour. A
//! multi-call binary dispatches on `argv[0]`, which the kernel builds from the
//! name the program was invoked as, not from the file that name resolves to: a
//! link named `myshell` to busybox is `myshell: applet not found` in real
//! busybox, so refusing it by its resolved `busybox` is a false positive. The
//! arm stays because it can only refuse something that could not have run a
//! shell, and because the test stand-in is a `#!` script: the kernel replaces a
//! script's `argv[0]` with the script's own path, so a stand-in whose resolved
//! name is `busybox` really would dispatch on the arguments where the real
//! binary would not. A conservative refusal keeps the check stricter than the
//! fixture instead of the other way round. The resolved basename still catches
//! a link to a **shell** (`rbash` -> `bash`), and that arm is not conservative:
//! the kernel executes that shell binary and the shell reads its script
//! whatever `argv[0]` says.
//!
//! Every other comparison is exact because the tool it models compares
//! exactly: [`SHELLS`] holds the names standalone shells are installed as,
//! [`APPLET_SHELLS`] holds busybox table entries (looked up by exact string),
//! and the resolved basename is the kernel's exact final path component after
//! every link was followed. `rbash` is exact in the other direction - the
//! filesystem resolved it to `bash` before the question was asked. `toybox` is
//! a second prefix dispatcher (`toy_find` in its `main.c` uses `strstart` on
//! `toybox`), and it is not covered here: `docs/permissions.md` lists it in the
//! wrapper class rather than pretending the sample is closed.
//!
//! [`SHELLS`] is a **sample, not a closure**. `nu`, `elvish`, `xonsh` and `osh`
//! are shells, and a command naming one of them is not refused by name. The set
//! of shells is open - anyone can write one - so no list closes it; a name list
//! is bounded by what someone thought to write down. The sandbox (R2.8) is the
//! boundary, and `docs/permissions.md` states this with the rest of the wrapper
//! class.
//!
//! # What no name can say
//!
//! A shell *copied* under an unrelated name - the bytes of `bash` in a file
//! called `myshell` - is a shell neither check can recognise, and neither can
//! a hardlink, which [`std::fs::canonicalize`] does not collapse. A shell whose
//! name is merely absent from the sample is the same limit. That is the
//! wrapper class `docs/permissions.md` documents rather than a gap this module
//! hides: `env`, `nice`, `timeout` and `setsid` run the program they are given,
//! a `#!` line chooses an interpreter, and `find -exec` starts one per match.
//! A policy that grants a program is a policy for what that program runs, and
//! the sandbox (R2.8) is the boundary around the call.

use std::path::Path;

/// The programs whose command line is a script of their own.
///
/// The set is by name, because a name is all a command has before the file
/// exists. It is matched against the written basename *and* the basename of the
/// file the name resolves to, which is what makes `rbash` a shell through being
/// a link to `bash` rather than through a second entry per alias.
///
/// It is a **sample, not a closure**: `nu`, `elvish`, `xonsh` and `osh` are
/// shells this list does not hold, and adding one would only move the boundary.
/// The set of shells is open; the module documentation says how that limit is
/// handled.
const SHELLS: [&str; 11] = [
    "ash", "bash", "csh", "dash", "fish", "ksh", "mksh", "sh", "tcsh", "yash", "zsh",
];

/// The multi-call binary that runs another program when it is named one.
///
/// `busybox` is not itself a shell: `busybox ls` is `ls`. It is a shell when the
/// dispatch reaches a shell applet, so it needs an arm of its own rather than an
/// entry in [`SHELLS`]. It is matched as a **prefix**, not an equality:
/// `libbb/appletlib.c` routes any basename whose first seven bytes are `busybox`
/// to `busybox_main`, which shifts one argument and dispatches again. A copy
/// named `busybox.static` and a hardlink named `busybox-hush` dispatch the same
/// way, at every step of the loop.
const MULTICALL: &str = "busybox";

/// The `busybox` applets that are shells and are not in [`SHELLS`].
///
/// `busybox sh` is covered by [`SHELLS`]. `hush` and `msh` are busybox's own
/// shells. No standalone program of either name is installed, but that says
/// nothing: a multi-call binary dispatches on the name it was invoked as, so a
/// link or a copy named `hush` runs the applet all the same. Both spellings -
/// `busybox hush` and a file named `hush` - are matched against this list.
const APPLET_SHELLS: [&str; 2] = ["hush", "msh"];

/// The last component of `program`, which is the name the system looks up.
///
/// `program` is expected to be a located name: the kernel gives the child the
/// path after `.` components and a trailing separator are removed, and
/// `proc.bash` passes that value. A raw word with a trailing separator has an
/// empty last component here, which is why the executor names the program from
/// `Program::name` rather than the spelling the script wrote.
fn basename(program: &str) -> &str {
    program.rsplit('/').next().unwrap_or(program)
}

/// The shell `name` is called, when it is a shell's name.
fn shell_name(name: &str) -> Option<&'static str> {
    SHELLS.iter().copied().find(|shell| *shell == name)
}

/// The busybox applet a shell name may be, when it is one.
fn applet_shell(name: &str) -> Option<&'static str> {
    shell_name(name).or_else(|| APPLET_SHELLS.iter().copied().find(|applet| *applet == name))
}

/// Whether `name` is the multi-call binary: any basename beginning `busybox`.
///
/// `libbb/appletlib.c` tests the first seven bytes, not equality, so
/// `busybox.static` (a copy) and `busybox-hush` (a hardlink) are the same
/// dispatcher as `busybox` and consume the next argument all the same.
fn is_multicall(name: &str) -> bool {
    name.starts_with(MULTICALL)
}

/// The shell a multi-call dispatch reaches, following every prefix.
///
/// This is the one model of `busybox_main`: while the name it holds is the
/// multi-call binary, it shifts one argument and dispatches again on that
/// argument's basename. `name` is the located name the kernel gives as
/// `argv[0]`; `arguments` are the words after it. The first name that is not a
/// prefix is the applet, and [`applet_shell`] answers whether it is a shell.
///
/// The loop is why one level is not enough. `busybox busybox hush` shifts to
/// `busybox`, which is still the dispatcher, and shifts again to `hush`; a
/// check that stopped at the first argument would call `busybox` an applet,
/// find no shell of that name, and allow the command. A prefix with no argument
/// left dispatches nothing (`busybox` alone prints usage), so it is not a
/// shell.
fn dispatched_shell(name: &str, arguments: &[&str]) -> Option<&'static str> {
    let mut name = basename(name);
    for argument in arguments {
        if !is_multicall(name) {
            return applet_shell(name);
        }
        name = basename(argument);
    }
    if is_multicall(name) {
        return None;
    }
    applet_shell(name)
}

/// Whether `name` is a shell's name.
///
/// This is a written name or the basename of a resolved file, not a path:
/// `/bin/bash` answers `true` for `bash` and `false` for `/bin/bash`. A caller
/// that has a path asks [`shell_named`], which matches the path's last
/// component itself. The answer holds the standalone shells (`SHELLS`) and
/// the busybox applets (`APPLET_SHELLS`), because a multi-call binary makes
/// an applet's name a shell's name.
#[must_use]
pub fn is_shell_name(name: &str) -> bool {
    applet_shell(name).is_some()
}

/// The shell a command names, when its program is one.
///
/// `program` is the program's name as the kernel will read it: the located
/// `argv[0]`, not necessarily the word as typed. `proc.bash` passes
/// `Program::name`, which strips `.` components and a trailing separator the
/// way the kernel's own lookup does, so `./sh/` arrives as `sh`. The parser
/// passes the word it read, which is the same name whenever the word is a
/// plain path. `real` is the path the program resolves to, when the caller has
/// resolved it: the parser passes the canonical path of an absolute program,
/// and `proc.bash` passes the canonical path it authorised, so a link to a
/// shell is caught even when the program was written relative to the
/// workspace. `arguments` are the words after the program, which only the
/// multi-call binary reads.
///
/// The answer is the shell's name - `bash` for `/usr/bin/rbash`, `hush` for
/// `busybox hush`, `busybox busybox hush` and a link named `hush` to busybox -
/// or `None` when the program is not a shell. The multi-call arms follow the
/// dispatch loop modelled by `dispatched_shell`, so a prefix stacked on a
/// prefix reaches the applet at the end rather than stopping at the first
/// argument.
///
/// The written basename is matched against `SHELLS` and `APPLET_SHELLS`
/// before the dispatch. For the written name that is not a convenience: a
/// multi-call binary dispatches on `argv[0]`, so `./hush` - a link, or a copy,
/// named for the applet - runs the shell applet without any program of that
/// name existing. The resolved basename is matched for the other direction: a
/// link named `rbash` to `bash` runs the bash binary, and bash does not care
/// what `argv[0]` says. A resolved basename beginning `busybox` is also
/// followed - with the same dispatch loop - as a **conservative
/// over-approximation**: real busybox reads `argv[0]`, so `myshell` linking to
/// busybox is `myshell: applet not found`, but refusing the spelling can only
/// lose a command that could not have run a shell, and it keeps the check
/// stricter than a `#!` stand-in whose own resolved path is what the kernel
/// hands it as `$0`.
#[must_use]
pub fn shell_named(program: &str, real: Option<&Path>, arguments: &[&str]) -> Option<&'static str> {
    let written = basename(program);
    if let Some(shell) = applet_shell(written) {
        return Some(shell);
    }
    let resolved = real
        .and_then(Path::file_name)
        .and_then(|name| name.to_str());
    if let Some(shell) = resolved.and_then(applet_shell) {
        return Some(shell);
    }
    if is_multicall(written) {
        return dispatched_shell(written, arguments);
    }
    if let Some(name) = resolved
        && is_multicall(name)
    {
        return dispatched_shell(name, arguments);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shell_name_is_a_shell() {
        for name in [
            "bash", "sh", "csh", "tcsh", "fish", "zsh", "dash", "hush", "msh",
        ] {
            assert!(is_shell_name(name), "{name} is a shell");
        }
        for name in ["echo", "busybox", "myshell"] {
            assert!(!is_shell_name(name), "{name} is not a shell's name");
        }
    }

    #[test]
    fn a_path_asks_about_its_last_component() {
        assert_eq!(
            shell_named("/bin/bash", None, &[]),
            Some("bash"),
            "a path is a path, and its last component is the name"
        );
        assert_eq!(shell_named("/bin/echo", None, &[]), None);
        // The caller passes the located name. A raw word with a trailing
        // separator has an empty last component and is not this function's
        // question; `proc.bash` strips the separator in `resolve` and passes
        // `Program::name`, which is the name the kernel gives the child.
        assert_eq!(
            shell_named("/bin/bash/", None, &[]),
            None,
            "a trailing separator is the caller's to strip, not this function's"
        );
    }

    #[test]
    fn a_real_path_that_is_a_shell_is_one() {
        // `rbash` is deliberately not in `SHELLS`: it is a link to `bash`, and
        // the resolved name is what says so. Without a real path there is
        // nothing to match, which is why the parser resolves an absolute one and
        // `proc.bash` resolves the path it authorised.
        assert_eq!(shell_named("rbash", None, &[]), None);
        assert_eq!(
            shell_named("rbash", Some(Path::new("/usr/bin/bash")), &[]),
            Some("bash")
        );
        assert_eq!(
            shell_named("/tmp/myshell", Some(Path::new("/bin/echo")), &[]),
            None
        );
    }

    #[test]
    fn the_shell_list_is_a_sample_not_a_closure() {
        // These are shells. None is on `SHELLS`, and that is the documented
        // limit rather than an oversight: the set of shells is open, so a name
        // list can only ever be a sample, and the wrapper class in
        // `docs/permissions.md` is where that boundary is stated. The assertion
        // makes the claim executable: if a test ever starts refusing these by
        // name, this test says the sample grew, and the docs must follow.
        for name in ["nu", "elvish", "xonsh", "osh"] {
            assert_eq!(
                shell_named(name, None, &[]),
                None,
                "{name} is a shell and is not on the sample"
            );
        }
    }

    #[test]
    fn an_applet_name_is_a_shell_in_either_spelling() {
        // The written name is what a multi-call binary dispatches on. A link
        // and a copy named `hush` can start the applet when no `hush` program
        // exists, so the written basename has to be a shell name too.
        for applet in ["hush", "msh"] {
            assert_eq!(
                shell_named(applet, None, &[]),
                Some(applet),
                "{applet} written with no resolution"
            );
            assert_eq!(
                shell_named(applet, Some(Path::new("/bin/busybox")), &["-c"]),
                Some(applet),
                "{applet} written over a busybox file"
            );
            let resolved = format!("/workspace/{applet}");
            assert_eq!(
                shell_named("myshell", Some(Path::new(&resolved)), &[]),
                Some(applet),
                "a resolved basename of {applet} is the same applet"
            );
        }
        assert_eq!(
            shell_named("busybox", None, &["hush"]),
            Some("hush"),
            "busybox hush is a shell"
        );
        // An ordinary program is not a shell because its first argument names
        // an applet; only a multi-call binary reads that word.
        assert_eq!(shell_named("echo", None, &["hush"]), None);
    }

    #[test]
    fn every_shell_and_applet_name_is_refused_in_both_spellings() {
        for name in ["hush", "msh", "ash", "sh", "bash", "zsh", "ksh"] {
            assert_eq!(
                shell_named(name, None, &[]),
                Some(name),
                "{name} as the written name"
            );
            assert_eq!(
                shell_named("busybox", None, &[name]),
                Some(name),
                "busybox {name} as the first argument"
            );
        }
        // `rbash` is on neither list because it is a link to `bash` on the
        // systems that have it, and busybox has no `rbash` applet. The resolved
        // arm covers the link; the busybox arm truthfully does not cover a name
        // busybox cannot dispatch.
        assert_eq!(shell_named("rbash", None, &[]), None);
        assert_eq!(shell_named("busybox", None, &["rbash"]), None);
        assert_eq!(
            shell_named("rbash", Some(Path::new("/usr/bin/bash")), &[]),
            Some("bash")
        );
    }

    #[test]
    fn a_prefixed_busybox_basename_is_the_multicall_binary() {
        // busybox's `appletlib.c` tests the first seven bytes, not equality,
        // so a copy or a hardlink that keeps the prefix is the dispatcher.
        // The witnesses in `automata-tools` are a copy named `busybox.static` and a
        // hardlink named `busybox-hush`; this is the rule they ask.
        for name in ["busybox.static", "busybox-hush", "busyboxfoo"] {
            assert_eq!(
                shell_named(name, None, &["hush"]),
                Some("hush"),
                "{name} hush is the hush applet"
            );
            assert_eq!(
                shell_named(name, None, &["ls"]),
                None,
                "{name} ls is not a shell"
            );
            assert_eq!(
                shell_named(name, None, &[]),
                None,
                "{name} with no applet dispatches nothing"
            );
        }
        // The located name, not the resolved file, is what the dispatch reads:
        // a copy that keeps the prefix has its own basename in `argv[0]`.
        assert_eq!(
            shell_named("/workspace/busybox.static", None, &["hush"]),
            Some("hush"),
            "a located copy of busybox is the multicall binary"
        );
        // The prefix is at the start. A name that merely contains `busybox` is
        // not a dispatcher, and a check written with `contains` would pass the
        // cases above while refusing an ordinary program.
        assert_eq!(shell_named("mybusybox", None, &["hush"]), None);
    }

    #[test]
    fn the_dispatch_follows_every_multicall_prefix() {
        // `busybox_main` shifts one argument and calls `run_applet_and_exit`
        // again, so a name can stack prefixes: the first `busybox` dispatches
        // `busybox`, which dispatches the applet. One level stopped at the
        // first argument, read `busybox` as an applet, and allowed.
        for program in ["busybox", "busybox.static", "/workspace/busybox-hush"] {
            assert_eq!(
                shell_named(program, None, &["busybox", "hush", "-c", "echo x"]),
                Some("hush"),
                "{program} busybox hush reaches the hush applet"
            );
            assert_eq!(
                shell_named(program, None, &["busybox", "busybox", "sh", "-c", "echo x"]),
                Some("sh"),
                "{program} busybox busybox sh reaches the sh applet"
            );
            assert_eq!(
                shell_named(program, None, &["busybox", "ls"]),
                None,
                "{program} busybox ls is not a shell"
            );
            assert_eq!(
                shell_named(program, None, &["busybox"]),
                None,
                "a prefix at the end of the arguments dispatches nothing"
            );
        }
        // An argument's own path is not the name the applet table holds: the
        // basename is, which is the rule `dispatched_shell` applies.
        assert_eq!(
            shell_named("busybox", None, &["./busybox", "hush"]),
            Some("hush"),
            "the argument's basename is the next name"
        );
    }

    #[test]
    fn a_resolved_multicall_name_is_a_conservative_refusal() {
        // Real busybox gives a multi-call binary the name it was invoked as as
        // `argv[0]`; the file it resolves to says nothing to `busybox_main`, so
        // `myshell` linking to busybox is `myshell: applet not found`. This arm
        // is a conservative over-approximation, not kernel behaviour: refusing
        // can only lose a command that could not have run a shell, and it keeps
        // the check stricter than a `#!` stand-in whose resolved path is the
        // `$0` the kernel gives it. The refusal is documented as such.
        for real in ["/bin/busybox", "/bin/busybox.static", "/bin/busybox-hush"] {
            assert_eq!(
                shell_named("myshell", Some(Path::new(real)), &["hush"]),
                Some("hush"),
                "a resolved {real} under a different argv[0] is refused conservatively"
            );
            assert_eq!(
                shell_named("myshell", Some(Path::new(real)), &["busybox", "sh"]),
                Some("sh"),
                "the conservative arm follows the same dispatch loop"
            );
        }
        // A resolved basename that *is* a shell's stays one: the kernel runs
        // that shell binary, and a shell reads its script whatever `argv[0]`
        // says. `rbash` is the witness.
        assert_eq!(
            shell_named("myshell", Some(Path::new("/bin/bash")), &["-c", "echo x"]),
            Some("bash"),
            "a resolved shell name is a shell under any argv[0]"
        );
    }

    #[test]
    fn a_multicall_binary_is_a_shell_only_for_a_shell_applet() {
        assert_eq!(shell_named("busybox", None, &["sh"]), Some("sh"));
        assert_eq!(shell_named("busybox", None, &["ash"]), Some("ash"));
        assert_eq!(shell_named("busybox", None, &["hush"]), Some("hush"));
        assert_eq!(shell_named("busybox", None, &["ls"]), None);
        assert_eq!(shell_named("busybox", None, &[]), None);
        assert_eq!(
            shell_named("/bin/sh", Some(Path::new("/bin/busybox")), &["-c"]),
            Some("sh"),
            "a link named for a shell is a shell before the multicall arm runs"
        );
    }
}
