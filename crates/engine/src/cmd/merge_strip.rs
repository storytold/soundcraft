//! The mixer strip of the track that Merge into Stereo makes: what the two mono tracks have in common.

use serde::Serialize;
use soundcraft_model::{AutoParam, AutomationLane, AutomationMode, Mixer, SendSlot, SurroundPan, Track};

/// What the two tracks had set differently, so that the new track starts with its default.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Fresh {
    Level,
    Pan,
    Mute,
    Solo,
    Polarity,
    Trim,
    Vca,
    Sends,
    SendPan,
    Timebase,
    Automation,
    Inactive,
}

/// The lane of `param`; an empty one changes nothing, so it counts as none.
fn lane<'a>(t: &'a Track, param: &AutoParam) -> Option<&'a AutomationLane> {
    t.automation.iter().find(|lane| lane.param == *param && !lane.points.is_empty())
}

/// The surround position of a stereo track whose sides stand at `left` and `right`: the mixer puts them one step to each
/// side of it, with half of its LFE send each. `None` when no stereo track can stand like that, nor past the edge: the
/// next time the session opens it would be back at the edge, and one side somewhere else.
fn between(left: SurroundPan, right: SurroundPan) -> Option<SurroundPan> {
    let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
    let x = left.x + right.x;
    let fits = x.abs() < 1.001 && near((x - 1.0).clamp(-1.0, 1.0), left.x) && near((x + 1.0).clamp(-1.0, 1.0), right.x);
    // Both sides send at half the gain, so the track sends 6 dB more. -144 dB is off, and the mixer stops at 12.
    let lfe_db = if left.lfe_db > -143.9 { left.lfe_db + 6.0206 } else { -144.0 };
    let alike = SurroundPan { x: right.x, ..left } == right;
    (fits && alike && lfe_db < 12.01).then_some(SurroundPan { x: x.clamp(-1.0, 1.0), lfe_db, ..left })
}

