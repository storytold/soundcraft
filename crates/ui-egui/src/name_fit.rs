//! Shortens a track name to fit a name plate, word by word, keeping a trailing number whole.
//!
//! Pure layout: the shortened name is only drawn, never stored. Letters are counted as Unicode
//! characters, so Thai, Han and accented names shorten on character boundaries.

/// The name as it fits in `max_width`, given `measure` for the drawn width of a string.
///
/// A name that fits comes back unchanged. Otherwise every word keeps its first N letters, the same
/// N for all and as many as still fit, joined without spaces; a trailing number (digits, with an
/// optional letter suffix such as `2b`) stays whole after a space. If even one letter per word plus
/// the number doesn't fit, that shortest form is cut with an ellipsis.
pub(crate) fn fit_name(name: &str, max_width: f32, measure: impl Fn(&str) -> f32) -> String {
    if measure(name) <= max_width {
        return name.to_string();
    }
    let mut words: Vec<&str> = name.split(|c: char| c.is_whitespace() || matches!(c, '-' | '_' | '.')).filter(|w| !w.is_empty()).collect();
    let number = match words.last() {
        Some(last) if is_number(last) => words.pop(),
        _ => None,
    };
    let shortened = |n: usize| {
        let mut s: String = words.iter().flat_map(|w| w.chars().take(n)).collect();
        if let Some(number) = number {
            s.push(' ');
            s.push_str(number);
        }
        s
    };
    let longest = words.iter().map(|w| w.chars().count()).max().unwrap_or(0);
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

/// Digits, then at most two letters: `12`, `2b`.
fn is_number(word: &str) -> bool {
    let digits = word.chars().take_while(|c| c.is_numeric()).count();
    let rest = word.chars().skip(digits);
    digits > 0 && rest.clone().count() <= 2 && rest.clone().all(char::is_alphabetic)
}

/// The longest start of `text` that fits with `…` after it; just `…` when no letter does.
fn cut_with_ellipsis(text: &str, max_width: f32, measure: &impl Fn(&str) -> f32) -> String {
    let chars: Vec<char> = text.chars().collect();
    let with_ellipsis = |n: usize| format!("{}…", chars[..n].iter().collect::<String>().trim_end());
    let (mut lo, mut hi, mut best) = (1, chars.len().saturating_sub(1), 0);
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
    fn a_word_that_only_starts_with_digits_is_not_a_number() {
        let fitted = fits("Guitar 12string", 6.0);
        assert!(!fitted.contains(' '), "{fitted:?}");
    }

    #[test]
    fn too_narrow_for_one_letter_per_word_cuts_with_an_ellipsis() {
        // "BVO 12" is the shortest form, 6 wide.
        let fitted = fits("Background Vocal Overdub 12", 5.0);
        assert!(fitted.ends_with('…'), "{fitted:?}");
        assert_eq!(fitted, "BVO…", "cut from the end, no space before the ellipsis");
        assert_eq!(fits("Background Vocal 12", 0.5), "…");
    }

    #[test]
    fn non_latin_names_count_characters_not_bytes() {
        let fitted = fits("กลอง ชุด 12", 7.0);
        assert_eq!(fitted, "กลชุ 12");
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
