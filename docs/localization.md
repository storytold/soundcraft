# Localization

SoundCraft's interface ships in English, 简体中文 (Simplified Chinese) and 日本語 (Japanese) among others, and English source text
is the key: the strings in the code are what the catalogs translate, so a missing translation falls
back to readable English instead of an empty label. Catalogs are compiled into the binary; a
release has no catalog files to install or find, and the web build carries them too.

This page describes the mechanism. For the Chinese catalog itself see
[`localization-zh-hans.md`](localization-zh-hans.md); for terminology see
[`i18n/glossary.md`](i18n/glossary.md); for coverage against the incumbent see
[`localization-parity.md`](localization-parity.md).

## Supported languages

| Language | Code | Catalog | Notes |
|---|---|---|---|
| English (source) | `en` | — (the strings live in the code) | fallback for every catalog |
| 简体中文 — Simplified Chinese | `zh-Hans` | [`crates/ui-egui/locales/zh-Hans/mod.rs`](../crates/ui-egui/locales/zh-Hans/mod.rs) | generated from [`zh-hans.tsv`](../crates/ui-egui/src/i18n/zh-hans.tsv) |
| 日本語 — Japanese | `ja` | [`crates/ui-egui/locales/ja/mod.rs`](../crates/ui-egui/locales/ja/mod.rs) | generated from [`ja.tsv`](../crates/ui-egui/src/i18n/ja.tsv) by `docs/i18n/tools/gen_ja_locale.py`; `@error` rows are engine error templates |
| Português (Brasil) — Portuguese (Brazil) | `pt-BR` | [`crates/ui-egui/locales/pt-BR/mod.rs`](../crates/ui-egui/locales/pt-BR/mod.rs) | hand-written |
| Čeština — Czech | `cs` | [`crates/ui-egui/locales/cs/mod.rs`](../crates/ui-egui/locales/cs/mod.rs) | hand-written; same source keys and error templates as pt-BR |

The registry is the `Language` enum in
[`crates/ui-egui/src/localization.rs`](../crates/ui-egui/src/localization.rs): `ALL` is the order
the Appearance window offers, `id()` is the tag stored in preferences, and `native_name()` is the
English source name the menu draws through the catalog.

## How a string is localized

- `localization::text("English source")` returns the translation for the language entered for the
  current frame, or the source when the catalog has no entry.
- `localized_format!("{name} send level", name = …)` translates the template and then fills it; the
  translation keeps the same placeholders (a test enforces that).
- `localization::error_text(message)` matches an engine error against the catalog's error templates
  and carries the embedded values over, so a low-level library error stays in English rather than
  turning into a half-translated sentence. Only a wrapped message (`{why}`, or another name in `MESSAGE_FIELDS`) is translated too and
  only a fraction (`{ratio}`, `{secs}`) takes the language's decimal separator; names and paths stay
  as written.
- A catalog module exposes `pub(super) fn translate(source: &str) -> Option<&'static str>` and, if
  it translates engine errors, `pub(super) const ERROR_TEMPLATES`.

Values built at run time (file, track and device names), command ids, menu paths used for lookup,
preference keys and values, file formats, the control protocol and third-party plugin names are
never translated. Engine diagnostics are English in the zh-Hans catalog by design; pt-BR carries
error templates.

The zh-Hans module is generated: edit
[`crates/ui-egui/src/i18n/zh-hans.tsv`](../crates/ui-egui/src/i18n/zh-hans.tsv) (one row per
string, `context<TAB>English<TAB>translation`) and rerun

```sh
python3 docs/i18n/tools/gen_zh_hans_locale.py          # rewrite the locale module
python3 docs/i18n/tools/gen_zh_hans_locale.py --check  # fail when it is out of date
```

The TSV is also the file `storytold/craft-i18n`'s `tools/sync_app.py` reads, so the catalog can move
to the shared repository when SoundCraft takes that step.

## Choosing the language

The desktop app starts in the language the desktop asks for. On a first run, when there is no
`ui.json` yet:

- On macOS and Windows it reads the system's preferred languages and takes the first one naming a
  catalog this build ships, as `craft-i18n` matches them.
- On Linux and FreeBSD it reads the locale variables. The effective locale is the first of
  `LC_ALL`, `LC_MESSAGES` and `LANG` set to a nonempty value; a `C` or `POSIX` locale starts in
  English. Otherwise a nonempty `LANGUAGE` (a colon-separated list, tried in order) decides, and
  without one the effective locale does.

