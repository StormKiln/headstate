use serde::{Deserialize, Serialize};

/// A checkout with worktrees hanging off it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Repo {
    /// GitHub owner/repo, or host/full/project/path for other git hosts.
    ///
    /// From the REMOTE, never the directory name -- this app's own
    /// directory is `ghstat` while its repository is
    /// `pktstorm/headstate`. Used to pair a worktree with its pull
    /// request; None means no pairing rather than a fuzzy one.
    #[serde(default)]
    pub identity: Option<String>,
    /// Directory name, e.g. `octo-api`.
    pub name: String,
    /// Absolute path to the main checkout.
    pub path: String,
    pub worktrees: Vec<Worktree>,
    /// Whether this is a BARE repository -- one with no working tree
    /// (#1142).
    ///
    /// A bare clone or mirror has no `.git` entry, so the walk
    /// recognised neither of its two forms and descended into it as an
    /// ordinary directory until the depth cap stopped it. The repository
    /// and every worktree hanging off it were invisible to a view whose
    /// stated purpose is finding worktrees scattered across local
    /// checkouts -- and invisible was reported as absent, with no entry
    /// in `RepoScan.unreadable` to say the scan came back short.
    ///
    /// Carried rather than inferred because `Safety::MainCheckout` is
    /// the wrong verdict for a bare repo: there is no checkout to
    /// protect, so the row must not claim one is being guarded.
    #[serde(default)]
    pub bare: bool,
    /// How many entries are on this repository's stash stack, or `None`
    /// if it was not read (#1138).
    ///
    /// Per REPOSITORY and not per worktree, because the stack is shared
    /// repo-wide -- verified rather than assumed: an entry pushed in the
    /// main checkout is listed by `git stash list` from every worktree,
    /// and SURVIVES `git worktree remove` on the tree that made it. That
    /// is exactly what makes it worth showing: the entries outlive the
    /// working directory they belong to, git records no attribution, and
    /// the user meets them later in a different tree.
    ///
    /// `Option` because unread must never render as zero (#846). "No
    /// stashes" and "we did not look" are different claims, and only one
    /// of them means there is nothing to lose.
    ///
    /// `worktrees/update.rs` explains why Headstate never CREATES a
    /// stash entry. Reading the existing stack is the other half of that
    /// reasoning and was simply missing.
    #[serde(default)]
    pub stash_entries: Option<u64>,
    /// When this repository's remote refs were last fetched, RFC 3339,
    /// or `None` if it has never been fetched or the time is unreadable.
    ///
    /// Every merge and upstream verdict below is computed against
    /// `origin/*` refs already on disk -- the scan deliberately never
    /// goes to the network, because a view that opens in a second must
    /// not become one that opens in thirty by fetching 37 remotes.
    ///
    /// That decision is right and stays. What was missing is telling
    /// anyone about it: on this machine one repository's refs were 12
    /// days old, so its rows were answering as of a fortnight ago while
    /// reading like the present tense (#702). `Current` is the worst of
    /// them, because "up to date" is exactly what it does NOT mean.
    ///
    /// `None` rather than a zero or a guess: never fetched and cannot
    /// tell are both "we do not know", and neither is "just now".
    #[serde(default)]
    pub fetched_at: Option<String>,
    /// What [`crate::worktrees::scan::default_branch`] resolved for this
    /// repository -- the REMOTE-TRACKING ref where one exists
    /// (`origin/main`, `origin/master`), the bare local short name where
    /// it does not (#757, #1026).
    ///
    /// # Why this is on the wire rather than re-derived
    ///
    /// The All Repositories table names the branch its verdict is about,
    /// and a hardcoded `origin/main` is the wrong answer for over 10% of
    /// the repositories on the reporting machine: `osiris` resolves to
    /// `origin/master`, `claude-mkt` to a long feature branch because
    /// `origin/HEAD` points at one, and two fall back to a LOCAL `main`
    /// because no `origin/main` ref resolves.
    ///
    /// Re-deriving it in a fifth place was the other option and is
    /// refused: `invariants.rs` already guards four functions named
    /// `default_branch` against drifting apart, and #757 measured what
    /// disagreement costs -- a nine-row verdict swing in 34, every
    /// affected row carrying a confident, false reason.
    ///
    /// # It costs nothing
    ///
    /// `collect_inner` ALREADY calls `default_branch` to classify the
    /// worktrees; this carries the string it already has instead of
    /// discarding it. No extra git invocation, on a scan whose per-repo
    /// cost is the thing every other decision here is budgeted against.
    ///
    /// # `None` is "not resolved", never a default
    ///
    /// The orphan branch has no repository to ask, so it sends `None`
    /// rather than the word `main`. A consumer must render that as "we
    /// could not tell" -- substituting a plausible ref would be this
    /// codebase's characteristic absent-read-as-success bug (#967,
    /// #769, #841) applied to the one field that says what was compared.
    #[serde(default)]
    pub default_ref: Option<String>,
}

/// Which multi-step git operation a worktree stopped in the middle of.
///
/// Each is a different story to the user: a rebase is resumed with
/// `--continue`, a bisect ends with `--reset`. Naming the operation is
/// what makes the row actionable rather than merely alarming.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GitOperation {
    Rebase,
    Merge,
    CherryPick,
    Revert,
    Bisect,
}

