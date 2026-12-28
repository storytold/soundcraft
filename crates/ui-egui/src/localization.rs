//! Language selection and source-language fallback for UI strings.

#[path = "../locales/es/mod.rs"]
mod es;
#[path = "../locales/fi/mod.rs"]
mod fi;
#[path = "../locales/fr/mod.rs"]
mod fr;
#[path = "../locales/fr/guitar.rs"]
mod fr_guitar;
#[path = "../locales/pt-BR/mod.rs"]
mod pt_br;
#[path = "../locales/zh-Hans/mod.rs"]
mod zh_hans;

use std::cell::Cell;

thread_local! {
    static CURRENT_LANGUAGE: Cell<Language> = const { Cell::new(Language::English) };
}

/// A language supported by the UI.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Language {
    #[default]
    #[serde(rename = "en")]
    English,
    #[serde(rename = "pt-BR")]
    PortugueseBrazil,
    #[serde(rename = "fr")]
    French,
    #[serde(rename = "es")]
    Spanish,
    #[serde(rename = "zh-Hans")]
    SimplifiedChinese,
    #[serde(rename = "fi")]
    Finnish,
}

impl Language {
    /// All supported languages, in the order they are shown in the language menu.
    pub const ALL: [Self; 6] = [Self::English, Self::PortugueseBrazil, Self::French, Self::Spanish, Self::SimplifiedChinese, Self::Finnish];

    /// Stable language tag used in preferences and control commands.
    pub const fn id(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::PortugueseBrazil => "pt-BR",
            Self::French => "fr",
            Self::Spanish => "es",
            Self::SimplifiedChinese => "zh-Hans",
            Self::Finnish => "fi",
        }
    }

    /// English source name of the language; translate it with `text` for display.
    pub const fn native_name(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::PortugueseBrazil => "Portuguese (Brazil)",
            Self::French => "French",
            Self::Spanish => "Spanish",
            Self::SimplifiedChinese => "Simplified Chinese",
            Self::Finnish => "Finnish",
        }
    }

    pub fn parse(tag: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|language| language.id().eq_ignore_ascii_case(tag.trim()))
    }

    /// The language for the first of a person's preferred `locales` (`fr-FR`, `pt_PT.UTF-8`) that has one here.
    pub fn for_locales<S: AsRef<str>>(locales: impl IntoIterator<Item = S>) -> Option<Self> {
        locales.into_iter().find_map(|locale| Self::for_locale(locale.as_ref()))
    }

    fn for_locale(locale: &str) -> Option<Self> {
        let locale = locale.split(['.', '@']).next().unwrap_or_default().trim().to_ascii_lowercase();
        let mut parts = locale.split(['-', '_']);
        match parts.next()? {
            "en" => Some(Self::English),
            "pt" => Some(Self::PortugueseBrazil),
            "fr" => Some(Self::French),
            "es" => Some(Self::Spanish),
            "fi" => Some(Self::Finnish),
            // Traditional Chinese is another script.
            "zh" if !parts.any(|p| matches!(p, "hant" | "tw" | "hk" | "mo")) => Some(Self::SimplifiedChinese),
            _ => None,
        }
    }

    /// The language this computer is set to, English when there is none here for it.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn of_system() -> Self {
        Self::for_locales(sys_locale::get_locales()).unwrap_or_default()
    }

    #[cfg(target_arch = "wasm32")]
    pub fn of_system() -> Self {
        Self::English
    }

    /// The words of the shared craft-ui components in this language, as a craft-i18n catalog.
    pub(crate) fn framework_catalog(self) -> Option<&'static str> {
        (self == Self::French).then_some(include_str!("../locales/fr/framework.tsv"))
    }

    /// Rewrites the decimal point of a rendered number for this language.
    pub fn localize_decimal(self, number: &str) -> String {
        match self {
            Self::English => number.to_owned(),
            Self::PortugueseBrazil | Self::French | Self::Spanish | Self::Finnish => number.replace('.', ","),
            Self::SimplifiedChinese => number.to_owned(),
        }
    }

    /// Translates a UI string, falling back to its English source when no translation exists.
    pub fn text(self, source: &str) -> &str {
        match self {
            Self::English => source,
            Self::PortugueseBrazil => pt_br::translate(source).unwrap_or(source),
            Self::French => fr::translate(source).or_else(|| pad_parameter(source)).unwrap_or(source),
            Self::Spanish => es::translate(source).unwrap_or(source),
            Self::SimplifiedChinese => zh_hans::translate(source).unwrap_or(source),
            Self::Finnish => fi::translate(source).unwrap_or(source),
        }
    }
}