When nothing names a shipped catalog, the app starts in English. `zh_CN.UTF-8`, `zh-CN` and
`zh-Hans-CN` mean Simplified Chinese, `pt_BR` means Portuguese (Brazil), `fr_FR` and `es_ES` mean
French and Spanish, and `de_DE`, `fi_FI` and `cs_CZ` mean German, Finnish and Czech. A Traditional
Chinese tag (`zh_TW`, `zh-Hant`) names no catalog, so it never selects Simplified characters; an
explicit script wins over the region, so `zh-Hans-TW` is Simplified. In the locale variables, a
plain `zh` that follows a Traditional Chinese locale or list entry does not count either, so
`LANGUAGE=zh_TW:zh` starts in English. The choice is saved with the UI state, so after the first
run it changes only through the menu or `ui.language`; delete `ui.json` to ask the desktop again.

`Setup ▸ Appearance ▸ Language` (or the `ui.language` command) selects it while the app runs, and
the choice is a global preference saved with the UI state:

```sh
soundcraft-cli run --demo --cmd 'ui.language={"language":"zh-Hans"}'
```

With no parameter, `ui.language` reports the current language; an unknown tag is an error. In the
browser the language starts from `navigator.language` and follows the saved preference once one
exists.

## Fonts

egui's bundled faces carry no Han glyphs, so the interface needs a CJK fallback
([`crates/ui-egui/src/fonts.rs`](../crates/ui-egui/src/fonts.rs)):

- Native builds append the operating system's own Han face after every family, resolved through
  fontconfig (`lang=zh-cn`) with a list of per-platform candidates; nothing is redistributed.
- The web build cannot reach system fonts, so it embeds `assets/fonts/NotoSansSC-SoundCraftSubset.ttf`,
  a Noto Sans SC (OFL-1.1) subset at weight 400 covering the UI glyph set. Regenerate it after a
  catalog change with

  ```sh
  # <font>: a Noto Sans SC variable font from a noto-cjk release — any file whose family is
  # "Noto Sans SC" and that carries a wght axis
  python3 docs/i18n/tools/subset_web_font.py <font>
  python3 docs/i18n/tools/subset_web_font.py --check
  ```

  and keep [`ATTRIBUTION.md`](../ATTRIBUTION.md) in step; `cargo xtask assets` enforces that.
- A Japanese interface puts a Japanese face ahead of the Han and Hangul faces, so Han glyphs take
  Japanese shapes. That is the operating system's own face. Where there is none, and always in the web
  build, it is BIZ UDPGothic (OFL-1.1) from [craft-fonts](https://github.com/storytold/craft-fonts), which
  `crates/ui-egui/build.rs` embeds when `CRAFT_FONTS_DIR` names a checkout. In the other languages it is
  the last CJK fallback, which supplies kana and what no earlier face has. A build without the checkout
  has no Japanese face of its own: kana draw as boxes on a desktop without a Japanese font and on the web.
- Han comes before the Hangul fallback for every interface language except Korean, so a Chinese
  interface and Chinese names draw Chinese shapes even where fontconfig would resolve the Korean
  face of Noto Sans CJK first.

## Tests and gates

`cargo test -p soundcraft-ui-egui` covers the catalog and the fonts:

- every catalog entry parses, keys are unique and translations keep the English placeholders;
- the strings passed to `localization::text` / `localized_format!` in `crates/ui-egui/src` and the
  reference menu labels that a catalog has no entry for are *reported* (with `--nocapture` the
  test lists them), never a failure: a feature PR adds English only, translations are added in
  `storytold/craft-i18n` ([AGENTS.md](../AGENTS.md) rule 16), and a missing one shows in English;
- the bundled web face draws the whole zh-Hans catalog in every family and stays inside its 2 MiB
  budget;
- with a system Han font installed, every family draws Chinese text.

`cargo xtask ci` runs those with the rest of the gates (fmt, clippy, assets, layers, wasm).

## Adding another language

1. Add a `locales/<tag>/mod.rs` with `translate` (and `ERROR_TEMPLATES` when engine errors should be
   translated), plus the `#[path]` module declaration in `localization.rs`.
2. Add the `Language` variant: `ALL`, `id()`, `native_name()`, `text()`, and the `error_text`
   template arm.
3. Translate what `source_strings_without_a_translation_are_reported` and
   `menu_labels_without_a_translation_are_reported` list as missing (they print it with
   `--nocapture`); an incomplete first catalog is fine, the rest shows in English.
4. Add a font fallback for the script, and for the web build either bundle a subset or document the
   gap; extend `ATTRIBUTION.md` when a file is added.
5. Update [`localization-parity.md`](localization-parity.md), `ROADMAP.md` and `docs/gaps.md`.

## Relation to `storytold/craft-i18n`

The org keeps shared translations in `craft-i18n` and reads them through an optional `CRAFT_I18N_DIR`
build input. SoundCraft has not cut over (roadmap stage 3d): like pt-BR, this catalog lives in the
repository, and its TSV is the pre-cutover file the sync script consumes, so a later migration only
moves data.