//! More Clip menu commands: Regroup, Unloop, Clip Effects bypass/render, Conform to Tempo and
//! Remove Pitch Shift.
use super::{CommandSpec, bad, clip_ids_param, has_selection, str_param};

use super::more_util::{render_stretched, replace_clip};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_model::{Clip, ClipContent, ClipId, Session, TrackId};
use soundcraft_time::Samples;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "clip.regroup",
            "Regroup",
            ["Clip"],
            Some("Cmd+Alt+R"),
            "{clips?} — puts the clips back into one clip group (reusing their most common group)",
            has_selection,
            regroup
        ),
        cmd!(
            "clip.unloop",
            "Unloop...",
            ["Clip"],
            None,
            "{clips?, mode?: remove|flatten} — remove = keep only the original clip; flatten = keep the copies as ordinary clips",
            has_selection,
            unloop
        ),
        cmd!(
            "clip.effects_set",
            "Set Clip Effects",
            [],
            None,
            "{clips?, params: {name: number}} — stores clip-effect settings on the clips",
            has_selection,
            effects_set
        ),
        cmd!(
            "clip.effects_bypass",
            "Bypass",
            ["Clip", "Clip Effects"],
            None,
            "{clips?, value?: bool} (toggles when omitted)",
            has_selection,
            effects_bypass
        ),
        cmd!(
            "clip.effects_render",
            "Render",
            ["Clip", "Clip Effects"],
            None,
            "{clips?} — renders clip gain and fades into new audio and clears the clip effects",
            has_selection,
            effects_render
        ),
        cmd!(
            "clip.conform_to_tempo",
            "Conform to Tempo",
            ["Clip"],
            None,
            "{clips?, source_bpm?} — stretches audio clips so their length in bars follows the session tempo; the first conform records the clip's tempo",
            has_selection,
            conform
        ),
        cmd!(
            "clip.remove_pitch_shift",
            "Remove Pitch Shift",
            ["Clip"],
            None,
            "{clips?} — re-renders vari-speed (stretched) clips with pitch preserved",
            has_selection,
            remove_pitch_shift
        ),
    ]
}

fn regroup(e: &mut Engine, p: &Value) -> Result<Value> {
    let ids = clip_ids_param(e, p);
    if ids.len() < 2 {
        return Err(bad("clip.regroup", "select two or more clips"));
    }
    let s = e.session_mut();
    let mut counts: std::collections::BTreeMap<u64, usize> = Default::default();
    for id in &ids {
        if let Some(g) = s.find_clip(*id).and_then(|(_, c)| c.group) {
            *counts.entry(g).or_default() += 1;
        }
    }
    let g = counts.iter().max_by_key(|(_, n)| **n).map(|(g, _)| *g).unwrap_or_else(|| s.alloc());
    let mut n = 0;
    for id in &ids {
        if let Some(c) = s.find_clip_mut(*id) {
            c.group = Some(g);
            n += 1;
        }
    }
    Ok(json!({"group": g, "clips": n}))
}

fn same_content(a: &Clip, b: &Clip) -> bool {
    match (&a.content, &b.content) {
        (ClipContent::Audio { source: s1, offset: o1 }, ClipContent::Audio { source: s2, offset: o2 }) => s1 == s2 && o1 == o2,
        (ClipContent::Midi { sequence: q1 }, ClipContent::Midi { sequence: q2 }) => q1 == q2,
        (ClipContent::Video { source: s1, offset: o1 }, ClipContent::Video { source: s2, offset: o2 }) => s1 == s2 && o1 == o2,
        _ => false,
    }
}

/// Whether `a` and `b`, which follow each other, are copies of the same material.
fn same_material(clips: &[Clip], a: &Clip, b: &Clip) -> bool {
    let same_loop = a.loop_id.is_some() && a.loop_id == b.loop_id;
    match a.length.abs_diff(b.length) {
        0 if same_loop => !pieces(clips, a, b),
        0 => same_content(a, b),
        // Copies that an import brought to another tempo or sample rate can differ by a sample or two.
        1 | 2 => same_loop && same_content(a, b) && !pieces(clips, a, b),
        _ => false,
    }
}

/// Whether `a` and `b`, two clips of one loop, are pieces of copies that were split. Pieces can hold the same when a phrase
/// repeats, but then a whole copy is longer, and the loop has more than one of those. Pieces of audio also show it themselves: they start one or more of their
/// lengths apart in the recording.
fn pieces(clips: &[Clip], a: &Clip, b: &Clip) -> bool {
    if let (ClipContent::Audio { offset: o1, .. }, ClipContent::Audio { offset: o2, .. }) = (&a.content, &b.content)
        && o1 != o2
    {
        // How many of their lengths apart; a stretched piece plays more or less of the recording than it is long, and each
        // split rounds that to a sample.
        let apart = o1.saturating_sub(*o2).unsigned_abs() as f64;
        let played = a.length as f64 / a.stretch;
        let count = (apart / played).round();
        let rounded = if (a.stretch - 1.0).abs() < 1e-9 { 0.0 } else { count };
        if count >= 1.0 && (apart - count * played).abs() <= rounded {
            return true;
        }
    }
    // A split copy leaves pieces that start at different places in it, so a longer clip with the very same material is no whole
    // copy of theirs: it is a copy that was pulled out longer, or one that an import brought to a slower part of the song.
    let whole = a.length.saturating_add(b.length).saturating_sub(2);
    // When the two hold the same, a longer clip of another material has to be a copy that the loop repeats, which another
    // clip of the loop is as long as. One that nothing repeats is a single copy that was pulled out by hand, such as a last
    // copy made two bars long for a fill, or a first one pulled out to the left.
    let repeated = |x: &Clip| clips.iter().any(|y| y.id != x.id && y.loop_id == x.loop_id && y.length.abs_diff(x.length) <= 2);
    clips.iter().any(|x| x.loop_id == a.loop_id && x.length >= whole && !(same_content(a, b) && (same_content(a, x) || !repeated(x))))
}

