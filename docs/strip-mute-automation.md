# Ordinary strip mute automation

Audio, instrument, Aux and Folder strips evaluate their existing mute lane at each sample represented by a render block. Values at or above 0.5 silence the processed output and its post-fader sends. Pre-fader sends tap the signal before the mute and keep sending, as they do under the static mute, a muted VCA master and solo-in-place. A mute and unmute inside one block therefore take effect without splitting that block into smaller processor calls.

The first mute lane, existing interpolation, and existing automation-mode policy remain authoritative. An empty lane or Off mode leaves ordinary audio unchanged. Static mute, solo suppression and static VCA mute remain dominant over the output and post-fader sends; pre-fader sends sound through all of them. Fader ramps, pan scheduling and hosted processor call sizes remain unchanged.

A member of an active VCA Master is also silent where the mute lane of the VCA Master mutes, by the same rules as for the VCA Master's Mute button: post-fader sends follow, pre-fader sends keep sending, and an inactive VCA Master mutes nothing. Each lane is read by the automation mode of its own track, so the lane of a VCA Master in Off mode is not read.

Mute reads use the time of the sound they gate, as the fader's do: the render position less the delay of the strip's instrument and inserts, and of an Aux's bus. The clock and its limits are those of [send automation](send-automation.md#delay-accounting).

Synthetic regressions cover interior and boundary transitions, different block partitions, pre/post-fader sends, Aux/Folder input paths, mode/empty-lane fallbacks, static/solo/VCA suppression, the mute lane of a VCA Master, unchanged fader/pan scheduling, and an explicitly adopted mock hosted processor's call cadence. No installed hosted plugin is required.
