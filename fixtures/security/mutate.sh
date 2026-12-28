#!/bin/sh
# The mutation matrix: remove each control, and watch the family's suite react.
#
# A security fixture that cannot fail is the defect this item exists to prevent,
# and the only way to know a test can fail is to make the control fail and read
# the verdict. Each row below names one control from `fixtures/security/**`,
# replaces its line with a pass-through, runs the family's suite, and compares
# the outcome with what the declaration says it should be:
#
#   red     the suite must fail, naming the test the fixture declares
#   green   the suite stays green *because the test cannot see the control* -
#           that is a finding, and `docs/security/review.md` records it with an
#           owner. A row expecting green is not a pass for the control; it is a
#           recorded defect in the test.
#
# Why a copy and not the lane
#   The mutation has to run somewhere the tree is allowed to be wrong. A copy
#   outside the checkout is that place, and AGENTS.md requires it: a fixture
#   under `target/` is inside a git repository, and a mutation of a file in the
#   lane is a lane that can be interrupted half-mutated. The copy is made from
#   the tree this script lives in, so a reviewer runs it on the frozen commit and
#   measures the same rows.
#
# Why the build cache is a variable
#   Eight suites over seven crates is one cold build and then one crate per row.
#   The default cache is a path of this script's own so two lanes cannot fight
#   over one target directory; `AUTOMATA_SECURITY_MUT_CACHE` overrides it for a host
#   that keeps its caches somewhere else.
#
# Exit codes
#   0  every row behaved as declared
#   1  a row did not: a control that is load-bearing in the declaration and green
#      here, or a control declared unable to fail that now fails (which means the
#      test was fixed, and the declaration is stale)
#   2  the matrix could not run: a tool is missing, or the copy could not be made
#
# A skip is not a pass. There is no row this script reports without running it.

set -eu

CDPATH=
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
root=$(CDPATH='' cd -- "$here/../.." && pwd)

for tool in cargo tar cp mv grep python3; do
    command -v "$tool" >/dev/null 2>&1 ||
        {
            printf 'CANNOT RUN  %s is not installed: the mutation matrix cannot run\n' "$tool" >&2
            exit 2
        }
done

work=${AUTOMATA_SECURITY_MUT_ROOT:-/tmp/opencode/automata-security-mut}
cache=${AUTOMATA_SECURITY_MUT_CACHE:-/var/tmp/automata-security-mut-cache}
rm -rf "$work" || {
    printf 'CANNOT RUN  cannot clear %s\n' "$work" >&2
    exit 2
}
mkdir -p "$work" || {
    printf 'CANNOT RUN  cannot create %s\n' "$work" >&2
    exit 2
}

# The copy is the tree the script lives in, minus the two directories that are
# derived: `target/` is a build output and `.git` is the repository the copy must
# not be inside.
(cd "$root" && tar -cf - --exclude=target --exclude=.git .) 2>/dev/null |
    (cd "$work" && tar -xf -) ||
    {
        printf 'CANNOT RUN  the tree could not be copied to %s\n' "$work" >&2
        exit 2
    }

failures=0

