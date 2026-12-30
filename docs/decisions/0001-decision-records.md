# 0001. Decision records

- **Status:** Proposed
- **Date:** 2026-12-14 (revised after review on 2026-12-15, twice, on 2026-12-16, on 2026-12-22 and on 2026-12-30)
- **Sponsor:** s0lidr0ck, SoundCraft maintainer (see decision 13)
- **Scope:** storytold/soundcraft only

## Context

SoundCraft is built by many contributors, people and agents, working in parallel PRs. Design
choices are often made inside an implementation PR, where a reviewer sees the code before the
design and a wrong design is found only after it is built. Roadmap issue #2497 proposed
designing first: short records, an adversarial review of each, explicit acceptance, and PRs
that cite the record they implement.

**Scope.** This record, and every record it governs, is about how SoundCraft makes and
documents its own decisions. It binds storytold/soundcraft and no other repository. Cross-app
rules belong in craft-contrib RFCs. If other Craft repositories want to adopt this process
later, that is a separate craft-contrib RFC, with SoundCraft as the pilot.

## Constraints

- The process must be light enough that contributors use it; most PRs need no record.
- A record must stand alone: a reader understands it without other projects or chat history.
- Acceptance must come from someone accountable for the repository.
- Agents may help review, but a person decides.

## Decision

1. **Records** live in `docs/decisions/`, follow the template in its README, and start as
   Proposed. The README says when a record is needed.
2. **Ready for review.** The author marks a record ready by taking its PR out of draft. The
   objection window starts then. Review while the PR is a draft is welcome, but no time counts
   toward the window and nothing restarts it.
3. **Adversarial review.** At least one reviewer who did not write the record is asked to break
   it. They look for failure modes, constraints it misses, conflicts with accepted records, and
   claims that cannot be tested. Findings go in the PR; the author answers each one by changing
   the record or saying why not. Agents can be reviewers.
4. **Objection window.** 7 days after the record is marked ready. A substantive revision made
   after that restarts it: one that changes what the record guarantees, assumes or requires of a PR.
   Typo-level changes (wording, links, no change of meaning) do not restart it, and typo-level
   amendments to an accepted record may be accepted without waiting.
5. **Objections.** Answering an objection is not resolving it. An objection is resolved when
   the reviewer who raised it agrees, or when a maintainer with merge rights who did not write
   the record decides it, writing the decision and the reason in the PR. An unresolved
   objection blocks acceptance.
6. **Acceptance.** A maintainer with merge rights on storytold/soundcraft who did not write the
   record accepts it by setting its status to Accepted and merging. Rejection works the same way,
   by a maintainer who did not write the record, with the reason written in the record.
7. **Citing.** A PR that implements a record names it in its description (`Implements 0002`).
8. **Amendments.** If implementation shows the design is wrong, amend the record first, in its
   own PR or as the first commit of the implementing PR, then change the code. Amendments are
   dated entries under `## Amendments` and go through the same review, except typo-level ones.
9. **Scope of the exemption.** Bug fixes and small changes need no record, unless the fix
   changes a contract an accepted record sets, or an established architectural contract (a
   layer boundary, a realtime rule, a file format). Then it needs a record or an amendment first.
10. **Compliance.** A record can be accepted before the code meets it. Known gaps are listed in
   the record's `## Compliance` section, and each gap's issue is filed and linked there before
   the record is accepted. A PR that closes a gap removes it from the list and cites the record.
   Removing a closed gap, or the table row of an exception that no longer exists, is not an
   amendment (decision 8) and needs no objection window: the record then permits no more than before.
11. **Lessons.** Mistakes worth not repeating go in [`docs/lessons.md`](../lessons.md), one
   entry each, linked from the decisions README. A lesson that becomes a rule moves into a
   record and the entry links to it.
12. **Index and agent pointer.** `docs/decisions/README.md` keeps the index of every record
   (title, status, scope and relative link). Adding, accepting, amending or superseding a record
   updates that index in the same PR. `AGENTS.md` holds a single instruction pointing agents to
   the README, because its contents take up an agent's context in every task; accepting,
   amending or superseding a record does not ordinarily change `AGENTS.md`. Until this record is
   accepted the pointer is non-binding (decision 13).
13. **Adoption.** The process is adopted explicitly, not by merging this file. A SoundCraft
   maintainer with merge rights sponsors this record, is named in its header, and opens its
   first seven-day objection window by taking its PR out of draft. The sponsor may be its author,
   but then another maintainer accepts or rejects it (decision 6). Until this record is
   accepted, no record is binding and the `AGENTS.md` pointer says so. The PR that accepts it
   changes, together, this record's status, the index in the README, and the `AGENTS.md`
   pointer (to: consult the README, read the accepted records that apply, and follow the
   process).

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
- A maintainer with merge rights who did not write the record must take on acceptance; until then
  it stays Proposed.

## Open questions

- **Next records.** Proposed numbering, not yet written:
  - **0003. Alpha gate: session interchange.** Whether and how the alpha gate in
    `docs/roadmap.md` and the G-03 blocker in `docs/gaps.md` should change.
  - **0004. Order of foundations.** Realtime execution contracts and their verification first
    (cross-platform CI still waits on #1664), then the clock architecture,
    before the timing PRs #1736 and #1776 land (#1735 already has).
  - **0005. Plugin isolation and deadlines.** Which plugins run in another process and when
    (scan, parameter discovery, playback), and what the renderer does when a plugin misses its
    deadline: live (drop only the affected path, discard late results safely) and offline
    (wait or fail, never silently omit). Kept separate from 0004: the renderer needs a
    missed-deadline policy whether or not a plugin runs in another process.

## Compliance

None: this record sets a process, not code.

## Amendments

None.
