# Aux and Folder bus inputs

When a bus and its receiving strip have the same layout and width,
each input channel contributes at unity to the corresponding strip channel.
A mono bus also feeds both sides of a stereo strip at unity. The mixer
writes those samples directly, avoiding a separate clear and matrix scan.
A missing bus clears the strip so the previous block cannot play again.

Other conversions still use the pan matrix. Each read checks the current
bus and strip, including their buffer widths, so a routing or format edit
takes effect without a cache. Signal age continues to follow the bus for
downstream automation.
