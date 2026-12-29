# Recording tests

Steps for checking by hand that recording works. You don't need to know the code. Do them on a new
session, in order, with headphones on.

Some steps wait on a pull request (PR) that isn't merged yet. They say **Waits on**, with what
happens until then. Please don't report those as new bugs. If the PR is merged and your build has
it, the step should pass.

## What you need

- A microphone or instrument on input 1, and headphones. Turn the volume down before you start.
- About 20 minutes.

Say the bar numbers out loud with the click while you record ("one, two, three…"). That way you can
hear where each take belongs. The steps ask for other words when a second take has to sound different.

## Set up

1. Choose **File › New…**, make a 48 kHz session, and save it.
2. In **Setup › Playback Engine**, pick your output and input device. Click **Apply** if you changed
   something.
3. Choose **Track › Create Click Track**, then **Track › New…** and add one mono audio track. Call it
   *Take*. If your microphone isn't on input 1, change the track's input.
4. Leave the tempo at 120 and the meter at 4/4. One bar is then 2 seconds.
5. Click **GRID** at the top left, open the menu next to the grid value, and pick **1 bar**. Clicks and
   drags in the track now land on bar lines.
6. Press **F7** (**fn+F7** on a Mac), or click the Selector in the toolbar, and keep that tool for
   every test. With the default tool, a drag can move the old take instead of selecting bars.
7. In **Options**, tick **Punch Recording**, which is off in a new session. Check that **Click** is
   ticked, and that **Loop Record**, **Loop Playback** and **Pre/Post-Roll** are not. **Count Off**, in
   the toolbar, should be off too.
8. Click the track's **R** button so it turns red. On a Mac, allow the microphone when macOS asks. If
   you hear nothing in test 1, look in **System Settings › Privacy & Security › Microphone**.

The steps say *press Record*. Use **F12**, or **Ctrl+Space** on Windows and Linux. On a Mac, use
**fn+F12** or the **Record** button in the toolbar: F12 alone turns the volume up. *Play* and *Stop*
are both **Space**. Messages appear in the line at the bottom of the window.

Stop between tests, and inside a test only where a step says so. *Undo* means **Edit › Undo**. If the
track doesn't look right at the start of a test, undo until the old take is whole again.

## 1. Record from the cursor

| Do | You should see and hear |
|---|---|
| 1. Click in the *Take* track at bar 1. | The cursor is at bar 1. |
| 2. Press Record and count the bars out loud up to 8. | The click plays. A take grows on the track as you speak. |
| 3. Stop. | The message is "Recorded 1 clip(s)". One clip starts at bar 1 and ends where you stopped. |
| 4. Click at bar 1, play to the end, and stop. | You hear every number, on the click, with no gaps or crackles. |

Keep this take, because the next tests record over it. They call it the *old take*.