/// Whether `short` is the last iteration of `full`'s loop, cut short at its end. It shares the loop,
/// it is shorter, and no clip of the loop starts where it ends, as the other half of a split clip
/// does. When `full` is a whole copy (an iteration of the same length ends where it starts), that is
/// enough. When `full` is the loop's origin alone, `short` also has to hold `full`'s material.
fn cut_short(clips: &[Clip], full: &Clip, short: &Clip) -> bool {
    let whole_copy = || clips.iter().any(|x| x.id != full.id && x.end() == full.start && same_material(clips, x, full));
    full.loop_id.is_some()
        && full.loop_id == short.loop_id
        && short.length < full.length
        && !clips.iter().any(|x| x.loop_id == short.loop_id && x.start == short.end())
        && (whole_copy() || same_content(full, short))
}

/// The loop a clip belongs to: back-to-back copies of the same material, the last of which can be
/// cut short. Origin first.
fn loop_chain(s: &Session, t: TrackId, id: ClipId) -> Vec<ClipId> {
    let Some(tr) = s.track(t) else { return Vec::new() };
    let clips = tr.clips();
    let Some(mut cur) = clips.iter().find(|c| c.id == id) else { return Vec::new() };
    let mut guard = 0;
    while let Some(prev) = clips.iter().find(|x| x.id != cur.id && x.end() == cur.start && (same_material(clips, x, cur) || cut_short(clips, x, cur)))
    {
        cur = prev;
        guard += 1;
        if guard > clips.len() {
            break;
        }
    }
    let mut chain = vec![cur.id];
    while let Some(next) = clips.iter().find(|x| !chain.contains(&x.id) && x.start == cur.end() && same_material(clips, x, cur)) {
        chain.push(next.id);
        cur = next;
    }
    if let Some(last) = clips.iter().find(|x| !chain.contains(&x.id) && x.start == cur.end() && cut_short(clips, cur, x)) {
        chain.push(last.id);
    }
    chain
}

/// Whether a clip belongs to a loop that `clip.unloop` changes: two or more back-to-back copies.
pub fn is_looped(s: &Session, id: ClipId) -> bool {
    s.find_clip(id).is_some_and(|(t, _)| loop_chain(s, t, id).len() >= 2)
}

fn unloop(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "clip.unloop";
    let remove = match str_param(p, "mode") {
        None | Some("remove") => true,
        Some("flatten") => false,
        Some(m) => return Err(bad(id, format!("unknown mode `{m}`"))),
    };
    let ids = clip_ids_param(e, p);
    let s = e.session_mut();
    // All the loops are found before any is changed: what a loop is made of depends on the other clips of the track, and
    // taking the copies of one away must not change what another one is.
    let mut done: Vec<ClipId> = Vec::new();
    let mut loops: Vec<(TrackId, Vec<ClipId>)> = Vec::new();
    for cid in ids {
        if done.contains(&cid) {
            continue;
        }
        let Some(t) = s.find_clip(cid).map(|(t, _)| t) else { continue };
        let chain = loop_chain(s, t, cid);
        done.extend(chain.iter().copied());
        loops.push((t, chain));
    }
    let mut gone: Vec<ClipId> = Vec::new();
    let mut affected = 0;
    for (t, chain) in loops {
        if chain.len() < 2 {
            continue;
        }
        let copies: Vec<ClipId> = chain.iter().skip(1).copied().collect();
        if let Some(pl) = s.track_mut(t).and_then(|tr| tr.playlist_mut()) {
            if remove {
                pl.clips.retain(|c| !copies.contains(&c.id));
                gone.extend(copies.iter().copied());
            } else {
                for c in pl.clips.iter_mut().filter(|c| chain.contains(&c.id)) {
                    c.group = None;
                    c.loop_id = None;
                }
            }
        }
        affected += copies.len();
    }
    if affected == 0 {
        return Err(bad(id, "the selection is not a looped clip"));
    }
    s.edit.selected_clips.retain(|c| !gone.contains(c));
    Ok(json!({"copies": affected, "removed": remove}))
}