/// The French of a Daft Mug parameter: `Pad 03 EQ 2 Gain` is `Pad 03 EQ 2 Gain`, its last part translated. There are more
/// than a thousand, so they are put together from their parts.
fn pad_parameter(source: &str) -> Option<&'static str> {
    static ALL: std::sync::LazyLock<std::collections::HashMap<&'static str, String>> = std::sync::LazyLock::new(|| {
        let names = soundcraft_dsp::plugins::daft_mug::INFO.params.iter().map(|p| p.name);
        let translated = names.filter_map(|name| {
            let what = name.strip_prefix("Pad ")?.get(3..)?;
            let (band, last) = match what.strip_prefix("EQ ").and_then(|w| w.split_once(' ')) {
                Some((band, last)) => (format!("EQ {band} "), last),
                None => (String::new(), what),
            };
            let words = fr::translate(last)
                .map_or_else(|| last.split(' ').map(|w| fr::translate(w).unwrap_or(w)).collect::<Vec<_>>().join(" "), str::to_owned);
            Some((name, format!("{}{band}{words}", name.get(..7)?)))
        });
        translated.collect()
    });
    source.strip_prefix("Pad ").and_then(|_| ALL.get(source)).map(String::as_str)
}

/// Sets the language used by text widgets on this thread for the duration of a UI frame.
pub fn enter(language: Language) -> LanguageScope {
    let previous = CURRENT_LANGUAGE.with(|current| current.replace(language));
    LanguageScope(previous)
}

/// The language selected for the current UI frame.
pub fn current_language() -> Language {
    CURRENT_LANGUAGE.with(Cell::get)
}

/// Translates a source string using the language selected for the current UI frame.
pub fn text(source: &str) -> &str {
    current_language().text(source)
}

/// The name of a guitar effect, of its knobs and of their choices, in the language of the current UI frame.
pub(crate) fn guitar_text(source: &str) -> &str {
    if current_language() == Language::French { fr_guitar::translate(source).unwrap_or(source) } else { source }
}

/// Translates an engine error message for display. Messages are matched against the catalog's
/// error templates and their embedded values are carried over: a wrapped message (`{why}`) is
/// translated too, a fraction takes the language's decimal separator, and names and paths stay as
/// written. Text that matches no template is returned unchanged, so low-level library errors stay
/// in English. A command refused during a pass reads "Stop recording first" in every language.
pub fn error_text(message: &str) -> String {
    error_text_in(current_language(), message, 0)
}

const MAX_ERROR_DEPTH: usize = 4;

/// The error template placeholders that hold a number with a possible fraction. A value anywhere
/// else may be a name that only looks like a number: a clip file called `1.2` must not become `1,2`.
const FRACTION_FIELDS: [&str; 2] = ["ratio", "secs"];

/// The engine's refusal of a command that waits for the take being recorded. It names the command by its id, for scripts.
fn waits_for_the_take(message: &str) -> bool {
    message.starts_with('`') && message.ends_with("` is not available: stop recording first")
}

fn error_text_in(language: Language, message: &str, depth: usize) -> String {
    // The person needs to know what to do, not which command id was refused.
    if waits_for_the_take(message) {
        return language.text("Stop recording first").to_owned();
    }
    let templates: &[(&str, &str)] = match language {
        Language::English => &[],
        Language::PortugueseBrazil => pt_br::ERROR_TEMPLATES,
        Language::French => fr::ERROR_TEMPLATES,
        Language::Spanish => es::ERROR_TEMPLATES,
        Language::SimplifiedChinese => zh_hans::ERROR_TEMPLATES,
        Language::Finnish => fi::ERROR_TEMPLATES,
    };
    let mut best: Option<(usize, &str, Vec<(String, String)>)> = None;
    for (template, translation) in templates {
        if let Some((weight, captures)) = match_template(template, message)
            && best.as_ref().is_none_or(|(w, ..)| weight > *w)
        {
            best = Some((weight, translation, captures));
        }
    }
    let Some((_, translation, captures)) = best else { return message.to_owned() };
    let captures: Vec<(String, String)> = captures
        .into_iter()
        .map(|(name, value)| {
            // Only `why` wraps another message. A name that reads like one stays as written.
            let value = if name == "why" && depth < MAX_ERROR_DEPTH { error_text_in(language, &value, depth + 1) } else { value };
            (name, value)
        })
        .collect();
    fill_captures(language, translation, &captures)
}