**Waits on [#1736](https://github.com/storytold/soundcraft/pull/1736)**, for ASIO too: until then your
voice can play back a little after the click. Write down whether it sounds late.

## 2. Punch into a selection

| Do | You should see and hear |
|---|---|
| 1. Drag in the track from the line at bar 4 to the line at bar 6. | Bars 4 and 5 are selected. |
| 2. Press Record and say "new, new, new" until it stops by itself. | It starts at bar 4 and stops at bar 6. |
| 3. Look at the track. | The new clip covers bars 4 and 5 only. The old take is still there before and after it. |
| 4. Click at bar 1, play to the end, and stop. | "One, two, three", then "new", then "six, seven, eight". |
| 5. Undo once. | The whole old take is back. |

## 3. Punch while playing

| Do | You should see and hear |
|---|---|
| 1. Click at bar 1 and play. | The old take plays. |
| 2. At about bar 3, press Record and say "new". | The transport keeps moving and a take starts. |
| 3. At about bar 5, press Record again. | Recording ends and playback carries on. |
| 4. Stop, click at bar 1, play to the end, and stop. | "New" is heard only where you punched in. The old take is untouched before and after. |
| 5. Undo once. | The whole old take is back. |

**Waits on [#2829](https://github.com/storytold/soundcraft/pull/2829)**: until then the new clip can sit
a tiny bit early.

## 4. Pre-roll and post-roll

Turn on **Options › Pre/Post-Roll**. In a new session both are 2 seconds, which is one bar here. To see
them, open **Window › Transport** and turn on **View › Transport › Expanded**.

| Do | You should see and hear |
|---|---|
| 1. Select bars 4 and 5, as in test 2. | |
| 2. Press Record. Stay quiet for the first bar, then say "new". | It starts at bar 3 and you hear the old take. At bar 4 the old take goes quiet. At bar 6 it comes back, and it stops at bar 7. |
| 3. Look at the track. | The new clip covers bars 4 and 5 only. Nothing changed in bars 3 and 6. |
| 4. Undo once. Press Record again, and stop before bar 4. | "Stopped before the punch-in point: nothing was recorded". The track hasn't changed. |

**From a cursor.** Click at bar 4, so nothing is selected. Press Record, stop at about bar 6, and
look at the track. The new clip should start at bar 4, and bar 3 should still hold the old take. Undo.

**Waits on [#2456](https://github.com/storytold/soundcraft/pull/2456)**: until then the new clip starts
at bar 3 and replaces the old take there.

Turn **Pre/Post-Roll** off.

## 5. Loop

Turn on **Options › Loop Record**.

| Do | You should see and hear |
|---|---|
| 1. Select bars 4 and 5. | |
| 2. Press Record. Say "first" through the first round, "second" through the next, then "third". | It jumps back to bar 4 each time it reaches bar 6, and the click stays steady. |
| 3. Stop near the end of the third round. | "Loop-recorded 3 take(s)". |
| 4. Play each round (see below). | Each starts at bar 4 and holds only its own word. The third is a little shorter. |
| 5. On the first round's playlist, look outside bars 4 and 5. | The old take is still there before and after. |

**How to play each round.** After you stop, the track shows the last round. Click the small arrow to
the right of the track's name for its list of playlists. The first round is on the one you recorded
on, and each later round has its own. Pick a playlist, click at bar 4, play, and stop.

After [#1939](https://github.com/storytold/soundcraft/pull/1939), the last round is on the track and
there are no new playlists. Every round is in the **Clips** list on the right, so check that all three
are there, play the one on the track, and stop. You should hear only "third". To hear the first two,
drag each from the **Clips** list onto the track at an empty bar after the old take, and play it: one
holds only "first", the other only "second". Then undo those two drags. (The list also holds the whole
recording, named without the last number: the clip on the track is cut from it, so you can trim that
clip out over what was recorded around it.) For step 5, look outside bars
4 and 5 on the track's own playlist. To check the playlists too, turn on **Setup › Preferences ›
Operation › Create New Playlists when Loop Recording**. Playing the rounds moved the selection, so
select bars 4 and 5 again, as in step 1 of the table. Then record the three rounds again: "first" and
"second" then get a playlist each, to play as above.

**With pre-roll.** Undo until the old take is whole again, and turn on **Options › Pre/Post-Roll**.
Select bars 4 and 5 again, as in step 1 of the table. The recording steps are all in the table.

| Do | You should see and hear |
|---|---|
| 1. Press Record. With #1770, stay quiet for the first bar, then say "first" through the first round and "second" through the next. Without it (see the note below) there is no pre-roll bar: say "first" at once. | With #1770, it starts at bar 3 and you hear the old take. The pre-roll plays once, before the first round: when the loop jumps back to bar 4, it doesn't start at bar 3 again. |
| 2. Stop after the third round starts, but before its first beat (before half a second into it). | "Loop-recorded 2 take(s)". The third round is too short to be kept. |
| 3. Play the rounds as above. | The first holds only "first" and the second only "second". Neither holds the pre-roll bar. |

**Waits on [#1770](https://github.com/storytold/soundcraft/pull/1770)**: until then the pre-roll doesn't
play, and the loop starts at bar 4. Stopping before the first beat of the third round still gives 2
take(s) on both builds. A later stop gives 3 take(s) until then, because the last round is kept once it
holds an eighth of the loop.

Undo until the old take is whole again, and turn **Loop Record** and **Pre/Post-Roll** off.

## 6. Count-off

**The whole test waits on [#1936](https://github.com/storytold/soundcraft/pull/1936)**: until then
**Count Off** lights up, but recording starts at once. Skip this test if your build doesn't have it.

Click **Count Off** in the toolbar so it lights up. It says "2 bars" next to it.

| Do | You should see and hear |
|---|---|
| 1. Click at bar 4 and press Record. | Two bars of click, while the counter and the cursor stand still at bar 4. |
| 2. Say "early" during the count-off, then "new" when it starts moving. | Recording starts at bar 4, right after the second bar of click. |
| 3. Stop at about bar 6, click at bar 3, play, and stop. | The new clip starts at bar 4. "Early" isn't in it. |
| 4. Undo once. Click at bar 4, press Record, and stop during the count-off. | A message says nothing was recorded. The track hasn't changed. |

Turn **Count Off** off.

## 7. Record over a locked clip

**Both parts wait on [#2457](https://github.com/storytold/soundcraft/pull/2457)**: until then the new
take lies on top of the locked clip, and you hear both at once. Skip this test if your build doesn't
have it.

**Edit lock.** This protects what's in the clip.

| Do | You should see and hear |
|---|---|
| 1. Double-click the old take to select all of it, and choose **Clip › Edit Lock/Unlock**. | A small lock appears on the clip. |
| 2. Select bars 4 and 5, press Record, and say "new" until it stops. | A question asks whether to place the take over the locked clip. |
| 3. Answer **Cancel**. | The locked clip hasn't changed. The new take is in the **Clips** list. |
| 4. Repeat step 2 and answer **Place**. Play it and stop. | The new take is in bars 4 and 5. You hear only "new" there. |

Undo once, double-click the old take, and unlock it with the same menu item.

**Time lock.** This protects where the clip sits, not what's in it.

| Do | You should see and hear |
|---|---|
| 1. Double-click the old take and choose **Clip › Time Lock/Unlock**. | A small lock appears on the clip. |
| 2. Select bars 4 and 5, press Record, and say "new" until it stops. Play it and stop. | No question. The new take is in bars 4 and 5, and you hear only "new" there. |
| 3. Look at the old take. | What's left of it hasn't moved, and it's still locked. |

## Send your results

Copy this into a comment on the issue or PR you're testing for:

```
SoundCraft version:
System (for example Windows 11, macOS 26.1):
Audio system and device:
Sample rate and buffer size:

1. From the cursor:      pass / fail / not tried
2. Punch, selection:     pass / fail / not tried
3. Punch while playing:  pass / fail / not tried
4. Pre-roll, post-roll:  pass / fail / not tried
5. Loop:                 pass / fail / not tried
6. Count-off:            pass / fail / not tried
7. Locked clips:         pass / fail / not tried

For a fail: the step number, what you saw or heard, and the message at the bottom.
```

A test fails if anything you recorded is missing, in the wrong place or cut short, or if anything you
didn't mean to replace has changed.

Not covered here: MIDI recording (see [midi-input.md](midi-input.md)), unplugging a device while
recording, and measuring latency.
