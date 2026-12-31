# Contributing to Headstate

Thanks for taking a look. Headstate is a small, opinionated macOS app —
this doc covers the one rule you can't infer from the code, plus the
day-to-day workflow.

## The privacy rule (read this first)

**Headstate is a public repository.** Fixtures, screenshots, and
documentation must use synthetic data — `octocat/hello-world`,
`octocat/spoon-knife`, and similar, drawn from GitHub's own demo org. Never
commit a real repository name, PR title, branch name, or URL from a private
employer or private codebase. Once something is pushed to a public repo's
history, it's effectively permanent.

CI enforces this on every push and PR via `scripts/check-privacy.sh`, which
scans for `github.com/<owner>/<repo>` URLs, `git@github.com:<owner>/<repo>`
SSH remotes, `<owner>/<repo>#<number>` issue/PR shorthand, GitHub
Enterprise Server URLs, `ssh://git@<host>/...git` clone URLs to any host,
employer email addresses, Slack/Atlassian workspace URLs, and
`PREFIX-NNNN`-shaped internal ticket IDs.

This script is an **allow-list**, deliberately. A deny-list would have to
spell out the very names it exists to keep out — putting them in the repo
in plain text and defeating itself. An allow-list also catches owners
nobody thought to enumerate ahead of time. If you legitimately need to
reference a new public repository owner (a real upstream dependency, for
example), add it to the `ALLOWED` list at the top of the script rather than
working around the check.

Run the guard locally before you push:

```
./scripts/check-privacy.sh
```

It should print `privacy check: clean`. If it doesn't, fix the reference
(swap in synthetic data) rather than adding the real owner to the
allow-list unless it's genuinely a public, legitimate dependency.

The guard also refuses to run (exit 2) if you have **untracked files** in
the working tree. `git grep`, which the guard uses, can only see tracked
and staged content — an untracked file is invisible to it, so a "clean"
result while one exists would be false. Run `git add` (or `git add -N` to
stage without changing content) on any new files and re-run the guard.

## Workflow

Install dependencies once with `yarn install --immutable`, then use the
Makefile targets for everything:

```
make doctor   # what a fresh checkout needs before lint can run
make dev      # run the app locally with live reload
make test     # cargo test + yarn vitest run
make lint     # cargo fmt --check, clippy, tsc, eslint, knip
make fmt      # cargo fmt (writes, doesn't just check)
```

**In a fresh checkout or a new worktree, run `make doctor` first.** `make
lint` assumes an environment that is already set up, and when it isn't
the error names none of its causes — an unlinked worktree fails with
"Couldn't find the node_modules state file" after `tsc` has already
started. `make doctor` answers that in one pass, tells you the command to
fix each thing, and does not fail over optional tools you may not need.

Run `make lint` and `make test` before opening a PR. Every CI check must be
green before merge — there's no fast-tracking a red check.

These targets are not the same thing as CI, and it's worth knowing where
they stop. `make lint` and `make test` cover the checks that answer in
seconds; CI additionally runs:

| What CI adds | Run it locally with |
| --- | --- |
| Race check — the Rust suite **three times** at `--test-threads=8` | `make test-race` |
| Text contrast, in the source and in rendered states | `make check-contrast` (once: `yarn playwright install chromium`) |
| `cargo deny check` for `src-tauri` (supply chain) | `make deny` |
| `cargo check` for the Intel target the release also builds | `make check-intel` |
| `yarn npm audit` | *(no target — needs the npm advisories service)* |
| A full `tauri build`, and the Windows/Linux `platform` jobs | *(CI only)* |

The race check is the one to reach for when a test passes locally and fails
in CI: **one green run does not prove a race is absent**, which is exactly
why CI repeats the suite. The other two are cheap insurance before a
release, since an arch-gated link failure or a new advisory would otherwise
first appear at tag time.