enum Piece<'a> {
    Literal(String),
    Field(&'a str),
}

fn split_template(template: &str) -> Vec<Piece<'_>> {
    let mut pieces = Vec::new();
    let mut literal = String::new();
    let mut rest = template;
    while let Some(ch) = rest.chars().next() {
        if let Some(after) = rest.strip_prefix("{{") {
            literal.push('{');
            rest = after;
        } else if let Some(after) = rest.strip_prefix("}}") {
            literal.push('}');
            rest = after;
        } else if ch == '{'
            && let Some(end) = rest.find('}')
        {
            if !literal.is_empty() {
                pieces.push(Piece::Literal(std::mem::take(&mut literal)));
            }
            pieces.push(Piece::Field(rest.get(1..end).unwrap_or_default()));
            rest = rest.get(end + 1..).unwrap_or_default();
        } else {
            literal.push(ch);
            rest = rest.get(ch.len_utf8()..).unwrap_or_default();
        }
    }
    if !literal.is_empty() {
        pieces.push(Piece::Literal(literal));
    }
    pieces
}

/// Matches `message` against `template`. Returns the template's literal length, used to prefer
/// the most specific template, and the captured values by placeholder name.
fn match_template(template: &str, message: &str) -> Option<(usize, Vec<(String, String)>)> {
    let pieces = split_template(template);
    let mut captures = Vec::new();
    let mut pos = 0usize;
    let mut weight = 0usize;
    let mut index = 0usize;
    while let Some(piece) = pieces.get(index) {
        match piece {
            Piece::Literal(text) => {
                if !message.get(pos..)?.starts_with(text.as_str()) {
                    return None;
                }
                pos += text.len();
                weight += text.len();
            }
            Piece::Field(name) => {
                let rest = message.get(pos..)?;
                let end = match pieces.get(index + 1) {
                    None => rest.len(),
                    Some(Piece::Literal(next)) if pieces.len() == index + 2 => {
                        if rest.len() < next.len() || !rest.ends_with(next.as_str()) {
                            return None;
                        }
                        rest.len() - next.len()
                    }
                    Some(Piece::Literal(next)) => rest.find(next.as_str())?,
                    Some(Piece::Field(_)) => return None,
                };
                if end == 0 {
                    return None;
                }
                let name = name.split(':').next().unwrap_or_default();
                captures.push((name.to_owned(), rest.get(..end)?.to_owned()));
                pos += end;
            }
        }
        index += 1;
    }
    (pos == message.len() && weight > 0).then_some((weight, captures))
}

fn fill_captures(language: Language, translation: &str, captures: &[(String, String)]) -> String {
    let mut out = String::with_capacity(translation.len());
    for piece in split_template(translation) {
        match piece {
            Piece::Literal(text) => out.push_str(&text),
            Piece::Field(field) => {
                let name = field.split(':').next().unwrap_or_default();
                match captures.iter().find(|(captured, _)| captured == name) {
                    Some((_, value)) if FRACTION_FIELDS.contains(&name) && value.parse::<f64>().is_ok() => {
                        out.push_str(&language.localize_decimal(value));
                    }
                    Some((_, value)) => out.push_str(value),
                    None => {
                        out.push('{');
                        out.push_str(field);
                        out.push('}');
                    }
                }
            }
        }
    }
    out
}

/// Whether the Brazilian Portuguese catalog has an entry for `source`, even an identical one.
#[cfg(test)]
pub(crate) fn has_pt_br_entry(source: &str) -> bool {
    pt_br::translate(source).is_some()
}

/// Guard that restores the previously active language when dropped.
pub struct LanguageScope(Language);

impl Drop for LanguageScope {
    /// Restores the language that was active when the scope was created.
    fn drop(&mut self) {
        CURRENT_LANGUAGE.with(|language| language.set(self.0));
    }
}

/// One formatting argument, kept as a reference and rendered only when the template asks for it.
///
/// The template is only known at run time, so the format specifier is too: the formatter reads a
/// `:.N` precision from it and renders the value with that precision.
pub struct Arg<'a> {
    value: &'a dyn std::fmt::Display,
}

