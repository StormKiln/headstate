.PHONY: dev build test test-rust test-ui lint lint-rust lint-ui lint-deps lint-workflows fmt icons \
	mobile-frontend lint-mobile test-mobile check-mobile-ios check-mobile-android check-native-ios check-native-android \
	deny-mobile deny-stepup ios-init android-init icons-mobile ios-device android-device \
	deny test-race check-intel doctor bench-transcript bench-transcript-browser bench-worktrees-browser \
	check-shell-scroll check-launch-size shadcn-add

# ---- Mobile companion (src-mobile) ---------------------------------------
#
# A separate crate with its own lockfile; see src-mobile/Cargo.toml for
# why. None of these targets is part of `lint` or `test` above: the
# desktop gates stay exactly what CI runs, and the mobile ones need the
# iOS or Android toolchain (#518 gives them their own CI job).
#
# `TAURI_APP_PATH` is load-bearing on every `yarn tauri` call. Yarn runs
# package scripts from the workspace root, and from there the Tauri CLI
# finds `src-tauri` first -- so without it `yarn tauri ios init` sets up
# the DESKTOP crate for iOS. This was observed, not inferred.
#
# The shared frontend, built for the phone. `tauri ios build` runs this
# itself through `beforeBuildCommand`; it is here for anyone driving
# xcodebuild directly. `cargo check` and `cargo test` do NOT need it:
# the crate was verified to compile with `dist/` absent.
mobile-frontend:
	VITE_TARGET=mobile yarn build

# `--workspace`: src-mobile is a small workspace whose members are the
# in-repo plugins under src-mobile/plugins; without the flag only the
# app crate is linted and tested.
lint-mobile:
	cd src-mobile && cargo fmt --check
	cd src-mobile && cargo clippy --workspace --all-targets -- -D warnings
	# Native compilation has separate platform gates; literal bridge names
	# still need this check because native compilation cannot compare Rust strings.
	python3 scripts/check-plugin-commands.test.py
	python3 scripts/check-plugin-commands.py

test-mobile:
	cd src-mobile && cargo test --workspace

# Proves the phone-only dependencies (reqwest on rustls/aws-lc-rs, rcgen)
# cross-compile: aws-lc-sys builds C and assembly for the target, which
# a host `cargo check` never exercises.
check-mobile-ios:
	rustup target add aarch64-apple-ios
	cd src-mobile && cargo check --target aarch64-apple-ios

# Needs an Android NDK: aws-lc-sys looks for `aarch64-linux-android-clang`
# and fails without one (observed). Run through `yarn tauri android`
# tooling or with NDK_HOME set.
check-mobile-android:
	rustup target add aarch64-linux-android
	cd src-mobile && cargo check --target aarch64-linux-android

# Actual plugin packages, isolated from generated app projects and source caches.
check-native-android:
	python3 scripts/check-native.py android

check-native-ios:
	python3 scripts/check-native.py ios

deny-mobile:
	cd src-mobile && cargo deny check

# The step-up crate was the one with a lockfile and no advisory check at
# all (#1008) -- `fmt`, `clippy` and `test` ran against it, `cargo deny`
# never did. `scripts/check-lockfile-agreement.py` fails if a crate with a
# lockfile is missing from this set, so the next one cannot be added
# silently.
deny-stepup:
	cd crates/headstate-stepup && cargo deny check

# Install and run on a REAL device, for the pairing walkthrough
# (docs/mobile-pairing-walkthrough.md). The walkthrough refuses
# simulators and emulators, correctly: they have no Secure Enclave, no
# Keystore-backed biometric gate, and iOS does not show the
# local-network prompt in the simulator -- so three of the things the
# run exists to check cannot be checked there.
#
# `--open` hands off to Xcode rather than building headless. Signing a
# development build needs a team, and the committed project carries none
# (`DEVELOPMENT_TEAM` is absent by design -- it is personal to whoever
# builds, and the release workflow injects its own). Xcode's Signing &
# Capabilities tab is where a person selects theirs, once, and the
# setting stays in their local checkout.
#
# `--host` goes with `--open`, per Tauri's own help: a device cannot
# reach `localhost`, so the dev server has to be served on the public
# network address. Vite already listens on 0.0.0.0 for this to work.
#
# Not a release path. Store builds come from `mobile-release.yml` on a
# `mobile-v*` tag; see docs/mobile-release-process.md.
ios-device:
	TAURI_APP_PATH=src-mobile yarn tauri ios dev --open --host

# The Android equivalent. `tauri android dev` installs over adb, so a
# device with USB debugging on and `adb devices` listing it is all that
# is needed -- no signing team, and no Play Console.
android-device:
	TAURI_APP_PATH=src-mobile yarn tauri android dev

