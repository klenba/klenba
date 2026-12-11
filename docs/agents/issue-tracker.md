# Issue tracker: GitHub issues on the klenba project

Tickets are GitHub issues in `klenba/klenba`, on the org project **klenba** (`github.com/orgs/klenba/projects/1`). The issue comes first and says what is wanted. When the owner names an issue to work on, the agent creates its OpenSpec change on a branch, a directory `openspec/changes/<kebab-name>/` holding `proposal.md` (why and what), `design.md` (how), `specs/` (delta specs) and `tasks.md` (numbered checkbox tasks), and opens a draft PR. One issue has one change, and the work is iterated in the change, in that PR. Finished changes are archived to `openspec/changes/archive/YYYY-MM-DD-<kebab-name>/`.

The board's Status runs Backlog → Ready → In progress → In review → Done. Nothing in Backlog is yours to start.

Use the OpenSpec skills rather than hand-rolling the files: `/opsx:propose` creates a change, `/opsx:update` revises one, `/opsx:apply` works through its tasks, `/opsx:archive` finishes it.

## Conventions

- **Create an issue**: `gh issue create -R klenba/klenba --project klenba`, saying what is wanted, with a triage label. It starts in Backlog. Its OpenSpec change comes later, when the owner names it to work on.
- **Read an issue**: `gh issue view N --comments`, then, once it has one, every file in its change, `openspec/changes/<name>/` (the claim comment names it).
- **List issues**: the board, or `gh issue list -R klenba/klenba` (commands below).
- **Triage state**: a label on the issue (see `triage-labels.md`). An issue with none is unlabeled.
- **Comment on an issue**: `gh issue comment N`.
- **Tasks**: the numbered groups in a change's `tasks.md` (`## 1. …`, `## 2. …`) are its order of work, blockers first. A group that depends on another says so on its first line (`Blocked by: 1, 2`). A group is done when all its checkboxes are ticked.
- **Work on an issue**: only the one the owner names. Claim it before you branch: set Status to In progress, and comment the branch and the change's name on the issue, so a second agent sees it is taken. On the branch, create the change with `/opsx:propose` and open a draft PR whose body says `Closes #N`. Iterate in the change: `/opsx:update` revises it, `/opsx:apply` works through its tasks. When the PR is finished and CI is green, set Status to In review and leave it in draft. The owner merges, which closes the issue and moves it to Done. Never set Done yourself.
- **Close (done)**: the PR that ticks the change's last task also archives it with `/opsx:archive`, which merges the delta specs into `openspec/specs/`.
- **Close (wontfix)**: `gh issue close N --reason "not planned"`, with the `wontfix` label and the reason as a comment. If it has a change, do not archive it: archiving would merge its specs. Leave deleting the directory to the owner.

```sh
# Ready items (item-list's default limit is 30, so keep --limit)
gh project item-list 1 --owner klenba --limit 500 --format json \
  --jq '.items[] | select(.status=="Ready") | "\(.content.number) \(.title)"'
# Set issue N's Status: 47fc9ee4 In progress, d5b755b0 In review
item=$(gh api graphql -F n=N -f query='query($n:Int!){repository(owner:"klenba",name:"klenba"){issue(number:$n){projectItems(first:5){nodes{id project{number}}}}}}' \
  --jq '.data.repository.issue.projectItems.nodes[] | select(.project.number==1) | .id')
gh project item-edit --id "$item" --project-id PVT_kwDOFBq9a84BvZ1C \
  --field-id PVTSSF_lADOFBq9a84BvZ1CzhtaLe4 --single-select-option-id 47fc9ee4
```

## Pull requests as a triage surface

**PRs as a request surface: no.** _(Set to `yes` if this repo treats external PRs on GitHub as feature requests; `/triage` reads this flag.)_

## When a skill says "publish to the issue tracker"

Create the issue on the board, as "Create an issue" says. Its OpenSpec change comes when the owner names it to work on.

## When a skill says "fetch the relevant ticket"

`gh issue view N --comments`, then, if it has a change (its claim comment names it), read `openspec/changes/<name>/`. The user will normally pass the issue number.

## Wayfinding operations

Used by `/wayfinder`. A wayfinding map holds decisions, not a build, so it is not an OpenSpec change. It lives as local markdown under `.scratch/<effort>/`; once the way is clear, the build becomes one or more OpenSpec changes.

- **Map**: `.scratch/<effort>/map.md` (the Notes / Decisions-so-far / Fog body).
- **Child ticket**: `.scratch/<effort>/issues/NN-<slug>.md`, numbered from `01`, with the question in the body. A `Type:` line records the ticket type (`research`/`prototype`/`grilling`/`task`); a `Status:` line records `claimed`/`resolved`.
- **Blocking**: a `Blocked by: NN, NN` line near the top. A ticket is unblocked when every file it lists is `resolved`.
- **Frontier**: scan `.scratch/<effort>/issues/` for files that are open, unblocked, and unclaimed; first by number wins.
- **Claim**: set `Status: claimed` and save before any work.
- **Resolve**: append the answer under an `## Answer` heading, set `Status: resolved`, then append a context pointer (gist + link) to the map's Decisions-so-far in `map.md`.