/// Why a worktree can or cannot be removed.
///
/// Deliberately an enum rather than a bool: the UI has to explain ITSELF,
/// and "3 uncommitted files" is actionable where a greyed-out button is
/// not. `NeverPushed` is separate from `Unmerged` because it is the
/// dangerous one -- measured, 5 of 25 sampled worktrees have no upstream
/// at all, so their commits exist nowhere else on earth.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "detail")]
pub enum Safety {
    /// Merged, clean, and pushed. Removable.
    ///
    /// Carries the date the branch landed in the default branch, when it
    /// can be determined -- knowing a branch merged yesterday versus four
    /// months ago changes how confidently you delete it.
    Safe,
    /// The repository's own checkout, not a worktree.
    MainCheckout,
    /// Uncommitted changes; the number of affected paths.
    Dirty(u64),
    /// A rebase, merge, cherry-pick, revert or bisect that stopped
    /// part-way (#1136).
    ///
    /// Reported as `Dirty(n)` before this, which reads like ordinary
    /// edits -- "7 uncommitted changes" -- and is the one state a user
    /// cannot spot and must not remove: `git worktree remove` on a
    /// half-replayed rebase discards a commit series that exists nowhere
    /// else.
    ///
    /// Ordered ABOVE `Dirty` for the same reason `Dirty` sits above
    /// `Locked`: it is the fact that survives the remedy. Committing the
    /// working tree does not end a rebase.
    ///
    /// `conflicts` is `Option` because an unreadable `git status` is not
    /// zero conflicts -- the operation is still in progress either way,
    /// which is why the state does not depend on the count.
    InProgress {
        op: GitOperation,
        conflicts: Option<u64>,
    },
    /// Commits not on the remote; how many.
    Unpushed(u64),
    /// No upstream branch at all -- nothing has ever been pushed.
    NeverPushed,
    /// Merged, but the remote branch has since been deleted (#732).
    ///
    /// Distinct from `Safe` because the ROUTE to the verdict differs and
    /// the user deserves to see which one they got. `Safe` means the
    /// upstream still exists and agrees; this means the upstream is gone
    /// and the content was found on the default branch instead. Both are
    /// removable, but only one of them can be re-checked against a
    /// remote afterwards.
    ///
    /// Distinct from `NeverPushed` because it is the opposite verdict.
    /// `rev-parse @{u}` fails identically for both, which is exactly the
    /// bug: a branch whose PR merged and whose remote was then deleted
    /// was reported as commits existing only on this machine.
    MergedUpstreamDeleted,
    /// Merged, on a branch that has no tracking config at all (#1439).
    /// Removable.
    ///
    /// A contributor's PR fetched with `git fetch origin pull/N/head:prN`,
    /// or any branch checked out without `--track`, has no
    /// `branch.<name>.remote`. That used to short-circuit to
    /// `NeverPushed` before the merge check ran, so a branch whose work
    /// was provably on the default branch read "commits exist only here".
    ///
    /// Distinct from `NeverPushed` because it is the opposite verdict:
    /// `merged_into` found the content on the default branch, so nothing
    /// exists only here, whatever the config says.
    ///
    /// Distinct from `MergedUpstreamDeleted` because that label says the
    /// tracking config outlived the remote branch, and here there never
    /// was one. The same objection `DetachedMerged` makes for a
    /// branchless checkout.
    ///
    /// In `is_safe`: the evidence is `merged_into`'s, unchanged (ancestry
    /// or an exact patch-id match), the identical bar `Safe` and
    /// `MergedUpstreamDeleted` clear. An unmerged branch with no
    /// tracking config is still `NeverPushed`.
    MergedNoUpstream,
    /// A branchless checkout whose HEAD is already on the default
    /// branch (#819). Removable.
    ///
    /// Carries what the sha resolves to in ref-relative terms, e.g.
    /// `v1.13.0~30`, or the bare word "detached" when no ref reaches it.
    /// That string is the difference between a row the user can act on
    /// and one they cannot: "detached at v1.13.0~30" identifies the
    /// checkout, where "detached" only says what it lacks.
    ///
    /// Its own variant rather than `Safe`, and the reason is what #776
    /// is about. `Safe` means "merged, pushed", and for a checkout with
    /// no branch the second half is a claim no evidence was gathered for
    /// -- there is no tracking config to read. `MergedUpstreamDeleted`
    /// would be worse: it specifically means the tracking config
    /// outlived the remote branch, describing evidence that never
    /// existed here. This variant says only the two things that were
    /// actually established -- the content is on the default branch, and
    /// there is no branch -- and keeps the set of verdicts a branchless
    /// checkout can produce a finite, greppable list.
    ///
    /// In `is_safe` deliberately. A clean checkout contained in the
    /// default branch has nothing to lose, and arguably less than a
    /// merged branch does: there is no branch ref to forget about. The
    /// evidence required is `merged_into`'s, unchanged -- ancestry or an
    /// exact patch-id match -- so this widens which ROWS can present
    /// that evidence, not what counts as evidence. Before #819 these
    /// rows were `Unknown`, with no action at all: four on the reporting
    /// machine, every one provably an ancestor of the default branch.
    DetachedMerged(String),
    /// GitHub records this branch's pull request as MERGED, and this
    /// worktree holds nothing that pull request did not (#1440). Carries
    /// the pull request's number. Removable.
    ///
    /// # Why a second route exists at all
    ///
    /// The offline checks (`merged_into`) look for the branch's CONTENT on
    /// the default branch, and both of their squash signals decay: the
    /// aggregate patch-id hashes context lines, and `content_landed` needs
    /// every touched file unchanged since. Once the default branch edits
    /// those files again, a squash-merged branch reads "not merged" -- 3
    /// of 4 such rows on the reporting machine were PRs GitHub had
    /// merged. The busier the repository, the sooner it happens.
    ///
    /// # The rule is strict, and only ever UPGRADES
    ///
    /// Reached only from `Unmerged` or `Unpushed`, and only when a merged
    /// pull request's base is the default branch AND this worktree's HEAD
    /// is exactly its `headRefOid` or an ancestor of it -- the PR carried
    /// every commit the worktree has, never fewer. A local commit past the
    /// PR's head is work GitHub never saw, and does not qualify. See
    /// `worktrees::github::qualifying_pr`.
    ///
    /// A GitHub lookup that failed, was refused, or was never made leaves
    /// the offline verdict exactly as it was. "We did not ask" is not
    /// "GitHub said no", and nothing here ever moves a verdict DOWN.
    ///
    /// # Its own variant rather than `Safe`
    ///
    /// For the reason `MergedUpstreamDeleted` exists: the ROUTE differs
    /// and the row must say which one it took. `Safe` means the content
    /// was found on the default branch; this means GitHub vouched for the
    /// merge and the content was NOT found locally, so the number is the
    /// evidence the user can go and check.
    MergedAsPr(u64),
    /// The branch was created and never committed to.
    ///
    /// Its own state rather than a flavour of `Safe` or `NeverPushed`,
    /// because the CLAIM is different and the difference is what the
    /// user came for. `NeverPushed` says "these commits exist only
    /// here", which for a branch with no commits of its own is simply
    /// false -- and the row said it next to "0 commits ahead", a
    /// contradiction one user spent a session resolving by hand.
    /// `Safe` would be true but weaker: it invites "merged when?",
    /// where this answers "there was never anything here".
    Empty,
    /// The repository that owned this worktree is gone.
    ///
    /// A category of its own rather than a flavour of `Unknown`,
    /// because the claim is different: `Unknown` means a check failed
    /// and might succeed later, while this means the checkout can never
    /// be classified again -- there is no git to run in it. It is also
    /// the only state where the DIRECTORY is the whole story, since
    /// nothing else can be read from it.
    Orphaned,
    /// Branch is not merged into the default branch.
    Unmerged,
    /// Someone locked this worktree; git refuses to remove it (#753).
    ///
    /// Carries git's own lock reason, which is the whole point of the
    /// variant. `git worktree lock --reason` exists so the locker can
    /// say who they are, and a tool that locks a tree while it works in
    /// it writes something like "some tool (pid 123)". That string is
    /// the evidence a user needs to tell a LIVE claim from a leftover
    /// one -- a process that is still running versus one that died
    /// without unlocking. `None` when the lock carries no reason, which
    /// git also permits.
    ///
    /// Its own variant rather than a flavour of `Unknown`, because the
    /// check did not fail: the answer is known, specific, and has an
    /// obvious remedy. It is also not a flavour of `Dirty` -- a lock
    /// says nothing about the contents, only that something claimed the
    /// directory.
    ///
    /// NOT removable, and deliberately not force-removable behind the
    /// scenes: `git worktree remove` suggests `-f -f` to override, and
    /// passing that silently would defeat the only mechanism git gives a
    /// concurrent process for saying "I am using this". 13 of 34
    /// worktrees on the reporting machine were locked by running agents.
    ///
    /// The payload grew a struct in #775. `Option<String>` said only
    /// what git said, and on a machine where 20 of 44 worktrees are
    /// locked that turned out to be the wrong amount of information in
    /// both directions -- too much of the useless part, none of the
    /// useful. `Lock` carries the age, whether the named process is
    /// plausibly the holder, and what the worktree WOULD be without the
    /// lock. See `Lock` for why each of those exists.
    Locked(Lock),
    /// The directory is gone and git knows the registration is stale.
    ///
    /// Git emits `prunable <reason>` for exactly this, and `git worktree
    /// prune` clears it. Before #753 the missing directory fell through
    /// to `Unknown("directory is missing")`, which reads as corruption
    /// -- a true statement that told the user nothing about what to do,
    /// for what is ordinary, resolvable bookkeeping.
    ///
    /// Carries git's reason (typically "gitdir file points to
    /// non-existent location") rather than the app's own guess, so the
    /// row reports what git actually said.
    ///
    /// NOT removable, though nothing here could be lost: there is no
    /// directory left to remove, so the remove path is simply the wrong
    /// action. Pruning is the right one, and it is a different verb.
    Prunable(String),
    /// Listed, but not yet classified. A transient state the UI shows as
    /// a skeleton rather than as an answer -- distinct from `Unknown`,
    /// which means the check ran and could not decide.
    Pending,
    /// Git could not answer; never assume safe on an error.
    Unknown(String),
}