# Regenerates gen/apple. The generated project is committed; re-run only
# when Tauri's template changes, and review the diff.
ios-init:
	TAURI_APP_PATH=src-mobile yarn tauri ios init --ci

# Same for gen/android. Needs an Android SDK with ANDROID_HOME and
# NDK_HOME set; the `mobile-android` CI job is the machine that has one.
android-init:
	TAURI_APP_PATH=src-mobile yarn tauri android init --ci

# The companion's icons, from the same master as the desktop. `yarn tauri
# icon` emits every platform's variant; the phone keeps the iOS and
# Android sets plus the 1024px source, and the desktop's icons are not
# touched.
icons-mobile:
	yarn tauri icon src-tauri/icons/icon-master.png -o src-mobile/icons
	cd src-mobile/icons && rm -f 128x128.png 128x128@2x.png 32x32.png 64x64.png \
		icon.icns icon.ico Square*.png StoreLogo.png

dev:
	yarn tauri dev

build:
	yarn tauri build

test: test-rust test-ui

# The shared step-up crate is a PATH DEPENDENCY of src-tauri, not a
# workspace member, so `cd src-tauri && cargo test` compiles it and runs
# none of its tests. It has to be named, or the one place canonical
# bytes, the header grammar and `verify` now live would be the one place
# nothing tests (#695). It is listed first because everything downstream
# of it is meaningless if the protocol itself is broken.
test-rust:
	cd crates/headstate-stepup && cargo test
	cd src-tauri && cargo test

test-ui: check-wire-contract
	yarn vitest run

# ---- Transcript performance (#1487) --------------------------------------
#
# The measured half of docs/transcript-performance.md: generates the four
# fixtures (1k and 10k messages, a 70 MB tool-heavy file, one 5 MB tool
# result), times the transcript reads against them in a RELEASE build, and
# parses each page payload the way the webview receives it. Not in `test`:
# it writes ~110 MB to a temporary directory and its durations describe
# the machine, so it is run on purpose and its tables go in the PR.
#
# Pass BENCH_TRANSCRIPT_OUT=<dir> to keep the fixtures and payloads there;
# otherwise they go to a fresh temporary directory that is removed after.
# One shell for the whole recipe, so both halves see the SAME directory.
bench-transcript:
	@out="$(BENCH_TRANSCRIPT_OUT)"; [ -n "$$out" ] || out="$$(mktemp -d)"; \
	( cd src-tauri && HEADSTATE_TRANSCRIPT_BENCH=1 HEADSTATE_TRANSCRIPT_BENCH_OUT="$$out" \
		cargo test --release --lib read_bench -- --ignored --nocapture --test-threads=1 ) \
	&& node --expose-gc scripts/transcript-receive-bench.mjs "$$out"; status=$$?; \
	[ -n "$(BENCH_TRANSCRIPT_OUT)" ] || rm -rf "$$out"; exit $$status

# The viewer in a browser (#1480, the harness #1487 designed): writes each
# fixture's three production windows, builds the harness page (vite.harness.config.ts,
# into dist-harness), and opens every page in Playwright's Chromium to
# take B1 (open to first paint), B2 (long tasks while scrolling) and B3
# (heap); then B4 (idle live-follow cost, nudges, eviction; about three
# minutes per end fixture in real time) and a B5 estimate (page bytes over the
# real-text compression ratio). HARNESS_PHASES=open,follow,growth,b5 picks parts.
# Not in `test` or CI, for bench-transcript's reason: its figures
# describe the machine. Needs the browser once:
# `yarn playwright install chromium` (or HARNESS_CHANNEL=chrome to use an
# installed Chrome).
bench-transcript-browser:
	node --test scripts/transcript-browser-inputs.test.mjs
	@out="$(BENCH_TRANSCRIPT_OUT)"; [ -n "$$out" ] || out="$$(mktemp -d)"; \
	( cd src-tauri && HEADSTATE_TRANSCRIPT_PAYLOADS_OUT="$$out" \
		cargo test --release --lib read_bench::transcript_message_payloads -- --ignored --nocapture ) \
	&& yarn vite build -c vite.harness.config.ts \
	&& node scripts/transcript-browser-bench.mjs "$$out"; status=$$?; \
	[ -n "$(BENCH_TRANSCRIPT_OUT)" ] || rm -rf "$$out"; exit $$status