impl<'a> Arg<'a> {
    /// Wraps the argument without rendering it.
    pub fn new<T: std::fmt::Display>(value: &'a T) -> Self {
        Self { value }
    }

    /// Renders the argument for the given precision specifier (`.0` to `.3`), if any. A number
    /// given a precision uses the active language's decimal separator.
    fn render(&self, spec: Option<&str>) -> String {
        let precision = spec.and_then(|spec| spec.strip_prefix('.')).and_then(|digits| digits.parse::<usize>().ok()).filter(|n| *n <= 3);
        match precision {
            Some(n) => {
                let text = format!("{:.*}", n, self.value);
                if text.parse::<f64>().is_ok() { current_language().localize_decimal(&text) } else { text }
            }
            None => self.value.to_string(),
        }
    }
}

/// Formats the translated `source` with positional arguments. Placeholders may carry a `:.N`
/// precision, as in `format!`; other specifiers are ignored.
pub fn format_positional(source: &str, args: &[Arg<'_>]) -> String {
    format_template(source, args, &[], true)
}

/// Formats the translated `source` with named arguments (`name = value`).
pub fn format_named(source: &str, args: &[(&str, Arg<'_>)]) -> String {
    format_template(source, &[], args, false)
}

/// Shared implementation behind `format_positional` and `format_named`.
fn format_template(source: &str, positional: &[Arg<'_>], named: &[(&str, Arg<'_>)], positional_mode: bool) -> String {
    let template = text(source);
    let mut out = String::with_capacity(template.len());
    let mut next = 0usize;
    let mut chars = template.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                out.push('{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                out.push('}');
            }
            '{' => {
                let mut field = String::new();
                let mut closed = false;
                for ch in chars.by_ref() {
                    if ch == '}' {
                        closed = true;
                        break;
                    }
                    field.push(ch);
                }
                if !closed {
                    out.push('{');
                    out.push_str(&field);
                    break;
                }
                let (key, spec) = match field.split_once(':') {
                    Some((key, spec)) => (key, Some(spec)),
                    None => (field.as_str(), None),
                };
                let value = if positional_mode {
                    let value = positional.get(next);
                    next += 1;
                    value
                } else {
                    named.iter().find(|(name, _)| *name == key).map(|(_, value)| value)
                };
                match value {
                    Some(value) => out.push_str(&value.render(spec)),
                    None => {
                        out.push('{');
                        out.push_str(&field);
                        out.push('}');
                    }
                }
            }
            '}' => out.push('}'),
            ch => out.push(ch),
        }
    }
    out
}

#[macro_export]
macro_rules! localized_format {
    ($source:literal) => {
        $crate::localization::text($source).to_owned()
    };
    ($source:literal, $($name:ident = $value:expr),+ $(,)?) => {{
        $crate::localization::format_named(
            $source,
            &[$( (stringify!($name), $crate::localization::Arg::new(&$value)) ),+],
        )
    }};
    ($source:literal, $($value:expr),+ $(,)?) => {{
        $crate::localization::format_positional(
            $source,
            &[$($crate::localization::Arg::new(&$value)),+],
        )
    }};
}

#[cfg(test)]
mod tests {
    use super::{Arg, Language, enter, error_text, format_named, format_positional, text};

    #[test]
    fn the_computers_language_is_found_from_its_locales() {
        for (locales, want) in [
            (&["fr-FR", "en-US"][..], Some(Language::French)),
            (&["fr_CA.UTF-8"], Some(Language::French)),
            (&["pt-PT"], Some(Language::PortugueseBrazil)),
            (&["zh-CN"], Some(Language::SimplifiedChinese)),
            (&["zh-Hant-TW", "es-ES"], Some(Language::Spanish)),
            (&["de-DE", "fi"], Some(Language::Finnish)),
            (&["de-DE"], None),
            (&["C", ""], None),
        ] {
            assert_eq!(Language::for_locales(locales), want, "{locales:?}");
        }
    }

