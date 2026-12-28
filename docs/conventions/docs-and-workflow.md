# Documentation and workflow

Which documentation tree owns what, how a slice is built and reviewed, and how markdown in this
repository is formatted.

## Documentation

Canonical docs are an **mdBook in `book/`** (content under `book/src/`, TOC in
`book/src/SUMMARY.md`), published to GitHub Pages on push to `main` via `.github/workflows/docs.yml`
(path-filtered to `book/**`; mdBook pinned to 0.5.4; Pages actions SHA-pinned like `ci.yml`). Write
new documentation there, derived from source — the loose top-level `docs/*.md` files are legacy
bootstrap notes being retired. Two trees under `docs/` are not leftovers and stay. The first is
**`docs/conventions/`** — this tree: the durable working rules contributors and agents follow,
indexed from `CLAUDE.md`. It documents not the system but the work on it, which is why it is not in
`book/`. The second is the planning tree: `docs/plan.md` is the lean live tracker (phase status +
slice summaries), and `docs/plans/` holds the full per-phase slice histories (`phase-2-ipc.md` /
`phase-3-vm.md` / `phase-4-servers.md`), the three inter-phase cleanup trackers (`phase-5-prep.md`,
`phase-6-prep.md` and `phase-7-prep.md` — one PR-sized chunk per session), and the Phase 5 design +
slice plan (`phase-5-musl-fs.md` — locked decisions D1–D13 and slices 5.0–5.11 with per-slice
scope/proof; read it before starting any Phase 5 slice), and its Phase 6 counterpart
(`phase-6-virtio.md` — locked decisions H1–H12 and slices 6.1–6.10; read it before starting any
Phase 6 slice), and Phase 7's (`phase-7-userland.md` — locked decisions J1–J14 and slices 7.1–7.13;
read it before starting any Phase 7 slice). A pre-phase review belongs **in that tracker**, not in a
loose `*-RECOMMEND.md` at the repo root: those drafts go stale silently because nothing links them
and no PR is obliged to update them. Build locally with `mdbook build book`; output `book/book/` is
gitignored.

To install mdBook or preview the book locally, use the `mdbook-preview` skill.

