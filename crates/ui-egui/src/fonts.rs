//! Fonts: craft-ui's Inter for interface text and JetBrains Mono for monospace text (egui's Hack in a build without
//! craft-fonts). Behind them come egui's bundled defaults and the operating system's own UI fonts, loaded at runtime
//! when present (never redistributed), for the characters they lack. The web build, which reaches no operating-system
//! fonts, bundles a small Open Font License subset of Noto Sans SC instead (see `assets/fonts/` and
//! `ATTRIBUTION.md`). A build with craft-fonts also carries a Japanese face for systems without one. A "bold" family is
//! always defined so the UI can use it.

use craft_ui::fonts::EmbeddedFace;
use egui::{FontData, FontDefinitions, FontFamily};
use std::sync::Arc;

/// JetBrains Mono, when the build had a craft-fonts checkout with it (`build.rs`).
static MONO_FACE: &[EmbeddedFace] = include!(concat!(env!("OUT_DIR"), "/mono_face.rs"));
/// BIZ UDPGothic, when the build had a craft-fonts checkout with it (`build.rs`). It draws Japanese where the system has
/// no Japanese face, and in the web build, which has no system faces. There a Japanese interface puts it ahead of the Han
/// and Hangul faces, so Han glyphs take their Japanese shapes. Otherwise it is the last CJK fallback, which only supplies
/// kana and what no earlier face has.
static JAPANESE_FACE: &[EmbeddedFace] = include!(concat!(env!("OUT_DIR"), "/japanese_face.rs"));
/// (path, ttc index) candidates for the regular and bold system faces behind Inter, by platform, for
/// characters it lacks. Which ones depends on the face: those of Windows and Linux add Hebrew and Arabic, Helvetica Neue
/// does not.
#[cfg(not(target_arch = "wasm32"))]
const REGULAR: &[(&str, u32)] = &[
    ("/System/Library/Fonts/HelveticaNeue.ttc", 0),
    ("/System/Library/Fonts/Helvetica.ttc", 0),
    ("C:\\Windows\\Fonts\\segoeui.ttf", 0),
    ("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", 0),
    ("/usr/share/fonts/TTF/DejaVuSans.ttf", 0),
    ("/usr/share/fonts/dejavu/DejaVuSans.ttf", 0),
    ("/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf", 0),
    ("/usr/local/share/fonts/dejavu/DejaVuSans.ttf", 0),
    ("/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf", 0),
    ("/usr/share/fonts/liberation-sans-fonts/LiberationSans-Regular.ttf", 0),
];
#[cfg(not(target_arch = "wasm32"))]
const BOLD: &[(&str, u32)] = &[
    ("/System/Library/Fonts/HelveticaNeue.ttc", 1),
    ("/System/Library/Fonts/Helvetica.ttc", 1),
    ("C:\\Windows\\Fonts\\segoeuib.ttf", 0),
    ("/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf", 0),
    ("/usr/share/fonts/TTF/DejaVuSans-Bold.ttf", 0),
    ("/usr/share/fonts/dejavu/DejaVuSans-Bold.ttf", 0),
    ("/usr/share/fonts/dejavu-sans-fonts/DejaVuSans-Bold.ttf", 0),
    ("/usr/local/share/fonts/dejavu/DejaVuSans-Bold.ttf", 0),
    ("/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf", 0),
    ("/usr/share/fonts/liberation-sans-fonts/LiberationSans-Bold.ttf", 0),
];
/// Japanese fallback (kana and Japanese Han forms), appended after every family so Japanese
/// session, track, clip and marker names draw whatever the interface language. It is the
/// Japanese-shaped Han face: for a Japanese interface it draws first (see `cjk_order`); for a
/// Chinese interface the Han face draws first and this fills in kana. The Noto Sans CJK
/// collection's face 0 is its Japanese face, and `NotoSansJP` ships as a single-face file.
#[cfg(not(target_arch = "wasm32"))]
const JAPANESE: &[(&str, u32)] = &[
    ("/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc", 0),
    ("/System/Library/Fonts/AquaKana.ttc", 0),
    ("C:\\Windows\\Fonts\\YuGothM.ttc", 0),
    ("C:\\Windows\\Fonts\\meiryo.ttc", 0),
    ("C:\\Windows\\Fonts\\msgothic.ttc", 0),
    ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 0),
    ("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc", 0),
    ("/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc", 0),
    ("/usr/share/fonts/opentype/noto/NotoSansJP-Regular.otf", 0),
    ("/usr/share/fonts/truetype/noto/NotoSansJP-Regular.otf", 0),
];
/// Hangul fallback, appended after every family so Korean session, track and clip names draw
/// whatever the interface language. The Noto Sans CJK collection's face 1 is its Korean face.
#[cfg(not(target_arch = "wasm32"))]
const HANGUL: &[(&str, u32)] = &[
    ("/System/Library/Fonts/AppleSDGothicNeo.ttc", 0),
    ("/System/Library/Fonts/Supplemental/AppleGothic.ttf", 0),
    ("C:\\Windows\\Fonts\\malgun.ttf", 0),
    ("C:\\Windows\\Fonts\\gulim.ttc", 0),
    ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 1),
    ("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc", 1),
    ("/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc", 1),
    ("/usr/share/fonts/truetype/nanum/NanumGothic.ttf", 0),
    ("/usr/share/fonts/naver-nanum/NanumGothic.ttf", 0),
];
/// Georgian fallback, appended after every family so Georgian session, track and clip names draw
/// whatever the interface language. Noto Sans Georgian first, DejaVu Sans last: it draws
/// Mkhedruli, the everyday letters, but not the Mtavruli capitals (U+1C90–U+1CBF). On Linux and
/// FreeBSD these paths are used only after fontconfig finds no face with the capitals and its
/// plain Georgian match fails (see `load_georgian`).
#[cfg(not(target_arch = "wasm32"))]
const GEORGIAN: &[(&str, u32)] = &[
    ("/System/Library/Fonts/SFGeorgian.ttf", 0),
    ("/System/Library/Fonts/Supplemental/NotoSansGeorgian-Regular.otf", 0),
    ("C:\\Windows\\Fonts\\sylfaen.ttf", 0),
    ("/usr/share/fonts/truetype/noto/NotoSansGeorgian-Regular.ttf", 0),
    ("/usr/share/fonts/noto/NotoSansGeorgian-Regular.ttf", 0),
    ("/usr/share/fonts/google-noto/NotoSansGeorgian-Regular.ttf", 0),
    ("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", 0),
    ("/usr/share/fonts/TTF/DejaVuSans.ttf", 0),
    ("/usr/share/fonts/dejavu/DejaVuSans.ttf", 0),
    ("/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf", 0),
];
/// Han fallback (Simplified Chinese first), placed before [`HANGUL`] for every interface language
/// except Korean, and after [`JAPANESE`] except for a Japanese interface, so a Chinese interface and
/// Chinese session, track and clip names draw in Chinese shapes instead of boxes. On Linux the
/// first resolvable CJK face is often Noto Sans CJK's Korean face, whose Han glyphs are
/// Korean-styled; the first face with a glyph wins, so Han must come first. Face 2 of the Noto Sans
/// CJK collection is its Simplified Chinese face (face 0 is Japanese, 1 Korean), and `Source Han
/// Sans SC` / `Noto Sans CJK SC` ship as single-face files. The macOS collections list Traditional
/// faces first and PingFang may be an on-demand asset, so the unambiguously Simplified Hiragino
/// Sans GB leads and STHeiti is read at its Heiti SC face, index 1 (face 0 is Heiti TC).
#[cfg(not(target_arch = "wasm32"))]
const HAN: &[(&str, u32)] = &[
    ("/System/Library/Fonts/Hiragino Sans GB.ttc", 0),
    ("/System/Library/Fonts/PingFang.ttc", 0),
    ("/System/Library/Fonts/STHeiti Light.ttc", 1),
    ("/System/Library/Fonts/Supplemental/Songti.ttc", 0),
    ("C:\\Windows\\Fonts\\msyh.ttc", 0),
    ("C:\\Windows\\Fonts\\msyh.ttf", 0),
    ("C:\\Windows\\Fonts\\simsun.ttc", 0),
    ("C:\\Windows\\Fonts\\simhei.ttf", 0),
    ("/usr/share/fonts/opentype/source-han-cjk/SourceHanSansSC-Regular.otf", 0),
    ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 2),
    ("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc", 2),
    ("/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc", 2),
    ("/usr/share/fonts/opentype/noto/NotoSansCJKsc-Regular.otf", 0),
    ("/usr/share/fonts/opentype/noto/NotoSansSC-Regular.otf", 0),
    ("/usr/share/fonts/truetype/wqy/wqy-microhei.ttc", 0),
    ("/usr/share/fonts/wqy-microhei/wqy-microhei.ttc", 0),
    ("/usr/share/fonts/wenquanyi/wqy-microhei/wqy-microhei.ttc", 0),
    ("/usr/share/fonts/truetype/arphic/uming.ttc", 0),
];
/// Thai fallback, appended after every family (after Hangul) so Thai session, track and clip names
/// draw instead of boxes whatever the interface language.
#[cfg(not(target_arch = "wasm32"))]
const THAI: &[(&str, u32)] = &[
    ("/System/Library/Fonts/Supplemental/Thonburi.ttc", 0),
    ("/System/Library/Fonts/Thonburi.ttc", 0),
    ("C:\\Windows\\Fonts\\LeelawUI.ttf", 0),
    ("C:\\Windows\\Fonts\\leelawad.ttf", 0),
    ("C:\\Windows\\Fonts\\tahoma.ttf", 0),
    ("/usr/share/fonts/truetype/noto/NotoSansThai-Regular.ttf", 0),
    ("/usr/share/fonts/noto/NotoSansThai-Regular.ttf", 0),
    ("/usr/share/fonts/google-noto/NotoSansThai-Regular.ttf", 0),
    ("/usr/share/fonts/truetype/tlwg/Loma.ttf", 0),
];
/// Key signs: the Control and Option signs a Mac writes its shortcuts with, which the faces above do not all have.
#[cfg(target_os = "macos")]
const SYMBOLS: &[(&str, u32)] = &[("/System/Library/Fonts/LucidaGrande.ttc", 0), ("/System/Library/Fonts/Apple Symbols.ttf", 0)];
/// Font files larger than this are skipped: egui keeps the whole file in memory.
#[cfg(not(target_arch = "wasm32"))]
const MAX_FONT_BYTES: u64 = 64 << 20;
/// The Han-capable TrueType font bundled for the web build only: egui's default fonts carry no Han
/// glyphs and a browser cannot reach the operating system's fonts, so a Chinese interface would
/// draw boxes. It is a Noto Sans SC (OFL-1.1) subset at weight 400 covering a superset of the UI
/// glyph set; regenerate it with `docs/i18n/tools/subset_web_font.py`. See `assets/fonts/OFL.txt`
/// and `ATTRIBUTION.md`. Native builds never embed it: the include is compiled out of them
/// (`test` keeps it available to the glyph-coverage tests).
#[cfg(any(target_arch = "wasm32", feature = "bundled-han", test))]
const BUNDLED_HAN: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/fonts/NotoSansSC-SoundCraftSubset.ttf"));