    #[test]
    fn language_tags_are_stable_and_round_trip() {
        for language in Language::ALL {
            assert_eq!(Language::parse(language.id()), Some(language));
            let encoded = serde_json::to_value(language).unwrap_or_default();
            let decoded: Language = serde_json::from_value(encoded).unwrap_or_default();
            assert_eq!(decoded, language);
        }
        assert_eq!(Language::parse(" PT-br "), Some(Language::PortugueseBrazil));
        assert_eq!(Language::parse(" FR "), Some(Language::French));
        assert_eq!(Language::parse("de"), None);
        assert_eq!(Language::parse(" ZH-hans "), Some(Language::SimplifiedChinese));
    }

    #[test]
    fn language_translations_fall_back_to_the_english_source() {
        assert_ne!(Language::PortugueseBrazil.text("Appearance"), "Appearance");
        assert_eq!(Language::PortugueseBrazil.text("A source string with no catalog entry"), "A source string with no catalog entry");
        assert_ne!(Language::SimplifiedChinese.text("Appearance"), "Appearance");
        assert_eq!(Language::English.text("Appearance"), "Appearance");
        for language in [Language::French, Language::Spanish] {
            assert_ne!(language.text("Appearance"), "Appearance", "{language:?}");
            assert_eq!(language.text("A source string with no catalog entry"), "A source string with no catalog entry");
        }
    }

    #[test]
    fn simplified_chinese_translates_the_language_menu() {
        // `Language::native_name` is English source text; the menu draws it through the catalog, so
        // a Chinese interface must name every language it offers in Chinese.
        for language in Language::ALL {
            assert_ne!(Language::SimplifiedChinese.text(language.native_name()), language.native_name(), "{language:?}");
        }
        assert_eq!(Language::SimplifiedChinese.text("Simplified Chinese"), "简体中文");
    }

    /// AGENTS.md rule 16: a feature PR adds English only, translations are added in
    /// storytold/craft-i18n, and a string without one shows in English. So a reference menu label
    /// that a catalog lacks is reported here, not a failure.
    #[test]
    fn menu_labels_without_a_translation_are_reported() {
        let labels: Vec<&str> = include_str!("../../engine/catalog/menus.txt")
            .lines()
            .flat_map(|path| path.split(" > "))
            .map(str::trim)
            .filter(|label| !label.is_empty())
            .collect();
        for (locale, lookup) in [
            ("zh-Hans", super::zh_hans::translate as Lookup),
            ("pt-BR", super::pt_br::translate),
            ("es", super::es::translate),
            ("fi", super::fi::translate),
        ] {
            let missing: Vec<&str> = labels.iter().copied().filter(|label| lookup(label).is_none()).collect();
            assert!(missing.len() < labels.len(), "{locale}: the catalog translates none of the {} menu labels", labels.len());
            if !missing.is_empty() {
                eprintln!("{locale}: {} of {} menu labels have no entry and show in English: {missing:?}", missing.len(), labels.len());
            }
        }
    }

    #[test]
    fn language_scope_restores_the_previous_language() {
        assert_eq!(text("Appearance"), "Appearance");
        {
            let _scope = enter(Language::PortugueseBrazil);
            assert_ne!(text("Appearance"), "Appearance");
            {
                let _inner = enter(Language::English);
                assert_eq!(text("Appearance"), "Appearance");
            }
            assert_ne!(text("Appearance"), "Appearance");
        }
        assert_eq!(text("Appearance"), "Appearance");
    }

    #[test]
    fn room_tone_menu_labels_are_translated() {
        for label in ["Room Tone", "Set Room Tone", "Fill Gaps with Room Tone", "Clear Room Tone"] {
            let translated = super::pt_br::translate(label).expect("room tone menu translation");
            assert_ne!(translated, label);
        }
    }

    /// The refusal the engine really gives, so a change of its wording is noticed here.
    #[test]
    fn a_command_refused_during_a_pass_says_what_to_do_without_its_id() {
        let mut engine = soundcraft_engine::Engine::default();
        engine.transport.recording = true;
        let refused = engine.execute("track.new", &serde_json::json!({})).unwrap_err().to_string();
        assert!(refused.contains("track.new"), "scripts are told which command it was: {refused}");
        assert_eq!(error_text(&refused), "Stop recording first");
        let _scope = enter(Language::French);
        assert_eq!(error_text(&refused), text("Stop recording first"));
        assert_ne!(error_text(&refused), "Stop recording first");
    }

