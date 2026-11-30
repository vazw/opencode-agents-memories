#!/usr/bin/env bash
# check-test-isolation.sh — executable half of docs/agents/test-isolation.md
#
# Usage: check-test-isolation.sh [--page PATH] [--self-test]
#   --page PATH   check another page; PATH resolves relative to the current
#                 directory (default: docs/agents/test-isolation.md).
#   --self-test   prove non-vacuity: run every check against mutants of the
#                 real page and fail if any mutant passes.
#
# Exit 0 = every check passed. Exit 1 = the first failing check printed
#   FAIL <check-name>: <what>   to stderr.
#
# This script runs no Cargo, no test and no network. In self-test mode it
# writes only under its own mktemp -d and the scratch base directory that
# holds it (TMPDIR when set and non-empty, else <repo>/.tmp/scratch). It
# removes nothing, not even that scratch directory: on failure it prints the
# path so it can be inspected.
#
# Strictness: shellcheck scripts/check-test-isolation.sh must exit 0 with no
# finding at any severity (not only warning-or-above). Any unavoidable finding
# is silenced with one `# shellcheck disable=SC#### # <reason>` at its site.
#
# No reliance on `set -e`, and no `cmd && cmd && cmd` chain whose status is the
# last element's. Each check is the last command of its own function or is
# guarded by an explicit `|| die`, and every negation sits in `if … then die … fi`.

set -uo pipefail

root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd) || exit 1
page=docs/agents/test-isolation.md
idle_src=crates/mem-profile/src/idle_scheduler.rs
self=0

die() { printf 'FAIL %s: %s\n' "$1" "$2" >&2; exit 1; }

fence=$(printf '\140\140\140')

while [ "$#" -gt 0 ]; do
    case "$1" in
        --page)
            [ "$#" -ge 2 ] || die usage '--page needs a path'
            page=$2
            shift 2
            ;;
        --self-test)
            self=1
            shift
            ;;
        -h | --help)
            printf 'usage: %s [--page PATH] [--self-test]\n' "$0"
            exit 0
            ;;
        *)
            die usage "unknown argument: $1"
            ;;
    esac
done

# Toggle extractor: a fence pair is always recoverable, and an unpaired fence
# cannot silently truncate the scan. `page` proves the count is even first.
fenced() { awk -v f="$fence" 'index($0, f) == 1 { on = !on; next } on' "$1"; }

# Count occurrences of a fixed string from a heading section, inclusive of the
# heading line and up to (excluding) the next H2 heading.
section_count() {
    awk -v h="$1" -v n="$2" '
        $0 == "## " h { insec = 1; next }
        insec && /^## / { insec = 0 }
        insec {
            s = $0
            while ((i = index(s, n)) > 0) { c++; s = substr(s, i + length(n)) }
        }
        END { print c + 0 }
    ' "$page"
}

# 1. page
check_page() {
    [ -f "$page" ] || die page "missing page: $page"
    [ -s "$page" ] || die page "empty page: $page"
    local first count
    first=$(head -n 1 -- "$page")
    [ "$first" = '# Test isolation and Git safety (issue 175 execution contract)' ] ||
        die page "wrong title line in $page"
    count=$(grep -c "^$fence" -- "$page")
    [ $(( count % 2 )) -eq 0 ] || die page "odd number of fence lines: $count"
}

# 2. link
check_link() {
    local tm=docs/agents/testing.md dir
    [ -f "$tm" ] || die link "missing file: $tm"
    grep -qF -- 'test-isolation.md' "$tm" || die link "no test-isolation.md reference in $tm"
    dir=$(dirname -- "$tm")
    [ -f "$dir/test-isolation.md" ] || die link "link target does not resolve: $dir/test-isolation.md"
}