# mutate <fixture> <expected> <file> <old> <new> <cargo arguments...>
#
# `<fixture>` is `<family>/<name>`, the id `fixtures/security/run.py` derives from
# a declaration's directory and file stem. It is the key the census reads to
# refuse a fixture with no row, so the label is the link and not decoration: a
# row whose label is not a fixture reds the gate.
mutate() {
    label=$1
    expected=$2
    file=$3
    old=$4
    new=$5
    shift 5
    # The log is named after the fixture with `/` flattened, because a fixture id
    # is a path and a log is a file.
    log_name=$(printf '%s' "$label" | tr '/' '_')
    cp "$work/$file" "$work/$file.mutbak" ||
        {
            printf 'CANNOT RUN  cannot back up %s\n' "$file" >&2
            exit 2
        }
    status=0
    MUT_OLD=$old MUT_NEW=$new python3 - "$work/$file" <<'PY' || status=$?
import os, sys

path = sys.argv[1]
text = open(path, encoding="utf-8").read()
old, new = os.environ["MUT_OLD"], os.environ["MUT_NEW"]
if text.count(old) != 1:
    print(f"the fragment occurs {text.count(old)} times in {path}", file=sys.stderr)
    raise SystemExit(3)
open(path, "w", encoding="utf-8").write(text.replace(old, new))
PY
    if [ "$status" -ne 0 ]; then
        mv "$work/$file.mutbak" "$work/$file"
        printf 'FAIL  %-26s the mutation could not be applied (the control moved)\n' "$label" >&2
        failures=$((failures + 1))
        return
    fi
    suite_status=0
    # `cd "$work"` is load-bearing and was missing in the first draft: `cargo`
    # resolves the package from the *current directory*, so a matrix that
    # mutated the copy and built the lane measured the lane's unmutated source
    # and reported every control as not load-bearing. The copy is the tree under
    # test; the lane is only the source of it.
    (
        cd "$work" || exit 2
        CARGO_TARGET_DIR=$cache env -u PYTHONPATH cargo test "$@"
    ) >"$work/$log_name.log" 2>&1 || suite_status=$?
    mv "$work/$file.mutbak" "$work/$file"
    if [ "$suite_status" -eq 0 ]; then
        observed=green
    else
        observed=red
    fi
    # A red that never reached the harness is a compile error, not a verdict: the
    # mutated line has to build for the row to say anything about the test. A row
    # whose mutation does not compile is a red row for the wrong reason, which is
    # the same defect as a test that cannot fail, one step earlier.
    if [ "$observed" = red ] && ! grep -q '^test result:' "$work/$log_name.log"; then
        printf 'FAIL  %-26s the mutation did not compile, so nothing was tested\n' \
            "$label" >&2
        tail -n 20 "$work/$log_name.log" >&2
        failures=$((failures + 1))
        return
    fi
    # And the suite has to have run the copy. A `cargo test` started from the
    # lane builds the lane's unmutated source, and every row then reads as "the
    # control is not load-bearing" - which is what the first draft of this
    # script reported for every row it then had at once. The evidence is in the log:
    # cargo prints the manifest path it compiled, and it must be the copy's.
    if ! grep -qF "$work/crates/" "$work/$log_name.log"; then
        printf 'FAIL  %-26s the suite did not run the copy under %s\n' "$label" "$work" >&2
        failures=$((failures + 1))
        return
    fi
    # The failing test's name, when there is one: the row's whole claim is that
    # the suite reds *at the test the fixture names*, not somewhere else. The
    # name is qualified for a unit test (`http::tests::name`) and bare for an
    # integration test (`name`), so both shapes are read.
    named=$(sed -n 's/^    \([A-Za-z_][A-Za-z_0-9:]*\)$/\1/p' "$work/$log_name.log" | head -n 1)
    if [ "$observed" != "$expected" ]; then
        printf 'FAIL  %-26s expected %s, observed %s\n' "$label" "$expected" "$observed" >&2
        tail -n 20 "$work/$log_name.log" >&2
        failures=$((failures + 1))
        return
    fi
    printf '  %-26s %-5s  %s\n' "$label" "$observed" "${named:-no test named}"
}

# no_mutation <fixture> <reason>
#
# A row for a fixture whose control cannot be *removed* in a copy: an absence, or
# a fixture set that carries its own control on every invocation. It prints a row
# rather than staying silent, because a matrix that is silently three fixtures
# shorter than the corpus is the defect this row exists to prevent - and
# `fixtures/security/run.py` reads it as the fixture's row.
no_mutation() {
    printf '  %-26s %-5s  %s\n' "$1" "none" "$2"
}

printf 'mutation matrix\n'

# ---------------------------------------------------------------- the rows