/// Asks fontconfig for the desktop's font matching `pattern`. Only TrueType/OpenType results are
/// used: egui cannot read Type 1 or bitmap fonts, which `fc-match` may return on minimal systems.
/// With `lang`, the match must support that language (`fc-match` always returns its best match,
/// which is a Latin face when no font for the language is installed). With `covers`, the match
/// must also have a glyph for that code point (`fc-match` ranks by coverage but still returns a
/// face without it).
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn load_from_fontconfig(pattern: &str, lang: Option<&str>, covers: Option<u32>) -> Option<FontData> {
    let output = std::process::Command::new("fc-match").args(["--format=%{file}\\n%{index}\\n%{lang}\\n%{charset}\\n", pattern]).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8(output.stdout).ok()?;
    let mut lines = stdout.lines();
    let path = lines.next()?.trim();
    // The upper 16 bits carry a variable font's named instance; the face index is the lower 16.
    let index = lines.next()?.trim().parse::<u32>().ok()? & 0xFFFF;
    let langs = lines.next().unwrap_or_default();
    if let Some(lang) = lang
        && !langs.split('|').any(|l| l.trim() == lang)
    {
        return None;
    }
    if let Some(code_point) = covers
        && !charset_covers(lines.next().unwrap_or_default(), code_point)
    {
        return None;
    }
    if std::fs::metadata(path).ok()?.len() > MAX_FONT_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let sfnt = matches!(bytes.get(..4), Some(b"\0\x01\0\0" | b"OTTO" | b"true" | b"ttcf"));
    if !sfnt {
        return None;
    }
    let mut font = FontData::from_owned(bytes);
    font.index = index;
    Some(font)
}

/// Whether fontconfig's `%{charset}` listing (space-separated hexadecimal code points and
/// `first-last` ranges) holds `code_point`. Only the fontconfig platforms call it; `test` keeps it
/// available to the unit test everywhere.
#[cfg(any(target_os = "linux", target_os = "freebsd", test))]
fn charset_covers(charset: &str, code_point: u32) -> bool {
    charset.split_whitespace().any(|item| {
        let (first, last) = item.split_once('-').unwrap_or((item, item));
        match (u32::from_str_radix(first, 16), u32::from_str_radix(last, 16)) {
            (Ok(first), Ok(last)) => (first..=last).contains(&code_point),
            _ => false,
        }
    })
}

