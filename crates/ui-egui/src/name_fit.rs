//! Shortens a track name to fit a name plate, word by word, keeping a trailing number whole.
//!
//! Pure layout: the shortened name is only drawn, never stored. Letters are counted as grapheme
//! clusters, so Thai, Han and accented names (also when an accent is a separate mark) shorten
//! between whole letters.

use unicode_segmentation::UnicodeSegmentation;

/// The name as it fits in `max_width`, given `measure` for the drawn width of a string.
///
/// A name that fits comes back unchanged. Otherwise every word keeps its first N letters, the same
/// N for all and as many as still fit, joined without spaces; a trailing number (digits, with an
/// optional letter suffix such as `2b`) stays whole after a space, also when it is glued to the
/// last word (`Vocal12`, `Vocal12a`). If even one letter per word plus
/// the number doesn't fit, that shortest form is cut with an ellipsis.
pub(crate) fn fit_name(name: &str, max_width: f32, measure: impl Fn(&str) -> f32) -> String {
    if measure(name) <= max_width {
        return name.to_string();
    }
    let mut words: Vec<&str> = name.split(|c: char| c.is_whitespace() || matches!(c, '-' | '_' | '.')).filter(|w| !w.is_empty()).collect();
    let number = match words.last().copied() {
        Some(last) if is_number(last) => words.pop(),
        Some(last) => glued_number(last).map(|(word, number)| {
            words.pop();
            words.push(word);
            number
        }),
        None => None,
    };
    let shortened = |n: usize| {
        let mut s: String = words.iter().flat_map(|w| w.graphemes(true).take(n)).collect();
        if let Some(number) = number {
            s.push(' ');
            s.push_str(number);
        }
        s
    };
    let longest = words.iter().map(|w| w.graphemes(true).count()).max().unwrap_or(0);
    // Widths grow with N, so the largest N that fits is found by halving.
    let (mut lo, mut hi) = (1, longest);
    let mut best = None;
    while lo <= hi {
        let mid = (lo + hi) / 2;
        let candidate = shortened(mid);
        if measure(&candidate) <= max_width {
            best = Some(candidate);
            lo = mid + 1;
        } else {
            hi = mid - 1;
        }
    }
    if let Some(best) = best {
        return best;
    }
    let shortest = if words.is_empty() { name.to_string() } else { shortened(1) };
    cut_with_ellipsis(&shortest, max_width, &measure)
}

/// [`fit_name`] measured with `font` as `painter` lays it out.
pub(crate) fn fit_to(painter: &egui::Painter, name: &str, font: &egui::FontId, max_width: f32) -> String {
    fit_name(name, max_width, |s| painter.layout_no_wrap(s.to_string(), font.clone(), egui::Color32::PLACEHOLDER).size().x)
}

/// A number glued to the end of a word, split off: "Vocal12" is "Vocal" and "12", "Vocal12a" is
/// "Vocal" and "12a".
fn glued_number(token: &str) -> Option<(&str, &str)> {
    let graphemes: Vec<(usize, &str)> = token.grapheme_indices(true).collect();
    let letters = graphemes.iter().rev().take_while(|(_, g)| is_letter(g)).count();
    if letters > 2 {
        return None;
    }
    let before_letters = &graphemes[..graphemes.len() - letters];
    let digits = before_letters.iter().rev().take_while(|(_, g)| is_digit(g)).count();
    let start = before_letters.len() - digits;
    (digits > 0 && start > 0).then(|| token.split_at(graphemes[start].0))
}

/// Digits, then at most two letters: `12`, `2b`.
fn is_number(word: &str) -> bool {
    let graphemes: Vec<&str> = word.graphemes(true).collect();
    let digits = graphemes.iter().take_while(|g| is_digit(g)).count();
    digits > 0 && graphemes.len() - digits <= 2 && graphemes[digits..].iter().all(|g| is_letter(g))
}

/// A letter with any marks written after it, such as "a" plus a combining acute.
fn is_letter(grapheme: &str) -> bool {
    grapheme.chars().next().is_some_and(char::is_alphabetic)
}

fn is_digit(grapheme: &str) -> bool {
    grapheme.chars().next().is_some_and(char::is_numeric)
}

/// The longest start of `text` that fits with `…` after it; just `…` when no letter does.
fn cut_with_ellipsis(text: &str, max_width: f32, measure: &impl Fn(&str) -> f32) -> String {
    let letters: Vec<&str> = text.graphemes(true).collect();
    let with_ellipsis = |n: usize| format!("{}…", letters[..n].concat().trim_end());
    let (mut lo, mut hi, mut best) = (1, letters.len().saturating_sub(1), 0);
    while lo <= hi {
        let mid = (lo + hi) / 2;
        if measure(&with_ellipsis(mid)) <= max_width {
            best = mid;
            lo = mid + 1;
        } else {
            hi = mid - 1;
        }
    }
    with_ellipsis(best)
}

#[cfg(test)]
mod tests {
    use super::fit_name;
    use unicode_segmentation::UnicodeSegmentation;

    /// Every character is one unit wide.
    fn chars(s: &str) -> f32 {
        s.chars().count() as f32
    }

