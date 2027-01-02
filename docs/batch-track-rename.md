# Batch track and clip naming

**Last updated:** 2026-12-28

Select tracks, then choose **Batch Rename Tracks** from the Track menu or the track context menu
in Edit, Mix or Track List. In the Track List, focus a track and press **Shift+F10** to open its menu.
On Mac keyboards that use F10 for volume, hold **Fn** or **Globe** as well.
The direct shortcut is **Option+Shift+R** on macOS and **Alt+Shift+R** elsewhere.
A context action on a selected track retains the selected group; on an unselected track it selects
that track alone. While Find or Spill narrows the Mix window, its context action leaves out selected
tracks whose strips aren't shown. Numbering follows session track order, including explicit command targets.

Enable the stages you need. They run in this order:

1. **Replace:** literal Find/Replace, or clear the existing name.
2. **Trim:** remove Unicode scalar values from the beginning/end, including spaces; each count is 0–1024.
3. **Add:** insert prefix/suffix text.
4. **Numbering:** decimal numbers at the beginning/end; choose start, nonnegative increment,
   minimum digit width and a separator that is empty or one Unicode scalar. The separator is omitted
   when the existing text is empty.

Leading and trailing whitespace is trimmed after the stages. Review the old/new name preview and
click Apply. All final names must be nonempty and unique,
with at most 64 Unicode scalar values. Existing case-sensitive uniqueness rules are retained.
Names are rejected rather than truncated. Final-set validation permits swaps and cycles between
selected tracks, but a collision with an unselected track rejects the entire batch. Apply creates
one Undo step. It changes the selected track names and, for each renamed routing folder, the label
on its summing bus. Bus labels follow the same rules as single-track rename. If two routing folders
swap names, their buses swap names too. Track and bus IDs, routing, folder membership, groups,
playlists, media and other I/O labels stay intact.
Cancel, invalid requests, previews and no-op applications do not change the document or Undo history.
If the session changes while the dialog is open, reopen it to review current targets. Successful
New/Open/Close/Revert dismisses this dialog; failed operations and saves retain it.

Programmatic callers use `track.batch_rename_preview` and `track.batch_rename` with the same parameters:

```json
{"tracks":[12,7],"expected_revision":42,"replace":{"find":"Audio","with":"Drum"},"trim":{"beginning":0,"end":0},"add":{"prefix":"Live_","suffix":""},"numbering":{"position":"end","start":1,"increment":1,"places":2,"separator":"_"}}
```

Omit `tracks` to use the selected tracks, or pass a single `track` ID/name. Do not pass both.
Repeated references to the same track are rejected, including name/ID aliases.
Resolve names before applying; IDs avoid ambiguity in the existing case-insensitive lookup fallback.
Pass the preview's revision back as `expected_revision` to reject stale application. The revision
counts changes within one running SoundCraft engine and does not identify it: discard a preview, and
preview again, after a restart, a reconnection that may reach another window or process, or a switch to
another one. Preview returns `valid`, `changed`, `revision` and rows containing `track`, `old`, `name`
and `error`; it does not journal.
Apply validates again and returns the same result shape. Counts are strict integers; numbering uses
checked unsigned 64-bit arithmetic and 1–20 digit padding. At most 4096 targets, 256 UTF-8 bytes per
Find/replacement/prefix/suffix, and 1024 bytes per existing/intermediate name are accepted. Trimming
counts scalars rather than user-perceived grapheme clusters; combining marks can be separated.

This is a bounded track workflow. Range cropping, middle insertion, numbering at arbitrary positions,
alphabetic numbering, regex, presets, file renaming, and Score/MIDI context menu entries remain
future work. A changed routing folder also renames its summing bus using the same unique-label policy as single-track rename, without changing bus IDs or routes. Other I/O labels are unchanged.

## Clips

**Batch Rename Clips** in the Clip menu, a clip's context menu in Edit, or a clip's context menu in the
Clips list opens the same window for clips, with the same four stages. It names the selected clips, or the
clips an edit selection touches. From a context menu on a clip outside the selection it names that clip alone
and leaves the selection as it is. Numbering goes track by track, in time order. Only clips on the active
playlists are named. A clip's media file and its Auto Rename scheme keep their names.

Clips can share a name, so only empty and overlong names stop a batch, and a clip whose name doesn't change
never does. A batch holds up to 65536 clips. The window lists the first 500 names, starting with any that stop
the batch, then the names that change, and says how many more there are. A batch of tracks is listed whole.

Programmatic callers use `clip.batch_rename_preview` and `clip.batch_rename` with the stages above and
`clips` (ids) or `clip` (one id). Leave both out for the selection. Rows contain `clip`, `track`, `old`, `name` and `error`.

```json
{"clips":[31,32],"replace":{"clear":true},"add":{"prefix":"Verse"},"numbering":{"position":"end","places":2,"separator":" "}}
```

## Revision history

| Date | Change |
|---|---|
| 2026-12-25 | Said that a preview revision holds only for the engine that issued it. |
| 2026-12-24 | Documented the Track List keyboard menu and routing-folder bus names. |
| 2026-12-23 | Added batch clip naming with the same stages and window. |
| 2026-12-11 | Ported the command and modal to the current command registry, dialog lifecycle and keyboard handling. |
| 2026-10-24 | Retained duplicate-target rejection with the current shared target resolver. |
| 2026-10-13 | Rebased the bounded preview/Apply workflow on current command and UI integration. |
| 2026-10-12 | Added atomic batch naming with preview, validation and one Undo step. |