/// What is known about a lock, beyond the fact of it.
///
/// #753 carried git's reason string alone, on the reasoning that "some
/// tool (pid 123)" is what separates a live claim from a leftover one.
/// Measured on the reporting machine once locks had accumulated, that
/// reasoning did not survive contact:
///
/// - **20 of 44 worktrees are locked** -- 45% of the list, up from the
///   third #753 measured.
/// - **Every one names the same pid**, and that process is ALIVE. It is
///   the long-lived parent session, not the individual short-lived
///   workers that actually took the locks; those finished hours or days
///   ago. `ps` therefore answers "alive" for every row, and a user
///   reading the reason cannot tell a current claim from an abandoned
///   one.
/// - **`lsof -d cwd` returns nothing** for any of them. Nothing is
///   working in those directories.
/// - The reason string embeds its own `start <date>`, and **all 20
///   carry the identical timestamp** -- the session's start, not the
///   lock's. So the one thing in the string that looks like an age is
///   the same on every row and ages all of them together.
///
/// So the pid is noise dressed as evidence, and this struct exists to
/// put honest evidence beside it rather than to delete it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lock {
    /// Git's own lock reason, or `None` for a lock taken without
    /// `--reason` -- which git permits and reports as a bare `locked`
    /// line.
    ///
    /// Kept verbatim. It is still the only thing the locker chose to
    /// say, and rewriting it would be the app inventing a claim on
    /// another process's behalf. What changed in #775 is its STANDING:
    /// it is now one field among several rather than the whole answer.
    pub reason: Option<String>,
    /// Whole days since the lock was taken, or `None` if unreadable.
    ///
    /// **The load-bearing field, and the one that actually reads as
    /// stale.** "locked 5 days ago" is a fact a user can act on where
    /// a bare pid is not, and unlike the pid it differs per row: the
    /// locks on the reporting machine span 6 September to today.
    ///
    /// Measured from the mtime of git's own `locked` file in the
    /// worktree's admin directory, NOT from the `start` timestamp
    /// inside the reason string. Verified against real git: locking
    /// writes that file, and unlocking and re-locking rewrites it, so
    /// its mtime is when the CURRENT claim was made. The reason's own
    /// timestamp was tried first and rejected -- all 20 locks on the
    /// reporting machine carry the same one, because it dates the
    /// process, not the claim.
    ///
    /// `None` rather than 0 when it cannot be read. A lock of unknown
    /// age is not a lock taken this second, and that is exactly the
    /// direction in which a wrong guess would make removal feel safer.
    pub age_days: Option<u64>,
    /// Whether the process the reason names is still the process that
    /// took the lock, or `None` when the reason names no process to
    /// check.
    ///
    /// Deliberately NOT called "the lock is live". A live holder is weak
    /// evidence here and the app must not launder it into a strong
    /// claim: on the reporting machine this is `Some(true)` for all 20
    /// locks, every one of them abandoned, because the pid belongs to
    /// the surviving parent. It is carried so the UI can say what was
    /// checked -- and so a `Some(false)` can say the one genuinely
    /// decisive thing, that the process named is gone. `Lock::holder_is_gone`
    /// is the predicate that reads it, and it exists so the three
    /// consumers cannot drift on which of the three values is decisive.
    ///
    /// "The process that took it" and not merely "a process with that
    /// pid" (#792). Pids are recycled, so a pid-only check reads a lock
    /// naming a long-dead worker as LIVE the moment something unrelated
    /// inherits its number -- and the reporting machine had rebooted
    /// between taking these locks and reading them, which is exactly
    /// when every pid in the space gets handed out again. Our lock
    /// reasons already record the holder's start time beside the pid, so
    /// `holder_is_running` compares the pair; see it for the tolerance
    /// and the local-time reading. A reason with no start time degrades
    /// to a bare existence check, which is what lockers other than our
    /// own tooling get.
    pub holder_running: Option<bool>,
    /// What this worktree would be if the lock were cleared.
    ///
    /// **The reason unlocking stops being a blind action** (#775). The
    /// lock decides whether removal is POSSIBLE and the merge state
    /// whether it is DESIRABLE; #753 answered only the first, which was
    /// right as far as it went and left a user clearing a claim with no
    /// idea whether the thing behind it was disposable. With 45% of
    /// rows locked, that is what makes the view unusable.
    ///
    /// Boxed because `Safety` contains this struct, and a plain
    /// `Safety` field here would make the type infinitely sized.
    ///
    /// This does NOT widen the gate. It is carried for display; the
    /// verdict governing the button is still `Locked`, and `is_safe`
    /// never looks inside. A locked worktree that is merged underneath
    /// is still locked.
    pub underlying: Box<Safety>,
}

