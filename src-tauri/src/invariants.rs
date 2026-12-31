//! Rules this codebase already states, asserted over its own source.
//!
//! # Why this module exists (#854)
//!
//! Six parallel audits of v5.13.0 produced about fifty findings, and the
//! thing every auditor noticed independently was that almost none was a
//! conceptual gap. The security auditor put it best: *"In every case the
//! correct implementation already exists elsewhere in this same codebase,
//! usually with a doc comment explaining the threat. None of these are
//! conceptual gaps in the authors' understanding; they are places a known
//! rule was not propagated to a sibling."*
//!
//! Fifty patches fix fifty instances and prevent none. The rule was
//! known every time -- written down, often measured -- and it still did
//! not reach the sibling, so the fifty-first arrives next release. What
//! closes that is a test that fails the moment the sibling is written.
//!
//! # Why the checks here are source scans
//!
//! Each property below is a statement about EVERY call site rather than
//! about observable behaviour at one of them. A behavioural test proves
//! the mechanism works -- which is rarely the thing in doubt -- while
//! saying nothing about the next call site somebody adds. That argument
//! is not new here: `stats::fetch`'s
//! `every_stats_read_goes_through_the_process_wide_permit` makes it at
//! length, and `stats::budget`'s `every_stats_query_meters_itself` is the
//! model this module follows throughout.
//!
//! # Derived, not enumerated
//!
//! The one hard lesson of #844, #842 and #847 is that a hand-written list
//! cannot cover the item nobody remembered to add to it -- all three
//! defects were exactly that, and #844's metering guard found two
//! uncovered documents the moment it stopped naming six. So every scan
//! here DISCOVERS its subjects:
//!
//! - the files, by walking the crate tree at runtime rather than by
//!   `include_str!` on a fixed list, so a brand-new file is covered
//!   without anyone remembering to add it. `include_str!` is the existing
//!   idiom and it is the one thing it cannot do: `every_query_document`
//!   names two paths, which is why `stats/tree.rs`' two documents sit
//!   outside it to this day.
//! - the call sites, by scanning that text.
//!
//! # What a source scan cannot see, stated rather than glossed
//!
//! These limits are real and shared by every check below:
//!
//! - **It cannot follow a call.** A check performed in a helper is
//!   invisible, so where a guard would otherwise report a defect at a
//!   location that does not have one, it offers a NAMED exemption with a
//!   recorded reason rather than a loose pattern.
//! - **It reads text, not semantics.** `"remove_dir_all"` inside a string
//!   literal or a doc comment looks like a call. Comment lines are
//!   skipped explicitly for that reason.
//! - **It sees only this crate tree.** A removal performed by a
//!   dependency, or through `std::process::Command`, is outside every
//!   check here.
//! - **It cannot prove a check is CORRECT**, only that one is present.
//!   `symlink_metadata` called and its answer ignored would pass. The
//!   behavioural tests beside each gate are what cover that, and they
//!   are cited from the checks that depend on them.
//!
//! A guard that cries wolf gets disabled -- `check-privacy.sh:120`
//! records ~40 false positives from one unanchored pattern as the reason
//! every pattern in it is anchored. So each check here prefers an
//! explicit, commented allowlist over a broader regex, and every entry in
//! one says why it is there.

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    /// The crates this repository builds, and where their Rust lives.
    ///
    /// Walked at runtime from `CARGO_MANIFEST_DIR` (the idiom
    /// `packages::detect` and `tray` already use to reach repository
    /// files from a test) rather than listed as `include_str!` paths,
    /// which is the whole point: a new file under any of these is
    /// covered the moment it is written.
    ///
    /// `src-mobile` and `crates/headstate-stepup` are separate crates
    /// that `cargo test` here does not compile, and that is exactly why
    /// they are read as TEXT. The alternative -- a copy of each check in
    /// each crate -- is the duplication this module exists to stop.
    fn crate_roots() -> Vec<(&'static str, PathBuf)> {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        vec![
            ("src-tauri", manifest.join("src")),
            ("src-mobile", manifest.join("../src-mobile/src")),
            ("stepup", manifest.join("../crates/headstate-stepup/src")),
        ]
    }

    /// Every `.rs` file under `dir`, recursively.
    ///
    /// Sorted, so a failure message names the same file every run: an
    /// unstable order in a guard's output makes two identical failures
    /// look like two different ones.
    fn rust_files(dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&d) else {
                continue;
            };
            for e in entries.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    out.push(p);
                }
            }
        }
        out.sort();
        out
    }

    /// The PRODUCTION code in a file: everything outside a
    /// `#[cfg(test)]` item.
    ///
    /// Every check here is about shipped code. Test code legitimately
    /// does the things these guards forbid -- a fixture deletes its own
    /// temp directory, a test names a command to assert it is refused --
    /// and a guard that failed on its own fixtures would be turned off
    /// within a day.
    ///
    /// # Why this is not a split on the first marker
    ///
    /// `stats::fetch`'s permit guard does exactly that
    /// (`src.split_once("\n#[cfg(test)]")`), and it is correct for the
    /// four files it reads, each of which ends in one test module. It is
    /// WRONG in general, and this guard caught it the first time it ran:
    /// `caches/mod.rs` has a test module at line 291 and more production
    /// code after it, including the `remove_dir_all` in `remove_venv` at
    /// 565. Splitting on the first marker hid one of the three call sites
    /// the invariant exists to check -- and the only thing that said so
    /// was the `checked >= 3` self-guard at the bottom of the test.
    /// Without that assertion this would have shipped green while seeing
    /// two thirds of the code.
    ///
    /// So each `#[cfg(test)]` item is skipped individually, and the end
    /// of one is found by INDENTATION rather than by counting braces.
    ///
    /// Brace-counting was written first and was wrong, which is worth
    /// recording because the failure is not obvious: `scan.rs`' test
    /// module contains `"@{u}"` and `"@{{u}}"` -- git's upstream syntax,
    /// in assertion messages -- and a counter that does not lex string
    /// literals reads those as real braces. It closed the 3,600-line
    /// module 1,400 lines early and then judged the test code in the
    /// remainder by production rules, reporting
    /// `reasons_are_display_ready_and_pluralised` as an unguarded
    /// recursive delete. A guard that cries wolf gets disabled, so the
    /// mechanism had to change rather than the message.
    ///
    /// Indentation is reliable here for a reason specific to this
    /// codebase rather than by luck: `cargo fmt --check` runs on all
    /// three crates in `make lint`, so every top-level item begins at
    /// column 0 and everything inside a module is indented. A
    /// `#[cfg(test)]` item therefore ends at the next line that starts
    /// with a non-space, non-`}` character.
    ///
    /// Column 0 alone is not enough, which was the second wrong version:
    /// `scan.rs`' `SAMPLE` fixture is a line-continuation string literal
    /// whose CONTENT starts at column 0 (`worktree /home/u/code/...`),
    /// and that ended the test module 5,000 lines early. So the
    /// terminator must also LOOK like a Rust item -- one of the keywords
    /// a top-level item can begin with, or an attribute. A string
    /// literal's contents do not, and neither does prose.
    ///
    /// The limits that survive, and they are real: a `#[cfg(test)]` on a
    /// nested (indented) item is not recognised at all, and a raw string
    /// whose content begins with one of those keywords at column 0 would
    /// still end a block early. Neither occurs in this tree, and both
    /// fail in the direction of seeing MORE code rather than less -- a
    /// false positive somebody reads, not a silent gap. The `checked`
    /// self-guard at the bottom of each test is what catches the other
    /// direction.
    ///
    /// # Why it takes the file's PATH (#1331)
    ///
    /// A test module declared out of line -- `#[cfg(test)] mod tests;` in
    /// `cache.rs`, its body in `cache/tests.rs` -- carries no
    /// `#[cfg(test)]` in its own text: the gate is in the PARENT. Reading
    /// the file alone, every line of it looked like production, and a
    /// fixture's `remove_dir_all` failed the recursive-delete guard until
    /// the test was rewritten around it. So the file is looked up in
    /// [`test_only_files`] first, and a module its parent gates has no
    /// production text at all. Taking the path as a parameter is what
    /// stops the next walk from forgetting to ask.
    fn production(file: &Path, src: &str) -> String {
        let mut out = String::new();
        for (line, test) in src.lines().zip(test_mask(file, src)) {
            if !test {
                out.push_str(line);
                out.push('\n');
            }
        }
        out
    }

    /// Whether an item head is one that has a braced body or ends at its own
    /// `;`: `fn`, `impl`, `mod`, `trait`, `struct`, `enum` or `union`, with any
    /// visibility and qualifiers in front.
    fn is_block_item(head: &str) -> bool {
        let mut rest = head;
        loop {
            let before = rest;
            for prefix in ["pub ", "async ", "unsafe ", "const ", "default "] {
                rest = rest.strip_prefix(prefix).unwrap_or(rest);
            }
            if let Some(after) = rest.strip_prefix("pub(") {
                rest = after.split_once(") ").map_or(after, |(_, tail)| tail);
            }
            if let Some(after) = rest.strip_prefix("extern \"") {
                rest = after.split_once("\" ").map_or(after, |(_, tail)| tail);
            }
            if rest == before {
                break;
            }
        }
        [
            "fn ", "impl", "mod ", "trait ", "struct ", "enum ", "union ",
        ]
        .iter()
        .any(|k| rest.starts_with(k))
    }

    /// For each of `src.lines()`, whether it is TEST code: the complement
    /// of [`production`], which is built from it, so the two can never
    /// disagree about where a test module ends.
    fn test_mask(file: &Path, src: &str) -> Vec<bool> {
        if test_only_files().contains(&canonical(file)) {
            return vec![true; src.lines().count()];
        }
        let mut out = Vec::new();
        // `Some(true)` while the skipped item's own header line
        // (`mod tests {`, `fn helper() {`) is still to be consumed: that
        // line is itself at column 0, so looking for the terminator
        // before eating it ends every block after one line -- which is
        // how this first reported a test in `auth.rs` as production code.
        let mut skipping: Option<bool> = None;
        let lines: Vec<&str> = src.lines().collect();
        let mut at = 0usize;
        while at < lines.len() {
            let line = lines[at];
            at += 1;
            let top_level = !line.starts_with([' ', '\t']) && !line.is_empty();
            match skipping {
                Some(true) => {
                    skipping = Some(false);
                    out.push(true);
                    continue;
                }
                Some(false) => {
                    // The first top-level line that begins a new Rust
                    // ITEM ends the block. "Looks like an item" rather
                    // than merely "is at column 0", because a string
                    // literal's content can sit at column 0 too.
                    if top_level && starts_an_item(line) {
                        skipping = None;
                    } else {
                        out.push(true);
                        continue;
                    }
                }
                None => {}
            }
            if line.trim_start().starts_with("#[cfg(test)]") {
                out.push(true);
                if top_level {
                    skipping = Some(true);
                    continue;
                }
                // INDENTED: it marks the one item or statement after it, a
                // test-only hook or field inside production code. Taking it
                // for a column-0 block hid the rest of the function and every
                // sibling after it. The item ends where its brackets balance
                // and a line closes it with `;`, `,` or `}`.
                while at < lines.len()
                    && ["#[", "///", "//"]
                        .iter()
                        .any(|p| lines[at].trim_start().starts_with(p))
                {
                    out.push(true);
                    at += 1;
                }
                // A function, impl, module or type ends at its closing brace:
                // a `where` clause line also ends in `,` at depth 0, and taking
                // that for the end leaked a test-only body into production.
                let block = lines.get(at).is_some_and(|l| is_block_item(l.trim_start()));
                let (mut depth, mut opened) = (0i32, false);
                while let Some(l) = lines.get(at) {
                    at += 1;
                    out.push(true);
                    depth += bracket_delta(l);
                    opened |= l.contains('{');
                    let t = l.trim_end();
                    let ends = if block {
                        depth <= 0
                            && ((opened && t.ends_with('}')) || (!opened && t.ends_with(';')))
                    } else {
                        depth <= 0 && (t.ends_with(';') || t.ends_with(',') || t.ends_with('}'))
                    };
                    if ends {
                        break;
                    }
                }
                continue;
            }
            out.push(false);
        }
        out
    }

    /// An indented `#[cfg(test)]` hides the ONE item or statement it is
    /// attached to, not everything up to the next top-level item.
    ///
    /// It used to start a block that ran to the next column-0 item, so a
    /// production function that opened with a test-only hook had the rest of
    /// its body -- and every sibling method in the same `impl` -- reported as
    /// test code. A guard reading that text found nothing to object to.
    #[test]
    fn an_indented_cfg_test_hides_only_the_item_it_marks() {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/fixture_not_a_real_file.rs");
        let src = "\
struct Controller {
    state: u8,
    #[cfg(test)]
    hooks: TestHooks,
    kept_field: u8,
}
impl Controller {
    fn walk(&self) {
        #[cfg(test)]
        if let Some(hook) = &self.hooks.before_walk {
            hook();
        }
        AFTER_BLOCK;
        #[cfg(test)]
        let volumes = self
            .hooks
            .volumes
            .unwrap_or_else(|| platform::volumes(&stop));
        #[cfg(not(test))]
        let volumes = platform::volumes(&stop);
        AFTER_STATEMENT;
        #[cfg(test)]
        let one_line = 1;
        AFTER_ONE_LINER;
    }
    fn sibling(&self) {
        SIBLING_BODY;
    }
    #[cfg(test)]
    fn helper(&self) {
        HIDDEN_HELPER;
    }
    fn last(&self) {
        LAST_BODY;
    }
    #[cfg(test)]
    async fn under_permit<T, F>(&self, work: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        HIDDEN_WHERE_BODY;
    }
    #[cfg(not(test))]
    async fn under_permit<T, F>(&self, work: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        KEPT_WHERE_BODY;
    }
}
#[cfg(test)]
mod tests {
    fn t() {
        HIDDEN_TEST;
    }
}
fn top_level_after() {
    TOP_AFTER;
}
";
        let prod = production(&file, src);
        for kept in [
            "kept_field",
            "AFTER_BLOCK",
            "AFTER_STATEMENT",
            "AFTER_ONE_LINER",
            "SIBLING_BODY",
            "LAST_BODY",
            "TOP_AFTER",
            "platform::volumes(&stop);",
            "KEPT_WHERE_BODY",
        ] {
            assert!(
                prod.contains(kept),
                "`{kept}` is production code and was hidden:\n{prod}"
            );
        }
        for hidden in [
            "hooks: TestHooks",
            "before_walk",
            "unwrap_or_else",
            "one_line",
            "HIDDEN_HELPER",
            "HIDDEN_TEST",
            "HIDDEN_WHERE_BODY",
        ] {
            assert!(
                !prod.contains(hidden),
                "`{hidden}` is test code and was not hidden:\n{prod}"
            );
        }
    }

    /// `path` canonicalised when it can be, so the same file reached as
    /// `src/../src/x.rs` or through a `#[path]` compares equal. Both sides
    /// of every comparison go through this, which is what makes Windows'
    /// verbatim `\\?\C:\` form harmless here.
    fn canonical(path: &Path) -> PathBuf {
        path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
    }

    /// Every file in this repository's crates that only a test build
    /// compiles, derived once. See [`test_only_files_under`].
    fn test_only_files() -> &'static std::collections::BTreeSet<PathBuf> {
        static SET: std::sync::OnceLock<std::collections::BTreeSet<PathBuf>> =
            std::sync::OnceLock::new();
        SET.get_or_init(|| {
            crate_roots()
                .iter()
                .flat_map(|(_, root)| test_only_files_under(root))
                .collect()
        })
    }

    /// The files under `root` that are test-only BY DECLARATION: named by
    /// a `#[cfg(test)] mod name;` in their parent, or declared (gated or
    /// not) by a file that is itself test-only (#1331). Canonical paths.
    ///
    /// # Why declarations and not file names
    ///
    /// `tests.rs` is the usual name, and a guess on it would be right
    /// today and wrong the day someone ships a `tests.rs` that is not one
    /// -- or gates a module called `loopback_tests` or `mirrored`, both of
    /// which exist. The parent's declaration is what the compiler obeys,
    /// so it is what this reads.
    ///
    /// # Where a declared module's file is
    ///
    /// Rust's own rule. `#[path = "..."]` wins, relative to the declaring
    /// file's directory. Otherwise a `mod.rs`, `lib.rs` or `main.rs`
    /// resolves `mod name;` beside itself, and any other `parent.rs`
    /// resolves it under `parent/`; either way as `name.rs` or
    /// `name/mod.rs`.
    ///
    /// # What it does not see, and which way that fails
    ///
    /// Only column-0 declarations are read, so an out-of-line `mod x;`
    /// inside an inline `mod a { }` is not resolved, and only a literal
    /// `#[cfg(test)]` counts as the gate -- the same marker [`production`]
    /// strips on. Neither occurs in this tree, and both fail toward
    /// scanning MORE code: a false positive somebody reads, never a
    /// module silently skipped.
    fn test_only_files_under(root: &Path) -> std::collections::BTreeSet<PathBuf> {
        let mut children: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
        let mut pending: Vec<PathBuf> = Vec::new();
        for file in rust_files(root) {
            let Ok(src) = std::fs::read_to_string(&file) else {
                continue;
            };
            let file = canonical(&file);
            for (module, gated) in declared_modules(&file, &src) {
                if gated {
                    pending.push(module.clone());
                }
                children.entry(file.clone()).or_default().push(module);
            }
        }
        // Transitively: whatever a test-only file declares is compiled
        // only when it is.
        let mut out = std::collections::BTreeSet::new();
        while let Some(f) = pending.pop() {
            if out.insert(f.clone()) {
                pending.extend(children.get(&f).into_iter().flatten().cloned());
            }
        }
        out
    }

    /// The out-of-line modules `file` declares, each resolved to the file
    /// that exists and paired with whether `#[cfg(test)]` gates it.
    ///
    /// The attributes are found by walking UP from the `mod name;` line
    /// over attribute and comment lines, so `#[path]` above or below the
    /// gate and a doc comment between them all read the same.
    fn declared_modules(file: &Path, src: &str) -> Vec<(PathBuf, bool)> {
        // `\r\n` first: every line below is compared whole.
        let src = src.replace("\r\n", "\n");
        let lines: Vec<&str> = src.lines().collect();
        let Some(dir) = file.parent() else {
            return Vec::new();
        };
        let at_root = file
            .file_name()
            .is_some_and(|n| n == "mod.rs" || n == "lib.rs" || n == "main.rs");
        let mut out = Vec::new();
        for (i, line) in lines.iter().enumerate() {
            let Some(name) = out_of_line_mod(line) else {
                continue;
            };
            let mut gated = false;
            let mut path_attr: Option<&str> = None;
            for above in lines[..i].iter().rev() {
                let t = above.trim();
                if t == "#[cfg(test)]" {
                    gated = true;
                } else if let Some(rest) = t.strip_prefix("#[path") {
                    path_attr = rest.split('"').nth(1);
                } else if !(t.starts_with("#[") || t.starts_with("//")) {
                    break;
                }
            }
            let candidates = match path_attr {
                Some(p) => vec![p.split('/').fold(dir.to_path_buf(), |d, s| d.join(s))],
                None => {
                    let base = if at_root {
                        dir.to_path_buf()
                    } else {
                        let Some(stem) = file.file_stem() else {
                            continue;
                        };
                        dir.join(stem)
                    };
                    vec![
                        base.join(format!("{name}.rs")),
                        base.join(name).join("mod.rs"),
                    ]
                }
            };
            if let Some(found) = candidates.into_iter().find(|c| c.is_file()) {
                out.push((canonical(&found), gated));
            }
        }
        out
    }

    /// The module name if `line` is a column-0 `mod name;` -- a module
    /// whose body is in another file -- with any visibility.
    fn out_of_line_mod(line: &str) -> Option<&str> {
        let mut rest = line;
        if let Some(r) = rest.strip_prefix("pub") {
            rest = match r.strip_prefix('(') {
                Some(r) => r.split_once(')')?.1,
                None => r,
            }
            .trim_start();
        }
        let name = rest
            .strip_prefix("mod ")?
            .trim_end()
            .strip_suffix(';')?
            .trim();
        (!name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_')).then_some(name)
    }

    /// Whether a line begins a top-level Rust item.
    ///
    /// The vocabulary a `.rs` file's column 0 can legitimately start
    /// with, which is short and closed. Used to tell the end of a
    /// `#[cfg(test)]` block from a line of string-literal content that
    /// merely happens to be unindented -- see [`production`].
    fn starts_an_item(line: &str) -> bool {
        const ITEM: &[&str] = &[
            "fn ",
            "pub ",
            "mod ",
            "use ",
            "const ",
            "static ",
            "struct ",
            "enum ",
            "impl ",
            "trait ",
            "type ",
            "macro_rules!",
            "extern ",
            "unsafe ",
            "async ",
            "#[",
            "#!",
            "///",
            "//!",
            "//",
        ];
        ITEM.iter().any(|k| line.starts_with(k))
    }

    /// Whether a line is a comment, and so a mention rather than code.
    ///
    /// Load-bearing for every scan here: this codebase documents its
    /// rules at length directly above the code that implements them, so
    /// the name a guard greps for appears in prose far more often than in
    /// a call. Without this every check below would fire on the very doc
    /// comments that state the rule it enforces.
    fn is_comment(line: &str) -> bool {
        let t = line.trim_start();
        t.starts_with("//") || t.starts_with("*") || t.starts_with("#!")
    }

    /// A module a parent gates with `#[cfg(test)] mod name;` has no
    /// production code, in every spelling of where its file can live --
    /// and a module declared WITHOUT the gate is still production (#1331).
    ///
    /// Both directions matter. Missing the first is the defect: an
    /// out-of-line test file was judged by production rules, and a test
    /// had to bend around the false positive. Getting the second wrong
    /// would be worse -- a guard blind to a real module -- so the fixture
    /// names its production modules `tests.rs` and `testing.rs` on
    /// purpose: a file-name guess would call them test-only, and this
    /// asserts they are not.
    #[test]
    fn a_test_gated_out_of_line_module_is_test_only_and_nothing_else_is() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let write = |rel: &str, body: &str| {
            let p = rel.split('/').fold(root.to_path_buf(), |p, s| p.join(s));
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, body).unwrap();
        };
        // A crate root: `lib.rs` resolves children beside itself.
        write(
            "lib.rs",
            "pub mod shipped;\n\
             /// Doc between the gate and the item.\n\
             #[cfg(test)]\n\
             mod gated;\n\
             #[cfg(test)]\n\
             #[path = \"elsewhere/named.rs\"]\n\
             mod pathed;\n\
             #[path = \"other/later.rs\"]\n\
             #[cfg(test)]\n\
             pub(crate) mod gate_after_path;\n\
             #[cfg(test)]\n\
             mod dir_form;\n\
             pub mod tests;\n",
        );
        // A non-root file: its children live under `shipped/`.
        write(
            "shipped.rs",
            "#[cfg(test)]\r\nmod tests;\r\nmod testing;\r\n",
        );
        write("shipped/tests.rs", "fn t() {}\n");
        write("shipped/testing.rs", "fn p() {}\n");
        write("gated.rs", "mod helper;\n");
        // A child of a test-only module is test-only, gated or not.
        write("gated/helper.rs", "fn h() {}\n");
        write("elsewhere/named.rs", "fn n() {}\n");
        write("other/later.rs", "fn l() {}\n");
        write("dir_form/mod.rs", "fn d() {}\n");
        write("tests.rs", "fn not_a_test() {}\n");

        let got: std::collections::BTreeSet<String> = test_only_files_under(root)
            .iter()
            .map(|p| {
                p.strip_prefix(root.canonicalize().unwrap())
                    .unwrap()
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/")
            })
            .collect();
        assert_eq!(
            got,
            [
                "dir_form/mod.rs",
                "elsewhere/named.rs",
                "gated.rs",
                "gated/helper.rs",
                "other/later.rs",
                "shipped/tests.rs",
            ]
            .map(String::from)
            .into(),
            "the test-only set is wrong: `shipped/testing.rs` and the root `tests.rs` are \
             declared without `#[cfg(test)]` and must stay production whatever they are called"
        );
    }

    /// The live tree, both directions: an out-of-line test module has no
    /// production text, and an out-of-line production module keeps all
    /// of it (#1331).
    ///
    /// `claudemd/advice/cache/tests.rs` is the file that surfaced the
    /// defect. `claudemd/advice/cache.rs` is itself out of line -- `mod
    /// cache;` in `advice/mod.rs`, with no gate -- so it is the negative:
    /// if the set over-reached, its `fn serve` would vanish from every
    /// guard.
    #[test]
    fn the_live_tree_strips_an_out_of_line_test_module_and_keeps_its_parent() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let tests = src
            .join("claudemd")
            .join("advice")
            .join("cache")
            .join("tests.rs");
        let body = std::fs::read_to_string(&tests).expect("read cache/tests.rs");
        assert!(
            body.contains("#[test]"),
            "the fixture moved; repoint this guard"
        );
        assert_eq!(
            production(&tests, &body),
            "",
            "cache/tests.rs is declared `#[cfg(test)] mod tests;` by cache.rs, so none of \
             it is production"
        );

        let parent = src.join("claudemd").join("advice").join("cache.rs");
        let body = std::fs::read_to_string(&parent).expect("read cache.rs");
        assert!(
            production(&parent, &body).contains("fn serve"),
            "cache.rs is an ungated out-of-line module and must still be scanned"
        );
    }

    /// The name of the function a line DECLARES, if it declares one: `fn
    /// NAME` at any indentation, after any visibility (`pub`, `pub(crate)`,
    /// `pub(super)`, `pub(in path)`) and any qualifiers (`const`, `async`,
    /// `unsafe`, `extern "ABI"`, `default`), in any order `rustc` accepts.
    ///
    /// The one place this vocabulary lives (#1555). Two lookups used to
    /// spell it separately: `enclosing_fn` knew four literal prefixes and
    /// missed `pub(crate) fn`, `async fn` and every method below four
    /// columns, while the #1535 home scan grew its own because of it.
    fn fn_declared(line: &str) -> Option<&str> {
        let mut t = line.trim();
        loop {
            let before = t;
            if let Some(r) = t.strip_prefix("pub") {
                if let Some(r) = r.strip_prefix('(') {
                    t = r.split_once(')')?.1.trim_start();
                } else if r.starts_with(' ') {
                    t = r.trim_start();
                }
            }
            for q in ["const ", "async ", "unsafe ", "default "] {
                if let Some(r) = t.strip_prefix(q) {
                    t = r.trim_start();
                }
            }
            if let Some(r) = t.strip_prefix("extern ") {
                t = r.trim_start();
                if let Some(r) = t.strip_prefix('"') {
                    t = r.split_once('"')?.1.trim_start();
                }
            }
            if t == before {
                break;
            }
        }
        let name = t.strip_prefix("fn ")?.split(['(', '<']).next()?.trim();
        (!name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_')).then_some(name)
    }

    /// The function around line `n` of `lines`, as `(name, first line, one
    /// past the last line)`, or `None` when the line is in no function.
    ///
    /// The nearest declaration above whose body still CONTAINS the line,
    /// rather than merely the nearest declaration above: a hit after a
    /// nested helper has closed belongs to the function the helper sits
    /// in, not to the helper. A body ends at the `}` in the column its
    /// declaration started in (see [`item_end`] for why that is reliable
    /// here), or on its own line when the declaration ends in `}` or `;`
    /// -- a one-liner, or a trait method with no body.
    fn fn_around<'a>(lines: &[&'a str], n: usize) -> Option<(&'a str, usize, usize)> {
        for i in (0..=n).rev() {
            let l = lines[i].trim_end_matches('\r');
            if is_comment(l) {
                continue;
            }
            let Some(name) = fn_declared(l) else {
                continue;
            };
            let end = if l.ends_with('}') || l.ends_with(';') {
                i + 1
            } else {
                let indent = l.len() - l.trim_start().len();
                lines
                    .iter()
                    .enumerate()
                    .skip(i + 1)
                    .find(|(_, x)| {
                        let x = x.trim_end_matches('\r');
                        x.trim() == "}" && x.len() - x.trim_start().len() == indent
                    })
                    .map_or(lines.len(), |(j, _)| j + 1)
            };
            if n < end {
                return Some((name, i, end));
            }
        }
        None
    }

    /// The body of the function containing byte offset `at`, as text.
    ///
    /// Scoped to THAT function -- from its declaration to its own closing
    /// brace -- so a check has to be in this function rather than merely
    /// somewhere in a file that has many. `every_stats_query_meters_itself`
    /// records what getting this wrong costs: an earlier version anchored
    /// on the first mention of a name instead of its definition, read the
    /// wrong region, and reported a defect at a location that did not have
    /// one.
    ///
    /// # Any declaration, any depth (#1555)
    ///
    /// This used to search backwards for four literal prefixes -- `fn `
    /// and `pub fn ` at columns 0 and 4 -- and end at the next column-0
    /// `fn` or `}`. So a hit inside a `pub(crate) fn`, an `async fn` or a
    /// method eight columns in was attributed to whichever recognised
    /// function came before it, and a method's "body" ran on to the end of
    /// its `impl`, taking in every sibling after it. A guard reading that
    /// region could find its check in a sibling and pass over the defect.
    /// [`fn_declared`] now recognises every form, and [`fn_around`] ends
    /// the body at the function's own brace.
    ///
    /// Auditing every caller against the old lookup found one guard passing
    /// for the wrong reason: `every_cross_crate_constant_is_read_from_both_sides`
    /// counted `PROTOCOL_VERSION` as covered because a mobile test's
    /// "body" ran 369 lines on, into a test comparing the phone's copy with
    /// itself. No test read both copies until `src-mobile/src/mirrored.rs`
    /// gained one.
    ///
    /// A hit in no function at all -- a module-level `const` holding an
    /// `include_str!`, say -- returns `<none>` and the rest of the file from
    /// the hit's line: reading too much, which fails toward a false
    /// positive rather than a silent pass.
    ///
    /// Returns the name as well, so a failure can say which function.
    fn enclosing_fn(src: &str, at: usize) -> (String, String) {
        let lines: Vec<&str> = src.split('\n').collect();
        let n = src[..at].matches('\n').count();
        match fn_around(&lines, n) {
            Some((name, a, b)) => (name.to_string(), lines[a..b].join("\n")),
            None => ("<none>".to_string(), lines[n..].join("\n")),
        }
    }

    /// [`enclosing_fn`] names, and bounds, the function around a hit in
    /// every declaration form -- and in none that is not one (#1555).
    ///
    /// Every form below but `plain` and `public` was missed by the old
    /// four-prefix lookup, which named the function ABOVE instead, and the
    /// method's body ran on into `sibling`. `outer`'s hit, after `helper`
    /// has closed, is where a lookup taking the nearest declaration rather
    /// than the one CONTAINING the hit goes wrong.
    #[test]
    fn enclosing_fn_finds_every_declaration_form() {
        let fixture = "\
fn plain() {
    HIT_plain;
}

pub fn public() {
    HIT_public;
}

pub(crate) fn crate_visible() {
    HIT_crate_visible;
}

pub(super) fn parent_visible() {
    HIT_parent_visible;
}

pub(in crate::a) fn path_visible() {
    HIT_path_visible;
}

async fn asynchronous() {
    HIT_asynchronous;
}

pub async fn public_async() {
    HIT_public_async;
}

pub(crate) const unsafe fn qualified() {
    HIT_qualified;
}

unsafe extern \"C\" fn foreign() {
    HIT_foreign;
}

fn generic<T>(t: T) -> T {
    HIT_generic;
}

fn one_liner() -> u8 { 1 }

static AFTER_ONE_LINER: u8 = HIT_none_1;

impl Thing {
    pub(crate) async fn method(&self) {
        HIT_method;
    }

    fn sibling(&self) {
        HIT_sibling;
    }
}

mod a {
    mod b {
        impl Deep {
            pub(super) fn deep() {
                HIT_deep;
            }
        }
    }
}

trait Shape {
    fn area(&self) -> f64;
}

static AFTER_TRAIT: u8 = HIT_none_2;

fn outer() {
    fn helper() {
        HIT_helper;
    }
    HIT_outer;
}

fn multi_line(
    a: u8,
) -> u8 {
    HIT_multi_line;
}

