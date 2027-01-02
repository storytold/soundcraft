# Send routing for matching layouts

A stereo send routes left to left and right to right. Wider sends with the
same source and destination layout also have one unity tap per channel.
For these mappings the mixer adds the selected pre- or post-fader samples
directly to the current destination over the active span, using the live
send gain. This avoids constructing and scanning a matrix for each block.
It adds no stored state or per-slot allocation.

Mono pan automation, mute automation, different layouts and possible
filtered LFE contributions retain the existing processing paths. The
destination is resolved each block, so moving a send or changing its target
requires no cache invalidation. The signal clock and tap selection are
unchanged.
