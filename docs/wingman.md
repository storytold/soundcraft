# Wingman in SoundCraft

Enable **Preferences → Display → Show Wingman pane**, then open Wingman in the editor. **Settings JSON** opens the current desktop profile’s configuration. See [provider configuration, modes and approvals](../vendor/craft-wingman/README.md).

`@session` includes the sample rate and playhead. `@selection` includes the edit range and selected track and clip IDs. The model can inspect tracks, active playlists, memory locations and volume automation in pages of 40. An edit position is an **absolute sample offset**, not a video frame or beat: at 48 kHz, sample 96,000 is two seconds.

- “Find the dialogue track. Split the clip crossing sample 96,000 without splitting the music.”
- “On the VO track, add volume breakpoints at samples 48,000 and 72,000, at −12 dB and −6 dB. Read the resulting envelope back.”
- “Trim the selected clip’s end to sample 144,000 and name it ‘Intro’.” Trim follows the current editing mode; Shuffle can shift subsequent clips.

Clip gain changes one clip; fader changes act on the track and follow native mix groups. Breakpoints edit the volume automation lane without changing the static fader. Approved edits enter the same Undo history as manual edits. Wingman reads session structure, not microphone or source audio.
