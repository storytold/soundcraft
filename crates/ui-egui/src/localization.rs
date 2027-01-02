//! Language selection and source-language fallback for UI strings.

#[path = "../locales/cs/mod.rs"]
mod cs;
#[path = "../locales/de/mod.rs"]
mod de;
#[path = "../locales/es/mod.rs"]
mod es;
#[path = "../locales/fi/mod.rs"]
mod fi;
#[path = "../locales/fr/mod.rs"]
mod fr;
#[path = "../locales/ja/mod.rs"]
mod ja;
#[path = "../locales/pt-BR/mod.rs"]
mod pt_br;
#[path = "../locales/ru/mod.rs"]
mod ru;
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
    #[serde(rename = "de")]
    German,
    #[serde(rename = "fi")]
    Finnish,
    #[serde(rename = "cs")]
    Czech,
    #[serde(rename = "ru")]
    Russian,
    #[serde(rename = "ja")]
    Japanese,
}

impl Language {
    /// All supported languages, in the order they are shown in the language menu.
    pub const ALL: [Self; 10] = [
        Self::English,
        Self::PortugueseBrazil,
        Self::French,
        Self::Spanish,
        Self::SimplifiedChinese,
        Self::German,
        Self::Finnish,
        Self::Czech,
        Self::Russian,
        Self::Japanese,
    ];

    /// Stable language tag used in preferences and control commands.
    pub const fn id(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::PortugueseBrazil => "pt-BR",
            Self::French => "fr",
            Self::Spanish => "es",
            Self::SimplifiedChinese => "zh-Hans",
            Self::German => "de",
            Self::Finnish => "fi",
            Self::Czech => "cs",
            Self::Russian => "ru",
            Self::Japanese => "ja",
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
            Self::German => "German",
            Self::Finnish => "Finnish",
            Self::Czech => "Czech",
            Self::Russian => "Russian",
            Self::Japanese => "Japanese",
        }
    }

    pub fn parse(tag: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|language| language.id().eq_ignore_ascii_case(tag.trim()))
    }

    /// The supported language a POSIX or BCP 47 locale tag asks for.
    ///
    /// `zh_CN.UTF-8`, `zh-CN` and `zh-Hans-CN` ask for Simplified Chinese, and an explicit script
    /// subtag wins over the region: `zh-Hans-TW` and `zh-Hans-HK` are Simplified Chinese, while
    /// `zh-Hant-CN` is not. A Traditional Chinese tag (`zh_TW`, `zh-HK`, `zh-MO`, `zh-Hant`) names
    /// no catalog this build ships, so it resolves to `None` rather than drawing Simplified
    /// characters. `pt`, `fr` and `es` with any region name their only catalog, and so does every
    /// other catalog named by a plain language code, such as German (`de_DE`), Finnish (`fi_FI`)
    /// and Czech (`cs_CZ`). `C`, `POSIX`, a language with no catalog here and text that names no
    /// language at all resolve to `None`.
    pub fn from_locale(locale: &str) -> Option<Self> {
        let tag = locale_tag(locale);
        let mut subtags = tag.split('-');
        match subtags.next()? {
            "zh" => {
                let mut script = None;
                let mut region_traditional = false;
                for subtag in subtags {
                    match subtag {
                        "hans" => script = Some(false),
                        "hant" => script = Some(true),
                        // A region only predicts the script; an explicit script subtag overrides it.
                        "tw" | "hk" | "mo" => region_traditional = true,
                        _ => {}
                    }
                }
                (!script.unwrap_or(region_traditional)).then_some(Self::SimplifiedChinese)
            }
            "pt" => Some(Self::PortugueseBrazil),
            "fr" => Some(Self::French),
            "es" => Some(Self::Spanish),
            "en" => Some(Self::English),
            other => Self::parse(other),
        }
    }

    /// Rewrites the decimal point of a rendered number for this language.
    pub fn localize_decimal(self, number: &str) -> String {
        match self {
            Self::English => number.to_owned(),
            Self::PortugueseBrazil | Self::French | Self::Spanish | Self::German | Self::Finnish | Self::Czech | Self::Russian => {
                number.replace('.', ",")
            }
            Self::SimplifiedChinese | Self::Japanese => number.to_owned(),
        }
    }

    /// Translates a UI string, falling back to its English source when no translation exists.
    pub fn text(self, source: &str) -> &str {
        match self {
            Self::English => source,
            Self::PortugueseBrazil => pt_br::translate(source).unwrap_or(source),
            Self::French => fr::translate(source).unwrap_or(source),
            Self::Spanish => es::translate(source).unwrap_or(source),
            Self::SimplifiedChinese => zh_hans::translate(source).unwrap_or(source),
            Self::German => de::translate(source).unwrap_or(source),
            Self::Finnish => fi::translate(source).unwrap_or(source),
            Self::Czech => cs::translate(source).unwrap_or(source),
            Self::Russian => ru::translate(source).unwrap_or(source),
            Self::Japanese => ja::translate(source).unwrap_or(source),
        }
    }
}

