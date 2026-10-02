# Issue tracker: OpenSpec

Work for this repo is tracked as OpenSpec changes under `openspec/changes/`, not as Forgejo issues. One change is one issue: a directory `openspec/changes/<kebab-name>/` holding `proposal.md` (why and what), `design.md` (how), `specs/` (delta specs) and `tasks.md` (numbered checkbox tasks). Finished changes are archived to `openspec/changes/archive/YYYY-MM-DD-<kebab-name>/`.

Use the OpenSpec skills rather than hand-rolling the files: `/opsx:propose` creates a change, `/opsx:update` revises one, `/opsx:apply` works through its tasks, `/opsx:archive` finishes it.

## Conventions

- **Create an issue**: `/opsx:propose` with the issue's content. The change name is the issue's identifier.
- **Read an issue**: read every file in `openspec/changes/<name>/`.
- **List issues**: the directories in `openspec/changes/` other than `archive/`. Each one's triage state is its `Status:` line.
- **Triage state**: a `Status: <label>` line directly under the title of `proposal.md` (see `triage-labels.md`). A change with no `Status:` line is unlabeled.
- **Comment on an issue**: append to a `## Comments` section at the bottom of `proposal.md`, dated.
- **Tickets**: a change's tickets are the numbered groups in its `tasks.md` (`## 1. …`, `## 2. …`), in dependency order, blockers first. A group that depends on another says so on its first line (`Blocked by: 1, 2`). A ticket is done when all its checkboxes are ticked.
- **Close (done)**: `/opsx:archive`, once every task is ticked. Archiving merges the delta specs into `openspec/specs/`.
- **Close (wontfix)**: set `Status: wontfix` and give the reason under `## Comments`. Do not archive it: archiving would merge its specs. Leave deleting the directory to the owner.

## Pull requests as a triage surface

**PRs as a request surface: no.** _(Set to `yes` if this repo treats external PRs on Forgejo as feature requests; `/triage` reads this flag.)_

## When a skill says "publish to the issue tracker"

Create an OpenSpec change with `/opsx:propose`, and put the `Status:` line under the title of its `proposal.md`.

## When a skill says "fetch the relevant ticket"

Read `openspec/changes/<name>/`. The user will normally pass the change name, or a task group number within it.

## Wayfinding operations

Used by `/wayfinder`. A wayfinding map holds decisions, not a build, so it is not an OpenSpec change. It lives as local markdown under `.scratch/<effort>/`; once the way is clear, the build becomes one or more OpenSpec changes.

- **Map**: `.scratch/<effort>/map.md` (the Notes / Decisions-so-far / Fog body).
- **Child ticket**: `.scratch/<effort>/issues/NN-<slug>.md`, numbered from `01`, with the question in the body. A `Type:` line records the ticket type (`research`/`prototype`/`grilling`/`task`); a `Status:` line records `claimed`/`resolved`.
- **Blocking**: a `Blocked by: NN, NN` line near the top. A ticket is unblocked when every file it lists is `resolved`.
- **Frontier**: scan `.scratch/<effort>/issues/` for files that are open, unblocked, and unclaimed; first by number wins.
- **Claim**: set `Status: claimed` and save before any work.
- **Resolve**: append the answer under an `## Answer` heading, set `Status: resolved`, then append a context pointer (gist + link) to the map's Decisions-so-far in `map.md`.