# The document never scrolls (#1583): builds the shell harness page
# (vite.harness.config.ts, into dist-harness) and opens the real app tree
# in Playwright's Chromium with long generated lists, at a desktop size,
# the minimum window and a phone width. Asserts the document stays at
# scrollTop 0 and no taller or wider than the window, with the Settings
# button inside it, after every inner list is scrolled to its end, its
# last row focused and wheeled at -- and that the index.css lock holds
# when the document is forced taller. jsdom does no layout, so no vitest
# can; `src/shellLock.test.ts` is the cheap half that runs in `test-ui`.
# Not in `test` or CI: it needs a browser, installed once with
# `yarn playwright install chromium`. HARNESS_ENGINE=webkit runs
# Playwright's WebKit instead (`yarn playwright install webkit`), which
# is closer to the WKWebView the app ships in. About a minute.
check-shell-scroll:
	yarn vite build -c vite.harness.config.ts
	node scripts/check-shell-scroll.mjs

# My Jira issues on a phone, as PNGs in docs/screenshots/jira/ (#2047):
# the real App built for the phone (VITE_TARGET=mobile), the companion
# mocked from synthetic data (src/harness/jiraMobile.tsx), Chromium at
# 390x844. Regenerates documentation; not a check, not in CI. Needs
# `yarn playwright install chromium` once. Fails if the page asked for
# something the harness does not answer, so a shot is never of an error.
.PHONY: jira-mobile-screenshots
jira-mobile-screenshots:
	VITE_TARGET=mobile yarn vite build -c vite.harness-jira.config.ts
	node scripts/jira-mobile-screenshots.mjs

# The Worktrees page in a browser (#1582): builds the harness page
# (vite.harness-worktrees.config.ts, into dist-harness-worktrees), mounts
# the real WorktreesPage over a generated repository of N worktrees and
# streams a classification pass into it, timing every commit, the lag of
# each verdict's delivery, and where the CPU went. Generated fixtures
# only; it reads nothing from the machine. N, PRS, RATES, SIZES and
# THROTTLE are passed through (see the script's header). Not in `test` or
# CI, for bench-transcript's reason: its figures describe the machine.
bench-worktrees-browser:
	yarn vite build -c vite.harness-worktrees.config.ts \
	&& node scripts/worktrees-browser-bench.mjs

# ---- Parity with CI (#853) -----------------------------------------------
#
# Three things CI ran that no `make` target could, so a developer could
# not reproduce a CI failure locally even knowing which check had failed.
# Deliberately NOT added to `lint` or `test`: each is slow or installs a
# toolchain, and the cheap-guards rule the `lint-deps` comment states
# ("answer a question in a second") is what keeps those targets worth
# running. These are the ones you run when CI is red, or before a release.
#
# `deny-mobile` already existed for the phone crate; the desktop's
# `src-tauri/deny.toml` had no target at all, which is why a supply-chain
# failure was only ever reachable by pushing.
deny:
	python3 scripts/check-updater-features.test.py
	python3 scripts/check-updater-features.py
	cd src-tauri && cargo deny check
	cd src-tauri && cargo deny --target x86_64-pc-windows-msvc check

# The race check, matching CI's `Race check` step exactly (ci.yml):
# three runs of the library tests at eight threads.
#
# THE COSTLY OMISSION of the three. CI repeats the suite three times
# precisely because one green run does not prove a race is absent, and
# before this there was no local way to ask -- so a state-touching change
# looked fine locally and failed from a job that had run the same tests
# twice more. #834's flake was found exactly this way.
#
# `--lib` and the iteration count are CI's, not a guess: matching them is
# the point, since a local run that differed would not reproduce what CI
# saw.
test-race:
	python3 scripts/test-rust-ci.py race

# Mutation testing, ONE MODULE AT A TIME and never in CI (#893).
#
# `--in-place` is load-bearing, not a preference. cargo-mutants normally
# copies the crate directory to a temp dir, and two tests read files
# OUTSIDE it -- `github/model.rs:553` pulls in `src/lib/derive.ts` and
# `github/query.rs:739` pulls in `README.md`, both via `include_str!` with
# `../../../`. In a copied tree those reads fail and the baseline never
# builds:
#
#   error: couldn't read `src/github/../../../src/lib/derive.ts`
#   FAILED   Unmutated baseline
#
# Which is worth pausing on: the cross-language mirror tests that FIXED
# #850 are what broke the tool best suited to finding more #850s. There is
# no config option to copy extra paths, so `--in-place` -- testing in the
# source tree -- is the fix. It restores the tree afterwards; only
# `mutants.out/` is left behind, and that is gitignored.
#
# NOT IN CI, deliberately. 3272 mutants crate-wide, each run rebuilding
# the dependency tree; a single file's shard did not finish in 3 minutes.
# Against a CI budget whose critical path is ~9 minutes this is not a
# gate, it is an audit you run on purpose.
#
# A MISSED mutant is a test that cannot fail -- which is exactly what this
# repo shipped in #850 (constants asserted against one side) and #868 (six
# tests skipping a documented lock). Measured on the first real run:
# `src/tray.rs` alone has three.
#
# Usage: make mutants FILE=src/health/runaway.rs
FILE ?= src/tray.rs
mutants:
	cd src-tauri && cargo mutants --in-place --file $(FILE)