fn effects_set(e: &mut Engine, p: &Value) -> Result<Value> {
    let ids = clip_ids_param(e, p);
    let params = p.get("params").and_then(Value::as_object).ok_or_else(|| bad("clip.effects_set", "`params` must be an object of numbers"))?;
    let vals: Vec<(String, f64)> = params
        .iter()
        .filter_map(|(k, v)| v.as_f64().filter(|x| x.is_finite()).map(|x| (k.chars().take(64).collect(), x)))
        .map(|(k, v)| {
            let v = if k == "gain" { v.clamp(f64::from(soundcraft_dsp::MIN_DB), f64::from(soundcraft_mix::CLIP_FX_MAX_GAIN_DB)) } else { v };
            (k, v)
        })
        .collect();
    let s = e.session_mut();
    for c in &ids {
        for (k, v) in &vals {
            s.edit.values.insert(format!("clip_fx.{}.{k}", c.0), *v);
        }
    }
    Ok(json!({"clips": ids.len(), "params": vals.len()}))
}

fn effects_bypass(e: &mut Engine, p: &Value) -> Result<Value> {
    let ids = clip_ids_param(e, p);
    if ids.is_empty() {
        return Err(bad("clip.effects_bypass", "select a clip"));
    }
    let s = e.session_mut();
    let key = |c: &ClipId| format!("clip_fx.bypass.{}", c.0);
    let on = p.get("value").and_then(Value::as_bool).unwrap_or_else(|| !ids.iter().all(|c| s.edit.flag(&key(c))));
    for c in &ids {
        s.edit.set_flag(&key(c), on);
    }
    Ok(json!({"bypass": on, "clips": ids.len()}))
}

fn effects_render(e: &mut Engine, p: &Value) -> Result<Value> {
    let ids = clip_ids_param(e, p);
    let mut n = 0;
    for id in &ids {
        if crate::io::render_clip_gain(e, "clip.effects_render", *id, true)? {
            n += 1;
        }
        let s = e.session_mut();
        let pre = format!("clip_fx.{}.", id.0);
        s.edit.values.retain(|k, _| !k.starts_with(&pre));
        s.edit.set_flag(&format!("clip_fx.bypass.{}", id.0), false);
        if let Some(c) = s.find_clip_mut(*id) {
            c.fade_in.len = c.fade_in.len.min(c.length);
            c.fade_out.len = c.fade_out.len.min(c.length);
        }
    }
    Ok(json!({"rendered": n}))
}

fn conform(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "clip.conform_to_tempo";
    let ids = clip_ids_param(e, p);
    let given = p.get("source_bpm").and_then(Value::as_f64).filter(|b| b.is_finite());
    if let Some(b) = given
        && !(5.0..=1000.0).contains(&b)
    {
        return Err(bad(id, "source_bpm must be 5..1000"));
    }
    let s = e.session_mut();
    let mut out = Vec::new();
    for cid in ids {
        let Some((_, c)) = s.find_clip(cid).map(|(t, c)| (t, c.clone())) else { continue };
        if !c.is_audio() || c.edit_locked {
            continue;
        }
        let bpm_key = format!("clip.bpm.{}", cid.0);
        let len_key = format!("clip.len0.{}", cid.0);
        let stretch = if c.stretch.is_finite() && c.stretch > 0.0 { c.stretch } else { 1.0 };
        let now = s.tempo.tempo_at_tick(s.tempo.samples_to_ticks(c.start, s.sample_rate));
        let src_bpm = given.unwrap_or_else(|| s.edit.value(&bpm_key, now));
        let len0 = s.edit.value(&len_key, c.length as f64 / stretch).max(1.0);
        s.edit.values.insert(bpm_key, src_bpm);
        s.edit.values.insert(len_key, len0);
        let ratio = (src_bpm / now).clamp(0.05, 20.0);
        let new_len = ((len0 * ratio).round() as Samples).max(1);
        if let Some(cl) = s.find_clip_mut(cid) {
            cl.stretch = ratio;
            cl.length = new_len;
            cl.fade_in.len = cl.fade_in.len.min(new_len);
            cl.fade_out.len = cl.fade_out.len.min(new_len);
        }
        out.push(json!({"clip": cid, "source_bpm": src_bpm, "bpm": now, "stretch": ratio}));
    }
    Ok(json!({"clips": out}))
}