impl Lock {
    /// Prose for the age, or `None` when it is unknown.
    ///
    /// Whole days, because that is the resolution the decision needs:
    /// nobody unlocks differently for 5 days versus 5 days and 3 hours,
    /// and a precise figure would imply a precision the mtime does not
    /// really carry. "today" rather than "0 days ago", which reads as a
    /// missing value.
    pub fn age_phrase(&self) -> Option<String> {
        match self.age_days? {
            0 => Some("today".into()),
            1 => Some("yesterday".into()),
            n => Some(format!("{n} days ago")),
        }
    }

    /// Whether the process this lock names is PROVABLY gone.
    ///
    /// Its own predicate, mirrored as `lockHolderIsGone` in
    /// `src/lib/worktrees.ts`, because three places now turn on this one
    /// fact -- the row's prose, the row's colour, and which rows a bulk
    /// unlock may touch -- and a `== Some(false)` written out three
    /// times is three chances to drift into `!= Some(true)` (#792).
    ///
    /// That distinction is the whole point. `Some(false)` is the one
    /// decisive signal available here: the reason named a process and it
    /// is not running. `None` means the reason named no process to
    /// check, and it must NOT read as "nothing holds it" -- most locks
    /// not written by our own tooling land there, and treating an
    /// unasked question as a negative answer is how a live claim gets
    /// cleared. `Some(true)` is weak evidence in the other direction and
    /// is not spent as proof either; see `holder_running`.
    pub fn holder_is_gone(&self) -> bool {
        self.holder_running == Some(false)
    }
}

/// Defaults to `Pending`, never `Safe`.
///
/// A partially-constructed `Worktree` must not be deletable: the default
/// is the value a bug is most likely to leave behind, and neither
/// `Pending` nor `Unknown` is deletable.
impl Default for Safety {
    /// Not-yet-checked, which is NOT the same as checked-and-failed.
    ///
    /// This used to default to `Unknown("not yet classified")`, which the
    /// UI rendered as "could not determine: not yet classified" -- a
    /// failed check, in the same grey as a real failure. The fast listing
    /// lands in ~2.6s and classification takes up to ~57s, so for most of
    /// a minute every row claimed its safety check had failed.
    fn default() -> Self {
        Safety::Pending
    }
}

impl Safety {
    /// Only `Safe` may be deleted. Everything else is disabled in the UI
    /// rather than warned past -- a cleanup tool that occasionally eats a
    /// day of work is worse than no cleanup tool.
    ///
    /// `Empty` is deliberately NOT safe, though nothing on the branch
    /// could be lost. #701 is a report that the REPORTING was wrong --
    /// an empty branch was described as holding commits that exist only
    /// here -- not that the gate was too tight. Making `Empty` safe
    /// would silently promote a large, previously-refused population to
    /// one-click deletable as a side effect of fixing wording: 52 of
    /// 296 worktrees on the reporting machine have no upstream, and an
    /// unknown share of those are empty. Widening the only
    /// unrecoverable action in the app is its own decision, taken on
    /// its own evidence, not a rider on a copy fix.
    ///
    /// The user is not stuck: `Empty` says plainly that there is
    /// nothing to lose, and `remove_worktree_forced` -- reached through
    /// a confirmation that quotes this reason -- is exactly the path
    /// for "the app is being careful and I have read why".
    pub fn is_safe(&self) -> bool {
        // Every arm means the same thing: the work is on the default
        // branch and the tree is clean. They are separate variants so the
        // row can say which evidence was used, not because one is safer
        // than another.
        //
        // `DetachedMerged` joined them in #819, and it is the one
        // addition here that is a WIDENING of the allowlist rather than a
        // renaming, so the argument is worth stating. The evidence is
        // `merged_into`'s and is unchanged: ancestry, or an exact
        // patch-id match, the identical bar `Safe` clears. What the
        // detached row lacks is a BRANCH, and a branch is what you would
        // lose by removing a worktree -- so its absence makes removal
        // safer, not riskier. Those rows were previously `Unknown` with
        // no action offered at all, which is the dead end #819 reports.
        //
        // `Prunable` and `Empty` stay out, and for reasons that do not
        // apply here: see `Safety::Prunable` (remove is the wrong verb
        // when there is no directory) and the note on `Empty` above (a
        // large previously-refused population must not be promoted as a
        // side effect of a wording fix).
        //
        // `MergedAsPr` joined in #1440, and it is a widening of the EVIDENCE
        // rather than of the rows: GitHub's record of a merged pull request
        // whose head contains this worktree's HEAD. It is only ever produced
        // from a clean, unlocked, not-in-progress row (it upgrades `Unmerged`
        // and `Unpushed`, which those states outrank), and the delete-time
        // gate re-asks GitHub rather than trusting the scan.
        matches!(
            self,
            Safety::Safe
                | Safety::MergedUpstreamDeleted
                | Safety::MergedNoUpstream
                | Safety::DetachedMerged(_)
                | Safety::MergedAsPr(_)
        )
    }

