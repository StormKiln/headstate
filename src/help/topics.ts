/// Every help topic, in one place.
///
/// Content as DATA rather than components, for two reasons. The copy is
/// reviewable as prose without reading JSX around it, and a topic id
/// that does not exist becomes a compile error at the call site rather
/// than an empty Sheet the user opens and closes.
///
/// Markdown because the app already renders it, sanitized, for pull
/// request bodies -- so a table or a list here costs nothing new.
///
/// Written as "what this means for you", NOT copied from the source
/// comments that explain the same rules. A comment says "we do this
/// because X"; help says "this means X". The reasoning behind these
/// rules is in `derive.ts`, `scan.rs` and `docker.ts`, and translating
/// it is the work rather than a formality.
export interface HelpTopic {
  /// Shown as the Sheet's heading. A noun phrase, not a question --
  /// "Worktree safety", not "What is worktree safety?".
  title: string;
  body: string;
}

export const HELP_TOPICS = {
  "needs-attention": {
    title: "What needs your attention",
    body: `A pull request lands here when **it is blocked on you** and nobody else:

- it has **merge conflicts**, or
- its **checks are failing**

Nothing else qualifies, deliberately:

- **Checks still running** do not count — including a re-run after you
  push a fix. A failure that is being re-tested is not a failure yet,
  and nagging you through your own fix is how a list stops being worth
  reading.
- **A missing review** does not count. That is somebody else's move,
  and it appears under *waiting on others* instead.

A conflicted pull request is yours even when it is a draft. You broke
it, draft or not.`,
  },

  "triage-chips": {
    title: "The triage chips",
    body: `These are **filters, not a tally**. Clicking one narrows the list; the
numbers are not meant to add up to the total, and a pull request can
appear under more than one.

*Ready to queue* and *Awaiting review* overlap by design — a pull
request can be both.

**"of N open"** counts every open pull request in view, across the ones
you authored and the ones awaiting your review. The two counts beside
it are subsets of that, chosen by the rules above, so the arithmetic
will not close. That is the intent rather than a defect: a pull request
that is neither blocked on you nor waiting on anyone — a draft, or one
already in the merge queue — belongs in neither.`,
  },

  "pending-reviewers": {
    title: "Who you are waiting on",
    body: `The reviewers who have been **asked and have not yet answered**.

Anyone who has already reviewed is subtracted, so this is who is
outstanding rather than who was ever involved. A comment counts as an
answer: they looked and said something without blocking.

**Seeing nothing here is normal.** It means one of:

- no reviewer has been requested yet
- the repository assigns reviewers instead of requesting reviews — some
  large projects use a bot for this, and then the assignee is shown
- everyone asked has already answered

Silence is not a failure to look. It is the app saying there is nobody
specific to chase.`,
  },
  "worktree-safety": {
    title: "Worktree safety",
    body: `A worktree is **safe** when all three hold: its branch has merged,
nothing is uncommitted, and everything is pushed.

Anything else is reported with what would change it:

| State | What it means | To make it safe |
| --- | --- | --- |
| dirty | uncommitted files | commit or discard them |
| unpushed | commits not on the remote | push the branch |
| never pushed | no upstream at all | push it, or accept losing the work |
| empty | the branch was never committed to | nothing to save — remove it when you like |
| unmerged | the branch has not landed | merge its pull request |

**empty** and **never pushed** look alike and are not. Both branches
have no upstream, but an empty one has no commits of its own either, so
there is nothing that could be lost. It is the scratch worktree you
made to look at something and then worked elsewhere. The row says so
outright rather than leaving you to prove it by hand.

Empty is still not one-click removable, for the same reason the others
are not: the button is reserved for merged, pushed work. Use **Remove
anyway** — the confirmation will tell you plainly that nothing on the
branch would be lost.

Every one of these is re-checked **at the moment you remove it**, not
from the scan. A worktree that went dirty since the page loaded is
refused rather than deleted — and that applies to an empty branch too,
which can still have uncommitted files sitting in its directory.

### When this disagrees with git

If git does not list a branch as merged but this app does, both are
right. A **squash merge** replays your commits as one new commit, so the
originals never become ancestors of the default branch and every
ancestry check says no.

This app compares the branch's whole diff against recent commits on the
default branch instead, which finds the squashed equivalent. Without
that, a measurement on a real machine found ancestry alone recognised
10 of 157 merged worktrees.

That comparison fades once the default branch edits the same files
again. So when you are signed in, a branch the local checks call
unmerged is also looked up on GitHub, and reads **merged as #N** when a
merged pull request into the default branch contains the worktree's
exact commit. A commit made after that pull request's head does not
count. If GitHub cannot be reached, the row keeps what the local checks
found — that is not GitHub saying it is unmerged.`,
  },

  "auto-cleanup": {
    title: "Automatic cleanup reports",
    body: `Runs the same rules the Artifacts view uses and **writes down what it
would have removed** — then stops.

### It cannot delete

There is no removal path in this build. Turning it on gets you a list,
not an action. That is deliberate: enabling a cleanup feature asks you to
trust a rule you have never seen run against your own machine, and no
description substitutes for seeing what it actually picked.

Read a few reports against your real directories. If the list is right,
acting on it is one click in the Artifacts view. If it is wrong, nothing
was lost finding out.

### What it considers

Build output, and **orphaned** virtualenvs only — never stale ones. An
orphan is a fact; a stale virtualenv is a judgement about a project that
still exists, and an unattended pass is the last place to act on a
judgement.

Directories written to in the last few minutes are recorded as
**skipped**, not silently omitted. A build writing into a \`target\` does
not show up in \`git status\`, so this is the only signal there is — and a
directory that keeps being passed over is something you should be able to
see.

### Why the run is capped

A report listing every directory on the machine is one nobody reads,
which is the same as no report.`,
  },
  "stale-venvs": {
    title: "Stale virtualenvs",
    body: `A virtualenv whose project **still exists on disk** but which nothing
has written to in a long time.

Different from an orphan, and the difference is why this is a separate
setting. An orphan is provable: no directory on this machine produces its
name, so nothing can ever use it again. Stale is an inference about what
you intend to do next, and the threshold is a guess.

### What turning this on means

That you are asserting the guess is right for you. Each row shows how
long it has been idle, so the assertion is informed rather than blind.

Removal still re-checks at the moment you act: a virtualenv used since
the list was drawn is refused, and so is one whose age cannot be read.
Being unable to tell how old something is never counts as evidence that
it is disposable.`,
  },
  "poetry-venvs": {
    title: "Poetry virtualenvs, and why there are so many",
    body: `Poetry names each virtualenv after **the absolute path of the project
that created it** — so every worktree gets its own, and deleting the
worktree leaves the virtualenv behind forever.

That is why this list is long. On the machine this feature was built for,
one project that no longer exists on disk at all accounted for 70 of the
90 virtualenvs and 55 GB.

### The three states

**Orphaned** — no directory on this machine hashes to this virtualenv's
name. The path that created it is gone, so nothing can ever use it again.
This is a *fact*, not an estimate, and it is the only state offered for
removal.

**Stale** — the project directory still exists, but nothing inside the
virtualenv has been written to in over 90 days. Shown so you can see it;
never removed automatically, because a project you have not touched since
spring is not the same as one you have abandoned.

**Live** — everything else, including anything that could not be
measured.

### Why "stale" is not offered for removal

Orphaned is provable. Stale is a guess about your intentions, and this
view will not act on a guess. If a stale virtualenv really is finished
with, deleting its project directory makes it an orphan, and then it can
go.

### What is re-checked when you remove

The verdict is re-derived from the filesystem, not taken from the row you
clicked. If a project directory reappeared since the list was built, that
virtualenv is live again and the removal is refused.`,
  },
  "package-updates": {
    title: "What this list shows",
    body: `Runs each package manager this repository uses and reports what is
behind. **It does not apply anything** — the Copy markdown button is the
deliverable, and it carries enough for a Claude session to do the work:
every package, both versions, the manifest to edit, and that ecosystem's
update command.

### Why "Patch only" and not "Safe"

Patch-only is a fact about the version numbers. *Safe* is a claim about
consequences, and nothing here can check whether a patch release broke
something for you. The filter says what it actually does.

### "Could not compare"

Version schemes are not all the same. .NET ships four-part versions,
Python allows epochs and local versions, and some packages publish
strings nothing can order. Those are shown as **unknown** rather than
guessed at.

That matters for the filters: a version wrongly called major would vanish
from "patch and minor", and one wrongly called minor would be offered as
a small change. So the filtered views say how many they are holding back,
because a list that quietly omits them looks complete when it is not.

### If an ecosystem reports an error

That is a check which did **not run** — usually the tool is not on the
PATH a desktop app inherits, which is different from your terminal's. It
is stated rather than shown as an empty list, because "no updates" and
"we could not look" are opposite answers.`,
  },
  "claude-md": {
    title: "CLAUDE.md files and what they cost",
    body: `Every CLAUDE.md in the repository, the files each one imports with
\`@\`, and an estimate of what they cost in context.

### The totals are estimates

The count is characters divided by four. That is the usual rough figure
for prose and it runs low for code blocks and file paths, which these
files are full of. Every number here is labelled *est.* for that reason —
it is a useful comparison between files, not a measurement.

### Why the whole-tree number matters

A 2 KB CLAUDE.md that imports 40 KB of other files costs the 40 KB. The
file's own size tells you almost nothing, which is why the tree total is
shown separately whenever imports add to it.

### Broken and circular imports

Both are **shown**, never dropped. An import pointing at a file that does
not exist is listed as missing, and a file that imports itself through
any chain is marked circular.

Neither is something another tool will tell you about, and quietly
omitting them would make the tree look complete when it is not.

### Read-only

This view does not edit. Seeing what is in these files, and what they
pull in, is the whole of it for now.`,
  },
  "build-artifacts": {
    title: "Build output, and what puts it back",
    body: `Directories a **tool regenerates**: \`target\`, \`node_modules\`,
\`.terraform\`, .NET's \`bin\`/\`obj\`, and gitignored \`dist\`/\`build\`
folders.

That is the whole membership rule, and it is what makes this view safe in
a way the Worktrees view is not. Deleting build output costs a rebuild.
Deleting a worktree with unpushed commits costs the work. Every row here
names the command that restores it.

### Why a folder named \`bin\` might not be listed

Because the name alone proves nothing. A \`bin\` is .NET's build output
only when a project file — \`.csproj\`, \`.fsproj\`, \`.vbproj\` — sits
beside it. Everywhere else \`bin\` usually holds programs a package
*ships*, which nothing regenerates: deleting one breaks the package.

The same rule governs every kind here. A \`target\` needs a
\`Cargo.toml\`, a \`node_modules\` needs a \`package.json\`, and a
\`dist\` must be gitignored. A directory that cannot prove what made it
is left alone.

### Why these are not on the Worktrees page

Build output lives beside your **checkouts**, not inside your worktrees.
On the machine this feature was built for, 108 GB of Rust build output
sat next to main checkouts and only 0.28 GB inside worktrees — so
removing every worktree would not have touched 99.7% of it.

### Sizes arrive after the list

Finding these directories takes about a second; measuring them takes
around a minute. So the list appears first and fills in, and the total
reads "at least" until every repository has answered. A total over a
partial set is not the total.

### "Written recently"

A build writing into a directory does not show up in \`git status\` —
build output is gitignored, so git cannot see it at all. The only
available signal is when the directory was last written, and a row marked
this way may have a build running in it right now.

Removal **refuses** anything written to in the last few minutes, rather
than trusting the list you clicked. Deleting a \`target\` out from under a
running build is the one way this can cost real time instead of a rebuild.

### What is re-checked when you remove

Everything, and from the filesystem rather than from the row. The list
may be minutes old, so before anything is deleted it must still be inside
a scanned folder, still a real directory rather than a symlink, still
recognised as build output, and still idle. A directory that fails any of
those is refused and named in the result — a refusal is the guard
working, not a malfunction.`,
  },
  "bulk-removal": {
    title: "Bulk cleanup, and leaving the page",
    body: `Removals run **on the backend, in one batch** — not one request per
worktree from this page.

### You can navigate away

The work does not belong to this page. Leaving the Worktrees view, or
switching to Docker or Pull requests, does not cancel or pause anything:
the batch runs to completion and the result still arrives as a
notification when it finishes.

What you lose by leaving is only the running count on the button. The
removals themselves are unaffected.

### Why it can take a while

Each worktree is removed with git plumbing, and git has real work to do
per checkout. A repository with fifty worktrees is fifty sequential
operations, so several minutes is normal rather than a sign that
something has stalled.

Progress is reported as a count, not a spinner, so a slow batch is
distinguishable from a hung one.

### Nothing unsafe is removed

Safety is re-checked at deletion time, not just when the list was
scanned. A worktree that became dirty since the scan is refused and
named in the result, so the count of what was actually removed is
always honest.`,
  },
  "orphaned-worktrees": {
    title: "Orphaned worktrees",
    body: `A worktree whose **repository has been deleted**. The directory is
still on disk, still holding its files, and nothing points at it any
more.

### Why nothing here can be checked

Every safety signal in this view works by running git *inside* the
checkout — is it dirty, has it merged, is it pushed. With the parent
repository gone there is no git to run. Not "we did not check": it
**cannot** be checked, by anything, ever again.

So these are kept out of *Remove safe worktrees* entirely. Everywhere
else in this view the app has verified something before offering to
delete it. Here it has not, and you are the only check.

### What Delete does

Asks first, then removes the directory outright. There is no
verification that the work inside ever landed anywhere, because that
verification is exactly what is impossible.

The confirmation names the path, measures how much is in there, and says
that nothing inside could be checked — the one place that advice is
still actionable (#845). It used to fire straight from the row, which
made this the only deletion in the app that destroyed a directory on one
click having verified nothing about it.

If you are unsure, copy the directory somewhere first. Nothing about it
can be recovered afterwards.`,
  },

  "update-schedule": {
    title: "Keeping repositories current on a schedule",
    body: `Runs the same **Update repositories** action as the button, for you,
every N minutes, every N hours, or once a day.

### Fast-forward only, with the same skips

Each repository's default branch is moved only if git can fast-forward
it. A repository with uncommitted changes, on another branch, ahead of
its remote or diverged is skipped and left exactly as it was. Local
commits on a default branch are never rewritten.

### When it runs

It runs while Headstate is running, **including when the window is
hidden to the tray**, and not while the app is quit. Turn it on, and the
first run is one interval later, not at once.

If the computer slept through one or more runs, it runs **once** when
it wakes, within about a minute, not once per missed interval.

It never runs two updates at once. If one is going, the scheduled run
waits for it. **Stop** stops a scheduled run too.

### What you see

The line under the control shows the last automatic run, which a manual
click does not replace, and when the next is due. *Not yet run* means no
automatic run has happened, not that nothing needed updating.

A run that reached no remote is logged once, with a reminder every ten
minutes while it keeps failing, and shows in System Health after two in
a row. It never raises a pop-up.

If the last run could not be saved, the line still shows it, since it is
the run the next one is counted from, and says *not saved* with why.

### When no remote can be reached

A run that reached no remote at all (offline, say) is tried again
sooner than the schedule would: **15 minutes** later, then 30, 60, 120
and so on, doubling for each run in a row that reaches nothing. The wait
never grows past the schedule's own interval, and a daily schedule never
waits past its next daily time, which starts the count again at 15
minutes. The line under the control says *Next: retry* while it is
waiting to retry.

Any run that reaches a remote, even one that only skips repositories,
returns to the ordinary schedule, and so does changing the setting. The
count is kept with the last run, so quitting and reopening Headstate
does not reset it.

### Times

*Daily at* is the desktop's local time. A phone in another time zone
shows the next run in its own, so the clock time can differ.

The schedule can be changed from the phone, and runs on the desktop.`,
  },

  "update-checkout": {
    title: "Two buttons, two questions",
    body: `Two buttons, because they answer different questions.

### Fetch — *is my answer still true?*

Refreshes this repository's view of its remote and **moves nothing**. No
branch advances, no file changes, nothing is deleted. It only makes the
comparisons on this page current.

Worth knowing why it exists: the scan that fills this page never goes to
the network. Every verdict here — merged, unmerged, ahead, behind — is
computed against the \`origin/*\` refs already on disk, because fetching
every remote would turn a one-second view into a thirty-second one and
would hang on a remote that is unreachable.

The consequence is that "up to date with upstream" means *your branch
agrees with the last \`origin\` we saw*, which can both be behind
together. That is why the row prints the age beside it — \`up to date ·
as of 9h ago\` — and why it greys rather than greens once the refs are
more than an hour old. Fetch is how you turn that grey back to green
without changing anything.

Available even on a dirty checkout, which is exactly where it matters:
that is the one case Update refuses.

### Update to latest — *make me current*

Fast-forwards the main checkout to its upstream. This one does move your
branch.

Two deliberate limits:

- **Refused on a dirty tree.** Pulling into uncommitted changes can
  conflict or stop halfway, and recovering from that is not something a
  button should be able to start.
- **Fast-forward only.** A branch that has diverged is reported rather
  than merged. A merge commit created by a background click is not
  something you asked for.

Git's own message is shown either way, including "Already up to date."
when there was nothing to fetch.`,
  },

  "image-states": {
    title: "Stale and superseded images",
    body: `Two overlapping sets, and the difference decides what a bulk removal
takes.

- **superseded** — a newer image exists for the same repository
- **stale** — superseded, *and* nothing is running it, *and* the branch
  it came from has merged

Stale is the safe default. Superseded is wider, and the confirmation
offers it as an opt-in naming exactly how many extra images it adds.

### Images whose use is unknown

Both sets exclude an image the app could not ask about. If \`docker ps\`
cannot be reached, the answer is *unknown*, not *unused* — and treating
unknown as unused is how a bulk removal takes out something a container
needs.`,
  },

  "image-provenance": {
    title: "Where an image came from",
    body: `The app works out what an image was built from two ways:

- a commit-shaped tag, resolved against your local repositories
- the build context and revision recorded by \`docker buildx history\`

Expanding a row shows whichever it found: the commit, its subject, the
directory it was built from, and whether that branch has merged.

### When it shows nothing

**Usually because the image was not built here** — a pulled base image
has no local commit to match. That is ordinary and not a failure.

It can also mean the app is looking in the wrong place: provenance is
resolved against the same directories the Worktrees view scans, so if
every image is unattributed, check that setting.`,
  },

  "build-cache": {
    title: "Build cache health",
    body: `The share of build steps served from cache across your recent builds,
weighted by how many steps each build has — so one trivial target
cannot swing the number.

A cold build is not a problem in itself. A target that **used to be
warm and is not any more** usually means a Dockerfile layer moved, and
everything after it now rebuilds.

Recent builds only, deliberately: averaging months of history hides
exactly the change worth noticing.

### The trade with "clear"

Clearing the build cache reclaims the space beside this number and
turns it cold. The next build of every target starts from nothing.`,
  },


  "scanned-dirs": {
    title: "Scanned directories",
    body: `Where the app looks for git checkouts. It feeds **two** views, which is
not obvious from a setting that appears to be about worktrees:

- **Worktrees** lists every checkout found under these paths
- **Docker** resolves image provenance against these same repositories —
  a commit-shaped tag is matched by asking each repository about it

So a machine configured once works for both, and a machine configured
wrongly breaks both. If Docker images show no provenance at all, this
setting is the first thing to check.`,
  },

  "diagnostic-log": {
    title: "The diagnostic log",
    body: `Off by default. When on, records how long each GitHub request takes and
how much it returned, so a slow view can be diagnosed from evidence
rather than guesswork.

### What it contains

**Timings, counts, and the writes you made.** Every merge, close, review
and branch deletion is recorded with its repository and pull request
number — that audit trail is the point of it, and it names your
repositories.

**Never your token, and never a local path.** Those are stripped on the
Rust side before anything is written, because they carry a username or
a private project name and are no use in diagnosing anything.

Pull request *titles* are not recorded, and neither is any file content.

That matters because the point of the log is to send it to someone — so
read it first. If your repository names are themselves sensitive, this
log is not safe to hand over, and no setting makes it so.

### Where to find it

\`~/Library/Logs/com.pktstorm.headstate/headstate.log\` on macOS.

Safe to leave on — it is noisy rather than expensive — but it is meant
to be turned on while chasing something and off again afterwards.`,
  },

  "poll-interval": {
    title: "How often the app checks GitHub",
    body: `GitHub allows **5,000 rate-limit points per hour**. One poll costs 4, so
even the shortest interval here uses a small fraction of the budget.

Two things the number does not say:

- A **backgrounded window polls at a fifth of this rate**. The interval
  shown is what happens while you are looking at it.
- A manual refresh, and any action that changes a pull request, fetches
  immediately regardless of this setting.

Shortening it costs very little. The reason not to set it very low is
latency on GitHub's side, not the budget.`,
  },

  jira: {
    title: "Jira in Headstate",
    body: `Headstate links your pull requests, worktrees and branches to the Jira
issues they name, shows each issue's status beside them, and says when
a pull request and its issue disagree about where the work is. It is
off by default. Jira Cloud only.

### Setting it up

On the desktop, install Atlassian's CLI, \`acli\`, and sign in:

\`\`\`sh
acli jira auth login --web
\`\`\`

Then turn on **Settings › Jira**. The panel shows whether \`acli\` was
found and is signed in, and lists the project keys it will match. If
Headstate cannot find \`acli\`, set \`HEADSTATE_ACLI\` to its full path
and relaunch.

### How a key is found

A key counts when it is in a pull request's **title** or a **branch
name**:

- titles match upper case only: \`ABC-1: fix login\`, \`[ABC-1]\`
- branch names match any case: \`feature/abc-1-fix-login\`
- worktrees and local branches are read by their branch name

A key counts only when its prefix is **one of your Jira projects**, so
look-alikes such as \`UTF-8\` or \`GPT-4\` are never linked. Click a
project key in Settings › Jira to stop matching it, for a project whose
key collides with your branch names. The chip's tooltip says whether
the key came from the title or the branch.

### When a pull request and its issue disagree

These are decided by Jira's status **category** (To Do, In Progress,
Done), so "In Review" or "In Testing" count as in progress with no
setup. Under **Status expectations** in Settings › Jira you can name
the status a project should be in while a pull request is open, or
after it merges.

| Notice | When |
| --- | --- |
| *This pull request is open, but ABC-1 is still To Do.* | an open, non-draft pull request names an issue in the To Do category |
| *ABC-1 is Done, but this pull request is still open.* | the issue is in the Done category while a pull request for it is open |
| *A pull request for ABC-1 has merged, but the ticket is still In Progress.* | every pull request for the issue is closed or merged, at least one merged, and the issue did not move |
| *A pull request for ABC-1 was closed without merging, and the ticket is still In Progress.* | every pull request for the issue was closed without merging |
| *1 of 3 pull requests for ABC-1 merged.* | some merged and some are still open. Progress, not a warning |

A draft pull request raises nothing, and neither does a status whose
category Jira did not report.

The first two show on pull request rows (the chip turns amber), on the
pull request's page, and on the issue in **My Jira issues**; the
**Needs attention** filter lists them. The last three show only on the
issue's page, because they need every pull request for the issue,
merged ones included, and that takes a search.

**After a merge, Headstate waits** before saying the issue did not
move: 15 minutes by default, set in Settings › Jira (0 for no wait).
Until then the line says how long ago it merged. A Jira automation
that moves issues on merge gets its chance first.

**"Not checked" means the search was partial.** When a search read
fewer pull requests than matched, or could not reach every repository,
or could not tell what became of one of yours, the line says so —
*"…; other pull requests for ABC-1 were not checked"* — and is shown as
plain text, not a warning. A count from a partial search reads "at
least 3".

The search reads pull request **titles** only, and only where you
already work: on GitHub, repositories owned by up to five of the owners
in your lists; on GitLab, up to five of the projects in your lists. A
teammate's pull request that names the key only in its branch, in a
repository you have no list for, is not found.

**A notification, if you want one.** Off by default: Settings ›
Notifications, *A pull request and its Jira issue disagree*. It covers
your own pull requests only, for the first notice in the table and for
a merge the issue did not follow — and only once that is certain:
never for a "not checked" line, and not inside the grace period. Each
pull request and issue is announced once, and nothing already true
when the app started or when you turned it on is announced. Clicking
it opens the issue.

Those same two, the open pull request on a To Do issue and the certain
merge, offer the fix on the page. If Status expectations
names the status the project wants, the button reads *Move ABC-1 to In
Review*; otherwise you choose the status.

### What Headstate can change, and how

Each of these shows the exact command or request first and runs only
after you confirm. Afterwards Headstate reads the result back and shows
what Jira, git, GitHub or GitLab reports, not what it asked for.

- **Move an issue** (*Move to…* on the issue). Runs
  \`acli jira workitem transition --key ABC-1 --status "In Review" --yes --json\`.
  \`acli\` cannot list the moves a workflow allows, so the choices are
  the statuses seen in the project's recent issues, plus any name you
  type. Jira refuses a move its workflow does not allow, and Headstate
  shows Jira's reason.
- **Start work** (on an issue assigned to you that none of your pull
  requests names). Creates a branch, or a worktree beside the
  repository, named from the key and summary — the pattern is set in
  Settings › Jira. It starts from the default branch as last fetched;
  nothing is fetched, and a branch or path that already exists is
  refused. *Also move ABC-1* (unticked by default) moves the issue as
  well; the move is shown in the same confirmation and runs only if git
  succeeded.
- **Link a ticket** to a pull request that names none. Turn on *Mark my
  pull requests that name no ticket* in Settings › Jira, then use the
  *no ticket* marker on the row. It puts the key at the start of the
  title (\`ABC-1: <title>\`).

### What it never does

- **It never moves an issue on its own.** Every move is one you
  confirmed.
- **It never renames a branch.** Linking a ticket changes the title
  only.
- **It never holds your Jira credential.** \`acli\` keeps the sign-in,
  as \`gh\` and \`glab\` do for GitHub and GitLab; Headstate runs it and
  reads what it prints.

### On the phone

My Jira issues, the chips and Go to ticket work on the phone. The phone
holds no Jira credential: every read and every change is relayed to the
paired desktop and run with that desktop's \`acli\`, and a confirmation
names the desktop it runs on. **Settings › Jira is desktop-only.**

### Going to a ticket

**Cmd+J** (Ctrl+J on Windows and Linux), or the *Go to ticket* button
in the header, opens a box from any page. Type a key or paste a Jira link. One pull
request that names it opens directly; several give you a choice; none
starts a search and says what it covered.`,
  },
} as const satisfies Record<string, HelpTopic>;

/// Every valid topic id. A call site passing anything else fails to
/// compile, which is the point of keeping this a literal record.
export type HelpTopicId = keyof typeof HELP_TOPICS;