/// The Georgian fallback. On Linux and FreeBSD fontconfig is first asked for a face that draws the
/// Mtavruli capitals (U+1C90), which DejaVu Sans lacks and `fc-match "sans-serif:lang=ka"` may
/// still pick over an installed Noto Sans Georgian; when none is found the plain Georgian match
/// and the candidate list apply, so a system with only DejaVu Sans keeps drawing Mkhedruli.
#[cfg(not(target_arch = "wasm32"))]
fn load_georgian(system_fonts: bool) -> Option<FontData> {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    if system_fonts && let Some(font) = load_from_fontconfig("sans-serif:lang=ka:charset=1c90", Some("ka"), Some(0x1C90)) {
        return Some(font);
    }
    load(GEORGIAN, "sans-serif:lang=ka", Some("ka"), system_fonts)
}

#[cfg(not(target_arch = "wasm32"))]
fn load(cands: &[(&str, u32)], pattern: &str, lang: Option<&str>, system_fonts: bool) -> Option<FontData> {
    if !system_fonts {
        return None;
    }
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    if let Some(font) = load_from_fontconfig(pattern, lang, None) {
        return Some(font);
    }
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    let _ = (pattern, lang);
    for (p, idx) in cands {
        if std::fs::metadata(p).is_ok_and(|m| m.len() > MAX_FONT_BYTES) {
            continue;
        }
        if let Ok(bytes) = std::fs::read(p) {
            let mut fd = FontData::from_owned(bytes);
            fd.index = *idx;
            return Some(fd);
        }
    }
    None
}

/// The web build has no operating-system fonts: the bundled subset is the CJK fallback.
#[cfg(any(target_arch = "wasm32", feature = "bundled-han"))]
fn bundled_han() -> FontData {
    FontData::from_static(BUNDLED_HAN)
}

/// Appends `name` as the lowest-priority fallback of every family. Only appends, so the order the
/// faces are added in is the order glyphs are looked up in.
fn add_fallback(fonts: &mut FontDefinitions, name: &'static str, font: FontData) {
    fonts.font_data.insert(name.into(), Arc::new(font));
    for family in fonts.families.values_mut() {
        family.push(name.into());
    }
}

/// Should a Japanese face claim the Han glyphs before every other face that draws them? Only a
/// Japanese interface wants Japanese shapes for them; the others keep their own face first.
fn japanese_first(language: &str) -> bool {
    language.split(['-', '_']).next() == Some("ja")
}

/// Characters that tell whether a face draws Japanese: a common Han ideograph and a kana.
#[cfg(not(target_arch = "wasm32"))]
const JAPANESE_PROBE: &str = "日あ";

/// Does `font` itself draw Han or kana? Such a face, placed first, would claim the Japanese glyphs
/// before the Japanese face and draw them in its own (possibly Chinese) shapes.
#[cfg(not(target_arch = "wasm32"))]
fn draws_japanese(font: &Arc<FontData>) -> bool {
    let mut probe = FontDefinitions::empty();
    probe.font_data.insert("probe".into(), Arc::clone(font));
    probe.families.insert(FontFamily::Proportional, vec!["probe".into()]);
    let mut fonts = egui::epaint::text::Fonts::new(Default::default(), probe);
    let font_id = egui::FontId::proportional(13.0);
    JAPANESE_PROBE.chars().any(|c| fonts.has_glyph(&font_id, c))
}

/// Puts `japanese` into a primary family (proportional or bold) of a Japanese interface: after a
/// leading face that draws no Japanese, so Latin text keeps that face (and its weight), or first
/// when the leading face would claim the Japanese glyphs or the family has no system face.
#[cfg(not(target_arch = "wasm32"))]
fn lead_with_japanese(faces: &mut Vec<String>, japanese: &str, claims_japanese: impl Fn(&str) -> bool) {
    let index = match faces.first() {
        Some(first) if (first == "system-regular" || first == "system-bold") && !claims_japanese(first) => 1,
        _ => 0,
    };
    faces.insert(index, japanese.into());
}

/// Adds the Japanese face `name` ahead of every other face that draws Han glyphs, for a Japanese
/// interface. The primary families count too: fontconfig's "sans-serif" match can be a Simplified
/// Chinese face, which would otherwise claim the Japanese glyphs first and draw them in Chinese
/// shapes. A primary face without them (the usual Latin UI face) stays first, so Latin text keeps
/// its face and, in the bold family, its bold weight. The other families get it as a fallback.
#[cfg(not(target_arch = "wasm32"))]
fn add_japanese_first(fonts: &mut FontDefinitions, name: &'static str, font: FontData) {
    let claims_japanese: Vec<&str> =
        ["system-regular", "system-bold"].into_iter().filter(|name| fonts.font_data.get(*name).is_some_and(draws_japanese)).collect();
    fonts.font_data.insert(name.into(), Arc::new(font));
    for (family, faces) in &mut fonts.families {
        if *family == FontFamily::Proportional || *family == FontFamily::Name("bold".into()) {
            lead_with_japanese(faces, name, |face| claims_japanese.contains(&face));
        } else {
            faces.push(name.into());
        }
    }
}

/// The order of the three CJK fallbacks, by interface language. The first face with a glyph wins,
/// so the language decides which face claims shared Han ideographs, and which face claims them
/// over the Korean face (on Linux fontconfig often resolves Noto Sans CJK's Korean face, whose Han
/// glyphs are Korean-styled).
///
/// - Korean (`ko`) draws Han and Hangul from the Korean face: Hangul first, then Japanese, then Han.
/// - Japanese (`ja`) draws shared ideographs in Japanese shapes: Japanese first, then Han, then Hangul.
/// - Chinese (`zh-*`, Simplified and Traditional alike) draws shared ideographs in the Han face's
///   shapes: Han first, then Japanese, then Hangul. The Japanese face still answers characters the
///   Han face lacks (kana).
/// - Every other language keeps `main`'s order, the Han face first for shared ideographs (as a
///   Chinese interface gets): Han, then Japanese, then Hangul. The `HAN` face answers the
///   Simplified-only characters (页, 选…).
#[cfg(not(target_arch = "wasm32"))]
fn cjk_order(language: &str) -> [&'static str; 3] {
    match language.split(['-', '_']).next() {
        Some("zh") => ["system-han", "system-japanese", "system-hangul"],
        Some("ko") => ["system-hangul", "system-japanese", "system-han"],
        Some("ja") => ["system-japanese", "system-han", "system-hangul"],
        _ => ["system-han", "system-japanese", "system-hangul"],
    }
}

/// The font data of the first face of an embedded table.
fn embedded(faces: &[EmbeddedFace]) -> Option<FontData> {
    faces.first().map(|face| FontData { index: face.index, ..FontData::from_static(face.bytes) })
}