fn remove_pitch_shift(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "clip.remove_pitch_shift";
    let ids = clip_ids_param(e, p);
    let s = e.session_mut();
    let mut n = 0;
    for cid in ids {
        let Some((t, c)) = s.find_clip(cid).map(|(t, c)| (t, c.clone())) else { continue };
        s.edit.values.remove(&format!("clip.pitch.{}", cid.0));
        if !c.is_audio() || (c.stretch - 1.0).abs() < 1e-9 || !c.stretch.is_finite() {
            continue;
        }
        let Some(src) = render_stretched(s, id, &c, c.length)? else { continue };
        let mut nc = c.clone();
        nc.content = ClipContent::Audio { source: src, offset: 0 };
        nc.stretch = 1.0;
        replace_clip(s, t, cid, nc);
        n += 1;
    }
    Ok(json!({"clips": n}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_model::{ChannelFormat, SourceId, TrackKind};

    fn engine_with(clips: &[(Samples, Samples, Samples)]) -> (Engine, TrackId, Vec<ClipId>) {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let mut ids = Vec::new();
        for (st, len, off) in clips {
            let id = s.new_clip_id();
            crate::edit::place_clip(&mut s, t, Clip::audio(id, "c", SourceId(9), *off, *st, *len));
            ids.push(id);
        }
        s.edit.selected_tracks = vec![t];
        (Engine::new(s), t, ids)
    }

    #[test]
    fn effects_set_caps_gain() {
        let (mut e, _t, ids) = engine_with(&[(0, 100, 0)]);
        e.execute("clip.effects_set", &json!({"clip": ids[0].0, "params": {"gain": 500.0}})).unwrap();
        assert_eq!(e.session().edit.values.get(&format!("clip_fx.{}.gain", ids[0].0)).copied(), Some(24.0));
    }

    /// Reset Edit Settings has no undo, so it must leave what the session sounds like alone.
    #[test]
    fn reset_edit_settings_keeps_the_clip_effects() {
        let (mut e, _t, ids) = engine_with(&[(0, 100, 0)]);
        e.execute("clip.effects_set", &json!({"clip": ids[0].0, "params": {"gain": -12.0}})).unwrap();
        e.execute("clip.effects_bypass", &json!({"clip": ids[0].0})).unwrap();
        e.execute("options.loop_playback", &json!({"value": true})).unwrap();
        let before = e.session().edit.clone();
        e.execute("setup.reset_edit_state", &json!({})).unwrap();
        let edit = &e.session().edit;
        assert_eq!((&edit.values, &edit.flags), (&before.values, &before.flags));
        assert!(!edit.loop_playback, "the editing settings are reset");
        let lead = e.session_mut().add_track(TrackKind::Midi, ChannelFormat::Mono, None);
        for (setting, params) in [
            ("view.clip_sync_point", json!({})),
            ("view.expanded_send_a", json!({"value": true})),
            ("midi.reference_tracks", json!({"tracks": [lead.0]})),
        ] {
            e.execute(setting, &params).unwrap();
            assert_ne!(e.session().edit.flags, before.flags, "{setting}");
            e.execute("setup.reset_edit_state", &json!({})).unwrap();
            assert_eq!(e.session().edit.flags, before.flags, "{setting}, kept as a flag, is reset too");
        }
    }

    #[test]
    fn unloop_removes_copies() {
        let (mut e, t, ids) = engine_with(&[(0, 100, 0), (100, 100, 0), (200, 100, 0), (300, 100, 50)]);
        e.execute("clip.unloop", &json!({"clip": ids[1].0})).unwrap();
        let left: Vec<ClipId> = e.session().track(t).unwrap().clips().iter().map(|c| c.id).collect();
        assert_eq!(left, vec![ids[0], ids[3]]);
        assert!(e.execute("clip.unloop", &json!({"clip": ids[3].0})).is_err());
    }

    /// A 100-sample MIDI clip with one note, on a fresh instrument-less MIDI track.
    fn midi_engine() -> (Engine, TrackId, ClipId) {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
        let id = s.new_clip_id();
        let mut seq = soundcraft_midi::Sequence::default();
        seq.notes.push(soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 240 });
        crate::edit::place_clip(&mut s, t, Clip::midi(id, "m", 0, 100, seq));
        s.edit.selected_tracks = vec![t];
        (Engine::new(s), t, id)
    }

    #[test]
    fn unloop_recognises_loops_after_source_edit() {
        let (mut e, t, id) = midi_engine();
        assert_eq!(e.execute("clip.loop", &json!({"clip": id.0, "count": 4})).unwrap()["loops"], 3);
        // Editing the source note makes the copies' content differ from it.
        if let Some(c) = e.session_mut().find_clip_mut(id)
            && let ClipContent::Midi { sequence } = &mut c.content
        {
            sequence.notes[0].length = 1100;
        }
        e.execute("clip.unloop", &json!({"clip": id.0})).unwrap();
        let left: Vec<ClipId> = e.session().track(t).unwrap().clips().iter().map(|c| c.id).collect();
        assert_eq!(left, vec![id]);
    }

    #[test]
    fn unloop_flatten_turns_loop_into_independent_clips() {
        let (mut e, t, id) = midi_engine();
        e.execute("clip.loop", &json!({"clip": id.0, "count": 3})).unwrap();
        e.execute("clip.unloop", &json!({"clip": id.0, "mode": "flatten"})).unwrap();
        assert_eq!(e.session().track(t).unwrap().clips().len(), 3);
        assert!(e.session().track(t).unwrap().clips().iter().all(|c| c.loop_id.is_none() && c.group.is_none()));
    }

    fn spans(e: &Engine, t: TrackId) -> Vec<(Samples, Samples)> {
        e.session().track(t).unwrap().clips().iter().map(|c| (c.start, c.length)).collect()
    }

    #[test]
    fn loop_length_cuts_the_last_iteration_short() {
        let (mut e, t, id) = midi_engine();
        assert_eq!(e.execute("clip.loop", &json!({"clip": id.0, "length": 250})).unwrap()["loops"], 2);
        assert_eq!(spans(&e, t), vec![(0, 100), (100, 100), (200, 50)]);
        // A length that is a whole number of loops leaves no short one.
        let (mut e, t, id) = midi_engine();
        assert_eq!(e.execute("clip.loop", &json!({"clip": id.0, "length": 300})).unwrap()["loops"], 2);
        assert_eq!(spans(&e, t), vec![(0, 100), (100, 100), (200, 100)]);
    }

    #[test]
    fn a_short_last_iteration_fits_its_fades_and_drops_a_sync_point_past_the_cut() {
        let (mut e, t, id) = midi_engine();
        if let Some(c) = e.session_mut().find_clip_mut(id) {
            c.sync_point = 80;
            c.fade_out.len = 70;
        }
        e.execute("clip.loop", &json!({"clip": id.0, "length": 150})).unwrap();
        let clips = e.session().track(t).unwrap().clips();
        let last = clips.last().unwrap();
        assert_eq!((last.start, last.length, last.sync_point, last.fade_out.len), (100, 50, 0, 50));
        assert_eq!((clips[0].sync_point, clips[0].fade_out.len), (80, 70));
    }

    #[test]
    fn unloop_removes_a_short_last_iteration_too() {
        let (mut e, t, id) = midi_engine();
        e.execute("clip.loop", &json!({"clip": id.0, "length": 250})).unwrap();
        e.execute("clip.unloop", &json!({"clip": id.0})).unwrap();
        assert_eq!(spans(&e, t), vec![(0, 100)]);
        // An edit to the source note or to the short loop's note.
        for edited in [0, 2] {
            let (mut e, t, id) = midi_engine();
            e.execute("clip.loop", &json!({"clip": id.0, "length": 250})).unwrap();
            let target = e.session().track(t).unwrap().clips()[edited].id;
            if let Some(c) = e.session_mut().find_clip_mut(target)
                && let ClipContent::Midi { sequence } = &mut c.content
            {
                sequence.notes[0].length = 1100;
            }
            e.execute("clip.unloop", &json!({"clip": id.0})).unwrap();
            assert_eq!(spans(&e, t), vec![(0, 100)], "edited loop {edited}");
        }
    }

    #[test]
    fn unloop_keeps_both_halves_of_a_split_clip() {
        let (mut e, t, ids) = engine_with(&[(0, 100, 0)]);
        e.execute("clip.loop", &json!({"clip": ids[0].0, "count": 3})).unwrap();
        crate::edit::separate_at(e.session_mut(), t, 230);
        e.execute("clip.unloop", &json!({"clip": ids[0].0})).unwrap();
        assert_eq!(spans(&e, t), vec![(0, 100), (200, 30), (230, 70)]);
        // A split loop origin is not a loop.
        let (mut e, t, ids) = engine_with(&[(0, 100, 0)]);
        e.execute("clip.loop", &json!({"clip": ids[0].0, "count": 2})).unwrap();
        crate::edit::separate_at(e.session_mut(), t, 30);
        assert!(e.execute("clip.unloop", &json!({"clip": ids[0].0})).is_err());
        assert_eq!(spans(&e, t), vec![(0, 30), (30, 70), (100, 100)]);
    }

    /// The halves of a copy split in the middle can differ by a sample too, but they aren't copies of each other.
    #[test]
    fn unloop_keeps_the_halves_of_a_copy_split_in_the_middle() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
        let id = s.new_clip_id();
        let mut seq = soundcraft_midi::Sequence::default();
        seq.notes.push(soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 240 });
        crate::edit::place_clip(&mut s, t, Clip::midi(id, "m", 0, 101, seq));
        let mut e = Engine::new(s);
        e.execute("clip.loop", &json!({"clip": id.0, "count": 3})).unwrap();
        crate::edit::separate_at(e.session_mut(), t, 252);
        let all: Vec<u64> = e.session().track(t).unwrap().clips().iter().map(|c| c.id.0).collect();
        e.execute("clip.unloop", &json!({"clips": all})).unwrap();
        assert_eq!(spans(&e, t), vec![(0, 101), (202, 50), (252, 51)]);
    }

    /// Halves that hold the same notes aren't copies either: the loop's whole copies are longer.
    #[test]
    fn unloop_keeps_the_halves_of_a_split_copy_that_hold_the_same_notes() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
        let id = s.new_clip_id();
        let mut seq = soundcraft_midi::Sequence::default();
        for start in [0, 960] {
            seq.notes.push(soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start, length: 240 });
        }
        crate::edit::place_clip(&mut s, t, Clip::midi(id, "m", 0, 48_001, seq));
        let mut e = Engine::new(s);
        e.execute("clip.loop", &json!({"clip": id.0, "count": 3})).unwrap();
        crate::edit::separate_at(e.session_mut(), t, 120_002);
        let all: Vec<u64> = e.session().track(t).unwrap().clips().iter().map(|c| c.id.0).collect();
        e.execute("clip.unloop", &json!({"clips": all})).unwrap();
        assert_eq!(spans(&e, t), vec![(0, 48_001), (96_002, 24_000), (120_002, 24_001)]);
    }

    /// Halves that are exactly equal, of a phrase that repeats.
    #[test]
    fn unloop_keeps_the_equal_halves_of_a_split_midi_copy() {
        let (mut e, t, id) = midi_engine();
        e.execute("clip.loop", &json!({"clip": id.0, "count": 3})).unwrap();
        crate::edit::separate_at(e.session_mut(), t, 250);
        let all: Vec<u64> = e.session().track(t).unwrap().clips().iter().map(|c| c.id.0).collect();
        e.execute("clip.unloop", &json!({"clips": all})).unwrap();
        assert_eq!(spans(&e, t), vec![(0, 100), (200, 50), (250, 50)]);
    }

    /// The halves of an audio copy are equally long too, but play different parts of the recording.
    #[test]
    fn unloop_keeps_the_halves_of_audio_copies_split_in_the_middle() {
        // With every copy split, no whole one is left to compare with.
        for (cuts, left, stretch) in [(&[250][..], 3, 1.0), (&[50, 150, 250], 6, 1.0), (&[50, 150, 250], 6, 1.5), (&[50, 150, 250], 6, 0.7)] {
            let (mut e, t, ids) = engine_with(&[(0, 100, 0)]);
            e.session_mut().track_mut(t).unwrap().playlist_mut().unwrap().clips[0].stretch = stretch;
            e.execute("clip.loop", &json!({"clip": ids[0].0, "count": 3})).unwrap();
            for at in cuts {
                crate::edit::separate_at(e.session_mut(), t, *at);
            }
            let all: Vec<u64> = e.session().track(t).unwrap().clips().iter().map(|c| c.id.0).collect();
            let r = e.execute("clip.unloop", &json!({"clips": all}));
            assert_eq!(r.is_ok(), cuts.len() == 1);
            assert_eq!(e.session().track(t).unwrap().clips().len(), left);
        }
    }

    /// A last copy that was pulled out longer doesn't make pieces of the ones before it, however long it is.
    #[test]
    fn unloop_still_finds_a_loop_whose_last_copy_was_made_longer() {
        let audio = || {
            let (e, t, ids) = engine_with(&[(0, 100, 0)]);
            (e, t, ids[0])
        };
        for end in [450, 498, 600] {
            for (mut e, t, id) in [midi_engine(), audio()] {
                e.execute("clip.loop", &json!({"clip": id.0, "count": 4})).unwrap();
                let last = e.session().track(t).unwrap().clips()[3].id;
                e.execute("edit.trim_clip", &json!({"clip": last.0, "end": end})).unwrap();
                e.execute("clip.unloop", &json!({"clip": id.0})).unwrap();
                assert_eq!(spans(&e, t), vec![(0, 100), (300, end - 300)]);
            }
        }
    }

    /// A copy that was pulled out by hand, with notes of its own, is not the whole copy of the pieces before or after it.
    #[test]
    fn unloop_still_finds_a_loop_with_one_long_copy_that_holds_other_notes() {
        let note = |start| soundcraft_midi::Note { pitch: 64, velocity: 90, release_velocity: 64, channel: 0, start, length: 120 };
        for first in [false, true] {
            for audio in [false, true] {
                let (mut e, t, id) = if audio {
                    let (e, t, ids) = engine_with(&[(0, 100, 0)]);
                    (e, t, ids[0])
                } else {
                    midi_engine()
                };
                e.execute("clip.loop", &json!({"clip": id.0, "count": 4})).unwrap();
                let pl = e.session_mut().track_mut(t).unwrap().playlist_mut().unwrap();
                for c in &mut pl.clips {
                    c.start += 200;
                }
                // The last copy goes out to twice its length, or the first one out to the left.
                let long = if first { &mut pl.clips[0] } else { &mut pl.clips[3] };
                match &mut long.content {
                    ClipContent::Midi { sequence } => sequence.notes.push(note(480)),
                    ClipContent::Audio { offset, .. } => *offset -= if first { 100 } else { -100 },
                    ClipContent::Video { .. } => {}
                }
                long.length = 200;
                if first {
                    long.start -= 100;
                }
                // The loop is the copies that are alike: the ones after the long first copy, or the ones before the last.
                let alike = e.session().track(t).unwrap().clips()[usize::from(first)].id;
                e.execute("clip.unloop", &json!({"clip": alike.0})).unwrap();
                let kept = e.session().track(t).unwrap().clips().len();
                assert_eq!(kept, 2, "first: {first}, audio: {audio}");
            }
        }
    }

    /// The copies of an imported loop can differ by a sample. That stays a loop when the last one is a little longer.
    #[test]
    fn unloop_finds_an_uneven_loop_whose_last_copy_is_longer() {
        let (mut e, t, id) = midi_engine();
        e.execute("clip.loop", &json!({"clip": id.0, "count": 4})).unwrap();
        let mut at = 0;
        for (c, length) in e.session_mut().track_mut(t).unwrap().playlist_mut().unwrap().clips.iter_mut().zip([100, 101, 100, 110]) {
            (c.start, c.length) = (at, length);
            at += length;
        }
        e.execute("clip.unloop", &json!({"clip": id.0})).unwrap();
        assert_eq!(spans(&e, t), vec![(0, 100), (301, 110)]);
    }

    #[test]
    fn loop_fill_stops_at_the_next_clip() {
        let (mut e, t, ids) = engine_with(&[(0, 100, 0), (430, 100, 0)]);
        assert_eq!(e.execute("clip.loop", &json!({"clip": ids[0].0, "fill": true})).unwrap()["loops"], 4);
        assert_eq!(spans(&e, t), vec![(0, 100), (100, 100), (200, 100), (300, 100), (400, 30), (430, 100)]);
    }

    #[test]
    fn loop_fill_without_a_next_clip_runs_to_the_session_end() {
        let (mut e, t, ids) = engine_with(&[(0, 100, 0)]);
        let other = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let far = e.session_mut().new_clip_id();
        crate::edit::place_clip(e.session_mut(), other, Clip::audio(far, "far", SourceId(9), 0, 200, 150));
        assert_eq!(e.execute("clip.loop", &json!({"clip": ids[0].0, "fill": true})).unwrap()["loops"], 3);
        assert_eq!(spans(&e, t), vec![(0, 100), (100, 100), (200, 100), (300, 50)]);
        // The last clip in the session has nothing to fill up to.
        assert_eq!(e.execute("clip.loop", &json!({"clip": far.0, "fill": true})).unwrap()["loops"], 0);
    }

    #[test]
    fn a_fill_or_length_past_the_loop_limit_is_refused_without_an_edit() {
        let (mut e, t, ids) = engine_with(&[(0, 100, 0), (100_150, 100, 0)]);
        let err = e.execute("clip.loop", &json!({"clip": ids[0].0, "fill": true})).unwrap_err().to_string();
        assert!(err.contains("1001 loops"), "{err}");
        assert!(e.execute("clip.loop", &json!({"clip": ids[0].0, "length": 100_200})).is_err());
        assert_eq!(spans(&e, t), vec![(0, 100), (100_150, 100)]);
        // 1000 loops still fit.
        assert_eq!(e.execute("clip.loop", &json!({"clip": ids[0].0, "length": 100_100})).unwrap()["loops"], 1000);
    }

    #[test]
    fn loop_count_accepts_up_to_the_documented_thousand() {
        let (mut e, t, ids) = engine_with(&[(0, 100, 0)]);
        assert_eq!(e.execute("clip.loop", &json!({"clip": ids[0].0, "count": 600})).unwrap()["loops"], 599);
        assert_eq!(e.session().track(t).unwrap().clips().len(), 600);
    }

    #[test]
    fn regroup_reuses_group() {
        let (mut e, _, ids) = engine_with(&[(0, 100, 0), (500, 100, 0), (900, 100, 0)]);
        let all: Vec<u64> = ids.iter().map(|c| c.0).collect();
        e.execute("clip.group", &json!({"clips": all})).unwrap();
        let g = e.session().find_clip(ids[0]).unwrap().1.group;
        e.execute("clip.ungroup", &json!({"clips": [ids[2].0]})).unwrap();
        e.execute("clip.regroup", &json!({"clips": all})).unwrap();
        assert!(ids.iter().all(|id| e.session().find_clip(*id).unwrap().1.group == g));
    }

    #[test]
    fn effects_bypass_and_clear() {
        let (mut e, _, ids) = engine_with(&[(0, 100, 0)]);
        e.execute("clip.effects_set", &json!({"clip": ids[0].0, "params": {"eq_gain_db": 3.0}})).unwrap();
        e.execute("clip.effects_bypass", &json!({"clip": ids[0].0})).unwrap();
        assert!(e.session().edit.flag(&format!("clip_fx.bypass.{}", ids[0].0)));
        e.execute("edit.copy_clip_effects", &json!({"clip": ids[0].0})).unwrap();
        assert_eq!(e.clipboard.clip_effects, vec![("eq_gain_db".to_string(), 3.0)]);
        e.execute("edit.clear_clip_effects", &json!({"clip": ids[0].0})).unwrap();
        assert!(e.session().edit.values.is_empty());
        e.execute("edit.paste_clip_effects", &json!({"clip": ids[0].0})).unwrap();
        assert_eq!(e.session().edit.values.len(), 1);
    }

    #[test]
    fn conform_follows_tempo() {
        let (mut e, _, ids) = engine_with(&[(0, 48_000, 0)]);
        e.execute("clip.conform_to_tempo", &json!({"clip": ids[0].0})).unwrap();
        assert_eq!(e.session().find_clip(ids[0]).unwrap().1.length, 48_000);
        e.execute("event.tempo", &json!({"bpm": 60.0})).unwrap();
        e.execute("clip.conform_to_tempo", &json!({"clip": ids[0].0})).unwrap();
        let c = e.session().find_clip(ids[0]).unwrap().1.clone();
        assert_eq!(c.length, 96_000);
        assert!((c.stretch - 2.0).abs() < 1e-9);
    }

    #[test]
    fn remove_pitch_shift_renders() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let tone: Vec<f32> = (0..12_000).map(|i| (i as f32 * 0.07).sin() * 0.5).collect();
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![tone] };
        let src = crate::io::add_source(&mut s, "tone", buf, None, soundcraft_model::FileFormat::Wav);
        let id = s.new_clip_id();
        let mut c = Clip::audio(id, "tone", src, 0, 0, 18_000);
        c.stretch = 1.5;
        crate::edit::place_clip(&mut s, t, c);
        s.edit.selected_clips = vec![id];
        s.edit.selected_tracks = vec![t];
        let mut e = Engine::new(s);
        let r = e.execute("clip.remove_pitch_shift", &json!({})).unwrap();
        assert_eq!(r["clips"], 1);
        let c = e.session().find_clip(id).unwrap().1.clone();
        assert_eq!(c.stretch, 1.0);
        assert_eq!(c.length, 18_000);
        assert_ne!(c.source(), Some(src));
    }

    fn peak_from(ch: &[f32], start: usize) -> f32 {
        ch.get(start..).unwrap_or(&[]).iter().fold(0.0f32, |m, x| m.max(x.abs()))
    }

    fn max_abs_diff(a: &[Vec<f32>], b: &[Vec<f32>]) -> f32 {
        a.iter().zip(b.iter()).flat_map(|(x, y)| x.iter().zip(y.iter()).map(|(p, q)| (p - q).abs())).fold(0.0f32, f32::max)
    }

    /// Gain and effects renders bake the current varispeed. The clip must not keep stretching the result.
    #[test]
    fn render_preserves_stretched_audio() {
        for command in ["clip.gain_render", "clip.effects_render"] {
            for ratio in [0.5_f64, 1.0, 2.0] {
                let mut s = Session::default();
                let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
                let tone: Vec<f32> = (0..9_600).map(|i| (i as f32 * 0.05).sin() * 0.4).collect();
                let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![tone] };
                let src = crate::io::add_source(&mut s, "tone", buf, None, soundcraft_model::FileFormat::Wav);
                let id = s.new_clip_id();
                crate::edit::place_clip(&mut s, t, Clip::audio(id, "tone", src, 0, 0, 9_600));
                s.edit.selected_clips = vec![id];
                let mut e = Engine::new(s);
                e.execute("clip.gain", &json!({"clip": id.0, "db": -6.0})).unwrap();
                e.execute("clip.conform_to_tempo", &json!({"clip": id.0, "source_bpm": 120.0 * ratio})).unwrap();
                if command == "clip.effects_render" {
                    e.execute("clip.effects_set", &json!({"clip": id.0, "params": {"gain": 3.0}})).unwrap();
                }
                let range = e.session().find_clip(id).unwrap().1.range();
                let before = soundcraft_mix::render_clips(e.session(), t, range);
                e.execute(command, &json!({"clip": id.0})).unwrap();
                let c = e.session().find_clip(id).unwrap().1.clone();
                assert!((c.stretch - 1.0).abs() < 1e-9, "{command} ratio {ratio} left stretch {}", c.stretch);
                assert_eq!(c.gain_db, 0.0);
                let after = soundcraft_mix::render_clips(e.session(), t, range);
                let diff = max_abs_diff(&before, &after);
                assert!(diff < 1e-5, "{command} ratio {ratio} changed the audio by {diff}");
                if ratio < 1.0 {
                    let tail = before.first().map(|ch| peak_from(ch, ch.len() / 2)).unwrap_or(0.0);
                    assert!(tail > 0.02, "{command} conformed tail was silent before render: {tail}");
                }
            }
        }

        // Varispeed on a non-elastic track does not change the clip length. Render still matches it.
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let tone: Vec<f32> = (0..9_600).map(|i| (i as f32 * 0.05).sin() * 0.4).collect();
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![tone] };
        let src = crate::io::add_source(&mut s, "tone", buf, None, soundcraft_model::FileFormat::Wav);
        let id = s.new_clip_id();
        crate::edit::place_clip(&mut s, t, Clip::audio(id, "tone", src, 0, 0, 9_600));
        s.edit.selected_clips = vec![id];
        let mut e = Engine::new(s);
        e.execute("clip.elastic_properties", &json!({"clip": id.0, "ratio": 0.5})).unwrap();
        e.execute("clip.gain", &json!({"clip": id.0, "db": -6.0})).unwrap();
        let range = e.session().find_clip(id).unwrap().1.range();
        let before = soundcraft_mix::render_clips(e.session(), t, range);
        e.execute("clip.gain_render", &json!({"clip": id.0})).unwrap();
        let c = e.session().find_clip(id).unwrap().1.clone();
        assert_eq!(c.length, 9_600);
        assert!((c.stretch - 1.0).abs() < 1e-9);
        let after = soundcraft_mix::render_clips(e.session(), t, range);
        assert!(max_abs_diff(&before, &after) < 1e-5);
    }

    /// The clip keeps its effects, so the audio these commands make must not have them too.
    #[test]
    fn clip_effects_are_heard_once_after_the_clip_gets_new_audio() {
        for (command, mut params) in [
            ("clip.gain_render", json!({})),
            ("audiosuite.process", json!({"process": "duplicate"})),
            ("audiosuite.process", json!({"process": "reverse"})),
        ] {
            let mut s = Session::default();
            let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
            let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 4_800]] };
            let src = crate::io::add_source(&mut s, "steady", buf, None, soundcraft_model::FileFormat::Wav);
            let id = s.new_clip_id();
            crate::edit::place_clip(&mut s, t, Clip::audio(id, "steady", src, 0, 0, 4_800));
            let mut e = Engine::new(s);
            e.execute("clip.effects_set", &json!({"clip": id.0, "params": {"gain": -6.0}})).unwrap();
            let range = soundcraft_time::Range::new(0, 4_800);
            let before = soundcraft_mix::render_clips(e.session(), t, range);
            params["clips"] = json!([id.0]);
            e.execute(command, &params).unwrap();
            assert_ne!(e.session().track(t).unwrap().clips()[0].source(), Some(src), "{command} {params} makes new audio");
            let after = soundcraft_mix::render_clips(e.session(), t, range);
            let diff = max_abs_diff(&before, &after);
            assert!(diff < 1e-5, "{command} {params} changed the audio by {diff}");
            assert!(e.session().edit.values.contains_key(&format!("clip_fx.{}.gain", id.0)), "{command} {params}: the clip has its effects");
        }
    }
}