# The Intel target the release also builds.
#
# The release ships a UNIVERSAL binary while every test job builds native
# arm64, so an arch-gated link failure (plausible with bundled SQLite or
# octocrab's crypto backends) would first appear at TAG time, after
# version stamping, mid-release. `cargo check` rather than a second build,
# for the reason ci.yml gives: it catches the compile and
# link-configuration failures that differ by target without doubling the
# time.
check-intel:
	rustup target add x86_64-apple-darwin
	cd src-tauri && cargo check --target x86_64-apple-darwin --all-targets

# What a fresh checkout needs before `lint` can evaluate any code.
#
# Deliberately NOT a dependency of `lint` (#1155). That target's contract
# is answers in a second and this one shells out to five toolchains; it
# is the step BEFORE the gate, run once in a new worktree rather than on
# every cycle.
#
# It also does not fail on an absent OPTIONAL tool -- no Android NDK is
# correct on a machine that never builds for Android. It exits non-zero
# only for the two conditions that actually stop `lint` before it reads
# any code, which is what makes a non-zero exit here worth reading.
#
# The cost it removes: `lint` in a fresh worktree dies with "Couldn't
# find the node_modules state file", which names none of its causes. The
# `verify` skill records hitting that twice in one cycle, and with ~100
# sibling worktrees here a fresh one is the normal case.
doctor:
	python3 scripts/check-env.test.py
	python3 scripts/check-env.py

lint: lint-rust lint-ui lint-deps

# Guards that answer a question in a second which would otherwise be
# answered by a job that takes minutes. `tauri build` refuses to bundle
# when an @tauri-apps/* package and its Rust crate disagree on
# major/minor, and that check lives inside the bundle -- so before this
# target existed, the mismatch passed lint and both test jobs and failed
# from the slowest one in CI (#555).
lint-workflows:
	python3 scripts/install-workflow-tools.test.py
	@tool_dir="$$(python3 scripts/install-workflow-tools.py --bin-dir)" && \
		PATH="$$tool_dir:$$PATH" python3 scripts/lint-workflows.test.py && \
		PATH="$$tool_dir:$$PATH" python3 scripts/lint-workflows.py