When the frontend test process exits without a Vitest summary (#1611),
download the `frontend-diagnostics` artifact from that run before its seven-day
retention expires:

```bash
gh run download RUN_ID -R StormKiln/headstate \
  --name frontend-diagnostics --dir /tmp/headstate-frontend-RUN_ID
```

Read `exit-code.txt` with `vitest.log`. A completed run also writes
`vitest.json`; a missing JSON file means the result is incomplete, not that
zero tests failed. The wrapper also discovers the expected files through Vitest and rejects
missing, duplicate, unsuccessful or incomplete report results even if Node
returns zero. `exit-code.txt` remains the native test-process exit, so a zero
there plus a failed step can mean the report completeness check rejected it. The wrapper invokes Node directly to preserve native signal
statuses (for example, 139 for SIGSEGV); Yarn can collapse those into exit 1.
Explicit `process.exit()` calls include a trace. The log includes per-file
heap measurements, and Node may write
a diagnostic report on a fatal error or uncaught exception. The wrapper
preserves a nonzero exit status; collecting an artifact does not turn the run
green. Node reports exclude environment variables and network details, but
inspect all diagnostic content before sharing it outside the repository.

Record the exact run, commit, last completed test and available process
reports before changing worker counts, timeouts or heap limits. An exit code
alone does not establish an out-of-memory cause. A later passing run is useful
reproduction evidence, but does not explain the original failure. For a
release, also follow the [release check-run policy](.claude/skills/release/SKILL.md):
a passing rerun does not erase earlier failed or cancelled attempts.

Setup and Clippy diagnostics (#1361/#1614) are retained for seven days in
`setup-diagnostics-JOB-OS` and `command-diagnostics-JOB-OS`. The command JSON
records stage, timestamps, elapsed time, output byte count and exit status;
its matching log contains the command's existing output. No arguments or
environment are copied into metadata. During a quiet command, a 30-second
heartbeat records time since output. Check annotations also record stage
starts and completions, including the third-party Node/toolchain/cache setup
boundaries, so a missing final log need not erase the last known stage.

The recorder forwards cancellation to its own process group and retains the
signal status. It does not add retries, change compiler budgets, or make a
failed command pass. A disconnected or destroyed runner can still lose local
artifacts; breadcrumbs cannot prove the cause of the original missing-log
incidents. If an annotation exists without a completion or artifact, report
that limit rather than infer a compiler deadlock or an out-of-memory event.

Two guards that used to be CI-only now run in `make lint` (via
`lint-deps`): `scripts/check-privacy.sh` and
`scripts/check-workflow-shells.py`. The privacy one matters most, because
it scans **commit messages** as well as files — catching it locally means
an edit, and catching it in CI means an amend or an interactive rebase
after the content has already reached a public remote.

Commit messages follow [Conventional Commits](https://www.conventionalcommits.org/)
(`feat:`, `fix:`, `docs:`, `refactor:`, `test:`, `chore:`, etc.) — look at
`git log` for the pattern the project already uses.

## The `cargo build --release` trap

If you work in `src-tauri/`, do not run `cargo build --release` (or plain
`cargo build`) directly and expect it to produce a runnable app.

`cargo build` only compiles the Rust binary. It has no idea the project
also has a frontend, so it skips Tauri's `beforeBuildCommand` (`yarn
build`), which is what actually compiles the React app into `dist/` and
embeds it in the bundle. The result: a binary that's noticeably smaller
than a real build (no embedded JS/CSS/assets), and if you launch it, the
window opens and renders a blank **white screen** — before any JavaScript
ever loads, because the frontend was never built or embedded in the first
place. There's no error message; it just never shows anything.

This burned a real debugging session, which is why it's called out here
instead of left to be rediscovered. Always build through Tauri:

```
make build            # or: yarn tauri build
```

`cargo test` and `cargo clippy` are fine to run directly from `src-tauri/`
— it's specifically *building the app bundle* that needs to go through
`tauri build`, since only that path runs `beforeBuildCommand`.

## Two lints that keep catching people

**`items_after_test_module`.** Appending a new function or constant to the
end of a Rust file puts it *after* `#[cfg(test)] mod tests`, which clippy
rejects. It compiles and the tests pass, so it only fails at `make lint` —
and it has caught this project three times. Insert new items **before** the
test module, not at the end of the file.

**Your local Rust may be older than CI's.** `clippy::unnecessary_sort_by`
fired on CI's 1.98 while passing locally on 1.93.1. A clean local `make
lint` is necessary but not sufficient; if CI disagrees, check
`rustc --version` before assuming a flake.

**And clippy caches, so a second local run can be a false green.** Two
6.0 PRs failed CI on lints (`clippy::manual_is_multiple_of`,
`non_snake_case`) that a local `cargo clippy` had just reported clean —
because nothing in the crate had changed since the previous run and
clippy replayed its cached verdict. `touch src-tauri/src/lib.rs` before
the run, or trust CI over a green that came back instantly.

## Resolving a conflict in an append-only file (#1176)

Several files are append-only registries that **every** feature touches:
`src/api/hooks.ts`, `src/api/tauri.ts`, `src-tauri/src/store/schema.rs`,
plus `commands.rs`, `lib.rs` and the two `surface.rs` tables. Two
branches appending to one list is the textbook conflict, and on a busy
epic every branch hits it.

The conflict is routine. **The shape of it is the trap.**

Git splits an append-only region mid-block, so each side of the hunk is
internally unbalanced by the same amount — the closing braces sit
*outside* the conflict and are shared by whichever side lands last.
Concatenating both sides therefore produces two merged function bodies
that look plausible and do not compile:

```
    rows.collect()
/// Record one session's token usage (#1134).    <- previous fn never closed
```

That happened four times on the 6.0 epic, and once it was pushed —
because the resolution *looked* like the import-list conflicts that
preceded it.

**So:**

- An **import list** is safe to resolve by keeping both sides. That is
  the benign case and the one people pattern-match on.
- **Anything with a body** — a function, a `describe`, a `match` arm —
  must be resolved at the **whole-block boundary**. Move a complete
  block; never stitch a line range.
- **Always run the build and the full tests after resolving**, before
  pushing. `git rebase --continue` succeeding proves nothing about
  whether the result compiles.
- When it gets messy, **`git rebase --abort`** and re-apply your change
  onto fresh `main` instead. On a small additive change that is faster
  and cannot produce this failure.

**Append new `describe` blocks at the end of a test file**, not before an
existing sibling. Two branches then touch disjoint regions and there is
no conflict to mis-resolve.

`scripts/check-merge-residue.py` catches markers that were committed
outright. It deliberately does **not** try to detect unbalanced braces —
`tsc` and `cargo build` do that correctly, and a second half-parser would
produce false positives and lull people into trusting it.

## When `main` goes red

A red `main` is a stop. It blocks everyone, and it blocks tagging — so the
first question is not "whose change was it" but "is anyone about to
release".

**Reproduce before you re-run.** A re-run is evidence only when the failure
does *not* reproduce. If it reproduces locally, it is a bug and the re-run
is how it gets shipped anyway. Two examples from one day:

- `a_seeded_budget_can_actually_refuse` reproduced at **4 failures in 6
  local runs** (#868). It had also *passed* on one `main` commit, so a
  green re-run was always available and would have proved nothing.
- `App.test.tsx:246` did **not** reproduce in 5 local runs (#898) — so the
  re-run was justified, and the work was to find out *why* CI differed. It
  races a lazy import that resolves in single-digit milliseconds locally.

The distinction is the whole rule: re-running a reproducible failure hides
it; re-running an unreproducible one is a legitimate step, and the next
step is to explain the difference.

**Capture the log before it disappears.** A superseding push cancels the
run, and a cancelled run's logs can become unreadable. If you re-run first,
you may destroy the only evidence.

**A flake that blocks a tag gets an issue, not a shrug.** Four were fixed
in one cycle, and two of them had doc comments *naming the hazard they then
committed* (#861, #868). `invariants.rs` now catches that shape
mechanically. Fix the assertion so it tests the property rather than a
proxy — do not add a retry, and do not raise a timeout. A retried race
check is a race check that no longer detects races.

**Revert or fix forward?** Fix forward if the cause is understood and the
fix is one cycle away. Otherwise revert — every minute red is a minute
nobody else can merge. Branch protection requires branches be current with
`main`, so a red `main` also means every open PR needs another cycle once
it clears.

**A merged release epic is not a shipped release.** The tag is the only
source of truth (see below). v5.12.0's work was merged and never tagged,
and the next person to pull "5.12" got the old build with every fixed bug
apparently still broken. Whoever merges the last PR owns cutting the tag,
or says out loud that they are not.

### Workflow lint stalls on macOS (#1826)

Homebrew actionlint 1.7.12 can deadlock while passing shell scripts to
shellcheck: it writes to a pipe before starting the child, and concurrent
workers can fill Darwin pipe buffers. The upstream fix starts the reader
before feeding the script. If workflow lint hangs with that version, build
the pinned fix in a temporary directory and run the full gate with it:

```sh
lint_tools=$(mktemp -d)
GOBIN="$lint_tools" go install github.com/rhysd/actionlint/cmd/actionlint@fd33e9f582a01a02885c93ae3775e1190cf63653
PATH="$lint_tools:$PATH" make lint
```

This requires Go and network access. It does not replace the installed tool
or disable shellcheck, workflow validation, or any other gate. The fix is
[upstream issue 650](https://github.com/rhysd/actionlint/issues/650); use a
released version containing it once available.

## Cutting a release

Releases are driven entirely by tags. There is nothing to click and no
version to bump by hand:

```
git tag v0.2.0
git push origin v0.2.0
```

That fires `.github/workflows/release.yml`, which:

1. **Stamps the version from the tag** into `package.json`,
   `src-tauri/tauri.conf.json`, and `src-tauri/Cargo.toml`. The tag is the
   single source of truth — those three files stay at whatever they say in
   `main` and are only rewritten inside the CI job, never committed. Without
   this, tagging `v0.2.0` would ship `Headstate_0.1.0_universal.dmg` and an
   About box reading `0.1.0`.
2. Builds a **universal** binary (Apple Silicon + Intel), so one download
   runs on both.
3. **Signs and notarizes it**, and verifies the result before uploading.
   Guarded on the Apple secrets (see below), which are present, so this runs
   on every release; a fork without them builds unsigned rather than
   failing.
4. Creates a draft with the complete desktop package set and generated notes,
   downloads it again, and verifies its hashes, updater URLs and signatures
   before publishing. A completed release is immutable: duplicate runs verify
   the existing delivery and do not overwrite its assets.

Admission waits for every observed CI workflow attempt, including queued runs
that have not registered check jobs yet, then applies the existing success-only
check gate. Tag CI attempts run concurrently; release workflows queue without
cancelling each other. Admission is checked again before publication.

Release notes contain a hidden `headstate-delivery-v1` provenance marker with
the source commit, owning run and artifact hashes. Preserve it when editing
the human-readable notes. Missing or conflicting evidence and another run's
unfinished draft stop publication; they do not authorize replacement uploads.

The tag must be `vMAJOR.MINOR.PATCH`. Anything else (`v1.2`, `latest`,
`vfoo`) fails the job early with a clear message rather than publishing a
mislabelled build.

**The release notes adapt to the signing state on their own.** With the
secrets in place the notes say the macOS build is signed and notarized;
without them, every release instead gets the `xattr -dr
com.apple.quarantine` instruction prepended automatically. No edit to the
workflow either way, and no stale instruction left behind for users to
follow unnecessarily. Windows is still unsigned and its SmartScreen note is
generated the same way.

If a tag or release fails, retain it and its diagnostics. Fix the cause on a
new commit, pass every required check, and cut the next patch version. Do not
delete, move or rerun a failed tag to bypass the
[release check-run policy](.claude/skills/release/SKILL.md).

## Code signing

macOS releases are **signed and notarized** as of v5.3.0. The steps live
in `.github/workflows/release.yml`, guarded on the secrets below, so a
fork without them still builds unsigned rather than failing. These are
the secrets the signing path reads (Settings → Secrets and variables →
Actions):

| Secret | What it is |
|---|---|
| `APPLE_CERTIFICATE` | Base64-encoded `.p12` export of a **Developer ID Application** certificate (not Apple Distribution, not Apple Development — those don't work for distribution outside the App Store) |
| `APPLE_CERTIFICATE_PASSWORD` | The password the `.p12` was exported with |
| `KEYCHAIN_PASSWORD` | Any password; used only for the throwaway keychain CI creates to hold the imported cert |
| `APPLE_ID` | The Apple ID email used for notarization |
| `APPLE_PASSWORD` | An [app-specific password](https://support.apple.com/en-ca/HT204397) for that Apple ID — not the account password |
| `APPLE_TEAM_ID` | The Apple Developer Team ID (found on the [membership page](https://developer.apple.com/account/#/membership)) |

`APPLE_SIGNING_IDENTITY` is deliberately not listed as a secret to set —
Tauri infers it from the imported `APPLE_CERTIFICATE` at build time, so
there's nothing to hardcode ahead of having a real certificate.

Verify a release actually got signed rather than trusting a green build —
the workflow takes the unsigned path silently when a secret is missing:

```
spctl -a -vvv -t install /Volumes/Headstate/Headstate.app
```

`accepted` with `source=Notarized Developer ID` is the answer you want.
`xcrun stapler validate` on the same path confirms the ticket is stapled,
which is what lets the app launch on a machine with no network.

Notarization adds real time to the macOS job: it waits on Apple's
service, and the first submission from a new signing identity took about
an hour where the build alone takes twelve minutes. Later ones are
usually far quicker.

Headstate started strictly read-only. Since the write path landed it can
also act on a pull request — merge, close, mark as draft, enqueue,
approve, request changes, comment, resolve or reply to a review thread,
re-run checks, update the branch, toggle auto-merge, and open a
package-update PR — but **only when you click that action in the app**.
Nothing runs on a timer, nothing is batched, and each write goes through
one module (`src-tauri/src/github/mutate.rs`) so the full list is in one
place. If you're proposing a change that would have Headstate write to
GitHub on its own initiative, expect that to be a bigger conversation
about scope, not a quick PR.
