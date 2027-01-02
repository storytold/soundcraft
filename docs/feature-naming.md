# Feature naming migration

Status: draft, 2026-11-08, revised 2026-11-09. This is an engineering naming policy and rollout plan, not trademark clearance.

## Scheme

Use short, descriptive names for our own features. Built-in processing menus use the names in our processor registry, rather than names of another vendor's processors. Keep comparison catalogs and compatibility keys separate from display text. Labels must not determine dispatch, storage or processor selection.

| Previous visible name | Display name | Compatibility retained |
| --- | --- | --- |
| Beat Detective | Beat Analysis | `event.beat_detective`, `window.beat_detective` |
| x-form | Rendered (High Quality) | serialized `x-form` algorithm value |
| QuickPunch | Punch Recording | option id and stored field |
| Ableton Link | Tempo Sync | existing display flag only, no claim of Link interoperability; disabled placeholder |
| Pro Tools Search / Pro Tools Projects | Search / Shared Projects | historical catalog paths |
| Melodyne | No ARA plug-ins | disabled ARA placeholder, no added implementation |
| HEAT / Activate HEAT | Analog Saturation / Activate Analog Saturation | disabled catalog entries |
| Sibelius export/send | MusicXML | command ids; actual export format unchanged |

The algorithm labels describe the existing behavior. This change does not add a distinct third-party algorithm, synchronization protocol, ARA integration or hosted service.

## New feature names

| Date | Name | Decision |
| --- | --- | --- |
| 2026-12-15 | Monitor Input on Record-Enabled Tracks (`options.monitor_record_enabled_input`) | Says what the option does in ordinary words; the incumbent's own name for this option is not used. No trademark register search was run (rule 4 of the naming standard): the name describes the behaviour rather than branding it |
| 2026-12-24 | Key Names, with Name Key and Add General MIDI Drum Names (`midi.key_names`) | Ordinary words for names on the MIDI Editor's piano keys; the incumbent's own name for this feature is not used. No trademark register search was run (rule 4 of the naming standard): the name describes the behaviour rather than branding it |
| 2026-12-24 | Headphone Mix (`mix.headphone_mix`) | Says what it is for in ordinary words: a mix of its own on an output path, for a performer's headphones. No trademark register search was run |
| 2026-12-27 | Captured Amp (`captured_amp`), with Match Level and Load Amp File… | Says what it is in ordinary words: an amp that was captured in a file. Web search only: no product of that name turned up, and several unrelated makers use "capture" as the common word for such a recording (TONE3000, GuitarML, Neural DSP). The names of others' products are not used in the label. No trademark register search was run |
| 2026-12-28 | Skin menu in a plug-in's window (`ui.plugin_skin`), with Flat, Stock, Metal and Hardware | "Skin" is the common word for a program's exchangeable look (VLC, Winamp and Kodi each use it for theirs), and the four names say in ordinary words what each look is like. No trademark register search was run |
| 2026-12-30 | Advanced (`ui.reverb_advanced`), and Decay and Level for each band of the Convolution Reverb | Ordinary words: Advanced shows the adjustments in place of the picture, Decay is how long a band rings and Level how loud it is. No trademark register search was run |
| 2026-12-29 | Sets of keyboard shortcuts (`ui.shortcut_set`), with New Set… and the set SoundCraft for the defaults | Ordinary words for what it is: a set of shortcuts with a name. "Set" and "New Set…" are the shared Keyboard Shortcuts dialog's own words. No web or trademark register search was run |
| 2026-12-29 | Drum Kit (`drum_kit`) | The ordinary words for a set of drums. Web search only: the words turned up as a description, not as the name of one product. The USPTO, EUIPO/TMview and WIPO register searches were not run. |
| 2026-12-31 | Meter and Graph in the menu of a compressor's or gate's display (`ui.plugin_display`) | The ordinary words for a needle on a scale and for a curve over two axes; many audio programs use both. No trademark register search was run. |

