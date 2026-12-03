# Wingman in SoundCraft

[Command index](wingman-commands.md) · [Capability map](wingman-parity.md)

Enable **Preferences → Display → Show Wingman pane**, then select the **Wingman** tile at the right of the Edit toolbar or Mix ribbon. The chat docks on the right; drag its left edge to resize it. **Open JSON** opens the current desktop profile’s configuration.

`@session` includes the sample rate and playhead. `@selection` includes the edit range and selected track and clip IDs. The model can inspect tracks, active playlists, memory locations and volume automation in pages of 40. An edit position is an **absolute sample offset**, not a video frame or beat: at 48 kHz, sample 96,000 is two seconds.

- “Find the dialogue track. Split the clip crossing sample 96,000 without splitting the music.”
- “On the VO track, add volume breakpoints at samples 48,000 and 72,000, at −12 dB and −6 dB. Read the resulting envelope back.”
- “Trim the selected clip’s end to sample 144,000 and name it ‘Intro’.” Trim follows the current editing mode; Shuffle can shift subsequent clips.

Clip gain changes one clip; fader changes act on the track and follow native mix groups. Breakpoints edit the volume automation lane without changing the static fader. Approved edits enter the same Undo history as manual edits. Wingman reads session structure, not microphone or source audio.

### Compose from an empty session

In **Composition**, ask “Write two voices in .muz, check the score, and put them
on instrument tracks.” Wingman can use `muz_reference` for a working example,
`muz_check` for diagnostics and `muz_apply` for the approved edit. No external
tool or model-side shell is required. To revise a clip, ask it to read the
authored source with `muz_read`, change the pattern and apply the new version
to that clip. [Score profile](muz-profile.md) · [Example score](../examples/muz/windowlight.muz).

The same compiler works without the editor:

```sh
soundcraft-cli muz check examples/muz/windowlight.muz
soundcraft-cli muz check - < examples/muz/windowlight.muz
soundcraft-cli muz apply examples/muz/windowlight.muz --at-tick 0 --save windowlight.scraft
```

The engine IDs are `muz.check`, `muz.read`, and `muz.apply`. For example,
`soundcraft-cli run --in windowlight.scraft --cmd 'muz.read={"clip":1}'`
reads clip 1 (use the ID printed by Apply). A `soundcraft-cli script` command
file uses one `ID JSON` per line and accepts the same inline source and
revision as Wingman. Only the local CLI accepts a file path or stdin;
the agent tools accept source text or a clip ID.

For example: “Create a stereo synth track and write four bars of chords. Make an Echo bus and an aux return, put a delay on the return, then send the synth to Echo and automate the send level.” Under **Studio tools**, it can look up `track.new`, create an instrument track (the default is `subtractive_synth`), and use the track ID returned to place an empty MIDI region. **Composition** accepts chords and phrases in clip-relative ticks, validates every note before changing the region, and returns sorted note indices through the piano roll. One phrase is one Undo step. Creating a region never overwrites an existing clip.

AudioSuite can process loaded audio clips. A polarity change or duplicate keeps clip gain editable; other offline processes print it into the new audio. Editable clip effects and fades remain on the clip and are applied once.

The conductor edits tempo and meter; the timeline supports named tracks, playlists, moves and fades. The mixer offers built-in instruments and effects with parameter ranges, buses, sends, surround pan and automation. Searches describe the available arguments. Timeline positions use session samples unless a field explicitly says ticks. Source inventory lists media already in the session; recording, external plugin loading, file I/O and hardware configuration remain manual.

## Connection and access

**Open JSON** opens this profile’s `wingman.json`. Configure a chat-completions endpoint, then reload the models or choose **Find models**. Chat only sends no tools. Read only allows inspections; Read / write adds document edits. Read / write / MCP also makes explicitly connected external tools available. **Ask every time** is the initial approval policy. External actions do not become document Undo steps.

Type `@` for this editor’s context choices or `/help` for references. Use the arrow keys to select a suggestion, Tab to accept it, or Escape to dismiss it. In the composer, Ctrl+O toggles tool detail and Ctrl+T toggles reasoning. Use `/compact` to summarize earlier exchanges. **New chat** archives the current conversation for this session.

## Updating the bundled crates

`vendor/craft-wingman/src` matches `crates/wingman/src` at the revision in
[the bundled NOTICE](../vendor/craft-wingman/NOTICE). Refresh it from the shared crate;
the SoundCraft-specific tools belong in `crates/ui-egui/src/wingman`, not in
the vendor copy. `vendor/craft-scraft-format` starts from
`storytold/craft-libs@8fa4db64a` (`crates/scraft-format`). When updating it,
retain the optional `Clip::muz_source` field, its validation in `clip.rs`,
and the `MuzSource` export in `lib.rs`. Ordinary clips omit the field.
