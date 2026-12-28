# Float32 file preservation

**Last reviewed:** 2026-12-11 · **Last updated:** 2026-12-11

Float32 WAV/BWF/RF64 and AIFF-C `fl32` files keep every finite `f32` sample, including headroom
above full scale, signed zero and subnormal values. The encoder lives in craft-audio; it writes
NaN as 0 and infinities as ±1. Integer formats stay quantized, dithered and clipped as before.

Recording turns NaN and infinite input samples into silence before they are queued, so a take
file never holds them.

Generated sources are saved as Float32 WAV in folder saves, Save Copy and `.scraftz` bundles, so
their samples come back bit for bit when the session is reopened. Tests in
`crates/engine/tests/it/float_source_preservation.rs` check this for a six-channel source with
headroom, signed zero and subnormal values through save and reopen, Save Copy, and a bundle.

## Revision history

| Date | Change |
|---|---|
| 2026-12-11 | Reduced to what this change adds on current main: the writer and take fixes had already landed; the saved-source tests remain. |
| 2026-10-13 | Rebased on the shared PCM encoder and recording writer. |
| 2026-10-12 | Preserve finite Float32 file samples and silence nonfinite samples; add payload, recording and session-persistence tests. |