    #[test]
    fn engine_errors_are_translated_with_their_values() {
        assert_eq!(error_text("select a clip"), "select a clip");
        let _scope = enter(Language::PortugueseBrazil);
        assert_ne!(error_text("select a clip"), "select a clip");
        assert_ne!(error_text("no track"), "no track");
        let wrapped = error_text("bad parameters for `track.new`: `name` required");
        assert!(wrapped.contains("`track.new`") && wrapped.contains("`name`"), "{wrapped}");
        assert!(!wrapped.contains("bad parameters") && !wrapped.contains("required"), "{wrapped}");
        let ratio = error_text("stretch ratio 12.500 is outside 0.1..10");
        assert!(ratio.contains("12,500"), "{ratio}");
        assert_eq!(error_text("some unknown library failure"), "some unknown library failure");
    }

    #[test]
    fn a_file_in_use_is_reported_in_the_singular_and_the_plural() {
        // The file's name is carried over as written, even when it reads as a number or a message.
        for name in ["Take 7", "1.2", "no clips"] {
            let file = format!("`{name}`");
            let one = format!("bad parameters for `clip.clear`: {file} is used by 1 clip on the timeline; pass `with_clips: true` to remove it too");
            let six =
                format!("bad parameters for `clip.clear`: {file} is used by 6 clips on the timeline; pass `with_clips: true` to remove them too");
            for (language, singular, plural) in [
                (Language::Spanish, "lo usa 1 clip de", "lo usan 6 clips de"),
                (Language::PortugueseBrazil, "usado por 1 clipe na", "usado por 6 clipes na"),
            ] {
                let _scope = enter(language);
                for (message, expected) in [(&one, singular), (&six, plural)] {
                    let translated = error_text(message);
                    assert!(translated.contains(expected) && translated.contains(&file), "{language:?}: {translated}");
                }
            }
        }
    }

    #[test]
    fn positional_templates_fill_in_order() {
        assert_eq!(format_positional("{} of {}", &[Arg::new(&1), Arg::new(&"two")]), "1 of two");
        assert_eq!(format_positional("no fields", &[Arg::new(&1)]), "no fields");
    }

    #[test]
    fn named_templates_fill_by_name_in_any_order() {
        assert_eq!(format_named("{b}-{a}-{b}", &[("a", Arg::new(&1)), ("b", Arg::new(&2))]), "2-1-2");
    }

    #[test]
    fn precision_specifiers_are_honoured() {
        let value = 3.14259_f64;
        for (template, expected) in [("{:.0}", "3"), ("{:.1}", "3.1"), ("{:.2}", "3.14"), ("{:.3}", "3.143"), ("{}", "3.14259")] {
            assert_eq!(format_positional(template, &[Arg::new(&value)]), expected, "{template}");
        }
    }

    /// The template has no translation yet (rule 16), so it shows in English, but the number
    /// still takes the language's decimal separator.
    #[test]
    fn reported_latency_uses_the_language_decimal_separator() {
        let ms = 6.8_f64;
        assert_eq!(format_positional("{:.1} ms ({} samples)", &[Arg::new(&ms), Arg::new(&326)]), "6.8 ms (326 samples)");
        let _scope = enter(Language::PortugueseBrazil);
        assert_eq!(format_positional("{:.1} ms ({} samples)", &[Arg::new(&ms), Arg::new(&326)]), "6,8 ms (326 samples)");
    }

    #[test]
    fn braces_can_be_escaped() {
        assert_eq!(format_positional("{{{}}}", &[Arg::new(&5)]), "{5}");
    }

    #[test]
    fn missing_unknown_and_unclosed_fields_are_kept_verbatim() {
        assert_eq!(format_positional("{} {}", &[Arg::new(&1)]), "1 {}");
        assert_eq!(format_named("{nope}", &[("a", Arg::new(&1))]), "{nope}");
        assert_eq!(format_positional("open {", &[]), "open {");
        assert_eq!(format_positional("tail {abc", &[]), "tail {abc");
    }

    #[test]
    fn portuguese_numbers_use_a_decimal_comma_only_with_a_precision() {
        let _scope = enter(Language::PortugueseBrazil);
        assert_eq!(format_positional("{:.1} dB", &[Arg::new(&-6.04_f64)]), "-6,0 dB");
        assert_eq!(format_positional("{}", &[Arg::new(&"v1.2")]), "v1.2");
        let _english = enter(Language::English);
        assert_eq!(format_positional("{:.1}", &[Arg::new(&2.5_f64)]), "2.5");
    }

