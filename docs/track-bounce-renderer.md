# Selected-track bounce renderer checkpoint

The selected-track file delivery uses a source-only renderer, distinct from Commit.

## Source contract

The renderer works on one audio track or one instrument with supported built-in processors. It uses that source's active playlist and strip processing without loading plugins on other tracks or rendering sends, aux returns, master processing, or live inputs. It retains clip fades/gain/effects, source trim and phase, applicable mute policy, and tracks the source-only stream read errors. With fader rendering enabled, normal fader/trim/VCA automation applies. With pan rendering enabled, the target's main/bus layout and the same pan segment grid as playback apply; with pan off, preserve the source strip width except where layout conversion would be ambiguous. Unsupported or latency-producing processors are rejected instead of silently bypassed.

The caller provides a half-open delivery range and an optional earlier capture end for a release tail. Instrument preroll may process an earlier timeline region without putting those frames in the returned output. Both the working-buffer estimate and span are validated before allocating. Counts are checked or saturating, including the public method for reporting preroll. Explicit tail processing never ingests later source clips.

## Wired delivery contract

Track > Bounce opens a distinct selected-track file form. The programmatic commands are
`track.bounce_preview` and `track.bounce`; `track.commit` still creates a derived track.
One file uses `path`; a batch uses `dir`, which **must be a new named folder under an existing
parent**. The batch is rendered and synced in a private sibling directory and all of its files
become visible together in one exclusive rename. Existing files, folders, and symlinks are
never overwritten. Do not pass an existing exports folder as `dir`: provide a path for a new
delivery inside it. Atomic native delivery is available on macOS and Linux; the web app only
downloads one file, and other native platforms explicitly refuse this command.

The snapshot and file-access rules of a desktop job are captured when Bounce is pressed. Editing
the open document later does not change the delivery. Cancellation is cooperative during render
blocks and before publication; once the final rename succeeds, the delivery is complete rather
than deleted by a late cancellation. Uncommitted staging is removed automatically.
