# 0001. Decision records

- **Status:** Proposed
- **Date:** 2026-12-14

## Context

SoundCraft is built by many contributors, people and agents, working in parallel PRs. Design
choices are often made inside an implementation PR, where a reviewer sees the code before the
design and a wrong design is found only after it is built. Roadmap issue #2497 proposed
designing first: short records, an adversarial review of each, explicit acceptance, and PRs
that cite the record they implement.

Cross-app rules belong in craft-contrib RFCs. This record covers decisions that concern
SoundCraft only.

## Constraints

- The process must be light enough that contributors use it; most PRs need no record.
- A record must stand alone: a reader understands it without other projects or chat history.
- Acceptance must come from someone accountable for the repository.
- Agents may help review, but a person decides.

## Decision

1. **Records** live in `docs/decisions/`, follow the template in its README, and start as
   Proposed. The README says when a record is needed.
2. **Ready for review.** The author marks a record ready by taking its PR out of draft. The
   objection window starts then.
3. **Adversarial review.** At least one reviewer who did not write the record is asked to break
   it. They look for failure modes, constraints it misses, conflicts with accepted records, and
   claims that cannot be tested. Findings go in the PR; the author answers each one by changing
   the record or saying why not. Agents can be reviewers.
4. **Objection window.** 7 days after the record is marked ready. An objection that is not
   answered blocks acceptance. Typo-level amendments (wording, links, no change of meaning) may
   be accepted without waiting.
5. **Acceptance.** A person with merge rights on storytold/soundcraft accepts a record by
   setting its status to Accepted and merging. Rejection works the same way, with the reason
   written in the record.
6. **Citing.** A PR that implements a record names it in its description (`Implements 0002`).
7. **Amendments.** If implementation shows the design is wrong, amend the record first, in its
   own PR or as the first commit of the implementing PR, then change the code. Amendments are
   dated entries under `## Amendments` and go through the same review, except typo-level ones.
8. **Lessons.** Mistakes worth not repeating go in [`docs/lessons.md`](../lessons.md), one
   entry each. Agents read it before starting work. A lesson that becomes a rule moves into a
   record and the entry links to it.

## Alternatives considered

- **Design in the implementation PR, as now.** Cheapest, but reviews the design after it is
  built, and parallel PRs can build conflicting designs.
- **Use craft-contrib RFCs for everything.** RFCs cover decisions shared across apps; a
  SoundCraft-only choice does not belong there.
- **A design issue instead of a file.** Issues are not versioned with the code and are hard to
  amend in a reviewable way.

## Verification

- Each record's PR shows the adversarial review and its answers before the status changes.
- Implementing PRs cite their record; reviewers check that the code follows it.
- Nothing is enforced by tooling today. A check that the status line is one of the allowed
  values could come later if records multiply.

## Consequences

- Large changes start slower and land with fewer reworks.
- Reviewers get a document to argue with before code exists.
- Someone with merge rights must take on acceptance; until then records stay Proposed.

## Open questions

- **Who accepts.** FredApps and skylartaylor have merge rights and have been asked. Until one
  of them agrees, no record can be accepted.
- **Next records.** Proposed numbering, not yet written:
  - **0003. Alpha gate: session interchange.** Whether and how the alpha gate in
    `docs/roadmap.md` and the G-03 blocker in `docs/gaps.md` should change.
  - **0004. Order of foundations.** Realtime execution contracts and their verification first
    (cross-platform CI is blocked on #1654, #1664 and #2382), then the clock architecture,
    before the timing PRs #1735, #1736 and #1776 land.

## Amendments

None.