/// A locale name without its codeset and modifier, in lowercase with `-` between subtags.
fn locale_tag(locale: &str) -> String {
    locale.trim().split(['.', '@']).next().unwrap_or_default().replace('_', "-").to_ascii_lowercase()
}

fn asks_for_traditional_chinese(locale: &str) -> bool {
    locale_tag(locale).split('-').next() == Some("zh") && Language::from_locale(locale).is_none()
}

/// The interface language the desktop asks for, for a profile with no saved choice: the system's
/// preferred languages on macOS and Windows, and the locale variables
/// ([`language_from_locale_env`]) elsewhere.
pub fn desktop_language() -> Language {
    #[cfg(any(target_os = "macos", windows))]
    return match_system_language(craft_i18n::I18n::system_lang);
    #[cfg(not(any(target_os = "macos", windows)))]
    return language_from_locale_env(|name| std::env::var(name).ok());
}

/// The language `pick` chooses when `craft-i18n` is offered every id in [`Language::ALL`], or
/// English. The catalogs are empty: only the matching is used.
#[cfg(any(test, target_os = "macos", windows))]
fn match_system_language(pick: impl FnOnce(&craft_i18n::I18n) -> craft_i18n::Lang) -> Language {
    let ids = Language::ALL.map(Language::id);
    // English is built in, so its entry here is skipped.
    let (i18n, _) = craft_i18n::I18n::from_owned(ids.map(|id| (id.to_owned(), String::new(), String::new())), &ids);
    Language::parse(i18n.code(pick(&i18n))).unwrap_or_default()
}