/// Puts `face` first in `family`, which must exist, and nowhere else in it.
fn lead(fonts: &mut FontDefinitions, family: &FontFamily, name: &str, face: Arc<FontData>) {
    if let Some(chain) = fonts.families.get_mut(family) {
        chain.retain(|existing| existing != name);
        chain.insert(0, name.to_owned());
        fonts.font_data.insert(name.to_owned(), face);
    }
}

/// Puts the app's own faces ahead of every other: craft-ui's Inter in the proportional and bold families, and the
/// monospace face, the first of `mono`, when the build has it.
fn lead_with_app_faces(fonts: &mut FontDefinitions, mono: &[EmbeddedFace]) {
    let suite = craft_ui::fonts::deflated_default_definitions();
    for (from, to) in
        [(FontFamily::Proportional, FontFamily::Proportional), (FontFamily::Name(craft_ui::fonts::SEMIBOLD.into()), FontFamily::Name("bold".into()))]
    {
        if let Some((name, face)) = suite.families.get(&from).and_then(|f| f.first()).and_then(|n| suite.font_data.get_key_value(n)) {
            lead(fonts, &to, name, face.clone());
        }
    }
    if let (Some(face), Some(font)) = (mono.first(), embedded(mono)) {
        lead(fonts, &FontFamily::Monospace, face.family, Arc::new(font));
    }
}

/// The font set: the app's own faces, egui's bundled defaults, the operating system's faces where present and when
/// `system_fonts` is true, and (web, or native with the `bundled-han` feature and no system fonts) the bundled Han face as the last
/// fallback of every family. The interface language decides the order of the CJK fallbacks.
pub fn definitions(system_fonts: bool) -> FontDefinitions {
    definitions_with(system_fonts, embedded(JAPANESE_FACE))
}