/// Sets up the stereo track `new`. What the mono tracks `left` and `right` share, automation included, it keeps; each
/// side keeps its own pan, and its place in a surround mix where a stereo track can stand there. Plug-ins stay on the
/// mono tracks: two mono ones don't make a stereo one. Returns what differed or can't be kept.
pub(super) fn join(new: &mut Track, left: &Track, right: &Track) -> Vec<Fresh> {
    let mut fresh = Vec::new();
    let mut lanes = Vec::new();
    // Whether both have the same `value` and the same automation of `params`, which is then kept.
    let mut same = |what: Fresh, value: bool, params: &[AutoParam]| {
        let kept = value && params.iter().all(|p| lane(left, p) == lane(right, p));
        if kept {
            lanes.extend(params.iter().filter_map(|p| lane(left, p)).cloned());
        } else if !fresh.contains(&what) {
            fresh.push(what);
        }
        kept
    };
    let (l, r) = (&left.mixer, &right.mixer);
    // Where both tracks play their volume lane, as the mixer reads it, the faders under it aren't heard and may differ.
    let plays_volume = |t: &Track| {
        let mode = t.mixer.automation_mode;
        mode.reads() && mode != AutomationMode::Write && lane(t, &AutoParam::Volume).is_some()
    };
    let played = plays_volume(left) && plays_volume(right);
    if same(Fresh::Level, l.volume_db == r.volume_db || played, &[AutoParam::Volume]) {
        new.mixer.volume_db = l.volume_db;
    }
    // The mute button silences a track whatever its automation says.
    if same(Fresh::Mute, l.mute == r.mute, &[AutoParam::Mute]) {
        new.mixer.mute = l.mute;
    }
    if same(Fresh::Solo, (l.solo, l.solo_safe) == (r.solo, r.solo_safe), &[]) {
        (new.mixer.solo, new.mixer.solo_safe) = (l.solo, l.solo_safe);
    }
    if same(Fresh::Polarity, l.phase_invert == r.phase_invert, &[]) {
        new.mixer.phase_invert = l.phase_invert;
    }
    if same(Fresh::Trim, l.trim_db == r.trim_db, &[super::track_more::trim_param()]) {
        new.mixer.trim_db = l.trim_db;
    }
    if same(Fresh::Vca, l.vca == r.vca, &[]) {
        new.mixer.vca = l.vca;
    }
    let surround = match (l.surround, r.surround) {
        (Some(a), Some(b)) => between(a, b),
        _ => None,
    };
    new.mixer.surround = surround;
    // A send of a stereo track puts its sides hard left and right, whatever its own pan says, unless it has a surround
    // position. That is its own or the track's, as in the mixer.
    let plain = |send: &SendSlot| SendSlot { pan: 0.0, surround: None, follow_main_pan: true, ..send.clone() };
    let position = |m: &Mixer, i: usize| {
        let send = m.sends.get(i).and_then(Option::as_ref)?;
        send.surround.or(if send.follow_main_pan { m.surround } else { None })
    };
    let follows = |m: &Mixer, i: usize| m.sends.get(i).and_then(Option::as_ref).is_some_and(|s| s.surround.is_none() && s.follow_main_pan);
    // A stereo track's sends have no pan to automate.
    let mut pan_ridden = false;
    for i in 0..l.sends.len().max(r.sends.len()) {
        let [a, b] = [l, r].map(|m| m.sends.get(i).and_then(Option::as_ref).map(plain));
        if a.is_none() && b.is_none() {
            continue;
        }
        let slot = u8::try_from(i).unwrap_or(u8::MAX);
        // Where the send goes: with the track, which says "pan" if its position is lost, or to its own position, or to none.
        let placed = if follows(l, i) && follows(r, i) {
            Some((None, true))
        } else {
            match (position(l, i), position(r, i)) {
                (None, None) => Some((None, surround.is_none())),
                (Some(a), Some(b)) => between(a, b).map(|own| (Some(own), true)),
                _ => None,
            }
        };
        if same(Fresh::Sends, a == b && placed.is_some(), &[AutoParam::SendLevel(slot), AutoParam::SendMute(slot)])
            && let (Some(send), Some((surround, follow_main_pan))) = (a, placed)
        {
            if new.mixer.sends.len() <= i {
                new.mixer.sends.resize(i + 1, None);
            }
            new.mixer.sends[i] = Some(SendSlot { surround, follow_main_pan, ..send });
            pan_ridden |= [left, right].iter().any(|t| lane(t, &AutoParam::SendPan(slot)).is_some());
        }
    }
    if same(Fresh::Timebase, (left.ticks_timebase, &left.elastic) == (right.ticks_timebase, &right.elastic), &[]) {
        new.ticks_timebase = left.ticks_timebase;
        new.elastic.clone_from(&left.elastic);
    }
    if pan_ridden {
        fresh.push(Fresh::SendPan);
    }
    if l.automation_mode == r.automation_mode {
        new.mixer.automation_mode = l.automation_mode;
    } else if l.automation_mode.reads() != r.automation_mode.reads()
        && [left, right].iter().any(|t| t.automation.iter().any(|lane| !lane.points.is_empty()))
        || (l.automation_mode == AutomationMode::Write) != (r.automation_mode == AutomationMode::Write)
            && [left, right].iter().any(|t| lane(t, &AutoParam::Volume).is_some())
    {
        // Only one of them played its automation, so the new track can't sound like both.
        fresh.push(Fresh::Automation);
    }
    // Two tracks nobody has panned are the two sides of a stereo recording: hard left and right, as the new track is.
    let pan = AutoParam::Pan(0);
    let centered = |t: &Track| t.mixer.pan.first().is_none_or(|p| *p == 0.0) && lane(t, &pan).is_none();
    if !(centered(left) && centered(right)) {
        new.mixer.pan = [l, r].map(|m| m.pan.first().copied().unwrap_or(0.0)).to_vec();
        for (panner, side) in [(0, left), (1, right)] {
            lanes.extend(lane(side, &pan).map(|lane| AutomationLane { param: AutoParam::Pan(panner), ..lane.clone() }));
        }
    }
    if left.inactive == right.inactive {
        new.inactive = left.inactive;
    } else {
        fresh.push(Fresh::Inactive);
    }
    if surround.is_none() && (l.surround.is_some() || r.surround.is_some()) {
        fresh.push(Fresh::Pan);
    }
    new.automation = lanes;
    fresh
}