# 3. headings
check_headings() {
    local want=(
        '## Scope and authority'
        '## Executable checks'
        '## Run identity'
        '## Scratch, prefixes and symlinks'
        '## One fresh TMPDIR per Cargo invocation'
        '## Sandbox, loopback and host ports'
        '## Git gate G1–G4'
        '## The .githooks exception'
        '## Target dispositions'
        '## Target reconciliation'
        '## The four executables'
        '## Harness listing'
        '## Shared sweep rail (mem-profile)'
        '## Replay subshells'
        '## Lint and format commands'
        '## Stop conditions'
        '## Acceptance criteria coverage'
    )
    local count h n
    count=$(grep -c '^## ' -- "$page")
    [ "$count" -eq 17 ] || die headings "expected 17 H2 lines, found $count"
    for h in "${want[@]}"; do
        n=$(grep -cxF -- "$h" "$page")
        [ "$n" -eq 1 ] || die headings "heading not exactly once ($n): $h"
    done
}

# 4. clippy-lines
check_clippy() {
    local hook=.githooks/pre-commit l198 l200
    [ -f "$hook" ] || die clippy-lines "missing hook: $hook"
    l198=$(sed -n '198p' "$hook" | sed 's/^[[:space:]]*//')
    l200=$(sed -n '200p' "$hook" | sed 's/^[[:space:]]*//')
    [ -n "$l198" ] || die clippy-lines "hook line 198 is empty"
    [ -n "$l200" ] || die clippy-lines "hook line 200 is empty"
    grep -qxF -- "$l198" "$page" || die clippy-lines "page missing verbatim clippy --lib line"
    grep -qxF -- "$l200" "$page" || die clippy-lines "page missing verbatim clippy --all-targets line"
}

# 5. fmt-form
check_fmt() {
    local tm=docs/agents/testing.md
    [ -r "$page" ] || die fmt-form "unreadable page: $page"
    [ -r "$tm" ] || die fmt-form "unreadable file: $tm"
    grep -qF -- 'cargo fmt --all --check' "$page" || die fmt-form "page lacks cargo fmt --all --check"
    grep -qF -- 'cargo fmt --all --check' "$tm" || die fmt-form "$tm lacks cargo fmt --all --check"
    if grep -qF -- 'cargo fmt --all --check --all-targets' "$page"; then
        die fmt-form "page carries a --all-targets format gate"
    fi
}

# 6. executables
check_executables() {
    local issue=.scratch/rust-port/issues/175-profile-learner-is-a-singleton.md cmd
    [ -r "$issue" ] || die executables "unreadable issue 175 file: $issue"
    local cmds=(
        'cargo test -p mem-bridge --test profile_learning_wiring'
        'cargo test -p mem-profile --test learning_round'
        'cargo test -p mem-profile --test user_prompt_identity'
        'cargo test -p mem-profile --lib idle_scheduler::tests::test_second_idle_keeps_one_pending_arm_per_session -- --exact'
    )
    for cmd in "${cmds[@]}"; do
        grep -qF -- "$cmd" "$page" || die executables "page missing command: $cmd"
        grep -qF -- "$cmd" "$issue" || die executables "issue 175 missing command: $cmd"
    done
}

# 7. target-files
# Precondition: U1 is created by issue 175, so it must be present exactly once,
# inside `mod tests` of $idle_src. Zero or two-plus occurrences fail.
check_target_files() {
    local f src u1=test_second_idle_keeps_one_pending_arm_per_session n mt ln
    for f in \
        crates/mem-bridge/tests/profile_learning_wiring.rs \
        crates/mem-profile/tests/learning_round.rs \
        crates/mem-profile/tests/user_prompt_identity.rs; do
        [ -f "$f" ] || die target-files "missing test file: $f"
    done
    src=$idle_src
    [ -f "$src" ] || die target-files "missing source file: $src"
    n=$(grep -owF -- "$u1" "$src" | wc -l)
    [ "$n" -eq 1 ] || die target-files "U1 test name occurs $n time(s) in $src, want exactly 1"
    mt=$(grep -n -- '^mod tests {' "$src" | head -n 1 | cut -d: -f1)
    ln=$(grep -nF -- "$u1" "$src" | cut -d: -f1)
    if [ -z "$mt" ] || [ "$ln" -le "$mt" ]; then
        die target-files "U1 test name is not inside mod tests of $src"
    fi
    grep -qF -- "U1 is present exactly once in \`mod tests\`" "$page" ||
        die target-files "page does not state the U1 precondition"
}

