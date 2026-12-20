
### Monitor spectral selections, compare edits and target individual channels

Use Keep area between freehand strokes to combine up to nine polygons. A plays the original, B previews the current gain (or repair in brush mode or with Preview repair checked). Difference plays original minus processed. Solo spectrum extracts the mask. Stop ends playback. Previews render into an isolated temporary session. In clip.waveform_edit use channel (both, left, right) and additional (an array of point arrays). Structural edits such as trimming affect both channels.

### Edit long clips in sections, switch clips and save waveform selections

Page numbers in commands start at 0. The editor displays page 0 as page 1.

Files and clipboard lists session audio clips as tabs. Import a path, copy, cut, delete or replace a time selection, or save it to a new WAV without overwriting existing files on desktop. In the browser, Import uses the file picker and Save requests a download. The browser controls naming and replacement. Soundcraft cannot verify a download completed. clip.wave_copy and file.wave_save (also requires path) take clip, start, end and optional zero-based page (8,388,608 frames). For large clips, browsing is read-only. Editing separates the current page on the timeline in the same undo step. Time values are page-relative. Structural edits affect both channels and leave later clips in place. This is a session workflow, not an external file overwrite editor.

### Find and repair clicks, clipping and mains hum in waveform selections

Open Audio tools > Diagnostics and scan a time selection. clip.wave_scan returns per-channel peak, RMS, mains amplitudes over complete 100 ms periods across the selection, transient and clipping counts and up to 64 sample offsets. Preview before applying. Operations declick, declip, hum50 and hum60 target isolated spikes, short flat peaks and steady mains tones with three overtones. Sustained distortion and drifting hum need other tools. Mains removal needs at least 100 ms.

### Preview and apply ordered waveform effect racks with presets

In Audio tools > Effect rack add, bypass, reorder or remove up to twelve built-in offline effects. Preview or enable Refresh preview on change to render the selected interval again. This is a synchronous render, so long selections may pause the UI. Capture preset exposes editable JSON to copy and reuse. Presets are not persisted across sessions automatically. Operation rack accepts a rack array of objects with id, bypass and params. No tails are appended beyond the selection.

### Level dialogue and duck music from a dialogue clip

Speech and ducking offers level_voice (linked 10 ms RMS detector, adjustable target and soft peak control) and duck (dialogue is the ID of an overlapping clip). The detector uses raw samples before mixer processing. Set threshold, target and depth in dB and release_ms in milliseconds. The result is a rendered edit with undo, not an automation lane. The detector follows level, so loud background sounds can trigger it too.

### Batch process audio clips with quality checks and safe WAV export

Batch and quality checks whole mono/stereo clips up to one page each. Choose clips, target LUFS and optionally the current rack. Check quality does not write files. On desktop, Export WAV batch creates new files in an existing folder and reports per-clip errors. In a browser it requests a download for each WAV. Check the browser download list and allow multiple downloads if asked. The queue handles one clip per UI pass and can be stopped between items. file.wave_batch accepts clips, target_lufs (-36 to -8), optional rack and optional dir. Automation (including personal control) accepts one clip per export request and up to one page of audio per analysis request. Positive gain is limited to 24 dB with a -1 dBTP ceiling. Stats are calculated before encoding. Clips below the loudness gate or too short for a reading report null.

### Learn a local noise mask and fit music to duration

Mark at least 2048 samples of isolated noise or speech, choose Use selection as reference, then select the mixture. Operations extract and restore accept reference {clip, page, start, end} and amount (0 to 1). A small local spherical k-means model learns spectral templates from the reference at apply time. It separates matching and residual components. Shared frequencies can bleed. This is experimental reference-guided separation, not a pretrained four-stem model. Operation remix takes frames for the new selection duration and searches one matching splice with a 40 ms crossfade. It supports cuts or repeats below twice the length with room for the transition, without beat tracking.

Page numbers start at zero. Frame ranges are relative to the page and exclude the end. Repair can read 2,048 unselected samples from either side across a page boundary. An edit is refused if splitting the clip at a page boundary would cut through a fade.

Scan positions are offsets from the beginning of the scanned interval.

The release_ms parameter is measured in milliseconds.

Live rack playback preserves the input layout through all effects and isolates a selected channel at the output.


### Moving elastic edits between versions

Save a separate project copy before editing a rendered warp in an older version.
Older versions can change the render without updating its source mapping. When the
render IDs disagree and the current source is available, Remove Warp can clear the obsolete mapping without restoring audio. Check the restored count. A new trim or warp starts from
the audible render and keeps the previous source available in the source list.
Use the pre-downgrade copy to restore the earlier warp and its exact trim handles.

Page sample positions are relative to the displayed page. Editing part of a long recording may split it into clips. After an edit, inspect the current clip ID, page and selection again. Trim changes every channel together.

Linux desktop exports under automation require /proc/self/fd for verifying staged output. If verification is unavailable, choose a local interactive export.