## Deferred to RFC-0029

Some names are still being decided, so they keep the incumbent's label and nothing here renames them: AudioSuite (the menu, its process window title, `AudioSuite Process`, the task-manager note and the README wording), Elastic Audio, Elastic Properties, "Enable Elastic Audio on New Tracks" and the Preferences section that holds it, TrackPunch, Pitch Shift Legacy and Time Compression Expansion. RFC-0029 settles whether first-party feature names change at all; renaming ahead of it produced labels that had to be withdrawn, so the mapping waits for the RFC instead.

Their ids, catalog paths, menu rows and saved values were never renamed, so re-applying a name later stays a display-map change. Two of them, Pitch Shift Legacy and Time Compression Expansion, sit in menus whose other entries show our processor name (Pitch Shift, Time Stretch). They are listed beside that processor under their own catalog label rather than folded into it, because they wait on the RFC and because a menu item is never dropped.

## Disabled placeholders

Four features we do not have keep their five catalog leaves: Tempo Sync (the incumbent's Ableton Link item), No ARA plug-ins (Track and Clip › ARA Plugins › Melodyne) and Analog Saturation (View › Mix Window Views › HEAT and Options › Activate HEAT). They keep the incumbent's place in the menu, and therefore the parity floor, but they are never interactive: the menu draws them disabled with a "Not available yet." hover, `item_state` refuses them whatever their command would allow, and no label claims the protocol, plug-in format or processor behind them. "No ARA plug-ins" says what the item is: a place where plug-ins of that kind would be listed once a host exists. Preferences already has the same rule for settings without a backend.

Adding a placeholder means adding its catalog path to `PLACEHOLDERS` in `crates/engine/src/catalog.rs`; an engine test checks that each one is still a catalog entry with a descriptive label, and a UI test opens each one and checks that it is still in the menu and stays disabled. A placeholder becomes a feature by wiring a command and removing its path from that list.

The window keeps a second, UI-only list for commands that exist but whose feature does not yet: `NOT_IMPLEMENTED` in `crates/ui-egui/src/menus.rs`. Most are View and Options switches whose setting no code reads; the engine still stores it, and says in the command's help and reply that nothing uses it. Setup › Disk Allocation... (`setup.disk_allocation`) is there too, until it has a window to choose the record folders: its command still sets them from `{path}` or `{track, path}`, but run from the menu it has no parameters and would do nothing. Their menu leaves are disabled with the same "Not available yet." hover, Search leaves them out and `ui.menu.invoke` refuses them, whether the caller gives the command or the menu path; direct engine calls are not affected. A leaf without a command of its own, or that shares its command with leaves that work (today View › Mix Window Views › Object, until object routing exists, and three marker switches that change nothing yet: Options › Markers Follow Edit, and Folder Lines and Ruler Lane Color in View › Marker Displays), is listed by its path in `NOT_AVAILABLE_YET` beside it; it is disabled the same way, Search leaves it out and `ui.menu.invoke` refuses it by that path. Remove an entry when its feature lands, and `unused` from its line in the engine.

## Offline processor names

| Previous catalog item | Our processor name / id |
| --- | --- |
| EQ3 1-Band / EQ3 7-Band | EQ 1-Band / `eq_1band`; EQ 7-Band / `eq_7band` |
| BF-76 / Dyn3 Compressor/Limiter | Compressor/Limiter / `compressor` |
| Dyn3 De-Esser | De-Esser / `de_esser` |
| Dyn3 Expander/Gate | Expander/Gate / `expander_gate` |
| Maxim | Maximizer / `maximizer` |
| Pitch II | Pitch Shift / `pitch_shift` |
| Time Shift | Time Stretch / `time_stretch` |
| Vari-Fi | Speed Ramp / `speed_ramp` |
| D-Verb | Room Reverb / `room_reverb` |
| Mod Delay III | Mod Delay / `mod_delay` |
| Sci-Fi | Ring Modulator / `ring_mod` |
| Eleven Lite / SansAmp PSA-1 | Saturator / `saturator` |
| Lo-Fi | Bit Crusher / `lofi` |
| Recti-Fi | Rectifier / `rectifier` |

Time Shift here is the incumbent's offline pitch-and-time process, which our `time_stretch` implements. It is not our own Time Shift plug-in (`time_shift`), a millisecond or sample delay that stays under that name; the two share a name and nothing else.

Other offline items already have descriptive names. Multiple legacy entries mapping to the same processor appear once per menu category. Every historical catalog path remains invokable. The catalog remains an observed interoperability/parity record; it is not used verbatim for rendered labels. Changing `lofi`'s display name does not change its id, parameters or audio implementation.

## Name checks (naming.md rule 4)

| Name | Date | Sources | Findings | Decision |
| --- | --- | --- | --- | --- |
| Step Grid (Window and Event menu; commands "Set Step" and "Read Step Grid") | 2026-12-11 | Web search only: "Step Grid" trademark music software; "step grid" drum sequencer DAW feature. The USPTO, EUIPO/TMview and WIPO register searches were not run. | Apple Logic Pro and MainStage documentation use "Step Grid" for the step area of Ultrabeat and its Step Sequencer guide, so one company names its own version of the feature this way. No registered mark "Step Grid" turned up in web results; "GridStep" is an app name (different word order). Other products say Step Editor, Pattern Editor or Step Sequencer. Three unrelated descriptive uses were not found. | Unclear, so per rule 5 the name was not used. Replaced by "Step Sequencer" (next row), as suggested in #2394. |
| Step Sequencer (Event menu; commands "Set Step", "Fill Steps", "Randomize Steps" and "Read Steps") | 2026-12-16 | Web search only: "step sequencer" DAW feature drum pattern; "Step Sequencer" trademark music software. The USPTO, EUIPO/TMview and WIPO register searches were not run. | A common descriptive term for a kind of sequencer, with its own encyclopedia entry (Wikipedia "Step sequencer"). Unrelated products use it for their own feature: PreSonus Studio One (Impact XT patterns are described as a step sequencer), Native Instruments Maschine+ ("using the step sequencer"), Renoise (a "Step Sequencer" tool), Apple Logic Pro (a "Step Sequencer" window). No registered mark turned up in web results. | Common: more than three unrelated descriptive uses. Used as the label; command ids `midi.step_set`, `midi.step_fill`, `midi.step_randomize`, `midi.step_grid` and `window.step_grid` are unchanged. |
| Reverse Notes (Event > MIDI Operations and the MIDI Editor's Actions menu; command `event.reverse_notes`) | 2026-12-07 | [Ableton manual](https://www.ableton.com/en/manual/editing-midi/) section 10.5.9.8, read; otherwise titles from a web search only. The USPTO, EUIPO/TMview and WIPO register searches were not run. | Unrelated products describe the same operation in these words: Ableton Live's MIDI clip editor has "Reverse"; Steinberg help for Cubase and Nuendo has a topic titled ["Reversing the Playback Order of MIDI Events"](https://steinberg.help/nuendo/v8/en/cubase_nuendo/topics/midi_processing/midi_processing_reversing_the_playback_order_of_midi_events_t.html). | Describes what the command does in ordinary words, which rule 1 allows. Pending the register search, a Craft owner confirms the name on #2126 (rule 5). |
| Invert Pitches (Event > MIDI Operations and the MIDI Editor's Actions menu; command `event.invert_pitches`) | 2026-12-07 | [Ableton manual](https://www.ableton.com/en/manual/editing-midi/) section 10.5.9.3, read; otherwise titles from a web search only. The USPTO, EUIPO/TMview and WIPO register searches were not run. | Unrelated products describe the same operation in these words: "Invert" in Ableton Live's MIDI clip editor, ["Inverting pitches"](https://steinberg.help/dorico_pro/v4/en/dorico/topics/write_mode/write_mode_transformations/write_mode_inverting_pitches_t.html) in Dorico's help (the link now redirects to the whole manual), ["Invert the pitches of MIDI notes"](https://music.arts.uci.edu/dobrian/maxcookbook/invert-pitches-midi-notes) in the Max cookbook at UC Irvine, and [`midiPitchInvert`](https://rdrr.io/github/shill1729/synthesizer/man/midiPitchInvert.html) in the R package synthesizer. | As for Reverse Notes. |
| Humanize (MIDI Editor toolbar button and MIDI Operations section; command `event.humanize`) | 2026-12-09 | Several DAWs and buyer's guides (Sound On Sound, Sweetwater) and Logic Pro's MIDI Transform preset; trademark aggregators. The USPTO TSDR and WIPO searches were not run. | "Humanize" is used generically by several DAWs and buyer's guides for this feature. A live US word-mark registration for HUMANIZE exists (Reg. 6569540, classes 35, 41 and 42); third-party trademark aggregators don't show its goods. *Randomize Notes* was tried and dropped: it reads as randomizing pitches too. | **Humanize**, kept by the operator although the check is unclear; a Craft owner is asked to confirm it on the pull request (rule 5). |
| Pattern (the MIDI Editor's pattern menu; commands "Edit Pattern", "New Pattern", "Duplicate Pattern", "Next Pattern", "Previous Pattern", "List Patterns") | 2026-12-21 | Web search only: drum machine and DAW manuals for "pattern" menus with new, duplicate, rename, next and previous. The USPTO, EUIPO/TMview and WIPO register searches were not run. | An ordinary word that unrelated products use for the same thing: Image-Line FL Studio (a Patterns menu with rename and clone), Fender Studio Pro ("Edit Previous Pattern / Edit Next Pattern"), Roland SH-4d (selecting and playing a pattern), Steinberg HALion (Pattern Page), Apple MainStage (a pattern menu with Rename and Next Pattern). | Common: more than three unrelated descriptive uses. Used as the label. |

## Product-name decision

Deferred by the owner. The SoundCraft product name remains unchanged; this work only changes feature labels.

The SoundCraft app name has a separate clearance concern involving the established audio brand Soundcraft. A candidate for review is **ArtCraft Audio**, a descriptive extension of the existing suite identity. It is only a proposal; no availability or legal clearance is claimed. Avoid adopting another audio product name simply because it ends in “Craft.”

A product rename needs an owner decision and a separate migration PR covering app/window titles, website and release copy, package/binary names, bundle/application ids, installers, desktop files, update feeds, settings locations, file associations, shortcuts, URLs and external integrations. Preserve old command/package aliases and discover existing user data rather than resetting it. Verify the existing ArtCraft mark license applies to the new context before changing any brand assets. This feature-label draft makes none of those product-identity changes.

## Validation and release gates

- Regression tests cover old catalog-to-command mappings, own processor names, deduplication, the deferred leaves that keep their catalog label, and continued opening of the Beat Analysis dialog through its legacy menu path. Guards scan the rendered menu tree, UI/engine command labels and processor display names for retired labels; compatibility paths, ids and the deferred names are excluded, and unknown display text still falls back unchanged.
- Menu tree identity uses the stable path, not the rendered name.
- This main branch currently ships an English-only interface. Carry the mapping into pending localization PRs as they land; do not reintroduce vendor marks in translated labels.
- Run `cargo xtask ci` on the final head. Exercise offline processing from the AudioSuite menus, old automation paths, opening saved sessions containing `lofi` and `x-form`, Undo/Redo, and preference search.
- Recapture the UI with the supported `ui_shot` example. `docs/images/edit.png` has been visually inspected and still shows the old processing-menu title. Inspect and refresh all affected README images and attribution records from the running app; unchanged screenshots are not claimed to be refreshed by this draft.
- Review current help/marketing copy and localization work after integration. Historical parity documents, API examples and factual interoperability references may retain old names with their context. Preserve license/attribution records.
