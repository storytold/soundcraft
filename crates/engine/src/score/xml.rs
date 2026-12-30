//! MusicXML 4.0, partwise: what the engraver draws and what other notation programs open.

use super::{Bar, BeamAt, Clef, Item, Part, QUARTER, Score, ScoreSetup, Voice};
use std::fmt::Write;

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c if c.is_control() || matches!(c, '\u{FFFE}' | '\u{FFFF}') => {}
            c => out.push(c),
        }
    }
    out
}

pub fn musicxml(score: &Score, setup: &ScoreSetup) -> String {
    let mut x = String::new();
    x.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    x.push_str("<!DOCTYPE score-partwise PUBLIC \"-//Recordare//DTD MusicXML 4.0 Partwise//EN\" \"http://www.musicxml.org/dtds/partwise.dtd\">\n");
    let _ = write!(x, "<score-partwise version=\"4.0\"><work><work-title>{}</work-title></work><identification>", escape(&setup.title));
    if !setup.composer.is_empty() {
        let _ = write!(x, "<creator type=\"composer\">{}</creator>", escape(&setup.composer));
    }
    x.push_str("<encoding><software>Orion-Studio</software></encoding></identification><part-list>");
    for (n, p) in score.parts.iter().enumerate() {
        let hidden = if setup.show_track_names { "" } else { " print-object=\"no\"" };
        let _ = write!(x, "<score-part id=\"P{}\"><part-name{hidden}>{}</part-name></score-part>", n + 1, escape(&p.name));
    }
    x.push_str("</part-list>\n");
    for (n, p) in score.parts.iter().enumerate() {
        let _ = writeln!(x, "<part id=\"P{}\">", n + 1);
        for (m, (bar, voices)) in score.bars.iter().zip(&p.measures).enumerate() {
            let _ = write!(x, "<measure number=\"{}\" id=\"m{}-{m}\">", score.first_bar.saturating_add(m as i64), p.track.0);
            if setup.bars_per_system > 0 && m > 0 && m.is_multiple_of(setup.bars_per_system as usize) {
                x.push_str("<print new-system=\"yes\"/>");
            }
            attributes(&mut x, bar, m.checked_sub(1).and_then(|m| score.bars.get(m)), p);
            if let (0, Some(bpm)) = (n, bar.tempo) {
                tempo(&mut x, bpm);
            }
            measure(&mut x, p, bar, voices);
            if m + 1 == score.bars.len() {
                x.push_str("<barline location=\"right\"><bar-style>light-heavy</bar-style></barline>");
            }
            x.push_str("</measure>\n");
        }
        x.push_str("</part>\n");
    }
    x.push_str("</score-partwise>\n");
    x
}

fn attributes(x: &mut String, bar: &Bar, before: Option<&Bar>, p: &Part) {
    let key = before.is_none_or(|b| b.key.fifths != bar.key.fifths);
    let time = before.is_none_or(|b| (b.numerator, b.denominator) != (bar.numerator, bar.denominator));
    if !key && !time {
        return;
    }
    x.push_str("<attributes>");
    if before.is_none() {
        let _ = write!(x, "<divisions>{QUARTER}</divisions>");
    }
    if key {
        let mode = if bar.key.minor { "minor" } else { "major" };
        let _ = write!(x, "<key><fifths>{}</fifths><mode>{mode}</mode></key>", bar.key.fifths);
    }
    if time {
        let _ = write!(x, "<time><beats>{}</beats><beat-type>{}</beat-type></time>", bar.numerator, bar.denominator);
    }
    if before.is_none() {
        let staves = p.clefs.staves();
        if staves > 1 {
            let _ = write!(x, "<staves>{staves}</staves>");
        }
        for n in 0..staves {
            let (sign, line, down) = match p.clefs.staff(n) {
                Clef::Treble | Clef::Piano => ("G", 2, false),
                Clef::TrebleDown => ("G", 2, true),
                Clef::Bass => ("F", 4, false),
                Clef::BassDown => ("F", 4, true),
                Clef::Alto => ("C", 3, false),
            };
            let _ = write!(x, "<clef number=\"{}\"><sign>{sign}</sign><line>{line}</line>", n + 1);
            if down {
                x.push_str("<clef-octave-change>-1</clef-octave-change>");
            }
            x.push_str("</clef>");
        }
    }
    x.push_str("</attributes>");
}

fn tempo(x: &mut String, bpm: f64) {
    let _ = write!(
        x,
        "<direction placement=\"above\"><direction-type><metronome><beat-unit>quarter</beat-unit><per-minute>{0}</per-minute></metronome></direction-type><sound tempo=\"{0}\"/></direction>",
        (bpm * 10.0).round() / 10.0
    );
}