lint-deps:
	python3 scripts/check-tauri-versions.test.py
	python3 scripts/check-tauri-versions.py
	# The compiler and Node version the build is verified against. CI
	# resolved `stable` at run time, so a new stable with one more Clippy
	# lint turned `-D warnings` red on untouched branches and -- under
	# `strict_required_status_checks_policy` -- blocked every open PR at
	# once, reproducible nowhere locally (#1153). A source read with no
	# network, so it belongs in the target whose comment promises answers
	# in a second.
	python3 scripts/check-toolchain-pins.test.py
	python3 scripts/check-toolchain-pins.py
	python3 scripts/android-release-signing.test.py
	# Same class of guard: the mobile jobs are required checks that skip
	# their own steps when nothing mobile changed, and the way that wiring
	# breaks is a job reporting green having compiled nothing. Cheap to
	# ask here, invisible until a phone release otherwise.
	python3 scripts/check-mobile-gate.py
	# A committed symlink escaping the repo resolves only on the machine
	# that made it. One cost nine of ten CI jobs, a varying error message
	# that read as a flaky fetch, and a wrong fix (#813, #811) -- and it
	# passes every local run, because locally the target exists. The
	# cheapest place to ask is here, before anything installs.
	python3 scripts/check-symlinks.test.py
	python3 scripts/check-symlinks.py
	# Three crates, three lockfiles, and until #1008 one of them was
	# advisory-checked by nothing. The failure that named the class:
	# `supply-chain` PASSED and `mobile-android` FAILED the same rustls
	# advisory on the same commit, because an advisory fixed in one
	# lockfile was believed fixed repo-wide. This asks the cheap
	# structural question -- does every crate with a lockfile have an
	# advisory check -- rather than the expensive one cargo-deny answers
	# per crate.
	python3 scripts/check-lockfile-agreement.test.py
	python3 scripts/check-lockfile-agreement.py
	# The gate guard's own self-test, added with the guard's `GATED_JOBS`
	# derivation (#853). It was the one guard in this target with none,
	# which is an uncomfortable gap for a guard whose failure mode is a
	# silent pass.
	python3 scripts/check-mobile-gate.test.py
	# The rename half of the same problem. A required check that never
	# reports blocks every merge forever, and the ruleset cannot be
	# bypassed from a branch -- so the cheapest place to learn that a job
	# rename was a lockout is before the push, not from nine PRs that
	# will never go green (#887). A source read with no network, so it
	# belongs in the target whose comment promises answers in a second.
	python3 scripts/check-required-contexts.test.py
	python3 scripts/check-required-contexts.py
	# The intake path. Templates are PROMPTS, not gates -- nothing here
	# blocks a merge -- but the checklist restates rules that have
	# shipped as defects, and a fifth rule added to CLAUDE.md would not
	# reach it on its own. A source read with no network (#1156).
	python3 scripts/check-issue-templates.test.py
	python3 scripts/check-issue-templates.py
	# A `run:` step with no `shell:` runs under PowerShell on Windows,
	# where bash syntax (a heredoc, `$(...)`) is a parse error. CI-only
	# until now (ci.yml), so the author of such a step ran `make lint`
	# green and learned about it from a Windows job -- the v2.0.1-rc.1
	# rehearsal failure this script's docstring says it exists to
	# prevent. No dependencies, so there is no reason it was not here
	# (#848, #853).
	# The self-test runs first, like the two guards above. #892 recorded
	# this script as already having one; it did not, and writing it
	# immediately surfaced a live bug -- the platform test matched
	# `windows-latest` inside a COMMENT, so any job merely discussing
	# Windows had every later `run:` step reported. Eleven false positives
	# in the macos-only `lint` job, which is #853's cry-wolf failure
	# happening inside a guard.
	#
	# #899 fixed that by stripping to the left of `#`, which closed the
	# comment route but left the predicate a substring test over lines --
	# so the label in a VALUE still voted, and a macos-only job with
	# `SKIPPED_RUNNER: windows-latest` in its `env:`, or the label in a
	# step `name:`, was still reported. Measured by running both versions
	# over the same fixtures: they agree on every true positive and differ
	# on exactly those two, with #899's wrong (#900). The runner set now
	# comes from `runs-on` and the matrix it resolves through, so prose
	# cannot vote at all, and the self-test pins BOTH directions -- the
	# false positives and a real windows-latest job with a bash body,
	# because a fix that quietened the noise by checking less would be
	# worse than the bug.
	python3 scripts/install-dependencies.test.py
	python3 scripts/measurement-report.test.py
	python3 scripts/transcript-native-bench.test.py
	node --test scripts/measurement-evidence.test.mjs
	python3 scripts/ci-command.test.py
	python3 scripts/install-linux-dependencies.test.py
	python3 scripts/test-rust-ci.test.py
	python3 scripts/check-frontend-report.test.py
	python3 scripts/collect-frontend-crash.test.py
	python3 scripts/native-node-acceptance.test.py
	python3 scripts/test-frontend-ci.test.py
	python3 scripts/check-release-artifacts.test.py
	python3 scripts/wait-release-ci.test.py
	python3 scripts/publish-release.test.py
	python3 scripts/release_delivery.test.py
	python3 scripts/reserve-mobile-release.test.py
	python3 scripts/verify-linux-appimage.test.py
	python3 scripts/check-native.test.py
	python3 scripts/check-workflow-shells.test.py
	python3 scripts/check-workflow-shells.py
	# actionlint, and it does NOT replace the script above it. That was
	# checked rather than assumed (#892 claims it supersedes it, which is
	# wrong): given a `windows-latest` job whose `run:` declares no
	# `shell:` and whose body is a heredoc plus `${VAR#prefix}`, actionlint
	# exits 0 -- it assumes bash and shellchecks the body as bash, so the
	# one thing that matters here, that the runner will NOT use bash, is
	# the thing it does not ask. The script above catches it. They overlap
	# in appearance only.
	#
	# What actionlint adds instead is the rest of the class: `uses:` that
	# cannot resolve, expression typos in `${{ }}`, unknown `runs-on`
	# labels, and shellcheck over every `run:` body -- defects that are
	# invisible until CI runs, which is what #848 and #853 cost.
	#
	# The shared strict target installs the fixed actionlint source revision
	# and ShellCheck 0.11.0 into the ignored repository cache after verifying
	# their archives and runtime identities. Local and CI therefore ask the
	# same tools, and a missing or mismatched tool fails rather than skipping.
	$(MAKE) lint-workflows
	# The mobile build high-water mark drifts because nothing reads it
	# except a Preflight check that only catches a DECREASE -- so a mark
	# lagging by three still passes, and it went stale before six
	# consecutive releases (#787). The self-test runs first: this guard's
	# "cannot look" path exits 0 on purpose, so a bug that always took it
	# would leave the mark unguarded while printing something reassuring.
	#
	# A mark that LAGS a shipped build is a warning here and in CI, not a
	# failure (#1418): failing turned every branch cut before the mark PR
	# red for a reason unrelated to it. Warn per commit, enforce at the
	# next mobile release -- mobile-release.yml's Preflight runs this with
	# --release and refuses to build. A missing or unparseable mark file
	# still fails here.
	#
	# NOT passed --require here. Unlike everything above it, this one
	# needs the network and a `gh` token, and `lint-deps` is the target
	# whose comment promises answers in a second. Locally it reports what
	# it found and skips when it cannot look; ci.yml passes --require,
	# where a token exists and an unreachable API is worth seeing.
	python3 scripts/check-mobile-build-mark.test.py
	python3 scripts/check-mobile-build-mark.py
	# The Actions cache budget (#901). Over GitHub's 10GB quota entries are
	# evicted least-recently-used, so a measured cache HIT can become a miss
	# on the same key minutes later -- which turned a 562s job into 1716s and
	# means CI timings are not reproducible. This is the check to run when a
	# timing looks wrong before concluding a change caused it.
	#
	# Needs the network, like the mark check above, and skips when it cannot
	# look. NOT in ci.yml's `lint`, unlike its siblings: the cache is a
	# shared, draining resource rather than a property of the branch under
	# test, so a gate would fail pull requests for a state their authors
	# cannot fix. See the script's docstring.
	#
	# --advisory (#1505): an over-ceiling class is printed as a WARNING and
	# does not fail this target. What it measures is `main`'s cache, which
	# no branch writes, so it went red on every branch for a state none of
	# them caused. The scheduled .github/workflows/cache-budget.yml enforces
	# the ceilings on `main`. A measurement that returns nothing still
	# fails here: that is a broken guard, not a cache state.
	python3 scripts/check-cache-budget.test.py
	python3 scripts/check-cache-budget.py --advisory
	python3 scripts/check-supply-chain-pins.test.py
	python3 scripts/check-supply-chain-pins.py
	# The leak guard, LAST in this target: it is the only check here that
	# scans commit messages, so it is the only one whose failure means an
	# amend or an interactive rebase rather than an edit. Running it
	# locally at all is the point of #833 -- it was CI-only, so the
	# feedback arrived after the content was already pushed to a public
	# remote, which is one step too late for a guard whose whole purpose
	# is to stop sensitive strings reaching one.
	#
	# Runnable locally only since #848 gitignored the vendored Tauri iOS
	# API; before that this line would have exited 2 for every developer
	# who had ever built for iOS.
	#
	# Local checks are advisory, CI remains the gate (ci.yml) -- this
	# closes the feedback gap, it does not move the gate.
	python3 scripts/check-privacy.test.py
	./scripts/check-privacy.sh