    fn take(word: &str, n: usize) -> String {
        word.chars().take(n).collect()
    }

    fn fits(name: &str, width: f32) -> String {
        let fitted = fit_name(name, width, chars);
        assert!(chars(&fitted) <= width || fitted == "…", "{fitted:?} is wider than {width}");
        fitted
    }

    #[test]
    fn a_name_that_fits_is_unchanged() {
        assert_eq!(fits("Background Vocal 12", 40.0), "Background Vocal 12");
        assert_eq!(fits("Kick", 4.0), "Kick");
    }

    #[test]
    fn words_shorten_by_the_same_count_as_the_plate_narrows() {
        let mut last = usize::MAX;
        for width in (5..19).rev() {
            let fitted = fits("Background Vocal 12", width as f32);
            let (letters, number) = fitted.split_once(' ').unwrap();
            assert_eq!(number, "12");
            let n = (1..=10)
                .find(|&n| letters == format!("{}{}", take("Background", n), take("Vocal", n)))
                .unwrap_or_else(|| panic!("{fitted:?} keeps a different count per word"));
            assert!(n <= last, "a narrower plate never keeps more letters");
            last = n;
        }
        assert_eq!(fits("Background Vocal 12", 11.0), "BackVoca 12");
    }

    #[test]
    fn a_shorter_word_keeps_all_its_letters() {
        assert_eq!(fits("Room Mic Left 12", 14.0), "RoomMicLeft 12");
        assert_eq!(fits("Room Mic Left 12", 13.0), "RooMicLef 12");
    }

    #[test]
    fn a_trailing_number_with_a_letter_stays_whole() {
        let fitted = fits("Snare Bottom 2b", 7.0);
        assert!(fitted.ends_with(" 2b"), "{fitted:?}");
        let fitted = fits("Lead-Vocal_Double.3", 8.0);
        assert!(fitted.ends_with(" 3"), "{fitted:?}");
        assert!(fitted.starts_with("LeVoDo"), "splits on -, _ and . too: {fitted:?}");
    }

    #[test]
    fn digits_glued_to_the_last_word_stay_whole() {
        let twelve = fits("Background Vocal12", 7.0);
        let thirteen = fits("Background Vocal13", 7.0);
        assert_eq!(twelve, "BaVo 12");
        assert_eq!(thirteen, "BaVo 13");
        assert_eq!(fits("Overheads2", 6.0), "Over 2");
        assert_eq!(fits("Background Vocal12a", 8.0), "BaVo 12a");
        assert_eq!(fits("Background Vocal12b", 8.0), "BaVo 12b");
        let fitted = fits("Kick Mic", 4.0);
        assert!(!fitted.contains(' '), "a word with no digits has no number: {fitted:?}");
    }

    #[test]
    fn an_accent_written_as_a_separate_mark_stays_with_its_letter() {
        // "Á" as "A" plus a combining acute: one letter, two code points.
        let fitted = fit_name("A\u{301}ngel Bass 1", 6.0, |s| s.graphemes(true).count() as f32);
        assert_eq!(fitted, "A\u{301}nBa 1");
    }

    #[test]
    fn a_number_suffix_written_with_a_separate_mark_stays_whole() {
        let graphemes = |s: &str| s.graphemes(true).count() as f32;
        assert_eq!(fit_name("Background Vocal12a\u{301}", 8.0, graphemes), "BaVo 12a\u{301}");
        assert_eq!(fit_name("Background Vocal 12a\u{301}", 8.0, graphemes), "BaVo 12a\u{301}");
    }

    #[test]
    fn a_word_that_only_starts_with_digits_is_not_a_number() {
        let fitted = fits("Guitar 12string", 6.0);
        assert!(!fitted.contains(' '), "{fitted:?}");
    }

    #[test]
    fn too_narrow_for_one_letter_per_word_cuts_with_an_ellipsis() {
        // "BVO 12" is the shortest form, 6 wide.
        let fitted = fits("Background Vocal Overdub 12", 5.0);
        assert!(fitted.ends_with('…'), "{fitted:?}");
        assert_eq!(fitted, "BVO\u{2026}", "cut from the end, no space before the ellipsis");
        assert_eq!(fits("Background Vocal 12", 0.5), "…");
    }

    #[test]
    fn non_latin_names_count_characters_not_bytes() {
        // "ชุด" is two letters, "ชุ" and "ด": the vowel mark stays with its consonant.
        let fitted = fit_name("กลอง ชุด 12", 7.0, |s| s.graphemes(true).count() as f32);
        assert_eq!(fitted, "กลชุด 12");
        let fitted = fits("合唱 女声 3", 5.0);
        assert_eq!(fitted, "合女 3");
        let fitted = fits("Clé Électrique 4", 6.0);
        assert_eq!(fitted, "ClÉl 4");
    }

    #[test]
    fn a_single_long_word_keeps_its_start() {
        let fitted = fits("Supercalifragilistic", 8.0);
        assert_eq!(fitted, "Supercal");
        let fitted = fits("Overheads 12", 7.0);
        assert_eq!(fitted, "Over 12");
    }

    #[test]
    fn a_name_of_only_a_number_is_cut() {
        assert_eq!(fits("1234567", 4.0), "123…");
    }
}