    /// Display-ready prose for the row, so the UI does not re-derive it.
    pub fn reason(&self) -> String {
        match self {
            Safety::Safe => "merged, pushed, safe to delete".into(),
            Safety::MainCheckout => "the repository's main checkout".into(),
            Safety::Dirty(n) => format!("{n} uncommitted file{}", if *n == 1 { "" } else { "s" }),
            // NAMES the operation, because the remedy differs per
            // operation: a rebase is resumed with `--continue`, a bisect
            // ends with `--reset`. "Something is in progress" would be
            // alarming without being actionable.
            Safety::InProgress { op, conflicts } => {
                let what = match op {
                    GitOperation::Rebase => "rebase",
                    GitOperation::Merge => "merge",
                    GitOperation::CherryPick => "cherry-pick",
                    GitOperation::Revert => "revert",
                    GitOperation::Bisect => "bisect",
                };
                match conflicts {
                    // An unreadable status is NOT zero conflicts, so the
                    // count is simply omitted rather than rendered as 0.
                    None => format!("{what} in progress"),
                    Some(0) => format!("{what} in progress"),
                    Some(n) => format!(
                        "{what} in progress — {n} conflicted file{}",
                        if *n == 1 { "" } else { "s" }
                    ),
                }
            }
            Safety::Unpushed(n) => {
                format!("{n} unpushed commit{}", if *n == 1 { "" } else { "s" })
            }
            Safety::NeverPushed => "never pushed — commits exist only here".into(),
            Safety::MergedUpstreamDeleted => "merged; upstream deleted".into(),
            // MERGED FIRST, then the missing config (#1439). "Never
            // pushed" would repeat the claim this variant exists to
            // retract; "no upstream" says only what was observed.
            Safety::MergedNoUpstream => "merged; no upstream configured".into(),
            // MERGED FIRST, then the detachment (#819).
            //
            // The old wording for this row was "could not determine:
            // detached HEAD", which led with a failure and named a
            // missing branch. Both halves were the wrong way round: the
            // user's question is "can I clear this", the answer is yes,
            // and the detachment is the caveat rather than the headline.
            //
            // The name carries the `at <ref>` when one was resolvable,
            // so the row reads "merged into main — detached at
            // v1.13.0~30". That identifies the checkout, which "detached
            // HEAD" never did.
            //
            // Says "no branch to delete" rather than stopping at
            // "detached", because the reassurance is the part the user
            // came for: the usual worry about removing a worktree is
            // losing the branch, and here there is none.
            Safety::DetachedMerged(at) => {
                format!("merged — {at}, no branch to delete")
            }
            // Names the ROUTE (#1440): the number is GitHub's evidence and
            // the thing a user can go and check, where "merged" alone
            // would read like the offline verdict it is not.
            Safety::MergedAsPr(n) => format!("merged as #{n} on GitHub"),
            // Says what is TRUE of the branch, not what the app will
            // let you do about it. "Nothing to lose" is the fact the
            // user was trying to establish by hand; whether the Remove
            // button is enabled is a separate, more cautious question
            // answered by `is_safe`.
            Safety::Empty => "no commits of its own — nothing to lose".into(),
            Safety::Unmerged => "branch not merged".into(),
            // AGE FIRST, then the reason (#775).
            //
            // #753 led with the reason on the theory that naming the
            // locker separates a live claim from a stale one. Measured
            // once locks accumulated, it does not: all 20 on the
            // reporting machine name one pid, and that pid is alive
            // because it is the surviving parent of workers that
            // finished days ago. So the reason reads as live evidence
            // for every row including every abandoned one.
            //
            // The age is the fact that differs per row and that a stale
            // lock cannot fake. Leading with it means a five-day-old
            // lock READS as five days old, which is the whole ask.
            //
            // The reason still follows, unrewritten. It is the locker's
            // own words and occasionally identifies something real; it
            // has simply stopped being the headline.
            Safety::Locked(lock) => {
                let mut s = "locked".to_string();
                if let Some(age) = lock.age_phrase() {
                    s.push(' ');
                    s.push_str(&age);
                }
                match &lock.reason {
                    Some(why) => s.push_str(&format!(" by {why}")),
                    // Says the lock carries no note rather than
                    // trailing off, which would read as a display bug.
                    None => s.push_str(" — no reason given"),
                }
                // APPENDED after git's reason, never folded into it
                // (#792).
                //
                // `holder_running` was computed on every scan from the
                // beginning and read by nothing but the unlock dialog,
                // so the user learned the holder was dead only AFTER
                // deciding to unlock and opening the confirmation --
                // which is the wrong end of the decision. The row is
                // where the decision is made.
                //
                // After the reason rather than replacing it, because
                // the reason is the locker's own words and rewriting
                // them would be the app inventing a claim on another
                // process's behalf (`Lock::reason` is explicit about
                // this). The row therefore reads "locked 2 days ago by
                // claude agent … — holder process is gone": git's
                // sentence, then ours.
                //
                // Said ONLY for `Some(false)`. `Some(true)` is weak
                // evidence -- on the reporting machine it was true for
                // all 20 locks and every one was abandoned -- and
                // printing "holder still running" on every row would
                // spend that weak evidence as though it were proof.
                // `None` means the reason named no pid to check, and
                // silence is the honest rendering of that.
                if lock.holder_is_gone() {
                    s.push_str(" — holder process is gone");
                }
                // What the row could not say before: whether clearing
                // the lock would reveal something disposable. Without
                // it, unlocking is a leap.
                if lock.underlying.is_safe() {
                    s.push_str(" — merged, would be safe once unlocked");
                }
                s
            }
            // THE SAFE PART FIRST, then the mechanism (#814).
            //
            // #753 gave this row "directory is gone — prunable
            // (<git's reason>)", a large improvement on "could not
            // determine: directory is missing" -- it named a remedy where
            // the old wording named neither cause nor cure -- and #793
            // shipped that remedy as a button. What both left is the
            // READING: the row still opened with a loss ("directory is
            // gone") and a piece of git vocabulary ("prunable"), while the
            // reassurance that nothing can be lost lived only in a
            // tooltip. The issue was filed twice, which is the signal --
            // the page was answering "can I clear this?" with a
            // vocabulary lesson instead of a yes.
            //
            // So the order is inverted. "Nothing to lose" is the answer,
            // the missing directory is why, and git's own reason stays in
            // parentheses because it is what git actually said and
            // occasionally differs.
            //
            // The VERB is still prune, not remove, and `is_safe` still
            // excludes this state. That distinction is correct -- there is
            // no directory to remove, and `git worktree prune` is
            // repo-wide rather than per-row -- and #814 is explicit that
            // it is not asking for the allowlist to widen. What it asks is
            // that being correct stop reading as a warning.
            Safety::Prunable(why) => {
                format!("nothing to lose — its directory is already gone, prune to clear ({why})")
            }
            Safety::Pending => "checking…".into(),
            // Says what IS known, not what could not be checked. The
            // parent repository is gone, so nothing about this
            // checkout's contents can be established -- and the user
            // needs to know that before deciding, not a hedge.
            Safety::Orphaned => "its repository is gone — nothing here can be checked".into(),
            Safety::Unknown(why) => format!("could not determine: {why}"),
        }
    }
}