static TABLE: &str = HIT_none_3;
";
        const FORMS: &[&str] = &[
            "plain",
            "public",
            "crate_visible",
            "parent_visible",
            "path_visible",
            "asynchronous",
            "public_async",
            "qualified",
            "foreign",
            "generic",
            "method",
            "sibling",
            "deep",
            "helper",
            "outer",
            "multi_line",
        ];
        for src in [fixture.to_string(), fixture.replace('\n', "\r\n")] {
            for form in FORMS {
                let marker = format!("HIT_{form};");
                let at = src.find(&marker).expect("marker in fixture");
                let (name, body) = enclosing_fn(&src, at);
                assert_eq!(
                    name, *form,
                    "the hit in `{form}` was attributed to `{name}`"
                );
                // Bounded to that function: no other function's marker,
                // except the helper nested inside `outer`.
                let own = format!("HIT_{form}");
                let others: Vec<&str> = body
                    .match_indices("HIT_")
                    .map(|(i, _)| body[i..].split(';').next().unwrap_or(""))
                    .filter(|m| *m != own && !(*form == "outer" && *m == "HIT_helper"))
                    .collect();
                assert!(
                    others.is_empty(),
                    "`{form}`'s body reads into {others:?}:\n{body}"
                );
            }
            // In no function. The first two are where a body that does
            // not end on its own line -- a one-liner's, a bodiless trait
            // method's -- would run on and claim them.
            for marker in ["HIT_none_1", "HIT_none_2", "HIT_none_3"] {
                let at = src.find(marker).expect("marker in fixture");
                assert_eq!(
                    enclosing_fn(&src, at).0,
                    "<none>",
                    "{marker} is in a static, not a function"
                );
            }
        }

        // And silent on what only looks like one.
        for line in [
            "let f: fn(u8) = x;",
            "    // fn commented() {",
            "    unsafe {",
            "    async move {",
            "publish fn_x() {",
            "impl Fn(u8) for X {",
            "    x.fn_call();",
            "pub struct Fn;",
        ] {
            assert_eq!(fn_declared(line), None, "{line:?} declares no function");
        }
    }

    // ---- Invariant 1: recursive deletion ---------------------------------

    /// `remove_dir_all` on an externally-supplied path sits behind a
    /// symlink check AND a containment check.
    ///
    /// # What it enforces
    ///
    /// Every production call to `std::fs::remove_dir_all` must be in a
    /// function that also calls `symlink_metadata` (and tests
    /// `is_symlink`) and that checks the canonical path is inside a root
    /// it was GIVEN, rather than one the caller named.
    ///
    /// # The finding it would have caught (#854, the #841 family)
    ///
    /// `worktrees::remove_orphan` had NEITHER. Its gate was
    /// `orphan_gitdir`, which asks for a readable `<dir>/.git` whose
    /// `gitdir:` target does not exist -- a two-line file any caller can
    /// write, and not a containment boundary in any case. `dir.is_dir()`
    /// follows symlinks, so a link whose target held such a `.git`
    /// passed, and `remove_dir_all` then deleted the TARGET's contents.
    /// The path was never canonicalised and never compared to anything,
    /// and `remove_orphan` is exposed on the remote surface as
    /// `Class::Destructive`, so it could arrive from a paired peer.
    ///
    /// Both rules were already written down twice, which is the whole
    /// point of this guard. `artifacts::remove_artifact` and
    /// `caches::remove_venv` each carry a paragraph on why the symlink
    /// check must precede `canonicalize`, and `commands::remove_artifacts`
    /// states the containment rule outright: *"containment is the only
    /// thing between a bad path and `remove_dir_all` on an arbitrary
    /// directory, so the boundary it checks against must come from
    /// settings, not from the request."* `remove_orphan` sat one file
    /// away from both and had neither.
    ///
    /// # What it cannot see
    ///
    /// - **Whether the checks are right**, only that they are there. A
    ///   `symlink_metadata` whose answer is discarded passes. The three
    ///   gates' own behavioural tests cover that --
    ///   `refuses_a_symlink_pointing_inside_the_root`,
    ///   `refuses_a_traversal_out_of_the_root` and their siblings -- and
    ///   this guard is what stops a FOURTH gate shipping without them.
    /// - **A check in a helper.** `remove_venv` delegates containment to
    ///   `is_inside_cache`, so containment is recognised by any of several
    ///   spellings rather than one. That breadth is deliberate and is the
    ///   reason the symlink half is asserted separately and strictly: it
    ///   has no helper form in this codebase.
    /// - **A deletion that is not `remove_dir_all`.** A hand-rolled
    ///   recursive walk calling `remove_file`, or `Command::new("rm")`,
    ///   is outside this check. Nothing in the tree does either today.
    #[test]
    fn every_recursive_delete_checks_symlinks_and_containment() {
        let mut checked = 0usize;
        for (crate_name, root) in crate_roots() {
            for file in rust_files(&root) {
                let Ok(src) = std::fs::read_to_string(&file) else {
                    continue;
                };
                let prod = &production(&file, &src);
                let rel = file.strip_prefix(&root).unwrap_or(&file).display();
                let mut at = 0usize;
                while let Some(i) = prod[at..].find("remove_dir_all(") {
                    let hit = at + i;
                    at = hit + 1;
                    // The line it sits on, so a doc comment explaining
                    // the rule is not mistaken for a call that breaks it.
                    let line_start = prod[..hit].rfind('\n').map_or(0, |j| j + 1);
                    let line_end = prod[hit..].find('\n').map_or(prod.len(), |j| hit + j);
                    let line = &prod[line_start..line_end];
                    if is_comment(line) {
                        continue;
                    }
                    let (fn_name, body) = enclosing_fn(prod, hit);
                    checked += 1;

                    assert!(
                        body.contains("symlink_metadata") && body.contains("is_symlink"),
                        "{crate_name}/{rel}: `{fn_name}` calls remove_dir_all with no symlink \
                         check. `remove_dir_all` on a symlink deletes the TARGET's contents, \
                         which may be anywhere at all -- and `is_dir()` follows links, so it \
                         sees the target's type and not the link. Call `symlink_metadata` and \
                         reject `is_symlink()` BEFORE `canonicalize`, which resolves through \
                         links and leaves nothing to detect. `artifacts::remove_artifact` and \
                         `caches::remove_venv` both document this at length; \
                         `worktrees::remove_orphan` is the sibling that did not get it (#854).\n\
                         \x20   {}",
                        line.trim()
                    );

                    // Containment, in any of the spellings this codebase
                    // uses. Broad on purpose: `remove_venv` delegates to
                    // `is_inside_cache`, so demanding a literal
                    // `starts_with` here would fail a gate that is
                    // correct. What every spelling has in common is that
                    // the canonical path is compared against a boundary.
                    let contains = body.contains("starts_with")
                        || body.contains("is_inside_cache")
                        || body.contains("outside the scanned folders");
                    assert!(
                        body.contains("canonicalize") && contains,
                        "{crate_name}/{rel}: `{fn_name}` calls remove_dir_all without checking \
                         the CANONICAL path is inside a root it was given. Without it the \
                         command is `remove_dir_all` on any directory its caller names, and \
                         `..` walks out of any root compared before canonicalising. The \
                         boundary must come from settings rather than from the request -- \
                         `commands::remove_artifacts` states exactly that, and \
                         `commands::remove_orphan` passed the path alone until #854.\n\
                         \x20   {}",
                        line.trim()
                    );
                }
            }
        }
        // The scan is asserted to have FOUND something, so a rename or a
        // moved file fails loudly rather than passing vacuously over an
        // empty list -- which is how a derived guard dies quietly.
        // `every_stats_query_meters_itself` guards itself the same way.
        assert!(
            checked >= 3,
            "only {checked} production remove_dir_all call(s) found; the scan is broken, \
             not the code. There are three (artifacts, caches, worktrees)."
        );
    }

    // ---- Invariant 2: refs reaching a git argv ---------------------------

    /// Every reader of `refs/remotes/origin/HEAD` validates what it got.
    ///
    /// # What it enforces
    ///
    /// A production function that asks git for `refs/remotes/origin/HEAD`
    /// must pass the answer through `is_safe_ref` before returning it.
    ///
    /// # Why this shape, and not the one #854 asked for
    ///
    /// #854 states the invariant as "every ref or name reaching a
    /// `git`/`docker` argv is behind a flag-shape validator or a `--`".
    /// That was written as a PER-SINK rule, and this codebase deliberately
    /// rejected the per-sink form. `is_safe_ref`'s own doc comment says
    /// so: validation is done "at the BOUNDARIES where remote-controlled
    /// refs enter ... rather than at each of the ten call sites, because a
    /// boundary cannot be forgotten. The `--` separators at the sinks are
    /// the second layer, not the only one."
    ///
    /// A guard demanding a validator or a `--` at each of roughly forty
    /// `git` spawn sites would therefore report the architecture as the
    /// defect. It would fire on `merge-base --is-ancestor HEAD <default>`,
    /// which is correct by construction -- the ref was validated at its
    /// boundary and git's own `merge-base` takes no `--` -- and on
    /// `config --get branch.<b>.remote`, where the name is embedded in a
    /// prefix and cannot be read as a flag at all. Dozens of findings,
    /// none of them real. That is the unanchored-pattern mistake
    /// `check-privacy.sh:120` records forty false positives from, and a
    /// gate that cries wolf is a gate someone disables.
    ///
    /// So the invariant is asserted where the codebase actually places it:
    /// at the boundary. The property "a remote-controlled ref is validated
    /// as it enters" is the one that makes every downstream sink safe, and
    /// it is checkable precisely because the boundaries are few and
    /// identifiable by the ref they read.
    ///
    /// # The finding it catches (#854)
    ///
    /// FOUR functions named `default_branch` read
    /// `refs/remotes/origin/HEAD`, and before #854 exactly ONE validated
    /// it -- `worktrees::scan::default_branch`, which carries the
    /// reasoning in its own comment: *"`origin/HEAD` is written by the
    /// remote, so the short name it yields is validated BEFORE the
    /// `origin/` prefix is put back on. Prefixing first would hide
    /// `--output=EVIL` behind a name that no longer starts with `-`."*
    ///
    /// `branches::scan`, `packages::apply` and `docker::classify` each
    /// grew their own and returned the name unvalidated. It then reached
    /// `rev-list <default>`, `merge-base <branch> <default>` and
    /// `merge-base --is-ancestor <tag> <default>` as a bare argv element
    /// with no `--`, where `--output=/path` is an arbitrary file write
    /// with the app's privileges.
    ///
    /// The reach of the validator was the mechanism of the failure:
    /// `is_safe_ref` was `pub(super)`, so the other three modules could
    /// not call it even had they wanted to. A shared rule only one module
    /// can see is a rule with one user.
    ///
    /// # What it cannot see
    ///
    /// - **Every other remote-controlled value.** This asserts ONE
    ///   boundary, the one with four implementations and three defects.
    ///   `parse_porcelain`'s branch names are the other, guarded and
    ///   tested since it was written. A tag read from a docker image
    ///   label (`docker::origin`) is a third, gated by `looks_like_sha`
    ///   instead -- a stricter check, not a missing one.
    /// - **Whether the validation is correctly ORDERED** -- only that it
    ///   is ordered at all. `symbolic-ref --short` returns
    ///   `origin/<name>`, so `is_safe_ref` on the PREFIXED string is
    ///   worthless: `origin/--output=/tmp/x` begins with `o`. This is not
    ///   hypothetical. Two of the three fixes #854 wrote made exactly that
    ///   mistake, and this guard passed on both -- it was the behavioural
    ///   test `a_flag_shaped_remote_head_is_refused` that caught them. So
    ///   the assertion below also requires a prefix strip in the same
    ///   function, which narrows the hole without closing it: a strip of
    ///   the wrong prefix, or of the right one applied to the wrong value,
    ///   still passes. The per-site behavioural tests are what cover that,
    ///   and they are named here so the pairing is not accidental.
    /// - **The sinks themselves.** A new `git` call passing an
    ///   unvalidated ref from somewhere else entirely is outside this.
    ///   That is the per-sink question, and it is the one judged
    ///   unenforceable above.
    #[test]
    fn every_reader_of_the_remote_head_validates_it() {
        const REF: &str = "refs/remotes/origin/HEAD";
        let mut checked = 0usize;
        for (crate_name, root) in crate_roots() {
            for file in rust_files(&root) {
                let Ok(src) = std::fs::read_to_string(&file) else {
                    continue;
                };
                let prod = &production(&file, &src);
                let rel = file.strip_prefix(&root).unwrap_or(&file).display();
                let mut at = 0usize;
                while let Some(i) = prod[at..].find(REF) {
                    let hit = at + i;
                    at = hit + 1;
                    let line_start = prod[..hit].rfind('\n').map_or(0, |j| j + 1);
                    let line_end = prod[hit..].find('\n').map_or(prod.len(), |j| hit + j);
                    let line = &prod[line_start..line_end];
                    if is_comment(line) {
                        continue;
                    }
                    let (fn_name, body) = enclosing_fn(prod, hit);
                    checked += 1;
                    assert!(
                        body.contains("is_safe_ref"),
                        "{crate_name}/{rel}: `{fn_name}` reads {REF} and never passes the \
                         answer through `is_safe_ref`. That symref is written by the \
                         REMOTE, so the name it yields is remote-controlled -- and git \
                         ref names may legitimately begin with `-`. Passed as a bare \
                         argv element, `--output=/path` makes `git log` write to an \
                         arbitrary file, with this app's privileges. \
                         `worktrees::scan::default_branch` has validated it since it \
                         was written and states why; three siblings did not, because \
                         the validator was `pub(super)` (#854). Validate the BARE name, \
                         before any `origin/` prefix is put back on.\n\x20   {}",
                        line.trim()
                    );
                    // And the name validated must be the BARE one.
                    //
                    // `--short` returns `origin/<name>`, so `is_safe_ref`
                    // on that string is worthless -- `origin/--output=/x`
                    // begins with `o`. Two of #854's own three fixes made
                    // this mistake and this guard passed both until the
                    // check was added, so it is asserted rather than
                    // trusted to review.
                    assert!(
                        body.contains("strip_prefix(\"origin/\")") || body.contains("rsplit('/')"),
                        "{crate_name}/{rel}: `{fn_name}` calls `is_safe_ref` but never \
                         strips the `origin/` prefix, so it is validating a string that \
                         starts with `o` whatever the remote named the branch. \
                         `symbolic-ref --short` returns `origin/<name>`; validate \
                         `<name>` (#854)."
                    );
                }
            }
        }
        // Guards the guard: four readers exist, and a scan that found
        // fewer has stopped seeing one of them.
        assert!(
            checked >= 4,
            "only {checked} reader(s) of {REF} found; the scan is broken, not the \
             code. There are four (worktrees, branches, packages, docker)."
        );
    }

    // ---- Invariant 5: mirrored constants ---------------------------------

    /// A constant declared in more than one crate has a test that reads
    /// both copies.
    ///
    /// # What it enforces
    ///
    /// Every `const NAME` that appears in the production half of two
    /// different crates must either be asserted by a test that reads both
    /// sides, or appear in `COINCIDENTAL` below with a reason.
    ///
    /// # The finding it would have caught (#850)
    ///
    /// #850 found five pairs whose doc comments said the agreement was
    /// asserted and which no test checked; one had already drifted --
    /// `15 * 60` in Rust against `60 * 60` in the UI, both comments
    /// claiming they matched, with three user-visible consequences. The
    /// remedy, `src/lib/mirroredConstants.test.ts`, is excellent and
    /// ENUMERATED: it covers exactly the five pairs that audit found.
    ///
    /// So this asks the general question instead, and the answer is that
    /// the Rust-to-Rust pairs were never in scope of that file at all.
    /// Worst among them, and the reason this is worth a guard rather than
    /// five more assertions: `ECDSA_SIG_LEN` and `MLDSA_SIG_LEN` are
    /// declared in `crates/headstate-stepup` -- whose module doc says in
    /// so many words that it holds what "both ends must agree on" -- and
    /// then DECLARED AGAIN in `src-mobile/src/keys.rs` rather than
    /// imported from it. `keys.rs` then asserts against its own local
    /// copies, so a change to the shared crate is invisible on the phone.
    /// These are signature lengths on a security boundary.
    ///
    /// # Why the pairs are derived structurally, not from the prose
    ///
    /// The obvious derivation is to grep doc comments for "must match" /
    /// "mirrors" and demand a test per hit. It was tried and rejected:
    /// over this tree that phrase matches mostly ordinary prose
    /// ("singular and plural must agree with the number", "the default
    /// branch must agree"), which is the unanchored-pattern mistake
    /// `check-privacy.sh` records ~40 false positives from. A repeated
    /// NAME is a fact about the code rather than about how carefully
    /// somebody worded a comment, and it also catches the pair whose
    /// comment says nothing at all -- which `VALIDITY_YEARS` very nearly
    /// is.
    ///
    /// # What it cannot see
    ///
    /// - **A pair with different names on each side.** `SEED_LEN` (32) in
    ///   the desktop and `VAULT_KEY_LEN` (32) on the phone are the same
    ///   32 bytes and this cannot tell. Name-matching is the price of not
    ///   matching on prose.
    /// - **A value duplicated as a bare literal** rather than as a named
    ///   constant. `PORT` is `41919` in the desktop and an unnamed
    ///   `41919` five times over on the phone, and only the named side is
    ///   visible here.
    /// - **Whether the covering test is any GOOD.** It checks that a test
    ///   names the constant and reads both files, not that it compares
    ///   them correctly. `mirroredConstants.test.ts` guards its own
    ///   extractor for this reason, and `NONCE_LEN` is the live example
    ///   of a test that names a constant and still reads one side twice
    ///   (`assert_eq!(NONCE_LEN, 16)`).
    /// - **TypeScript.** The Rust-to-TS pairs are
    ///   `mirroredConstants.test.ts`' business and stay there; this is
    ///   its Rust-to-Rust counterpart, not its replacement.
    #[test]
    fn every_cross_crate_constant_is_read_from_both_sides() {
        /// Names that collide by coincidence rather than by mirroring.
        ///
        /// An explicit, reviewed list with a reason per entry, which is
        /// the form this codebase insists on over a looser pattern:
        /// `surfaceGuard.test.ts`' `DESKTOP_ONLY_WRAPPERS` makes the same
        /// argument, that adding to such a list should be a deliberate
        /// act somebody reads.
        ///
        /// Every entry here is a name two crates use for DIFFERENT
        /// things, verified by reading both. A pair that merely happens
        /// to agree today does not belong here -- that is the thing being
        /// guarded.
        const COINCIDENTAL: &[(&str, &str)] = &[
            // 120s for a companion's whole HTTP call to the desktop,
            // 20s for one `docker` subprocess. Unrelated budgets that
            // would be wrong to tie together.
            (
                "CALL_TIMEOUT",
                "unrelated timeouts: an HTTP call vs a docker subprocess",
            ),
            // The phone's key record is at schema 1, the desktop's
            // identity record at 2. Separate formats on separate
            // migration paths; forcing them equal would be meaningless.
            (
                "STORED_VERSION",
                "independent on-disk record schemas, versioned separately",
            ),
            // The desktop's is the mDNS TXT string `"1"`, the phone's the
            // integer 1 in its own pairing record. Different types,
            // different records.
            (
                "RECORD_VERSION",
                "a TXT string on one side, a record schema integer on the other",
            ),
        ];

        let mut by_name: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
        for (crate_name, root) in crate_roots() {
            for file in rust_files(&root) {
                let Ok(src) = std::fs::read_to_string(&file) else {
                    continue;
                };
                for line in production(&file, &src).lines() {
                    if is_comment(line) {
                        continue;
                    }
                    // `const NAME:` at any indentation, with or without
                    // `pub`. SCREAMING_CASE only, which is what
                    // distinguishes a constant from a local binding.
                    let t = line.trim_start();
                    let rest = t
                        .strip_prefix("pub const ")
                        .or_else(|| t.strip_prefix("const "))
                        .or_else(|| {
                            t.strip_prefix("pub(crate) const ")
                                .or_else(|| t.strip_prefix("pub(super) const "))
                        });
                    let Some(rest) = rest else { continue };
                    let name: String = rest
                        .chars()
                        .take_while(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == '_')
                        .collect();
                    if name.len() < 3 || !rest[name.len()..].trim_start().starts_with(':') {
                        continue;
                    }
                    let file_name = file
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    by_name
                        .entry(name)
                        .or_default()
                        .push((crate_name.to_string(), file_name));
                }
            }
        }

        // Every FUNCTION that reads another file's source as text, as a
        // list of its bodies. A covering assertion has to be inside one
        // of these, because reading the other side's source is the only
        // way an assertion can fail when the other side alone changes --
        // which is the whole property. `mirroredConstants.test.ts`' own
        // header makes the argument: a test comparing a constant to a
        // literal reads ONE side twice and passes at any value.
        //
        // Scoped to the function rather than to the file for the reason
        // the first version of this check got wrong: a file-wide search
        // for `include_str!` matched every file in the tree, so the
        // condition was true for every constant and the whole assertion
        // was vacuous. It passed green over sixteen uncovered pairs.
        let mut readers: Vec<String> = Vec::new();
        for (_, root) in crate_roots() {
            for file in rust_files(&root) {
                let Ok(src) = std::fs::read_to_string(&file) else {
                    continue;
                };
                // Line endings normalised before any byte pattern runs.
                //
                // A Windows checkout with `core.autocrlf` has CRLF, so a
                // pattern containing a bare `\n` -- which is how
                // `enclosing_fn` found a function's start before #1555 --
                // matches nothing there. It would return a body beginning at
                // offset 0, i.e. the whole file, making every constant
                // look covered: a silent pass, on one platform only.
                //
                // This hazard is not hypothetical here. `health::runaway`
                // and `src-mobile::background` each carry a paragraph on
                // it, both recording that it was OBSERVED on the
                // `platform (windows-latest)` job. `production()` above
                // normalises for the same reason, by rebuilding its
                // output line by line.
                let src = src.replace("\r\n", "\n");
                let mut at = 0usize;
                while let Some(i) = src[at..].find("include_str!") {
                    let hit = at + i;
                    at = hit + 1;
                    // Only a read of a DIFFERENT crate's source. A file
                    // reading its own text (`include_str!("scan.rs")`)
                    // is a self-scan, not a mirror.
                    let line_end = src[hit..].find('\n').map_or(src.len(), |j| hit + j);
                    if !src[hit..line_end].contains("..") {
                        continue;
                    }
                    readers.push(enclosing_fn(&src, hit).1);
                }
            }
        }
        // The frontend's mirror test is one reader too: it is where a
        // Rust-to-TypeScript pair's assertion belongs, and a constant
        // asserted there is covered.
        let ts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/lib/mirroredConstants.test.ts");
        if let Ok(s) = std::fs::read_to_string(&ts) {
            readers.push(s);
        }
        assert!(
            readers.len() >= 2,
            "only {} cross-file source reader(s) found; the scan is broken. \
             `src-mobile/src/surface.rs` and `src/lib/mirroredConstants.test.ts` \
             are two of them.",
            readers.len()
        );

        let mut pairs = 0usize;
        let mut unguarded = Vec::new();
        for (name, sites) in &by_name {
            let crates: std::collections::BTreeSet<&str> =
                sites.iter().map(|(c, _)| c.as_str()).collect();
            if crates.len() < 2 {
                continue;
            }
            pairs += 1;
            if COINCIDENTAL.iter().any(|(n, _)| *n == name) {
                continue;
            }
            // Covered when some function that reads another file's
            // source also NAMES this constant. Both halves in the same
            // scope is the point: naming it without reading across is
            // what `top_n_is_five` did while only ever seeing Rust, and
            // reading across without naming it says nothing about this
            // constant.
            let covered = readers.iter().any(|body| body.contains(name.as_str()));
            if !covered {
                let where_ = sites
                    .iter()
                    .map(|(c, f)| format!("{c}/{f}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                unguarded.push(format!("{name} ({where_})"));
            }
        }

        // Guards the guard, both directions. A pattern that stopped
        // matching would report every pair as covered; one that matched
        // nothing would report no pairs at all.
        assert!(
            pairs >= 10,
            "only {pairs} cross-crate constant(s) found; the scan is broken, not the code"
        );
        assert!(
            unguarded.is_empty(),
            "these constants are declared in two crates and no test reads both copies:\n  {}\n\n\
             A doc comment saying two values must agree cannot enforce itself -- #850 found \
             five such comments and one pair had already drifted while both went on claiming \
             they matched. Add an assertion that reads the OTHER side's SOURCE \
             (`include_str!` in Rust, `?raw` from TypeScript), the way \
             `src-mobile/src/surface.rs` reads the desktop's table and \
             `src/lib/mirroredConstants.test.ts` reads Rust constants. Asserting one copy \
             against a literal reads one side twice and cannot fail when the other moves. \
             If the collision is coincidental, add it to COINCIDENTAL above with a reason \
             (#854).",
            unguarded.join("\n  ")
        );
    }

    // ---- Shared: reading the TEST half ------------------------------------

    /// The line index just past the item that starts at `lines[start]` and
    /// is indented `indent` columns.
    ///
    /// The terminator is the next line that is exactly `}` at the item's OWN
    /// column, which is reliable in this tree for the reason [`production`]
    /// sets out at length: `cargo fmt --check` runs over all three crates in
    /// `make lint`, so a closing brace sits at the column its `fn` keyword
    /// started on. Nested test modules are why the column has to be a
    /// parameter rather than zero -- `scan.rs` has `mod tests { mod
    /// classifying { #[test] fn ... } }`, so the bodies the guards below read
    /// are three levels in.
    ///
    /// Falls back to the end of the file when no such brace is found, which
    /// errs toward seeing MORE code than the item really spans. That is the
    /// safe direction here: a guard reading too much produces a false
    /// positive somebody investigates, where one reading too little passes
    /// silently over the defect. `production`'s doc makes the same argument
    /// about the same trade.
    fn item_end(lines: &[&str], start: usize, indent: usize) -> usize {
        lines
            .iter()
            .enumerate()
            .skip(start + 1)
            .find(|(_, l)| l.trim() == "}" && l.len() - l.trim_start().len() == indent)
            .map_or(lines.len(), |(j, _)| j + 1)
    }

    /// One `#[test]` function, as the three things a guard needs about it.
    ///
    /// The guards below (invariants 7 and 8) are the first here to assert
    /// about TEST code rather than production code, which inverts
    /// [`production`]: where the earlier six strip `#[cfg(test)]` items
    /// because a fixture legitimately does what they forbid, these two are
    /// about the fixtures themselves.
    ///
    /// That is not a change of heart about scope. The two defects #869
    /// collects (#861, #868) were both in test code, both cost a release
    /// tag, and both were a rule stated in the same file that the body one
    /// screen down contradicted -- so the thing to guard is the
    /// consistency between a test's prose and its body, which only exists
    /// inside a test.
    struct TestFn {
        /// `crate/path/file.rs`, for a failure message that names a file
        /// somebody can open.
        where_: String,
        /// The function name, as `fn NAME(` spells it.
        name: String,
        /// The `///` lines immediately above the `#[test]` attribute, with
        /// the slashes stripped and joined by SPACES, so a phrase
        /// `rustfmt` wrapped across two lines is still one string to match
        /// on. Empty when the test has no doc comment.
        doc: String,
        /// The body text, from the `fn` line to the closing brace at the
        /// same indentation.
        body: String,
        /// Whether this is an `async` test (`#[tokio::test]`).
        ///
        /// Load-bearing for invariant 7 and not a convenience: the lock it
        /// enforces is a `std::sync::MutexGuard`, which clippy's
        /// `await_holding_lock` forbids holding across an `.await` -- and
        /// `-D warnings` is what CI's `lint` job runs, so an async test
        /// CANNOT comply with the rule as the rule is currently built. See
        /// that invariant's "What it cannot see".
        is_async: bool,
    }

    /// Every `#[test]` function in `src`, with its doc comment and body.
    ///
    /// # Why the body is bounded by INDENTATION and not by brace counting
    ///
    /// [`production`]'s doc records the full argument and it applies
    /// unchanged here: `scan.rs`' test module contains `"@{u}"` and
    /// `"@{{u}}"` in assertion messages, so a counter that does not lex
    /// string literals closes a function early, and `SAMPLE`'s
    /// line-continuation literal puts prose at column 0. Indentation is
    /// reliable for the same specific reason -- `cargo fmt --check` runs
    /// over all three crates in `make lint`, so a function's closing brace
    /// sits at exactly the column its `fn` keyword started on.
    ///
    /// This matters more here than it did for `production`, because test
    /// functions nest: `scan.rs` has `mod tests { mod classifying { #[test]
    /// fn ... } }`, so the bodies being extracted are at three levels of
    /// indentation and a single fixed column would find none of them.
    ///
    /// # Why `#[test]` and not `fn`
    ///
    /// A helper inside a test module (`fn rl(...)`, `fn repo_with_worktrees`)
    /// is not a test and has no doc comment making a promise about what it
    /// asserts. Anchoring on the attribute also means `#[tokio::test]` and
    /// `#[test]\n#[ignore]` are found, since the scan looks for the
    /// attribute line and then the next `fn`.
    fn test_fns(where_: &str, src: &str) -> Vec<TestFn> {
        // Normalised before any `\n` pattern runs: a Windows checkout with
        // `core.autocrlf` has CRLF, and `invariant 5` records this hazard
        // being OBSERVED on the `platform (windows-latest)` job rather
        // than merely feared.
        let src = src.replace("\r\n", "\n");
        let lines: Vec<&str> = src.lines().collect();
        let mut out = Vec::new();
        for (i, line) in lines.iter().enumerate() {
            let t = line.trim_start();
            if t != "#[test]" && !t.starts_with("#[tokio::test") {
                continue;
            }
            // The `fn` line: the next line that declares one, so an
            // intervening `#[ignore]` or `#[should_panic]` is skipped.
            let Some(fn_at) = (i + 1..lines.len().min(i + 6)).find(|j| {
                lines[*j].trim_start().starts_with("fn ")
                    || lines[*j].trim_start().starts_with("async fn ")
            }) else {
                continue;
            };
            let fn_line = lines[fn_at];
            let indent = fn_line.len() - fn_line.trim_start().len();
            let name = fn_line
                .trim_start()
                .trim_start_matches("async ")
                .trim_start_matches("fn ")
                .split(['(', '<'])
                .next()
                .unwrap_or("<unknown>")
                .to_string();

            // The doc comment: `///` lines directly above the attribute,
            // walking UP and stopping at the first line that is not one.
            // Other attributes are walked through -- `#[ignore]` between
            // the doc and the `#[test]` does not detach the prose from the
            // test it describes.
            let mut doc_lines: Vec<&str> = Vec::new();
            for j in (0..i).rev() {
                let d = lines[j].trim_start();
                if let Some(rest) = d.strip_prefix("///") {
                    doc_lines.push(rest.trim());
                } else if d.starts_with("#[") {
                    continue;
                } else {
                    break;
                }
            }
            doc_lines.reverse();
            // Joined with a SPACE and not a newline, because the phrases
            // invariant 8 matches on are wrapped by `rustfmt`'s comment
            // width: `scan.rs:6570` reads "a timing\n/// threshold", so
            // `doc.contains("timing threshold")` is false against a
            // newline-joined doc. That is a silent gap of exactly the kind
            // #869 warns about -- a guard that looks like it covers a
            // phrase and never matches it -- and it was found by asserting
            // the match count rather than by reading the code.
            let doc = doc_lines.join(" ");

            // The body, to the closing brace at the `fn`'s own column.
            let end = item_end(&lines, fn_at, indent);
            out.push(TestFn {
                where_: where_.to_string(),
                name,
                doc,
                body: lines[fn_at..end].join("\n"),
                is_async: fn_line.trim_start().starts_with("async fn "),
            });
        }
        out
    }

    /// Every `#[test]` in every crate, with the file it came from.
    ///
    /// Derived by walking the crate tree, for the reason this module's
    /// header gives: a hand-written list cannot cover the test nobody
    /// remembered to add to it, and #868's defect was six siblings of a
    /// rule that was already enforced elsewhere.
    fn all_test_fns() -> Vec<TestFn> {
        let mut out = Vec::new();
        for (crate_name, root) in crate_roots() {
            for file in rust_files(&root) {
                let Ok(src) = std::fs::read_to_string(&file) else {
                    continue;
                };
                let rel = file.strip_prefix(&root).unwrap_or(&file).display();
                out.extend(test_fns(&format!("{crate_name}/{rel}"), &src));
            }
        }
        out
    }

    /// The body text of every named function in `src`, keyed by name.
    ///
    /// Used to follow a call one hop at a time, which is what makes
    /// invariant 7 a reachability check rather than a grep: a test calling
    /// a helper that calls `Budget::record` is in scope of the lock rule,
    /// and `observed_test_lock`'s own doc comment says so in as many words
    /// -- *"the question is whether anything it calls can store to
    /// `OBSERVED_REMAINING`"*.
    ///
    /// # What this is not
    ///
    /// It is not a call graph. Names are matched textually, so two
    /// functions called `record` in different types share an entry, and a
    /// call through a trait object or a closure variable is invisible.
    /// #869 suggests using CodeGraph's edges for this, and that is not
    /// available from inside a `cargo test` run -- the index is a
    /// developer tool in `.codegraph/`, absent on CI and in a fresh
    /// checkout, and a guard that silently becomes a no-op when its index
    /// is missing is worse than a coarse one that always runs.
    ///
    /// Coarse in the direction that is safe: matching by bare name
    /// over-approximates reachability, so the failure mode is a test told
    /// to take a cheap lock it did not strictly need. `observed_test_lock`
    /// anticipates exactly that trade -- *"a test that does not need them
    /// loses nothing by holding them"*.
    fn fn_bodies(src: &str) -> BTreeMap<String, String> {
        let src = src.replace("\r\n", "\n");
        let lines: Vec<&str> = src.lines().collect();
        let mut out: BTreeMap<String, String> = BTreeMap::new();
        for (i, line) in lines.iter().enumerate() {
            let t = line.trim_start();
            // `async` spellings are listed explicitly and are not
            // decoration: every function that reaches `OBSERVED_REMAINING`
            // WITHOUT naming it is async -- `client::fetch_viewer`,
            // `client::fetch_viewer_metered`, `client::fetch_prs_snapshot_with_budget`
            // and `fetch::read_metered`. Omitting them would leave invariant
            // 7 unable to follow the only indirect paths that exist, which
            // is the half of the rule `observed_test_lock`'s doc insists on.
            //
            // Longest prefix first, so `pub(crate) fn` is not matched as
            // `pub ` + garbage.
            let rest = [
                "pub(crate) async fn ",
                "pub(super) async fn ",
                "pub async fn ",
                "pub(crate) fn ",
                "pub(super) fn ",
                "pub fn ",
                "async fn ",
                "fn ",
            ]
            .iter()
            .find_map(|p| t.strip_prefix(p));
            let Some(rest) = rest else { continue };
            let name = rest
                .split(['(', '<'])
                .next()
                .unwrap_or_default()
                .trim()
                .to_string();
            if name.is_empty() {
                continue;
            }
            let indent = line.len() - t.len();
            let end = item_end(&lines, i, indent);
            // A name declared twice (an inherent `fn` and a trait impl of
            // the same name) has its bodies CONCATENATED rather than one
            // overwriting the other, so following the name cannot miss the
            // copy that happens to be second in the file.
            out.entry(name)
                .and_modify(|b| {
                    b.push('\n');
                    b.push_str(&lines[i..end].join("\n"));
                })
                .or_insert_with(|| lines[i..end].join("\n"));
        }
        out
    }

    /// Follow named same-file helpers from the read commands and the search
    /// module entry points. External library calls and open_db's schema setup
    /// are outside this guard; the behavioral tests cover the actual DB reads.
    fn stored_search_offenders(rel: &str, src: &str, roots: &[&str]) -> Vec<String> {
        let src = src.replace("\r\n", "\n");
        let lines: Vec<_> = src.lines().collect();
        let functions: Vec<_> = lines
            .iter()
            .enumerate()
            .filter_map(|(i, line)| {
                if is_comment(line) {
                    return None;
                }
                fn_declared(line)?;
                let (name, first, last) = fn_around(&lines, i)?;
                (first == i).then_some((name, first, last))
            })
            .collect();
        let mut pending: Vec<_> = roots.iter().map(|s| s.to_string()).collect();
        let mut seen = std::collections::BTreeSet::new();
        let mut bad = Vec::new();
        while let Some(name) = pending.pop() {
            if !seen.insert(name.clone()) {
                continue;
            }
            for (_, first, last) in functions.iter().filter(|(n, _, _)| *n == name) {
                for (i, line) in lines.iter().enumerate().take(*last).skip(*first) {
                    if is_comment(line) {
                        continue;
                    }
                    let code = line.split("//").next().unwrap_or_default();
                    // A helper may put its entire body on its declaration line.
                    // Inspect that body without treating the declaration as a call.
                    let code = if i == *first {
                        code.split_once('{').map_or("", |(_, body)| body)
                    } else {
                        code
                    };
                    let compact: String = code.chars().filter(|c| !c.is_whitespace()).collect();
                    for forbidden in [
                        "corpus_default(",
                        "corpus(",
                        "corpus_controlled(",
                        "scan(",
                        "scan_default(",
                        "scan_controlled(",
                        "observe_discovery(",
                        "index_pass(",
                        "index_pass_controlled(",
                        "persist_progress(",
                        ".execute(",
                        ".execute_batch(",
                    ] {
                        if has_token(&compact, forbidden) {
                            bad.push(format!(
                                "{rel}:{}: {name} reaches forbidden foreground discovery/write: {}",
                                i + 1,
                                line.trim()
                            ));
                        }
                    }
                    for (callee, _, _) in &functions {
                        // Opening/migrating the DB is allowed, unlike corpus state writes.
                        if *callee != "open_db" && has_token(&compact, &format!("{callee}(")) {
                            pending.push(callee.to_string());
                        }
                    }
                }
            }
        }
        bad
    }

    #[test]
    fn stored_search_commands_never_discover_or_write_corpus_state() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut bad = Vec::new();
        for (rel, roots) in [
            (
                "commands.rs",
                &["claude_search_transcripts", "claude_index_coverage"][..],
            ),
            ("claude/search.rs", &["search", "coverage"][..]),
        ] {
            let path = root.join(rel);
            let src = std::fs::read_to_string(&path).unwrap();
            // Keep original line numbers while excluding test-only call sites.
            let src = src
                .lines()
                .zip(test_mask(&path, &src))
                .map(|(line, test)| if test { "" } else { line })
                .collect::<Vec<_>>()
                .join("\n");
            for name in roots {
                assert!(
                    fn_bodies(&src).contains_key(*name),
                    "missing readback entry point {rel}::{name}"
                );
            }
            bad.extend(stored_search_offenders(rel, &src, roots));
        }
        assert!(
            bad.is_empty(),
            "stored readback must use committed index evidence:\n{}",
            bad.join("\n")
        );
    }

    #[test]
    fn stored_search_guard_ignores_comments_and_background_but_follows_helpers() {
        let safe = "pub async fn readback() {\n    // corpus_default(); observe_discovery();\n    coverage(); // scan();\n}\nfn coverage() {\n    db.query_row();\n}\nfn background() {\n    corpus_default();\n    db.execute();\n}\n";
        for source in [safe.to_string(), safe.replace('\n', "\r\n")] {
            assert!(stored_search_offenders("fixture.rs", &source, &["readback"]).is_empty());
            let unsafe_source = source.replace("db.query_row();", "db.execute();");
            let bad = stored_search_offenders("fixture.rs", &unsafe_source, &["readback"]);
            assert_eq!(bad.len(), 1);
            assert!(bad[0].contains("fixture.rs:6: coverage"));
        }
    }

    #[test]
    fn stored_search_guard_checks_one_line_helper_bodies() {
        let safe = "pub async fn readback() { helper(); }\nfn helper() { db.query_row(); }\nfn background() { db.execute(); }\n";
        for source in [safe.to_string(), safe.replace('\n', "\r\n")] {
            assert!(stored_search_offenders("fixture.rs", &source, &["readback"]).is_empty());
            let unsafe_source = source.replace("db.query_row();", "db.execute();");
            let bad = stored_search_offenders("fixture.rs", &unsafe_source, &["readback"]);
            assert_eq!(
                bad.len(),
                1,
                "a reachable one-line helper write must be detected"
            );
            assert!(bad[0].contains("fixture.rs:2: helper"));
        }
    }

    // ---- Invariant 7: the OBSERVED_REMAINING serialisation rule ------------

    /// Every test that can reach `OBSERVED_REMAINING` holds
    /// `observed_test_lock()`.
    ///
    /// # What it enforces
    ///
    /// A `#[test]` in `src-tauri` whose body can reach
    /// `budget::note_remaining` or `Budget::record` -- directly, or through
    /// one hop of a function in the same file -- must call
    /// `observed_test_lock()`.
    ///
    /// # The finding it would have caught (#868)
    ///
    /// `observed_test_lock`'s doc comment has said *"One lock for every
    /// TEST that touches `OBSERVED_REMAINING`, directly or through
    /// `Budget::record`"* since #843, and six tests IN THAT SAME FILE
    /// called `record` without it: three in `tests` and three in
    /// `metering`. `record` stores to the process-wide static at
    /// `budget.rs:329` and `cargo test` runs test functions on a thread
    /// pool, so those six mutated the figure underneath
    /// `a_seeded_budget_can_actually_refuse`, which reads it. MEASURED: 4
    /// failures in 6 local runs of `cargo test --lib github::budget`,
    /// and one failure on `main` that blocked the v5.14.0 tag.
    ///
    /// The rule had already been propagated ACROSS a file boundary --
    /// `fetch.rs`'s `a_wave_is_refused_once_the_budget_is_under_the_reserve`
    /// takes the lock, and the doc cites that as the reason the lock is
    /// crate-visible rather than private. So a known rule, enforced once
    /// against a different file, failed to reach six siblings in its own.
    /// That is this module's founding observation (#854) recurring inside
    /// the code the audit added, which is why #869 asked for it
    /// mechanically rather than by vigilance.
    ///
    /// # Why reachability rather than a grep for `record`
    ///
    /// `observed_test_lock` states the rule in the form a future author
    /// will get wrong: *"`record` is not the only reachable path, and 'my
    /// test does not mention `note_remaining`' is not the question. The
    /// question is whether anything it calls can store to
    /// `OBSERVED_REMAINING`."* Four functions reach the static
    /// without naming it -- `client::fetch_viewer`,
    /// `client::fetch_viewer_metered`, `client::fetch_prs_snapshot_with_budget`
    /// and `fetch::read_metered` -- so a grep for the two names misses any test
    /// that goes through one of them. None does today, because all four are
    /// `async` and need a live client; the guard covers them so the first
    /// one that appears fails here rather than in a release.
    ///
    /// # The async gap this guard cannot close, and what does
    ///
    /// This rule is enforceable only for SYNC tests. `observed_test_lock`
    /// returns a `std::sync::MutexGuard`, and clippy's
    /// `await_holding_lock` under `-D warnings` refuses to let one be held
    /// across an `.await` -- so an async test structurally cannot comply,
    /// and this guard cannot demand it.
    ///
    /// That gap produced three defects: #1048 (a mock fixture supplying
    /// `rateLimit.remaining`), #1050 (seeding through `record`), and #1079
    /// (an async test inheriting a STARVED figure and failing with a
    /// message about a budget it never set, which burned the v5.22.0 tag).
    ///
    /// `budget::scoped` (#1079) is the async-safe form: a thread-local
    /// override, sound because `cargo test` gives each test its own thread
    /// and every `#[tokio::test]` here uses the default `current_thread`
    /// runtime. An async test calls `scoped::enter` and is then immune to
    /// what any other test wrote -- and its own writes cannot escape.
    ///
    /// So the two mechanisms divide the space rather than compete: this
    /// guard keeps sync tests serialised, and `scoped` isolates async ones.
    /// A NEW async test needs `scoped::enter`, and nothing here can make it
    /// -- which is why the mechanism is the fix and this comment is the
    /// pointer to it.
    ///
    /// One hop, not a full closure, and the limit is stated because it is
    /// real: the hop is resolved inside the test's OWN file via
    /// [`fn_bodies`], so a test calling a helper in a sibling module that
    /// in turn calls `record` is invisible. A full transitive walk over
    /// name-matched bodies across 1,100 tests over-approximates badly --
    /// `record` and `new` are common names -- and an over-approximating
    /// guard is the ~40-false-positive mistake `check-privacy.sh:120`
    /// records. One hop covers every shape in the tree today and the
    /// reachers above by name.
    ///
    /// # What it cannot see
    ///
    /// - **Whether the lock is held for long ENOUGH.** A test taking the
    ///   guard and dropping it immediately passes. The `_g` binding idiom
    ///   (an underscore-prefixed name held to end of scope) is what the
    ///   existing tests use and what review should look for; this asserts
    ///   the lock is taken at all, which is the half that was missing six
    ///   times.
    /// - **`RestoreObserved`.** NOT asserted. The lock stops two tests
    ///   racing; the restore guard stops a seeded figure leaking into
    ///   whatever runs next, and the two were added together in #868. Only
    ///   the lock is required here, because the restore is conditional on
    ///   the test actually seeding a figure and "did this test seed one"
    ///   cannot be read off the text -- demanding it everywhere would
    ///   report the tests that only READ the static, and a guard that asks
    ///   for a line somebody then has to justify is how the ~40-false-
    ///   positive mistake starts. The lock is the half that was missing six
    ///   times.
    /// - **Async tests.** `#[tokio::test]` is skipped, and this is a limit
    ///   of the RULE, not of the scan: `observed_test_lock` hands back a
    ///   `std::sync::MutexGuard`, and clippy's `await_holding_lock` --
    ///   under the `-D warnings` that CI's `lint` job runs -- rejects
    ///   holding one across an `.await`. So an async test cannot comply.
    ///   `client.rs` has five that reach `note_remaining` through
    ///   `fetch_prs_snapshot_with_budget` and are latent races for that reason;
    ///   MEASURED, adding the lock to them fails the build with five
    ///   `await_holding_lock` errors. Giving the lock an async form is a
    ///   change to `budget.rs`'s test surface and wants its own issue. The
    ///   body records this at the skip.
    /// - **Other crates.** `src-mobile` and `stepup` have no `Budget`, so
    ///   the scan is scoped to `src-tauri` rather than asserting a vacuous
    ///   truth over two crates that cannot break it.
    #[test]
    fn every_test_reaching_the_observed_figure_takes_the_lock() {
        /// The names that store to `OBSERVED_REMAINING`.
        ///
        /// `note_remaining` is the setter; `record` reaches it at
        /// `budget.rs:329` and is the path all six of #868's tests took.
        /// `OBSERVED_REMAINING` itself is included because three tests
        /// store to the static directly by name.
        const STORES: &[&str] = &["note_remaining(", ".record(", "OBSERVED_REMAINING.store"];

        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut checked = 0usize;
        let mut unlocked = Vec::new();
        for file in rust_files(&manifest) {
            let Ok(src) = std::fs::read_to_string(&file) else {
                continue;
            };
            let rel = file.strip_prefix(&manifest).unwrap_or(&file).display();
            // This file is the guard itself: the names above appear here as
            // string literals and in prose. Skipped by PATH rather than by
            // comment-stripping, because a `const STORES` array is code.
            if rel.to_string().contains("invariants.rs") {
                continue;
            }
            let bodies = fn_bodies(&src);
            for t in test_fns(&format!("src-tauri/{rel}"), &src) {
                // Comment lines dropped before the search. This codebase
                // documents its rules directly above the code, so `record`
                // and `note_remaining` appear in prose far more often than
                // in a call -- and accepting a doc comment in place of the
                // code is the exact trap #869 names: three v5.14.0
                // invariants initially passed over their own defect, one of
                // them by matching a string inside a comment.
                let code: String = t
                    .body
                    .lines()
                    .filter(|l| !is_comment(l))
                    .collect::<Vec<_>>()
                    .join("\n");
                let direct = STORES.iter().any(|s| code.contains(s));
                // One hop: a helper called by this test, defined in this
                // file, that itself reaches the static.
                let indirect = !direct
                    && bodies.iter().any(|(name, body)| {
                        name != &t.name
                            && code.contains(&format!("{name}("))
                            && body
                                .lines()
                                .filter(|l| !is_comment(l))
                                .any(|l| STORES.iter().any(|s| l.contains(s)))
                    });
                if !direct && !indirect {
                    continue;
                }
                // `#[tokio::test]` is OUT OF SCOPE, and this is a limit of
                // the RULE rather than of the scan -- recorded here because
                // working around it silently is how a guard stops meaning
                // anything.
                //
                // `observed_test_lock` returns a `std::sync::MutexGuard`.
                // Clippy's `await_holding_lock` rejects holding one across
                // an `.await`, and `cargo clippy -- -D warnings` is what
                // CI's `lint` job runs, so an async test physically cannot
                // take this lock and stay green. MEASURED: adding the two
                // lines to `client.rs`'s five wiremock tests produced five
                // `await_holding_lock` errors and a failed build.
                //
                // Those five are real latent hazards, not false positives:
                // `fetch_prs_snapshot_with_budget` calls `note_remaining`
                // whenever a response carries `rateLimit`,
                // and they drive it through a mock server. They do not race
                // TODAY only because none of their mocks selects that field
                // -- which is one line away from being untrue, and is
                // exactly the shape of #868.
                //
                // Fixing it properly means giving the lock an async form (a
                // `tokio::sync::Mutex`, or a sync lock acquired around a
                // `block_in_place`), which is a change to `budget.rs`'s
                // public test surface and belongs in its own issue rather
                // than smuggled into a guard. Until then this scan covers
                // the synchronous tests -- all 14 of them, including every
                // one of #868's six -- and says plainly what it does not
                // cover.
                if t.is_async {
                    continue;
                }
                checked += 1;
                // Either spelling: `budget.rs`'s own `metering` module
                // imports it as `observed_lock`, and `fetch.rs` calls it by
                // its fully-qualified path. Matching the bare name would
                // report two correct files as defects.
                if !code.contains("observed_test_lock()") && !code.contains("observed_lock()") {
                    unlocked.push(format!("{}::{}", t.where_, t.name));
                }
            }
        }

        // Guards the guard. MEASURED at 14 today: all 13 tests in
        // `budget.rs`'s `tests` and `metering` modules, plus `fetch.rs`'s
        // `a_wave_is_refused_once_the_budget_is_under_the_reserve`. A scan
        // that found materially fewer has stopped seeing a test module,
        // which is how a derived guard dies quietly -- and the whole point
        // of #869 is that a guard passing is not evidence it can see
        // anything. The other six invariants here assert the same way, and
        // `every_recursive_delete_checks_symlinks_and_containment`'s doc
        // records this exact assertion catching a live blind spot.
        //
        // Held at 13 rather than 14 so that deleting `fetch.rs`'s wave test
        // -- a legitimate change -- does not fail this, while losing sight
        // of `budget.rs`'s module does.
        assert!(
            checked >= 13,
            "only {checked} test(s) reaching OBSERVED_REMAINING found; the scan is \
             broken, not the tests. There are 14 -- the 13 in `budget.rs`'s `tests` \
             and `metering` modules plus `fetch.rs`'s \
             `a_wave_is_refused_once_the_budget_is_under_the_reserve`."
        );
        assert!(
            unlocked.is_empty(),
            "these tests can reach the process-wide OBSERVED_REMAINING and do not take \
             `observed_test_lock()`:\n  {}\n\n\
             `cargo test` runs test functions on a thread pool and that static is \
             process-wide by design, so two tests touching it in parallel race -- and \
             the one that FAILS is whichever happened to read it, in whatever file that \
             is. `budget.rs`'s `a_seeded_budget_can_actually_refuse` failed 4 runs in 6 \
             this way, on `main`, blocking a release tag (#868).\n\n\
             `Budget::record` is not an exception: it stores to the static at \
             `budget.rs:329`, which is what all six of #868's tests missed. \
             \"My test does not mention `note_remaining`\" is not the question -- the \
             question is whether anything it calls can store to the figure. Add \
             `let _g = observed_test_lock();` and, if the test seeds a figure, \
             `let _restore = RestoreObserved::capture();`. Both are cheap, and a test \
             that does not need them loses nothing by holding them (#869).",
            unlocked.join("\n  ")
        );
    }

    /// Follow only a function's returned bare call, never incidental setup calls.
    /// Blocking closures may retain an admission permit before that final call.
    fn command_tail_delegates(src: &str) -> std::collections::BTreeMap<String, String> {
        let src = src.replace("\r\n", "\n");
        let lines: Vec<_> = src.lines().collect();
        let mut out = std::collections::BTreeMap::new();
        for (i, line) in lines.iter().enumerate() {
            if is_comment(line) || fn_declared(line).is_none() {
                continue;
            }
            let Some((name, first, end)) = fn_around(&lines, i) else {
                continue;
            };
            if first != i {
                continue;
            }
            let code: Vec<_> = lines[first..end]
                .iter()
                .filter(|line| !is_comment(line) && !line.trim().is_empty())
                .map(|line| line.trim())
                .collect();
            let tail = if let Some(at) = code
                .iter()
                .position(|line| line.contains("spawn_blocking(move || "))
            {
                let after = code[at].split_once("spawn_blocking(move || ").unwrap().1;
                if after.starts_with('{') {
                    let Some(close) = code
                        .iter()
                        .enumerate()
                        .skip(at + 1)
                        .find(|(_, line)| line.starts_with("})"))
                        .map(|(at, _)| at)
                    else {
                        continue;
                    };
                    code[close - 1]
                } else {
                    after
                }
            } else {
                let Some(tail) = code.iter().rev().find(|line| **line != "}") else {
                    continue;
                };
                tail
            };
            let Some((target, _)) = tail.split_once('(') else {
                continue;
            };
            if !target.is_empty()
                && target
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_')
            {
                out.insert(name.to_owned(), target.to_owned());
            }
        }
        let declared: std::collections::BTreeSet<_> = lines
            .iter()
            .filter(|line| !is_comment(line))
            .filter_map(|line| fn_declared(line))
            .collect();
        out.retain(|_, target| declared.contains(target.as_str()));
        out
    }

    fn desktop_delegate_targets(
        delegates_to: &std::collections::BTreeMap<String, String>,
        rust: &str,
    ) -> std::collections::BTreeSet<String> {
        let rust = rust
            .lines()
            .filter(|line| !is_comment(line))
            .collect::<Vec<_>>()
            .join("\n");
        let mut desktop_targets: std::collections::BTreeSet<String> = delegates_to
            .keys()
            .filter(|name| rust.contains(&format!("commands::{name}(")))
            .cloned()
            .collect();
        loop {
            let additions: Vec<_> = desktop_targets
                .iter()
                .filter_map(|name| delegates_to.get(name))
                .filter(|target| !desktop_targets.contains(*target))
                .cloned()
                .collect();
            if additions.is_empty() {
                break;
            }
            desktop_targets.extend(additions);
        }
        desktop_targets
    }

    #[test]
    fn command_tail_delegation_tracks_guarded_closures_and_shared_wrappers() {
        let source = "pub async fn command() {\n    spawn_blocking(move || {\n        let _permit = permit;\n        shared(&db, &control)\n    })\n    .await\n}\npub fn timer() {\n    let _permit = acquire();\n    shared(db, &control)\n}\nfn unrelated() {\n    shared(db, &control);\n    Ok(())\n}\nfn shared() {\n    Ok(())\n}\n";
        let calls = command_tail_delegates(source);
        assert!(desktop_delegate_targets(&calls, "commands::timer(db)").contains("shared"));
        assert!(!desktop_delegate_targets(&calls, "").contains("shared"));
        assert!(!desktop_delegate_targets(&calls, "// commands::timer(db)").contains("shared"));
        assert!(!desktop_delegate_targets(&calls, "commands::unrelated(db)").contains("shared"));

        assert_eq!(calls.get("command").map(String::as_str), Some("shared"));
        assert_eq!(calls.get("timer").map(String::as_str), Some("shared"));
        assert_ne!(calls.get("unrelated").map(String::as_str), Some("shared"));
        let sabotaged = source.replace("    shared(db, &control)\n", "    Ok(())\n");
        assert_ne!(
            command_tail_delegates(&sabotaged)
                .get("timer")
                .map(String::as_str),
            Some("shared")
        );
        let commented = source.replace(
            "        shared(&db, &control)",
            "        // shared(&db, &control)\n        Ok(())",
        );
        assert_ne!(
            command_tail_delegates(&commented)
                .get("command")
                .map(String::as_str),
            Some("shared")
        );
        assert_eq!(command_tail_delegates(&source.replace('\n', "\r\n")), calls);
    }

    // ---- Invariant 8: a wall-clock test that disclaims one -----------------

    /// A test whose doc comment disclaims a timing threshold does not
    /// assert on how long the run took.
    ///
    /// # What it enforces
    ///
    /// If a `#[test]`'s doc comment contains "wall-clock", "timing
    /// threshold" or "flake generator", then no assertion in its body may
    /// compare a RUN-SPANNING duration against a constant multiple. A
    /// run-spanning duration is the `let t = Instant::now(); <work>; let t =
    /// t.elapsed();` shape -- a stopwatch around the thing under test.
    ///
    /// # The finding it would have caught (#861)
    ///
    /// `worktrees::scan`'s `worktrees_are_classified_concurrently` carried,
    /// and still carries, this sentence: *"Asserts overlap rather than
    /// wall-clock time: a timing threshold on CI hardware is a flake
    /// generator."* Its only assertion was `whole * 2 < serial_floor`,
    /// where `whole` was a stopwatch around `classify_repo_streaming` --
    /// a wall-clock threshold, four lines under the sentence denying it.
    ///
    /// It cost two CI runs in the #835 batch on branches touching nothing
    /// near it, then failed on `main` and blocked the v5.14.0 tag. One
    /// failure had MEASURED 1.8x overlap: concurrency was working and the
    /// test rejected it anyway, which is the tell that the assertion was
    /// not merely fragile but measuring the wrong thing.
    ///
    /// The doc even named a correct model one module up --
    /// `sizing::paths_are_walked_concurrently`, which asserts `peak > 1` on
    /// a counter of simultaneously-executing workers and carries no
    /// duration at all. So the rule was written down, a working example sat
    /// in the same file, and the body ignored both.
    ///
    /// # Why the check is the STOPWATCH and not "two Durations times a
    /// constant"
    ///
    /// This is the whole difficulty of this guard and the reason it is
    /// narrow. #869 proposes flagging a comparison of "two `Instant`/
    /// `Duration` values against a constant multiple", and the fixed code
    /// is exactly that: `closest * 2 < solo`. A guard written to #869's
    /// letter fires on the FIX as loudly as on the defect, which makes it
    /// useless for telling them apart -- and a guard that cannot
    /// distinguish the defect from its repair is the cry-wolf shape
    /// `check-privacy.sh:120` records ~40 false positives from.
    ///
    /// What actually changed in #862 is which quantity is on the left:
    ///
    /// - **before**: `whole` was `Instant::now()` before
    ///   `classify_repo_streaming` and `.elapsed()` after it -- total
    ///   runtime, which a loaded CI runner inflates without the code
    ///   changing.
    /// - **after**: `closest` is `arrivals.windows(2).map(|w| w[1] - w[0])
    ///   .min()` -- the gap between two OBSERVATIONS made during the run.
    ///   Two reports cannot land closer together than the work producing
    ///   them unless that work overlapped, whatever the machine's speed.
    ///
    /// `solo` is a stopwatch too, and it stays: it is the right-hand side,
    /// the yardstick measured moments earlier on the same machine, so a
    /// slow runner moves both sides of the comparison equally. That is
    /// precisely the property the old form lacked, and it is why the check
    /// below is about the MULTIPLIED operand rather than about either
    /// operand appearing anywhere in the expression.
    ///
    /// # What it cannot see
    ///
    /// - **A test that makes the promise without the words.** The trigger
    ///   is three phrases, chosen because they are the ones this codebase
    ///   actually writes rather than an attempt to understand prose. A doc
    ///   promising overlap in other words is outside this, and #869's guard
    ///   3 -- a general prohibition-vs-body check -- is the stretch goal
    ///   that would cover it. It is deliberately NOT implemented here: #869
    ///   recommends evaluating it separately because it is likely noisy,
    ///   and this repository has already paid for one guard that cried
    ///   wolf.
    /// - **The three phrases do not all mean "disclaims".** Six tests match
    ///   today and only two are disclaimers; `health/footprint.rs` and
    ///   `health/collect.rs` write "wall-clock" to ADMIT a budget they
    ///   assert on deliberately and gate for that reason (#853). The scan
    ///   therefore cannot use the trigger alone to decide anything -- it
    ///   selects a population, and the stopwatch-multiple rule below is
    ///   what separates the defect from the four tests that are correct.
    ///   A guard keyed on "matched the phrase and compares durations" would
    ///   report both gated measurements as defects on its first run.
    /// - **A wall-clock assertion in a test that promises nothing.**
    ///   `src-mobile`'s connect-timeout tests assert on elapsed time on
    ///   purpose and say so. This guard is a consistency check between a
    ///   test's prose and its body, not a ban on timing assertions -- the
    ///   defect class #869 collects is the contradiction, not the timing.
    /// - **A stopwatch laundered through a helper.** `let t = start();` and
    ///   `let d = stop(t);` would not match the shape. Nothing in the tree
    ///   does this, and the `Instant::now()` / `.elapsed()` pair is the
    ///   only spelling in all three crates.
    #[test]
    fn no_test_asserts_wall_clock_under_a_doc_that_disclaims_it() {
        /// The phrases that make a test's doc a PROMISE about what it
        /// asserts, rather than prose that happens to mention time.
        ///
        /// All three are drawn from the two sentences already in the tree,
        /// not invented: `scan.rs:6570` and `:6988` both read "Asserts
        /// overlap rather than wall-clock time: a timing threshold on CI
        /// hardware is a flake generator." A test that writes one of these
        /// has told the next reader it carries no timing threshold, and
        /// that is the claim being held to.
        const DISCLAIMS: &[&str] = &["wall-clock", "timing threshold", "flake generator"];

        let mut checked = 0usize;
        let mut contradicted = Vec::new();
        for t in all_test_fns() {
            // The guard's own prose quotes all three phrases and the
            // defective assertion, so this file is skipped by path. Every
            // scan here does the same where it must name what it forbids.
            if t.where_.contains("invariants.rs") {
                continue;
            }
            if !DISCLAIMS.iter().any(|p| t.doc.contains(p)) {
                continue;
            }
            checked += 1;
            // Comments dropped first. The fixed test explains the old
            // defect by QUOTING `whole * 2 < serial_floor` in a comment
            // directly above the new assertion, which is the exact shape
            // #869 warns about: one v5.14.0 invariant accepted a doc
            // comment explaining a fix in place of the fix. Reading the
            // comments here would make the repaired test fail and the
            // sabotaged one fail identically -- the guard would be blind
            // in the one way that matters.
            let code: Vec<&str> = t.body.lines().filter(|l| !is_comment(l)).collect();

            // Every local binding that is a STOPWATCH: bound from
            // `Instant::now()` and read back later in the same body through
            // `NAME.elapsed()`. Both `solo` and `whole` match, and so would
            // any future name -- nothing here is keyed to the two the
            // defect happened to use.
            //
            // No minimum gap between the two lines is required, and the
            // honest reason is that it would not buy anything: `rustfmt`
            // keeps them on separate lines regardless, and a stopwatch
            // started and read with nothing in between measures zero and
            // cannot be the left side of a threshold anybody wrote on
            // purpose. Demanding a gap would add a number to tune and a way
            // for the scan to miss a real one.
            //
            // What makes this a stopwatch AROUND THE WORK rather than
            // merely a duration is the pairing itself: the value did not
            // come from an observation made during a run, it came from
            // timing a span of this test's own control flow. That is the
            // distinction invariant 8 rests on -- see its doc.
            let mut stopwatches: Vec<String> = Vec::new();
            for (i, line) in code.iter().enumerate() {
                let Some(rest) = line.trim_start().strip_prefix("let ") else {
                    continue;
                };
                if !line.contains("Instant::now()") {
                    continue;
                }
                let name = rest
                    .split([' ', ':', '='])
                    .next()
                    .unwrap_or_default()
                    .trim_start_matches("mut ")
                    .trim()
                    .to_string();
                if name.is_empty() {
                    continue;
                }
                // Read back later in the same body, through `.elapsed()`.
                if code[i + 1..]
                    .iter()
                    .any(|l| l.contains(&format!("{name}.elapsed()")))
                {
                    stopwatches.push(name);
                }
            }

            // Whether the body ASSERTS at all. A multiple computed for a
            // `println!` in an `#[ignore]`d benchmark is a measurement
            // being reported, not a threshold being enforced, and
            // `worktrees/scan.rs`' `mod live` is full of exactly that --
            // five `Instant`/`elapsed` pairs feeding print statements with
            // no timing assertion anywhere. Reporting those would be the
            // cry-wolf failure, so an assertion is required before a
            // multiple means anything.
            let asserts: String = code
                .iter()
                .filter(|l| l.contains("assert"))
                .copied()
                .collect::<Vec<_>>()
                .join("\n");
            // The multiple is searched for over the WHOLE body rather than
            // over the assertion lines, because `rustfmt` puts the operand
            // on its own line: the real defect reads
            //
            //     assert!(
            //         whole * 2 < serial_floor,
            //
            // so a line containing `assert` and a line containing the
            // multiple are never the same line. Matching within the
            // assertion lines alone finds nothing, which is how this guard
            // would have passed over #861 while looking correct.
            let body_code = code.join("\n");
            for name in &stopwatches {
                // `NAME * <anything>`, rather than a list of multipliers.
                //
                // Enumerating them was the first version and it is the
                // list-based blind spot this module's header is about:
                // `whole * 2` was covered and `solo * count as u32` -- the
                // OTHER multiplied stopwatch in the same defect -- was not,
                // so the first run of the sabotage reported one of the two.
                // A scaled stopwatch is a threshold whatever the scale is
                // spelled as.
                //
                // `Duration` implements `Mul<u32>` and not the reverse, so
                // `NAME * x` is the only spelling that compiles; the mirror
                // form does not need matching.
                let multiple = body_code.contains(&format!("{name} * "));
                if multiple && !asserts.is_empty() {
                    contradicted.push(format!(
                        "{}::{} -- `{name}` is a stopwatch around the work and the body \
                         asserts on a multiple of it",
                        t.where_, t.name
                    ));
                }
            }
        }

        // Guards the guard, the way the other seven do. MEASURED at 6
        // today, and the identities matter more than the number because
        // two of the six are the reason this check is about a MULTIPLE and
        // not about any duration comparison:
        //
        // - `scan.rs::worktrees_are_classified_concurrently` -- #861's
        //   test, now correct.
        // - `scan.rs::paths_are_walked_concurrently` -- the model its doc
        //   cites; asserts `peak > 1` and carries no duration at all.
        // - `health/footprint.rs::a_sample_is_cheap_enough_for_a_timer` and
        //   `health/collect.rs::reading_the_gpu_is_cheap_enough_for_the_sampler`
        //   -- these say "wall-clock" to ADMIT one, not to disclaim it:
        //   both assert `elapsed < <constant>` deliberately and are gated
        //   behind `#[ignore]` plus an env var for precisely that reason
        //   (#853). They are in scope of the scan and must not be reported,
        //   which a rule phrased as "no duration comparison" would get
        //   wrong in both cases.
        // - `packages/tools.rs::a_missing_tool_is_not_looked_up_twice` --
        //   a test that WAS a wall-clock proxy and now asserts on the cache
        //   instead; its doc explains the fix, and it has no `Instant` left.
        // - `github/stats/board.rs::a_board_load_is_bounded_once_around_the_whole_thing`
        //   -- a source scan about where a timeout sits; no clock.
        //
        // A scan finding fewer has stopped reading doc comments, which
        // would make the assertion below vacuously true forever -- the
        // failure mode #869 names. This threshold found a real one: the
        // phrases are wrapped by `rustfmt`'s comment width, so a
        // newline-joined doc never matched "timing threshold". See
        // [`test_fns`].
        assert!(
            checked >= 6,
            "only {checked} test(s) found whose doc disclaims or admits a timing \
             threshold; the scan is broken, not the tests. There are six -- two in \
             `worktrees/scan.rs`, two gated live measurements in `health/`, and one \
             each in `packages/tools.rs` and `github/stats/board.rs`."
        );
        assert!(
            contradicted.is_empty(),
            "these tests promise in prose that they assert overlap rather than \
             wall-clock time, and then assert on wall-clock time:\n  {}\n\n\
             A stopwatch around the work measures the MACHINE as much as the code, so \
             the threshold fails on a loaded CI runner while the property holds. \
             `worktrees_are_classified_concurrently` asserted `whole * 2 < \
             serial_floor` under exactly this doc comment: two CI runs lost in the #835 \
             batch, then a failure on `main` that blocked the v5.14.0 tag -- one of them \
             having MEASURED 1.8x overlap, so concurrency was working and the test \
             rejected it anyway (#861).\n\n\
             Assert the overlap itself. `sizing::paths_are_walked_concurrently` counts \
             simultaneously-executing workers and asserts `peak > 1`, which is true at \
             any machine speed. Where the callback is serialised and a count cannot \
             work, compare OBSERVATIONS made during the run -- \
             `worktrees_are_classified_concurrently` now takes the gap between the two \
             closest report arrivals against a solo cost measured moments earlier on \
             the same machine, so a slow runner moves both sides equally. Do not widen \
             the threshold and do not add a retry: a widened wall-clock bound is still \
             a wall-clock bound, and #811's retry is the lesson on the other (#869).",
            contradicted.join("\n  ")
        );
    }
    /// Liveness never reads the failure and denial events (#1062).
    ///
    /// `install.rs` has recorded since #910 that `StopFailure` "does not
    /// fire on SIGKILL, so it adds error context rather than liveness",
    /// and #1062 installs the event while carrying that constraint
    /// forward. The defect it forbids is specific and tempting: a turn
    /// that died of a rate limit looks like evidence a session is over,
    /// and it is not -- the session is very much still running, and a
    /// liveness that consulted this would report every rate-limited
    /// session as dead.
    ///
    /// The separation is structural: these events live in `claude_hook_event`
    /// and liveness reads `claude_run`. This guard is what stops a later
    /// well-meaning join from erasing that, because nothing about
    /// `liveness.rs` in isolation says which table it may not touch.
    ///
    /// # Scoped to the FILE, not to a function
    ///
    /// The `guard` skill's third recorded mistake is scoping too coarsely,
    /// and this looks like a case for scoping to `derive`. It is not: the
    /// hazard is not one function reading the table, it is the DEPENDENCY
    /// existing at all -- a private helper, a new `runs_with_failures`
    /// query, or a `use super::events` at the top of the file are each the
    /// same defect arriving by another route, and a function-scoped guard
    /// would see none of them. The file is the unit that owns the
    /// constraint.
    ///
    /// PROVEN BY SABOTAGE, both directions, and the second one FOUND A
    /// DEFECT IN THIS GUARD:
    ///   - adding `let _ = "SELECT 1 FROM claude_hook_event";` to
    ///     `liveness::derive` fails this, naming the file and the rule.
    ///   - adding a module-doc paragraph to `liveness.rs` explaining why
    ///     it must never read `claude_hook_event` ALSO failed it, at first. The
    ///     guard had been written assuming `production` strips comments;
    ///     it does not, it strips `#[cfg(test)]` blocks. That is exactly
    ///     #874's recorded mistake -- a guard matching its pattern inside
    ///     a doc comment -- and it would have made this file undocumentable
    ///     on its own most important constraint. Fixed by filtering
    ///     `is_comment` lines here, after which the same prose passes and
    ///     the code sabotage still fails.
    ///   - `sessions.rs` legitimately reads BOTH tables (it assembles the
    ///     detail pane) and is not flagged, because the guard names
    ///     `liveness.rs` alone rather than sweeping the module.
    #[test]
    fn liveness_never_reads_the_failure_events() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let path = manifest.join("src/claude/liveness.rs");
        let src = std::fs::read_to_string(&path).expect("read claude/liveness.rs");

        // Comments stripped, and `production` does NOT do it -- it removes
        // `#[cfg(test)]` blocks only. That distinction is #874's recorded
        // mistake and it was caught here by sabotage rather than by
        // foresight: an earlier version of this guard claimed `production`
        // stripped comments, and adding a module-doc paragraph to
        // liveness.rs explaining why it must not read `claude_hook_event` made
        // the guard fail on the documentation of the rule it enforces.
        //
        // This codebase documents rules directly above the code they
        // govern, so these needles appear in prose far more often than in
        // a call. `is_comment` covers `//`, `///` and `//!` alike.
        //
        // CRLF is normalised first: on a Windows checkout every line would
        // otherwise carry a trailing `\r`, which changes nothing for
        // `contains` here but is the house rule for any line-oriented scan
        // and costs nothing to keep.
        let body: String = production(&path, &src.replace("\r\n", "\n"))
            .lines()
            .filter(|l| !is_comment(l))
            .collect::<Vec<_>>()
            .join("\n");

        for needle in [
            "claude_hook_event",
            "events::",
            "StopFailure",
            "PermissionDenied",
        ] {
            assert!(
                !body.contains(needle),
                "claude/liveness.rs mentions `{needle}` in code. #1062 is \
                 explicit that the failure events must not inform whether a \
                 session is running: StopFailure does not fire on SIGKILL, \
                 so a session that hit a rate limit and is still alive \
                 would be reported as dead. Liveness reads `claude_run`; \
                 these events live in `claude_hook_event`, and the two must stay \
                 apart."
            );
        }

        // The negative direction, per the `guard` skill: prove this is not
        // merely passing because the file is empty or because the scan
        // reads nothing.
        //
        // The anchor is `fn derive` and its `runs` parameter, NOT the
        // string `claude_run` -- and that correction was itself found by
        // running this. `liveness.rs` never names the table in code at
        // all: it is handed a `&[Run]` by `sessions.rs`, which owns the
        // SQL. Asserting on the table name would have been asserting on a
        // string that only ever appears in this file's comments, which is
        // the same doc-comment confusion the needles above guard against,
        // one direction over.
        //
        // That indirection is also WHY the constraint holds so cheaply:
        // liveness cannot read a table it is never given a connection to.
        assert!(
            body.contains("fn derive"),
            "liveness.rs no longer defines `derive`, so the needles above \
             are scanning a file that no longer decides liveness -- they \
             would stay silent however the decision was made instead"
        );
        assert!(
            body.contains("runs"),
            "liveness.rs no longer takes the runs it derives from, so this \
             guard is passing for the wrong reason"
        );
    }

    /// Every crash notifier is WIRED, and reads the right count (#979).
    ///
    /// This is `every_registered_command_is_reachable_from_the_desktop`
    /// applied to a notification instead of a command, and it exists for
    /// the same reason that one does: #947's defect was a complete,
    /// correct, well-tested capability that nothing on the desktop
    /// called, and every test passed the whole time. A `notify_*` function
    /// with no caller in the poll loop is that failure exactly -- the
    /// alert would be implemented, classified, preferenced and dead.
    ///
    /// It also pins the count the notifier reads, which is the one thing
    /// a unit test of the notifier itself cannot see. `crash::Recorded`
    /// splits `crashed` (first observations) from `crashed_already_known`
    /// (the same orphans, still on disk), and `crash.rs` records that
    /// without the split an orphan "would appear to have crashed a few
    /// seconds ago, forever". A notifier reading the wrong one fires every
    /// sixty seconds until the file is removed, and nothing about the
    /// notifier in isolation says which it reads.
    ///
    /// Sabotage: delete the `notify_claude_crash` call from the poll loop
    /// in `lib.rs`, or swap `crashed_sessions` for `crashed_already_known`
    /// there, and this names the failure.
    /// Every `background::Task` static, as `(file, NAME, "key")`, from
    /// production code only.
    fn background_task_statics(files: &[(PathBuf, String)]) -> Vec<(String, String, String)> {
        let mut out = Vec::new();
        for (file, src) in files {
            for line in production(file, src).lines().filter(|l| !is_comment(l)) {
                let Some((head, tail)) = line.split_once("Task::new(\"") else {
                    continue;
                };
                let Some(name) = head
                    .split_once("static ")
                    .and_then(|(_, rest)| rest.split_once(':'))
                    .map(|(name, _)| name.trim())
                else {
                    continue;
                };
                let Some((key, _)) = tail.split_once('"') else {
                    continue;
                };
                out.push((
                    file.display().to_string(),
                    name.to_string(),
                    key.to_string(),
                ));
            }
        }
        out
    }

    /// Every background loop's health task is on the page and is written
    /// to by the loop it names (#1937).
    ///
    /// The defect: `snapshot_all` listed three tasks while seven loops
    /// ran, so System Health called background work healthy while PR
    /// polling had stopped. Its doc comment defended a fixed list as "a
    /// lookup table with three entries" long after there were more.
    ///
    /// Derived, not enumerated: the `Task` statics are FOUND, so a new
    /// one is checked without anyone adding it here. Two ways to get it
    /// wrong, and each is a separate assertion:
    ///
    /// - declared and not in `snapshot_all` -- tracked, and never shown;
    /// - declared and never referenced outside `background.rs` -- shown,
    ///   and forever "not started", because nothing records to it.
    ///
    /// What it cannot see: a loop with no `Task` at all. A loop is not a
    /// syntactic thing a scan can find without crying wolf at every
    /// one-shot `spawn`, which is why the list's own unit test pins the
    /// seven loops by name.
    #[test]
    fn every_background_task_is_reported_and_recorded() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let background = canonical(&root.join("background.rs"));
        let files: Vec<(PathBuf, String)> = rust_files(&root)
            .into_iter()
            // By path, never by content: this file's own prose and
            // fixtures name the pattern.
            .filter(|f| !f.ends_with("invariants.rs"))
            .map(|f| {
                let src = std::fs::read_to_string(&f)
                    .expect("read source")
                    .replace("\r\n", "\n");
                (f, src)
            })
            .collect();
        let statics = background_task_statics(&files);
        assert!(
            statics.len() >= 7,
            "found only {} background Task statics ({statics:?}); the scan \
             has stopped seeing them, not the code stopped declaring them",
            statics.len()
        );

        let reported: Vec<String> = crate::background::snapshot_all()
            .into_iter()
            .map(|t| t.task)
            .collect();
        let mut problems = Vec::new();
        for (file, name, key) in &statics {
            if !reported.contains(key) {
                problems.push(format!(
                    "{file}: `{name}` (\"{key}\") is not in `background::snapshot_all`, \
                     so the page can never show it"
                ));
            }
            let used = files.iter().any(|(f, src)| {
                canonical(f) != background
                    && production(f, src)
                        .lines()
                        .filter(|l| !is_comment(l))
                        .any(|l| {
                            l.split(|c: char| !(c.is_alphanumeric() || c == '_'))
                                .any(|word| word == name)
                        })
            });
            if !used {
                problems.push(format!(
                    "{file}: `{name}` (\"{key}\") is never recorded to outside \
                     background.rs -- call `.tick`, `.ok`, `.failed` or `.record_cycle` \
                     on it from the loop it names"
                ));
            }
        }
        assert!(problems.is_empty(), "{}", problems.join("\n"));
    }

    /// The negative direction: prose that names a task, and a static
    /// declared inside a test module, are not declarations.
    #[test]
    fn the_task_scan_ignores_comments_and_test_code() {
        let file = PathBuf::from("fixture.rs");
        let src = "\
/// `pub static DOC: Task = Task::new(\"doc\");` in a comment.
// static LINE: Task = Task::new(\"line\");
pub static REAL: Task = Task::new(\"real\");

#[cfg(test)]
mod tests {
    static FIXTURE: Task = Task::new(\"fixture\");
}
"
        .to_string();
        assert_eq!(
            background_task_statics(&[(file, src)]),
            vec![("fixture.rs".into(), "REAL".into(), "real".into())]
        );
    }

    /// What is wrong with the scheduler's production text, one line per
    /// problem (#2108).
    ///
    /// The schedule decides WHEN Update All runs and nothing else. If it
    /// grew its own pull, a scheduled run would have a different refusal
    /// set from the button's, silently and in the one place nobody is
    /// watching. So it may not name the pull, may not start a process,
    /// and must reach the update through `run_update_all`, the function
    /// the button's command calls.
    fn scheduler_violations(production_text: &str) -> Vec<String> {
        let mut problems = Vec::new();
        for (n, line) in production_text.lines().enumerate() {
            if is_comment(line) {
                continue;
            }
            for banned in [
                "pull_checkout",
                "Command::new",
                "subprocess::background",
                "\"pull\"",
                // A bare log call on a loop that ticks every few minutes is
                // the storm #1966 removed: go through `log_while!`.
                "log::warn!(",
                "log::error!(",
            ] {
                if line.contains(banned) {
                    problems.push(format!(
                        "line {}: `{banned}` -- the scheduler must not pull itself (call \
                         `run_update_all`) or log a recurring warning directly \
                         (use `log_while!`)",
                        n + 1
                    ));
                }
            }
        }
        let calls = production_text
            .lines()
            .filter(|l| !is_comment(l))
            .any(|l| l.contains("run_update_all("));
        if !calls {
            problems.push("never calls `run_update_all(`".to_string());
        }
        // On the one call, not anywhere in the file: `log_cleared!` and the
        // other `log_while!` keys would otherwise satisfy it without the
        // failure line. Whitespace-squashed so rustfmt's layout does not matter.
        let code: String = production_text
            .lines()
            .filter(|l| !is_comment(l))
            .flat_map(|l| l.split_whitespace())
            .collect();
        let dedups_failures = code.split("log_while!(").skip(1).any(|rest| {
            rest.split_once(',')
                .is_some_and(|(_, tail)| tail.starts_with("FAILED_KEY,"))
        });
        if !dedups_failures {
            problems.push(
                "does not log a failed run through `log_while!(.., FAILED_KEY, ..)`".to_string(),
            );
        }
        problems
    }

    #[test]
    fn the_scheduler_reuses_the_buttons_update_and_has_no_pull_of_its_own() {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/repos/schedule.rs");
        let src = std::fs::read_to_string(&file)
            .expect("read repos/schedule.rs")
            .replace("\r\n", "\n");
        let problems = scheduler_violations(&production(&file, &src));
        assert!(
            problems.is_empty(),
            "src/repos/schedule.rs: {}",
            problems.join("; ")
        );
    }

    #[test]
    fn the_scheduler_scan_flags_each_bypass_and_nothing_safe() {
        // Each fixture is otherwise safe, so it carries the one thing the
        // scan requires besides the call.
        let log = "fn note() { log_while!(warn, FAILED_KEY, \"x\"); }\n";
        let call = "fn call() { run_update_all(a); }\n";
        let with = |extra: &str| format!("{call}{log}{extra}\n");
        let count = |text: String| scheduler_violations(&text).len();

        assert_eq!(
            count(with("fn go() { crate::worktrees::pull_checkout(p); }")),
            1
        );
        assert_eq!(count(with("fn go() { Command::new(\"git\"); }")), 1);
        assert_eq!(
            count(with("fn go() { crate::subprocess::background(\"git\"); }")),
            1
        );
        assert_eq!(count(with("fn go() { args([\"pull\"]); }")), 1);
        assert_eq!(count(with("fn go() { log::warn!(\"storm\"); }")), 1);
        assert_eq!(
            count(format!("{log}fn go() {{}}\n")),
            1,
            "never calls the update"
        );
        assert_eq!(
            count(format!("{call}fn go() {{}}\n")),
            1,
            "no deduplicated failure log"
        );
        assert_eq!(
            count(format!("{call}fn go() {{ log::warn!(\"x\"); }}\n")),
            2,
            "a bare log call is both a storm and not the dedup call"
        );

        // `FAILED_KEY` only on the recovery line, with another key deduplicated:
        // the failure itself is no longer logged through `log_while!`.
        let elsewhere = format!(
            "{call}fn n() {{ log_while!(warn, \"other\", \"x\"); }}\n\
             fn c() {{ log_cleared!(FAILED_KEY, \"ok\"); }}\nfn r() {{ log::info!(\"per run\"); }}\n"
        );
        assert_eq!(
            count(elsewhere),
            1,
            "FAILED_KEY must be on the log_while! call"
        );
        let spread =
            format!("{call}fn n() {{ log_while!(\n    warn,\n    FAILED_KEY,\n    \"x\"\n); }}\n");
        assert!(
            scheduler_violations(&spread).is_empty(),
            "rustfmt layout is fine"
        );

        let safe = with("// pull_checkout, Command::new and log::warn!( in prose are mentions");
        assert!(scheduler_violations(&safe).is_empty());
        assert!(
            scheduler_violations(&with("fn go() { log::info!(\"one per run\"); }")).is_empty(),
            "an info line is not a warning storm"
        );
    }

    /// What is wrong with one source file's use of time (#2108).
    ///
    /// Stored and wire instants are compared as text, so one module
    /// (`clock.rs`) owns their byte format. Two ways around it are scanned
    /// for: naming the time library `clock.rs` replaced, and a serialized
    /// struct holding a bare `Timestamp`, which jiff's own serde writes in a
    /// different, text-incomparable form (it trims `.120` to `.12` and
    /// prints `Z` where stored rows end `+00:00`).
    fn time_violations(text: &str) -> Vec<String> {
        let mut problems = Vec::new();
        let lines: Vec<&str> = text.lines().collect();
        for (n, line) in lines.iter().enumerate() {
            if is_comment(line) {
                continue;
            }
            if let Some(banned) = ["chrono::", "use chrono", "extern crate chrono"]
                .into_iter()
                .find(|b| line.contains(b))
            {
                problems.push(format!(
                    "line {}: `{banned}` -- chrono is gone (RUSTSEC-2026-0543); use `clock`",
                    n + 1
                ));
            }
        }
        problems.extend(serialized_time_violations(&lines));
        problems
    }

    /// The jiff types whose own serde writes a form SQLite cannot compare as
    /// text (or a different one than stored rows hold).
    const TIME_TYPES: [&str; 6] = [
        "Timestamp",
        "ZonedDateTime",
        "DateTime",
        "SignedDuration",
        "Span",
        "civil::Date",
    ];

    fn mentions_word(line: &str, word: &str) -> bool {
        let is_ident = |c: char| c.is_alphanumeric() || c == '_';
        line.match_indices(word).any(|(at, _)| {
            let before = line[..at].chars().next_back();
            let after = line[at + word.len()..].chars().next();
            !before.is_some_and(is_ident) && !after.is_some_and(is_ident)
        })
    }

    /// Every field of a `Serialize`/`Deserialize` struct or enum (named,
    /// tuple or variant; any container: `Option`, `Vec`, maps, tuples) that
    /// mentions a jiff time type must carry exactly the clock module's serde
    /// adapter (`_opt` for an `Option`), or be skipped. Anything else
    /// serializes through jiff's own form.
    fn serialized_time_violations(lines: &[&str]) -> Vec<String> {
        let mut problems = Vec::new();
        let mut attrs = String::new();
        let mut i = 0;
        while i < lines.len() {
            let t = lines[i].trim();
            if t.starts_with("#[") {
                // A whole attribute, which may span lines.
                let mut depth = 0i32;
                while i < lines.len() {
                    attrs.push_str(lines[i].trim());
                    attrs.push(' ');
                    depth +=
                        lines[i].matches('[').count() as i32 - lines[i].matches(']').count() as i32;
                    i += 1;
                    if depth <= 0 {
                        break;
                    }
                }
                continue;
            }
            if t.is_empty() || is_comment(lines[i]) {
                i += 1;
                continue;
            }
            let item =
                (mentions_word(t, "struct") || mentions_word(t, "enum")) && !t.starts_with("let ");
            let serialized = attrs.contains("derive(")
                && (attrs.contains("Serialize") || attrs.contains("Deserialize"));
            if !(item && serialized) {
                attrs.clear();
                i += 1;
                continue;
            }
            // The item: to its closing brace, or to the `;` of a tuple struct.
            let start = i;
            let (mut depth, mut opened) = (0i32, false);
            let mut end = i;
            for (k, line) in lines.iter().enumerate().skip(i) {
                if is_comment(line) {
                    continue;
                }
                for c in line.chars() {
                    match c {
                        '{' | '(' => {
                            depth += 1;
                            opened = true;
                        }
                        '}' | ')' => depth -= 1,
                        _ => {}
                    }
                }
                end = k;
                if (opened && depth <= 0) || (!opened && line.contains(';')) {
                    break;
                }
            }
            let mut field_attrs = String::new();
            for (k, raw) in lines.iter().enumerate().take(end + 1).skip(start) {
                let line = raw.trim();
                if line.starts_with("#[") {
                    field_attrs.push_str(line);
                    field_attrs.push(' ');
                    continue;
                }
                if line.is_empty() || is_comment(raw) {
                    continue;
                }
                // The item's own line is inspected too: a tuple struct's
                // fields are on it.
                let code = if k == start {
                    line.split_once(['{', '(']).map_or("", |(_, rest)| rest)
                } else {
                    line
                };
                if TIME_TYPES.iter().any(|ty| mentions_word(code, ty)) {
                    let option = code.contains("Option<");
                    let wanted = if option {
                        "with = \"crate::clock::serde_utc_opt\""
                    } else {
                        "with = \"crate::clock::serde_utc\""
                    };
                    let skipped = ["(skip)", "(skip,", ", skip)", ", skip,"]
                        .iter()
                        .any(|s| field_attrs.contains(s));
                    if !field_attrs.contains(wanted) && !skipped {
                        problems.push(format!(
                            "line {}: a serialized jiff time type without `#[serde({wanted})]` \
                             (jiff's own serde writes a different form)",
                            k + 1
                        ));
                    }
                }
                field_attrs.clear();
            }
            attrs.clear();
            i = end + 1;
        }
        problems
    }

    #[test]
    fn no_source_names_the_replaced_time_library_or_serializes_a_bare_timestamp() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut dirs = vec![manifest.join("src")];
        let mobile = manifest.join("../src-mobile/src");
        if mobile.is_dir() {
            dirs.push(mobile);
        }
        let mut problems = Vec::new();
        for dir in dirs {
            for file in rust_files(&dir) {
                if file == manifest.join("src/invariants.rs") {
                    continue;
                }
                let src = std::fs::read_to_string(&file)
                    .unwrap_or_default()
                    .replace("\r\n", "\n");
                for p in time_violations(&src) {
                    problems.push(format!("{}: {p}", file.display()));
                }
            }
        }
        for manifest_file in ["Cargo.toml", "../src-mobile/Cargo.toml"] {
            let text = std::fs::read_to_string(manifest.join(manifest_file)).unwrap_or_default();
            if text.lines().any(|l| l.trim_start().starts_with("chrono")) {
                problems.push(format!("{manifest_file}: depends on chrono"));
            }
        }
        assert!(problems.is_empty(), "{}", problems.join("\n"));
    }

    #[test]
    fn the_time_scan_flags_each_bypass_and_nothing_safe() {
        let count = |text: &str| time_violations(text).len();
        assert_eq!(count("fn f() { let _ = chrono::Utc::now(); }\n"), 1);
        assert_eq!(count("use chrono::{DateTime, Utc};\n"), 1);
        assert_eq!(
            count("#[derive(Serialize)]\nstruct S {\n    at: Timestamp,\n}\n"),
            1
        );
        assert_eq!(
            count(
                "#[derive(Debug, Deserialize)]\npub struct S {\n    pub at: Option<Timestamp>,\n}\n"
            ),
            1
        );
        // Fine: adapted, or not serialized at all, or only prose.
        assert_eq!(
            count(
                "#[derive(Serialize)]\nstruct S {\n    #[serde(with = \"crate::clock::serde_utc\")]\n    at: Timestamp,\n}\n"
            ),
            0
        );
        assert_eq!(
            count("#[derive(Debug, Clone)]\nstruct S {\n    at: Timestamp,\n}\n"),
            0
        );
        assert_eq!(count("// chrono::Utc was replaced\n"), 0);
        // Every other shape a serialized time can take is flagged too.
        let flagged = |body: &str| count(body) == 1;
        assert!(flagged(
            "#[derive(Serialize)]\nstruct S {\n    at: Vec<Timestamp>,\n}\n"
        ));
        assert!(flagged(
            "#[derive(Serialize)]\nstruct S {\n    at: HashMap<String, Timestamp>,\n}\n"
        ));
        assert!(flagged(
            "#[derive(Serialize)]\nstruct S {\n    at: BTreeMap<Timestamp, u8>,\n}\n"
        ));
        assert!(flagged(
            "#[derive(Serialize)]\nstruct S {\n    at: Option<Vec<Timestamp>>,\n}\n"
        ));
        assert!(flagged(
            "#[derive(Serialize)]\nstruct S {\n    at: (String, Timestamp),\n}\n"
        ));
        assert!(flagged(
            "#[derive(Deserialize)]\nenum E {\n    A,\n    B { at: Timestamp },\n}\n"
        ));
        assert!(flagged(
            "#[derive(Serialize)]\nenum E {\n    B(Timestamp),\n}\n"
        ));
        assert!(flagged("#[derive(Serialize)]\nstruct S(Timestamp);\n"));
        assert!(flagged(
            "#[derive(\n    Debug,\n    Serialize,\n)]\nstruct S {\n    at: Timestamp,\n}\n"
        ));
        assert!(flagged(
            "#[derive(Serialize)]\nstruct S\n{\n    at: Timestamp,\n}\n"
        ));
        assert!(flagged(
            "#[derive(Serialize)]\nstruct S {\n    at: ZonedDateTime,\n}\n"
        ));
        assert!(flagged(
            "#[derive(Serialize)]\nstruct S {\n    at: jiff::civil::Date,\n}\n"
        ));
        assert!(flagged(
            "#[derive(Serialize)]\nstruct S {\n    wait: SignedDuration,\n}\n"
        ));
        // A `with` that is not the clock module's is no cover, and neither is
        // the plain adapter on an `Option` (it cannot read `null`).
        assert!(flagged(
            "#[derive(Serialize)]\nstruct S {\n    #[serde(with = \"other::ts\")]\n    at: Timestamp,\n}\n"
        ));
        assert!(flagged(
            "#[derive(Serialize)]\nstruct S {\n    #[serde(with = \"crate::clock::serde_utc\")]\n    at: Option<Timestamp>,\n}\n"
        ));
        // Covered or not serialized: clean, in each shape.
        for clean in [
            "#[derive(Serialize)]\nstruct S {\n    #[serde(default, with = \"crate::clock::serde_utc_opt\")]\n    at: Option<Timestamp>,\n}\n",
            "#[derive(Serialize)]\nstruct S {\n    #[serde(skip)]\n    at: Timestamp,\n}\n",
            "#[derive(Serialize)]\nenum E {\n    B {\n        #[serde(with = \"crate::clock::serde_utc\")]\n        at: Timestamp,\n    },\n}\n",
            "#[derive(Serialize)]\nstruct S {\n    // Timestamp is mentioned here only\n    n: u32,\n}\n",
            "#[derive(Serialize)]\nstruct S {\n    name: String,\n    timestamps_seen: u32,\n}\n",
            "#[derive(Debug)]\nstruct S {\n    at: Vec<Timestamp>,\n}\n",
        ] {
            assert_eq!(count(clean), 0, "{clean}");
        }
        // The adapter covers only its own field, not the next one.
        assert_eq!(
            count(
                "#[derive(Serialize)]\nstruct S {\n    #[serde(with = \"crate::clock::serde_utc\")]\n    a: Timestamp,\n    b: Timestamp,\n}\n"
            ),
            1
        );
    }

    #[test]
    fn the_claude_crash_notifier_is_wired_and_reads_first_observations() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let lib = std::fs::read_to_string(manifest.join("src/lib.rs")).expect("read lib.rs");
        let body = production(&manifest.join("src/lib.rs"), &lib);

        assert!(
            body.contains("fn notify_claude_crash"),
            "the notifier itself is gone; if #979 was reverted, remove this \
             guard deliberately rather than leaving it asserting nothing"
        );
        // Called, not merely defined. Counted, because the definition
        // line also matches the name.
        assert!(
            body.matches("notify_claude_crash").count() >= 2,
            "`notify_claude_crash` is defined and never called -- which is \
             #947's defect with a notification in place of a command: the \
             alert is implemented, classified, preferenced and dead"
        );

        // The poll loop's Claude arm, which is where it must be called
        // from: the sweep that produces the signal runs there, on the
        // 60-second timer, and a notifier anywhere else would be reading
        // a sweep somebody else ran.
        //
        // Split on the gate EXPRESSION, not on the bare field name. The
        // field is also named in two comments above the arm, and
        // `production()` strips test modules rather than comments -- so a
        // bare-name split lands on prose and this guard reported a
        // correctly-wired notifier as missing. Found by running it.
        let arm = body
            .split_once("if commands::read_ui_prefs(&app_handle).claude_integrations_enabled {")
            .map(|(_, rest)| rest)
            .expect(
                "locate the Claude arm of the poll loop by its gate expression; \
                 if that line was reworded, update this split rather than \
                 deleting the guard",
            );
        let arm = &arm[..arm.len().min(3_000)];
        // CODE only. The arm's own comments name `crashed_already_known`
        // to explain why it is not read, and a scan that could not tell
        // code from prose would report the explanation as the defect --
        // which it did, on the first run of this guard. A guard that
        // cannot distinguish the two is a guard that fails on being
        // documented.
        let code: String = arm
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        let arm = code.as_str();
        assert!(
            arm.contains("notify_claude_crash"),
            "the crash notifier must be called from the poll loop's Claude \
             arm, inside the `claude_integrations_enabled` gate -- a user \
             who turned the feature off must not be interrupted by it"
        );
        assert!(
            arm.contains("crashed_sessions"),
            "the notifier must read `crashed_sessions`, which is built on \
             the same arm that increments `crashed` -- the FIRST-observation \
             count"
        );
        assert!(
            !arm.contains("crashed_already_known"),
            "the notifier must not read `crashed_already_known`: an orphan \
             left on disk is re-swept every minute, so that count would \
             announce the same dead session forever (`crash.rs`'s COALESCE \
             is what makes the split true)"
        );
        assert!(
            arm.contains("claude_crashed"),
            "the notification must be gated on its own preference as well \
             as on the feature switch, or turning it off does nothing"
        );
    }

    /// The Jira drift notifier (#2043) is called, gated, and announces
    /// FIRST observations only -- the same shape as the crash notifier
    /// above, for the same defects: an alert that is implemented and
    /// never called, or one that announces a standing state on every pass.
    #[test]
    fn the_jira_drift_notifier_is_wired_and_reads_first_observations() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let code = |rel: &str| -> String {
            let path = manifest.join(rel);
            let src = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("read {rel}: {e}"))
                .replace("\r\n", "\n");
            production(&path, &src)
                .lines()
                .map(str::trim)
                .filter(|l| !l.starts_with("//"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        // The body of `fn name` up to the next top-level `fn`.
        let body = |src: &str, name: &str, rel: &str| -> String {
            let start = src
                .find(&format!("fn {name}("))
                .unwrap_or_else(|| panic!("{rel}: `fn {name}` is gone; if #2043 was reverted, remove this guard deliberately"));
            let rest = &src[start + 1..];
            // The NEAREST next item, whichever way it is declared.
            let end = [
                "\nfn ",
                "\npub fn ",
                "\nasync fn ",
                "\npub async fn ",
                "\npub(crate) fn ",
            ]
            .iter()
            .filter_map(|p| rest.find(p))
            .min()
            .unwrap_or(rest.len());
            rest[..end].to_string()
        };

        let refresh = code("src/jira/refresh.rs");
        let spawn = body(&refresh, "spawn", "src/jira/refresh.rs");
        let gate = spawn
            .split_once("if on {")
            .map(|(_, r)| r)
            .unwrap_or_else(|| {
                panic!(
                    "src/jira/refresh.rs: `spawn` must call the drift notifier inside \
                 `if on {{` -- Jira switched off must not notify"
                )
            });
        assert!(
            gate[..gate.len().min(200)].contains("drift_notices("),
            "src/jira/refresh.rs: `drift_notices` is not called from the refresh \
             loop's `if on {{` arm: the notifier is implemented and dead"
        );
        let notices = body(&refresh, "drift_notices", "src/jira/refresh.rs");
        for (needle, why) in [
            (
                "notify_breakage(",
                "it must send through `poll::notify_breakage`",
            ),
            (
                "NoticeKind::JiraNotStarted",
                "it must be gated on its own preference",
            ),
            (
                "alerts::sweep(",
                "it must announce what `alerts::sweep` returns",
            ),
            (
                "if !read",
                "a pass that did not read Jira must observe nothing",
            ),
        ] {
            assert!(
                notices.contains(needle),
                "src/jira/refresh.rs `drift_notices`: {why} (`{needle}` not found)"
            );
        }
        for raw in ["open_facts(", "merged_facts("] {
            assert!(
                !notices.contains(raw),
                "src/jira/refresh.rs `drift_notices` calls `{raw}` directly: that is \
                 what is TRUE, not what is NEW, and would announce it every pass"
            );
        }

        let alerts = code("src/jira/alerts.rs");
        let sweep = body(&alerts, "sweep", "src/jira/alerts.rs");
        assert!(
            sweep.contains("Ok(observer.first_observations("),
            "src/jira/alerts.rs `sweep` must return `observer.first_observations(..)`, \
             the pairs first seen true -- not every fact it found"
        );
    }

    /// Every registered command is REACHABLE from the desktop (#947).
    ///
    /// `claude_poll_live` shipped in #927 registered in `generate_handler!`,
    /// classified in the remote surface, wired into the phone's dispatch
    /// arm, and covered by ten passing tests -- with no caller on the
    /// machine that needs it. So the hook it exists to consume wrote a
    /// file nothing read, `claude_run` stayed empty in production, and
    /// every one of those tests passed the whole time.
    ///
    /// Nothing could have caught it. The tests call the functions
    /// directly, and the remote dispatch arm makes the command genuinely
    /// reachable -- just not from the desktop. This is the module's own
    /// thesis in miniature: a property about the set of call sites, which
    /// no behavioural test at one call site can express.
    ///
    /// A command is reachable if EITHER:
    ///   - `src/api/tauri.ts` names it, so the frontend can invoke it, or
    ///   - some production Rust outside `commands.rs` calls it, which is
    ///     how a background timer reaches one.
    ///
    /// Being in the remote dispatch arm is deliberately NOT enough: that
    /// is the phone asking the desktop, and a desktop-only capability
    /// reachable only from a paired phone is exactly the defect.
    #[test]
    fn every_registered_command_is_reachable_from_the_desktop() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let lib = std::fs::read_to_string(manifest.join("src/lib.rs")).expect("read lib.rs");

        // The handler list, discovered rather than enumerated: every
        // `commands::name,` line inside `generate_handler!`.
        // Scoped to the `generate_handler!` block, not the whole file:
        // the poll loop also writes `commands::read_ui_prefs(..)`, which
        // is a CALL rather than a registration, and a whole-file scan
        // reports it as an unreachable command. The macro invocation is
        // the only place a registration can appear.
        let block = lib
            .split_once("generate_handler!")
            .map(|(_, rest)| rest)
            .and_then(|rest| rest.split_once("])"))
            .map(|(inside, _)| inside)
            .expect("locate the generate_handler! block in lib.rs");
        let names: Vec<String> = block
            .lines()
            .filter_map(|l| l.trim().strip_prefix("commands::"))
            .filter_map(|l| l.strip_suffix(','))
            .map(str::to_owned)
            .collect();
        assert!(
            names.len() > 50,
            "expected to discover the handler list; found {} entries, so the \
             `commands::name,` shape this scan depends on has changed",
            names.len()
        );

        let ts = std::fs::read_to_string(manifest.join("../src/api/tauri.ts"))
            .expect("read src/api/tauri.ts");

        // Production Rust outside `commands.rs` itself. A command calling
        // a sibling command inside that file is not a desktop entry point.
        let rust: String = rust_files(&manifest.join("src"))
            .into_iter()
            // `remote/surface.rs` is EXCLUDED, and that exclusion is the
            // whole point rather than a convenience: its dispatch arm
            // spells `commands::name(app.clone())` for every remotely
            // reachable command, so counting it would make every
            // `Class::Read` command look called and this guard would
            // pass on the exact defect it exists for. Verified by
            // sabotage: with the file included, removing the Claude live
            // pass's caller still passed.
            //
            // `commands.rs` itself: a command calling a sibling command
            // in the same file is not a desktop entry point.
            .filter(|p| {
                !p.ends_with("commands.rs")
                    && !p.ends_with("invariants.rs")
                    && !p.ends_with("remote/surface.rs")
            })
            .filter_map(|p| {
                std::fs::read_to_string(&p)
                    .ok()
                    .map(|src| production(&p, &src))
            })
            .collect::<Vec<_>>()
            .join("\n");

        // `diag_log` is the one documented exception and says so in
        // `surfaceGuard.test.ts`: it is called through the raw `call()`
        // helper rather than a named wrapper, so `tauri.ts` never spells
        // it. Named here, with its reason, rather than silently skipped.
        const CALLED_THROUGH_RAW_INVOKE: &[&str] = &["diag_log"];

        // A command whose body is a thin wrapper over a shared function
        // is reachable when that FUNCTION is called, not the command.
        // `claude_poll_live` is the case: it and the background timer
        // converge on `claude_live_pass_controlled`, so its ordering rules
        // exist once rather than twice (#947). Requiring the command
        // name here would push a caller into wrapping the async command
        // just to satisfy a guard, which is the wrong shape.
        //
        // Discovered from the source rather than listed: the body of a
        // command's returned call names its delegated function, including
        // a blocking closure that holds an admission permit. Follow the
        // timer's returned-call chain too, without counting setup helpers.
        let commands_src =
            std::fs::read_to_string(manifest.join("src/commands.rs")).expect("read commands.rs");
        let delegates_to = command_tail_delegates(&commands_src);
        let desktop_targets = desktop_delegate_targets(&delegates_to, &rust);
        assert!(desktop_targets.contains("claude_live_pass_controlled"));
        let without_timer = rust.replace("commands::claude_live_pass(", "removed_live_pass(");
        assert!(
            !desktop_delegate_targets(&delegates_to, &without_timer)
                .contains("claude_live_pass_controlled"),
            "removing the actual desktop timer call must remove shared live-pass reachability"
        );

        // EMPTY, and #964 is why.
        //
        // This list held `apply_package_updates` and `open_update_pr`:
        // superseded by #626's `apply_updates_in_background` and never
        // unregistered, so they stayed remotely dispatchable at
        // `Destructive` and `Write` with nothing on the desktop calling
        // them. The entry's own comment said "when #964 lands, these
        // lines come out with it", and the assertion below is what made
        // that more than a note -- an exemption for a command that is no
        // longer registered fails, so the fix could not land half-done.
        //
        // #964 unregistered both and dropped their rows from
        // `remote/surface.rs`, its `dispatch`, and
        // `src-mobile/src/surface.rs`. The helpers they wrapped
        // (`open_update_pr_inner`, `packages::apply::run`) are the live
        // code and stay.
        //
        // Kept as an empty list rather than deleted along with the loop
        // below: the next superseded command wants exactly this
        // structure, and the pair of assertions -- one for unreachable
        // commands, one for exemptions that have stopped being needed --
        // is the mechanism, not the entries.
        const KNOWN_UNREACHABLE: &[&str] = &[];

        let mut unreachable = Vec::new();
        let mut stale_exemptions = Vec::new();
        for name in &names {
            if CALLED_THROUGH_RAW_INVOKE.contains(&name.as_str()) {
                continue;
            }
            if ts.contains(name.as_str()) {
                continue;
            }
            // `commands::name(` from another module, or a re-export used
            // as a path. Either is a real desktop caller.
            if rust.contains(&format!("commands::{name}(")) {
                continue;
            }
            // The delegation case described above.
            if let Some(target) = delegates_to.get(name) {
                if desktop_targets.contains(target)
                    || rust.contains(&format!("commands::{target}("))
                {
                    continue;
                }
            }
            if KNOWN_UNREACHABLE.contains(&name.as_str()) {
                continue;
            }
            unreachable.push(name.clone());
        }

        // The exemption list must not outlive what it excuses. A command
        // named here that HAS become reachable means #964 landed and the
        // entry should go, so this fails rather than quietly passing --
        // the failure mode a hand-written list otherwise has (#844).
        for name in KNOWN_UNREACHABLE {
            let reachable = ts.contains(name) || rust.contains(&format!("commands::{name}("));
            if reachable || !names.iter().any(|n| n == name) {
                stale_exemptions.push((*name).to_string());
            }
        }
        assert!(
            stale_exemptions.is_empty(),
            "KNOWN_UNREACHABLE names {} that no longer needs excusing:\n  {}\n\n\
             It is now called, or no longer registered. Remove it from the list.",
            if stale_exemptions.len() == 1 {
                "a command"
            } else {
                "commands"
            },
            stale_exemptions.join("\n  ")
        );

        assert!(
            unreachable.is_empty(),
            "{} registered command(s) have no desktop caller:\n  {}\n\n\
             A command in `generate_handler!` with no `tauri.ts` wrapper and no \
             production Rust caller can only be invoked by a paired phone. If it is a \
             background pass, call it from the timer in `lib.rs` the way the Claude \
             live pass is (#947). If the frontend should drive it, add the wrapper. If \
             it is superseded, unregister it -- leaving it registered keeps it \
             remotely dispatchable while nothing on the desktop uses it.\n\n\
             `claude_poll_live` shipped in exactly this state and its ten tests all \
             passed while `claude_run` stayed empty in production.",
            unreachable.len(),
            unreachable.join("\n  ")
        );
    }

    /// No test mock anywhere may supply `rateLimit.remaining` (#1048).
    ///
    /// # The defect this is the generalisation of
    ///
    /// `client.rs` already carries this rule, as
    /// `no_mock_here_arms_the_process_wide_budget_race` (#875), and its
    /// doc comment states the hazard exactly: a mock response carrying
    /// `rateLimit.remaining` makes `map_rate_limit` return `Some`, which
    /// calls `budget::note_remaining`, which stores to the PROCESS-WIDE
    /// `OBSERVED_REMAINING`. Async tests structurally cannot take
    /// `observed_test_lock()` -- it returns a `std::sync::MutexGuard` and
    /// clippy's `await_holding_lock` under `-D warnings` refuses to let
    /// one be held across an `.await` -- so such a mock arms a race that
    /// surfaces as a flake in `budget.rs`, in another file entirely.
    ///
    /// That guard scanned ONE file: `include_str!("client.rs")`. #1044
    /// then added async mock-server tests to `board.rs`, whose two fixture
    /// bodies each supplied `"remaining": 4000` -- the precise arming
    /// condition, in the one file the guard could not see.
    ///
    /// It was not hypothetical. It failed `platform (windows-latest)` on
    /// the v5.20.0 tag with
    /// `the_observed_figure_recovers_after_the_window_rolls_over` panicking
    /// at its FIRST assertion ("under the reserve, so refused"), which
    /// reads the figure right after writing 80. The release gate refused
    /// the tag and published nothing. Measured directly, by probing the
    /// static at the end of the board load: `Some(4000)`.
    ///
    /// # Why a tree-wide scan rather than a second copy
    ///
    /// A per-file guard protects the file it names and nothing else, and
    /// the next mock-server test in a third file would re-arm this in
    /// exactly the same way. This walks every Rust file in both crates, so
    /// a new file is covered without anyone remembering to add it -- the
    /// property this module's own header argues for.
    #[test]
    fn no_test_mock_arms_the_process_wide_budget_race() {
        let mut offenders: Vec<String> = Vec::new();
        for (_, root) in crate_roots() {
            for file in rust_files(&root) {
                let Ok(src) = std::fs::read_to_string(&file) else {
                    continue;
                };
                let rel = file
                    .strip_prefix(&root)
                    .unwrap_or(&file)
                    .display()
                    .to_string();
                // This file states the rule in prose and in its own
                // assertion message; a guard that reports itself reports
                // nothing useful. Skipped by PATH, never by comment
                // matching, for the reason #874's sabotage proof found:
                // accepting a comment in place of code is the trap these
                // source-reading guards fall into.
                if rel.contains("invariants.rs") {
                    continue;
                }
                // Line endings normalised before any byte pattern runs:
                // a Windows checkout with `core.autocrlf` has CRLF, and a
                // `\n`-anchored split would find no test module and scan
                // nothing -- a silent pass on the one platform where this
                // defect actually fired.
                let src = src.replace("\r\n", "\n");
                // The TEST module only. A `rateLimit` selection in a real
                // document is the feature working as intended.
                let Some((_, tests)) = src.split_once("\nmod tests {") else {
                    continue;
                };
                let lines: Vec<&str> = tests.lines().collect();
                let _ = &lines;
                // Scoped to the TEST FUNCTION, not the file (#1050).
                //
                // A file-level "does this module contain `#[tokio::test]`"
                // check was the first shape of this guard, and it is too
                // coarse the moment one file holds both kinds: adding an
                // async test to `fetch.rs` made its three SAFE sync mocks --
                // which hold `observed_test_lock` and restore the static --
                // look like offenders. The hazard belongs to the individual
                // test that cannot take the lock, so that is what is asked
                // about.
                for t in test_fns(&format!("src-tauri/{rel}"), &src) {
                    if !t.is_async {
                        continue;
                    }
                    let body: Vec<&str> = t.body.lines().collect();
                    for (n, line) in body.iter().enumerate() {
                        let trimmed = line.trim_start();
                        if trimmed.starts_with("///") || trimmed.starts_with("//") {
                            continue;
                        }
                        // `remaining` is the load-bearing field: it is what
                        // `map_rate_limit` needs to return `Some`. A mock may
                        // carry `cost` or `resetAt` without arming anything.
                        if !(line.contains("remaining") && line.contains(':')) {
                            continue;
                        }
                        let lo = n.saturating_sub(4);
                        if body[lo..(n + 2).min(body.len())]
                            .iter()
                            .any(|l| l.contains("rateLimit"))
                        {
                            offenders.push(format!("{rel}: {}", line.trim()));
                        }
                    }
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "a test mock supplies `rateLimit.remaining`, which writes the \
             process-wide OBSERVED_REMAINING and arms the cross-test race \
             that async tests cannot lock against (#1048, and #875 before \
             it). Drop the field from the mock -- no test needs it -- or \
             adopt an async form of `observed_test_lock` and delete this \
             guard deliberately. Offending lines:\n  {}",
            offenders.join("\n  ")
        );
    }

    /// Every INSTALLED hook event has a row in the record-size table.
    ///
    /// # The rule, and why prose could not carry it
    ///
    /// `hook.rs`'s no-lock concurrency claim rests on each record fitting
    /// one small `write(2)`, and
    /// `hook::tests::every_events_worst_case_record_stays_small` is what
    /// holds the line -- but only for the events it lists. Its own doc
    /// says so out loud: *"if a future event carries BOTH a subagent
    /// identity and a capped message, this test will not have covered it
    /// -- so that event must add its own row to the table below."*
    ///
    /// That is a rule stated in prose, next to a table, asking the next
    /// person to remember. Epic #1060 has six sub-issues each adding an
    /// event, written by different people at different times; the
    /// `guard` skill's whole argument is that this is the shape that
    /// gets missed. So it is checked instead.
    ///
    /// The failure it prevents is not a test failure. An event installed
    /// with no measured worst case can emit a line over 512 bytes, and
    /// the symptom is a TORN LINE in a user's handoff file -- a record
    /// that parses as nothing, in a file nobody looks at, on somebody
    /// else's machine.
    ///
    /// # Derived, not enumerated
    ///
    /// Both sides are read out of the source at runtime: the installed
    /// list from `install.rs`'s `EVENTS`, the measured list from the
    /// case table in `hook.rs`. Neither is restated here, so adding an
    /// event to either file is covered without anyone editing this
    /// guard. `EVENTS` is parsed from the production half only --
    /// `install.rs`'s test module also contains an `EXPANDED` fixture
    /// naming events that are deliberately NOT installed, and a scan
    /// that read both would demand rows for events nothing emits.
    ///
    /// PROVEN BY SABOTAGE, both directions. Adding `"PostCompact"` to
    /// `EVENTS` without a table row fails here naming `PostCompact`;
    /// renaming the `SubagentStart` row out of the table fails naming
    /// `SubagentStart`. With the tree as it stands it is silent, which is
    /// the other half of the proof.
    ///
    /// # It shipped broken once, on Windows only
    ///
    /// Recorded because the lesson is worth more than the fix. The first
    /// version matched rustfmt's literal indentation for a multi-line
    /// row, `(\n                "Name",`. Every sabotage passed, the
    /// negative direction was silent, and the guard was green on macOS --
    /// then `platform (windows-latest)` failed it naming three events
    /// that were plainly in the table, because a CRLF checkout makes
    /// every `\n` a `\r\n` and the pattern matched nothing.
    ///
    /// `src-tauri/CLAUDE.md` states that rule in so many words, and it
    /// was still missed, because sabotaging a guard proves it reacts to
    /// the DEFECT and says nothing about the platform it runs on. The
    /// failure was reproduced locally by converting `hook.rs` to CRLF,
    /// which fails the old matcher with the same three event names and
    /// passes the current one -- so the fix is tested rather than
    /// assumed.
    ///
    /// Hence stripping ALL whitespace rather than normalising `\r\n`:
    /// it removes the line-ending dependency and the dependency on
    /// rustfmt's one-line-versus-four choice at the same time, so a later
    /// `cargo fmt` cannot resurrect this in a new costume.
    #[test]
    fn every_installed_hook_event_has_a_measured_worst_case_record() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let install = std::fs::read_to_string(manifest.join("src/claude/install.rs"))
            .expect("read claude/install.rs");
        let hook = std::fs::read_to_string(manifest.join("src/claude/hook.rs"))
            .expect("read claude/hook.rs");

        // Production only: the test module's `EXPANDED` fixture names
        // events the epic proposes but does not install, and they have no
        // business being required here.
        let installed_src = production(&manifest.join("src/claude/install.rs"), &install);
        let decl = installed_src
            .split_once("pub const EVENTS: &[&str] = &[")
            .map(|(_, rest)| rest)
            .expect(
                "locate `EVENTS` in claude/install.rs; if it was reshaped, \
                 update this guard rather than deleting it",
            );
        let decl = decl
            .split_once("];")
            .map(|(head, _)| head)
            .expect("`EVENTS` has no closing bracket");
        let installed: Vec<String> = decl
            .lines()
            .map(str::trim)
            .filter(|l| !l.starts_with("//"))
            .flat_map(|l| l.split(','))
            .filter_map(|t| {
                let t = t.trim().trim_end_matches(',').trim();
                t.strip_prefix('"')?.strip_suffix('"').map(str::to_owned)
            })
            .collect();
        assert!(
            installed.len() >= 2,
            "parsed {installed:?} out of `EVENTS`, which cannot be right -- \
             the declaration's shape changed and this guard is now reading \
             nothing"
        );

        // The measured set: the `(event, payload)` rows of the size
        // table. Matched on the row shape rather than on a list, so a row
        // added in any order is seen.
        let table = hook
            .split_once("fn every_events_worst_case_record_stays_small()")
            .map(|(_, rest)| rest)
            .expect(
                "locate the record-size table in claude/hook.rs; if it was \
                 renamed, update this guard rather than deleting it",
            );
        let table = &table[..table.len().min(4_000)];

        // WHITESPACE-INSENSITIVE, and that is the fix for a real
        // Windows-only failure rather than tidiness.
        //
        // The first version matched the literal `(\n                "Name",`
        // -- rustfmt's own indentation for a multi-line row. It passed on
        // macOS and failed on windows-latest naming three events, because
        // a CRLF checkout makes every `\n` a `\r\n` and the pattern
        // matched nothing. Exactly the trap `src-tauri/CLAUDE.md` states:
        // "Normalise \r\n before any \n-anchored byte pattern, or it
        // matches nothing on a CRLF checkout and passes silently on
        // Windows only." Here it did not pass silently -- it failed
        // loudly, on the opposite platform -- which is the better of the
        // two outcomes and still a defect.
        //
        // Stripping ALL whitespace removes the dependency on line endings
        // AND on rustfmt's choice of one line versus four, so a row
        // reformatted by a later `cargo fmt` cannot make this guard report
        // a missing measurement that is right there.
        let squashed: String = table.chars().filter(|c| !c.is_whitespace()).collect();

        let missing: Vec<&String> = installed
            .iter()
            .filter(|e| !squashed.contains(&format!("(\"{e}\",")))
            .collect();

        assert!(
            missing.is_empty(),
            "these hook events are INSTALLED but have no row in \
             `every_events_worst_case_record_stays_small`, so nothing \
             measures whether the line they write fits the single-write \
             regime the no-lock append design was measured in. The symptom \
             of getting this wrong is a torn line in a user's handoff file, \
             not a test failure. Add a row carrying the event's real \
             payload fields at their worst case: {missing:?}"
        );
    }

    // ---- Invariant 9: a sync command that blocks the runtime ---------------

    /// No synchronous `#[tauri::command]` shells out or reads a whole
    /// file.
    ///
    /// # What it enforces
    ///
    /// A `#[tauri::command]` that is not `async fn`, and whose body names
    /// a subprocess spawn or a whole-file read, must hand that work to
    /// `spawn_blocking`. A plain `fn` command runs ON the async runtime's
    /// worker and blocks it, so the whole UI freezes -- not just the view
    /// that asked -- and on the remote surface it stalls the phone's HTTP
    /// listener for every other request.
    ///
    /// # What it replaces
    ///
    /// `commands::tests::docker_commands_never_block_the_async_runtime`,
    /// which asserted the same rule -- in the same words, *"a plain `fn`
    /// stalls the runtime and freezes the entire UI"* -- over an allowlist
    /// of FOUR hardcoded names. #1090's finding is that the siblings of
    /// those four were among the offenders: `docker_dangling_volumes` and
    /// `docker_running_containers` shell out and were both plain `fn`,
    /// one name away from a rule that already covered them in spirit.
    ///
    /// The proof that this was live rather than theoretical is an
    /// asymmetry: `remote/surface.rs` wrapped those two in `blocking()`
    /// for the phone, citing #496 as *"this bug in the webview"*, while
    /// the desktop called the same two functions synchronously. One path
    /// knew; the other did not; nothing checked.
    ///
    /// # Why subprocesses and whole-file reads, and NOT SQLite
    ///
    /// This is the part that decides whether the guard survives. A rule
    /// of "reaches the filesystem or SQLite" flags 18 commands here, 15
    /// of which are single-row settings reads -- `get_notify_prefs`,
    /// `get_ui_prefs`, `get_cleanup_prefs`, `get_poll_interval` and their
    /// setters. Those are one indexed lookup against a local database
    /// file, they are what the app does on every window focus, and a
    /// guard demanding `spawn_blocking` around each of them would be
    /// weakened or deleted within a week -- which is the outcome
    /// `check-privacy.sh:120` records ~40 false positives buying.
    ///
    /// So the trigger is the UNBOUNDED work, which is what actually
    /// froze the UI in every incident this rule has a number for:
    ///
    /// - **a subprocess**, because its cost is another program's. #496
    ///   was five seconds of `docker`; `assessed_worktrees` was `git
    ///   rev-parse HEAD` once per worktree over ~295 of them, on a
    ///   five-second refresh cadence.
    /// - **a whole-file read**, because nothing bounds the file.
    ///   `read_claude_md` was `read_to_string` of an arbitrary path,
    ///   dispatched inline on the remote surface.
    ///
    /// `std::fs::metadata` is deliberately NOT in the list.
    /// `claude_reveal_path` stats one path to tell "deleted" from "cannot
    /// tell", which is a single syscall, and flagging it would be the
    /// false positive that costs this guard its credibility for no defect
    /// caught.
    ///
    /// # What it cannot see
    ///
    /// **One hop.** The scan reads the command's OWN body and does not
    /// follow calls. That is a measured choice, not laziness: following
    /// bare names one level -- the technique `fn_bodies` uses for
    /// invariant 7, whose doc already warns it "is not a call graph" --
    /// reports `list_paired_devices` as an offender, because its
    /// `devices::list(&conn)` (a SQL query) matches some other `list` in
    /// the tree that reads a file. Six flags, of which two were real and
    /// four were name collisions. A guard that is right one time in three
    /// does not survive contact with anyone in a hurry, so this checks
    /// what it can check exactly.
    ///
    /// The cost is real and worth stating: a command that moves its
    /// `Command::new` into a private helper passes this. What catches
    /// that is the same thing that caught these -- somebody noticing the
    /// UI freeze -- and the guard at least ensures the direct spelling,
    /// which is what every offender in #1090 actually used, cannot come
    /// back.
    ///
    /// **A command in another crate.** `src-mobile` and the stepup crate
    /// register no `#[tauri::command]`, so walking all three roots costs
    /// nothing and covers them the moment one does.
    ///
    /// # Proven by sabotage, both directions
    ///
    /// **It fires on the real defect.** Reverting `read_claude_md` to a
    /// `pub fn` with its bare `read_to_string` -- the shape it shipped in
    /// -- fails here naming the file, the command and the pattern. Adding
    /// a brand-new `pub fn` command that runs `std::process::Command`
    /// fails the same way, which is the case the four-name allowlist
    /// could not see at all.
    ///
    /// **It stays silent on the trivial one.** With the tree as it
    /// stands, all 15 single-row settings commands -- `get_notify_prefs`,
    /// `get_ui_prefs`, `get_cleanup_prefs`, `get_poll_interval`,
    /// `get_worktree_dirs`, `get_cached`, `get_cached_reviewing`,
    /// `cleanup_log`, five setters, `mark_assessed` and `clear_assessed`
    /// -- pass, and that was checked rather than assumed.
    /// (`get_cached_reviewing` has since been removed as dead, #1940.)
    ///
    /// The two halves were then checked against each other, one command
    /// at a time: giving each of those 15 a real `read_to_string` in its
    /// body makes this fail naming that command, all 15 of 15. So the
    /// silence is about what they DO and not about which file they live
    /// in or what they are called -- which is the failure mode the guard
    /// skill records as "passing for the wrong reason".
    ///
    /// **And it was proven on a CRLF checkout**, which sabotage alone does
    /// not cover: sabotaging a guard shows it reacts to the defect and
    /// says nothing about the platform it runs on. `every_installed_hook_
    /// event_has_a_measured_worst_case_record` records this repository
    /// shipping exactly that -- every sabotage passing, the negative
    /// direction silent, green on macOS, and `platform (windows-latest)`
    /// failing because a CRLF checkout made every `\n` a `\r\n`.
    ///
    /// So it was reproduced rather than assumed: converting `commands.rs`
    /// to CRLF and injecting a sync `Command::new` command fails here
    /// naming it, with no new false positive. The `replace("\r\n", "\n")`
    /// below is what makes that true, and it is tested.
    /// A platform `cfg` block must not `return` with a sibling below it.
    ///
    /// # The shape, and why only one platform sees it
    ///
    /// ```ignore
    /// #[cfg(not(unix))] { return Err(..); }
    /// #[cfg(unix)]      { ...the real thing... }
    /// ```
    ///
    /// On Unix the first block vanishes and this is ordinary code. On
    /// Windows the SECOND vanishes -- and then the `return` is the only
    /// thing left in the function, which is to say its FINAL expression.
    /// `clippy::needless_return` fires, `-D warnings` rejects it, and
    /// the build fails.
    ///
    /// #1219 shipped exactly that and paid a CI round-trip for it. The
    /// error was:
    ///
    /// ```text
    /// error: unneeded `return` statement
    ///     --> src\commands.rs:2629:9
    ///     = note: `-D clippy::needless-return` implied by `-D warnings`
    /// ```
    ///
    /// Note it is NOT `unreachable_code`, which was the first guess and
    /// was wrong: `rustc` alone accepts this shape on both platforms,
    /// and only `clippy` rejects it. Written down because the wrong
    /// diagnosis costs a second round-trip, and because a guard whose
    /// prose names the wrong lint teaches the next reader the wrong
    /// thing. Both halves were reproduced with `clippy-driver` on a
    /// four-line file before this was committed.
    ///
    /// The remedy is the one `health::runaway::nice_of` already used
    /// before this guard existed: gate the WHOLE item, twice. Neither
    /// copy needs a `return` at all, because in each one the value is
    /// already the tail expression -- verified clean the same way.
    ///
    /// # Why this is a guard and not a comment
    ///
    /// It is the class of defect a comment cannot prevent, because the
    /// author is on the platform where the code is correct. Nothing
    /// local can see it -- which is the same argument
    /// `no_sync_command_reaches_a_subprocess_or_a_whole_file` makes
    /// below about CRLF, and the same reason it is written as a scanner.
    ///
    /// SABOTAGE, both directions. Reintroducing #1219's original shape
    /// in `commands.rs` fails here naming
    /// `headstate/commands.rs:2626`; restoring the two gated functions
    /// passes. A `#[cfg(not(unix))]` block with no `return` -- the
    /// single-statement `assert!` in `claude/cli.rs:308` -- is NOT
    /// flagged, which is what keeps this from firing on every platform
    /// gate in the tree.
    #[test]
    fn a_platform_cfg_block_never_returns_with_a_sibling_below_it() {
        let mut checked = 0usize;
        let mut offenders: Vec<String> = Vec::new();
        for (crate_name, root) in crate_roots() {
            for file in rust_files(&root) {
                let Ok(src) = std::fs::read_to_string(&file) else {
                    continue;
                };
                // By PATH, not by comment-matching: this file's own prose
                // spells the offending shape out in full, and the rule
                // the module header states is that a guard skips its own
                // explanation by path (#874).
                if file.ends_with("invariants.rs") {
                    continue;
                }
                let rel = file.strip_prefix(&root).unwrap_or(&file).display();
                // Normalised before any `\n`-anchored split, for the
                // reason the invariant below records: a CRLF checkout
                // otherwise leaves a trailing `\r` and this passes
                // silently on Windows only -- which would be this very
                // guard failing in the way it exists to catch.
                let src = src.replace("\r\n", "\n");
                let lines: Vec<&str> = src.lines().collect();
                for (i, line) in lines.iter().enumerate() {
                    let t = line.trim();
                    // A platform gate opening a BLOCK. An attribute on a
                    // single statement (`#[cfg(..)] assert!(..)`) cannot
                    // strand anything and is deliberately not matched.
                    if !(t.starts_with("#[cfg(") && (t.contains("unix") || t.contains("windows"))) {
                        continue;
                    }
                    let Some(open) = lines.get(i + 1).map(|l| l.trim()) else {
                        continue;
                    };
                    if open != "{" {
                        continue;
                    }
                    checked += 1;
                    let indent = line.len() - line.trim_start().len();
                    let end = item_end(&lines, i + 1, indent);
                    let block: String = lines[i + 1..end]
                        .iter()
                        .filter(|l| !is_comment(l))
                        .copied()
                        .collect::<Vec<_>>()
                        .join("\n");
                    if !block.contains("return ") {
                        continue;
                    }
                    // A `return` is only a problem when something FOLLOWS
                    // the block -- that is what becomes unreachable on
                    // the other platform. A gated block that is the last
                    // thing in its function strands nothing.
                    let follows = lines[end..]
                        .iter()
                        .take_while(|l| {
                            let ind = l.len() - l.trim_start().len();
                            !l.trim().is_empty() && ind >= indent || l.trim().is_empty()
                        })
                        .any(|l| {
                            let ind = l.len() - l.trim_start().len();
                            !l.trim().is_empty() && ind == indent && !is_comment(l)
                        });
                    if follows {
                        offenders.push(format!(
                            "{crate_name}/{rel}:{} -- a `#[cfg]` block that returns, with a \
                             sibling `#[cfg]` below it. On the OTHER platform that sibling \
                             vanishes, the `return` becomes the function's final expression, \
                             and `clippy::needless_return` fails the build under `-D \
                             warnings` -- on that platform only. Gate the whole item twice \
                             instead, as `health::runaway::nice_of` does.",
                            i + 1
                        ));
                    }
                }
            }
        }
        // Guards the guard: a scanner that matched no platform gate at
        // all would pass vacuously while checking nothing.
        assert!(
            checked > 0,
            "no `#[cfg(unix)]`/`#[cfg(windows)]` block was found at all, so this guard \
             checked nothing"
        );
        assert!(offenders.is_empty(), "{}", offenders.join("\n"));
    }

    #[test]
    fn no_sync_command_reaches_a_subprocess_or_a_whole_file() {
        /// The spellings that mean "another program" or "a file of
        /// unknown size".
        ///
        /// Every entry is a shape that appears in this tree, not a
        /// speculative list. `fs::read(` carries its paren so it cannot
        /// match `fs::read_dir` or `fs::read_link` by prefix -- those are
        /// listed separately and on purpose, because a directory listing
        /// over a large tree is the same unbounded shape.
        const UNBOUNDED: &[&str] = &[
            "Command::new",
            "subprocess::background",
            "read_to_string",
            "read_to_end",
            "File::open",
            "fs::read(",
            "fs::read_dir",
            "read_dir(",
        ];

        let mut checked = 0usize;
        let mut offenders: Vec<String> = Vec::new();
        for (crate_name, root) in crate_roots() {
            for file in rust_files(&root) {
                let Ok(src) = std::fs::read_to_string(&file) else {
                    continue;
                };
                // This file's own prose names every pattern above. Skipped
                // BY PATH rather than by comment-matching, which is the
                // rule the module header states and #874 paid for.
                if file.ends_with("invariants.rs") {
                    continue;
                }
                let rel = file.strip_prefix(&root).unwrap_or(&file).display();
                let where_ = format!("{crate_name}/{rel}");
                // Normalised before any `\n`-anchored split: a CRLF
                // checkout makes `lines()` keep a trailing `\r`, and the
                // attribute comparison below would then match nothing and
                // pass silently on Windows only. Invariant 5 records this
                // being OBSERVED rather than feared.
                let src = src.replace("\r\n", "\n");
                let lines: Vec<&str> = src.lines().collect();
                for (i, line) in lines.iter().enumerate() {
                    if line.trim() != "#[tauri::command]" {
                        continue;
                    }
                    // The `fn` line: the next declaration, so an
                    // intervening attribute or doc comment is skipped.
                    // `#[tauri::command]` sits both above and below the
                    // doc comment in this file, which is why the search
                    // runs forward from the attribute rather than
                    // assuming adjacency.
                    let Some(fn_at) = (i + 1..lines.len().min(i + 12)).find(|j| {
                        let t = lines[*j].trim_start();
                        t.starts_with("fn ")
                            || t.starts_with("async fn ")
                            || t.starts_with("pub fn ")
                            || t.starts_with("pub async fn ")
                            || t.starts_with("pub(crate) fn ")
                            || t.starts_with("pub(crate) async fn ")
                    }) else {
                        continue;
                    };
                    let fn_line = lines[fn_at];
                    checked += 1;
                    if fn_line.contains("async fn ") {
                        continue;
                    }
                    let indent = fn_line.len() - fn_line.trim_start().len();
                    let end = item_end(&lines, fn_at, indent);
                    // Comments dropped, for the reason the module header
                    // gives at length: this codebase states its rules in
                    // prose directly above the code they govern, so every
                    // pattern above appears far more often in a doc
                    // comment than in a call. Without this the guard would
                    // fire on the very sentences that explain it.
                    let code: String = lines[fn_at..end]
                        .iter()
                        .filter(|l| !is_comment(l))
                        .copied()
                        .collect::<Vec<_>>()
                        .join("\n");
                    // Already on the blocking pool: a sync command MAY do
                    // this work, it just may not do it on the runtime.
                    // That is the whole remedy the rule asks for, so
                    // naming it is compliance rather than an exemption.
                    if code.contains("spawn_blocking") {
                        continue;
                    }
                    let name = fn_line
                        .trim_start()
                        .trim_start_matches("pub(crate) ")
                        .trim_start_matches("pub ")
                        .trim_start_matches("fn ")
                        .split(['(', '<'])
                        .next()
                        .unwrap_or("<unknown>");
                    for pat in UNBOUNDED {
                        if code.contains(pat) {
                            offenders.push(format!("{where_}: {name} reaches `{pat}`"));
                        }
                    }
                }
            }
        }

        // The self-guard every scan here carries. If the attribute
        // spelling or the `fn` shapes above ever stop matching, this test
        // goes green while seeing nothing -- which is worse than no guard,
        // because it reports safety it is not checking.
        //
        // 126 is what it sees today: the 116 registered in `lib.rs` plus
        // the `#[tauri::command]`s in test fixtures, which are scanned
        // too. That is deliberate rather than an oversight -- a fixture
        // command that blocks is not a shipped defect, but it is also not
        // worth an exception that could hide a real one, and none of them
        // does. The floor is set well below the figure so a handful of
        // commands being deleted does not fail this, while the shape of
        // the scan breaking still does.
        assert!(
            checked >= 90,
            "found only {checked} `#[tauri::command]` functions, which \
             cannot be right -- the scan's shape no longer matches the \
             source and this guard is now reading nothing"
        );

        assert!(
            offenders.is_empty(),
            "these `#[tauri::command]` functions are a plain `fn` and \
             reach a subprocess or an unbounded file read directly in \
             their own body. A sync command runs ON the async runtime's \
             worker and blocks it, so the whole UI freezes -- not just \
             the view that asked -- and on the remote surface it stalls \
             the phone's listener for every other request (#496, #1090). \
             Make it `pub async fn` and move the work into \
             `tauri::async_runtime::spawn_blocking`, the way \
             `docker_builds` and `assessed_worktrees` do. A single-row \
             settings read is deliberately NOT in scope here; if this \
             fired on one, the pattern list is wrong rather than the \
             command: {offenders:#?}"
        );
    }

    /// **Every table keyed on the resolved viewer is cleared when the
    /// identity changes (#1092).**
    ///
    /// `note_stats_viewer` is the one place that learns the token now
    /// belongs to somebody else, and the tables it clears are the tables
    /// keyed on `StatsQuery::cache_key` with `@me` already RESOLVED. Miss
    /// one and it survives the identity change holding the previous
    /// account's answers.
    ///
    /// # Why this is a guard and not a comment
    ///
    /// Because the failure is silent and permanent in one direction.
    /// `pr_slice` is a LEDGER: a row saying a range is retrieved makes the
    /// worker skip that range forever. Clear `pr_history` without it and
    /// the ledger claims days whose pull requests were just deleted --
    /// days nothing will ever fetch again, because the ledger says they
    /// are done. #1094 states the rule directly: a ledger that lies is
    /// worse than no ledger.
    ///
    /// The shape this catches is adding a fourth viewer-keyed table and
    /// clearing only the three that were there when it was written --
    /// which is what nearly happened when `pr_history` was added beside
    /// `stats_cache`, and was avoided only because #1004 thought of it.
    ///
    /// Comment lines are stripped before matching, for the reason
    /// `is_comment` gives: this codebase argues its rules directly above
    /// the code that implements them, so every name below appears in prose
    /// in this very file.
    /// The poll loop writes the review queue it fetches.
    ///
    /// It fetches that list on EVERY tick to decide what to announce. It
    /// used to compare it against the previous tick's copy and drop it,
    /// while the authored list from the same tick was persisted and
    /// emitted -- so the To Review page paid ~20s for a query the
    /// background had already made a minute earlier (#1118).
    ///
    /// The write is `source_poll::reconcile_github`, the one snapshot
    /// writer (#1940): it saves inside the scan's transaction. A separate
    /// `persist_reviewing` used to write the same rows again afterwards,
    /// outside it. So the question is whether the tick that fetched the
    /// review list reconciles it -- `now` is that tick's review result.
    ///
    /// Asserted against the loop rather than the store: the question is
    /// whether this tick publishes through the transactional reconciler.
    #[test]
    fn the_poll_loop_caches_the_review_queue_it_fetches() {
        let src = include_str!("poll.rs").replace("\r\n", "\n");
        let code: String = src
            .lines()
            .filter(|line| !is_comment(line))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            code.contains("CachedList::Reviewing"),
            "the poll loop must write the review list it already fetches, or the To Review \
             page is only ever as fresh as its last visit (#1118)"
        );
        assert!(
            code.contains("source_poll::reconcile_github(&app, &publication, now)"),
            "and it must reconcile -- which saves -- the review list on the tick that \
             fetched it (poll.rs, the reviewing half of the tick)"
        );
    }

    /// The review fetch is not gated on a NOTIFICATION preference.
    ///
    /// "Interrupt me when something is ready" and "keep this list current"
    /// are different questions. Gating the fetch on the first silently
    /// answered the second with no (#1118).
    #[test]
    fn the_review_fetch_does_not_depend_on_wanting_an_alert() {
        let src = include_str!("poll.rs");
        assert!(
            !src.contains("if read_notify_prefs(&app).await.ready_to_review"),
            "the review queue must be fetched for its data, not only when an alert is wanted"
        );
    }

    /// A declined request must not reject through the same channel as a
    /// failed one (#1124).
    ///
    /// When `GhClient` holds no client, no request is constructed. That
    /// rejected as a bare string indistinguishable from
    /// `ClientError::Timeout`, so the UI rendered a failed request and
    /// offered a retry that could not work -- #1050's defect, still live
    /// on 29 paths when this was written.
    ///
    /// The subject is the client unwrap itself. Every command that needs
    /// a client does `client.0.clone().ok_or_else(...)`, and the `None`
    /// arm is precisely the "we declined to ask" case. This asserts that
    /// arm always produces `AUTH_ERR`, which carries the `NOT_ASKED`
    /// marker the frontend branches on, rather than a message written
    /// out at the call site.
    ///
    /// A sibling written next month with its own sentence is the failure
    /// this catches: nothing about it looks wrong, and the retry it
    /// restores is one that cannot work.
    ///
    /// Derived rather than enumerated, per this module's header: the
    /// scan finds the unwraps, so a new command is covered without
    /// anyone remembering to add it here.
    #[test]
    fn a_declined_request_is_marked_as_never_asked() {
        let mut checked = 0usize;
        for (crate_name, root) in crate_roots() {
            for file in rust_files(&root) {
                let Ok(src) = std::fs::read_to_string(&file) else {
                    continue;
                };
                let prod = &production(&file, &src);
                let rel = file.strip_prefix(&root).unwrap_or(&file).display();
                let mut at = 0usize;
                // The UNWRAP specifically: `.ok_or_else(` is what makes
                // this a `None` arm that produces a rejection. A bare
                // `client.0.clone()` that stays an `Option` constructs
                // no rejection and has nothing to mark.
                while let Some(i) = prod[at..].find("client.0.clone().ok_or_else(") {
                    let hit = at + i;
                    at = hit + 1;
                    let line_start = prod[..hit].rfind('\n').map_or(0, |j| j + 1);
                    let line_end = prod[hit..].find('\n').map_or(prod.len(), |j| hit + j);
                    let line = &prod[line_start..line_end];
                    if is_comment(line) {
                        continue;
                    }
                    checked += 1;
                    assert!(
                        line.contains("AUTH_ERR"),
                        "{crate_name}/{rel}: a client unwrap whose `None` arm does not use \
                         `AUTH_ERR`: {}\n\nThat arm is the \"we never asked\" case -- no request \
                         is constructed. Without `AUTH_ERR`'s `NOT_ASKED` marker the frontend \
                         cannot tell it from a request GitHub failed to answer, so it renders a \
                         failure and offers a retry that cannot work (#1050, #1124).",
                        line.trim()
                    );
                }
            }
        }
        assert!(
            checked > 0,
            "the scan found no client unwrap at all, so it is asserting nothing -- the shape has \
             probably changed, and this check must change with it"
        );
    }

    /// Every filesystem scan takes a permit from the shared budget
    /// (#1149).
    ///
    /// `SIZE_LIMIT` bounded two commands and nothing else. The others
    /// each spawned a walk -- `size_worktrees` eight OS threads per call
    /// -- and the frontend fires one per repository, so ~38 repositories
    /// became up to ~304 concurrent walkers against one disk. The
    /// contention was measured at 17.6 seconds for groups of two.
    ///
    /// The guard is the NEXT scan command rather than these five: a
    /// sixth added next month is exactly the sibling this codebase's
    /// invariants module exists to catch.
    ///
    /// Derived from the walk functions the command layer calls, not from
    /// a list of command names, per #844's lesson that a hand-written
    /// list cannot cover the item nobody remembered to add.
    ///
    /// And the permit must be held BY THE WALK, not by the command's
    /// future (#1467). A permit taken in the async fn above a
    /// `spawn_blocking` is released when the caller gives up, while the
    /// walk -- which nothing can cancel -- runs on, and the next caller
    /// starts a second one beside it. So the walk must sit inside
    /// `scan_blocking`'s closure, which moves an owned permit onto the
    /// blocking pool with it: the nearest of `scan_blocking(` and
    /// `spawn_blocking(` above the walk has to be the former.
    ///
    /// Except classification, which has a permit class of its own
    /// (#1582): on the scan permits it queued behind the size walks. Its
    /// walk must sit inside `classify_blocking`, which holds its permit
    /// the same way.
    #[test]
    fn every_filesystem_scan_takes_a_permit() {
        let src = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/commands.rs"),
        )
        .expect("commands.rs is readable");
        let prod = &production(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src/commands.rs"),
            &src,
        );

        // The calls that start a walk. Each is a real entry point into
        // `worktrees::scan`, `artifacts::scan` or `caches`, and each one
        // costs disk.
        const WALKS: &[&str] = &[
            "worktrees::size_repo",
            "worktrees::classify_repo",
            "worktrees::classify_main_checkout",
            "artifacts::scan",
            "caches::scan",
        ];

        let mut checked = 0usize;
        for walk in WALKS {
            let mut at = 0usize;
            while let Some(i) = prod[at..].find(walk) {
                let hit = at + i;
                at = hit + 1;
                let line_start = prod[..hit].rfind('\n').map_or(0, |j| j + 1);
                let line_end = prod[hit..].find('\n').map_or(prod.len(), |j| hit + j);
                if is_comment(&prod[line_start..line_end]) {
                    continue;
                }

                // The enclosing `#[tauri::command]`, found directly. Every
                // command is a `pub async fn`, which `enclosing_fn` did
                // not recognise before #1555: it named the function above
                // the command instead.
                //
                // So the search runs backwards from the call to the
                // nearest command attribute, and the region between
                // them is what must contain the permit.
                let Some(cmd) = prod[..hit].rfind("#[tauri::command]") else {
                    continue;
                };
                checked += 1;
                // Code only: the rule's own prose, in comments above the
                // call, names both functions.
                let region = prod[cmd..hit]
                    .replace("\r\n", "\n")
                    .lines()
                    .filter(|l| !is_comment(l))
                    .collect::<Vec<_>>()
                    .join("\n");
                let name = region
                    .split("pub async fn ")
                    .nth(1)
                    .or_else(|| region.split("pub fn ").nth(1))
                    .and_then(|r| r.split('(').next())
                    .unwrap_or("<unnamed>");
                // Classification has its OWN permit class (#1582), so it
                // cannot queue behind the size walks; `classify_blocking`
                // holds its permit by the walk exactly as `scan_blocking`
                // does. Every other walk takes the scan permits.
                let classification = *walk == "worktrees::classify_repo";
                let gated = if classification {
                    region.rfind("classify_blocking(")
                } else {
                    region.rfind("scan_blocking(")
                };
                let bare = region.rfind("spawn_blocking(");
                assert!(
                    gated.is_some() || !classification,
                    "commands.rs: `{name}` classifies a repository's worktrees outside \
                     `classify_blocking`. On the scan permits it queues behind the size \
                     walks, which can hold every permit for minutes on a large repository \
                     -- over five minutes before the countdown began in #1582. Run it as \
                     `classify_blocking(move || ...).await`."
                );
                assert!(
                    gated.is_some_and(|g| bare.is_none_or(|b| g > b)),
                    "commands.rs: `{name}` starts a filesystem walk ({walk}) outside \
                     `scan_blocking`. The frontend fires one of these per repository and \
                     each spawns up to eight OS threads, so an ungated one puts ~300 \
                     walkers on one disk -- measured at 17.6 seconds for groups of two \
                     (#1149). And a permit held by the command rather than the walk is \
                     released when the caller gives up while the walk runs on (#1467). \
                     Run the walk as `scan_blocking(move || ...).await`."
                );
            }
        }
        assert_eq!(
            checked,
            WALKS.len(),
            "every walk in WALKS must be reached exactly once from a command; finding \
             {checked} means one has been renamed and this guard is asserting less than \
             it claims"
        );
    }

    // ---- The home scan ------------------------------------------

    /// `src/disk_inventory`, where both disk scanners live.
    fn disk_inventory_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("src/disk_inventory")
    }

    /// One production line holding `token`, as `(line, line number in the
    /// production text, byte offset)`. Comment lines are skipped: this codebase
    /// states each rule in prose right above the code it governs.
    fn token_hits<'a>(prod: &'a str, token: &str) -> Vec<(&'a str, usize, usize)> {
        let mut out = Vec::new();
        let mut at = 0usize;
        while let Some(i) = prod[at..].find(token) {
            let hit = at + i;
            at = hit + 1;
            let start = prod[..hit].rfind('\n').map_or(0, |j| j + 1);
            let end = prod[hit..].find('\n').map_or(prod.len(), |j| hit + j);
            let line = &prod[start..end];
            if !is_comment(line) {
                out.push((line, prod[..hit].matches('\n').count() + 1, hit));
            }
        }
        out
    }

    /// Where the call sites of `name` are in `prod`: every non-comment line
    /// that calls `name(` and is not its declaration.
    fn call_lines<'a>(prod: &'a str, name: &str) -> Vec<&'a str> {
        let call = format!("{name}(");
        let declared = format!("fn {name}");
        prod.lines()
            .filter(|l| !is_comment(l) && !l.contains(&declared))
            .filter(|l| {
                l.match_indices(&call).any(|(i, _)| {
                    !l[..i]
                        .chars()
                        .next_back()
                        .is_some_and(|c| c.is_alphanumeric() || c == '_')
                })
            })
            .collect()
    }

    /// Net opening minus closing brackets on a line, ignoring string literals.
    fn bracket_delta(line: &str) -> i32 {
        let chars: Vec<char> = line.chars().collect();
        let (mut delta, mut in_string, mut escaped, mut i) = (0i32, false, false, 0usize);
        while i < chars.len() {
            let c = chars[i];
            match c {
                _ if escaped => escaped = false,
                '\\' if in_string => escaped = true,
                '"' => in_string = !in_string,
                // A char literal ('{', '"', '\''); a lifetime has no closing quote.
                '\'' if !in_string => {
                    if chars.get(i + 1) == Some(&'\\') {
                        i += 2;
                        while i < chars.len() && chars[i] != '\'' {
                            i += 1;
                        }
                    } else if chars.get(i + 2) == Some(&'\'') {
                        i += 2;
                    }
                }
                '(' | '[' | '{' if !in_string => delta += 1,
                ')' | ']' | '}' if !in_string => delta -= 1,
                _ => {}
            }
            i += 1;
        }
        delta
    }

    /// Guard 1. A disk walk's entry points -- the inventory's `discover`,
    /// `Scan::new`, `.batch(` and the home scan's `HomeWalk::start(` -- must
    /// run inside a closure handed to `scan_blocking`, which holds a scan
    /// permit for as long as the walk runs.
    ///
    /// A hit passes when its own line is the `move ||` closure, or when it
    /// sits in a function whose EVERY call in the file is on a `move ||`
    /// line. "Some call is under a permit" is not enough: a second call made
    /// directly from a command would walk without one. The file must also
    /// pass work to `scan_blocking(` at all. Returns the hits checked and the
    /// problems found.
    fn disk_walk_permit_problems(file: &Path, src: &str) -> (usize, Vec<String>) {
        const ENTRY: &[&str] = &[
            "discovery::discover(",
            "Scan::new(",
            "HomeWalk::start(",
            ".batch(",
        ];
        let prod = production(file, &src.replace("\r\n", "\n"));
        let gated = prod
            .lines()
            .any(|l| !is_comment(l) && l.contains("scan_blocking("));
        let (mut checked, mut problems) = (0usize, Vec::new());
        for token in ENTRY {
            for (line, number, hit) in token_hits(&prod, token) {
                checked += 1;
                let here = format!("{}:{number}: `{}`", file.display(), line.trim());
                if !gated {
                    problems.push(format!(
                        "{here} walks, but this file never hands work to scan_blocking(...)"
                    ));
                    continue;
                }
                if line.contains("move ||") {
                    continue;
                }
                let (name, _) = enclosing_fn(&prod, hit);
                let calls = call_lines(&prod, &name);
                if calls.is_empty() {
                    problems.push(format!("{here} is in `{name}`, which this file never calls from a `move ||` closure"));
                }
                for call in calls.iter().filter(|c| !c.contains("move ||")) {
                    problems.push(format!(
                        "{here} is in `{name}`, but `{}` calls it outside a `move ||` closure",
                        call.trim()
                    ));
                }
            }
        }
        (checked, problems)
    }

    #[test]
    fn disk_walks_take_a_scan_permit() {
        let (mut checked, mut problems) = (0usize, Vec::new());
        for file in rust_files(&disk_inventory_root()) {
            let src = std::fs::read_to_string(&file).expect("source is readable");
            let (n, p) = disk_walk_permit_problems(&file, &src);
            checked += n;
            problems.extend(p);
        }
        assert!(
            checked >= 5,
            "only {checked} walk entry points found; the guard is scanning nothing"
        );
        assert!(
            problems.is_empty(),
            "a disk walk must run inside a scan_blocking closure:\n{}",
            problems.join("\n")
        );
    }

    #[test]
    fn the_walk_permit_guard_fails_on_a_walk_outside_the_closure_and_passes_the_safe_shapes() {
        let file = disk_inventory_root().join("fixture.rs");
        let main_shape = "fn walk(&self) {\n    let found = discovery::discover(&roots);\n    scan.batch(1);\n}\nfn start(&self) {\n    let work = move || controller.walk(db);\n    scan_blocking(work);\n}\n";
        assert!(disk_walk_permit_problems(&file, main_shape).1.is_empty());
        let (checked, _) = disk_walk_permit_problems(&file, main_shape);
        assert_eq!(checked, 2);

        let direct = "fn start(&self) {\n    let found = discovery::discover(&roots);\n    let work = move || controller.walk(db);\n    scan_blocking(work);\n}\nfn walk(&self) {}\n";
        assert!(
            !disk_walk_permit_problems(&file, direct).1.is_empty(),
            "discover() called in the command, outside the closure"
        );

        let home = "fn start(&self) {\n    let walk = HomeWalk::start(config, fs);\n    let work = move || controller.setup(a);\n    scan_blocking(work);\n}\nfn setup(&self) {}\n";
        assert!(
            !disk_walk_permit_problems(&file, home).1.is_empty(),
            "HomeWalk::start before the closure"
        );

        // L3: the caller's NAME is not enough. One call is under a permit and a
        // second walks directly from the command.
        let second = "fn walk(&self) {\n    scan.batch(1);\n}\nfn start(&self) {\n    let work = move || controller.walk(db);\n    scan_blocking(work);\n    controller.walk(db);\n}\n";
        let problems = disk_walk_permit_problems(&file, second).1;
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("controller.walk(db);"), "{problems:?}");

        let ungated = "fn walk(&self) {\n    scan.batch(1);\n}\nfn start(&self) {\n    let work = move || controller.walk(db);\n    work();\n}\n";
        assert!(
            !disk_walk_permit_problems(&file, ungated).1.is_empty(),
            "no scan_blocking in the file"
        );

        // The permit itself: a test-only `under_permit` with a `where` clause must
        // not stand in for the real one. Remove the real permit and the guard fails.
        let permit = |real: &str| {
            format!("impl C {{\n    #[cfg(test)]\n    async fn under_permit<T, F>(&self, work: F) -> Result<T, String>\n    where\n        T: Send + 'static,\n        F: FnOnce() -> T + Send + 'static,\n    {{\n        match &self.hooks.permits {{\n            Some(p) => blocking_under(p.clone(), work).await,\n            None => crate::commands::scan_blocking(work).await,\n        }}\n    }}\n    #[cfg(not(test))]\n    async fn under_permit<T, F>(&self, work: F) -> Result<T, String>\n    where\n        T: Send + 'static,\n        F: FnOnce() -> T + Send + 'static,\n    {{\n        {real}\n    }}\n    fn run_batch(&self) {{\n        scan.batch(1);\n    }}\n    async fn drive(&self) {{\n        let work = move || c.run_batch();\n        self.under_permit(work).await;\n    }}\n}}\n")
        };
        assert!(disk_walk_permit_problems(
            &file,
            &permit("crate::commands::scan_blocking(work).await")
        )
        .1
        .is_empty());
        let unpermitted = disk_walk_permit_problems(&file, &permit("Ok(work())"));
        assert!(
            !unpermitted.1.is_empty(),
            "a controller that takes no permit must fail the guard: {unpermitted:?}"
        );

        // An indented #[cfg(test)] hook must not hide the walk that follows it.
        let hooked = "fn walk(&self) {\n    #[cfg(test)]\n    if let Some(hook) = &self.hooks.before_walk {\n        hook();\n    }\n    scan.batch(1);\n}\nfn start(&self) {\n    let work = move || controller.walk(db);\n    scan_blocking(work);\n}\n";
        assert_eq!(
            disk_walk_permit_problems(&file, hooked).0,
            1,
            "the walk after a test-only hook is still production"
        );
        let statement = "fn walk(&self) {\n    #[cfg(test)]\n    let volumes = self\n        .hooks\n        .unwrap_or_else(|| platform::volumes(&stop));\n    #[cfg(not(test))]\n    let volumes = platform::volumes(&stop);\n    scan.batch(1);\n}\nfn start(&self) {\n    let work = move || controller.walk(db);\n    scan_blocking(work);\n}\n";
        assert_eq!(
            disk_walk_permit_problems(&file, statement).0,
            1,
            "a multi-line test-only statement hides only itself"
        );
        let hooked_bad = hooked.replace(
            "let work = move || controller.walk(db);",
            "controller.walk(db);",
        );
        assert!(!disk_walk_permit_problems(&file, &hooked_bad).1.is_empty());

        let prose = "/// `discovery::discover(` is called under a permit.\n// scan.batch(1) runs in the closure\nfn plain() {}\n#[cfg(test)]\nfn helper() {\n    scan.batch(1);\n}\n";
        assert_eq!(
            disk_walk_permit_problems(&file, prose).0,
            0,
            "comments and #[cfg(test)] items are not production walks"
        );
    }

    /// The tokens guard 2a bans across `disk_inventory`: nothing here may
    /// write, move or delete a file.
    const DISK_WRITE_TOKENS: &[&str] = &[
        "remove_file",
        "remove_dir",
        "fs::rename",
        "File::create",
        "fs::write",
        "create_dir",
        "OpenOptions",
        "set_permissions",
        "File::options(",
        "fs::copy",
        "fs::hard_link",
        "fs::symlink(",
        "symlink_file(",
        "symlink_dir(",
    ];
    /// The tokens guard 2b bans in `disk_inventory/home`: the home scan starts
    /// no program of its own. `volumes()` is the inventory's existing read, and
    /// `std::process::id()` names this process, so neither matches.
    const HOME_PROGRAM_TOKENS: &[&str] = &[
        "Command::new",
        "subprocess::",
        "process::Command",
        "super::process::",
        "disk_inventory::process::",
    ];

    fn banned_token_problems(file: &Path, src: &str, tokens: &[&str]) -> Vec<String> {
        let prod = production(file, &src.replace("\r\n", "\n"));
        let mut out = Vec::new();
        for token in tokens {
            for (line, number, _) in token_hits(&prod, token) {
                out.push(format!(
                    "{}:{number}: `{}` uses `{token}`",
                    file.display(),
                    line.trim()
                ));
            }
        }
        out
    }

    #[test]
    fn disk_inventory_cannot_delete() {
        let root = disk_inventory_root();
        let (mut files, mut problems) = (0usize, Vec::new());
        for file in rust_files(&root) {
            let src = std::fs::read_to_string(&file).expect("source is readable");
            files += 1;
            problems.extend(banned_token_problems(&file, &src, DISK_WRITE_TOKENS));
            if file.starts_with(root.join("home")) {
                problems.extend(banned_token_problems(&file, &src, HOME_PROGRAM_TOKENS));
            }
        }
        assert!(
            files > 10,
            "only {files} files scanned; the guard is looking in the wrong place"
        );
        assert!(
            problems.is_empty(),
            "the disk scanners must not write, delete or run programs from the home scan:\n{}",
            problems.join("\n")
        );
    }

    #[test]
    fn the_disk_guards_fail_on_a_write_or_a_program_and_pass_the_safe_shapes() {
        let file = disk_inventory_root().join("home/fixture.rs");
        for bad in [
            "fn f() {\n    std::fs::remove_file(path).ok();\n}\n",
            "fn f() {\n    std::fs::create_dir_all(path).ok();\n}\n",
            "fn f() {\n    let _ = OpenOptions::new();\n}\n",
            "fn f() {\n    let _ = std::fs::File::options();\n}\n",
            "fn f() {\n    std::fs::copy(a, b).ok();\n}\n",
            "fn f() {\n    std::fs::hard_link(a, b).ok();\n}\n",
            "fn f() {\n    std::os::unix::fs::symlink(a, b).ok();\n}\n",
        ] {
            assert!(
                !banned_token_problems(&file, bad, DISK_WRITE_TOKENS).is_empty(),
                "{bad}"
            );
        }
        for bad in [
            "fn f() {\n    let _ = Command::new(\"du\");\n}\n",
            "fn f() {\n    let _ = crate::subprocess::background(\"du\");\n}\n",
            "fn f() {\n    super::super::process::read(a, b, c, d);\n}\n",
            "fn f(x: process::Command) {}\n",
        ] {
            assert!(
                !banned_token_problems(&file, bad, HOME_PROGRAM_TOKENS).is_empty(),
                "{bad}"
            );
        }
        // L2: this process's id is not a program.
        let pid = "fn owner() -> u32 {\n    std::process::id()\n}\n";
        assert!(banned_token_problems(&file, pid, HOME_PROGRAM_TOKENS).is_empty());
        assert!(banned_token_problems(&file, pid, DISK_WRITE_TOKENS).is_empty());
        let hooked = "fn f() {\n    #[cfg(test)]\n    if let Some(h) = &hooks {\n        h();\n    }\n    std::fs::remove_file(path).ok();\n}\n";
        assert!(
            !banned_token_problems(&file, hooked, DISK_WRITE_TOKENS).is_empty(),
            "a write after a test-only hook is still production"
        );
        let safe = "/// `remove_file` would be wrong here\n// Command::new is banned\nfn f() {}\n#[cfg(test)]\nmod tests {\n    fn fixture() {\n        std::fs::create_dir_all(p).unwrap();\n        std::fs::remove_file(p).ok();\n    }\n}\n";
        assert!(banned_token_problems(&file, safe, DISK_WRITE_TOKENS).is_empty());
        assert!(banned_token_problems(&file, safe, HOME_PROGRAM_TOKENS).is_empty());
        // The inventory's own read-only program runner stays allowed outside home/.
        let runner = "fn read() {\n    let mut cmd = Command::new(program);\n}\n";
        let outside = disk_inventory_root().join("process.rs");
        assert!(banned_token_problems(&outside, runner, DISK_WRITE_TOKENS).is_empty());
    }

    /// Guard 3. The home scan adds no command that writes or deletes: three
    /// read it, three are local, and none is `Write` or `Destructive`.
    #[test]
    fn home_scan_commands_are_read_or_local() {
        use crate::remote::surface::{Class, SURFACE};
        let expected = [
            ("disk_home_scan_capabilities", Class::Read),
            ("disk_home_scan_status", Class::Read),
            ("disk_home_scan_result", Class::Read),
            ("set_disk_home_scan_settings", Class::Local),
            ("start_disk_home_scan", Class::Local),
            ("cancel_disk_home_scan", Class::Local),
        ];
        for (name, class) in expected {
            let rows: Vec<_> = SURFACE.iter().filter(|(n, _)| *n == name).collect();
            assert_eq!(rows.len(), 1, "{name} needs exactly one SURFACE row");
            assert_eq!(rows[0].1, class, "{name} must be {class:?}");
        }
        let home_rows = SURFACE
            .iter()
            .filter(|(n, _)| n.contains("disk_home_scan"))
            .count();
        assert_eq!(
            home_rows,
            expected.len(),
            "a home scan command is classified here but not listed in this guard"
        );
    }

    /// Guard 5. The consent the user gives must be the consent the Rust side
    /// checks, and while the opt-in is open the sentence they agree to must be
    /// in the component. A runtime check, not `assert!(CONST)`.
    fn consent_problems(gate_open: bool, rust_version: u32, ts: &str) -> Vec<String> {
        const SENTENCE: &str = "the scan pauses until you answer each one";
        /// The sentence each consent version was given for, as an FNV-1a hash.
        /// Changing the sentence without a new version leaves older consent
        /// standing for words nobody saw: add a row here when bumping.
        const SENTENCES: &[(u32, u64)] = &[
            (1, 0x441133a45e9a3f89),
            (2, 0xe095fc6ef5b9a315),
            (3, 0x99271b9ab36b73ff),
        ];
        fn fnv(text: &str) -> u64 {
            text.bytes().fold(0xcbf29ce484222325u64, |h, b| {
                (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
            })
        }
        let mut out = Vec::new();
        let ts_version = ts
            .split("const PROTECTED_CONSENT_VERSION")
            .nth(1)
            .and_then(|rest| rest.split('=').nth(1))
            .and_then(|rest| {
                rest.trim_start()
                    .split(|c: char| !c.is_ascii_digit())
                    .next()
            })
            .and_then(|digits| digits.parse::<u32>().ok());
        if ts_version != Some(rust_version) {
            out.push(format!("PROTECTED_CONSENT_VERSION is {rust_version} in Rust but {ts_version:?} in homeScanConsent.ts"));
        }
        if gate_open && !ts.contains(SENTENCE) {
            out.push(format!("the protected-folder opt-in is open, but homeScanConsent.ts lacks the sentence `{SENTENCE}`"));
        }
        let sentence = ts
            .split("const PROTECTED_CONSENT_SENTENCE")
            .nth(1)
            .and_then(|rest| rest.split('"').nth(1));
        match (SENTENCES.iter().find(|(v, _)| *v == rust_version), sentence) {
            (None, _) => out.push(format!("consent version {rust_version} has no pinned sentence in this guard; add its hash to SENTENCES")),
            (Some(_), None) if gate_open => out.push("homeScanConsent.ts has no PROTECTED_CONSENT_SENTENCE string".into()),
            (Some(_), None) => {}
            (Some((_, pinned)), Some(text)) if fnv(text) != *pinned => {
                out.push(format!("the consent sentence changed but PROTECTED_CONSENT_VERSION is still {rust_version}: bump it and pin the new hash {:#x}", fnv(text)));
            }
            _ => {}
        }
        out
    }

    #[test]
    fn protected_opt_in_requires_consent_sentence() {
        use crate::disk_inventory::home::model::{Gate, PROTECTED_CONSENT_VERSION};
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/components/homeScanConsent.ts");
        let ts = std::fs::read_to_string(&path).expect("src/components/homeScanConsent.ts exists");
        let open = Gate::production().protected_opt_in_verified;
        let problems = consent_problems(open, PROTECTED_CONSENT_VERSION, &ts);
        assert!(problems.is_empty(), "{}", problems.join("\n"));
    }

    #[test]
    fn bracket_delta_ignores_brackets_in_strings_and_char_literals() {
        assert_eq!(bracket_delta("let a = '{';"), 0);
        assert_eq!(bracket_delta("let a = '\\'';"), 0);
        assert_eq!(bracket_delta("let a = \"}\";"), 0);
        assert_eq!(bracket_delta("fn f<'a>(x: &'a str) {"), 1);
        assert_eq!(bracket_delta("if c == '\"' {"), 1);
    }

    #[test]
    fn the_consent_guard_fails_when_the_sentence_or_version_drifts() {
        let good = "export const PROTECTED_CONSENT_VERSION = 3;\nexport const PROTECTED_CONSENT_SENTENCE =\n  \"macOS may ask for permission for each of these folders; the scan pauses until you answer each one.\";\n";
        // Editing the sentence without bumping the version leaves older consent
        // standing for words the user never saw.
        let edited = good.replace("macOS may ask", "Note: macOS may ask");
        assert_eq!(
            consent_problems(true, 3, &edited).len(),
            1,
            "an edit that keeps the required phrase is caught by the pinned hash alone"
        );
        let cut = good.replace(
            "the scan pauses until you answer each one",
            "the scan pauses",
        );
        assert!(
            consent_problems(true, 3, &cut).len() >= 2,
            "edited sentence, same version"
        );
        // A new version needs its own pinned sentence.
        let bumped = edited.replace("= 3;", "= 4;");
        assert!(
            !consent_problems(true, 4, &bumped).is_empty(),
            "a version with no pinned sentence"
        );
        assert!(consent_problems(true, 3, good).is_empty());
        assert!(consent_problems(false, 3, good).is_empty());
        // The opt-in is open but the sentence is gone.
        let no_sentence = "export const PROTECTED_CONSENT_VERSION = 3;\n";
        assert!(!consent_problems(true, 3, no_sentence).is_empty());
        // The gate is closed: the sentence is not yet required.
        assert!(consent_problems(false, 3, no_sentence).is_empty());
        // Only the TS version changed.
        let drifted = good.replace("= 3;", "= 4;");
        assert_eq!(consent_problems(true, 3, &drifted).len(), 1);
        assert!(!consent_problems(true, 4, good).is_empty());
        assert!(consent_problems(true, 3, "").len() >= 2);
    }

    /// **"Cannot confirm" must never be added to "running" (#1218).**
    ///
    /// The registry sweep classifies a record three ways, and the split
    /// between two of them is load-bearing: `running` is a live pid whose
    /// start time matches what was stored, and `unknown` is a record
    /// whose liveness could NOT be determined -- migration 11's NULL
    /// `pid_start_time`, which means "cannot confirm" and must read as
    /// Unknown rather than Running.
    ///
    /// `commands::ClaudeLiveState` states that in prose and keeps the two
    /// in separate fields. `health::runaway::concurrency` keeps them in
    /// separate parameters, and
    /// `unconfirmed_sessions_are_not_counted_as_running` proves the rule
    /// holds INSIDE it. Neither says anything about the call sites, which
    /// is where the fold would actually be written -- and a fold there is
    /// invisible: it produces a larger number of exactly the right shape,
    /// reported with the confidence due a count that was exact.
    ///
    /// This is the #854 case the module header describes almost word for
    /// word: the rule is known, written down, and asserted one layer
    /// away from where the next author will break it. **Measured by
    /// sabotage**: with only the behavioural tests in place,
    /// `swept.running.len() + swept.unknown.len()` at the `health_alerts`
    /// call site passed all 2021 of them.
    ///
    /// # What it cannot see
    ///
    /// Text, not semantics, per the module header. A fold routed through
    /// a local binding or a helper is outside this, and so is one written
    /// with different spacing than the forms below. It catches the
    /// obvious spelling of the mistake at the place it would be made,
    /// which is what the surrounding guards claim for themselves too.
    #[test]
    fn a_sweeps_unconfirmed_records_are_never_added_to_its_running_ones() {
        /// The additions that would collapse the distinction. Both
        /// orders, and both the `Vec`s and their lengths, because the
        /// mistake is as natural to write one way round as the other.
        const FOLDS: &[&str] = &[
            "running.len() + swept.unknown.len()",
            "unknown.len() + swept.running.len()",
            "running.len() + sweep.unknown.len()",
            "unknown.len() + sweep.running.len()",
            "running + unconfirmed",
            "unconfirmed + running",
        ];

        let mut offenders: Vec<String> = Vec::new();
        let mut scanned = 0usize;
        for (crate_name, root) in crate_roots() {
            for file in rust_files(&root) {
                let Ok(src) = std::fs::read_to_string(&file) else {
                    continue;
                };
                // This file's own prose spells every pattern above.
                // Skipped BY PATH, the rule the module header states and
                // #874 paid for.
                if file.ends_with("invariants.rs") {
                    continue;
                }
                scanned += 1;
                let src = src.replace("\r\n", "\n");
                let rel = file.strip_prefix(&root).unwrap_or(&file).display();
                for (i, line) in src.lines().enumerate() {
                    let t = line.trim_start();
                    // Comments dropped: the reasoning for this rule is
                    // written out at length next to the code that follows
                    // it, and prose describing a fold is not one.
                    if t.starts_with("//") || t.starts_with("///") {
                        continue;
                    }
                    for fold in FOLDS {
                        if line.contains(fold) {
                            offenders.push(format!("{crate_name}/{rel}:{}: {t}", i + 1));
                        }
                    }
                }
            }
        }

        assert!(
            scanned > 20,
            "the scan found only {scanned} files, so it is asserting less than it claims"
        );
        assert!(
            offenders.is_empty(),
            "a sweep's unconfirmed records were added to its running ones, which reports \
             sessions whose liveness could NOT be determined as confirmed running. \
             Migration 11's NULL `pid_start_time` means 'cannot confirm', and \
             '9 running' and '9 running, 2 unconfirmed' are different claims. Pass the \
             two counts separately -- `runaway::concurrency` takes them that way for \
             this reason:\n{}",
            offenders.join("\n")
        );
    }

    /// Every `match` in `src` whose scrutinee satisfies `wanted`, with
    /// the wildcard arms found in each.
    ///
    /// Returns `(matches seen, offending lines)`. Comment lines are
    /// skipped before anything is matched, for the reason [`is_comment`]
    /// gives: this tree states its rules in prose directly above the code
    /// they govern, so the `_ =>` a guard forbids appears in a doc comment
    /// far more often than in an arm. A block runs from the `match` line
    /// to the next line at the same indentation that starts with `}`,
    /// which is `}` for a tail-expression match and `};` for a `let`
    /// binding; `cargo fmt --check` in `make lint` is what makes the
    /// column reliable, the argument [`item_end`] makes.
    ///
    /// A wildcard arm is a pattern that is, or contains as an
    /// alternative, the bare `_`: `_ =>`, `_ | X =>`, `X | _ =>`, and
    /// `_ if cond =>`. `Some(_)` and `Check::X { .. }` are not wildcards
    /// -- they bind one variant -- and a match that names every variant
    /// with those is exactly the shape the guard wants.
    fn wildcard_arms(src: &str, wanted: impl Fn(&str) -> bool) -> (usize, Vec<String>) {
        let src = src.replace("\r\n", "\n");
        let lines: Vec<&str> = src.lines().collect();
        let mut seen = 0;
        let mut offenders = Vec::new();
        for (i, line) in lines.iter().enumerate() {
            if is_comment(line) {
                continue;
            }
            let t = line.trim_end();
            let Some(at) = t.find("match ") else {
                continue;
            };
            if !t.ends_with('{') {
                continue;
            }
            let scrutinee = t[at + "match ".len()..].trim_end_matches('{').trim();
            if !wanted(scrutinee) {
                continue;
            }
            seen += 1;
            let indent = line.len() - line.trim_start().len();
            let end = lines
                .iter()
                .enumerate()
                .skip(i + 1)
                .find(|(_, l)| {
                    l.trim_start().starts_with('}') && l.len() - l.trim_start().len() == indent
                })
                .map_or(lines.len(), |(j, _)| j);
            for (j, arm) in lines[i + 1..end].iter().enumerate() {
                if is_comment(arm) {
                    continue;
                }
                let Some((pattern, _)) = arm.split_once("=>") else {
                    continue;
                };
                // The guard, if any, is not part of the pattern.
                let pattern = pattern.split(" if ").next().unwrap_or(pattern);
                if pattern.split('|').any(|alt| alt.trim() == "_") {
                    offenders.push(format!("{}: {}", i + 2 + j, arm.trim()));
                }
            }
        }
        (seen, offenders)
    }

    /// The `match` on `Check` in `claudemd/advice/brief.rs` has no
    /// wildcard arm.
    ///
    /// `rustc` already refuses a match that misses a variant, so the
    /// defect a guard can catch is the other one: a `_ =>` that lets a
    /// producer's new `Check` variant compile with a generic suggestion.
    /// A brief whose "Suggested change" is generic tells the agent
    /// nothing, and the panel copies it without reading it. So the arm
    /// must be written per producer, and this is what makes forgetting it
    /// a failed test rather than a quiet default.
    ///
    /// Sabotage-proven both ways per the `guard` skill. Adding
    /// `_ => String::new()` to `suggestion`'s match failed this test
    /// naming `brief.rs` and the line; the same wildcard placed in a
    /// comment line above the match did not, which is the comment
    /// stripping doing its job. The negative proofs below run the same
    /// scanner over real code: `confighealth.rs`'s `match self` in
    /// `Verdict::rank` is seen and stays silent, and `markdown.rs`'s
    /// `Filter::admits` -- which legitimately ends `_ => false` on a
    /// TUPLE -- is silent under the `Check` scope and flagged without it,
    /// so the scoping is what keeps a real wildcard elsewhere from
    /// becoming a false positive here.
    #[test]
    fn the_brief_match_on_check_has_no_wildcard_arm() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let read = |rel: &str| {
            std::fs::read_to_string(manifest.join(rel))
                .unwrap_or_else(|e| panic!("read {rel}: {e}"))
        };
        let on_check = |s: &str| s.ends_with(".check") || s == "check" || s.contains("Check");

        let brief = read("src/claudemd/advice/brief.rs");
        let (seen, offenders) = wildcard_arms(
            &production(&manifest.join("src/claudemd/advice/brief.rs"), &brief),
            on_check,
        );
        assert!(
            seen > 0,
            "no `match` on Check was found in brief.rs, so the shape this guard depends \
             on has changed and it is asserting nothing"
        );
        assert!(
            offenders.is_empty(),
            "src/claudemd/advice/brief.rs: the match on Check has a wildcard arm, which lets \
             a new producer's variant compile with a generic suggestion. Write its arm:\n{}",
            offenders.join("\n")
        );

        // Negative proof: a real match with no wildcard is seen and
        // passes.
        let health = read("src/claude/confighealth.rs");
        let (seen, offenders) = wildcard_arms(
            &production(&manifest.join("src/claude/confighealth.rs"), &health),
            |s| s == "self",
        );
        assert!(
            seen > 0,
            "confighealth.rs's `match self` must be visible to the scanner"
        );
        assert!(
            offenders.is_empty(),
            "false positive on confighealth.rs:\n{}",
            offenders.join("\n")
        );

        // Scoping proof: a real `_ =>` on a tuple is flagged when the
        // scanner is unscoped, and silent under the Check scope.
        let markdown = read("src/packages/markdown.rs");
        let (_, unscoped) = wildcard_arms(
            &production(&manifest.join("src/packages/markdown.rs"), &markdown),
            |_| true,
        );
        assert!(
            !unscoped.is_empty(),
            "the scanner cannot see `Filter::admits`'s `_ => false`, so it could not see one \
             in brief.rs either"
        );
        let (seen, scoped) = wildcard_arms(
            &production(&manifest.join("src/packages/markdown.rs"), &markdown),
            on_check,
        );
        assert_eq!(seen, 0);
        assert!(scoped.is_empty());

        // Positive proof, on a fixture: the shapes the guard forbids are
        // each flagged, and the same wildcard in a comment line is not.
        let fixture = "\
fn suggestion(f: &Finding) -> String {
    // a comment saying _ => is forbidden
    match f.check {
        Check::Imports => a(),
        Check::Rot | _ => b(),
        _ if f.evidence.is_empty() => c(),
        _ => String::new(),
    }
}
";
        let (seen, offenders) = wildcard_arms(fixture, on_check);
        assert_eq!(seen, 1);
        assert_eq!(offenders.len(), 3, "{offenders:?}");
        assert!(offenders[0].starts_with("5: "), "{offenders:?}");
    }

    /// Every remote command that returns transcript text is masked at the
    /// remote boundary (#1488).
    ///
    /// # The defect this prevents
    ///
    /// `remote/privacy.rs` masks secrets in transcript text before it
    /// leaves for a phone, and it does so for exactly the commands in its
    /// `TRANSCRIPT_TEXT` table. The 7.9 read model and paged reads (#1475,
    /// #1220) add transcript commands after that table was written. A new
    /// one registered on the surface and not listed there would send a
    /// phone every token in the transcript -- green in every behavioural
    /// test, because the command itself works.
    ///
    /// # What is asserted
    ///
    /// A non-`Local` row of `surface::SURFACE` is transcript-bearing when
    /// its NAME says "transcript", or its function's RETURN TYPE names
    /// `transcript`, `preview::` or `search::` (the modules transcript
    /// text is read in). Each must have a `TRANSCRIPT_TEXT` row or a named
    /// exemption below saying why its answer holds no text. And every
    /// `TRANSCRIPT_TEXT` row must be a live remote command, so a renamed
    /// command cannot leave a stale row that masks nothing.
    ///
    /// # What this cannot see
    ///
    /// A command named and typed with no hint of transcripts that
    /// nonetheless returns transcript text. The name and module
    /// conventions are what it leans on; `claude_sessions`' opening prompt
    /// is such a case, found by reading, and listed by hand.
    #[test]
    fn every_transcript_command_is_masked_at_the_remote_boundary() {
        use crate::remote::privacy;
        use crate::remote::surface::{Class, SURFACE};

        /// Transcript-sounding commands whose answers carry no transcript
        /// TEXT, with why.
        const NO_TEXT: &[(&str, &str)] = &[
            (
                "claude_import_transcripts",
                "returns counts of files scanned and indexed",
            ),
            (
                "claude_index_coverage",
                "returns counts of indexed transcripts, no snippets",
            ),
        ];

        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let files: Vec<(PathBuf, String)> = rust_files(&manifest.join("src"))
            .into_iter()
            .filter(|f| !f.ends_with("invariants.rs"))
            .filter_map(|f| {
                let src = std::fs::read_to_string(&f).ok()?.replace("\r\n", "\n");
                let prod = production(&f, &src);
                Some((f, prod))
            })
            .collect();

        // The signature of a `pub fn` / `pub async fn` named `name`, and
        // where it is, from production code only.
        let signature = |name: &str| -> Option<(String, String)> {
            for (file, src) in &files {
                for needle in [format!("pub async fn {name}("), format!("pub fn {name}(")] {
                    if let Some(at) = src.find(&needle) {
                        let rest = &src[at..];
                        let end = rest.find("{\n").unwrap_or(rest.len());
                        let line = src[..at].lines().count() + 1;
                        let rel = file.strip_prefix(manifest).unwrap_or(file);
                        return Some((
                            rest[..end].to_string(),
                            format!("{}", rel.display())
                                + &format!(" (near line {line} of its production text)"),
                        ));
                    }
                }
            }
            None
        };

        let mut found = 0usize;
        let mut bearing = 0usize;
        let mut offenders = Vec::new();
        for (name, class) in SURFACE {
            if *class == Class::Local {
                continue;
            }
            let sig = signature(name);
            if sig.is_some() {
                found += 1;
            }
            let returns = sig
                .as_ref()
                .and_then(|(s, _)| s.split_once("->").map(|(_, r)| r.to_ascii_lowercase()))
                .unwrap_or_default();
            let by_name = name.contains("transcript");
            let by_type = ["transcript", "preview::", "search::"]
                .iter()
                .any(|m| returns.contains(m));
            if !(by_name || by_type) {
                continue;
            }
            bearing += 1;
            if privacy::carries(name).is_some() || NO_TEXT.iter().any(|(n, _)| n == name) {
                continue;
            }
            let at = sig.map(|(_, at)| at).unwrap_or_else(|| "?".into());
            offenders.push(format!(
                "{name} ({at}) returns transcript text by its name or type but has no row in \
                 remote/privacy.rs TRANSCRIPT_TEXT -- add one (Whole or Fields), or add it to \
                 NO_TEXT here with why its answer holds no text"
            ));
        }
        for (name, _) in privacy::TRANSCRIPT_TEXT {
            if !SURFACE.iter().any(|(n, c)| n == name && *c != Class::Local) {
                offenders.push(format!(
                    "remote/privacy.rs TRANSCRIPT_TEXT lists `{name}`, which is not a remote \
                     command in remote/surface.rs SURFACE -- a stale row masks nothing"
                ));
            }
        }
        for (name, _) in NO_TEXT {
            if !SURFACE.iter().any(|(n, _)| n == name) {
                offenders.push(format!(
                    "NO_TEXT exempts `{name}`, which is no longer a command"
                ));
            }
        }

        // Self-guards: the scan found the commands' functions at all, and
        // saw the three transcript commands known today.
        assert!(
            found > 80,
            "found the signatures of only {found} remote commands; the `pub fn` scan is broken"
        );
        assert!(
            bearing >= 3,
            "saw only {bearing} transcript-bearing command(s); the markers are broken"
        );
        assert!(offenders.is_empty(), "{}", offenders.join("\n"));
    }

    /// A `Mirrors `rust::path::Type`` doc comment is a claim about the
    /// WIRE, and this holds it to one (#1288).
    ///
    /// # The defect
    ///
    /// `claude::subagent::PrLink` carried `#[serde(rename_all =
    /// "camelCase")]`, so it serialised `sessionId` / `firstSeenAt`,
    /// while `ClaudePrLink` in `src/types/pr.ts` -- whose own doc says
    /// "Mirrors `claude::subagent::PrLink`" -- declared `session_id` /
    /// `first_seen_at`. `PrDetailView` then read `l.session_id.slice(0,
    /// 8)` off `undefined` and every PR with a linked Claude session
    /// threw. It shipped in v7.1.0 and no test saw it, because every
    /// fixture hand-writes the TypeScript spelling: the suite asserted
    /// the frontend's BELIEF about the wire, never the wire.
    ///
    /// That is the founding observation of this module in its purest
    /// form. A TypeScript interface is an unchecked assertion about a
    /// Rust struct; `tsc` cannot see across the boundary, so the two
    /// sides can drift for a release with both halves green.
    ///
    /// # What is asserted
    ///
    /// For each TS interface whose doc comment names a Rust type, the
    /// Rust struct's fields are read, its serde container attribute is
    /// applied to derive the keys it ACTUALLY emits, and that key set
    /// must equal the interface's declared key set.
    ///
    /// # Derived, not enumerated
    ///
    /// The pairs are discovered from the `Mirrors` doc comments already
    /// in `src/types/`, so a new mirrored type is covered the moment
    /// someone writes the sentence this codebase already writes. A
    /// hand-listed set is the thing #844, #842 and #847 each proved
    /// cannot work.
    ///
    /// # What this cannot see, stated rather than glossed
    ///
    /// - **Only struct-to-interface pairs.** A Rust `enum` mirrored by a
    ///   TS union (`Subject`, `Locator`) has no field list to compare, so
    ///   it is skipped and counted as skipped. Those are checked by
    ///   reading, and the camelCase-on-both-sides pairs in
    ///   `claudemd::advice` were confirmed consistent by hand for #1288.
    /// - **Names, not types.** `number` against `u64` is not checked. The
    ///   defect class here is the KEY, which is what silently becomes
    ///   `undefined`.
    /// - **`#[serde(skip)]` and field-level `rename`** are honoured,
    ///   because ignoring them would report correct code as defective --
    ///   `Finding::rule` is `skip`ped and rightly absent from TypeScript.
    /// - **Optional TS members** (`pull_requests?:`) compare by name; the
    ///   `?` is stripped. Whether `Option<T>` and `?` agree is a
    ///   different question from whether the key is spelled the same.
    #[test]
    fn every_mirrored_type_agrees_with_its_rust_wire_spelling() {
        /// Rust type paths whose TS mirror is a union or alias rather
        /// than an interface with a field list, with why each is here.
        ///
        /// Named, not pattern-matched: an exemption nobody can read is
        /// how a guard quietly stops covering things.
        const NOT_STRUCTS: &[(&str, &str)] = &[
            (
                "claudemd::advice::Check",
                "enum; TS mirror is a string union",
            ),
            (
                "claudemd::advice::Subject",
                "tagged enum; TS mirror is a discriminated union",
            ),
            (
                "claudemd::advice::Locator",
                "tagged enum; TS mirror is a discriminated union",
            ),
            ("worktrees::model::Lock", "enum; TS mirror is a union"),
            ("ArtifactKind", "enum; TS mirror is a string union"),
        ];

        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let ts_dir = manifest.join("../src/types");
        let rust_root = manifest.join("src");

        // Every Rust source in this crate, concatenated once. The struct
        // is found by NAME across the tree rather than by resolving the
        // module path, because the doc comments spell the path several
        // ways (`claude::subagent::PrLink`, `RepoScan` in
        // `src-tauri/src/worktrees/scan.rs`) and a resolver that
        // understood only one spelling would silently skip the others.
        let mut rust_sources: Vec<(String, String)> = Vec::new();
        for f in rust_files(&rust_root) {
            let rel = f
                .strip_prefix(&rust_root)
                .unwrap_or(&f)
                .display()
                .to_string();
            if rel.contains("invariants.rs") {
                continue;
            }
            if let Ok(s) = std::fs::read_to_string(&f) {
                rust_sources.push((rel, s));
            }
        }
        assert!(
            rust_sources.len() > 20,
            "only {} Rust source(s) read; the crate walk is broken, not the code",
            rust_sources.len()
        );

        let mut ts_sources: Vec<(String, String)> = Vec::new();
        for e in std::fs::read_dir(&ts_dir).expect("src/types must be readable") {
            let p = e.expect("dir entry").path();
            if p.extension().and_then(|x| x.to_str()) != Some("ts") {
                continue;
            }
            let name = p
                .file_name()
                .and_then(|x| x.to_str())
                .unwrap_or("?")
                .to_string();
            if let Ok(s) = std::fs::read_to_string(&p) {
                ts_sources.push((name, s));
            }
        }
        assert!(
            !ts_sources.is_empty(),
            "no TypeScript type modules read from src/types; the scan is broken"
        );

        let mut checked = 0usize;
        let mut skipped = 0usize;
        let mut mismatched = Vec::new();

        for (ts_file, ts_src) in &ts_sources {
            for (iface, rust_ty, ts_keys) in mirrored_interfaces(ts_src) {
                if NOT_STRUCTS.iter().any(|(n, _)| rust_ty.ends_with(n)) {
                    skipped += 1;
                    continue;
                }
                // The interface's OWN name first, then the type its prose
                // names. `BoardPr`'s doc reads "Mirrors `MergedPr` so the
                // scoped outliers render through the SAME `Outliers`
                // component" -- a claim about component reuse, not about
                // the wire, and the Rust `BoardPr` repeats the same
                // sentence. Resolving that prose literally compared
                // `BoardPr` against `MergedPr`, which has no `author`, and
                // reported a correct pair as broken. The interface's own
                // name is the stronger signal whenever a struct carries it.
                let ts_name = iface.strip_prefix("Claude").unwrap_or(&iface);
                let Some((rust_file, rename_all, fields)) = find_struct(&rust_sources, &iface)
                    .or_else(|| find_struct(&rust_sources, ts_name))
                    .or_else(|| find_struct(&rust_sources, &rust_ty))
                else {
                    skipped += 1;
                    continue;
                };
                let wire: std::collections::BTreeSet<String> = fields
                    .iter()
                    .map(|(name, explicit)| match explicit {
                        Some(r) => r.clone(),
                        None if rename_all => to_camel(name),
                        None => name.clone(),
                    })
                    .collect();
                checked += 1;
                let declared: std::collections::BTreeSet<String> =
                    ts_keys.iter().cloned().collect();
                if wire != declared {
                    let only_rust: Vec<&String> = wire.difference(&declared).collect();
                    let only_ts: Vec<&String> = declared.difference(&wire).collect();
                    mismatched.push(format!(
                        "{ts_file}::{iface} (mirrors {rust_ty}, src/{rust_file}): \
                         Rust emits {only_rust:?} that TypeScript does not declare; \
                         TypeScript declares {only_ts:?} that Rust does not emit"
                    ));
                }
            }
        }

        // Guards the guard, and it is the whole reason this test can be
        // trusted: a scan that stopped matching the `Mirrors` sentence,
        // or the `interface` block, or the `struct` block, would compare
        // nothing at all and pass looking exactly like a clean run. That
        // failure mode is what #869 is about, and every other invariant
        // in this module carries the same floor.
        //
        // MEASURED at 7 struct pairs compared and 3 skipped today. Held
        // below 7 so deleting one mirrored type -- a legitimate change --
        // does not fail this, while losing sight of `src/types/pr.ts`
        // does. Verified by sabotage: breaking the `Mirrors` matcher
        // takes it to 0 and trips this assertion rather than passing
        // clean.
        assert!(
            checked >= 5,
            "only {checked} Rust/TypeScript struct pair(s) compared ({skipped} skipped); \
             the scan is broken, not the code. `ClaudePrLink` mirroring \
             `claude::subagent::PrLink` is one of them."
        );
        assert!(
            mismatched.is_empty(),
            "these TypeScript interfaces say they mirror a Rust type and declare different \
             wire keys than that type serialises:\n  {}\n\n\
             A `Mirrors` doc comment cannot enforce itself. #1288 shipped in v7.1.0 because \
             `PrLink` carried `rename_all = \"camelCase\"` and `ClaudePrLink` declared \
             snake_case, so `l.session_id` was `undefined` and every pull request with a \
             linked Claude session threw. `tsc` cannot see across the boundary and every \
             fixture hand-wrote the TypeScript spelling, so the whole suite was green \
             against a shape the backend never sent.\n\n\
             Fix the side that is wrong -- usually by matching the surrounding convention, \
             which for `src/types/pr.ts` is snake_case -- rather than silencing this.",
            mismatched.join("\n  ")
        );
    }

    /// serde's `camelCase` rename, for one field name.
    ///
    /// The real rule for a snake_case Rust identifier: split on `_`,
    /// capitalise every segment but the first. serde does more for
    /// identifiers that are not snake_case, and nothing in this tree is.
    fn to_camel(name: &str) -> String {
        let mut out = String::new();
        for (i, part) in name.split('_').enumerate() {
            if i == 0 {
                out.push_str(part);
                continue;
            }
            let mut c = part.chars();
            if let Some(f) = c.next() {
                out.extend(f.to_uppercase());
                out.push_str(c.as_str());
            }
        }
        out
    }

    /// Every `export interface NAME` in `src` whose doc comment names a
    /// Rust type, with that type path and the interface's member names.
    ///
    /// Returns `(interface, rust path, keys)`. The doc comment is the
    /// run of `///` lines immediately above the `export interface` line,
    /// which is how every type in `src/types/` is written.
    fn mirrored_interfaces(src: &str) -> Vec<(String, String, Vec<String>)> {
        let lines: Vec<&str> = src.lines().collect();
        let mut out = Vec::new();
        for (i, line) in lines.iter().enumerate() {
            let Some(rest) = line.trim_start().strip_prefix("export interface ") else {
                continue;
            };
            let Some(iface) = rest.split_whitespace().next() else {
                continue;
            };
            let iface = iface.trim_end_matches('{').to_string();
            if iface.is_empty() {
                continue;
            }
            // Walk UP the contiguous `///` block for the `Mirrors`
            // sentence. It is not always the first line: several read
            // "One pull request a session produced (#1132). Mirrors ...".
            let mut doc = String::new();
            let mut j = i;
            while j > 0 {
                let prev = lines[j - 1].trim_start();
                if !prev.starts_with("///") {
                    break;
                }
                let text = prev.strip_prefix("///").unwrap_or(prev).trim();
                doc = format!("{text} {doc}");
                j -= 1;
            }
            let Some(rust_ty) = mirrors_target(&doc) else {
                continue;
            };
            // The member names, to the interface's closing brace at
            // column zero. Only top-level `name:` / `name?:` lines: a
            // nested object literal's keys are indented further and are
            // not wire keys of THIS interface.
            let mut keys = Vec::new();
            for l in lines.iter().skip(i + 1) {
                if l.starts_with('}') {
                    break;
                }
                let t = l.trim_start();
                if t.starts_with("///") || t.starts_with("//") || t.is_empty() {
                    continue;
                }
                // Two spaces exactly: a top-level member of the block.
                if !l.starts_with("  ") || l.starts_with("   ") {
                    continue;
                }
                let Some(colon) = t.find(':') else { continue };
                let name = t[..colon].trim().trim_end_matches('?');
                if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                    continue;
                }
                keys.push(name.to_string());
            }
            if keys.is_empty() {
                continue;
            }
            out.push((iface, rust_ty, keys));
        }
        out
    }

    /// The Rust type path a `Mirrors `X`` doc comment names, if any.
    ///
    /// Matches the two spellings in the tree: `Mirrors `path::Type`` and
    /// `Mirrors `Type` in `src-tauri/...``. A trailing `::field` form
    /// (`Mirrors `Repo::default_ref``) names a FIELD, not a type, and is
    /// rejected by the same rule that finds the struct: no `struct
    /// default_ref` exists, so it falls out as skipped.
    fn mirrors_target(doc: &str) -> Option<String> {
        let at = doc.find("Mirrors `")?;
        let rest = &doc[at + "Mirrors `".len()..];
        let end = rest.find('`')?;
        let ty = rest[..end].trim();
        if ty.is_empty() {
            return None;
        }
        Some(ty.to_string())
    }

    /// The named struct's file, whether it carries a container
    /// `rename_all = "camelCase"`, and its public fields.
    ///
    /// `ty` is the path the doc comment wrote, in any of the spellings
    /// the tree uses: `claude::subagent::PrLink`, or a bare `RepoScan`
    /// whose sentence names the file separately. The MODULE PATH is
    /// honoured, not just the last segment -- resolving by bare name
    /// alone matched `claudemd::advice::Finding` against an unrelated
    /// `Finding` in `confighealth.rs` and reported four correct types as
    /// defects, which is the precise way a guard becomes noise and gets
    /// switched off.
    ///
    /// A path whose module segments do not appear in the file's own path
    /// is NOT a match, so an ambiguous bare name resolves only when
    /// exactly one struct in the tree carries it.
    ///
    /// Each field is `(name, explicit rename)`. `#[serde(skip)]` fields
    /// are dropped: they are deliberately not on the wire.
    #[allow(clippy::type_complexity)]
    fn find_struct(
        sources: &[(String, String)],
        ty: &str,
    ) -> Option<(String, bool, Vec<(String, Option<String>)>)> {
        let mut segs: Vec<&str> = ty.split("::").collect();
        let name = segs.pop()?;
        let needle = format!("pub struct {name} {{");

        // Candidates: every file declaring a struct of this name whose
        // path is consistent with the doc's module segments. `mod.rs`
        // and a file named for the module both satisfy a segment, which
        // is how `claudemd::advice::Finding` reaches
        // `claudemd/advice/mod.rs`.
        let mut hits: Vec<&(String, String)> = Vec::new();
        for entry in sources {
            if !entry.1.contains(&needle) {
                continue;
            }
            let path = entry.0.replace('\\', "/");
            if segs.iter().all(|seg| {
                path.split('/')
                    .any(|c| c == *seg || c == format!("{seg}.rs").as_str())
            }) {
                hits.push(entry);
            }
        }
        // Ambiguous: two structs of this name equally consistent with
        // the path. Reporting either would be a guess, so it is skipped
        // and counted rather than compared against a coin flip.
        if hits.len() != 1 {
            return None;
        }
        for (file, src) in hits {
            let Some(at) = src.find(&needle) else {
                continue;
            };
            // The attribute block directly above the `pub struct` line.
            let head = &src[..at];
            let attrs: String = head
                .lines()
                .rev()
                .take_while(|l| {
                    let t = l.trim_start();
                    t.starts_with('#') || t.starts_with("///") || t.starts_with("//")
                })
                .collect::<Vec<_>>()
                .join("\n");
            let rename_all = attrs
                .lines()
                .filter(|l| l.trim_start().starts_with("#["))
                .any(|l| l.contains("rename_all = \"camelCase\""));

            let body_start = at + needle.len();
            let rel = &src[body_start..];
            let end = rel.find("\n}")?;
            let body = &rel[..end];

            let mut fields = Vec::new();
            let mut pending: Option<String> = None;
            let mut skip = false;
            for l in body.lines() {
                let t = l.trim_start();
                if t.starts_with("#[") {
                    if t.contains("serde(skip)") || t.contains("serde(skip_serializing)") {
                        skip = true;
                    }
                    if let Some(r) = t.find("rename = \"") {
                        let after = &t[r + "rename = \"".len()..];
                        if let Some(q) = after.find('"') {
                            pending = Some(after[..q].to_string());
                        }
                    }
                    continue;
                }
                let Some(field) = t.strip_prefix("pub ") else {
                    continue;
                };
                let Some(colon) = field.find(':') else {
                    continue;
                };
                let fname = field[..colon].trim();
                if fname.is_empty() || !fname.chars().all(|c| c.is_alphanumeric() || c == '_') {
                    continue;
                }
                if !skip {
                    fields.push((fname.to_string(), pending.clone()));
                }
                pending = None;
                skip = false;
            }
            if fields.is_empty() {
                continue;
            }
            return Some((file.clone(), rename_all, fields));
        }
        None
    }

    // ---- Invariant: no test reaches the real home directory (#1535) ------

    /// The functions allowed to read the home directory from the process
    /// environment, as `(file, fn, why)`. Everything else goes through
    /// `auth::home_dir`, which a test build answers from a fixture.
    ///
    /// Each entry must still match something, so one cannot outlive the
    /// code it excuses.
    const HOME_READERS: &[(&str, &str, &str)] = &[
        (
            "src-tauri/auth.rs",
            "env_home",
            "THE resolver. `home_dir` calls it only outside a test build.",
        ),
        (
            "src-tauri/auth.rs",
            "user_fallback_dirs",
            "Windows `USERPROFILE` for where winget and Scoop put `gh`: \
             read-only PATH candidates, never under `.claude`.",
        ),
    ];

    /// Spellings that resolve the home directory around `auth::home_dir`:
    /// the environment variables themselves, and the crates and the `std`
    /// function that read them.
    const HOME_TOKENS: &[&str] = &[
        "\"HOME\"",
        "\"USERPROFILE\"",
        "env::home_dir",
        "dirs::",
        "dirs_next::",
        "home::home_dir",
        "directories::",
    ];

    /// Calls that write, as an `#[ignore]` probe reaching the real home
    /// might spell them (#1554): the filesystem's, and the store's --
    /// `open_db` migrates the file it opens, so it is a write too.
    ///
    /// Matched in the probe and statically named same-file helpers (#1571).
    /// This is a bounded source guard, not a Rust effect system: see the
    /// limitations on `no_test_resolves_the_real_home_directory`.
    const PROBE_WRITES: &[&str] = &[
        "fs::write(",
        "File::create(",
        "OpenOptions",
        "create_dir(",
        "create_dir_all(",
        "remove_file(",
        "remove_dir(",
        "remove_dir_all(",
        "fs::rename(",
        "fs::copy(",
        "set_permissions(",
        "open_db(",
        ".execute(",
        ".execute_batch(",
        "set(&conn",
        "settings::set(",
        "Command::new(",
        "subprocess::background(",
    ];

    /// Audited effects, keyed by file, ROOT PROBE, owning function and API.
    /// SQL targets a probe-owned database; existing Git queries are read-only.
    /// These are review exceptions, not a dataflow proof. A changed destination
    /// or Git argv still requires review. Every tuple must match live source.
    const PROBE_AUDITED_EFFECTS: &[(&str, &str, &str, &str, &str)] = &[
        (
            "src-tauri/claude/search.rs",
            "real_corpus",
            "remove_index_rows",
            ".execute(",
            "removes FTS rows only through the caller's probe-owned TempDir database connection",
        ),
        (
            "src-tauri/claude/search.rs",
            "real_corpus",
            "index_pass_controlled",
            ".execute(",
            "indexes only through the caller's probe-owned TempDir database connection",
        ),
        (
            "src-tauri/claude/search.rs",
            "real_corpus",
            "real_corpus",
            ".execute_batch(",
            "checkpoints the probe-owned TempDir database",
        ),
        (
            "src-tauri/claudemd/advice/transcripts.rs",
            "real_corpus",
            "store_rows",
            ".execute(",
            "db() creates the probe-owned in-memory database",
        ),
        (
            "src-tauri/store/settings.rs",
            "live_settings_round_trip",
            "round_trip_on_a_copy",
            "fs::copy(",
            "copies real database files into a TempDir; opens and writes only the copy",
        ),
        (
            "src-tauri/store/settings.rs",
            "live_settings_round_trip",
            "round_trip_on_a_copy",
            "open_db(",
            "copies real database files into a TempDir; opens and writes only the copy",
        ),
        (
            "src-tauri/store/settings.rs",
            "live_settings_round_trip",
            "round_trip_on_a_copy",
            "set(&conn",
            "copies real database files into a TempDir; opens and writes only the copy",
        ),
        (
            "src-tauri/store/settings.rs",
            "live_settings_round_trip",
            "set",
            ".execute(",
            "connection came from round_trip_on_a_copy, never the original database",
        ),
        (
            "src-tauri/docker/origin.rs",
            "live_origin_resolves_real_tags",
            "resolve_in_repo",
            "subprocess::background(",
            "audited git cat-file, log and merge-base queries; no modifying subcommands",
        ),
        (
            "src-tauri/worktrees/scan.rs",
            "live_scan_classifies_real_worktrees",
            "git_output_with",
            "Command::new(",
            "audited read-only scan Git queries; generic wrapper itself is not a read-only proof",
        ),
        (
            "src-tauri/worktrees/scan.rs",
            "live_sidebar_versus_rollup_counts",
            "git_output_with",
            "Command::new(",
            "audited read-only scan Git queries; generic wrapper itself is not a read-only proof",
        ),
        (
            "src-tauri/worktrees/scan.rs",
            "live_cost_of_sizing_every_repo",
            "git_output_with",
            "Command::new(",
            "audited read-only scan Git queries; generic wrapper itself is not a read-only proof",
        ),
    ];

    /// Whether `line` contains `token` as a whole path segment: `dirs::`
    /// must not match `scan_dirs::`, which is a module in this tree.
    fn has_token(line: &str, token: &str) -> bool {
        line.match_indices(token).any(|(at, _)| {
            !token.starts_with(|c: char| c.is_alphanumeric())
                || !line[..at]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_')
        })
    }

    /// The line spans `[fn line, end)` of every `#[ignore]` test in
    /// `lines`, whichever side of `#[test]` the `#[ignore]` is on.
    fn ignored_test_spans(lines: &[&str]) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        for (i, line) in lines.iter().enumerate() {
            let t = line.trim_start();
            if t != "#[test]" && !t.starts_with("#[tokio::test") {
                continue;
            }
            let Some(fn_at) = (i + 1..lines.len().min(i + 6)).find(|j| {
                let l = lines[*j].trim_start();
                l.starts_with("fn ") || l.starts_with("async fn ")
            }) else {
                continue;
            };
            let above = (0..i)
                .rev()
                .take_while(|j| lines[*j].trim_start().starts_with("#["));
            let ignored = (i + 1..fn_at)
                .chain(above)
                .any(|j| lines[j].trim_start().starts_with("#[ignore"));
            if ignored {
                let indent = lines[fn_at].len() - lines[fn_at].trim_start().len();
                out.push((fn_at, item_end(lines, fn_at, indent)));
            }
        }
        out
    }

    /// Every line of `src` (the file at `rel`) that breaks the rule, and
    /// the [`HOME_READERS`] entries it used. See
    /// [`no_test_resolves_the_real_home_directory`].
    fn home_offenders(
        rel: &str,
        src: &str,
        used: &mut std::collections::BTreeSet<(
            &'static str,
            &'static str,
            &'static str,
            &'static str,
        )>,
    ) -> (Vec<String>, usize) {
        // `\r\n` first: the spans are found line by line.
        let src = src.replace("\r\n", "\n");
        let lines: Vec<&str> = src.lines().collect();
        let functions: Vec<_> = lines
            .iter()
            .enumerate()
            .filter_map(|(i, line)| {
                if is_comment(line) {
                    return None;
                }
                fn_declared(line)?;
                let (name, first, last) = fn_around(&lines, i)?;
                (first == i).then(|| (format!("{name}("), first, last))
            })
            .collect();
        let ignored = ignored_test_spans(&lines);
        let in_ignored = |n: usize| ignored.iter().any(|(a, b)| (*a..*b).contains(&n));
        let mut out = Vec::new();
        // An `#[ignore]` probe may READ the real home, never write it
        // (#1554). One that reaches the real home -- the opt-in, or a
        // home token read directly -- is flagged for any write API in
        // its body and directly named same-file helpers.
        for &(a, b) in &ignored {
            let code = || (a..b).filter(|&n| !is_comment(lines[n]));
            let real = code().any(|n| {
                lines[n].contains("real_for_a_live_probe")
                    || HOME_TOKENS.iter().any(|t| has_token(lines[n], t))
            });
            if !real {
                continue;
            }
            let probe = fn_declared(lines[a]).unwrap_or("");
            let mut pending = vec![(a, b)];
            let mut visited = std::collections::BTreeSet::new();
            while let Some((start, end)) = pending.pop() {
                if !visited.insert(start) {
                    continue;
                }
                let owner = fn_declared(lines[start]).unwrap_or(probe);
                for (n, line) in lines.iter().enumerate().take(end).skip(start) {
                    if is_comment(line) {
                        continue;
                    }
                    let compact: String = line.chars().filter(|c| !c.is_whitespace()).collect();
                    for w in PROBE_WRITES.iter().filter(|w| has_token(&compact, w)) {
                        if let Some(&(f, root, g, api, _)) =
                            PROBE_AUDITED_EFFECTS.iter().find(|(f, root, g, t, _)| {
                                *f == rel && *root == probe && *g == owner && t == w
                            })
                        {
                            used.insert((f, root, g, api));
                        } else {
                            out.push(format!(
                                "{rel}:{}: `{w}` in `{owner}`, reachable from real-home probe \
                                 `{probe}`; audit the write destination: {}",
                                n + 1,
                                line.trim()
                            ));
                        }
                    }
                    // Follow statically named functions in this source file.
                    // Methods, cross-module resolution, aliases and callbacks are
                    // not a call graph this textual guard can prove (see below).
                    let calls = if n == start {
                        compact.split_once('{').map_or("", |(_, body)| body)
                    } else {
                        &compact
                    };
                    for (token, first, last) in &functions {
                        let called = calls.match_indices(token.as_str()).any(|(at, _)| {
                            at == 0
                                || !calls[..at].chars().next_back().is_some_and(|c| {
                                    c.is_alphanumeric() || c == '_' || c == '.' || c == ':'
                                })
                        });
                        if called {
                            pending.push((*first, *last));
                        }
                    }
                }
            }
        }

        for (n, line) in lines.iter().enumerate() {
            if is_comment(line) || in_ignored(n) {
                continue;
            }
            if line.contains("real_for_a_live_probe") && !line.contains("fn real_for_a_live_probe")
            {
                out.push(format!(
                    "{rel}:{}: the real home, outside an #[ignore] test: {}",
                    n + 1,
                    line.trim()
                ));
                continue;
            }
            if !HOME_TOKENS.iter().any(|t| has_token(line, t)) {
                continue;
            }
            // The shared lookup (#1555). This scan used to carry its own,
            // because `enclosing_fn` then missed `pub(crate) fn`:
            // sabotaging `claudemd::home` was reported as the function
            // above it. A line in no function is `<none>`, which can only
            // fail to match an allowlist entry -- a false positive, never a
            // silent pass.
            let name = fn_around(&lines, n).map_or("<none>", |(name, _, _)| name);
            if let Some(&(f, g, _)) = HOME_READERS
                .iter()
                .find(|(f, g, _)| *f == rel && *g == name)
            {
                used.insert((f, g, "", ""));
                continue;
            }
            out.push(format!("{rel}:{}: in `{name}`: {}", n + 1, line.trim()));
        }
        (out, ignored.len())
    }

    /// No test resolves the developer's real home directory, so none can
    /// reach the real `~/.claude` (#1535).
    ///
    /// # The defect
    ///
    /// `sessions::detail()` tests read the REAL `~/.claude/sessions`, so
    /// they passed or failed on whatever was running (#1315 hit it), and a
    /// machine-dependent test in the merge queue can burn a release commit
    /// (#1048). Looking for the rest found 51 tests reaching the real home
    /// through `auth::home_dir` -- the registry, the transcript corpus
    /// through the handoff consumer -- and 203 more through
    /// `claudemd::home`'s own `$HOME` read. Two wrote there: a tilde test
    /// made and removed a directory in the real home, and the Poetry
    /// removal tests made venvs and symlinks in the real cache and removed
    /// them by computed path, the shape of the 2026-09-27 incident.
    ///
    /// # Why the rule is at the resolver and not at each test
    ///
    /// A source scan cannot follow a call, and every one of those tests
    /// reached the home indirectly -- `consume` walks the corpus, `detail`
    /// reads the registry. So `auth::home_dir` answers a per-thread
    /// FIXTURE home in a test build, `None` unless the test set one. That
    /// holds whatever the call chain. Two tests then check the two things
    /// that would defeat it, the first in `a_test_build_has_no_real_home`:
    ///
    /// 1. **Runtime**: the resolver and the paths derived from it -- the
    ///    registry, the corpus, the global `CLAUDE.md`'s home, the Poetry
    ///    cache -- are absent here, and follow a fixture home when one is
    ///    set. Asserting the derived paths is what shows they go THROUGH
    ///    the resolver rather than around it.
    /// 2. **Source**: nothing reads the home directory around the
    ///    resolver -- the `HOME` or `USERPROFILE` variables, `dirs::`,
    ///    `home::home_dir`, `std::env::home_dir` -- except the functions
    ///    in [`HOME_READERS`], each with its reason. An `#[ignore]` test
    ///    is exempt: a person runs it on purpose to measure this machine,
    ///    never CI or the merge queue. The opt-in that gives such a probe
    ///    the real home, `test_home::real_for_a_live_probe`, may appear
    ///    ONLY in an `#[ignore]` test. And such a probe may only READ:
    ///    one that reaches the real home and writes in its own body or a
    ///    directly named same-file helper is flagged (#1554, #1571), because `store::settings`' probe once overwrote
    ///    a setting in the owner's app database and restored it after an
    ///    assertion that could panic.
    ///
    /// # What it cannot see
    ///
    /// - **A read spelled some other way**: the variable name built at
    ///   runtime or held in a `const`, `std::env::vars()` iterated, or a
    ///   hard-coded absolute path. Only the spellings above are matched.
    /// - **A home on another thread.** A thread the code under test spawns
    ///   sees no home rather than the fixture. That fails safe -- nothing
    ///   real is reached -- but such a test sees "no home", not its
    ///   fixture.
    /// - **Cross-module, method, aliased or dynamic helper calls.** We follow
    ///   direct unqualified function calls within the same file, terminating
    ///   cycles, and flag known writes and Command launches on those paths.
    ///   This is not Rust name resolution or an arbitrary read-only proof.
    ///   Unknown APIs, function pointers and macros can still hide effects.
    ///   Existing write exceptions name the owning helper and API after an
    ///   audit of its TempDir destination; they do not exempt other APIs.
    /// - **The allowlisted readers' callers.** A test reaching
    ///   `auth::user_fallback_dirs` still reads real PATH candidate
    ///   directories on Windows. Read-only, and nothing under `.claude`.
    /// - **Other crates' tests at runtime.** The source half reads
    ///   `src-mobile` and the step-up crate as text; neither resolves a
    ///   home today.
    ///
    /// PROVEN BY SABOTAGE, both directions: see
    /// `the_home_scan_flags_each_bypass_and_nothing_safe`, and the PR for
    /// #1535 for the sabotage of the live tree.
    #[test]
    fn no_test_resolves_the_real_home_directory() {
        // 2. Source. The runtime half is
        // `a_test_build_has_no_real_home`, a separate test so that each
        // half can be seen failing on its own: on a machine with a real
        // Poetry cache, a bypass in `cache_dir` trips the runtime check
        // first and would otherwise hide whether this one sees it.
        let mut used = std::collections::BTreeSet::new();
        let mut offenders = Vec::new();
        let (mut files, mut ignored) = (0usize, 0usize);
        for (crate_name, root) in crate_roots() {
            for file in rust_files(&root) {
                let rel = file
                    .strip_prefix(&root)
                    .unwrap_or(&file)
                    .display()
                    .to_string();
                // Skipped by PATH: this file names every token in prose
                // and in its fixtures.
                if rel.contains("invariants.rs") {
                    continue;
                }
                let Ok(src) = std::fs::read_to_string(&file) else {
                    continue;
                };
                // `/` whatever the platform, so the allowlist matches on
                // Windows too.
                let rel = format!("{crate_name}/{}", rel.replace('\\', "/"));
                let (found, n) = home_offenders(&rel, &src, &mut used);
                offenders.extend(found);
                ignored += n;
                files += 1;
            }
        }
        // Self-guards: a walk that read nothing, or an `#[ignore]` matcher
        // that found none, would pass while exempting or checking nothing
        // -- 51 ignored tests and 181 files existed when this was written.
        assert!(files > 150, "read only {files} files");
        assert!(ignored >= 40, "found only {ignored} #[ignore] tests");
        let stale: Vec<_> = HOME_READERS
            .iter()
            .map(|&(f, g, _)| (f, g, "", ""))
            .chain(
                PROBE_AUDITED_EFFECTS
                    .iter()
                    .map(|&(f, root, g, api, _)| (f, root, g, api)),
            )
            .filter(|entry| !used.contains(entry))
            .collect();
        assert!(
            stale.is_empty(),
            "these home/effect exceptions no longer match; delete them: {stale:?}"
        );
        assert!(
            offenders.is_empty(),
            "the home directory is resolved around `auth::home_dir`, which a \
             test build answers from a fixture (#1535). Call \
             `crate::auth::home_dir()` instead -- in a test, set a fixture \
             home with `crate::auth::test_home::set(tempdir)`. A probe that \
             must measure this machine belongs in an `#[ignore]` test, with \
             `test_home::real_for_a_live_probe()`. Offending lines:\n  {}",
            offenders.join("\n  ")
        );
    }

    /// The runtime half of [`no_test_resolves_the_real_home_directory`]:
    /// in a test build the resolver answers no home, the paths derived
    /// from it are absent too, and they follow a fixture home when one is
    /// set -- which is what shows they go THROUGH the resolver.
    #[test]
    fn a_test_build_has_no_real_home() {
        use crate::claude::{liveness, transcript};

        // The runtime half; see the doc.
        assert_eq!(
            crate::auth::home_dir(),
            None,
            "a test build must have no home unless the test sets one"
        );
        assert_eq!(crate::claudemd::home(), None);
        assert_eq!(liveness::registry_dir(), None);
        assert_eq!(transcript::projects_dir(), None);
        assert_eq!(crate::caches::poetry::cache_dir(), None);
        let fixture = tempfile::TempDir::new().unwrap();
        {
            let _home = crate::auth::test_home::set(fixture.path());
            let claude = fixture.path().join(".claude");
            assert_eq!(liveness::registry_dir(), Some(claude.join("sessions")));
            assert_eq!(transcript::projects_dir(), Some(claude.join("projects")));
            assert_eq!(crate::claudemd::home(), Some(fixture.path().to_path_buf()));
        }
        assert_eq!(
            crate::auth::home_dir(),
            None,
            "the fixture home is dropped with its guard"
        );
    }

    /// The scan behind [`no_test_resolves_the_real_home_directory`],
    /// against fixtures: it flags each bypass, and stays silent on each
    /// safe shape -- including under CRLF.
    #[test]
    fn the_home_scan_flags_each_bypass_and_nothing_safe() {
        let fixture = "\
fn production_reader() -> Option<String> {
    std::env::var(\"HOME\").ok()
}

fn via_a_crate() {
    let _ = dirs::home_dir();
}

pub(crate) fn env_home() -> Option<String> {
    std::env::var(\"USERPROFILE\").ok()
}

fn safe() {
    // std::env::var(\"HOME\") in a comment is a mention
    let _ = crate::auth::home_dir();
    let _ = crate::worktrees::scan_dirs::x();
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_plain_test() {
        let _ = std::env::var_os(\"HOME\");
    }

    #[test]
    fn a_plain_test_opting_in() {
        let _home = crate::auth::test_home::real_for_a_live_probe();
    }

    #[test]
    #[ignore = \"a live probe\"]
    fn a_probe() {
        let _home = crate::auth::test_home::real_for_a_live_probe();
        let _ = std::env::var(\"HOME\");
    }

    #[ignore]
    #[test]
    fn a_probe_ignored_above() {
        let _ = std::env::var(\"HOME\");
    }
}
";
        for src in [fixture.to_string(), fixture.replace('\n', "\r\n")] {
            let mut used = std::collections::BTreeSet::new();
            let (found, ignored) = home_offenders("src-tauri/auth.rs", &src, &mut used);
            assert_eq!(ignored, 2, "both #[ignore] placements are found");
            let lines: Vec<&str> = found.iter().map(|f| f.split(':').nth(1).unwrap()).collect();
            // Flagged: the production read (2), the crate (6), the plain
            // test (23) and its opt-in (28). Silent: the allowlisted
            // `env_home` (10), the comment and the safe calls (14-16), and
            // both probes.
            assert_eq!(lines, ["2", "6", "23", "28"], "{found:#?}");
            assert!(used.contains(&("src-tauri/auth.rs", "env_home", "", "")));
        }
        // The allowlist is by file AND function: the same `env_home`
        // elsewhere is flagged.
        let mut used = std::collections::BTreeSet::new();
        let (found, _) = home_offenders("src-tauri/other.rs", fixture, &mut used);
        assert!(
            found.iter().any(|f| f.contains("in `env_home`")),
            "{found:#?}"
        );
        assert!(used.is_empty());
    }

    /// An `#[ignore]` probe that reaches the real home is flagged for a
    /// write in its body, and one that only reads, or writes without the
    /// real home, is not (#1554).
    #[test]
    fn the_home_scan_flags_a_live_probe_that_writes() {
        let fixture = "\
#[cfg(test)]
mod tests {
    #[test]
    #[ignore]
    fn writes_through_the_opt_in() {
        let _home = crate::auth::test_home::real_for_a_live_probe();
        // std::fs::remove_file(p) in a comment is a mention
        std::fs::write(p, b\"x\").unwrap();
    }

    #[test]
    #[ignore]
    fn writes_through_the_variable() {
        let home = std::env::var(\"HOME\").unwrap();
        let conn = open_db(&path).unwrap();
        conn.execute(\"DELETE FROM settings\", []).unwrap();
    }

    #[test]
    #[ignore]
    fn only_reads() {
        let _home = crate::auth::test_home::real_for_a_live_probe();
        let _ = std::fs::read_to_string(p);
        let (a, b) = round_trip_on_a_copy(&real);
    }

    #[test]
    #[ignore]
    fn writes_with_no_real_home() {
        let t = tempfile::TempDir::new().unwrap();
        std::fs::write(t.path().join(\"x\"), b\"x\").unwrap();
    }
}
";
        for src in [fixture.to_string(), fixture.replace('\n', "\r\n")] {
            let mut used = std::collections::BTreeSet::new();
            let (found, ignored) = home_offenders("src-tauri/x.rs", &src, &mut used);
            assert_eq!(ignored, 4);
            let lines: Vec<&str> = found.iter().map(|f| f.split(':').nth(1).unwrap()).collect();
            // The opt-in's write (8), and the variable's `open_db` (15)
            // and `execute` (16). Not the comment (7), not the reader, not
            // the probe that never reaches the real home.
            assert_eq!(lines, ["8", "15", "16"], "{found:#?}");
        }
    }

    #[test]
    fn live_probe_scan_follows_local_helpers_and_command_wrappers() {
        let fixture = r#"
#[test]
#[ignore]
fn probe() {
    let _home = crate::auth::test_home::real_for_a_live_probe();
    first();
    command_wrapper();
    safe_reader();
}
fn first() {
    second();
}
fn second() {
    first(); // a cycle must terminate
    std::fs::remove_file(path).unwrap();
}
fn command_wrapper() {
    std::process::Command::new("sh").arg("-c").arg("rm file").status();
}
fn safe_reader() {
    std::fs::read_to_string(path).unwrap();
    // std::fs::write(path, bytes); is only a comment
}
fn unreachable_writer() {
    std::fs::write(path, bytes).unwrap();
}
"#;
        for src in [fixture.to_string(), fixture.replace('\n', "\r\n")] {
            let (found, _) = home_offenders("src-tauri/x.rs", &src, &mut Default::default());
            assert_eq!(found.len(), 2, "{found:#?}");
            assert!(
                found.iter().any(|s| s.contains("remove_file")),
                "{found:#?}"
            );
            assert!(found.iter().any(|s| s.contains("Command")), "{found:#?}");
        }
    }

    #[test]
    fn probe_effect_exceptions_are_scoped_to_root_helper_and_api() {
        let fixture = r#"
#[test]
#[ignore]
fn live_settings_round_trip() {
    let _home = crate::auth::test_home::real_for_a_live_probe();
    round_trip_on_a_copy();
}
fn round_trip_on_a_copy() {
    std::fs::copy(from, copy.path().join("db"));
}
"#;
        let file = "src-tauri/store/settings.rs";
        let scan = |src: &str| home_offenders(file, src, &mut Default::default()).0;
        assert!(scan(fixture).is_empty());
        // Same helper/API under a different probe must be reviewed afresh.
        assert_eq!(
            scan(&fixture.replace("live_settings_round_trip", "different_probe")).len(),
            1
        );
        // The approved copy does not bless deletion or a shell command.
        for call in [
            "std::fs::remove_file(from);",
            "std::process::Command::new(\"sh\");",
            "crate::subprocess::background(\"sh\");",
        ] {
            let changed =
                fixture.replace("    std::fs::copy(from, copy.path().join(\"db\"));", call);
            assert_eq!(scan(&changed).len(), 1, "{changed}");
        }
        assert_eq!(
            scan(&fixture.replace("round_trip_on_a_copy", "other_helper")).len(),
            1
        );
        let extra = fixture.replace(
            "std::fs::copy(from, copy.path().join(\"db\"));",
            "std::fs::copy(from, copy.path().join(\"db\")); std::fs::remove_file(from);",
        );
        assert_eq!(
            scan(&extra).len(),
            1,
            "an allowed effect must not mask another on the same line"
        );
    }

    // ---- Invariant: no test names a path in the shared temp dir (#1554) --

    /// Mask Rust comments and literals while preserving byte offsets and lines.
    /// Needed here because fixtures often mention the forbidden API as text.
    fn temp_guard_code(src: &str) -> String {
        let bytes = src.as_bytes();
        let mut code = bytes.to_vec();
        let mut i = 0;
        while i < bytes.len() {
            let start = i;
            if bytes[i..].starts_with(b"//") {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            } else if bytes[i..].starts_with(b"/*") {
                i += 2;
                let mut depth = 1;
                while i < bytes.len() && depth > 0 {
                    if bytes[i..].starts_with(b"/*") {
                        depth += 1;
                        i += 2;
                    } else if bytes[i..].starts_with(b"*/") {
                        depth -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
            } else if bytes[i] == b'r' && {
                let mut quote = i + 1;
                while bytes.get(quote) == Some(&b'#') {
                    quote += 1;
                }
                bytes.get(quote) == Some(&b'"')
            } {
                let mut quote = i + 1;
                while bytes.get(quote) == Some(&b'#') {
                    quote += 1;
                }
                let end = format!("\"{}", "#".repeat(quote - i - 1));
                i = src[quote + 1..]
                    .find(&end)
                    .map_or(bytes.len(), |at| quote + 1 + at + end.len());
            } else if bytes[i] == b'"' {
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i = (i + 2).min(bytes.len());
                    } else if bytes[i] == b'"' {
                        i += 1;
                        break;
                    } else {
                        i += 1;
                    }
                }
            } else if bytes[i] == b'\''
                && (bytes.get(i + 1) == Some(&b'\\')
                    || src[i + 1..]
                        .chars()
                        .next()
                        .is_some_and(|c| bytes.get(i + 1 + c.len_utf8()) == Some(&b'\'')))
            {
                // A character literal, not a lifetime such as 'static.
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i = (i + 2).min(bytes.len());
                    } else if bytes[i] == b'\'' {
                        i += 1;
                        break;
                    } else {
                        i += 1;
                    }
                }
            } else {
                // Skip a whole UTF-8 character so string slicing stays valid.
                i += src[i..].chars().next().unwrap().len_utf8();
                continue;
            }
            for b in &mut code[start..i] {
                if *b != b'\n' {
                    *b = b' ';
                }
            }
        }
        String::from_utf8(code).expect("masked complete literals and comments")
    }

    /// Test lines that call or import the shared temp root, or take a qualified
    /// reference to it. Bare bindings are forbidden before a later join can hide
    /// their origin; an owned TempDir variable may still be named `temp_dir`.
    fn shared_temp_offenders(rel: &str, lines: &[&str], mask: &[bool]) -> Vec<String> {
        let code = temp_guard_code(&lines.join("\n"));
        let tokens: Vec<_> = regex::Regex::new(r"[\p{L}_][\p{L}\p{N}_]*|::|[^\s]")
            .unwrap()
            .find_iter(&code)
            .map(|m| (m.as_str(), m.start()))
            .collect();
        let mut found = std::collections::BTreeSet::new();
        let mut in_use = false;
        for (i, &(token, offset)) in tokens.iter().enumerate() {
            if token == "use" {
                in_use = true;
            }
            if token == ";" {
                in_use = false;
            }
            if token != "temp_dir" {
                continue;
            }
            let previous = i.checked_sub(1).map(|n| tokens[n].0);
            let next = tokens.get(i + 1).map(|t| t.0);
            if in_use || previous == Some("::") || next == Some("(") {
                let line = code[..offset].bytes().filter(|b| *b == b'\n').count();
                if mask.get(line).copied().unwrap_or(false) {
                    found.insert(line);
                }
            }
        }
        found
            .into_iter()
            .map(|n| format!("{rel}:{}: {}", n + 1, lines[n].trim()))
            .collect()
    }

    /// No test builds a path in the SHARED temp directory (#1554).
    ///
    /// # The defect
    ///
    /// Tests named fixtures `temp_dir().join("headstate-…-917")` and
    /// cleaned up with `remove_dir_all` on that computed path. About a
    /// hundred sibling worktrees run `cargo test` on one machine, often at
    /// once, so two runs meet on one fixed name and one run's cleanup
    /// deletes the other's fixture mid-test. And cleanup by computed path
    /// is the shape of the 2026-09-27 incident, where a bench's
    /// `remove_file` ran on a real transcript after an edit silently
    /// failed to apply.
    ///
    /// `tempfile::TempDir` makes a directory no other run can name, and
    /// removes it when dropped: there is no path to compute.
    ///
    /// # What it cannot see
    ///
    /// - **Production code.** Only test lines are scanned; nothing in
    ///   production joins onto the temp dir today.
    /// - **Another spelling of a shared location**: a literal `/tmp/…`.
    /// - **Aliases introduced outside test code**, glob imports and macros.
    ///   This recognizes calls/references named `temp_dir` and explicit test
    ///   imports (including `as`); it does not resolve arbitrary Rust names.
    #[test]
    fn no_test_names_a_path_in_the_shared_temp_dir() {
        let (mut files, mut test_lines) = (0usize, 0usize);
        let mut offenders = Vec::new();
        for (crate_name, root) in crate_roots() {
            for file in rust_files(&root) {
                let rel = file
                    .strip_prefix(&root)
                    .unwrap_or(&file)
                    .display()
                    .to_string();
                // Skipped by PATH: this file names the pattern in prose
                // and in its fixtures.
                if rel.contains("invariants.rs") {
                    continue;
                }
                let Ok(src) = std::fs::read_to_string(&file) else {
                    continue;
                };
                let src = src.replace("\r\n", "\n");
                let lines: Vec<&str> = src.lines().collect();
                let mask = test_mask(&file, &src);
                test_lines += mask.iter().filter(|t| **t).count();
                files += 1;
                offenders.extend(shared_temp_offenders(
                    &format!("{crate_name}/{}", rel.replace('\\', "/")),
                    &lines,
                    &mask,
                ));
            }
        }
        // Self-guards: a walk that read nothing, or a mask that marked no
        // test code, would pass while checking nothing.
        assert!(files > 150, "read only {files} files");
        assert!(test_lines > 50_000, "only {test_lines} test lines found");
        assert!(
            offenders.is_empty(),
            "a test builds a path in the shared temp directory, which every \
             concurrent `cargo test` on this machine shares: a fixed name \
             collides, and cleanup by computed path deletes whatever is there \
             (#1554). Use `tempfile::TempDir::new()` and join onto its \
             `path()`; it is removed when dropped. Offending lines:\n  {}",
            offenders.join("\n  ")
        );
    }

    /// The scan behind [`no_test_names_a_path_in_the_shared_temp_dir`],
    /// against a fixture: it flags each spelling in test code, and stays
    /// silent on production code, comments and the safe shapes.
    #[test]
    fn the_shared_temp_scan_flags_each_spelling_and_nothing_safe() {
        let fixture = "\
fn production() -> PathBuf {
    std::env::temp_dir().join(\"shipped\")
}

#[cfg(test)]
mod tests {
    #[test]
    fn fixed() {
        let d = std::env::temp_dir().join(\"headstate-917\");
    }

    #[test]
    fn wrapped() {
        let d = std::env::temp_dir()
            .join(format!(\"headstate-{}\", std::process::id()));
    }

    #[test]
    fn owned_and_bare() {
        // std::env::temp_dir().join(\"x\") in a comment is a mention
        let t = tempfile::TempDir::new().unwrap();
        let d = t.path().join(\"x\");
        let cwd = std::env::temp_dir();
    }
}
";
        let file = Path::new("no/such/fixture.rs");
        for src in [fixture.to_string(), fixture.replace('\n', "\r\n")] {
            let src = src.replace("\r\n", "\n");
            let lines: Vec<&str> = src.lines().collect();
            let mask = test_mask(file, &src);
            let found = shared_temp_offenders("x.rs", &lines, &mask);
            let at: Vec<&str> = found.iter().map(|f| f.split(':').nth(1).unwrap()).collect();
            // The fixed name (9), wrapped call (14), and bare binding (23).
            // Not production (2), the comment (20), or owned TempDir (21-22).
            assert_eq!(at, ["9", "14", "23"], "{found:#?}");
        }
    }

    #[test]
    fn shared_temp_scan_ignores_names_and_literals_but_catches_split_calls_and_imports() {
        let fixture = r###"
let temp_dir = tempfile::TempDir::new().unwrap();
let path = temp_dir.path().join("temp_dir");
let mention = "std::env::temp_dir()";
let raw = r#"temp_dir()"#;
let multiline = "first line
    std::env::temp_dir()";
let safe = 0; // std::env::temp_dir()
/* std::env::temp_dir() */
let bare = std::env::temp_dir();
let split = std::env::temp_dir
    ();
use std::env::temp_dir as shared;
use std::env::{temp_dir as other};
let d = temp_dir();
let f = std::env::temp_dir;
"###;
        for src in [fixture.to_string(), fixture.replace('\n', "\r\n")] {
            let src = src.replace("\r\n", "\n");
            let lines: Vec<_> = src.lines().collect();
            let found = shared_temp_offenders("fixture.rs", &lines, &vec![true; lines.len()]);
            let at: Vec<_> = found.iter().map(|f| f.split(':').nth(1).unwrap()).collect();
            assert_eq!(at, ["10", "11", "13", "14", "15", "16"], "{found:#?}");
        }
    }

    /// These are the two spawn boundaries shared by worktree discovery and
    /// classification. Piped output alone does not suppress a Windows console
    /// (#1603). The Windows runtime test also checks the child's console handle;
    /// this guard lets Unix CI catch removal of either launch policy.
    #[test]
    fn worktree_git_spawns_suppress_windows_consoles() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/worktrees");
        let mut checked = 0;
        for file in rust_files(&root)
            .into_iter()
            .chain([root.parent().unwrap().join("disk_inventory/process.rs")])
        {
            let source = std::fs::read_to_string(&file).unwrap();
            // These functions contain statement-level cfg(test) overrides;
            // production() masks whole items and would cut off their bodies.
            for (name, body) in fn_bodies(&source) {
                if !["git_output_with", "git_piped"].contains(&name.as_str())
                    && !(file.ends_with("disk_inventory/process.rs") && name == "read")
                {
                    continue;
                }
                let code: String = body
                    .lines()
                    .filter(|line| !is_comment(line))
                    .flat_map(|line| line.chars().filter(|c| !c.is_whitespace()))
                    .collect();
                assert!(
                    code.contains("#[cfg(windows)]std::os::windows::process::CommandExt::creation_flags(&mutcmd,0x08000000);"),
                    "{}: {name} must use Windows CREATE_NO_WINDOW before spawning background git",
                    file.display()
                );
                checked += 1;
            }
        }
        assert_eq!(
            checked, 3,
            "worktree and disk metadata spawn boundaries must be checked"
        );
    }

    /// Production lines that build a `Command` directly, as `file:line: text`.
    fn direct_spawns(file: &Path, rel: &str, src: &str) -> Vec<String> {
        let src = src.replace("\r\n", "\n");
        src.lines()
            .zip(test_mask(file, &src))
            .enumerate()
            .filter(|(_, (line, test))| {
                !test && !is_comment(line) && line.contains("Command::new(")
            })
            .map(|(i, (line, _))| format!("{rel}:{}: {}", i + 1, line.trim()))
            .collect()
    }

    /// **Every background subprocess comes through `subprocess::background`
    /// (#2121).**
    ///
    /// Release builds have no console, and on Windows a console child of
    /// such a parent gets a window of its own unless told not to (#1603).
    /// #1603 fixed the call sites it had seen, and thirteen others kept
    /// flashing: a flag each caller must remember is a flag some will not.
    ///
    /// # What it cannot see
    ///
    /// Text, not types: a `Command` built through an alias or a crate's own
    /// spawn passes. The helper itself must be called by its qualified name,
    /// because four other guards here recognise a launch by that spelling and
    /// an import would hide it from them; that much is checked.
    #[test]
    fn background_subprocesses_come_through_the_one_helper() {
        const EXEMPT: &[(&str, &str)] = &[
            ("subprocess.rs", "the helper"),
            ("gitlab/test_support.rs", "compiled for tests only"),
            (
                "worktrees/scan.rs",
                "sets the flag itself; guarded by worktree_git_spawns_suppress_windows_consoles",
            ),
            (
                "disk_inventory/process.rs",
                "sets the flag itself; guarded by worktree_git_spawns_suppress_windows_consoles",
            ),
            ("claude/launch.rs", "opens a terminal the user asked to see"),
            ("health/gpu.rs", "macOS only"),
            ("health/netproc.rs", "macOS only"),
            ("health/collect.rs", "macOS only"),
            ("remote/gate.rs", "macOS only"),
        ];
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut offenders = Vec::new();
        let mut used = std::collections::BTreeSet::new();
        for file in rust_files(&root) {
            let rel = file
                .strip_prefix(&root)
                .unwrap()
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            if rel == "invariants.rs" {
                continue;
            }
            let src = std::fs::read_to_string(&file).unwrap();
            for (i, line) in src.lines().enumerate() {
                if line.trim_start().starts_with("use ") && line.contains("background") {
                    assert!(
                        !line.contains("subprocess"),
                        "{rel}:{}: call it as `subprocess::background(`, so the guards that \
                         look for a launch can see it",
                        i + 1
                    );
                }
            }
            let found = direct_spawns(&file, &rel, &src);
            if found.is_empty() {
                continue;
            }
            match EXEMPT.iter().find(|(f, _)| *f == rel) {
                Some((f, _)) => {
                    used.insert(*f);
                }
                None => offenders.extend(found),
            }
        }
        assert!(
            offenders.is_empty(),
            "use crate::subprocess::background (or background_async), or add an exemption that \
             says why:\n{}",
            offenders.join("\n")
        );
        // An exemption nothing uses would hide the next spawn added there.
        for (file, why) in EXEMPT {
            assert!(used.contains(file), "stale exemption: {file} ({why})");
        }
    }

    /// Lines of production code in `src` that open a DEFERRED transaction
    /// through `unchecked_transaction(`, as `file:line: text`.
    ///
    /// Comments are skipped (this rule is documented above the code it
    /// governs, so the name appears in prose) and so is every
    /// `#[cfg(test)]` item: tests deliberately hold a DEFERRED lock to
    /// stage contention, and that is what they are for.
    fn deferred_transaction_offenders(file: &Path, rel: &str, src: &str) -> Vec<String> {
        let src = src.replace("\r\n", "\n");
        src.lines()
            .zip(test_mask(file, &src))
            .enumerate()
            .filter(|(_, (line, test))| {
                !test && !is_comment(line) && line.contains("unchecked_transaction(")
            })
            .map(|(i, (line, _))| format!("{rel}:{}: {}", i + 1, line.trim()))
            .collect()
    }

    /// **No production transaction is opened DEFERRED by default (#1958).**
    ///
    /// `Connection::unchecked_transaction()` begins DEFERRED. Under WAL, a
    /// DEFERRED transaction that reads and then writes holds only a read
    /// snapshot until its first write; if another connection commits in
    /// between, the upgrade fails with SQLITE_BUSY immediately and
    /// `busy_timeout` does not retry it. Many writers share
    /// `headstate.db`, so a PR action or a Checking-row update was done
    /// and then not saved.
    ///
    /// The method's name hides the mode, which is why it is banned rather
    /// than reviewed: every production transaction must say which mode it
    /// takes. A read-then-write one uses
    /// `Transaction::new_unchecked(conn, TransactionBehavior::Immediate)`
    /// (or `transaction_with_behavior` given `&mut`); a read-only snapshot
    /// that never writes cannot hit the upgrade and states `Deferred`
    /// explicitly, as `claude::search::read_snapshot` does.
    ///
    /// # What it cannot see
    ///
    /// Text, not semantics. An explicit `new_unchecked(.., Deferred)` that
    /// later writes is the same defect and passes this; the explicit
    /// spelling is what makes it visible in review.
    #[test]
    fn no_production_transaction_is_opened_deferred_by_default() {
        let mut offenders = Vec::new();
        let mut checked = 0usize;
        let mut immediate = 0usize;
        for (crate_name, root) in crate_roots() {
            for file in rust_files(&root) {
                // By PATH: this guard's own prose names the call.
                if file.ends_with("invariants.rs") {
                    continue;
                }
                let Ok(src) = std::fs::read_to_string(&file) else {
                    continue;
                };
                checked += 1;
                immediate += production(&file, &src.replace("\r\n", "\n"))
                    .matches("TransactionBehavior::Immediate")
                    .count();
                let rel = format!(
                    "{crate_name}/{}",
                    file.strip_prefix(&root).unwrap_or(&file).display()
                );
                offenders.extend(deferred_transaction_offenders(&file, &rel, &src));
            }
        }
        assert!(
            checked > 100 && immediate >= 10,
            "the walk saw {checked} files and {immediate} IMMEDIATE transactions in \
             production code; it is not reading the tree it claims to guard"
        );
        assert!(
            offenders.is_empty(),
            "production code opens a DEFERRED transaction with `unchecked_transaction()` \
             (#1958). A transaction that reads then writes fails with SQLITE_BUSY under WAL \
             when another connection commits between the two, and busy_timeout does not \
             retry it. Use `rusqlite::Transaction::new_unchecked(conn, \
             rusqlite::TransactionBehavior::Immediate)`; a read-only snapshot that never \
             writes may state `TransactionBehavior::Deferred` explicitly:\n  {}",
            offenders.join("\n  ")
        );
    }

    /// Production lines outside `worktrees/scan.rs` that reach the
    /// discovery walk without the exclusions (#1949).
    fn unexcluded_discovery_offenders(file: &Path, rel: &str, src: &str) -> Vec<String> {
        if file.ends_with(Path::new("worktrees").join("scan.rs")) {
            return Vec::new();
        }
        let src = src.replace("\r\n", "\n");
        src.lines()
            .zip(test_mask(file, &src))
            .enumerate()
            .filter(|(_, (line, test))| {
                !test && !is_comment(line) && line.contains("scan_dirs_fast_reporting")
            })
            .map(|(i, (line, _))| format!("{rel}:{}: {}", i + 1, line.trim()))
            .collect()
    }

    /// **Every production discovery walk honours the exclusions (#1949).**
    ///
    /// #1923 added `scan_dirs_fast_reporting_excluding` BESIDE
    /// `scan_dirs_fast_reporting` and moved two callers; Docker
    /// provenance, config health and cleanup kept walking folders the user
    /// had excluded. Both are now test-only inside `scan.rs`, and
    /// production reaches the walk through `DiscoveryScope::scan`, which
    /// cannot be built without saying what the exclusions are.
    ///
    /// The `#[cfg(test)]` on those functions is one deleted line away from
    /// undoing that, and the compiler would then accept a new caller
    /// without complaint. This is what notices.
    #[test]
    fn no_production_discovery_walk_skips_the_exclusions() {
        let mut offenders = Vec::new();
        let mut checked = 0usize;
        let mut scoped = 0usize;
        for (crate_name, root) in crate_roots() {
            for file in rust_files(&root) {
                // By PATH: this guard's own prose names the call.
                if file.ends_with("invariants.rs") {
                    continue;
                }
                let Ok(src) = std::fs::read_to_string(&file) else {
                    continue;
                };
                checked += 1;
                scoped += production(&file, &src.replace("\r\n", "\n"))
                    .matches("discovery_scope(")
                    .count();
                let rel = format!(
                    "{crate_name}/{}",
                    file.strip_prefix(&root).unwrap_or(&file).display()
                );
                offenders.extend(unexcluded_discovery_offenders(&file, &rel, &src));
            }
        }
        assert!(
            checked > 100 && scoped >= 8,
            "the walk saw {checked} files and {scoped} production `discovery_scope(` calls; \
             it is not reading the tree it claims to guard"
        );
        assert!(
            offenders.is_empty(),
            "production code calls the discovery walk without the exclusions (#1949). \
             Build a `worktrees::DiscoveryScope` (in a command: `discovery_scope(&app)?`) \
             and call `.scan()` on it:\n  {}",
            offenders.join("\n  ")
        );
    }

    /// The other direction: silent on prose, on test code and on
    /// `scan.rs` itself, and still firing on a production call after a
    /// test module, in a CRLF checkout.
    #[test]
    fn the_unexcluded_discovery_guard_ignores_tests_and_prose_but_not_code() {
        let file = Path::new("fixture/does_not_exist.rs");
        let safe = "/// Not `scan_dirs_fast_reporting(&dirs)`: it ignores exclusions.\n\
                    fn census(scope: &DiscoveryScope) {\n    \
                    let scan = scope.scan();\n\
                    }\n\
                    #[cfg(test)]\n\
                    mod tests {\n    \
                    fn walks() {\n        \
                    let scan = scan_dirs_fast_reporting(&roots);\n    \
                    }\n\
                    }\n";
        assert_eq!(
            unexcluded_discovery_offenders(file, "fixture.rs", safe),
            Vec::<String>::new()
        );
        let unsafe_ = format!(
            "{safe}fn late(dirs: &[String]) {{\n    let scan = crate::worktrees::scan_dirs_fast_reporting(dirs);\n}}\n"
        )
        .replace('\n', "\r\n");
        assert_eq!(
            unexcluded_discovery_offenders(file, "fixture.rs", &unsafe_),
            vec![
                "fixture.rs:12: let scan = crate::worktrees::scan_dirs_fast_reporting(dirs);"
                    .to_string()
            ]
        );
        let home = Path::new("src").join("worktrees").join("scan.rs");
        assert_eq!(
            unexcluded_discovery_offenders(&home, "scan.rs", &unsafe_),
            Vec::<String>::new(),
            "scan.rs defines the walk"
        );
    }

    /// The other direction: the guard stays silent on comments, on test
    /// code and on an explicit mode, and still fires on a production call
    /// that follows a test module, in a CRLF checkout.
    #[test]
    fn the_deferred_transaction_guard_ignores_tests_and_prose_but_not_code() {
        let file = Path::new("fixture/does_not_exist.rs");
        let safe = "/// Never call `conn.unchecked_transaction()` here.\n\
                    fn write(conn: &Connection) {\n    \
                    // unchecked_transaction() is DEFERRED\n    \
                    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;\n\
                    }\n\
                    #[cfg(test)]\n\
                    mod tests {\n    \
                    fn holds_a_lock() {\n        \
                    let tx = conn.unchecked_transaction().unwrap();\n    \
                    }\n\
                    }\n";
        assert_eq!(
            deferred_transaction_offenders(file, "fixture.rs", safe),
            Vec::<String>::new()
        );
        let unsafe_ = format!(
            "{safe}fn late(conn: &Connection) {{\n    let tx = conn.unchecked_transaction()?;\n}}\n"
        )
        .replace('\n', "\r\n");
        assert_eq!(
            deferred_transaction_offenders(file, "fixture.rs", &unsafe_),
            vec!["fixture.rs:13: let tx = conn.unchecked_transaction()?;".to_string()]
        );
    }

    /// Lines of production code in `src` that emit the legacy authored
    /// `poll-state` or `poll-error` event, as `file:line: text`.
    fn poll_event_emitters(file: &Path, rel: &str, src: &str) -> Vec<String> {
        let src = src.replace("\r\n", "\n");
        src.lines()
            .zip(test_mask(file, &src))
            .enumerate()
            .filter(|(_, (line, test))| {
                !test
                    && !is_comment(line)
                    && line.contains("emit(")
                    && (line.contains("\"poll-error\"") || line.contains("\"poll-state\""))
            })
            .map(|(i, (line, _))| format!("{rel}:{}: {}", i + 1, line.trim()))
            .collect()
    }

    /// **`poll-state` and `poll-error` have one emitter (#1934).**
    ///
    /// The poll loop used to emit both itself, from its own failure counter
    /// and its own copy of `should_surface`, while `source_poll::emit_status`
    /// emitted them again from `Status.consecutive_failures` -- a counter that
    /// also counts foreground failures. Every surfaced error reached the
    /// banner twice, and the two copies could disagree about whether it
    /// should surface at all. The authored status is the one source.
    #[test]
    fn poll_state_and_poll_error_are_emitted_only_from_the_source_status() {
        let mut emitters = Vec::new();
        let mut checked = 0usize;
        for (crate_name, root) in crate_roots() {
            for file in rust_files(&root) {
                // By PATH: this guard's own prose and fixtures name the events.
                if file.ends_with("invariants.rs") {
                    continue;
                }
                let Ok(src) = std::fs::read_to_string(&file) else {
                    continue;
                };
                checked += 1;
                let rel = format!(
                    "{crate_name}/{}",
                    file.strip_prefix(&root).unwrap_or(&file).display()
                )
                .replace('\\', "/");
                emitters.extend(poll_event_emitters(&file, &rel, &src));
            }
        }
        assert!(
            checked > 100,
            "the walk saw {checked} files; it is not reading the tree it claims to guard"
        );
        let (allowed, others): (Vec<_>, Vec<_>) = emitters
            .into_iter()
            .partition(|line| line.contains("/source_poll.rs:"));
        assert_eq!(
            allowed.len(),
            2,
            "`source_poll::emit_status` should emit exactly `poll-state` and `poll-error`; \
             the guard is not seeing them: {allowed:?}"
        );
        assert!(
            others.is_empty(),
            "`poll-state`/`poll-error` emitted outside `source_poll::emit_status` (#1934). \
             A second emitter applies a second failure rule to a second counter, and the \
             banner fires twice. Settle the source status and let `emit_status` emit:\n  {}",
            others.join("\n  ")
        );
    }

    /// The other direction: silent on prose, on test code and on the event
    /// name used as a relay key; fires on a production emit after a test
    /// module in a CRLF checkout.
    #[test]
    fn the_poll_event_guard_ignores_tests_and_prose_but_not_code() {
        let file = Path::new("fixture/does_not_exist.rs");
        let safe = "/// Never `app.emit(\"poll-error\", e)` from the loop.\n\
                    const RELAYED: &[&str] = &[\"poll-state\", \"poll-error\"];\n\
                    fn tick(app: &AppHandle) {\n    \
                    // app.emit(\"poll-state\", \"idle\")\n    \
                    let _ = app.emit(\"prs-updated\", ());\n\
                    }\n\
                    #[cfg(test)]\n\
                    mod tests {\n    \
                    fn relays() {\n        \
                    hub.emit(\"poll-state\", \"idle\");\n    \
                    }\n\
                    }\n";
        assert_eq!(
            poll_event_emitters(file, "fixture.rs", safe),
            Vec::<String>::new()
        );
        let unsafe_ = format!(
            "{safe}fn late(app: &AppHandle) {{\n    let _ = app.emit(\"poll-error\", e.to_string());\n}}\n"
        )
        .replace('\n', "\r\n");
        assert_eq!(
            poll_event_emitters(file, "fixture.rs", &unsafe_),
            vec!["fixture.rs:14: let _ = app.emit(\"poll-error\", e.to_string());".to_string()]
        );
    }

    /// What [`sync_command_db_offenders`] saw: how many commands it read,
    /// which functions it found to open the database, and the sync
    /// commands that reach one.
    struct SyncDbScan {
        commands: usize,
        openers: std::collections::BTreeSet<String>,
        offenders: Vec<String>,
    }

    /// How a body calls a function named `name`: `None` for a bare
    /// `name(`, `Some(segment)` for `segment::name(`. Method calls
    /// (`.name(`) and identifiers that merely END in `name` are not calls
    /// of it, and are left out.
    fn calls_of<'a>(body: &'a str, name: &str) -> Vec<Option<&'a str>> {
        let pat = format!("{name}(");
        body.match_indices(&pat)
            .filter_map(|(at, _)| {
                if let Some(before) = body[..at].strip_suffix("::") {
                    let seg = before
                        .rfind(|c: char| !(c.is_alphanumeric() || c == '_'))
                        .map_or(before, |i| &before[i + 1..]);
                    return Some(Some(seg));
                }
                let prev = body[..at].chars().next_back();
                (!prev.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.')).then_some(None)
            })
            .collect()
    }

    /// The sync `#[tauri::command]`s in one crate that open the database,
    /// directly or through any chain of sync functions in that crate.
    ///
    /// # Resolving a call without a compiler
    ///
    /// By name alone, this tree's `new`, `get`, `load` and `status` would
    /// each make hundreds of functions look like database openers: the
    /// first draft of this guard did exactly that. So a call reaches a
    /// helper only when it plausibly names THAT helper:
    ///
    /// - `name(`, bare: a helper of that name in the same file, or the only
    ///   function of that name in the crate (an import).
    /// - `module::name(`: a helper of that name in `module.rs` or
    ///   `module/mod.rs`; for `crate::`, `self::` and `super::`, the
    ///   bare rule.
    /// - `Type::name(` and `.name(`: never. Those are associated functions
    ///   and methods, which a free helper is not.
    ///
    /// `open_db` itself counts in every spelling. Async functions are never
    /// followed: what an async fn does is not done on its caller's thread.
    /// A body naming `spawn_blocking` is already on the pool and is read as
    /// empty, as `no_sync_command_reaches_a_subprocess_or_a_whole_file`
    /// reads it.
    ///
    /// Comment lines, trailing ` //` comments and every `#[cfg(test)]` item
    /// are blanked first, so the line numbers in a failure are real ones.
    fn sync_command_db_offenders(files: &[(PathBuf, String, String)]) -> SyncDbScan {
        struct Item {
            file: usize,
            module: String,
            at: String,
            name: String,
            command: bool,
            sync: bool,
            body: String,
        }
        let mut items: Vec<Item> = Vec::new();
        for (index, (file, rel, src)) in files.iter().enumerate() {
            let module = match file.file_stem().and_then(|s| s.to_str()) {
                Some("mod") => file
                    .parent()
                    .and_then(|p| p.file_name())
                    .and_then(|s| s.to_str())
                    .unwrap_or_default(),
                stem => stem.unwrap_or_default(),
            }
            .to_string();
            let src = src.replace("\r\n", "\n");
            let code: Vec<&str> = src
                .lines()
                .zip(test_mask(file, &src))
                .map(|(line, test)| {
                    if test || is_comment(line) {
                        ""
                    } else {
                        line.split_once(" //").map_or(line, |(code, _)| code)
                    }
                })
                .collect();
            let mut commands = std::collections::BTreeSet::new();
            for (i, line) in code.iter().enumerate() {
                if line.trim().starts_with("#[tauri::command") {
                    if let Some(f) =
                        (i + 1..code.len().min(i + 12)).find(|j| fn_declared(code[*j]).is_some())
                    {
                        commands.insert(f);
                    }
                }
            }
            for (i, line) in code.iter().enumerate() {
                if fn_declared(line).is_none() {
                    continue;
                }
                let Some((name, first, end)) = fn_around(&code, i) else {
                    continue;
                };
                if first != i {
                    continue;
                }
                // The declaration itself is not a call: keep only what
                // follows its opening brace on that line.
                let head = line.split_once('{').map_or("", |(_, rest)| rest);
                let body = std::iter::once(head)
                    .chain(code[i + 1..end].iter().copied())
                    .collect::<Vec<_>>()
                    .join("\n");
                items.push(Item {
                    file: index,
                    module: module.clone(),
                    at: format!("{rel}:{}", i + 1),
                    name: name.to_string(),
                    command: commands.contains(&i),
                    sync: !line.contains("async fn "),
                    body: if body.contains("spawn_blocking") {
                        String::new()
                    } else {
                        body
                    },
                });
            }
        }

        let mut declared: BTreeMap<&str, usize> = BTreeMap::new();
        for it in &items {
            *declared.entry(it.name.as_str()).or_default() += 1;
        }
        // Whether `caller` reaches the function `target` names.
        let reaches = |caller: &Item, target: &Item| {
            let unique = declared.get(target.name.as_str()) == Some(&1);
            calls_of(&caller.body, &target.name)
                .into_iter()
                .any(|call| match call {
                    None | Some("crate" | "self" | "super") => caller.file == target.file || unique,
                    Some(seg) => seg == target.module,
                })
        };

        let mut opener: Vec<bool> = items
            .iter()
            .map(|it| it.sync && !calls_of(&it.body, "open_db").is_empty())
            .collect();
        loop {
            let more: Vec<usize> = (0..items.len())
                .filter(|&i| items[i].sync && !opener[i])
                .filter(|&i| (0..items.len()).any(|t| opener[t] && reaches(&items[i], &items[t])))
                .collect();
            if more.is_empty() {
                break;
            }
            for i in more {
                opener[i] = true;
            }
        }

        let mut offenders = Vec::new();
        for (i, it) in items.iter().enumerate() {
            if !(it.command && it.sync) {
                continue;
            }
            let mut via: Vec<&str> = (0..items.len())
                .filter(|&t| t != i && opener[t] && reaches(it, &items[t]))
                .map(|t| items[t].name.as_str())
                .collect();
            if !calls_of(&it.body, "open_db").is_empty() {
                via.insert(0, "open_db");
            }
            via.dedup();
            if !via.is_empty() {
                offenders.push(format!("{}: {} reaches {}", it.at, it.name, via.join(", ")));
            }
        }
        SyncDbScan {
            commands: items.iter().filter(|it| it.command).count(),
            openers: (0..items.len())
                .filter(|&i| opener[i])
                .map(|i| items[i].name.clone())
                .collect(),
            offenders,
        }
    }

    /// **No sync `#[tauri::command]` opens the database (#1959).**
    ///
    /// Tauri runs a plain `fn` command on the main thread. `open_db` sets a
    /// five-second `busy_timeout`, so a command that opens `headstate.db`
    /// while a background writer holds it froze the whole window for up to
    /// five seconds -- at mount of both PR pages, and on every settings
    /// change. A sync command that does this inline on the remote surface
    /// also stalls the phone's listener.
    ///
    /// Such a command is `async` and passes its body, kept as
    /// `<name>_blocking`, to `commands::off_main_thread`.
    ///
    /// Reaching it through a helper counts: `get_gitlab_host` opened the
    /// database only through `configured_gitlab_host`, and `get_ui_prefs`
    /// only through `read_ui_prefs`. The scan follows sync helpers across
    /// the crate, and asserts it still finds those two, so a change that
    /// stopped it following helpers fails here instead of passing.
    #[test]
    fn no_sync_command_opens_the_database() {
        let mut commands = 0usize;
        let mut openers = std::collections::BTreeSet::new();
        let mut offenders = Vec::new();
        for (crate_name, root) in crate_roots() {
            let files: Vec<(PathBuf, String, String)> = rust_files(&root)
                .into_iter()
                // By PATH: this guard's own prose names `open_db`.
                .filter(|file| !file.ends_with("invariants.rs"))
                .filter_map(|file| {
                    let src = std::fs::read_to_string(&file).ok()?;
                    let rel = format!(
                        "{crate_name}/{}",
                        file.strip_prefix(&root).unwrap_or(&file).display()
                    );
                    Some((file, rel, src))
                })
                .collect();
            let scan = sync_command_db_offenders(&files);
            commands += scan.commands;
            openers.extend(scan.openers);
            offenders.extend(scan.offenders);
        }
        assert!(
            commands >= 90,
            "found only {commands} `#[tauri::command]` functions; the scan no longer \
             matches the source and this guard is reading nothing"
        );
        for helper in ["read_ui_prefs", "configured_gitlab_host"] {
            assert!(
                openers.contains(helper),
                "`{helper}` opens the database but the scan did not see it, so it is no \
                 longer following helpers; openers seen: {openers:?}"
            );
        }
        assert!(
            offenders.is_empty(),
            "these `#[tauri::command]`s are a plain `fn` and open the database, directly or \
             through a sync helper. Tauri runs a sync command on the main thread, and \
             `open_db`'s five-second busy_timeout then freezes the window whenever a \
             background writer holds the file (#1959). Make the command `async` and run \
             the body, kept as `<name>_blocking`, through `commands::off_main_thread`:\n  {}",
            offenders.join("\n  ")
        );
    }

    /// The other direction: silent on prose, on test code, on async and
    /// `spawn_blocking` commands and on a same-named METHOD; firing on a
    /// direct open and on one reached through a helper, in a CRLF checkout.
    #[test]
    fn the_sync_command_db_guard_ignores_tests_prose_and_async_but_not_helpers() {
        let file = PathBuf::from("fixture/does_not_exist.rs");
        let safe = "/// A sync command must never call `open_db(&path)`.\n\
                    #[tauri::command]\n\
                    pub fn prose() -> u8 {\n    \
                    // open_db(&path) would freeze the window\n    \
                    store.read_prefs(); // read_prefs() is a method here\n    \
                    1\n\
                    }\n\
                    #[tauri::command]\n\
                    pub async fn reads(app: AppHandle) -> u8 {\n    \
                    off_main_thread(move || read_prefs(&app)).await\n\
                    }\n\
                    #[tauri::command]\n\
                    pub fn pooled() -> u8 {\n    \
                    tauri::async_runtime::spawn_blocking(|| open_db(&path));\n    \
                    2\n\
                    }\n\
                    fn read_prefs(app: &AppHandle) -> u8 {\n    \
                    open_db(&db_path(app)).ok();\n    \
                    3\n\
                    }\n\
                    #[cfg(test)]\n\
                    mod tests {\n    \
                    #[tauri::command]\n    \
                    fn fixture() {\n        \
                    open_db(&path).unwrap();\n    \
                    }\n\
                    }\n";
        let scan = |src: &str| {
            sync_command_db_offenders(&[(file.clone(), "fixture.rs".into(), src.into())])
        };
        let quiet = scan(safe);
        assert_eq!(quiet.offenders, Vec::<String>::new());
        assert_eq!(quiet.commands, 3, "the test-module command is not counted");
        assert!(quiet.openers.contains("read_prefs"));

        let unsafe_ = format!(
            "{safe}#[tauri::command]\n\
             pub fn direct() -> bool {{\n    open_db(&path).is_ok()\n}}\n\
             #[tauri::command]\n\
             pub fn helped(app: AppHandle) -> u8 {{\n    read_prefs(&app)\n}}\n"
        )
        .replace('\n', "\r\n");
        assert_eq!(
            scan(&unsafe_).offenders,
            vec![
                "fixture.rs:29: direct reaches open_db".to_string(),
                "fixture.rs:33: helped reaches read_prefs".to_string(),
            ]
        );
    }

    /// What [`chmod_probe_offenders`] found in one file.
    struct ChmodScan {
        /// `#[test]` functions that set mode `000`, directly or through a
        /// helper -- so a scan that matched nothing is visible as zero.
        tests: usize,
        /// Helpers that set mode `000` for their caller, by name.
        helpers: Vec<String>,
        offenders: Vec<String>,
    }

    /// The tests in `src` that make something unreadable with mode `000`
    /// without first asking whether that denies this process (#1999).
    ///
    /// Scoped to the test FUNCTION, the unit that owns the hazard: a file
    /// that calls the probe in one test proves nothing about its others.
    /// A helper that sets the mode for its caller (`cache/tests.rs`'s
    /// `unreadable`, `gaps.rs`'s `with_walled`) makes every test calling
    /// it a permission test too, followed through helpers that call
    /// helpers. A helper that probes for itself (`unverified_result`,
    /// which returns `None` when denial is not enforced) stops that, as
    /// does one no test calls (the corpus harness's `make_unreadable`,
    /// which reports "unavailable" on its own).
    ///
    /// The probe must come BEFORE the first chmod: a check after the read
    /// has already decided the test.
    fn chmod_probe_offenders(where_: &str, src: &str) -> ChmodScan {
        const SHUT: &str = "from_mode(0o000)";
        const PROBES: [&str; 2] = ["skip_unless_chmod_denies!", "chmod_denies_reads()"];
        let src = src.replace("\r\n", "\n");
        // Comment lines blanked, not dropped, so line numbers stay true:
        // this codebase documents a rule right above the code it governs,
        // and these tests' own docs say `0o000` often.
        let lines: Vec<&str> = src
            .lines()
            .map(|l| {
                if l.trim_start().starts_with("//") {
                    ""
                } else {
                    l
                }
            })
            .collect();
        struct Fn {
            line: usize,
            name: String,
            is_test: bool,
            body: String,
        }
        let mut fns = Vec::new();
        for (i, line) in lines.iter().enumerate() {
            let t = line.trim_start();
            let Some(rest) = ["fn ", "pub fn ", "pub(crate) fn ", "async fn "]
                .iter()
                .find_map(|p| t.strip_prefix(p))
            else {
                continue;
            };
            let name = rest
                .split(['(', '<'])
                .next()
                .unwrap_or_default()
                .to_string();
            // Up through this item's own attributes and (blanked) doc
            // lines, stopping at anything else -- the previous item's `}`
            // -- so a helper right after a test is not read as one.
            let is_test = lines[..i]
                .iter()
                .rev()
                .map(|a| a.trim())
                .take_while(|a| a.is_empty() || a.starts_with("#["))
                .any(|a| a == "#[test]" || a.starts_with("#[tokio::test"));
            let end = item_end(&lines, i, line.len() - t.len());
            fns.push(Fn {
                line: i + 1,
                name,
                is_test,
                // From the line AFTER the signature, so a helper's own
                // `fn name(` is not read as a call to itself.
                body: lines[i + 1..end].join("\n"),
            });
        }
        // Where `name(` is first called in `body`, as a call and not a
        // method or a longer identifier.
        let first_call = |body: &str, name: &str| -> Option<usize> {
            let pat = format!("{name}(");
            body.match_indices(&pat).map(|(at, _)| at).find(|at| {
                !body[..*at]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.')
            })
        };
        let probes = |body: &str| PROBES.iter().filter_map(|p| body.find(p)).min();
        let mut helpers: Vec<String> = Vec::new();
        loop {
            let before = helpers.len();
            for f in fns
                .iter()
                .filter(|f| !f.is_test && probes(&f.body).is_none())
            {
                if !helpers.contains(&f.name)
                    && (f.body.contains(SHUT)
                        || helpers.iter().any(|h| first_call(&f.body, h).is_some()))
                {
                    helpers.push(f.name.clone());
                }
            }
            if helpers.len() == before {
                break;
            }
        }
        let mut scan = ChmodScan {
            tests: 0,
            helpers: helpers.clone(),
            offenders: Vec::new(),
        };
        for f in fns.iter().filter(|f| f.is_test) {
            let via = helpers
                .iter()
                .filter_map(|h| first_call(&f.body, h).map(|at| (at, h.as_str())));
            let first = f
                .body
                .find(SHUT)
                .map(|at| (at, "sets mode 000"))
                .into_iter()
                .chain(via)
                .min();
            let Some((at, what)) = first else {
                continue;
            };
            scan.tests += 1;
            if probes(&f.body).is_none_or(|p| p > at) {
                let how = if what == "sets mode 000" {
                    what.to_string()
                } else {
                    format!("calls `{what}`, which sets mode 000")
                };
                scan.offenders.push(format!(
                    "{where_}:{}: {} {how} without `skip_unless_chmod_denies!()` first",
                    f.line, f.name
                ));
            }
        }
        scan
    }

    /// Every test that sets mode `000` first asks whether that denies
    /// this process (#1999).
    ///
    /// Root, or a process with `CAP_DAC_OVERRIDE`, reads through mode
    /// `000`. About fifty tests assumed it could not, so every run in a
    /// root container failed all of them, and a real failure had to be
    /// diffed out by name from fifty expected ones. Each now starts with
    /// `crate::test_permissions::skip_unless_chmod_denies!()`, which
    /// returns early, naming the test on stderr, where denial is not
    /// enforced. A new permission test without it fails here, before it
    /// can bring the noise back.
    ///
    /// `test_permissions.rs` is skipped by path: its own test checks the
    /// probe against a real chmod, and must not skip.
    #[test]
    fn every_permission_test_asks_whether_chmod_denies_first() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let (mut tests, mut helpers, mut offenders) = (0usize, Vec::new(), Vec::new());
        for file in rust_files(&root) {
            if file.ends_with("invariants.rs") || file.ends_with("test_permissions.rs") {
                continue;
            }
            let Ok(src) = std::fs::read_to_string(&file) else {
                continue;
            };
            let rel = file
                .strip_prefix(&root)
                .unwrap_or(&file)
                .display()
                .to_string();
            let scan = chmod_probe_offenders(&rel, &src);
            tests += scan.tests;
            helpers.extend(scan.helpers);
            offenders.extend(scan.offenders);
        }
        assert!(
            tests >= 60,
            "found only {tests} tests that set mode 000 (62 when this guard was written); \
             the scan no longer matches the source and this guard is reading nothing"
        );
        for helper in ["unreadable", "with_walled"] {
            assert!(
                helpers.iter().any(|h| h == helper),
                "`{helper}` sets mode 000 for its callers but the scan did not see it, so it \
                 is no longer following helpers; helpers seen: {helpers:?}"
            );
        }
        assert!(
            offenders.is_empty(),
            "these tests make something unreadable with mode 000 but do not first check \
             that this denies the test process. Root and CAP_DAC_OVERRIDE read straight \
             through it, so in a root container the test fails for a reason that is not the \
             code's (#1999). Make `crate::test_permissions::skip_unless_chmod_denies!();` \
             the test's first statement:\n  {}",
            offenders.join("\n  ")
        );
    }

    /// The other direction: silent on prose, on a probed test, on a helper
    /// that probes for itself and on one no test calls; firing on a test
    /// with no probe, a probe placed after the chmod, and a chmod reached
    /// through two helpers -- in a CRLF checkout.
    #[test]
    fn the_chmod_probe_guard_ignores_prose_and_probed_helpers_but_not_late_probes() {
        let safe = "/// Sets `from_mode(0o000)` in prose only.\n\
                    #[test]\n\
                    fn prose() {\n    \
                    // fs::set_permissions(&p, Permissions::from_mode(0o000))\n    \
                    assert!(true);\n\
                    }\n\
                    #[test]\n\
                    fn probed() {\n    \
                    crate::test_permissions::skip_unless_chmod_denies!();\n    \
                    shut(&p);\n\
                    }\n\
                    fn shut(p: &Path) {\n    \
                    fs::set_permissions(p, Permissions::from_mode(0o000)).unwrap();\n\
                    }\n\
                    fn guarded() -> Option<u8> {\n    \
                    if !crate::test_permissions::chmod_denies_reads() {\n        \
                    return None;\n    \
                    }\n    \
                    shut(&p);\n    \
                    Some(1)\n\
                    }\n\
                    fn harness(p: &Path) {\n    \
                    fs::set_permissions(p, Permissions::from_mode(0o000)).unwrap();\n\
                    }\n\
                    #[test]\n\
                    fn partial() {\n    \
                    if let Some(x) = guarded() { assert_eq!(x, 1); }\n    \
                    is_shut(&p);\n    \
                    p.shut();\n\
                    }\n";
        let quiet = chmod_probe_offenders("fixture.rs", safe);
        assert_eq!(quiet.offenders, Vec::<String>::new());
        assert_eq!(quiet.tests, 1, "only `probed` sets mode 000");
        assert_eq!(
            quiet.helpers,
            vec!["shut".to_string(), "harness".to_string()]
        );

        let unsafe_ = format!(
            "{safe}#[test]\n\
             fn bare() {{\n    \
             fs::set_permissions(&p, Permissions::from_mode(0o000)).unwrap();\n\
             }}\n\
             #[test]\n\
             #[cfg(unix)]\n\
             fn late() {{\n    \
             shut(&p);\n    \
             crate::test_permissions::skip_unless_chmod_denies!();\n\
             }}\n\
             fn twice(p: &Path) {{\n    \
             shut(p);\n\
             }}\n\
             #[test]\n\
             fn deep() {{\n    \
             twice(&p);\n\
             }}\n"
        )
        .replace('\n', "\r\n");
        let loud = chmod_probe_offenders("fixture.rs", &unsafe_);
        assert_eq!(
            loud.offenders,
            vec![
                "fixture.rs:32: bare sets mode 000 without `skip_unless_chmod_denies!()` first"
                    .to_string(),
                "fixture.rs:37: late calls `shut`, which sets mode 000 without \
                 `skip_unless_chmod_denies!()` first"
                    .to_string(),
                "fixture.rs:45: deep calls `twice`, which sets mode 000 without \
                 `skip_unless_chmod_denies!()` first"
                    .to_string(),
            ]
        );
        assert_eq!(loud.tests, 4);
    }
}