# The shared step-up crate again: a path dependency is compiled by the
# desktop's clippy but its own tests are not, and `cargo fmt --check`
# from src-tauri never looks outside that package. Named for the same
# reason it is named in test-rust.
lint-rust:
	cd crates/headstate-stepup && cargo fmt --check
	cd crates/headstate-stepup && cargo clippy --all-targets -- -D warnings
	cd src-tauri && cargo fmt --check
	cd src-tauri && cargo clippy --all-targets -- -D warnings

lint-ui: check-wire-contract
	yarn tsc -b --force
	yarn eslint .
	yarn knip
	# The focus ring is CSS the test suite structurally cannot see: jsdom
	# applies no stylesheets, `?raw` on a .css file returns empty because
	# @tailwindcss/vite claims it, and tests avoid node:fs. Deleting the
	# rule un-fixes every button in the app with a green suite (#694).
	# The same script keeps the reduced-motion rule (#2140).
	python3 scripts/check-focus-css.test.py
	./scripts/check-focus-css.sh
	# The document scroll lock is CSS the suite cannot see either, for the
	# same reasons. Without it the status bar could sit below the window's
	# edge (#1583); `make check-shell-scroll` is the in-browser half.
	python3 scripts/check-shell-lock.test.py
	python3 scripts/check-shell-lock.py
	# The launch budget itself needs a build, so CI measures it where it
	# builds the app; `make check-launch-size` does the same here (#2143).
	python3 scripts/check-launch-size.test.py

# The JavaScript the built app loads at launch, against its budget (#2143).
check-launch-size:
	yarn build
	python3 scripts/check-launch-size.py

fmt:
	cd crates/headstate-stepup && cargo fmt
	cd src-tauri && cargo fmt

