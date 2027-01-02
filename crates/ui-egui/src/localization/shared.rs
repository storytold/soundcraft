//! The shared craft-i18n catalogs (storytold/craft-i18n), embedded when the build sets
//! `CRAFT_I18N_DIR`. They answer for strings SoundCraft's own catalogs lack; a build without them
//! has SoundCraft's own catalogs only.

use std::sync::LazyLock;

use craft_i18n::I18n;

include!(concat!(env!("OUT_DIR"), "/craft_i18n.rs"));

pub(super) static CATALOGS: LazyLock<I18n> = LazyLock::new(|| {
    let (catalogs, problems) = I18n::new(CRAFT_I18N, CRAFT_I18N_OFFERED);
    for problem in problems {
        log::warn!("craft-i18n: {problem}");
    }
    catalogs
});

#[cfg(test)]
mod tests {
    use super::*;
    use crate::localization::{Language, error_text_in};

    static TABLE: &craft_i18n::Embedded = &[
        (
            "pt-br",
            "\tVellum common\tDo comum\n",
            "\tAppearance\tOutra\n\tVellum app\tDo app\n\
             @msg\tselect a clip\tOUTRA\n\
             @msg\tVellum {name} broke; {why}\tVellum {name} quebrou; {why}\n\
             @msg\tVellum at {ratio} times\tVellum a {ratio} vezes\n",
        ),
        ("zh-hans", "", "\tVellum app\t仅共享\n"),
    ];

    fn table() -> I18n {
        let (catalogs, problems) = I18n::new(TABLE, &["pt-br", "zh-hans"]);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(catalogs.check_all(), Vec::<String>::new());
        catalogs
    }

    #[test]
    fn the_own_catalog_answers_first_then_the_shared_one_then_english() {
        let shared = table();
        let pt = Language::PortugueseBrazil;
        assert_eq!(pt.text_in(&shared, "Appearance"), pt.local("Appearance").unwrap_or_default());
        assert_eq!(pt.text_in(&shared, "Vellum app"), "Do app");
        assert_eq!(pt.text_in(&shared, "Vellum common"), "Do comum");
        assert_eq!(Language::SimplifiedChinese.text_in(&shared, "Vellum app"), "仅共享");
        assert_eq!(pt.text_in(&shared, "Vellum nowhere"), "Vellum nowhere");
        assert_eq!(Language::German.text_in(&shared, "Vellum app"), "Vellum app");
        assert_eq!(Language::English.text_in(&shared, "Vellum app"), "Vellum app");
    }

    #[test]
    fn engine_errors_take_the_own_template_first_then_the_shared_message() {
        let shared = table();
        let pt = Language::PortugueseBrazil;
        let say = |message: &str| error_text_in(&shared, pt, message, 0);
        let own = say("select a clip");
        assert!(own != "OUTRA" && own != "select a clip", "{own}");
        // A name stays as written, even one that reads like a message; `why` is translated.
        let wrapped = say("Vellum select a clip broke; select a clip");
        assert_eq!(wrapped, format!("Vellum select a clip quebrou; {own}"));
        assert_eq!(say("Vellum at 1.5 times"), "Vellum a 1,5 vezes");
        // The own wrapper template reaches a shared message inside it.
        assert!(say("unsupported: Vellum at 2.5 times").ends_with("Vellum a 2,5 vezes"));
        assert_eq!(say("Vellum nowhere"), "Vellum nowhere");
        assert_eq!(error_text_in(&shared, Language::German, "Vellum at 1.5 times", 0), "Vellum at 1.5 times");
    }

    /// With a checkout embedded: its rows reach [`Language::text`], and the parser takes them all.
    #[test]
    fn embedded_rows_are_reachable_and_none_is_rejected() {
        assert_eq!(CATALOGS.check_all(), Vec::<String>::new());
        if CRAFT_I18N.is_empty() {
            eprintln!("built without CRAFT_I18N_DIR: no embedded craft-i18n rows to check");
            return;
        }
        let pt = Language::PortugueseBrazil;
        let shared_only = CRAFT_I18N
            .iter()
            .filter(|(code, ..)| *code == "pt-br")
            .flat_map(|(_, common, app)| common.lines().chain(app.lines()))
            .filter_map(|line| line.strip_prefix('\t')?.split_once('\t'))
            .filter(|(english, translation)| english != translation && !english.contains('\\') && pt.local(english).is_none())
            .filter(|(english, _)| pt.text(english) != *english)
            .count();
        assert!(shared_only > 0, "no embedded pt-br row reaches the interface");
    }
}