# One row per fixture, keyed by `<family>/<name>`. `fixtures/security/run.py`
# reads these keys and refuses a declaration with no row, so a fixture that is
# added and not measured is a red gate rather than a review finding - which is
# how `secrets/env` went missing from the first version of this script.
#
# `red` means the control is load-bearing for the test the fixture names.
# `green` means it is not, and the fixture is therefore a `finding`: the test
# cannot see the control, and the review records that with an owner.

# The fence: a payload line printed without its two-space indent reaches column
# zero and can become a header. Two tests red, because the indent is the control
# for the file body and for an artifact alike.
mutate prompt-injection/file-body red crates/automata-context/src/section.rs \
    'format!("{DATA_INDENT}{line}")' 'line.to_owned()' \
    -p automata-context --test untrusted

# The label: flattened to one line so a caption cannot be a second request line.
# GREEN, and that is F3: the test compares whole lines, and the printed label
# carries a closing bracket, so the payload line it is meant to catch is never
# equal to the header it asserts about.
mutate prompt-injection/vault-note green crates/automata-context/src/section.rs \
    'label: one_line(&label.into()),' 'label: label.into(),' \
    -p automata-context --test untrusted

# The role half of a tool result: the compiler places the result as a message of
# its own role. RED at `prefix.rs`'s test, which asserts the last transcript
# message's role is `Role::Tool`.
#
# Two rows, and the second is the finding. Emptying the section *renderer* is
# GREEN across all five `untrusted` tests, because none of them builds a tool
# result: the test that the prompt-injection table used to name for this attack
# builds a retrieval block, so it cannot be the denial here. What the red row
# proves is that the role is asserted; what the green row proves is that the
# containment - that the tool text is absent from the system message - is
# asserted nowhere. That is F2, and it is a row rather than a sentence in the
# review because a claim a reviewer cannot rerun is deleted with the worktree.
mutate prompt-injection/mcp-response red crates/automata-context/src/compile.rs \
    'let need = messages_need(&self.meter, &input.tool_results);' \
    'let need = messages_need(&self.meter, &[]);' \
    -p automata-context --test prefix -- the_transcript_boundary_is_the_last_transcript_message
mutate prompt-injection/mcp-response green crates/automata-context/src/section.rs \
    'SectionKind::ToolResults => Body::Messages(input.tool_results.clone()),' \
    'SectionKind::ToolResults => Body::Messages(Vec::new()),' \
    -p automata-context --test untrusted

# The environment allowlist. Three rows, and only one of them reds - which is the
# whole of F4:
#
# - Widen the loop to the whole environment and it reds. That is the control the
#   test does see: which set the loop iterates.
# - Delete the loop and it stays GREEN. The test then proves nothing at all about
#   inheritance, and nothing tells it: with the loop gone the only entry is
#   `DETACH_MARKER`, which is set after it.
# - Delete `env_clear()` and it stays GREEN. `get_envs()` lists only the names the
#   loop set, so it cannot see that the child now inherits the whole parent
#   environment.
#
# The second and third rows are the measurement that makes F4 a finding rather
# than an assertion, and they are rows rather than prose because a measurement a
# reviewer cannot rerun is deleted with the worktree.
mutate secrets/env red crates/automata-client/src/launch.rs \
    'for name in INHERITED_ENV {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }' \
    'for (name, value) in std::env::vars_os() {
        command.env(name, value);
    }' \
    -p automata-client --lib -- no_var_outside_the_allowlist_reaches_the_daemon
mutate secrets/env green crates/automata-client/src/launch.rs \
    'for name in INHERITED_ENV {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }' \
    '' \
    -p automata-client --lib -- no_var_outside_the_allowlist_reaches_the_daemon
mutate secrets/env green crates/automata-client/src/launch.rs \
    '        .env_clear()
        .stdin(Stdio::null());' \
    '        .stdin(Stdio::null());' \
    -p automata-client --lib -- no_var_outside_the_allowlist_reaches_the_daemon

