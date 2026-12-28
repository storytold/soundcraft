//! The tuner: the note of the string that is played, and how far it is from being in tune.

use super::{Align2, BAD, Cx, DIM, GLOW, GOOD, INK, Live, PANEL, Rect, Stroke, StrokeKind, Ui, bold, mono, pos2, regular, tr, vec2, white};

const NOTES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];

/// The note nearest to `hz`, its octave, and by how many cents it is off.
fn nearest(hz: f32) -> (usize, i32, f32) {
    let note = 69.0 + 12.0 * (hz / 440.0).log2();
    let whole = note.round();
    let n = whole as i32;
    (n.rem_euclid(12) as usize, n.div_euclid(12) - 1, (note - whole) * 100.0)
}

/// What is heard now, looked for a few times a second.
fn heard(ui: &Ui, live: &Live) -> Option<f32> {
    let id = egui::Id::unique("guitar_tuner");
    let now = ui.input(|i| i.time);
    if let Some((_, hz)) = ui.data(|d| d.get_temp::<(f64, Option<f32>)>(id)).filter(|(at, _)| (0.0..0.06).contains(&(now - at))) {
        return hz;
    }
    let (x, rate) = live.heard();
    let part = x.get(x.len().saturating_sub(4096)..).unwrap_or_default();
    let loud = part.iter().fold(0.0f32, |a, v| a.max(v.abs())) > 0.003;
    let hz = if loud { soundcraft_dsp::pitch_detect::yin(part, rate, 28.0, 1300.0, 0.15) } else { None };
    ui.data_mut(|d| d.insert_temp(id, (now, hz)));
    hz
}

pub(super) fn show(ui: &Ui, cx: &Cx, r: Rect) {
    let p = ui.painter();
    p.rect(r, 5.0, PANEL, Stroke::new(1.0, white(0.07)), StrokeKind::Inside);
    let hz = cx.live.as_ref().and_then(|l| heard(ui, l));
    let c = r.center();
    let line = c.y + 60.0;
    for k in -10i32..=10 {
        let x = c.x + k as f32 * 32.0;
        let tall = if k == 0 {
            26.0
        } else if k % 5 == 0 {
            18.0
        } else {
            10.0
        };
        p.line_segment(
            [pos2(x, line - tall), pos2(x, line + tall)],
            Stroke::new(if k == 0 { 2.5 } else { 1.2 }, white(if k == 0 { 0.8 } else { 0.3 })),
        );
        if k % 5 == 0 {
            p.text(pos2(x, line + 34.0), Align2::CENTER_CENTER, if k == 0 { "0".to_owned() } else { format!("{:+}", k * 5) }, mono(10.0), DIM);
        }
    }
    let Some(hz) = hz else {
        p.text(c - vec2(0.0, 50.0), Align2::CENTER_CENTER, tr("Play one string"), regular(20.0), DIM);
        return;
    };
    let (note, octave, cents) = nearest(hz);
    let ink = if cents.abs() <= 3.0 {
        GOOD
    } else if cents.abs() <= 15.0 {
        GLOW
    } else {
        BAD
    };
    let name = tr(NOTES[note % 12]);
    p.text(c - vec2(0.0, 60.0), Align2::CENTER_CENTER, format!("{name}{octave}"), bold(72.0), ink);
    let off = crate::localized_format!("{hz} Hz, {cents} cents", hz = format!("{hz:.1}"), cents = format!("{cents:+.0}"));
    p.text(c + vec2(0.0, 6.0), Align2::CENTER_CENTER, off, mono(13.0), INK);
    p.circle_filled(pos2(c.x + cents.clamp(-50.0, 50.0) / 5.0 * 32.0, line), 9.0, ink);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_have_their_names() {
        for (hz, note, octave) in
            [(82.41, "E", 2), (110.0, "A", 2), (146.83, "D", 3), (196.0, "G", 3), (246.94, "B", 3), (329.63, "E", 4), (30.87, "B", 0)]
        {
            let (n, o, cents) = nearest(hz);
            assert_eq!((NOTES[n], o), (note, octave), "{hz}");
            assert!(cents.abs() < 1.0);
        }
        assert!((nearest(440.0 * 2f32.powf(0.2 / 12.0)).2 - 20.0).abs() < 0.1);
    }
}