# 8. hook-facts
check_hook_facts() {
    local hook=.githooks/pre-commit vals rc
    [ -f "$hook" ] || die hook-facts "missing hook: $hook"
    vals=$(git -C "$root" config --get-all core.hookspath)
    rc=$?
    [ "$rc" -eq 0 ] || die hook-facts "git config --get-all core.hookspath exited $rc"
    [ "$vals" = '.githooks' ] || die hook-facts "effective core.hookspath is not .githooks: [$vals]"
    grep -qF -- '.githooks/pre-commit:134' "$page" || die hook-facts "page does not cite .githooks/pre-commit:134"
}

# 9. ac-map
check_ac() {
    local n
    n=$(grep -cE '^AC[1-9] → ' "$page")
    [ "$n" -eq 9 ] || die ac-map "expected 9 AC map lines, found $n"
}

# 10. dispositions
check_dispositions() {
    local hdr='| Package | Target | Disposition | Compile status | Reason / note |' n
    n=$(grep -cxF -- "$hdr" "$page")
    [ "$n" -eq 1 ] || die dispositions "exact header row occurs $n time(s), want 1"
    n=$(grep -oF -- 'one disposition per (package, target)' "$page" | wc -l)
    [ "$n" -eq 1 ] || die dispositions "rule sentence occurs $n time(s), want 1"
    n=$(grep -oF -- 'mem-core/project_scope' "$page" | wc -l)
    [ "$n" -eq 1 ] || die dispositions "mem-core/project_scope occurs $n time(s), want 1"
}

# 11. prohibition
check_prohibition() {
    grep -qxF -- 'No run invokes the pre-commit hook.' "$page" ||
        die prohibition "missing whole-line sentence: No run invokes the pre-commit hook."
    grep -qxF -- 'git commit is not part of any 175 run.' "$page" ||
        die prohibition "missing whole-line sentence: git commit is not part of any 175 run."
}

# 12. no-invocation
check_no_invocation() {
    if grep -qF -- 'bash .githooks' "$page"; then
        die no-invocation "page invokes bash .githooks"
    fi
    if grep -qF -- 'sh .githooks' "$page"; then
        die no-invocation "page invokes sh .githooks"
    fi
    if grep -qF -- 'git commit -' "$page"; then
        die no-invocation "page instructs git commit -"
    fi
    local a b
    a=$(grep -oF -- 'git commit' "$page" | wc -l)
    b=$(grep -oF -- 'git commit is not part of any 175 run' "$page" | wc -l)
    [ "$a" -eq "$b" ] || die no-invocation "unmatched git commit mentions: $a vs commit-sentence $b"
}

# 13. forbidden
check_forbidden() {
    local count body
    count=$(grep -c "^$fence" -- "$page")
    [ $(( count % 2 )) -eq 0 ] || die forbidden "odd number of fence lines: $count"
    body=$(fenced "$page")
    if printf '%s\n' "$body" | grep -qF -- 'rm -rf'; then
        die forbidden "a fenced block contains rm -rf"
    fi
    if printf '%s\n' "$body" | grep -qF -- '--mode=reembed-scope'; then
        die forbidden "a fenced block contains --mode=reembed-scope"
    fi
    if printf '%s\n' "$body" | grep -qF -- 'cargo test --workspace'; then
        die forbidden "a fenced block contains cargo test --workspace"
    fi
}

