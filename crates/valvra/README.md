# Valvra in Orion-Studio

`cpp/dsp` is the sound of [Valvra](https://github.com/hwangtab/valvra) (tubes, transformers, power supply, tape), taken
from its `src/dsp` without a change; its neural layer, which has no model to load, is left out. `cpp/valvra.cpp` does what
Valvra's `PluginProcessor.cpp` does around it, without JUCE.

**Licence: GPL-3.0** (`LICENSE`), Valvra's own. An app built with this crate and passed on to others is passed on under the
GPL-3.0 as a whole, with its source.