/// How a checkout stands against its tracked upstream.
///
/// Separate from `Safety` on purpose: safety answers "may I delete
/// this?", while this answers "is this current?". Folding them together
/// would make the main checkout's row a safety verdict about a directory
/// nobody is proposing to delete.
///
/// Comparison is against the last fetch -- reading refs already on disk,
/// never the network. This is a local disk-usage view, and a scan that
/// silently fetched 37 remotes would be both slow and surprising.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "n")]
pub enum Upstream {
    /// Level with the upstream as of the last fetch.
    Current,
    Ahead(u64),
    Behind(u64),
    /// Both sides moved: `.0` ahead, `.1` behind.
    Diverged(u64, u64),
    /// A local-only branch. Normal, not an error -- and distinctly not
    /// "up to date", which is what a bare zero would imply.
    Untracked,
    /// No branch to compare, so the question does not apply.
    Detached,
    Unknown(String),
}

impl Upstream {
    /// Display-ready prose, so the UI does not re-derive it.
    pub fn reason(&self) -> String {
        let commits = |n: &u64| format!("{n} commit{}", if *n == 1 { "" } else { "s" });
        match self {
            Upstream::Current => "up to date with upstream".into(),
            Upstream::Ahead(n) => format!("{} ahead of upstream", commits(n)),
            Upstream::Behind(n) => format!("{} behind upstream", commits(n)),
            Upstream::Diverged(a, b) => {
                format!("diverged: {} ahead, {} behind", commits(a), commits(b))
            }
            Upstream::Untracked => "no upstream — local only".into(),
            Upstream::Detached => "detached HEAD".into(),
            Upstream::Unknown(why) => format!("upstream unknown: {why}"),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Worktree {
    pub path: String,
    pub branch: String,
    pub head: String,
    /// Bytes on disk. `None` until measured -- sizing 202 trees is a walk
    /// over hundreds of thousands of files, so it is deliberately lazy.
    pub size_bytes: Option<u64>,
    pub safety: Safety,
    /// True for the repository's own checkout.
    pub is_main: bool,
    /// How this checkout stands against its upstream.
    ///
    /// Computed for EVERY worktree, not just the main checkout. That
    /// restriction was right when a row's only action was Remove and the
    /// safety verdict answered the only question; Claudify changed it,
    /// and "3 commits ahead" is the evidence for whether there is
    /// anything worth keeping.
    pub upstream: Option<Upstream>,
    /// RFC 3339 timestamp of the branch tip's own commit.
    ///
    /// NOT `merged_at`, which is when the work reached the default
    /// branch. A branch written in March and merged in August has both,
    /// and they answer different questions: this one says how stale the
    /// work is, that one says whether it is already accounted for.
    pub last_commit: Option<String>,
    /// `YYYY-MM-DD` when this branch landed in the default branch.
    ///
    /// The date the work reached the default branch, NOT the branch tip's
    /// own commit date. They coincide for a fast-forward but diverge for
    /// a branch written weeks before it merged, and the merge date is the
    /// one that answers "is this safe to forget about".
    pub merged_at: Option<String>,
    /// Which of this worktree's dirty lines are submodules (#1138).
    ///
    /// `None` means there are no submodules -- the common case, and the
    /// state in 17 of the 18 repositories checked out here. It is NOT a
    /// safety signal: `git status --porcelain` already reports a dirty
    /// submodule as a ` M <path>` line, so `Safety::Dirty` already wins
    /// and plain Remove already declines. What this adds is WHICH kind
    /// of dirt, because "1 uncommitted file" and "a submodule has work
    /// in it" have different remedies.
    #[serde(default)]
    pub submodules: Option<crate::worktrees::submodule::SubmoduleState>,
    /// Git's `locked` line: `Some(reason)`, `Some("")` for a bare lock,
    /// `None` when the worktree is not locked (#753).
    ///
    /// Two levels of Option are not an accident. The OUTER one is the
    /// question "is this locked", and the inner emptiness is "locked,
    /// but the locker left no note" -- git permits `git worktree lock`
    /// with no `--reason`, and emits a bare `locked` line for it.
    /// Collapsing them would make an unlocked worktree and an
    /// unexplained lock the same value, and only one of those refuses
    /// to be removed.
    #[serde(default)]
    pub locked: Option<String>,
    /// Git's `prunable` reason, or `None` when the registration is live.
    ///
    /// No inner Option: git always supplies a reason on this line.
    #[serde(default)]
    pub prunable: Option<String>,
    /// What this worktree would read as with its uncommitted edits set
    /// aside: the lock, push and merge checks that `Dirty` returns ahead
    /// of, run against the committed HEAD (#2114).
    ///
    /// Modelled on `Lock::underlying` (#775), and for the same reason: the
    /// verdict that governs the button (`Dirty`) hid a fact the reader
    /// needed. Measured on one repository, 15 of 25 worktrees were
    /// squash-merged pull requests each carrying a single uncommitted
    /// work-log edit, and every one read only "1 uncommitted file".
    ///
    /// **ADDITIVE, not a change to `Safety::Dirty`.** `Dirty(u64)` stays
    /// exactly what it was on the wire, because the phone companion and
    /// older builds read it; this rides beside it, `#[serde(default)]`, so
    /// a payload without it still parses.
    ///
    /// `Some` only when `safety` is `Dirty`, and then it is the verdict the
    /// tree would have if clean -- including `Locked(..)` for a dirty,
    /// locked tree, which is NOT removable, and `Unknown(..)` when the
    /// checks ran and could not decide. **`None` is "not computed"**: the
    /// row is not dirty, or the classification's budget ran out before the
    /// checks finished. It is never "unmerged": absent is not zero.
    /// Nothing may default it to `Unmerged`, and nothing may read it as a
    /// gate.
    ///
    /// DISPLAY plus the input to `remove_worktree_discarding`, which
    /// re-derives it fresh at delete time rather than trusting this
    /// snapshot. `is_safe` on `safety` stays false for a dirty tree, so no
    /// path removes one without that command.
    #[serde(default)]
    pub dirty_underlying: Option<Safety>,
    /// The paths `git status --porcelain` reported, for a `Dirty` row
    /// (#2114): what a discard would lose, as the confirmation lists it.
    ///
    /// `None` unless `safety` is `Dirty`. CAPPED at [`DIRTY_PATHS_CAP`],
    /// so a tree with thousands of edits does not ship thousands of
    /// strings on every classification event; `Dirty(n)`'s count stays
    /// authoritative, and a list shorter than `n` is a truncation the UI
    /// must qualify ("first 50 of N") and must not offer a discard over,
    /// since the user cannot confirm what they cannot see. One path per
    /// status line: a rename is listed by its new path, and an untracked
    /// directory is listed FILE BY FILE (`status --untracked-files=all`),
    /// so `Dirty(n)` counts those files too. The one exception is a nested
    /// git repository, which git lists as a single `dir/` entry (a trailing
    /// slash marks a directory, never a file).
    #[serde(default)]
    pub dirty_paths: Option<Vec<String>>,
    /// How many paths the UNCAPPED, expanded list has (#2114), when
    /// `dirty_paths` does.
    ///
    /// NOT `Dirty(n)`. `n` is the default `git status` count -- an
    /// untracked directory is one entry in it, so an unmerged dirty row
    /// reads exactly as it always has -- while `dirty_paths` expands every
    /// untracked directory to its files. A list shorter than THIS is a
    /// truncation; comparing with `n` would mistake a directory of fifty
    /// files for a complete list of one. `None` is not computed.
    #[serde(default)]
    pub dirty_paths_total: Option<u64>,
    /// Why "Discard changes and remove" must not be offered for a reason
    /// the status list cannot show (#2114): the tree has a submodule or an
    /// embedded repository, or an untracked path lies in a nested one.
    /// Their git directories and unpushed commits are deleted by
    /// `--force`, and the list would show them as one ordinary path, or as
    /// nothing. `None` means none was found, and is only meaningful with
    /// `dirty_underlying`: both are absent together when not computed. The
    /// command re-derives it fresh and refuses regardless.
    #[serde(default)]
    pub discard_blocker: Option<String>,
}

/// How many uncommitted paths a classified row carries (#2114).
pub const DIRTY_PATHS_CAP: usize = 50;

#[cfg(test)]
mod tests {
    use super::*;

    /// The whole `is_safe` allowlist, stated once so that widening it is
    /// a deliberate edit to a test rather than a side effect.
    ///
    /// Mirrored by `isSafe` in `src/lib/worktrees.ts`, whose own test
    /// asserts the same membership kind by kind. The two MUST agree: this
    /// one is the gate the remove command checks, that one greys the
    /// button, and a disagreement is either a button that lies or a
    /// command that refuses what the page offered.
    ///
    /// `DetachedMerged` joined in #819 and is the only widening since
    /// #732. Written out beside the refusals rather than asserted alone,
    /// because the property worth pinning is the BOUNDARY -- that
    /// `Prunable` and `Empty` did not come with it, and that `Unknown`
    /// (which is what an unmerged detached checkout reports) did not
    /// either.
    #[test]
    fn the_safe_allowlist_is_exactly_the_merged_states() {
        for s in [
            Safety::Safe,
            Safety::MergedUpstreamDeleted,
            // #1439: merged content on a branch with no tracking config.
            // Same `merged_into` evidence as the two above.
            Safety::MergedNoUpstream,
            Safety::DetachedMerged("detached at v1.13.0~30".into()),
            // #1440: GitHub's record of the merge, under the strict rule.
            Safety::MergedAsPr(7),
        ] {
            assert!(s.is_safe(), "{s:?} is one of the merged states");
        }
        for s in [
            Safety::MainCheckout,
            Safety::Dirty(3),
            Safety::Unpushed(2),
            Safety::NeverPushed,
            // Nothing on the branch could be lost, and it is still not
            // one-click removable: #701 reported that the WORDING was
            // wrong, and widening the app's only unrecoverable action on
            // the back of a copy fix is not what was asked for.
            Safety::Empty,
            Safety::Unmerged,
            // #814 is explicit that this allowlist stays strict: there is
            // no directory to remove, so remove is the wrong verb, and
            // prune is repo-wide. That issue is about how the row READS.
            Safety::Prunable("gitdir file points to non-existent location".into()),
            Safety::Orphaned,
            Safety::Pending,
            // What an unmerged detached checkout reports (#819). It must
            // stay out: those commits may exist nowhere else, and having
            // no branch is not evidence that they landed.
            Safety::Unknown("detached HEAD at v1.13.0~30 — not found on main".into()),
        ] {
            assert!(!s.is_safe(), "{s:?} must not be one-click removable");
        }
    }

    /// A GitHub-vouched merge says which route produced it (#1440).
    ///
    /// The number is the evidence: it is what separates this verdict from
    /// the offline `Safe`, and what the user can open to check.
    #[test]
    fn a_github_merge_names_its_pull_request() {
        let r = Safety::MergedAsPr(42).reason();
        assert!(r.contains("#42"), "{r}");
        assert!(r.contains("GitHub"), "{r}");
        assert!(!r.contains("not merged"), "{r}");
    }

    /// The default must never be deletable. A partially-constructed
    /// `Worktree` is what a bug leaves behind, and this is the one place
    /// where getting it wrong deletes someone's work.
    #[test]
    fn the_default_safety_is_not_deletable() {
        assert!(!Safety::default().is_safe());
        assert_eq!(Safety::default(), Safety::Pending);
    }

    /// `Pending` and `Unknown` are different states and must stay
    /// different.
    ///
    /// `Pending` means "not checked yet" and shows as a skeleton;
    /// `Unknown` means "checked, could not decide" and shows as a
    /// failure. Collapsing them is what made every unclassified row
    /// claim its safety check had failed for the first minute of a scan.
    #[test]
    fn pending_reads_as_waiting_not_as_failure() {
        assert_eq!(Safety::Pending.reason(), "checking…");
        let unknown = Safety::Unknown("git exploded".into());
        assert!(unknown.reason().contains("could not determine"));
        assert_ne!(Safety::Pending.reason(), unknown.reason());
        assert!(!Safety::Pending.is_safe());
    }

    /// One of every `Safety` variant, in the fixture's order.
    ///
    /// `InProgress` appears once per `GitOperation`, because the op name
    /// is itself a wire string the frontend matches (`cherryPick`), and
    /// once with an unreadable conflict count.
    fn every_safety_variant() -> Vec<Safety> {
        let in_progress = |op, conflicts| Safety::InProgress { op, conflicts };
        let all = vec![
            Safety::Safe,
            Safety::MainCheckout,
            Safety::Dirty(3),
            in_progress(GitOperation::Rebase, Some(2)),
            in_progress(GitOperation::Merge, Some(1)),
            in_progress(GitOperation::CherryPick, Some(0)),
            in_progress(GitOperation::Revert, None),
            in_progress(GitOperation::Bisect, None),
            Safety::Unpushed(2),
            Safety::NeverPushed,
            Safety::MergedUpstreamDeleted,
            Safety::MergedNoUpstream,
            Safety::DetachedMerged("v1.0.0~3".into()),
            Safety::MergedAsPr(7),
            Safety::Empty,
            Safety::Orphaned,
            Safety::Unmerged,
            Safety::Locked(Lock {
                reason: Some("some tool (pid 123)".into()),
                age_days: Some(2),
                holder_running: Some(false),
                underlying: Box::new(Safety::Unmerged),
            }),
            Safety::Prunable("gitdir file points to non-existent location".into()),
            Safety::Pending,
            Safety::Unknown("git exited 128".into()),
        ];
        // Exhaustive on purpose, with no wildcard arm: a new variant
        // fails to compile here until someone adds it to the list above
        // -- and so to the fixture the frontend is tested against.
        for s in &all {
            match s {
                Safety::Safe
                | Safety::MainCheckout
                | Safety::Dirty(_)
                | Safety::InProgress { .. }
                | Safety::Unpushed(_)
                | Safety::NeverPushed
                | Safety::MergedUpstreamDeleted
                | Safety::MergedNoUpstream
                | Safety::DetachedMerged(_)
                | Safety::MergedAsPr(_)
                | Safety::Empty
                | Safety::Orphaned
                | Safety::Unmerged
                | Safety::Locked(_)
                | Safety::Prunable(_)
                | Safety::Pending
                | Safety::Unknown(_) => {}
            }
        }
        all
    }

    /// The wire format of `Safety`, pinned to a checked-in fixture that
    /// the frontend's own tests read (#1437).
    ///
    /// The two sides were each tested only against themselves: Rust
    /// serialised `InProgress` as `in_progress` with its fields under
    /// `detail`, the TS mirror declared `inProgress` with them
    /// flattened, and every in-progress row rendered "could not
    /// determine: [object Object]" from the day the state shipped.
    /// `src/lib/worktrees.test.ts` feeds each entry of this fixture
    /// through `safetyReason`, so a rename on either side now fails a
    /// test on one side or the other.
    ///
    /// On a deliberate change, replace the fixture with the `actual`
    /// this failure prints.
    #[test]
    fn safety_serialises_as_the_frontend_fixture_says() {
        let actual = serde_json::to_string_pretty(&every_safety_variant()).unwrap();
        // CRLF-normalised: a Windows checkout may convert line endings,
        // and that is not a change to the wire format.
        let fixture =
            include_str!("../../tests/fixtures/safety_variants.json").replace("\r\n", "\n");
        assert_eq!(
            actual.trim(),
            fixture.trim(),
            "Safety's JSON no longer matches the fixture the frontend is tested \
             against. actual:\n{actual}"
        );
        // And it reads back: the fixture is not merely a string that
        // happens to match, it is a valid `Safety` list.
        let back: Vec<Safety> = serde_json::from_str(&fixture).unwrap();
        assert_eq!(back, every_safety_variant());
    }
}
