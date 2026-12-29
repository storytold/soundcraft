# The guitar rig

`cpp/core` holds the effects of [Soundshed Guitar](https://github.com/webprofusion/soundshed-guitar) (revision
de4a5994317000d4434b59ad9fa357297ec416cf): amplifiers, pedals, cabinets, reverbs and the player of Neural Amp Modeler
captures. They are taken from its `core/src` without a change, but for two files: `dsp/effects/BuiltinEffects.h`, which leaves out two
kinds that need the rest of that app. `dsp/SimdFFT.h` also asks for memory the Windows way
when it is built with MinGW. `cpp/guitar.cpp` runs them one after the other for Orion-Studio.

None of the original's window, online services, captures or impulse responses is here, and its name and logo are not used
for this rig: they are not licensed.

**Licence: AGPL-3.0** (`LICENSE`), Soundshed Guitar's own. An app built with this crate and passed on to others is passed on
under it as a whole, with its source. Parts by others, in `cpp/third`, each with its licence: NeuralAmpModelerCore and
AudioDSPTools (MIT), JSON for Modern C++ (MIT), Signalsmith Linear and Stretch (MIT), StftPitchShift (MIT), Eigen (MPL-2.0).
In NeuralAmpModelerCore one name was changed for Eigen 3.4 (`lastN` in `NAM/lstm.h`).
