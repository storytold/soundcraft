# Localization parity

> **Last reviewed:** 2026-11-13 · **Last updated:** 2026-12-22 · **Change:** minor (the Playback Engine's MIDI inputs section is translated, #1751; previously minor: added Czech with the same source keys and error templates as pt-BR, language selection, decimal commas and catalog tests; AI-assisted, skimmed by a native speaker, not reviewed line by line; previously minor: the Han fallback now leads with the unambiguously Simplified macOS faces, and the UI families append the system Japanese, Chinese and Korean faces ordered by the interface language, with an OFL web subset; previously minor: zh-Hans catalog covers the fixed UI strings, with a Han system-font fallback and an OFL web subset; previously minor: Spanish catalog completed, with native-speaker terminology review; previously minor: French and Spanish catalogs, partial; previously minor: pt-BR catalog completed: all fixed UI strings translated and covered by tests; native-speaker review, CJK/RTL font fallbacks and RTL script shaping still pending) · **Target:** Avid Pro Tools Ultimate 2026.4.1

SoundCraft defaults to English and supports selecting Brazilian Portuguese, French, Spanish,
Simplified Chinese, Finnish and Czech. The Spanish catalog covers the same fixed UI strings and engine errors as pt-BR, and the
Finnish catalog covers most of them (missing strings show in English);
the French catalog is partial (missing strings show in English). The Czech catalog has the same source keys as pt-BR. The pt-BR and zh-Hans catalogs
cover the fixed UI strings found in the current source, except newer ones such as the MIDI Learn
texts, which show in English until translated: command labels, menus, Appearance,
About/Credits, Audio Health, Playback Engine, System Usage, Workspace, plugin parameter and display
names, dialogs and buttons, tooltips (including those localized inside buttons and toggles),
accessibility names, the Edit-window status bar, the remove-session question and formatted
messages. Engine errors are matched against catalog templates at display time by
`localization::error_text`; zh-Hans keeps engine diagnostics in English. Values built at run time
(file, track and device names), engine command parameter documentation and third-party plugin names
stay as they are, and neither the pt-BR nor the zh-Hans catalog has been independently or
native-speaker reviewed. Czech is **AI-assisted, skimmed by a native speaker, not reviewed line by line**. Pro Tools ships its UI in **8 languages** (bundle `.lproj` folders:
English, German, Spanish, French, Japanese, Korean, Simplified Chinese, Traditional Chinese).

**Localization: ~19 %** (measured: 2 of the target's 8 UI languages, and neither translation has had
a native-speaker pass). Remaining ≈ 55–90 h: RTL layout and complex-script shaping (egui has
neither: ≈ 25–40 h, or ship Arabic/Hindi menus-only), the remaining catalogs (≈ 3–5 h of agent
translation each), the Japanese/Korean font faces, and native-speaker review (human).

Open work: completing the French catalog (rows also kept in storytold/craft-i18n for
when SoundCraft reads it), PR #141 (bundled multilingual font fallbacks), issue #67 (Ukrainian).

| Language | Code | UI strings translated | Dialogs / tooltips / help | Script support | Native review | Status | Est. to full (h) | In Pro Tools |
|---|---|---|---|---|---|---|---:|---|
| English | en | all (source) | ✅ | Latin ✅ | — | **full** | 0 | ✅ |
| Czech | cs | 100 % of the fixed UI source keys in pt-BR, including menus and engine error templates | ✅ fixed UI; runtime values excluded | Latin ✅; Czech diacritics included in the bundled-font test | AI-assisted, skimmed by a native speaker, not reviewed line by line | catalog complete; line-by-line review pending | 0–4 | ❌ |
| Simplified Chinese | zh-Hans | ✅ 100 % of fixed UI strings: menus, dialogs, buttons, tooltips, accessibility names, status bar, formatted messages | ✅ | Han ✅ (system font on the desktop, OFL subset on the web) | no | **full** | 0–4 (native review) | ✅ |
| Spanish | es | ✅ 100 % of fixed UI strings (1,960) and engine errors (254), as pt-BR; catalog and menu-coverage tests pass | 🟡 partial | Latin ✅ | yes (es-ES, sound engineer; terminology reviewed) | full | 0–2 | ✅ |
| Hindi | hi | 0 (0 %) | ❌ | ❌ no Devanagari font or shaping | no | none | 8–15 | ❌ |
| Arabic | ar | 0 (0 %) | ❌ | ❌ no RTL layout, no shaping | no | none | 15–25 | ❌ |
| French | fr | 🟡 1,368 of ~2,210 catalog strings (≈ 62 %); engine errors not yet translated | 🟡 partial | Latin ✅ | no | partial | 1–3 | ✅ |
| Portuguese (Brazil) | pt-BR | ✅ ~99 % of fixed UI strings (newer ones show in English): menus, dialogs, buttons, tooltips, accessibility names, status bar, formatted messages and engine errors; catalog tests pass | 🟡 partial | Latin ✅ | no (native review pending) | full | 0–4 | ❌ |
| Indonesian | id | 0 (0 %) | ❌ | Latin ✅ | no | none | 3–5 | ❌ |
| Japanese | ja | 0 (0 %) | ❌ | 🟡 Han fallback draws Japanese kanji, no kana face and no IME testing | no | none | 6–10 | ✅ |
| German | de | 0 (0 %) | ❌ | Latin ✅ | no | none | 3–5 | ✅ |
| Korean | ko | 0 (0 %) | ❌ | 🟡 Hangul system-font fallback, no IME testing | no | none | 6–10 | ✅ |
| Vietnamese | vi | 0 (0 %) | ❌ | 🟡 Latin with stacked diacritics, untested | no | none | 3–5 | ❌ |

Other languages shipped: **2** (Brazilian Portuguese and Czech). (Pro Tools also ships Traditional Chinese, zh-Hant.) Outside the key languages,
SoundCraft also ships **Finnish** (`fi`), covering most of the same fixed UI strings and engine error
templates as pt-BR (native review pending).

Per-language hours exclude the shared catalog and script work above. Every UI family appends the
system's Japanese, Chinese and Korean faces (desktop, never redistributed; the web build uses the
bundled OFL subset and no system faces), ordered by the interface language (`cjk_order` in
`fonts.rs`): the Han face first for Chinese (`zh-Hans`), the Japanese face first for Japanese, the
Hangul face first for Korean, and the Han face first for every other language (main's order).
The first face with a glyph wins, so shared Han ideographs draw in the language's own shapes for
Chinese, Japanese and Korean, and in Han shapes for every other language; the Han face still
answers the Simplified-only characters (页, 选). Traditional Chinese would need its own Han face,
since the Han list is Simplified-first.

The Polish (`pl`) catalog includes 1,672 distinct UI keys, covering all 511 distinct labels in the reference-menu list and nine additional renamed display labels,
plus selected Appearance, session setup, dialogs, file recovery, preferences and transport controls.
It does not translate every UI string or any engine error template; the recording refusal is translated as a UI string. The original 1,662 Polish entries and the later Polish label for Russian were reviewed by the contributor, a native Polish speaker. The AI-assisted nine added display labels and six corrected values were personally reviewed by the native Polish-speaking contributor on 2027-01-02; the reciprocal Russian label has not received a separate native Russian-speaker review.
This does not change the target-language coverage estimate above.

## Usage

- Pick the language in Appearance ▸ Language, or run the `ui.language` command with
  `{"language": "pt-BR"}` (or `"en"`, `"fr"`, `"es"`, `"zh-Hans"`, `"fi"`, `"cs"`); with no parameter it reports the
  current language. Example: `soundcraft-cli run --demo --cmd 'ui.language={"language":"zh-Hans"}'`.
- The choice is a global preference saved with the UI state (like the theme); recalling a saved
  window configuration does not change it.
- Strings missing from the catalog fall back to English. The tests check placeholder parity and
  duplicate keys, and list (without failing) the strings passed to `text` / `localized_format!`
  and the menu labels that a catalog lacks, and the pt-BR source keys and error templates the
  Czech catalog lacks.
- How a catalog is edited depends on how it is kept. pt-BR, fr, es, fi and cs are hand-written: add a
  `"English text" => "translated text"` arm to `crates/ui-egui/locales/<tag>/mod.rs`. zh-Hans is
  generated: add the row to `crates/ui-egui/src/i18n/zh-hans.tsv` and run
  `python3 docs/i18n/tools/gen_zh_hans_locale.py` — never edit the generated module by hand. See
  [localization.md](localization.md).

## Revision history

| Date | Change | Summary |
|---|---|---|
| 2026-12-22 | minor | Added Czech (`locales/cs`, the same source keys and error templates as pt-BR): language selection and `ui.language` tag `cs`, decimal comma, catalog and placeholder tests, Czech in the reports of missing menu labels, source strings and pt-BR keys, Czech diacritics in the bundled-font test; AI-assisted, skimmed by a native speaker, not reviewed line by line |
| 2026-12-03 | minor | The Han fallback leads with the unambiguously Simplified macOS faces: Hiragino Sans GB first, PingFang next, and STHeiti read at its Heiti SC face (index 1, not the Traditional Heiti TC at 0), so macOS draws Simplified Chinese shapes |
| 2026-11-29 | minor | Added a Finnish (`fi`) catalog for most of the fixed UI strings and engine error templates; it joins the catalog tests (parse, unique keys, placeholders) and the missing-string reports |
| 2026-11-27 | minor | Completed the Spanish catalog (all fixed UI strings and engine errors) with a native-speaker terminology review; Spanish menu-coverage test; the path prompt's `File path` and `Folder path` fields are translated apart from the Auto Pan `Path` parameter |
| 2026-11-25 | minor | The Playback Engine's MIDI inputs section (title, states, switch and Test tooltips, the dropped-events line, the last-received readout and the MIDI-unavailable message, whose system reason stays as given) goes through the catalog and has pt-BR strings (#1751) |
| 2026-11-24 | minor | French and Spanish catalogs (`locales/fr`, `locales/es`, 1,368 strings each) from PR #143, on the `localization` layer; Appearance ▸ Language lists them; estimates unchanged |
| 2026-11-22 | minor | Added the Simplified Chinese catalog on the shared `localization` module (1,383 strings, all menu labels and every `text`/`localized_format!` source covered), a Han system-font fallback ordered ahead of Hangul except for Korean, and a 1.1 MiB OFL Noto Sans SC subset for the web build; catalog and font tests added; localization estimate ~12 % → ~19 % |
| 2026-10-22 | minor | CJK font fallback (#141): every UI family appends the system Japanese, Chinese and Korean faces, ordered by the interface language (`cjk_order`); readiness estimates unchanged |
| 2026-11-13 | minor | Completed the pt-BR catalog: tooltips passed to buttons and toggles, `Not available yet.`, the send hover help, `no instrument`, the search placeholders, the Edit-window status bar (bit depth, track count, undo, ms/frame), the remove-session question and the transport/sample-rate readouts; engine errors now reach the status line through `error_text` |
| 2026-11-05 | minor | Added persisted language selection, the `ui.language` command, English fallback and a pt-BR catalog (menus, dialogs, tooltips, accessibility text, formatted messages); added a Usage section and catalog tests |
| 2026-10-10 | major | Created: English only, no catalog; the twelve key languages at 0 %; Pro Tools' 8 languages listed from its bundle |
