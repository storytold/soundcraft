use super::db_to_gain;
use soundcraft_model::Session;
use soundcraft_time::Samples;

/// Blip length in seconds.
const LEN_S: f64 = 0.03;

pub fn render(s: &Session, pos: Samples, frames: usize, main: &mut [Vec<f32>]) {
    let sr = s.sample_rate;
    let rate = sr.as_f64();
    let len = (LEN_S * rate) as i64;
    let end = pos.saturating_add(frames as i64);
    let gain = f64::from(db_to_gain(s.edit.value("click.volume_db", -6.0).clamp(-60.0, 12.0) as f32));
    let accent = (note_hz(s.edit.value("click.accent_note", 84.0)), s.edit.value("click.accent_velocity", 127.0));
    let normal = (note_hz(s.edit.value("click.normal_note", 72.0)), s.edit.value("click.normal_velocity", 100.0));
    // Start one blip length early so a click that began in an earlier block still rings into this one.
    let t0 = s.tempo.samples_to_ticks(pos.saturating_sub(len), sr).max(0).saturating_sub(1);
    let interval = configured_interval(s);
    let mut tick = if let Some(interval) = interval {
        // Seed from the preceding subdivision so its blip can ring into this block.
        let t0 = t0.max(0);
        let (start, _) = physical_bar(s, t0);
        t0 - (t0 - start) % interval
    } else {
        t0.saturating_sub(s.tempo.bar_beat_at_tick(t0).tick)
    };
    // Blocks hold a few clicks at most; the guard only protects against a malformed tempo map.
    for _ in 0..4096 {
        let at = s.tempo.tick_to_samples(tick, sr);
        if at >= end {
            break;
        }
        let (accented, next) = if let Some(interval) = interval {
            let (start, end) = physical_bar(s, tick);
            (tick == start, tick.saturating_add(interval).min(end))
        } else {
            let meter = s.tempo.meter_at_tick(tick);
            (s.tempo.bar_beat_at_tick(tick).beat == 1, tick.saturating_add(meter.ticks_per_beat()))
        };
        if at.saturating_add(len) > pos {
            let (hz, vel) = if accented { accent } else { normal };
            let amp = gain * (vel.clamp(1.0, 127.0) / 127.0);
            blip(main, at - pos, frames, hz, amp as f32, rate);
        }
        if next <= tick {
            break;
        }
        tick = next;
    }
}

fn configured_interval(s: &Session) -> Option<i64> {
    let denominator = s.edit.values.get("click.note_value").copied().filter(|value| super::CLICK_NOTE_DENOMINATORS.contains(value));
    denominator.map(|denominator| {
        let base = (soundcraft_time::TICKS_PER_QUARTER as f64 * 4.0 / denominator).round() as i64;
        let ticks = if s.edit.flag("click.dotted") { base.saturating_mul(3) / 2 } else { base };
        ticks.max(1)
    })
}

fn physical_bar(s: &Session, tick: i64) -> (i64, i64) {
    // Displayed bar numbers can saturate. The meter's tick and span still identify the physical bar.
    let meters = s.tempo.meters();
    let next = meters.partition_point(|meter| meter.tick <= tick);
    let meter = meters.get(next.saturating_sub(1)).copied().unwrap_or_else(|| s.tempo.meter_at_tick(tick));
    let span = meter.ticks_per_bar();
    let start = tick.saturating_sub(tick.saturating_sub(meter.tick).rem_euclid(span));
    let end = start.saturating_add(span);
    (start, meters.get(next).map_or(end, |meter| end.min(meter.tick)))
}

/// Adds one decaying sine blip whose first sample sits `rel` frames into the block (negative
/// when it began before the block) to every channel.
fn blip(main: &mut [Vec<f32>], rel: i64, frames: usize, hz: f64, amp: f32, rate: f64) {
    let len = (LEN_S * rate) as usize;
    let w = std::f64::consts::TAU * hz / rate;
    let first = usize::try_from(-rel).unwrap_or(0);
    for i in first..len {
        let Ok(at) = usize::try_from(rel + i as i64) else { continue };
        if at >= frames {
            break;
        }
        let env = (-6.0 * i as f64 / len as f64).exp() as f32;
        let v = ((w * i as f64).sin() as f32) * env * amp;
        for ch in main.iter_mut() {
            if let Some(d) = ch.get_mut(at) {
                *d += v;
            }
        }
    }
}

/// Click pitch for a MIDI note setting (clamped to the MIDI range).
fn note_hz(note: f64) -> f64 {
    soundcraft_dsp::midi_to_hz(note.clamp(0.0, 127.0))
}