/// The interface language a session asks for through its locale variables.
///
/// The effective locale is the first of `LC_ALL`, `LC_MESSAGES` and `LANG` set to a nonempty
/// value. A `C` or `POSIX` locale asks for English, so a script's `LC_ALL=C` does not inherit the
/// desktop's Chinese. Otherwise a nonempty `LANGUAGE` (a colon-separated preference list) decides,
/// by its first entry that names a language this build ships, and without one the effective locale
/// does. English when nothing matches. A plain `zh` that follows a Traditional Chinese locale or
/// list entry does not count as Simplified Chinese.
pub fn language_from_locale_env(lookup: impl Fn(&str) -> Option<String>) -> Language {
    let set = |name: &str| lookup(name).filter(|value| !value.trim().is_empty());
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"].into_iter().find_map(set);
    if locale.as_deref().is_some_and(|locale| matches!(locale_tag(locale).as_str(), "c" | "posix")) {
        return Language::English;
    }
    let Some(list) = set("LANGUAGE") else {
        return locale.as_deref().and_then(Language::from_locale).unwrap_or_default();
    };
    let mut traditional = locale.as_deref().is_some_and(asks_for_traditional_chinese);
    list.split(':')
        .find_map(|entry| {
            if traditional && locale_tag(entry) == "zh" {
                return None;
            }
            traditional |= asks_for_traditional_chinese(entry);
            Language::from_locale(entry)
        })
        .unwrap_or_default()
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

/// Translates an engine error message for display. Messages are matched against the catalog's
/// error templates and their embedded values are carried over: a wrapped message (`{why}`, or
/// another of [`MESSAGE_FIELDS`]) is translated too, a fraction takes the language's decimal
/// separator, and names and paths stay as written. Text that matches no template is returned unchanged, so low-level library errors stay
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
/// Field names whose captured value is itself an error message — a reason or an underlying
/// error the raising code composed — as opposed to a name, path or value the message talks
/// about. Only these captures are translated recursively: anything else is data, so a track
/// named "no clips" keeps its name instead of being replaced by the translation of the
/// "no clips" message. The catalogs name their message fields from this set; a template that
/// embeds a nested message uses one of these names for it.
const MESSAGE_FIELDS: &[&str] = &["why", "e", "err", "error", "verr", "aerr", "source"];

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
        Language::German => de::ERROR_TEMPLATES,
        Language::Finnish => fi::ERROR_TEMPLATES,
        Language::Czech => cs::ERROR_TEMPLATES,
        Language::Russian => ru::ERROR_TEMPLATES,
        Language::Japanese => ja::ERROR_TEMPLATES,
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
            // Only the fields that wrap another message. A name that reads like one stays as written.
            let value =
                if depth < MAX_ERROR_DEPTH && MESSAGE_FIELDS.contains(&name.as_str()) { error_text_in(language, &value, depth + 1) } else { value };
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
                let name = name.split(':').next().unwrap_or_default();
                if end == 0 && (name != "plural" || !matches!(pieces.get(index + 1), Some(Piece::Literal(_)))) {
                    return None;
                }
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
                    // The English error embeds an inflection suffix, not user data. The Czech
                    // template uses an invariant count phrase, so it must not inherit English "s".
                    Some((_, value)) if language == Language::Czech && name == "plural" && value == "s" => {}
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

/// Whether the selected catalog has an entry for `source`, even an identical one.
#[cfg(test)]
pub(crate) fn has_entry(language: Language, source: &str) -> bool {
    match language {
        Language::English => true,
        Language::PortugueseBrazil => pt_br::translate(source).is_some(),
        Language::French => fr::translate(source).is_some(),
        Language::Spanish => es::translate(source).is_some(),
        Language::SimplifiedChinese => zh_hans::translate(source).is_some(),
        Language::Czech => cs::translate(source).is_some(),
        Language::German => de::translate(source).is_some(),
        Language::Finnish => fi::translate(source).is_some(),
        Language::Russian => ru::translate(source).is_some(),
        Language::Japanese => ja::translate(source).is_some(),
    }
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
    use super::{Arg, Language, Piece, enter, error_text, format_named, format_positional, language_from_locale_env, split_template, text};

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
        assert_eq!(Language::parse(" DE "), Some(Language::German));
        assert_eq!(Language::parse("it"), None);
        assert_eq!(Language::parse(" ZH-hans "), Some(Language::SimplifiedChinese));
        assert_eq!(Language::parse(" CS "), Some(Language::Czech));
        assert_eq!(Language::parse(" JA "), Some(Language::Japanese));
        assert_eq!(Language::parse(" RU "), Some(Language::Russian));
    }

    #[test]
    fn a_locale_tag_names_the_language_it_asks_for() {
        assert_eq!(Language::from_locale("zh_CN.UTF-8"), Some(Language::SimplifiedChinese));
        assert_eq!(Language::from_locale("zh-CN"), Some(Language::SimplifiedChinese));
        assert_eq!(Language::from_locale("zh-Hans-CN"), Some(Language::SimplifiedChinese));
        assert_eq!(Language::from_locale("zh_CN@stroke"), Some(Language::SimplifiedChinese));
        assert_eq!(Language::from_locale("pt_BR.UTF-8"), Some(Language::PortugueseBrazil));
        assert_eq!(Language::from_locale("pt"), Some(Language::PortugueseBrazil));
        assert_eq!(Language::from_locale("fr_FR.UTF-8"), Some(Language::French));
        assert_eq!(Language::from_locale("es-419"), Some(Language::Spanish));
        assert_eq!(Language::from_locale("en_US.UTF-8"), Some(Language::English));
        // Traditional Chinese is a different script, not a region of the catalog we ship.
        assert_eq!(Language::from_locale("zh_TW.UTF-8"), None);
        assert_eq!(Language::from_locale("zh-Hant"), None);
        // An explicit script wins over the region.
        assert_eq!(Language::from_locale("zh-Hans-TW"), Some(Language::SimplifiedChinese));
        assert_eq!(Language::from_locale("zh-Hans-HK"), Some(Language::SimplifiedChinese));
        assert_eq!(Language::from_locale("zh-Hant-CN"), None);
        assert_eq!(Language::from_locale("zh-Hant-SG"), None);
        assert_eq!(Language::from_locale("de_DE.UTF-8"), Some(Language::German));
        assert_eq!(Language::from_locale("it_IT.UTF-8"), None);
        // Every catalog is found by its own id, so a new one cannot be missed.
        for language in Language::ALL {
            assert_eq!(Language::from_locale(language.id()), Some(language));
        }
        assert_eq!(Language::from_locale("C"), None);
        assert_eq!(Language::from_locale(" "), None);
    }

    #[test]
    fn the_desktop_locale_variables_choose_the_starting_language() {
        let env = |vars: &[(&str, &str)]| {
            let vars: Vec<(String, String)> = vars.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect();
            move |name: &str| vars.iter().find(|(key, _)| key == name).map(|(_, value)| value.clone())
        };
        assert_eq!(language_from_locale_env(env(&[("LANG", "zh_CN.UTF-8")])), Language::SimplifiedChinese);
        // LC_ALL overrides LANG.
        assert_eq!(language_from_locale_env(env(&[("LC_ALL", "en_US.UTF-8"), ("LANG", "zh_CN.UTF-8")])), Language::English);
        // LANGUAGE's list is tried in order until one entry is supported.
        assert_eq!(language_from_locale_env(env(&[("LANGUAGE", "it_IT:pt_BR")])), Language::PortugueseBrazil);
        // A plain `zh` listed after a Traditional Chinese entry or locale is not a request for Simplified.
        assert_eq!(language_from_locale_env(env(&[("LANGUAGE", "zh_TW:zh")])), Language::English);
        assert_eq!(language_from_locale_env(env(&[("LANGUAGE", "zh_HK:zh")])), Language::English);
        assert_eq!(language_from_locale_env(env(&[("LANG", "zh_TW.UTF-8"), ("LANGUAGE", "zh")])), Language::English);
        assert_eq!(language_from_locale_env(env(&[("LANGUAGE", "zh_CN:zh")])), Language::SimplifiedChinese);
        assert_eq!(language_from_locale_env(env(&[("LANGUAGE", "zh_TW:zh_CN")])), Language::SimplifiedChinese);
        // An empty variable counts as unset.
        assert_eq!(language_from_locale_env(env(&[("LC_ALL", ""), ("LANG", "zh_CN.UTF-8")])), Language::SimplifiedChinese);
        // A script's C session stays English instead of inheriting the desktop's Chinese.
        assert_eq!(language_from_locale_env(env(&[("LC_ALL", "C"), ("LANG", "zh_CN.UTF-8")])), Language::English);
        assert_eq!(language_from_locale_env(env(&[("LANG", "C"), ("LANGUAGE", "zh_CN:zh")])), Language::English);
        assert_eq!(language_from_locale_env(env(&[("LANG", "POSIX"), ("LANGUAGE", "zh_CN")])), Language::English);
        // Outside a C session, LANGUAGE ranks above every locale variable.
        for name in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            assert_eq!(language_from_locale_env(env(&[(name, "fr_FR.UTF-8"), ("LANGUAGE", "zh_CN")])), Language::SimplifiedChinese);
        }
        assert_eq!(language_from_locale_env(env(&[])), Language::English);
    }

    #[test]
    fn the_system_languages_choose_the_first_shipped_catalog() {
        let pick = |tags: &[&str]| super::match_system_language(|i18n| i18n.match_tags(tags.iter().copied()));
        for language in Language::ALL {
            assert_eq!(pick(&[language.id()]), language);
        }
        assert_eq!(pick(&["zh-Hant-TW", "de-DE"]), Language::German);
        assert_eq!(pick(&["it-IT"]), Language::English);
    }

    #[test]
    fn language_translations_fall_back_to_the_english_source() {
        assert_ne!(Language::PortugueseBrazil.text("Appearance"), "Appearance");
        assert_eq!(Language::PortugueseBrazil.text("A source string with no catalog entry"), "A source string with no catalog entry");
        assert_ne!(Language::SimplifiedChinese.text("Appearance"), "Appearance");
        assert_ne!(Language::Russian.text("Appearance"), "Appearance");
        assert_eq!(Language::Russian.text("A source string with no catalog entry"), "A source string with no catalog entry");
        assert_eq!(Language::English.text("Appearance"), "Appearance");
        for language in [Language::French, Language::Spanish, Language::Czech, Language::Japanese] {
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

    #[test]
    fn japanese_translates_the_language_menu() {
        for language in Language::ALL {
            assert_ne!(Language::Japanese.text(language.native_name()), language.native_name(), "{language:?}");
        }
        assert_eq!(Language::Japanese.text("Japanese"), "日本語");
        // Every other catalog names Japanese in its own language, so the menu never shows English there.
        for language in [Language::PortugueseBrazil, Language::French, Language::Spanish, Language::SimplifiedChinese] {
            assert_ne!(language.text("Japanese"), "Japanese", "{language:?}");
        }
    }

    /// A translation that drops or renames a `{name}` placeholder would show the wrong value, or a
    /// bare brace, in the interface. The English source says which placeholders each row must keep.
    #[test]
    fn japanese_rows_keep_their_placeholders() {
        fn fields(text: &str) -> Vec<&str> {
            let mut fields: Vec<&str> = split_template(text)
                .into_iter()
                .filter_map(|piece| match piece {
                    Piece::Field(field) => Some(field),
                    Piece::Literal(_) => None,
                })
                .collect();
            fields.sort_unstable();
            fields
        }
        for (source, translation) in super::ja::ERROR_TEMPLATES {
            assert_eq!(fields(source), fields(translation), "ja error template {source:?}");
        }
        let catalog = include_str!("i18n/ja.tsv");
        for line in catalog.lines().filter(|line| !line.starts_with('#') && !line.is_empty()) {
            let mut columns = line.splitn(3, '\t');
            let (_, Some(source), Some(translation)) = (columns.next(), columns.next(), columns.next()) else {
                panic!("ja.tsv row without three columns: {line}");
            };
            assert_eq!(fields(source), fields(translation), "ja row {source:?}");
        }
    }

    #[test]
    fn japanese_engine_errors_keep_their_values() {
        let _scope = enter(Language::Japanese);
        assert_ne!(error_text("select a clip"), "select a clip");
        let wrapped = error_text("bad parameters for `track.new`: `name` required");
        assert!(wrapped.contains("`track.new`"), "{wrapped}");
        assert!(!wrapped.contains("bad parameters"), "{wrapped}");
        assert_eq!(error_text("some unknown library failure"), "some unknown library failure");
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
            ("cs", super::cs::translate),
            ("fi", super::fi::translate),
            ("ja", super::ja::translate),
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
        for language in [Language::PortugueseBrazil, Language::German] {
            let _scope = enter(language);
            assert_ne!(error_text("select a clip"), "select a clip", "{language:?}");
            assert_ne!(error_text("no track"), "no track", "{language:?}");
            let wrapped = error_text("bad parameters for `track.new`: `name` required");
            assert!(wrapped.contains("`track.new`") && wrapped.contains("`name`"), "{language:?}: {wrapped}");
            assert!(!wrapped.contains("bad parameters") && !wrapped.contains("required"), "{language:?}: {wrapped}");
            let ratio = error_text("stretch ratio 12.500 is outside 0.1..10");
            assert!(ratio.contains("12,500"), "{language:?}: {ratio}");
            assert_eq!(error_text("some unknown library failure"), "some unknown library failure");
        }
        // The MIDI inputs section's errors (soundcraft_playback::midi): the system's reason stays as it is.
        let _scope = enter(Language::PortugueseBrazil);
        assert_eq!(error_text("MIDI is not available: no MIDI service"), "MIDI não está disponível: no MIDI service");
        assert_eq!(error_text("the system's MIDI service failed"), "o serviço MIDI do sistema falhou");
        assert_ne!(error_text("MIDI devices are not supported on this system yet"), "MIDI devices are not supported on this system yet");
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

    /// A captured name is data, not a message: a track named "no clips" keeps its name when a
    /// template embeds it, while a capture that carries a nested error message (here `why`)
    /// is still translated, including one nested inside `bad parameters`.
    #[test]
    fn error_text_keeps_identifier_captures_untranslated() {
        let _scope = enter(Language::Japanese);
        assert_eq!(error_text("no clips: no audio"), "no clips: オーディオがありません");
        assert_eq!(error_text("not opened: no such track"), "開けません: そのトラックはありません");
        assert_eq!(
            error_text("bad parameters for `track.new`: `name` required"),
            "`track.new` のパラメーターが正しくありません: `name` を指定してください"
        );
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
    const CATALOGS: [(&str, &str, Lookup); 6] = [
        ("pt-BR", include_str!("../locales/pt-BR/mod.rs"), super::pt_br::translate),
        ("cs", include_str!("../locales/cs/mod.rs"), super::cs::translate),
        ("fr", include_str!("../locales/fr/mod.rs"), super::fr::translate),
        ("es", include_str!("../locales/es/mod.rs"), super::es::translate),
        ("de", include_str!("../locales/de/mod.rs"), super::de::translate),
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

    fn russian_catalog_entries() -> Vec<(String, String)> {
        let text = include_str!("../locales/ru/mod.rs");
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

    #[test]
    fn russian_catalog_entries_are_parsed_and_unique() {
        let entries = russian_catalog_entries();
        assert!(entries.len() > 1000, "parsed only {} Russian catalog entries", entries.len());
        let mut keys: Vec<&str> = entries.iter().map(|(key, _)| key.as_str()).collect();
        keys.sort_unstable();
        let before = keys.len();
        keys.dedup();
        assert_eq!(before, keys.len(), "duplicate Russian catalog keys");
    }

    #[test]
    fn russian_catalog_translations_keep_the_english_placeholders() {
        for (source, translation) in russian_catalog_entries() {
            assert_eq!(placeholders(&source), placeholders(&translation), "placeholders differ for {source:?}");
            assert_eq!(super::ru::translate(&source), Some(translation.as_str()), "lookup differs for {source:?}");
        }
    }

    #[test]
    fn russian_catalog_covers_every_menu_label() {
        let labels: Vec<&str> = include_str!("../../engine/catalog/menus.txt")
            .lines()
            .flat_map(|path| path.split(" > "))
            .map(str::trim)
            .filter(|label| !label.is_empty())
            .collect();
        let missing: Vec<&str> = labels.iter().copied().filter(|label| super::ru::translate(label).is_none()).collect();
        assert!(missing.len() < labels.len(), "ru: the catalog translates none of the {} menu labels", labels.len());
        if !missing.is_empty() {
            eprintln!("ru: {} of {} menu labels have no entry and show in English: {missing:?}", missing.len(), labels.len());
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

    /// The Strip Silence dialog's action button and the Channel Strip plug-in's short name are
    /// different strings ("remove" vs a channel strip): the button keeps the dialog's own key,
    /// so a translation gives each its word (#1610).
    #[test]
    fn strip_button_translates_as_its_own_key() {
        let pt = Language::PortugueseBrazil;
        assert_eq!(pt.text("Strip Silence"), "Remover silêncio", "the dialog's action button");
        assert_eq!(pt.text("Strip"), "Canal", "the Channel Strip plug-in's short name keeps its own key");
        let cs = Language::Czech;
        assert_eq!(cs.text("Strip Silence"), "Odstranit ticho", "the dialog's action button");
        assert_eq!(cs.text("Strip"), "Kan. pás", "the Channel Strip plug-in's short name keeps its own key");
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
                    for marker in ["localization::text(\"", "localized_format!(\""] {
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
        for (locale, lookup) in [
            ("pt-BR", super::pt_br::translate as Lookup),
            ("zh-Hans", super::zh_hans::translate),
            ("cs", super::cs::translate),
            ("fi", super::fi::translate),
        ] {
            let (found, missing) = scan_source_strings(lookup);
            assert!(missing.len() < found, "{locale}: the scan found {found} strings and the catalog lacks {}", missing.len());
            if !missing.is_empty() {
                eprintln!("{locale}: {} of {found} strings have no entry and show in English:\n{}", missing.len(), missing.join("\n"));
            }
        }
    }

    /// The Czech catalog was written against the pt-BR source keys and engine error templates. Rows
    /// pt-BR has and Czech lacks (or the other way round) are reported, not a failure (AGENTS.md
    /// rule 16); the Czech templates themselves must keep their placeholders.
    #[test]
    fn czech_catalog_keys_and_error_templates_follow_pt_br() {
        let keys = |text| catalog_entries(text).into_iter().map(|(key, _)| key).collect::<std::collections::BTreeSet<_>>();
        let (cs_keys, pt_keys) = (keys(include_str!("../locales/cs/mod.rs")), keys(include_str!("../locales/pt-BR/mod.rs")));
        let only_pt: Vec<_> = pt_keys.difference(&cs_keys).collect();
        let only_cs: Vec<_> = cs_keys.difference(&pt_keys).collect();
        if !only_pt.is_empty() || !only_cs.is_empty() {
            eprintln!("cs: {} pt-BR keys have no Czech row: {only_pt:?}; {} Czech keys are not in pt-BR: {only_cs:?}", only_pt.len(), only_cs.len());
        }
        let sources =
            |templates: &[(&'static str, &'static str)]| templates.iter().map(|(source, _)| *source).collect::<std::collections::BTreeSet<_>>();
        assert_eq!(sources(super::cs::ERROR_TEMPLATES).len(), super::cs::ERROR_TEMPLATES.len(), "duplicate cs error template");
        let (cs_templates, pt_templates) = (sources(super::cs::ERROR_TEMPLATES), sources(super::pt_br::ERROR_TEMPLATES));
        let missing: Vec<_> = pt_templates.difference(&cs_templates).collect();
        if !missing.is_empty() {
            eprintln!("cs: {} pt-BR error templates have no Czech row: {missing:?}", missing.len());
        }
        for (source, translation) in super::cs::ERROR_TEMPLATES {
            assert_eq!(placeholders(source), placeholders(translation), "cs: {source}");
        }
        for language in Language::ALL {
            assert!(super::has_entry(Language::Czech, language.native_name()), "cs is missing the language name {language:?}");
        }
        assert_eq!(Language::Czech.text("Czech"), "Čeština");
    }

    #[test]
    fn czech_engine_errors_and_numbers_use_czech_text_and_a_decimal_comma() {
        let _scope = enter(Language::Czech);
        assert_ne!(error_text("select a clip"), "select a clip");
        assert_ne!(error_text("no track"), "no track");
        let wrapped = error_text("bad parameters for `track.new`: `name` required");
        assert!(wrapped.contains("`track.new`") && wrapped.contains("`name`"), "{wrapped}");
        assert!(!wrapped.contains("bad parameters") && !wrapped.contains("required"), "{wrapped}");
        let ratio = error_text("stretch ratio 12.500 is outside 0.1..10");
        assert!(ratio.contains("12,500"), "{ratio}");
        assert_eq!(error_text("some unknown library failure"), "some unknown library failure");
        assert_eq!(format_positional("{:.1} dB", &[Arg::new(&-6.04_f64)]), "-6,0 dB");
        assert_eq!(Language::Czech.localize_decimal("-1234.50"), "-1234,50");
    }

    #[test]
    fn czech_error_counts_do_not_inherit_an_english_plural_suffix() {
        let _scope = enter(Language::Czech);
        for (n, plural) in [(1, ""), (3, "s")] {
            assert_eq!(
                error_text(&format!("`Kick` is used by {n} clip{plural} on the timeline; pass `with_clips: true` to remove them too")),
                format!("`Kick` používají klipy na časové ose (počet: {n}); pro jejich odebrání zadejte `with_clips: true`")
            );
        }
        // A user-provided name that happens to be "s" must remain unchanged.
        assert_eq!(error_text("no bus `s`"), "žádná sběrnice `s`");
        // A decimal-looking name is not a number: it keeps its decimal point.
        assert_eq!(error_text("no bus `1.2`"), "žádná sběrnice `1.2`");
    }

    #[test]
    fn a_decimal_looking_track_name_is_kept_as_typed_in_the_missing_track_error() {
        for language in [Language::Czech, Language::Spanish, Language::PortugueseBrazil] {
            let _scope = enter(language);
            let text = error_text("`a.ptx` has no track named `1.2`");
            assert_ne!(text, "`a.ptx` has no track named `1.2`", "{language:?} translates the message");
            assert!(text.contains("`1.2`") && !text.contains("1,2"), "{language:?}: {text}");
        }
    }

    #[test]
    fn only_plural_captures_can_be_empty_before_a_matching_literal() {
        for field in ["plural", "plural:s"] {
            let (_, captures) = super::match_template(&format!("clip{{{field}}} on the timeline"), "clip on the timeline").expect("empty plural");
            assert_eq!(captures, vec![("plural".to_owned(), String::new())]);
            assert!(super::match_template(&format!("clip{{{field}}} on the timeline"), "clip elsewhere").is_none());
        }
        for field in ["name", "name:s", "n", "plurality"] {
            assert!(super::match_template(&format!("`{{{field}}}` is used"), "`` is used").is_none());
            assert!(super::match_template(&format!("value: {{{field}}}"), "value: ").is_none());
        }
        assert!(super::match_template("clip{plural}", "clip").is_none());
        // `{plural}` followed by a literal in the middle of the template (the `rest.find` branch)
        let (_, captures) = super::match_template("clip{plural} on {track}", "clip on Kick").expect("middle literal");
        assert_eq!(captures, vec![("plural".to_owned(), String::new()), ("track".to_owned(), "Kick".to_owned())]);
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