# 14. hook-path-count
check_hook_path() {
    local total cites m scope_count
    total=$(grep -oF -- '.githooks/pre-commit' "$page" | wc -l)
    cites=$(grep -o '\.githooks/pre-commit:[0-9]\{1,\}' "$page" | wc -l)
    [ "$cites" -eq 4 ] || die hook-path-count "citation count is $cites, want 4"
    for m in 134 159 198 200; do
        grep -qF -- ".githooks/pre-commit:$m" "$page" || die hook-path-count "missing citation :$m"
    done
    [ "$total" -eq 7 ] || die hook-path-count "page total is $total, want 7"
    scope_count=$(section_count 'Git gate G1–G4' '.githooks/pre-commit')
    [ "$scope_count" -eq 1 ] || die hook-path-count "§Git gate G1–G4 count is $scope_count, want 1"
    scope_count=$(section_count 'The .githooks exception' '.githooks/pre-commit')
    [ "$scope_count" -eq 3 ] || die hook-path-count "§The .githooks exception count is $scope_count, want 3"
    scope_count=$(section_count 'Lint and format commands' '.githooks/pre-commit')
    [ "$scope_count" -eq 3 ] || die hook-path-count "§Lint and format commands count is $scope_count, want 3"
}

run_checks() {
    page=$1
    check_page
    check_link
    check_headings
    check_clippy
    check_fmt
    check_executables
    check_target_files
    check_hook_facts
    check_ac
    check_dispositions
    check_prohibition
    check_no_invocation
    check_forbidden
    check_hook_path
}

# Add a fenced block carrying $2 to file $1 (mutant construction only).
add_fence() {
    printf '%s\n%s\n%s\n' "$fence" "$2" "$fence" >>"$1"
}

# Run the checks against a mutant; require exit 1 AND the expected FAIL name.
expect_fail() {
    local name=$1 path=$2 expect=$3 out rc
    out=$( (run_checks "$path") 2>&1 )
    rc=$?
    if [ "$rc" -eq 0 ]; then
        die "selftest-$name" "mutant passed but must fail (expected FAIL $expect)"
    fi
    if ! printf '%s\n' "$out" | grep -qF "FAIL $expect:"; then
        die "selftest-$name" "mutant failed for the wrong reason (expected FAIL $expect)"
    fi
    printf 'ok %-22s -> FAIL %s:\n' "$name" "$expect"
}

# Scratch base for --self-test: TMPDIR when it is set and non-empty, else the
# repository's own .tmp/scratch (gitignored). Never /tmp, /var/tmp or $HOME.
# A base that cannot be created is fatal and names the resolved path.
scratch_resolve() {
    local base=${TMPDIR:-}
    [ -n "$base" ] || base=$root/.tmp/scratch
    mkdir -p -- "$base" || die selftest-env "cannot create scratch base: $base"
    printf '%s\n' "$base"
}

# Build a mutated copy of this script under $tmp/env-<name>/scripts by
# replacing the one line equal to $2 with $3. Prints the copy's path. The
# literal match makes a drifted source line a loud failure, never a silent
# no-op mutation. Requires $tmp from self_test.
script_mutant() {
    local name=$1 old=$2 new=$3 dir ln
    dir=$tmp/env-$name/scripts
    mkdir -p -- "$dir" || die "selftest-$name" "cannot create $dir"
    ln=$(grep -nxF -- "$old" "$0" | cut -d: -f1)
    [ -n "$ln" ] || die "selftest-$name" 'mutant source line not found'
    [ "$(printf '%s\n' "$ln" | wc -l)" -eq 1 ] ||
        die "selftest-$name" 'mutant source line is ambiguous'
    {
        head -n $(( ln - 1 )) -- "$0"
        printf '%s\n' "$new"
        tail -n +$(( ln + 1 )) -- "$0"
    } >"$dir/check-test-isolation.sh" || die "selftest-$name" 'cannot write mutant'
    printf '%s\n' "$dir/check-test-isolation.sh"
}