    /// Parses a Rust string literal at the start of `s`; returns its value and the rest.
    fn literal(s: &str) -> Option<(String, &str)> {
        let mut chars = s.strip_prefix('"')?.char_indices();
        let mut out = String::new();
        while let Some((i, c)) = chars.next() {
            match c {
                '"' => return Some((out, &s[i + 2..])),
                '\\' => match chars.next()?.1 {
                    'n' => out.push('\n'),
                    other => out.push(other),
                },
                c => out.push(c),
            }
        }
        None
    }

    type Lookup = fn(&str) -> Option<&'static str>;

    /// Every catalog: its tag, source file and lookup.
    const CATALOGS: [(&str, &str, Lookup); 4] = [
        ("pt-BR", include_str!("../locales/pt-BR/mod.rs"), super::pt_br::translate),
        ("fr", include_str!("../locales/fr/mod.rs"), super::fr::translate),
        ("es", include_str!("../locales/es/mod.rs"), super::es::translate),
        ("fi", include_str!("../locales/fi/mod.rs"), super::fi::translate),
    ];

    /// Every `"source" => "translation"` pair of a catalog, read from its source file.
    fn catalog_entries(text: &str) -> Vec<(String, String)> {
        let mut lines = text.lines().map(str::trim);
        let mut entries = Vec::new();
        while let Some(line) = lines.next() {
            let Some((key, rest)) = literal(line) else { continue };
            let Some(rest) = rest.trim_start().strip_prefix("=>") else { continue };
            let rest = rest.trim();
            let value =
                if rest.starts_with('{') { lines.next().and_then(|next| literal(next).map(|(v, _)| v)) } else { literal(rest).map(|(v, _)| v) };
            if let Some(value) = value {
                entries.push((key, value));
            }
        }
        entries
    }