/// [`definitions`] with `japanese` as the build's own Japanese face, if it has one.
fn definitions_with(system_fonts: bool, japanese: Option<FontData>) -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let base: Vec<String> = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    #[cfg(not(target_arch = "wasm32"))]
    let mut bold_family = base.clone();
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some(reg) = load(REGULAR, "sans-serif", None, system_fonts) {
            fonts.font_data.insert("system-regular".into(), Arc::new(reg));
            if let Some(f) = fonts.families.get_mut(&FontFamily::Proportional) {
                f.insert(0, "system-regular".into());
            }
        }
        if let Some(b) = load(BOLD, "sans-serif:style=Bold", None, system_fonts) {
            fonts.font_data.insert("system-bold".into(), Arc::new(b));
            bold_family.insert(0, "system-bold".into());
        } else if fonts.font_data.contains_key("system-regular") {
            bold_family.insert(0, "system-regular".into());
        }
        fonts.families.insert(FontFamily::Name("bold".into()), bold_family);
        // The first face with a glyph wins, so the interface language decides which CJK face
        // claims the Han glyphs a Chinese or Japanese interface draws (see `cjk_order`).
        let language = crate::localization::current_language().id();
        let mut candidates = vec![
            ("system-japanese", JAPANESE, "sans-serif:lang=ja", Some("ja")),
            ("system-han", HAN, "sans-serif:lang=zh-cn", Some("zh-cn")),
            ("system-hangul", HANGUL, "sans-serif:lang=ko", Some("ko")),
        ];
        for name in cjk_order(language) {
            let Some(pos) = candidates.iter().position(|(n, ..)| *n == name) else { continue };
            let (_, cands, pattern, lang) = candidates.swap_remove(pos);
            let font = load(cands, pattern, lang, system_fonts);
            if name == "system-japanese" && japanese_first(language) {
                // The system's Japanese face, or the build's own where the system has none, so that a
                // Chinese or Korean face draws a Japanese interface only when there is neither.
                if let Some((name, font)) = font.map(|font| (name, font)).or_else(|| japanese.clone().map(|font| ("bundled-ja", font))) {
                    add_japanese_first(&mut fonts, name, font);
                }
            } else if let Some(font) = font {
                add_fallback(&mut fonts, name, font);
            }
        }
        // After the CJK faces, so Thai only draws from it when no earlier face has the glyph.
        if let Some(thai) = load(THAI, "sans-serif:lang=th", Some("th"), system_fonts) {
            add_fallback(&mut fonts, "system-thai", thai);
        }
        // A build that asks for it (`bundled-han`) and runs without the system's fonts has no Han face at all: the bundled one is the
        // last fallback, so a Chinese interface and Chinese session, track and clip names do not draw boxes.
        #[cfg(feature = "bundled-han")]
        {
            if !system_fonts {
                add_fallback(&mut fonts, "bundled-han", bundled_han());
            }
        }
        // The last CJK fallback, unless it already leads: it draws what no system face does.
        if let Some(japanese) = japanese
            && !fonts.font_data.contains_key("bundled-ja")
        {
            add_fallback(&mut fonts, "bundled-ja", japanese);
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        // No system fonts in the browser: the bundled Han face keeps a Chinese interface, and
        // Chinese session, track and clip names, readable instead of drawing boxes.
        let _ = system_fonts;
        fonts.families.insert(FontFamily::Name("bold".into()), base);
        let mut faces = [Some(("web-han", bundled_han())), japanese.map(|font| ("bundled-ja", font))];
        if japanese_first(crate::localization::current_language().id()) {
            faces.reverse();
        }
        for (name, font) in faces.into_iter().flatten() {
            add_fallback(&mut fonts, name, font);
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(g) = load_georgian(system_fonts) {
        add_fallback(&mut fonts, "system-georgian", g);
    }
    #[cfg(target_os = "macos")]
    if let Some(symbols) = load(SYMBOLS, "", None, system_fonts) {
        add_fallback(&mut fonts, "system-symbols", symbols);
    }
    // Some Linux defaults lack the sort arrows used in the plug-in list.
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    if system_fonts && let Some(symbols) = load_from_fontconfig(":charset=25b2 25bc", None, Some(0x25b2)) {
        add_fallback(&mut fonts, "system-symbols", symbols);
    }
    lead_with_app_faces(&mut fonts, MONO_FACE);
    fonts
}

/// Gives the context [`definitions`] through the framework runtime, which keeps its font providers and layout memory in
/// step with them. The framework's chrome draws in three families besides the monospace one: the signature family
/// (follows the proportional one) and the semibold family, which titles and strong text use because the stack the
/// runtime started with has it; SoundCraft's own bold family serves as that one. A family left out draws missing-glyph
/// boxes.
pub fn install(ctx: &egui::Context, system_fonts: bool) {
    let mut fonts = definitions(system_fonts);
    let proportional = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let bold = fonts.families.get(&FontFamily::Name("bold".into())).cloned().unwrap_or_else(|| proportional.clone());
    fonts.families.entry(craft_ui::fonts::FontRef::signature().family()).or_insert(proportional);
    fonts.families.entry(FontFamily::Name(craft_ui::fonts::SEMIBOLD.into())).or_insert(bold);
    craft_ui::fonts::load(ctx, fonts);
}

/// Adds real Han glyphs to an initialized headless fixture without depending on system fonts. They come from a font
/// provider, so a later [`install`] (a language switch) keeps them.
#[cfg(test)]
pub(crate) fn add_bundled_han_for_test(ctx: &egui::Context) {
    ctx.add_font_provider(Arc::new(|_: &egui::FallbackRequest<'_>| {
        Some(egui::FontInsert::new("test-bundled-han", FontData::from_static(BUNDLED_HAN), Vec::new()))
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hangul_candidates_cover_every_desktop_platform() {
        for prefix in ["/System/Library/Fonts/", "C:\\Windows\\Fonts\\", "/usr/share/fonts/"] {
            assert!(HANGUL.iter().any(|(p, _)| p.starts_with(prefix)), "no Hangul candidate under {prefix}");
        }
        // Face 0 of the Noto Sans CJK collection is Japanese; the Korean face is 1.
        assert!(HANGUL.iter().filter(|(p, _)| p.ends_with("NotoSansCJK-Regular.ttc")).all(|(_, i)| *i == 1));
    }

    #[test]
    fn han_candidates_cover_every_desktop_platform() {
        for prefix in ["/System/Library/Fonts/", "C:\\Windows\\Fonts\\", "/usr/share/fonts/"] {
            assert!(HAN.iter().any(|(p, _)| p.starts_with(prefix)), "no Han candidate under {prefix}");
        }
        // Face 0 of the Noto Sans CJK collection is Japanese; the Simplified-Chinese face is 2.
        assert!(HAN.iter().filter(|(p, _)| p.ends_with("NotoSansCJK-Regular.ttc")).all(|(_, i)| *i == 2));
    }

    /// The macOS collections list Traditional faces first and PingFang may be an on-demand asset,
    /// so the unambiguously Simplified Hiragino Sans GB must lead and STHeiti must be read at its
    /// Heiti SC face, index 1 (face 0 is Heiti TC).
    #[test]
    fn han_candidates_pick_simplified_chinese_faces_on_macos() {
        let index = |suffix: &str| HAN.iter().position(|(p, _)| p.ends_with(suffix)).unwrap();
        let hiragino = index("Hiragino Sans GB.ttc");
        assert!(hiragino < index("PingFang.ttc") && hiragino < index("STHeiti Light.ttc"));
        assert!(HAN.iter().filter(|(p, _)| p.ends_with("STHeiti Light.ttc")).all(|(_, i)| *i == 1));
    }

    /// Every literal glyph the UI fixtures paint is covered by the bundled faces in every family,
    /// without relying on an installed system font. This is the 0.37 font-feature regression test.
    #[test]
    fn bundled_faces_cover_the_ui_glyphs_in_every_family() {
        let ctx = egui::Context::default();
        ctx.set_fonts(definitions(false));
        let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
        output.textures_delta.clear();
        // Status/menu text, transport/meter symbols, file/audio/search icons, music symbols and
        // platform key hints used by the UI. Close/delete controls paint a cross in `icons.rs`
        // instead of typesetting U+2715, which no bundled face covers in every family.
        // Czech diacritics and quotation marks must work without system fonts too.
        let glyphs = ["áčďéěíňóřšťúůýžÁČĎÉĚÍŇÓŘŠŤÚŮÝŽ„“…", "›", "v", "♩", "𝄞", "⌘", "📁", "🔊", "🔍", "⬆", "−", "∞"];
        for family in [FontFamily::Proportional, FontFamily::Monospace, FontFamily::Name("bold".into())] {
            let font = egui::FontId::new(13.0, family.clone());
            for glyph in glyphs {
                assert!(ctx.fonts_mut(|f| f.has_glyphs(&font, glyph)), "{family:?} has no glyph for {glyph:?}");
            }
        }
    }

    /// Interface text draws in craft-ui's Inter and monospace text in the face the build embeds, whether or not the
    /// system's fonts are used; every face that led before stays behind them for the characters they lack.
    #[test]
    fn the_apps_own_faces_lead_every_family() {
        let own = craft_ui::fonts::deflated_default_definitions();
        let before = FontDefinitions::default();
        let mono: &'static [u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/fonts/NotoSansSC-SoundCraftSubset.ttf"));
        for system_fonts in [false, true] {
            let mut fonts = definitions(system_fonts);
            for (family, source, system) in [
                (FontFamily::Proportional, FontFamily::Proportional, "system-regular"),
                (FontFamily::Name("bold".into()), FontFamily::Name(craft_ui::fonts::SEMIBOLD.into()), "system-bold"),
            ] {
                assert_eq!(fonts.families[&family][0], own.families[&source][0], "{family:?}, system fonts {system_fonts}");
                assert!(before.families[&FontFamily::Proportional].iter().all(|name| fonts.families[&family].contains(name)));
                // Not every system has the face; one that was loaded stays behind Inter.
                assert!(!fonts.font_data.contains_key(system) || fonts.families[&family].iter().any(|name| name == system));
            }
            // Stands in for JetBrains Mono, which only a build with craft-fonts has.
            lead_with_app_faces(&mut fonts, &[EmbeddedFace::new("Stand-in", "Regular", &["Latn"], mono)]);
            let chain = &fonts.families[&FontFamily::Monospace];
            let first: &[u8] = (*fonts.font_data[&chain[0]].font).as_ref();
            assert!(first == mono, "monospace starts with {}", chain[0]);
            assert!(before.families[&FontFamily::Monospace].iter().all(|name| chain.contains(name)));
        }
    }

    /// The toolbar's counters run in Inter: every digit takes the same width, or they would shift while they play.
    #[test]
    fn numerals_are_equally_wide() {
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        install(&ctx, false);
        let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
        output.textures_delta.clear();
        let painter = ctx.debug_painter();
        let width = |text: &str| crate::theme::numerals(&painter, text, 26.0, egui::Color32::WHITE).size().x;
        let zero = width("0000");
        for digit in 1..=9 {
            assert!((width(&digit.to_string().repeat(4)) - zero).abs() < 0.01, "{digit} is not as wide as 0");
        }
    }

    /// Every family the framework's chrome draws in has a face after `install`, with and without system fonts: the
    /// dialog title once drew boxes because the semibold family was missing.
    #[test]
    fn install_gives_every_chrome_family_a_face() {
        for system_fonts in [false, true] {
            let ctx = egui::Context::default();
            crate::framework::install_headless(&ctx);
            install(&ctx, system_fonts);
            let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
            output.textures_delta.clear();
            let families = [
                FontFamily::Proportional,
                FontFamily::Monospace,
                craft_ui::fonts::FontRef::signature().family(),
                FontFamily::Name(craft_ui::fonts::SEMIBOLD.into()),
            ];
            for family in families {
                let font = egui::FontId::new(14.0, family.clone());
                assert!(ctx.fonts_mut(|f| f.has_glyphs(&font, "Check for Updates")), "{family:?} has no Latin face (system fonts {system_fonts})");
            }
        }
    }

    /// With the `bundled-han` feature and no system fonts, Chinese draws in every family, not as boxes.
    #[cfg(feature = "bundled-han")]
    #[test]
    fn bundled_han_covers_chinese_without_system_fonts() {
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        install(&ctx, false);
        let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
        output.textures_delta.clear();
        for family in [FontFamily::Proportional, FontFamily::Monospace, FontFamily::Name("bold".into())] {
            let font = egui::FontId::new(13.0, family.clone());
            assert!(ctx.fonts_mut(|f| f.has_glyphs(&font, "轨道中文")), "{family:?} draws boxes for Chinese");
        }
    }

    /// Korean names draw in every family, not as boxes; skipped when the system has no Korean font.
    #[test]
    fn every_family_draws_hangul_with_a_system_korean_font() {
        let defs = definitions(true);
        if !defs.font_data.contains_key("system-hangul") {
            eprintln!("skipping: no Korean system font");
            return;
        }
        let families: Vec<FontFamily> = defs.families.keys().cloned().collect();
        let ctx = egui::Context::default();
        ctx.set_fonts(defs);
        let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
        output.textures_delta.clear();
        for family in families {
            let font = egui::FontId::new(13.0, family.clone());
            assert!(ctx.fonts_mut(|f| f.has_glyphs(&font, "가한국어세션")), "{family:?} has no Hangul");
        }
    }

    #[test]
    fn japanese_candidates_cover_every_desktop_platform() {
        for prefix in ["/System/Library/Fonts/", "C:\\Windows\\Fonts\\", "/usr/share/fonts/"] {
            assert!(JAPANESE.iter().any(|(p, _)| p.starts_with(prefix)), "no Japanese candidate under {prefix}");
        }
        // Face 0 of the Noto Sans CJK collection is its Japanese face.
        assert!(JAPANESE.iter().filter(|(p, _)| p.ends_with("NotoSansCJK-Regular.ttc")).all(|(_, i)| *i == 0));
    }

    /// The interface language orders the three CJK fallbacks: a Chinese interface draws Han glyphs
    /// from the Han face first, Japanese from the Japanese face first, Korean from the Korean face
    /// before both, and every other language keeps `main`'s order (Han before Japanese).
    #[test]
    fn cjk_fallback_order_follows_the_interface_language() {
        // Chinese: Han shapes for shared ideographs, Japanese for what the Han face lacks (kana),
        // Hangul last.
        assert_eq!(cjk_order("zh-Hans"), ["system-han", "system-japanese", "system-hangul"]);
        assert_eq!(cjk_order("zh-Hant"), ["system-han", "system-japanese", "system-hangul"]);
        // Every other language keeps main's order: Han shapes for shared ideographs, Japanese
        // for what the Han face lacks (kana), Hangul last. main has no Japanese face in the
        // list, so Han was first there; this keeps that.
        assert_eq!(cjk_order("en"), ["system-han", "system-japanese", "system-hangul"]);
        assert_eq!(cjk_order("pt-BR"), ["system-han", "system-japanese", "system-hangul"]);
        // Japanese draws shared ideographs in Japanese shapes first.
        assert_eq!(cjk_order("ja"), ["system-japanese", "system-han", "system-hangul"]);
        assert_eq!(cjk_order("ja-jp"), ["system-japanese", "system-han", "system-hangul"]);
        // Korean draws both Hangul and Han from the Korean face first.
        assert_eq!(cjk_order("ko"), ["system-hangul", "system-japanese", "system-han"]);
        assert_eq!(cjk_order("ko-kr"), ["system-hangul", "system-japanese", "system-han"]);
    }

    /// Under each interface language every family that resolved a CJK face puts it in the order
    /// `cjk_order` names, so the language's own face claims the glyphs first.
    #[test]
    fn each_interface_language_orders_its_cjk_faces_in_every_family() {
        use crate::localization::Language;
        for language in Language::ALL {
            let _guard = crate::localization::enter(language);
            let defs = definitions(true);
            let order = cjk_order(language.id());
            let mut compared = 0;
            for (family, family_fonts) in &defs.families {
                let positions: Vec<Option<usize>> = order.iter().map(|name| family_fonts.iter().position(|font| font == name)).collect();
                let present: Vec<usize> = positions.iter().flatten().copied().collect();
                if present.len() >= 2 {
                    let mut sorted = present.clone();
                    sorted.sort_unstable();
                    assert_eq!(present, sorted, "{family:?} under {language:?} does not follow {order:?}: {family_fonts:?}");
                    compared += 1;
                }
            }
            if compared == 0 {
                eprintln!("skipping: less than two CJK faces resolved under {language:?}");
            }
        }
    }

    /// Chinese names draw in every family, not as boxes; skipped when the system has no Han font.
    #[test]
    fn every_family_draws_han_with_a_system_han_font() {
        let defs = definitions(true);
        if !defs.font_data.contains_key("system-han") {
            eprintln!("skipping: no Han system font");
            return;
        }
        let families: Vec<FontFamily> = defs.families.keys().cloned().collect();
        let ctx = egui::Context::default();
        ctx.set_fonts(defs);
        let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
        output.textures_delta.clear();
        for family in families {
            let font = egui::FontId::new(13.0, family.clone());
            assert!(ctx.fonts_mut(|f| f.has_glyphs(&font, "轨道片段混音")), "{family:?} has no Han");
        }
    }

    /// Under a Chinese interface every family that resolved both faces puts Han before Hangul, so
    /// Chinese text never draws in Korean-styled shapes.
    #[test]
    fn chinese_interface_puts_han_before_hangul_in_every_family() {
        let _language = crate::localization::enter(crate::localization::Language::SimplifiedChinese);
        let defs = definitions(true);
        let mut compared = 0;
        for (family, family_fonts) in &defs.families {
            let han = family_fonts.iter().position(|font| font == "system-han");
            let hangul = family_fonts.iter().position(|font| font == "system-hangul");
            if let (Some(han), Some(hangul)) = (han, hangul) {
                assert!(han < hangul, "{family:?} puts Hangul before Han: {family_fonts:?}");
                compared += 1;
            }
        }
        if compared == 0 {
            eprintln!("skipping: no system Han and Hangul fonts resolved");
        }
    }

    /// The web fallback chain (egui defaults + the bundled face) draws the entire zh-Hans catalog in
    /// every family: the property that keeps the browser build free of boxes.
    #[test]
    fn bundled_web_font_draws_the_zh_hans_catalog_in_every_family() {
        let Some(catalog) = zh_hans_catalog() else { return };
        let mut defs = definitions(false);
        add_fallback(&mut defs, "web-han", FontData::from_static(BUNDLED_HAN));
        let mut sample: Vec<char> = catalog.chars().filter(|c| !['\t', '\r', '\n'].contains(c)).collect();
        sample.sort_unstable();
        sample.dedup();
        let sample: String = sample.into_iter().collect();
        let families: Vec<FontFamily> = defs.families.keys().cloned().collect();
        let ctx = egui::Context::default();
        ctx.set_fonts(defs);
        let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
        output.textures_delta.clear();
        for family in families {
            let font = egui::FontId::new(13.0, family.clone());
            let missing: Vec<char> = sample.chars().filter(|c| !ctx.fonts_mut(|fonts| fonts.has_glyphs(&font, &c.to_string()))).collect();
            assert!(missing.is_empty(), "{family:?} cannot draw {missing:?} of the zh-Hans catalog even with the bundled web font");
        }
    }

    /// The asset must not silently grow into a full CJK font, which would bloat the web download.
    #[test]
    fn bundled_web_font_stays_within_its_size_budget() {
        const BUDGET: usize = 2 << 20; // 2 MiB
        assert!(BUNDLED_HAN.len() <= BUDGET, "the bundled web font is {} bytes; its budget is {BUDGET}", BUNDLED_HAN.len());
    }

    /// A Japanese interface puts a Japanese face ahead of the system Han and Hangul faces in every
    /// family, so Han glyphs take Japanese shapes: the system's Japanese face, or the build's own one
    /// where the system has none (the Han subset stands in for it, so this holds without craft-fonts).
    /// Other interfaces keep that face last. The primary faces
    /// count too: fontconfig's "sans-serif" match can itself be a Han face, so the Japanese face
    /// leads a system-regular or system-bold face that draws Japanese, and only there; one that does
    /// not stays first, so Latin text keeps its face and bold weight.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn japanese_face_leads_only_a_japanese_interface() {
        assert!(japanese_first("ja"));
        assert!(japanese_first("ja-JP"));
        assert!(!japanese_first("zh-Hans"));
        assert!(!japanese_first("en"));
        for system_fonts in [true, false] {
            let _language = crate::localization::enter(crate::localization::Language::Japanese);
            let defs = definitions_with(system_fonts, Some(FontData::from_static(BUNDLED_HAN)));
            let leading = if defs.font_data.contains_key("system-japanese") { "system-japanese" } else { "bundled-ja" };
            for (family, family_fonts) in &defs.families {
                let ja = family_fonts.iter().position(|font| font == leading);
                let system = family_fonts.iter().position(|font| font == "system-han" || font == "system-hangul");
                assert!(ja.is_some(), "{family:?} has no {leading} face");
                assert!(family_fonts.iter().any(|font| font == "bundled-ja"), "{family:?} has no bundled Japanese face");
                if let (Some(ja), Some(system)) = (ja, system) {
                    assert!(ja < system, "{family:?} puts a system CJK face before the Japanese one: {family_fonts:?}");
                }
            }
            for family in [FontFamily::Proportional, FontFamily::Name("bold".into())] {
                let Some(faces) = defs.families.get(&family) else { continue };
                let ja = faces.iter().position(|font| font == leading);
                let primary = faces.iter().position(|font| font == "system-regular" || font == "system-bold");
                if let (Some(ja), Some(primary)) = (ja, primary) {
                    if draws_japanese(&defs.font_data[&faces[primary]]) {
                        assert!(ja < primary, "{family:?} puts a Japanese-capable primary face before the Japanese one: {faces:?}");
                    } else {
                        assert_eq!(ja, primary + 1, "{family:?} does not keep its Latin primary face first: {faces:?}");
                    }
                }
            }
        }
        let _language = crate::localization::enter(crate::localization::Language::SimplifiedChinese);
        for (family, family_fonts) in &definitions_with(true, Some(FontData::from_static(BUNDLED_HAN))).families {
            let ja = family_fonts.iter().position(|font| font == "bundled-ja");
            let han = family_fonts.iter().position(|font| font == "system-han");
            if let (Some(ja), Some(han)) = (ja, han) {
                assert!(han < ja, "{family:?} lets the Japanese face claim Han glyphs in a Chinese interface");
            }
            let primary = family_fonts.iter().position(|font| font == "system-regular" || font == "system-bold");
            if let (Some(ja), Some(primary)) = (ja, primary) {
                assert!(primary < ja, "{family:?} lets the Japanese face lead a primary face in a Chinese interface");
            }
        }
    }

    /// The probe tells a face that draws Japanese (a Japanese face, a Chinese face) from a
    /// Latin UI face (egui's bundled default).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn draws_japanese_tells_cjk_faces_from_latin_ones() {
        assert!(embedded(JAPANESE_FACE).is_none_or(|face| draws_japanese(&Arc::new(face))));
        assert!(draws_japanese(&Arc::new(FontData::from_static(BUNDLED_HAN))));
        let defaults = FontDefinitions::default();
        let latin = defaults.families[&FontFamily::Proportional].first().cloned().unwrap_or_default();
        assert!(!draws_japanese(&defaults.font_data[&latin]), "{latin} unexpectedly draws Japanese");
    }

    /// In a Japanese interface a Latin primary face stays first (bold Latin text keeps its bold
    /// face), a primary face that draws Japanese yields to the Japanese face, and a family without a
    /// system face leads with the Japanese face.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn japanese_face_follows_a_latin_primary_face_and_leads_a_cjk_one() {
        let names = |faces: &[&str]| faces.iter().map(|face| face.to_string()).collect::<Vec<_>>();
        let latin = |_: &str| false;
        let cjk = |face: &str| face == "system-bold";
        let mut bold = names(&["system-bold", "Ubuntu-Light"]);
        lead_with_japanese(&mut bold, "bundled-ja", latin);
        assert_eq!(bold, names(&["system-bold", "bundled-ja", "Ubuntu-Light"]));
        let mut bold = names(&["system-bold", "Ubuntu-Light"]);
        lead_with_japanese(&mut bold, "bundled-ja", cjk);
        assert_eq!(bold, names(&["bundled-ja", "system-bold", "Ubuntu-Light"]));
        let mut regular = names(&["system-regular", "Ubuntu-Light"]);
        lead_with_japanese(&mut regular, "bundled-ja", cjk);
        assert_eq!(regular, names(&["system-regular", "bundled-ja", "Ubuntu-Light"]));
        let mut bare = names(&["Ubuntu-Light"]);
        lead_with_japanese(&mut bare, "bundled-ja", latin);
        assert_eq!(bare, names(&["bundled-ja", "Ubuntu-Light"]));
    }

    /// The craft-fonts face alone draws every Japanese character of the catalog in every family, with no
    /// operating system font: the property that keeps the interface, the web build included, free of boxes.
    /// Skipped in a build without craft-fonts, whose Japanese draws from the system's face.
    #[test]
    fn embedded_japanese_face_draws_the_ja_catalog_in_every_family() {
        if JAPANESE_FACE.is_empty() {
            eprintln!("skipping: no Japanese face from craft-fonts (CRAFT_FONTS_DIR)");
            return;
        }
        // Kana, CJK ideographs and the full-width forms the catalog uses; symbols such as the
        // disclosure triangles come from the faces egui and the operating system already provide.
        let japanese = |c: &char| matches!(*c, '\u{3000}'..='\u{30FF}' | '\u{4E00}'..='\u{9FFF}' | '\u{FF00}'..='\u{FFEF}');
        let mut sample: Vec<char> = include_str!("i18n/ja.tsv").chars().filter(japanese).collect();
        sample.sort_unstable();
        sample.dedup();
        let sample: String = sample.into_iter().collect();
        let mut defs = definitions(false);
        let families: Vec<FontFamily> = defs.families.keys().cloned().collect();
        assert!(defs.font_data.contains_key("bundled-ja"));
        let ctx = egui::Context::default();
        defs.families.entry(FontFamily::Name("bold".into())).or_default();
        ctx.set_fonts(defs);
        let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
        output.textures_delta.clear();
        for family in families {
            let font = egui::FontId::new(13.0, family.clone());
            let missing: Vec<char> = sample.chars().filter(|c| !ctx.fonts_mut(|fonts| fonts.has_glyphs(&font, &c.to_string()))).collect();
            assert!(missing.is_empty(), "{family:?} cannot draw {missing:?} of the ja catalog");
        }
    }

    /// The source of the zh-Hans catalog, or `None` (skip) when it is not checked out.
    fn zh_hans_catalog() -> Option<String> {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/i18n/zh-hans.tsv");
        match std::fs::read_to_string(path) {
            Ok(catalog) => Some(catalog),
            Err(err) => {
                eprintln!("skipping: cannot read {path}: {err}");
                None
            }
        }
    }

    /// fontconfig's charset listing decides whether a face has the Mtavruli capitals.
    #[test]
    fn charset_listing_tells_whether_mtavruli_is_covered() {
        let noto = "20 2d a0 301-302 10a0-10c5 10d0-10ff 1c90-1cba 1cbd-1cbf 2010";
        let dejavu = "20-7e a0-377 10a0-10c5 10d0-10fc 1d00-1dbf";
        assert!(charset_covers(noto, 0x1C90));
        assert!(charset_covers("1c90", 0x1C90));
        assert!(!charset_covers(dejavu, 0x1C90));
        assert!(!charset_covers("", 0x1C90));
        assert!(!charset_covers("zz-1cbf 1c91-", 0x1C90));
    }

    /// Georgian names draw in every family, not as boxes; skipped when the system has no Georgian font.
    #[test]
    fn every_family_draws_georgian_with_a_system_georgian_font() {
        let defs = definitions(true);
        if !defs.font_data.contains_key("system-georgian") {
            eprintln!("skipping: no Georgian system font");
            return;
        }
        let families: Vec<FontFamily> = defs.families.keys().cloned().collect();
        let ctx = egui::Context::default();
        ctx.set_fonts(defs);
        let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
        output.textures_delta.clear();
        for family in families {
            let font = egui::FontId::new(13.0, family.clone());
            assert!(ctx.fonts_mut(|f| f.has_glyphs(&font, "ქართული სესია")), "{family:?} has no Georgian");
        }
    }

    /// Every desktop platform has at least one Thai candidate, and each candidate is a font file
    /// egui can read.
    #[test]
    fn thai_candidates_cover_every_desktop_platform() {
        for prefix in ["/System/Library/Fonts/", "C:\\Windows\\Fonts\\", "/usr/share/fonts/"] {
            assert!(THAI.iter().any(|(p, _)| p.starts_with(prefix)), "no Thai candidate under {prefix}");
        }
        for (path, _) in THAI {
            let ext = path.rsplit('.').next().unwrap_or_default().to_ascii_lowercase();
            assert!(["ttf", "ttc", "otf"].contains(&ext.as_str()), "{path} is not a TrueType/OpenType file");
        }
    }

    /// `system-thai` is registered and is the last entry of every family, after `system-hangul`,
    /// whatever fonts the machine has: bundled egui faces stand in for the system ones.
    #[test]
    fn thai_fallback_is_the_last_entry_of_every_family() {
        let mut fonts = FontDefinitions::default();
        let base = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
        fonts.families.insert(FontFamily::Name("bold".into()), base);
        let stand_in = fonts.font_data.values().next().map(|f| (**f).clone()).expect("egui bundles a face");
        add_fallback(&mut fonts, "system-hangul", stand_in.clone());
        add_fallback(&mut fonts, "system-thai", stand_in);
        assert!(fonts.font_data.contains_key("system-thai"));
        for (family, names) in &fonts.families {
            assert_eq!(names.last().map(String::as_str), Some("system-thai"), "{family:?}: {names:?}");
            let hangul = names.iter().position(|n| n == "system-hangul");
            assert_eq!(hangul, Some(names.len() - 2), "{family:?}: {names:?}");
        }
    }

    /// With system fonts off, no Thai face is loaded or referenced by any family.
    #[test]
    fn no_thai_fallback_without_system_fonts() {
        let defs = definitions(false);
        assert!(!defs.font_data.contains_key("system-thai"));
        for (family, names) in &defs.families {
            assert!(!names.iter().any(|n| n == "system-thai"), "{family:?}: {names:?}");
        }
    }

    /// Thai names, including stacked vowel and tone marks, draw in every family, not as boxes
    /// (#1458); skipped when the system has no Thai font, as font files are not committed.
    #[test]
    fn every_family_draws_thai_with_a_system_thai_font() {
        if load(THAI, "sans-serif:lang=th", Some("th"), true).is_none() {
            eprintln!("skipping: no Thai system font");
            return;
        }
        let defs = definitions(true);
        let families: Vec<FontFamily> = defs.families.keys().cloned().collect();
        let ctx = egui::Context::default();
        ctx.set_fonts(defs);
        let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
        output.textures_delta.clear();
        for family in families {
            let font = egui::FontId::new(13.0, family.clone());
            let text = "สวัสดีเซสชัน บุญฤทธิ์ ปั้นจั่น น้ำ กี่ปี่ ผู้ใหญ่";
            assert!(ctx.fonts_mut(|f| f.has_glyphs(&font, text)), "{family:?} has no Thai");
        }
    }
}