# Run a mutated copy with TMPDIR unset; require exit 1, the FAIL name, and
# (when $3 is non-empty) that the message names that path or wording.
expect_env_fail() {
    local name=$1 script=$2 want_path=$3 out rc
    out=$( ( env -u TMPDIR bash "$script" --self-test ) 2>&1 )
    rc=$?
    [ "$rc" -ne 0 ] || die "selftest-$name" 'mutant passed but must fail'
    printf '%s\n' "$out" | grep -qF 'FAIL selftest-env:' ||
        die "selftest-$name" 'mutant failed for the wrong reason'
    if [ -n "$want_path" ]; then
        printf '%s\n' "$out" | grep -qF -- "$want_path" ||
            die "selftest-$name" "failure message does not name $want_path"
    fi
    printf 'ok %-22s -> FAIL selftest-env:\n' "$name"
}

self_test() {
    local tmpbase tmp m m_ln u1ok def_base want_base ro mut tmpd got
    local m_default m_mkdir m_die m_tmp
    # selftest-env: with TMPDIR unset the base resolves under the repository
    # root, not /tmp, and is created on demand. `die` inside the substitution
    # already named the failure, so only the status is propagated.
    def_base=$( unset TMPDIR; scratch_resolve ) || exit 1
    [ "$def_base" = "$root/.tmp/scratch" ] ||
        die selftest-env "TMPDIR-unset default is $def_base, want $root/.tmp/scratch"
    printf 'ok %-22s -> %s\n' env-default "$def_base"

    tmpbase=$(scratch_resolve) || exit 1
    tmp=$(mktemp -d -- "$tmpbase/test-isolation.XXXXXXXX") ||
        die selftest-env "mktemp failed in $tmpbase"
    want_base=${TMPDIR:-$root/.tmp/scratch}
    [ "$tmpbase" = "$want_base" ] ||
        die selftest-env "scratch base is $tmpbase, want $want_base"
    [ "${tmp#"$want_base"/}" != "$tmp" ] ||
        die selftest-env "scratch $tmp is outside $want_base"

    # env-tmpdir-wins: TMPDIR, when set and non-empty, beats the default.
    tmpd=$tmp/tmpprobe
    got=$( TMPDIR=$tmpd; scratch_resolve ) || exit 1
    [ "$got" = "$tmpd" ] || die selftest-env "TMPDIR $tmpd not honoured (got $got)"
    printf 'ok %-22s -> %s\n' env-tmpdir-wins "$got"

    # m-env-uncreatable: a base that exists as a regular file cannot be a
    # scratch directory. A copy of this script in a sandbox root resolves
    # $root to that sandbox, so TMPDIR-unset must fail loudly and name it.
    ro=$tmp/ro
    mkdir -p -- "$ro/scripts" "$ro/.tmp" || die selftest-env "cannot create $ro"
    cp -- "$0" "$ro/scripts/check-test-isolation.sh" ||
        die selftest-env "cannot copy script into $ro"
    : >"$ro/.tmp/scratch" || die selftest-env "cannot create $ro/.tmp/scratch"
    expect_env_fail m-env-uncreatable "$ro/scripts/check-test-isolation.sh" \
        "cannot create scratch base: $ro/.tmp/scratch"

    # The mutation literals are exact source lines of this file; single quotes
    # keep them literal, including the `$` the mutated code must contain.
    # shellcheck disable=SC2016 # literal source text; its $ must not expand
    m_default='    [ -n "$base" ] || base=$root/.tmp/scratch'
    # shellcheck disable=SC2016 # literal source text; its $ must not expand
    m_mkdir='    mkdir -p -- "$base" || die selftest-env "cannot create scratch base: $base"'
    # shellcheck disable=SC2016 # literal source text; its $ must not expand
    m_die='    [ -n "$base" ] || die selftest-env "TMPDIR is unset (no /tmp fallback)"'
    m_tmp="    [ -n \"\$base\" ] || base=\"$tmp/envmut-probe\""

    # m-env-die: the old TMPDIR-unset hard-fail is restored.
    mut=$(script_mutant m-env-die "$m_default" "$m_die") || exit 1
    expect_env_fail m-env-die "$mut" ""

    # m-env-no-mkdir: base creation removed, so mktemp must fail loudly.
    mut=$(script_mutant m-env-no-mkdir "$m_mkdir" '    :') || exit 1
    expect_env_fail m-env-no-mkdir "$mut" ""

    # m-env-tmp: the default points at a writable directory outside
    # $root/.tmp, standing in for a /tmp fallback; the base equality must
    # reject it. The literal outer scratch path keeps the probe off /tmp.
    mut=$(script_mutant m-env-tmp "$m_default" "$m_tmp") || exit 1
    expect_env_fail m-env-tmp "$mut" ""

    # U1 source fixture: U1 present exactly once inside mod tests. The real
    # source is not used here, because at BASE it lacks U1 by design.
    u1ok=$tmp/idle_scheduler-ok.rs
    printf '%s\n' 'mod tests {' '    #[test]' \
        '    fn test_second_idle_keeps_one_pending_arm_per_session() {}' '}' >"$u1ok"
    idle_src=$u1ok

    if ! ( run_checks "$page" ); then
        die selftest-baseline 'the real page did not pass its own checks'
    fi
    printf 'baseline ok: %s\n' "$page"

    # m-empty: truncate to zero bytes.
    m=$tmp/m-empty.md
    cp -- "$page" "$m"
    : >"$m"
    expect_fail m-empty "$m" page

    # m-missing: a path that does not exist.
    expect_fail m-missing "$tmp/m-missing.md" page

    # m-reembed: appended fenced block with a prohibited engine mode.
    m=$tmp/m-reembed.md
    cp -- "$page" "$m"
    add_fence "$m" 'mem-store --mode=reembed-scope'
    expect_fail m-reembed "$m" forbidden

    # m-rmrf: appended fenced block containing rm -rf.
    m=$tmp/m-rmrf.md
    cp -- "$page" "$m"
    add_fence "$m" 'rm -rf scratch-dir'
    expect_fail m-rmrf "$m" forbidden

    # m-workspace: appended fenced workspace test.
    m=$tmp/m-workspace.md
    cp -- "$page" "$m"
    add_fence "$m" 'cargo test --workspace'
    expect_fail m-workspace "$m" forbidden

    # m-no-prohibition: delete the first prohibition sentence.
    m=$tmp/m-no-prohibition.md
    cp -- "$page" "$m"
    sed -i '/^No run invokes the pre-commit hook\.$/d' "$m"
    expect_fail m-no-prohibition "$m" prohibition

    # m-no-commit-sentence: delete the second prohibition sentence.
    m=$tmp/m-no-commit-sentence.md
    cp -- "$page" "$m"
    sed -i '/^git commit is not part of any 175 run\.$/d' "$m"
    expect_fail m-no-commit-sentence "$m" prohibition

    # m-no-clippy-lib: delete the verbatim clippy --lib line.
    m=$tmp/m-no-clippy-lib.md
    cp -- "$page" "$m"
    sed -i '/^cargo clippy --workspace --lib --/d' "$m"
    expect_fail m-no-clippy-lib "$m" clippy-lines

    # m-fmt-alltargets: an --all-targets format gate.
    m=$tmp/m-fmt-alltargets.md
    cp -- "$page" "$m"
    printf '%s\n' 'cargo fmt --all --check --all-targets' >>"$m"
    expect_fail m-fmt-alltargets "$m" fmt-form

    # m-citation-moved: relocate the :159 citation into §Scope and authority.
    m=$tmp/m-citation-moved.md
    cp -- "$page" "$m"
    sed -i '/\.githooks\/pre-commit:159/d' "$m"
    m_ln=$(grep -n '^## Scope and authority$' "$m" | head -n 1 | cut -d: -f1)
    sed -i "${m_ln}a The clippy provenance citation lives here: .githooks/pre-commit:159" "$m"
    expect_fail m-citation-moved "$m" hook-path-count

    # m-extra-mention: an extra bare hook-path mention under §Scope and authority.
    m=$tmp/m-extra-mention.md
    cp -- "$page" "$m"
    m_ln=$(grep -n '^## Scope and authority$' "$m" | head -n 1 | cut -d: -f1)
    sed -i "${m_ln}a The tracked hook lives at .githooks/pre-commit." "$m"
    expect_fail m-extra-mention "$m" hook-path-count

    # m-duplicate-citation: a second :198 citation.
    m=$tmp/m-duplicate-citation.md
    cp -- "$page" "$m"
    printf '%s\n' 'The citation repeats here: .githooks/pre-commit:198' >>"$m"
    expect_fail m-duplicate-citation "$m" hook-path-count

    # m-wrong-number: :200 becomes :201.
    m=$tmp/m-wrong-number.md
    cp -- "$page" "$m"
    sed -i 's#\.githooks/pre-commit:200#.githooks/pre-commit:201#' "$m"
    expect_fail m-wrong-number "$m" hook-path-count

    # m-heading-renamed: an H2 becomes an H3.
    m=$tmp/m-heading-renamed.md
    cp -- "$page" "$m"
    sed -i 's/^## Lint and format commands$/### Lint and format commands/' "$m"
    expect_fail m-heading-renamed "$m" headings

    # m-heading-spaced: a second space after ##.
    m=$tmp/m-heading-spaced.md
    cp -- "$page" "$m"
    sed -i 's/^## Lint and format commands$/##  Lint and format commands/' "$m"
    expect_fail m-heading-spaced "$m" headings

    # m-project-scope-twice: a second mem-core/project_scope row.
    m=$tmp/m-project-scope-twice.md
    cp -- "$page" "$m"
    printf '%s\n' '| mem-core/project_scope | OMITTED-UNSAFE | BUILT | duplicate row |' >>"$m"
    expect_fail m-project-scope-twice "$m" dispositions

    # m-merged-column: rename the Compile status header cell.
    m=$tmp/m-merged-column.md
    cp -- "$page" "$m"
    sed -i 's/| Disposition | Compile status |/| Disposition | Disposition \/ compile |/' "$m"
    expect_fail m-merged-column "$m" dispositions

    # m-hook-invocation: an inline hook invocation.
    m=$tmp/m-hook-invocation.md
    cp -- "$page" "$m"
    printf '%s\n' 'Run bash .githooks/pre-commit first.' >>"$m"
    expect_fail m-hook-invocation "$m" no-invocation

    # m-ac-merged: delete the AC9 line.
    m=$tmp/m-ac-merged.md
    cp -- "$page" "$m"
    sed -i '/^AC9 → /d' "$m"
    expect_fail m-ac-merged "$m" ac-map

    # m-u1-claimed: the page stops stating the U1 precondition.
    m=$tmp/m-u1-claimed.md
    cp -- "$page" "$m"
    sed -i 's/U1 is present exactly once in/U1 is absent from/' "$m"
    expect_fail m-u1-claimed "$m" target-files

    # m-u1-removed: source fixture without U1 (zero occurrences).
    m=$tmp/idle_scheduler-removed.rs
    sed '/test_second_idle_keeps_one_pending_arm_per_session/d' "$u1ok" >"$m"
    idle_src=$m
    expect_fail m-u1-removed "$page" target-files

    # m-u1-duplicated: source fixture with U1 twice inside mod tests.
    m=$tmp/idle_scheduler-duplicated.rs
    cp -- "$u1ok" "$m"
    printf '%s\n' '    #[test]' '    fn test_second_idle_keeps_one_pending_arm_per_session() {}' >>"$m"
    idle_src=$m
    expect_fail m-u1-duplicated "$page" target-files

    # m-u1-outside-tests: U1 present once, but outside any mod tests block.
    m=$tmp/idle_scheduler-outside.rs
    printf '%s\n' 'fn test_second_idle_keeps_one_pending_arm_per_session() {}' >"$m"
    idle_src=$m
    expect_fail m-u1-outside-tests "$page" target-files

    printf 'SELFTEST PASS 29/29 (scratch: %s)\n' "$tmp"
}

if [ "$self" -eq 1 ]; then
    self_test
else
    run_checks "$page"
    printf 'PASS: %s satisfies every check\n' "$page"
fi
