# Decision records

A decision record is a short document that states one design decision before the code that
implements it: what problem it solves, what it must not break, what was chosen, what was
rejected and how we will know it holds. Records are reviewed and accepted as described in
[0001](0001-decision-records.md).

These records cover SoundCraft only. Adopting the process in other Craft repositories would
be a separate craft-contrib RFC. 0001 is itself still Proposed: until a maintainer who did not
write it accepts it, no record here is binding.

## Index

| Record | Title | Status | Scope | Link |
|---|---|---|---|---|
| 0001 | Decision records | Proposed | How records are proposed, reviewed, accepted and tracked | [0001-decision-records.md](0001-decision-records.md) |
| 0002 | Unsafe code | Proposed | Where `unsafe` may appear and what each exception documents | [0002-unsafe-code.md](0002-unsafe-code.md) |

Adding, accepting, amending or superseding a record updates this index in the same PR. It does
not ordinarily change `AGENTS.md`, which only points agents here.

Before starting work, also read [`docs/lessons.md`](../lessons.md): mistakes from this
repository's history that are worth not repeating.

## When a record is needed

Write a record before implementing:

- a new subsystem or a new crate;
- a cross-cutting change: one that alters a rule several crates follow, or a layer boundary;
- a change to a realtime path (the audio callback and what it calls);
- a new file format, or a change to how a saved file is read or written;
- new `unsafe` code outside the places [0002](0002-unsafe-code.md) allows, or a manifest change
  that weakens the `unsafe_code` lint;
- an alpha or beta gate, or a change to one.

Bug fixes, small features and refactors that keep behaviour do not need a record, unless they
change a contract an accepted record sets or an established architectural contract (see 0001).
When in doubt, ask in the issue.

## Numbering and files

Records are numbered in order, four digits, and never renumbered:
`NNNN-short-title.md`. Take the next free number when you open the PR; if another PR takes it
first, renumber yours before merging.

## Status

- **Proposed**: open for review. Not binding. The objection window starts when the record's PR
  leaves draft (see 0001).
- **Accepted**: binding. Set by a maintainer with merge rights who did not write the record (see
  0001). PRs that implement it cite it.
- **Rejected**: kept for the record, with the reason. Set the same way.
- **Superseded by NNNN**: replaced by a later record, which links back.

An accepted record changes only through an amendment (see 0001) or a new record that supersedes
it. Taking out a closed gap, or the row of an exception that is gone, is neither (0001,
decision 10).

## Template

```markdown
# NNNN. Title

- **Status:** Proposed
- **Date:** YYYY-MM-DD
- **Cites:** records this one depends on, if any

## Context
The problem and the facts it rests on. Link issues and code.

## Constraints
What any solution must keep true.

## Decision
What we will do, stated so a reviewer can say whether a PR follows it.

## Alternatives considered
Each option rejected, and why.

## Verification
How we will know the decision holds: tests, checks, measurements. Say what is enforced
today and what is not.

## Consequences
What gets easier, what gets harder, what follow-up work this creates.

## Compliance
Known gaps between the code and this record, each with a linked issue. Empty when none.

## Amendments
Dated entries, newest last. Empty until the first amendment.
```