fn measure(x: &mut String, p: &Part, bar: &Bar, voices: &[Voice]) {
    for (n, v) in voices.iter().enumerate() {
        if n > 0 {
            let _ = write!(x, "<backup><duration>{}</duration></backup>", bar.length);
        }
        let number = v.staff * 2 + usize::from(voices.iter().take(n).any(|o| o.staff == v.staff)) + 1;
        for i in &v.items {
            // Only one voice of a staff shows its rests.
            if i.heads.is_empty() && v.number > 0 {
                let _ = write!(x, "<forward><duration>{}</duration><voice>{number}</voice>", i.length);
                if p.clefs.staves() > 1 {
                    let _ = write!(x, "<staff>{}</staff>", v.staff + 1);
                }
                x.push_str("</forward>");
            } else {
                chord(x, p, v, number, i);
            }
        }
    }
}

fn chord(x: &mut String, p: &Part, v: &Voice, number: usize, i: &Item) {
    if i.heads.is_empty() {
        let id = format!("t{}-{}", p.track.0, i.id);
        note(x, p, v, number, i, None, &id);
    }
    for (k, h) in i.heads.iter().enumerate() {
        note(x, p, v, number, i, Some((k, h)), &h.id);
    }
}

fn note(x: &mut String, p: &Part, v: &Voice, number: usize, i: &Item, head: Option<(usize, &super::Head)>, id: &str) {
    let _ = write!(x, "<note id=\"{id}\">");
    let first = head.is_none_or(|(k, _)| k == 0);
    match head {
        None if i.whole => x.push_str("<rest measure=\"yes\"/>"),
        None => x.push_str("<rest/>"),
        Some((_, h)) => {
            if !first {
                x.push_str("<chord/>");
            }
            let letter = "CDEFGAB".chars().nth(usize::from(h.step)).unwrap_or('C');
            let _ = write!(x, "<pitch><step>{letter}</step>");
            if h.alter != 0 {
                let _ = write!(x, "<alter>{}</alter>", h.alter);
            }
            let _ = write!(x, "<octave>{}</octave></pitch>", h.octave);
        }
    }
    let _ = write!(x, "<duration>{}</duration>", i.length);
    let ties = head.map_or((false, false), |(_, h)| (h.tie_stop, h.tie_start));
    for (tied, kind) in [(ties.0, "stop"), (ties.1, "start")] {
        if tied {
            let _ = write!(x, "<tie type=\"{kind}\"/>");
        }
    }
    let _ = write!(x, "<voice>{number}</voice>");
    if !i.whole {
        value(x, i);
    }
    if let Some(sign) = head.and_then(|(_, h)| h.sign) {
        let name = match sign {
            -2 => "flat-flat",
            -1 => "flat",
            1 => "sharp",
            2 => "double-sharp",
            _ => "natural",
        };
        let _ = write!(x, "<accidental>{name}</accidental>");
    }
    if i.value.triplet {
        x.push_str("<time-modification><actual-notes>3</actual-notes><normal-notes>2</normal-notes></time-modification>");
    }
    if p.clefs.staves() > 1 {
        let _ = write!(x, "<staff>{}</staff>", v.staff + 1);
    }
    if first {
        for (level, b) in i.beams.iter().enumerate() {
            let what = match b {
                BeamAt::Begin => "begin",
                BeamAt::Continue => "continue",
                BeamAt::End => "end",
                BeamAt::Forward => "forward hook",
                BeamAt::Backward => "backward hook",
            };
            let _ = write!(x, "<beam number=\"{}\">{what}</beam>", level + 1);
        }
    }
    notations(x, i, first, ties);
    x.push_str("</note>");
}

fn value(x: &mut String, i: &Item) {
    let name = match i.value.part {
        1 => "whole",
        2 => "half",
        4 => "quarter",
        8 => "eighth",
        16 => "16th",
        32 => "32nd",
        _ => "64th",
    };
    let _ = write!(x, "<type>{name}</type>");
    if i.value.dotted {
        x.push_str("<dot/>");
    }
}

fn notations(x: &mut String, i: &Item, first: bool, ties: (bool, bool)) {
    let marks = first && (i.triplet_start || i.triplet_end);
    if !marks && ties == (false, false) {
        return;
    }
    x.push_str("<notations>");
    for (tied, kind) in [(ties.0, "stop"), (ties.1, "start")] {
        if tied {
            let _ = write!(x, "<tied type=\"{kind}\"/>");
        }
    }
    if first && i.triplet_start {
        let bracket = if i.beams.is_empty() { "yes" } else { "no" };
        let _ = write!(x, "<tuplet type=\"start\" bracket=\"{bracket}\"/>");
    }
    if first && i.triplet_end {
        x.push_str("<tuplet type=\"stop\"/>");
    }
    x.push_str("</notations>");
}