# Add a shadcn component: `make shadcn-add C=tabs`.
#
# Not a bare `yarn shadcn add` (#1558). The shadcn registry now writes
# `import { cn } from "cn"` into every component and adds shadcn's `cn`
# npm package as a dependency. No components.json alias maps a bare
# package name, so the CLI copies the import through as written. Our
# `cn` is `@/lib/utils`. So this points the import back at it and removes
# the direct dependency. `yarn remove` keeps the `cn@^0.2.4` lock entry
# that the shadcn CLI itself depends on. `src/lib/cnImport.test.ts` fails
# if either step is skipped. Test files are left alone: that test's own
# fixtures spell the bad import on purpose, and rewriting them would
# disarm it.
shadcn-add:
	@test -n "$(C)" || { echo "usage: make shadcn-add C=<component>"; exit 2; }
	yarn shadcn add $(C)
	@grep -rlE --include='*.ts' --include='*.tsx' --exclude='*.test.ts' --exclude='*.test.tsx' \
		"from ['\"]cn['\"]" src | while read -r f; do \
		perl -pi -e "s/from ([\"'])cn\1/from \1\@\/lib\/utils\1/" "$$f"; \
		echo "rewrote the cn import in $$f"; \
	done
	@if grep -q '"cn":' package.json; then yarn remove cn; fi

# Requires Pillow: pip install -r scripts/requirements.txt
#
# `yarn tauri icon` also emits Windows/iOS/Android icon variants this
# macOS-only app never uses, and its ICNS encoder is non-deterministic --
# re-running against unchanged source art re-packs icon.icns with different
# compressed-stream bytes even though every image inside is pixel-identical.
# Restore the 1024 master over icon.png (as before), prune the unused
# variants, and restore the committed icon.icns bytes when its *content*
# (not raw bytes) matches what's already committed -- so a second run of
# this target leaves `git status` clean.
icons:
	python3 scripts/make-icons.py
	yarn tauri icon src-tauri/icons/icon.png
	cp src-tauri/icons/icon-master.png src-tauri/icons/icon.png
	rm -rf src-tauri/icons/android src-tauri/icons/ios
	# icon.ico is KEPT: tauri_build embeds it as a Windows resource, and
	# without it the build script fails before compiling any app code.
	# Deleting it was correct while this was macOS-only and is not now.
	rm -f src-tauri/icons/StoreLogo.png
	rm -f src-tauri/icons/Square*.png src-tauri/icons/64x64.png
	python3 scripts/make-icons.py --restore-icns-if-unchanged

# Independently shipped phones must not consume unchecked desktop shapes (#711).
.PHONY: wire-contract check-wire-contract
wire-contract:
	node scripts/wire-contract.mjs

check-wire-contract:
	node --test scripts/wire-contract.test.mjs
	node scripts/wire-contract.mjs --check

# Source-discovered contrast contracts plus real compiled component states.
# Needs `yarn playwright install chromium` once; CI installs the pinned browser.
.PHONY: check-contrast
check-contrast:
	node --test scripts/contrast-source.test.mjs
	node scripts/check-contrast-source.mjs
	yarn vitest run src/components/transcript/palette.test.ts src/lib/labels.test.ts
	yarn vite build -c vite.harness.config.ts
	node scripts/check-contrast-rendered.mjs

# Developer-only own-PID WKWebView proxies, explicitly not native acceptance.
# Requires the browser harness build and preserved production windows first.
# Both output directories are explicit so no evidence/fixture is discarded.
.PHONY: bench-transcript-native
bench-transcript-native:
	@test -n "$(BENCH_TRANSCRIPT_OUT)" -a -n "$(BENCH_NATIVE_OUT)" || (echo "Set BENCH_TRANSCRIPT_OUT and a fresh BENCH_NATIVE_OUT"; exit 2)
	python3 scripts/transcript-native-bench.test.py
	python3 scripts/transcript-native-bench.py "$(BENCH_TRANSCRIPT_OUT)" --out "$(BENCH_NATIVE_OUT)"

# Opt-in synthetic native integration. The driver never runs normal app setup.
.PHONY: enterprise-driver enterprise-ui test-enterprise-contracts enterprise-run
enterprise-driver:
	cd src-tauri && cargo build --features enterprise-harness --bin enterprise-driver
enterprise-ui:
	yarn vite build --config vite.harness-enterprise.config.ts