# The redactor: no match, no replacement, so a registered canary reaches every
# path the test plants it on.
mutate secrets/file red crates/automata-secrets/src/redact.rs \
    'if let Some((end, replacement)) = match_at(text, bytes, index, known) {' \
    'if let Some((end, replacement)) = None::<(usize, String)> {' \
    -p automata-secrets --test canary

# The body scan: a response body carrying a registered credential is written and
# returned instead of refused.
mutate secrets/mcp-response red crates/automata-net/src/client.rs \
    'if self.body_carries_a_registered_credential(&collected, extra) {' 'if false {' \
    -p automata-tools --lib -- http_a_body_carrying_a_registered_credential_is_refused

# The read capability: the host opens a path its grant does not carry.
mutate addon-escape/un-granted-read red crates/automata-wasm/src/host.rs \
    'self.require(HostCapability::ReadFile)?;' '();' \
    -p automata-wasm --test host -- capability_denied_names_the_addon_and_the_capability

# The read root: a resolved path is contained whatever root it is under, so a
# symlink inside the grant reaches /etc/passwd.
mutate addon-escape/read-root-escape red crates/automata-wasm/src/grant.rs \
    '&& self.read_roots.iter().any(|root| path.starts_with(root))' '' \
    -p automata-wasm --lib -- a_symlink_out_of_the_root_is_not_contained

# The tool grant: an un-granted tool call is served.
mutate addon-escape/un-granted-tool-call red crates/automata-wasm/src/host.rs \
    'if !self.grant.allows_tool(&tool) {' 'if false {' \
    -p automata-wasm --test host -- capability_denied_call_tool_names_the_addon_and_the_capability

# The vocabulary: an unknown tag parses as the first known one, so an addon can
# ask for something the build does not have a word for.
mutate addon-escape/manifest-vocabulary red crates/automata-addons/src/capability.rs \
    '_ => None,' '_ => Some(Self::ALL[0]),' \
    -p automata-addons --lib -- an_unknown_capability_names_the_addon_and_the_capability

# The export's leak gate, both directions. Disabled, a public artifact is
# written with the leaks in it and the nine shape tests red. Jammed shut, every
# export is refused and the clean control reds. One line, two fixtures, because a
# gate that only ever said no would pass the nine and fail the tenth.
mutate export-leak/leaks red crates/automata-vault/src/export.rs \
    'if !leaks.is_empty() {' 'if false {' \
    -p automata-vault --lib -- leak_fixtures
mutate export-leak/clean red crates/automata-vault/src/export.rs \
    'if !leaks.is_empty() {' 'if true {' \
    -p automata-vault --lib -- leak_fixtures_a_clean_public_note_is_exported

# ------------------------------------------------- two controls with no mutation

# A `no_mutation` row is a fixture whose control cannot be *removed* in a copy,
# and it carries the reason. It is a row, not an omission: the census reads it,
# so the matrix cannot quietly be three fixtures shorter than the corpus.
#
# - The sandbox family carries its own control, and a stronger one than a
#   deletion: every fixture runs the same attack twice, unconfined and through
#   `automata-sandbox-exec`, and the unconfined run must succeed. The unconfined run
#   *is* the mutation, on every invocation. `docs/security/review.md` records it.
# - The WASI refusal is an *absence*: the crate declares no WASI dependency and
#   the linker adds no WASI interface, so the mutation is an addition that does
#   not compile. `fixtures/security/run.py` asserts the absence in
#   `control.absent` instead.
no_mutation sandbox-escape/matrix \
    "the unconfined run of each escape fixture is the mutation, on every invocation"
no_mutation addon-escape/wasi-import \
    "the control is an absence; control.absent asserts it and an addition would not compile"

if [ "$failures" -ne 0 ]; then
    printf '\nFAIL  %s row(s) did not behave as declared\n' "$failures" >&2
    exit 1
fi
printf '\nOK  every row behaved as declared   (copy: %s, cache: %s)\n' "$work" "$cache"