    fn placeholders(template: &str) -> Vec<String> {
        let mut found = Vec::new();
        let mut chars = template.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '{' && chars.peek() == Some(&'{') {
                chars.next();
            } else if c == '{' {
                let field: String = chars.by_ref().take_while(|c| *c != '}').collect();
                found.push(field);
            }
        }
        found.sort();
        found
    }

    #[test]
    fn catalog_entries_are_parsed_and_unique() {
        for (tag, text, _) in CATALOGS {
            let entries = catalog_entries(text);
            assert!(entries.len() > 1000, "{tag}: parsed only {} catalog entries", entries.len());
            let mut keys: Vec<&str> = entries.iter().map(|(key, _)| key.as_str()).collect();
            keys.sort_unstable();
            let before = keys.len();
            keys.dedup();
            assert_eq!(before, keys.len(), "{tag}: duplicate catalog keys");
        }
    }

    #[test]
    fn catalog_translations_keep_the_english_placeholders() {
        for (tag, text, translate) in CATALOGS {
            for (source, translation) in catalog_entries(text) {
                assert_eq!(placeholders(&source), placeholders(&translation), "{tag}: placeholders differ for {source:?}");
                assert_eq!(translate(&source), Some(translation.as_str()), "{tag}: lookup differs for {source:?}");
            }
        }
    }

    /// The French catalog is complete: whatever the interface shows has a French text, so a new string needs one too
    /// (its own text when it reads the same in both languages). A menu label of digits alone needs none.
    #[test]
    fn every_interface_string_is_in_french() {
        let (_, missing) = scan_source_strings(super::fr::translate);
        assert!(missing.is_empty(), "no French text for: {missing:#?}");
        let menus: Vec<&str> = include_str!("../../engine/catalog/menus.txt")
            .lines()
            .flat_map(|path| path.split(" > "))
            .map(str::trim)
            .filter(|label| label.chars().any(char::is_alphabetic) && super::fr::translate(label).is_none())
            .collect();
        assert!(menus.is_empty(), "no French text for the menu labels: {menus:#?}");
    }

    /// The French words of the shared craft-ui components are read without a problem, and used.
    #[test]
    fn the_framework_speaks_french() {
        let host = crate::framework::host(Language::French);
        assert_eq!(host.language_code(), "fr");
        let words = host.words();
        assert_eq!(words.get(craft_i18n::Word::plain("All Commands")), "Toutes les commandes");
        let problems = host.i18n().map(craft_i18n::I18n::check_all).unwrap_or_default();
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(crate::framework::host(Language::English).language_code(), "en");
    }

    /// The Strip Silence dialog's action button and the Channel Strip plug-in's short name are
    /// different strings ("remove" vs a channel strip): the button keeps the dialog's own key,
    /// so a translation gives each its word (#1610).
    #[test]
    fn strip_button_translates_as_its_own_key() {
        let pt = Language::PortugueseBrazil;
        assert_eq!(pt.text("Strip Silence"), "Remover silêncio", "the dialog's action button");
        assert_eq!(pt.text("Strip"), "Canal", "the Channel Strip plug-in's short name keeps its own key");
    }

    /// Scans this crate for every string passed to `text` / `localized_format!`. Returns how many it
    /// found and those `catalog` has no entry for.
    fn scan_source_strings(catalog: fn(&str) -> Option<&'static str>) -> (usize, Vec<String>) {
        fn visit(dir: &std::path::Path, found: &mut usize, missing: &mut Vec<String>, catalog: fn(&str) -> Option<&'static str>) {
            let Ok(read) = std::fs::read_dir(dir) else { return };
            for entry in read.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    visit(&path, found, missing, catalog);
                } else if path.extension().is_some_and(|e| e == "rs") && !path.ends_with("localization.rs") {
                    let Ok(text) = std::fs::read_to_string(&path) else { continue };
                    // Files that import `text` call it by its name alone.
                    let imported = text.lines().any(|l| l.starts_with("use crate::localization::") && l.contains("text"));
                    let bare: &[&str] = if imported { &[" text(\"", "(text(\""] } else { &[] };
                    for marker in ["localization::text(\"", "localized_format!(\""].iter().chain(bare) {
                        for (at, _) in text.match_indices(marker) {
                            let start = at + marker.len() - 1;
                            if let Some((source, _)) = literal(&text[start..]) {
                                *found += 1;
                                if catalog(&source).is_none() {
                                    missing.push(format!("{}: {source:?}", path.display()));
                                }
                            }
                        }
                    }
                }
            }
        }
        let (mut found, mut missing) = (0, Vec::new());
        visit(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut found, &mut missing, catalog);
        (found, missing)
    }

    /// AGENTS.md rule 16: a feature PR adds English only, translations are added in
    /// storytold/craft-i18n, and a string without one shows in English. So a source string that a
    /// catalog lacks is reported here, not a failure.
    #[test]
    fn source_strings_without_a_translation_are_reported() {
        for (locale, lookup) in [("pt-BR", super::pt_br::translate as Lookup), ("zh-Hans", super::zh_hans::translate), ("fi", super::fi::translate)] {
            let (found, missing) = scan_source_strings(lookup);
            assert!(missing.len() < found, "{locale}: the scan found {found} strings and the catalog lacks {}", missing.len());
            if !missing.is_empty() {
                eprintln!("{locale}: {} of {found} strings have no entry and show in English:\n{}", missing.len(), missing.join("\n"));
            }
        }
    }

    #[test]
    fn finnish_is_selectable_and_translates_errors_with_their_values() {
        assert_eq!(Language::parse(" FI "), Some(Language::Finnish));
        assert_ne!(Language::Finnish.text("Appearance"), "Appearance");
        assert_eq!(Language::Finnish.text("A source string with no catalog entry"), "A source string with no catalog entry");
        let _scope = enter(Language::Finnish);
        assert_ne!(error_text("no track"), "no track");
        let wrapped = error_text("bad parameters for `track.new`: `name` required");
        assert!(wrapped.contains("`track.new`") && wrapped.contains("`name`"), "{wrapped}");
        assert!(!wrapped.contains("bad parameters") && !wrapped.contains("required"), "{wrapped}");
        let ratio = error_text("stretch ratio 12.500 is outside 0.1..10");
        assert!(ratio.contains("12,500"), "{ratio}");
        // One clip and several clips both read as Finnish, with no English plural ending.
        for n in [1, 3] {
            let s = if n == 1 { "" } else { "s" };
            let used = error_text(&format!("`a.wav` is used by {n} clip{s} on the timeline; pass `with_clips: true` to remove them too"));
            assert!(used.contains(&format!("{n} aikajanan klipissä;")), "{used}");
        }
        // A value that is just "s" (a track named `s`, say) stays as it is.
        assert!(error_text("bad parameters for `track.rename`: s").contains(": s"));
    }
}