test-enterprise-contracts:
	node --test scripts/enterprise/*.test.mjs
	cd src-tauri && cargo test --features enterprise-harness --lib enterprise_metrics_count_preheader_attempts_and_retry_separately_from_spend -- --ignored
# OUT is a new retained artifact directory; ENGINE is chromium or webkit.
# MODE is gate, fault, baseline, crash, offline or soak. PROFILE is only for restart.
enterprise-run:
	node scripts/enterprise-run.mjs "$(OUT)" "$(or $(ENGINE),chromium)" "$(or $(MODE),gate)" $(if $(PROFILE),"$(PROFILE)")

.PHONY: enterprise-baseline enterprise-compare enterprise-admission-probe
enterprise-baseline:
	@test -n "$(OUT)" || (echo "Set OUT to a new retained artifact directory"; exit 2)
	node scripts/enterprise-baseline.mjs "$(OUT)"
enterprise-compare:
	@test -n "$(OUT)" || (echo "Set OUT to a new retained artifact directory"; exit 2)
	ENTERPRISE_BASELINE=scripts/enterprise/baseline.json node scripts/enterprise-baseline.mjs "$(OUT)"
enterprise-admission-probe:
	@test -n "$(OUT)" -a -n "$(BASELINE)" || (echo "Set OUT to a new retained artifact directory and BASELINE to an intentionally incompatible schema-2 baseline"; exit 2)
	@if ENTERPRISE_BASELINE="$(BASELINE)" node scripts/enterprise-run.mjs "$(OUT)" "$(or $(ENGINE),chromium)" baseline; then echo "Expected workload/environment admission rejection"; exit 1; fi
	node -e 'const r=require(process.argv[1]);if(r.admission?.accepted!==false||r.admission?.stage!=="before-measured-work"||typeof r.failure!=="string"||!r.failure||r.providerReceipts!==0||r.statsRetirement?.commands!==0||r.shutdown?.clean!==true||r.shutdown?.telemetryLost!==false||r.exit?.code!==0)process.exit(1)' "$(OUT)/result.json"

.PHONY: analyze-measurements
analyze-measurements: export MEASUREMENT_INPUT = $(INPUT)
analyze-measurements:
	@python3 scripts/measurement-report.py "$$MEASUREMENT_INPUT"

.PHONY: test-enterprise-resources
test-enterprise-resources:
	cd src-tauri && cargo test --features enterprise-harness --lib resource_ -- --nocapture
	node --test scripts/enterprise/resources.test.mjs scripts/enterprise/resource-batch.test.mjs scripts/enterprise/budgets.test.mjs scripts/enterprise/inspect-profile.test.mjs

.PHONY: enterprise-resources
enterprise-resources:
	@test -n "$(OUT)" || (echo "OUT must be a new retained batch directory"; exit 1)
	node scripts/enterprise-resources.mjs "$(OUT)" "$(or $(RESOURCE_STAGE),calibrate)" $(if $(LIMITS),"$(LIMITS)")

.PHONY: test-enterprise-corpus-resources
test-enterprise-corpus-resources:
	cd src-tauri && cargo test --features enterprise-harness --lib claude::store::tests
	cd src-tauri && cargo test --features enterprise-harness --lib claude::search::tests
	cd src-tauri && cargo test --features enterprise-harness --lib claude::linkscan::tests
	cd src-tauri && cargo test --features enterprise-harness --lib claude::transcript::tests
	cd src-tauri && cargo test --features enterprise-harness --lib claude::corpus_inventory::tests
	cd src-tauri && cargo test --features enterprise-harness --lib commands::corpus_cancel_tests

.PHONY: lint-enterprise-resources
lint-enterprise-resources:
	cd src-tauri && cargo clippy --features enterprise-harness --lib -- -D warnings

.PHONY: measure-enterprise-discovery
# Exact synthetic test names: never run ignored real-home corpus probes.
measure-enterprise-discovery:
	cd src-tauri && cargo test --features enterprise-harness --lib claude::corpus_probe::discovery_scaling_measurement -- --ignored --exact --nocapture
	cd src-tauri && cargo test --features enterprise-harness --lib claude::corpus_inventory::tests::discovery_inventory_scaling_measurement -- --ignored --exact --nocapture

.PHONY: measure-enterprise-checkpoints
# Synthetic sources only; these ignored probes retain their temporary databases.
# Ordinary debug build isolates codec/publication capacities from recorder costs.
measure-enterprise-checkpoints:
	cd src-tauri && cargo test --lib claude::linkscan::tests::checkpoint_staging_matrix -- --ignored --exact --nocapture
	cd src-tauri && cargo test --lib claude::linkscan::tests::checkpoint_links_and_growth_measurement -- --ignored --exact --nocapture

.PHONY: test-enterprise-mixed
test-enterprise-mixed:
	node --test scripts/enterprise/mixed*.test.mjs
	cd src-tauri && cargo test --features enterprise-harness --lib commands::enterprise_corpus::tests
	cd src-tauri && cargo test --features enterprise-harness --lib enterprise_harness::corpus