The per-slice design and plan documents land in **`docs/superpowers/specs/`** and
**`docs/superpowers/plans/`** (the name is historical — slices 5.10a–6.2 were built with the
superpowers plugin, which is retired; see [Slice workflow](#slice-workflow) for the rules that
replaced it). That is the fourth documentation tree and it is deliberately narrow: `book/` stays
canonical for how the system works, `docs/conventions/` for the rules the work follows,
`docs/plan.md` + `docs/plans/` for slice *status*, and the specs-and-plans tree holds the reasoning
behind one slice — the decisions considered and rejected, the per-task steps, the verification plan.
The phase tracker links to the spec by relative path rather than restating it; keep it that way, or
the two drift and the tracker is the one people read.

**Amending a merged spec means rewriting its operative paragraphs**, not adding a banner above them:
an implementer reads the decision text, not the preface. Chunk 4's H2 first reached the IRQCTL spec
as a banner over I4 and I9 that still described the driver-side probe H2 replaced; a review caught
it.

**Before naming a decision series, grep the docs for the letter.** `D`, `H` and `J` are the phase
decisions, and `L`, `S`, `T`, `N`, `W`, `Q`, `X` and `Y` are in use too (`L1`–`L3` are page-table
levels; `X1`–`X12` are slice 7.1's and `Y1`–`Y9` slice 7.2's). Phase 7's series was first drafted as
`L1`–`L14` and had to be relabelled.

Two habits from 5.10a worth keeping, both of which caught real defects that slice-level review
missed. **Give a fresh reviewer the diff as a file** and ask it to verify arithmetic by hand rather
than confirming that tests exist — that is what caught a tautological cap test whose assertion held
with the clause deleted. And **run the whole-branch review against `book/`**: every task in a
subagent run sees one crate, so nobody re-reads the published docs, and 5.10a reached its final gate
with the mdBook still asserting `BDEV_WRITE` answers `EROFS`. `docs.yml` is path-filtered to
`book/**`, so a slice that forgets the book ships a Pages site contradicting its own code, silently
and indefinitely.

A third habit, from 5.10b, and the sharpest one: **the dominant defect class in a subagent-driven
slice is a doc comment or test that was true when written and was falsified by a LATER TASK IN THE
SAME BRANCH.** Five instances in one slice — a `Blocks::zeroed` comment saying mkfs writes no sparse
files (task 2 added them), a `next_dir_chunk` comment saying its second iteration is unreachable at
boot (task 8's probe reaches it), two copies of an indirect-slot count that was simply miscomputed,
and worst, `callnr.rs`'s `vfs_open_payload_offsets_are_ordered_and_disjoint` — whose
`assert_eq!(fields.len(), 2, "a VFS_OPEN payload field was added")` and accompanying "there is no
`flags` field until 5.10b" comment were left untouched **by the task that added the flags field**,
disarming the very tripwire written to catch it. Each task sees one crate and no task re-reads its
neighbours' prose, so nobody catches these. Make it a whole-branch step: grep the touched crates for
every `unreachable`, `nothing reaches this`, `there is no X yet`, and `until slice N` claim, and for
every `assert_eq!(fields.len(), N)` or similar count-the-fields tripwire, and check each against
what the branch actually added. **A tripwire the adding branch does not grow is worse than none**,
because it reads as coverage.

That sweep is owed by a **review-fix round** too, not just by the slice, and a rename or a moved
path is its loudest trigger: a reviewer works finding-by-finding inside one crate, so the copies
living in `book/`, `tests/qemu-boot.expected` and `docs/plans/` are exactly the ones nobody looks
at. 5.10b's review named three falsified claims; grepping the old names across the whole tree found
four more (`book/`'s `insert_entry`, two `/etc/deny` comments in VFS, and the expected-marker file's
commentary on a probe that had been re-aimed). There are ten marker files under `tests/` — five
pairs: a common pair, one per machine (`gpu`, `ramfb`; one per root backend until pre-Phase-7 chunk
9), the reboot's and the stubs boot's — and all ten carry commentary. Run `grep -rn '<old name>'
--include='*.rs' --include='*.md' --exclude-dir=target --exclude-dir=external .` before committing,
every time something is renamed or relocated. The two `--exclude-dir`s are not optional: unbounded,
the walk of `target/` takes hours (pre-Phase-7 chunk 7 — a subagent's sweep ran for nine and its
result was never read).

A review fix that **rewords a claim** owes the same sweep as a rename: 5.11 corrected "the first
`CPF_WRITE`-required refusal" in four files and left the fifth copy in `tests/qemu-boot.expected`'s
commentary. Grep the *phrase* across `tests/ book/ docs/ CLAUDE.md` before committing any review
fix. And read every `book/` chapter a slice touches **end to end once**, not diff-wise: 5.11's two
remaining defects were self-contradictions 190 and 24 lines apart in the same chapter.

**A spec's "this needs no check" is a claim to test, like any other.** Slice 7.2's Y6 gave `mmap` no
rule on the grounds that `brk`'s new check kept the two apart; the task that built the check found
the state the argument missed — no live mapping, so nothing for the break to stop at — and the spec
was the defect. When a decision rests on "the other side already prevents it", the task that builds
the other side owes a test of the state where it does not.

**A subagent's report is a claim about its work, not evidence of it.** Verify the artifact, not the
account — a handback can describe prose the agent did not write and cite a report file it never
created. This is also why work dispatched in parallel needs a dedupe pass: two agents given
overlapping source will each write the shared rules, and the duplicates drift immediately.

**A subagent's hand-back does not end its background jobs.** Look for its leftover processes before
trusting the report or starting a boot: a job still running is a result the report cannot have read,
and a leftover QEMU breaks the next boot ([Fed boots](./build-and-boot.md#fed-boots)).

**Agents sharing one worktree need three rules.** Each commits with an explicit pathspec (`git
commit -- <paths>`), never `git add -A`. Only one agent boots at a time, and nobody edits a `.rs`
file while a boot run is in progress — `cargo run` rebuilds from whatever is on disk. And nothing
else is edited while a mutation run is live: it reverts with `git checkout -- <file>`, which takes a
concurrent edit with it.

For the mutation-testing discipline (how a mutation is applied, observed, and reverted; the
boot-marker gotchas; the cases with no available proof), see
[`testing-and-markers.md`](./testing-and-markers.md).

## Slice workflow

Every slice or prep chunk beyond a one-line fix runs these seven steps in order. No plugin enforces
them; this section does. The habits in [Documentation](#documentation) above are how steps 4 and 5
are actually carried out.

1. **Spec, approved before any code.** `docs/superpowers/specs/YYYY-MM-DD-<topic>-design.md`, dated
   the day it is written. It states what exists and what the slice changes, the decisions with their
   rejected alternatives, a **Verification** section naming the host test, boot marker or mutation
   that proves each behaviour, the documentation owed in the same PR, and a **Rulings to check**
   table — each decision the phase file did not already make, with an *If wrong* column saying what
   undoing it costs. The user approves the spec before implementation starts. A bounded change (a
   prep chunk, a doc fix) may get its design in chat instead, but still gets the approval.
2. **Plan.** `docs/superpowers/plans/YYYY-MM-DD-<topic>.md`: global constraints, a **Review Focus**
   list (the edge cases a reviewer should attack, each with the test that pins it), and numbered
   tasks. Each task lists its files, names the test or marker that proves it, and ends in its own
   signed, signed-off commit. The last task is always documentation, trackers and the whole-branch
   sweep. **The plan is not authority:** when a review finding contradicts the plan, the spec wins
   and the plan is corrected in the same branch. **Order the tasks so each one boots:** a task that
   takes a default away comes after the task that supplies its replacement (7.1's plan emptied a
   dead process's descriptors two tasks before `fork` handed a child its own, and needed a temporary
   bridge to keep the boot alive between them).
3. **Build test-first.** Write or name the failing check before the implementation — a host `cargo
   test` for logic in a host-testable crate, a QEMU boot marker for kernel and server behaviour (the
   kernel has no host tests; see [`kernel.md`](./kernel.md)). Debug by finding the root cause before
   proposing a fix: reproduce, read the trace, then change code. Record every decision made along
   the way in the plan's ledger. Each task goes to a fresh subagent with the spec, its plan task and
   the files it touches, on whatever model the coordinating agent judges right for the job; a review
   against the spec and plan follows each task before the next starts. A subagent may commit its own
   task but never pushes, opens a PR, or forces anything.
4. **Definition of done.** A slice is done only when every item has been run and its output read:
   - each behaviour in the spec's Verification section has a host test or boot marker that was
     observed to pass, and each new guard has a mutation observed to move its marker, or an honest
     "nothing moves" row (see [Mutation testing](./testing-and-markers.md#mutation-testing));
   - every gate [`ci.md`](./ci.md) lists as run-locally passes, and the **four boots** CI runs pass
     locally: **both** full boots pass `check-boot-log.sh` with their kind — the default boot as
     `gpu` and a `MINIXRS_FB=ramfb` one as `ramfb`, each fed and typed, and each *failing* the
     other's kind; the reboot of the default boot's image passes `check-boot-log.sh reboot`; and the
     short `--features boot-stubs` boot passes `check-boot-log.sh stubs` (see
     [Markers](./testing-and-markers.md#markers); the commands and their order are in
     [`build-and-boot.md`](./build-and-boot.md));
   - both full boots pass the screen check with **both** verdicts, `typed=yes` and `scrolled=yes`
     (`tools/screendump.sh` beside each boot, which also types the keyboard line the battery — and
     so `init`'s `battery ok` — waits for; see
     [The screen check](./testing-and-markers.md#the-screen-check) and
     [The typed look](./testing-and-markers.md#the-typed-look));
   - a slice that changes a server's prologue, its lookups, or when it first blocks has also run the
     hand-run stubs-on full boot of [Prologue ordering](./servers-and-drivers.md#prologue-ordering);
   - the stale-claim sweep and the `book/` sweep from [Documentation](#documentation) are done;
   - the slice's box is checked in `docs/plan.md` and its phase file, as
     [`git-and-prs.md`](./git-and-prs.md) requires.
5. **Review before push.** After the last task, a **fresh reviewer** — an agent with no stake in the
   implementation — gets the branch diff as a file (`git diff origin/main...HEAD`), the spec, and
   the plan's Review Focus, never the implementer's summary of what it did. It checks the code
   against the spec, verifies arithmetic by hand, and re-reads every touched `book/` chapter end to
   end. Fix rounds follow, each owing the grep-the-phrase sweep. The user then reviews the diff in
   Hunk (below). Nothing is pushed until both reviews are clean.
6. **Triage the trail after the push.** The push starts the project's review agents on the PR's
   Entire trail, and a fix made for one of their findings is a review-fix round like any other,
   owing the same sweeps. [Review tooling: Entire trails](#review-tooling-entire-trails) is the
   rule.
7. **Report the rulings.** The final summary lists every decision made on the user's behalf — from
   the spec's table and from the ledger — with what each costs if it was wrong. A ruling the user
   never hears about is one they cannot undo.

### Phase close: cut a release

A phase's close-out prep includes one chunk that publishes the five library crates, so crates.io
never falls a whole phase behind `main` again — `0.1.0` stood for three phases before `0.2.0`
replaced it. [`RELEASING.md`](../../RELEASING.md) has the steps; the chunk goes after the prep's
dependency refresh and its tag is the user's to push.

## Review tooling: Hunk

Code review happens in a live Hunk diff session in the user's terminal, driven from here with `hunk
session …` (never `hunk diff`/`hunk show` directly — the TUI is the user's; the `hunk-review` skill
at `hunk skill path hunk-review` has the full CLI). Two standing rules:

- **Open every session with `--experimental`** (`hunk diff --experimental origin/main...HEAD`), so
  notes can carry STML. A session without `stml` in `hunk session context --json`'s
  `experimentalFeatures` rejects markup and silently falls back to plain summaries.
- **Author notes in STML, not plain text** — `hunk session comment apply … --stdin` with a `markup`
  field per item, `--summary` kept as a real one-line fallback. Read `hunk markup guide` first and
  preview at the session's `noteMarkupWidth` with `hunk markup render - --width N`. `<code>` is a
  *block* tag: identifiers inline go in `<c fg="accent">…</c>`; `&harr;` is not an entity, use the
  literal `↔`. A useful shape is a severity `<badge>` + bold title, a rounded `why` box, a rounded
  `fix` box, and a dim `see also` line.
- PR review comments (Grok, a reviewer) get mirrored into the session as one `comment apply` batch,
  one note per thread anchored at the thread's `newLine`, `author` set to the reviewer's name.

## Review tooling: Entire trails

Entire opens a **trail** for every pull request, and the trail is where the service-side review
lands. Three of Entire's preset agents review this repository, added to the `gh/minixrs` project on
2026-12-26:

| Agent             | Harness | Reports                                                                |
| ----------------- | ------- | ---------------------------------------------------------------------- |
| `code-review`     | codex   | bugs, regressions and broken invariants the change introduces          |
| `security-review` | claude  | vulnerabilities with an exploit path through the changed code          |
| `slop`            | claude  | a small / medium / large rating of avoidable, low-trust work, itemised |

- **The agents are project configuration on entire.io, not a file in this repository.** Nothing
  under `.entire/` names them: `entire project agent list` is the only place to see them, and
  `entire project agent add <preset>` — the user's to run — the only way to change them.
- **They run on a push to a PR that is ready for review**, never on a draft, and each reads the diff
  from its base. `code-review` reads `CLAUDE.md` *as it is at the diff base*, so a PR cannot rewrite
  the rules it is reviewed against. None of them builds or boots anything: a finding is a reading of
  the code, and QEMU is still what proves kernel behaviour.
- **After every push, read the dashboard**: `entire trail finding` on the PR's branch (`--severity
  high,medium` to narrow it, `entire trail finding show <id>` for one). A run can take up to twenty
  minutes, so an empty dashboard straight after a push proves nothing: check the dashboard's
  `Agents:` line, which reads `no project agent is on this change` when none has run.
- **Every finding is settled before the merge.** Fix it and `entire trail finding resolve <id> -m
  <commit>`, or `entire trail finding dismiss <id> -m <reason>` when it is wrong or out of scope —
  the reason is what makes a dismissal reviewable. Answer or question one with `entire trail finding
  reply <id> -m …`. `entire trail finding apply <id> --check` tests a suggested patch before it
  touches the worktree.
- **Feedback on a trail is a finding, never a trail comment**: comments are for people. An agent
  that reviews a branch here posts with `entire trail finding add`.
- `entire trail rerun-review` reviews the current head again without a new push; it spends the
  project's agent budget, so it is the user's call.
- **A merged trail stays `open`**: the service refuses to close a trail that has changes (`only
  trails without changes can be opened or closed`), so the `PHASE` column — `complete` once merged —
  is the one to read in `entire trail list --project gh/minixrs`, not `STATUS`.
- These agents are **in addition to** the fresh reviewer and the Hunk pass of step 5, which happen
  before anything leaves the machine. They are not a gate GitHub enforces; the discipline is this
  section.

## One home is not enough: the pointers have to land

Every rule in this tree has exactly **one** home, and every other file that needs it links there
instead of restating it. Deduplicating is only half of that contract, and it is the half that is
easy to check. The other half is that the links still arrive at the section holding the rule — and a
dedupe pass that verifies only single-ownership will pass a tree full of pointers into nothing.

This has now failed twice in the same week, both times found by a reviewer rather than by the sweep
that had just declared the tree clean: a confused-deputy link into `abi.md` that resolved to a file
with no such rule in it, and slice 5.9's back-link that resolved to the right file but the wrong
section. In both cases the rule *did* have one home. Nothing pointed at it.

So the check is two questions, not one:

1. Does this rule appear in exactly one place?
2. Does every reference to it resolve to **that place** — right file, right section?

Question 2 is mechanical and `tools/check-md-links.py` answers it: every relative markdown link
names a file that exists, and every `#fragment` names a heading that really renders to that anchor.
It runs in CI's `fmt` job and blocks. Run it locally after any move, rename, or dedupe:

```bash
python3 tools/check-md-links.py             # check the tree
python3 tools/check-md-links.py --self-test # prove the check still fails on breakage
```

**Do not hand-roll an anchor slugger instead.** Three separate attempts in this repository got
GitHub's rules wrong and reported working links as broken — collapsing runs of whitespace (GitHub
emits one hyphen per space), stripping `_` (GitHub keeps it, so `#…sys_diagctl` and `#naked-_start…`
are correct), and scanning line by line (dprint reflows prose, so a link's `[label]` and its
`(target)` routinely land on different lines). Acting on any of those first runs would have
"repaired" links that already worked. The script encodes all three corrections.

Question 1 stays manual, and the trap there is the fix itself: consolidating a rule into one section
and then *summarising it* at the old site recreates the duplicate under a different wording, which
drifts faster than a verbatim copy would. The old site gets a sentence naming the rule and a link —
never a paraphrase of what the rule says.

## Markdown formatting

All markdown in this repository wraps prose at **100 columns**. This is mechanical, not a habit.
**`dprint check` blocks in CI** as a step of the `fmt` job (see [`ci.md`](./ci.md)), so unformatted
markdown fails the PR the same way unformatted Rust does.

Configuration is `dprint.json` at the repo root, pinning dprint-plugin-markdown by checksum. Tables,
fenced code blocks, and bare URLs are exempt — dprint leaves them alone. `<!-- dprint-ignore -->`
exempts the block that follows it.

**Files the Entire CLI generates are exempt, not reformatted.** `.entire/agent-guide.md` and
`AGENTS.md` are in `dprint.json`'s `excludes`, and the Entire-managed block at the foot of
`CLAUDE.md` sits inside `<!-- dprint-ignore-start -->` / `<!-- dprint-ignore-end -->`. Entire
rewrites all three, so formatting them would be undone by its next run — and reflowing would join
the `@.entire/agent-guide.md` import and the guide's one-command-per-line listings into paragraphs.

**`textWrap: "always"` reflows a whole paragraph**, so consecutive lines separated only by a newline
are joined before being rewrapped. Anything that must keep its own line has to be a real markdown
block: a list item, a table row, or a paragraph separated by a blank line.

The installer puts the binary at `~/.dprint/bin/dprint`, which is **not** on `PATH` — use the
absolute path or add it.

**`grep -F` lies on formatted prose.** dprint wraps *inside* multi-word backticked tokens, so a
phrase that is present can still fail to match. Verify with whitespace normalised:

```bash
python3 -c "
import re,sys
norm=lambda s: re.sub(r'\s+',' ',s)
print(norm(sys.argv[1]) in norm(open(sys.argv[2],encoding='utf-8').read()))
" 'phrase to find' path/to/file.md
```

**A nested fence must be the last element inside its outer fenced block.** Prose after it makes
dprint close the outer fence early and strand that prose outside the block.

To prove a reformat changed no content, compare the **non-whitespace character sequence** before and
after. `git diff --ignore-all-space` is useless here: a reflow joins and splits lines, which git
sees as hundreds of changed lines.

Rust doc comments are out of scope — rustfmt does not reflow them and there is no gate that would.

```bash
dprint fmt          # format everything
dprint check        # verify, exactly as the fmt job does
```

## Plan status

Slice status is tracked as a GFM checkbox in the slice's own plan file, checked by the slice's own
PR. See [`git-and-prs.md`](./git-and-prs.md) for the full rule — this file does not restate it.
