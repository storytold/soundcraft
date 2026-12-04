# Wingman capability map — SoundCraft

[Guide](wingman.md) · [Command index](wingman-commands.md) · [Capability map](wingman-parity.md)

**Live references:** `@session`, `@selection`. Type a reference in the composer to include it in the request.

| Editor workflow | What Wingman can do | Relevant tools |
| --- | --- | --- |
| Session and mixer | Inspect tracks, set gain or pan, and place markers in session samples. | `session_info`, `list_tracks`, `set_track_pan`, `set_track_volume`, `add_marker` |
| Composition | Create a MIDI region, write notes or chords as one undo step and read them back. | `create_midi_region`, `write_midi_phrase`, `read_piano_roll` |
| .muz authoring | Write and lint a self-contained score, place its voices as playable tracks and revise an individual clip from its retained source. | `muz_reference`, `muz_check`, `muz_read`, `muz_apply` |
| Instruments and routing | Discover built-in processors, buses, sends, automation and their parameter ranges. | `list_sound_plugins`, `find_sound_command`, `edit_sound_command`, `read_sound_studio` |
| Audio boundaries | Inspect session metadata, not source audio. Recording, external plugin loading, hardware setup and filesystem operations stay in the editor. | Editor UI |

**Try it:** “Create an instrument track, put an empty MIDI region in free space, write four bars of chords and read the notes back from the piano roll.”

## Maintaining the contract

From this checkout, run `cargo test --locked -p soundcraft-ui-egui --lib wingman`. The parity fixture compares this editor’s advertised tools with the command index and checks representative read/edit classifications as well as the native command IDs and their access levels. Update both when deliberately changing the contract. No provider, credentials, or sibling checkout is needed for the fixture.
