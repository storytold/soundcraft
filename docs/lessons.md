# Lessons

Mistakes worth not repeating, drawn from this repository's history. Read this before starting
work. Add an entry when a fix shows that the original approach was wrong, not for ordinary bugs.
A lesson that becomes a rule moves into a [decision record](decisions/README.md); the entry then
links to it.

## Format

```markdown
### YYYY-MM-DD: short title
- **What happened:** the change and what went wrong, with commit or PR links.
- **Why:** the cause.
- **Instead:** what to do next time.
```

## Entries

### 2026-12-01: a reported latency was trusted without measuring it
- **What happened:** Recorded MIDI was placed using the output latency the audio stream reports
  ([0c537248](https://github.com/storytold/soundcraft/commit/0c537248)). On WASAPI that report counted the stream latency twice, so recorded MIDI moved
  early by thousands of frames, varying at each launch (fixed in [09553414](https://github.com/storytold/soundcraft/commit/09553414)).
- **Why:** The figure came from a backend and was assumed correct on every audio system.
- **Instead:** Check a timing figure from a driver or backend against a measurement on each
  audio system before using it. Where it is not verified, report it as not available.

### 2026-12-04: a timing rule landed before its cases were written down
- **What happened:** Placing recorded MIDI where it was heard ([0c537248](https://github.com/storytold/soundcraft/commit/0c537248), 2026-11-29) was
  followed within a week by further fixes for loop passes, locates, late callbacks and event
  order ([72d87836](https://github.com/storytold/soundcraft/commit/72d87836), [3a080a8d](https://github.com/storytold/soundcraft/commit/3a080a8d), [5da03bfd](https://github.com/storytold/soundcraft/commit/5da03bfd), [a1dbeb27](https://github.com/storytold/soundcraft/commit/a1dbeb27), [104ce0d4](https://github.com/storytold/soundcraft/commit/104ce0d4), [f5d903a7](https://github.com/storytold/soundcraft/commit/f5d903a7), [c4c00bac](https://github.com/storytold/soundcraft/commit/c4c00bac)).
- **Why:** Each interaction with the transport clock was found one at a time, in review or
  testing, after the code was written.
- **Instead:** For a change to the transport clock or the realtime path, list the cases first
  (loop wrap, locate, stop, late callback, punch) and test each, or write a decision record.
