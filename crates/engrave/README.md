# The music engraver

`cpp/verovio` is [Verovio](https://www.verovio.org) 6.5.0 (revision 7b6b58d8201a1f42245a09f20c024806bd9ae6ec), by the RISM Digital
Center and its contributors, with its fonts. Orion-Studio gives it MusicXML and takes pages of outlines (`cpp/engrave.cpp`); the
Score Editor and File > Print Score draw them.

Left out: its readers of Humdrum, Plaine & Easie, ABC, DARMS and GABC, and the full versions of its two music fonts, of which it
has the parts it uses. Changed: `src/fontstore.cpp` looks for the fonts in the app first, and
`src/vrv.cpp` and `include/win32/win_time.h` can be built with MinGW too.

**Licence: LGPL-3.0-or-later** (`cpp/verovio/COPYING.LESSER`). The libraries in it are listed, with theirs, in
`cpp/verovio/THIRD_PARTY_NOTICES.md`; the fonts Leipzig, Bravura and Tinos are under the SIL Open Font License.
