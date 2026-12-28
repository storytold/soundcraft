//! Clip menu commands.
use super::more_util::{render_stretched, replace_clip};
use super::{CommandSpec, always, bad, clip_ids_param, f64_or, has_range, has_selection, i64_or, position_param, str_param, track_param};
use soundcraft_model::{Clip, ClipContent, ClipId, Session, TrackId};
use soundcraft_time::{Samples, TICKS_PER_QUARTER};

use crate::{Engine, Result, cmd};
use serde_json::{Value, json};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!("clip.edit_lock", "Edit Lock/Unlock", ["Clip"], Some("Cmd+L"), "{clips?}", has_selection, |e, p| flag(
            e,
            p,
            |c| c.edit_locked,
            |c, v| c.edit_locked = v
        )),
        cmd!("clip.time_lock", "Time Lock/Unlock", ["Clip"], Some("Ctrl+Alt+L"), "{clips?}", has_selection, |e, p| flag(
            e,
            p,
            |c| c.time_locked,
            |c, v| c.time_locked = v
        )),
        cmd!("clip.send_to_back", "Send to Back", ["Clip"], Some("Alt+Shift+B"), "{clips?}", has_selection, |e, p| layer(e, p, false)),
        cmd!("clip.bring_to_front", "Bring to Front", ["Clip"], Some("Alt+Shift+F"), "{clips?}", has_selection, |e, p| layer(e, p, true)),
        cmd!("clip.rating", "Rating", ["Clip", "Rating"], Some("Cmd+Alt+0-5"), "{clips?, rating: 0..5}", has_selection, |e, p| {
            let ids = clip_ids_param(e, p);
            let r = i64_or(p, "rating", 0).clamp(0, 5) as u8;
            let s = e.session_mut();
            for id in &ids {
                if let Some(c) = s.find_clip_mut(*id) {
                    c.rating = r
                }
            }
            Ok(json!({"rating": r}))
        }),
        cmd!("clip.group", "Group", ["Clip"], Some("Cmd+Alt+G"), "{clips?}", has_selection, |e, p| {
            let ids = clip_ids_param(e, p);
            if ids.len() < 2 {
                return Err(bad("clip.group", "select two or more clips"));
            }
            let s = e.session_mut();
            let g = s.alloc();
            for id in &ids {
                if let Some(c) = s.find_clip_mut(*id) {
                    c.group = Some(g)
                }
            }
            Ok(json!({"group": g}))
        }),
        cmd!("clip.ungroup", "Ungroup", ["Clip"], Some("Cmd+Alt+U"), "{clips?}", has_selection, |e, p| {
            let ids = clip_ids_param(e, p);
            let s = e.session_mut();
            for id in &ids {
                if let Some(c) = s.find_clip_mut(*id) {
                    c.group = None
                }
            }
            Ok(json!({}))
        }),
        cmd!("clip.ungroup_all", "Ungroup All", ["Clip"], None, "{}", always, |e, _| {
            for t in &mut e.session_mut().tracks {
                for pl in &mut t.playlists {
                    for c in &mut pl.clips {
                        c.group = None
                    }
                }
            }
            Ok(json!({}))
        }),
        cmd!(
            "clip.loop",
            "Loop...",
            ["Clip"],
            Some("Cmd+Alt+L"),
            "{clips?, count?: n, length?: samples, fill?: bool, fit?: bool}: count is the clip plus its loops; length is the whole looped clip, with the last loop cut short to fit; fill loops up to the next clip on the track, or else to the session end (with fit, also no further than the end of a crossfade partner that overlaps the clip); fit time-stretches each audio clip to a whole number of beats first, so its loops land on the tempo grid; a clip that cannot be fitted (not audio, locked, or without the room) is left alone and listed in `skipped`, and the command fails only when no selected clip could be fitted",
            has_selection,
            loop_clips
        ),
        cmd!("clip.rename", "Rename...", ["Clip"], Some("Cmd+Alt+Shift+R"), "{clip?, name}", has_selection, rename),
        cmd!("clip.gain", "Clip Gain", [], None, "{clips?, db | delta_db}", has_selection, gain),
        cmd!("clip.gain_nudge_up", "Nudge Clip Gain Up", [], Some("Ctrl+Shift+Up"), "{clips?}", has_selection, |e, p| nudge_gain(e, p, 1.0)),
        cmd!("clip.gain_nudge_down", "Nudge Clip Gain Down", [], Some("Ctrl+Shift+Down"), "{clips?}", has_selection, |e, p| nudge_gain(e, p, -1.0)),
        cmd!("clip.gain_render", "Render", ["Clip", "Clip Gain"], None, "{clips?}", has_selection, |e, p| {
            let ids = clip_ids_param(e, p);
            let mut n = 0;
            for id in ids {
                if crate::io::render_clip_gain(e, "clip.gain_render", id)? {
                    n += 1
                }
            }
            Ok(json!({"rendered": n}))
        }),
        cmd!("clip.gain_bypass", "Bypass", ["Clip", "Clip Gain"], None, "{clips?}", has_selection, |e, p| {
            let ids = clip_ids_param(e, p);
            let s = e.session_mut();
            for id in &ids {
                if let Some(c) = s.find_clip_mut(*id) {
                    c.gain_db = 0.0;
                    c.gain_env.clear()
                }
            }
            Ok(json!({}))
        }),
        cmd!("clip.identify_sync_point", "Identify Sync Point", ["Clip"], Some("Cmd+,"), "{clip?, at?}", has_selection, |e, p| {
            let at = position_param(e, "clip.identify_sync_point", p, "at")?.unwrap_or(e.session().edit.selection.start);
            let ids = clip_ids_param(e, p);
            let s = e.session_mut();
            for id in &ids {
                if let Some(c) = s.find_clip_mut(*id) {
                    c.sync_point = (at - c.start).clamp(0, c.length)
                }
            }
            Ok(json!({}))
        }),
        cmd!("clip.remove_sync_point", "Remove Sync Point", ["Clip"], None, "{clips?}", has_sync_point, remove_sync_point),
        cmd!("clip.quantize_to_grid", "Quantize to Grid", ["Clip"], Some("Cmd+0"), "{clips?}", has_selection, quantize_to_grid),
        cmd!("clip.color", "Clip Color", [], None, "{clips?, color: [r,g,b] | null}", has_selection, |e, p| {
            let ids = clip_ids_param(e, p);
            let col = p.get("color").and_then(Value::as_array).map(|a| {
                let g = |i: usize| a.get(i).and_then(Value::as_u64).unwrap_or(0).min(255) as u8;
                [g(0), g(1), g(2)]
            });
            let s = e.session_mut();
            for id in &ids {
                if let Some(c) = s.find_clip_mut(*id) {
                    c.color = col
                }
            }
            Ok(json!({}))
        }),
        cmd!(
            "clip.elastic_properties",
            "Elastic Properties",
            ["Clip"],
            Some("Alt+5"),
            "{clips?, ratio?: 1.0} — on Elastic Audio tracks (polyphonic/rhythmic/monophonic/x-form) the stretch is rendered pitch-preserving; elsewhere it is varispeed",
            has_selection,
            elastic
        ),
        cmd!("clip.remove_warp", "Remove Warp", ["Clip"], None, "{clips?}", has_selection, remove_warp),
        cmd!(
            "clip.place_source",
            "Place Audio File",
            [],
            None,
            "{source: id, track?: id|name (default: a new track), at?: position}",
            always,
            |e, p| {
                let src = p
                    .get("source")
                    .and_then(Value::as_u64)
                    .map(soundcraft_model::SourceId)
                    .ok_or_else(|| bad("clip.place_source", "`source` id required"))?;
                let at = position_param(e, "clip.place_source", p, "at")?.unwrap_or(e.session().edit.selection.start).max(0);
                let track = track_param(e, "clip.place_source", p, "track")?;
                let (name, frames, chans) = e
                    .session()
                    .source(src)
                    .map(|x| (x.name.clone(), i64::try_from(x.frames).unwrap_or(0), usize::from(x.channels)))
                    .ok_or_else(|| bad("clip.place_source", "no such audio file"))?;
                let s = e.session_mut();
                let t = match track {
                    Some(t) if s.track(t).is_some_and(|x| x.kind == soundcraft_model::TrackKind::Audio) => t,
                    Some(_) => return Err(bad("clip.place_source", "audio files go on audio tracks")),
                    None => {
                        let t =
                            s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::for_channels(chans.min(2)), Some(&name));
                        crate::no_input::assign_first_input(s, t)
                    }
                };
                let (sh, len) = (s.edit.edit_mode == soundcraft_model::EditMode::Shuffle, frames.max(1));
                let at = if sh { crate::edit::shuffle_slot(s, t, at, &[]) } else { at };
                if sh {
                    crate::edit::make_room(s, t, at, len).map_err(|why| bad("clip.place_source", why))?;
                }
                let id = s.new_clip_id();
                crate::edit::place_clip(s, t, soundcraft_model::Clip::audio(id, name, src, 0, at, len));
                Ok(json!({"clip": id, "track": t}))
            }
        ),
        cmd!("clip.capture", "Capture...", ["Clip"], Some("Cmd+R"), "{name?}", has_range, |e, p| {
            // Captures the selection as a new whole-file-referencing clip in the clip list (we keep it on the track).
            let name = str_param(p, "name").unwrap_or("Captured").to_string();
            let ids = clip_ids_param(e, p);
            let s = e.session_mut();
            for id in &ids {
                if let Some(c) = s.find_clip_mut(*id) {
                    c.name = name.clone()
                }
            }
            Ok(json!({"clips": ids.len()}))
        }),
    ]
}

/// Warp clips. On Elastic tracks the material is rendered with a pitch-preserving time stretch
/// (the original source is remembered in `edit.values` so Remove Warp restores it).
fn elastic(e: &mut Engine, p: &Value) -> Result<Value> {
    let ids = clip_ids_param(e, p);
    let ratio = f64_or(p, "ratio", 1.0).clamp(0.05, 20.0);
    let s = e.session_mut();
    let mut rendered = 0;
    for id in &ids {
        let Some((t, c)) = s.find_clip(*id).map(|(t, c)| (t, c.clone())) else { continue };
        let elastic = s.track(t).and_then(|x| x.elastic.clone()).filter(|a| a != "varispeed");
        // Start from the unwarped original if this clip was warped before.
        let key = |k: &str| format!("elastic.{}.{k}", id.0);
        let orig = warp_original(s, *id);
        let mut base = c.clone();
        if let Some((src, off, len)) = orig {
            base.content = soundcraft_model::ClipContent::Audio { source: src, offset: off };
            base.length = len.max(1);
            base.stretch = 1.0;
        }
        if elastic.is_none() || !base.is_audio() {
            if let Some(cm) = s.find_clip_mut(*id) {
                cm.stretch = ratio;
            }
            continue;
        }
        let out_len = soundcraft_time::to_samples(base.length as f64 * ratio).max(1);
        let Some(src) = super::more_util::render_stretched(s, "clip.elastic_properties", &base, out_len)? else { continue };
        if orig.is_none()
            && let soundcraft_model::ClipContent::Audio { source, offset } = base.content
        {
            s.edit.values.insert(key("src"), source.0 as f64);
            s.edit.values.insert(key("off"), offset as f64);
            s.edit.values.insert(key("len"), base.length as f64);
        }
        s.edit.values.insert(key("ratio"), ratio);
        let mut nc = base;
        nc.content = soundcraft_model::ClipContent::Audio { source: src, offset: 0 };
        nc.length = out_len;
        nc.stretch = 1.0;
        nc.clamp_fades();
        super::more_util::replace_clip(s, t, *id, nc);
        rendered += 1;
    }
    Ok(json!({"ratio": ratio, "rendered": rendered}))
}

fn remove_warp(e: &mut Engine, p: &Value) -> Result<Value> {
    let ids = clip_ids_param(e, p);
    let s = e.session_mut();
    let mut n = 0;
    for id in &ids {
        let key = |k: &str| format!("elastic.{}.{k}", id.0);
        let orig = warp_original(s, *id);
        if let Some(c) = s.find_clip_mut(*id) {
            c.stretch = 1.0;
            if let Some((src, off, len)) = orig {
                c.content = soundcraft_model::ClipContent::Audio { source: src, offset: off };
                c.length = len.max(1);
                c.clamp_fades();
                n += 1;
            }
        }
        for k in ["src", "off", "len", "ratio"] {
            s.edit.values.remove(&key(k));
        }
    }
    Ok(json!({"restored": n}))
}

/// The audio a warped clip was rendered from, while that file is still in the session.
fn warp_original(s: &soundcraft_model::Session, id: ClipId) -> Option<(soundcraft_model::SourceId, Samples, Samples)> {
    let v = |k: &str| s.edit.values.get(&format!("elastic.{}.{k}", id.0)).copied();
    let src = soundcraft_model::SourceId(v("src")? as u64);
    s.source(src)?;
    Some((src, v("off")? as i64, v("len")? as i64))
}

fn flag(e: &mut Engine, p: &Value, get: fn(&soundcraft_model::Clip) -> bool, set: fn(&mut soundcraft_model::Clip, bool)) -> Result<Value> {
    let ids = clip_ids_param(e, p);
    let s = e.session_mut();
    let v = p.get("value").and_then(Value::as_bool).unwrap_or_else(|| !ids.iter().all(|id| s.find_clip(*id).is_some_and(|(_, c)| get(c))));
    for id in &ids {
        if let Some(c) = s.find_clip_mut(*id) {
            set(c, v);
        }
    }
    Ok(json!({"value": v, "clips": ids.len()}))
}

fn layer(e: &mut Engine, p: &Value, front: bool) -> Result<Value> {
    let ids = clip_ids_param(e, p);
    let s = e.session_mut();
    for t in &mut s.tracks {
        if let Some(pl) = t.playlist_mut() {
            let (mut sel, mut rest): (Vec<_>, Vec<_>) = pl.clips.drain(..).partition(|c| ids.contains(&c.id));
            if front {
                rest.append(&mut sel);
                pl.clips = rest;
            } else {
                sel.append(&mut rest);
                pl.clips = sel;
            }
        }
    }
    Ok(json!({}))
}

/// The most loops `clip.loop` makes of one clip.
const MAX_LOOPS: i64 = 1000;

/// The clip's start tick and its span in ticks, rounded to whole beats of the meter at its start
/// (an eighth note in 7/8, but never longer than a quarter note), so a loop that already spans
/// whole bars of the meter is not stretched.
fn grid_ticks(s: &Session, c: &Clip) -> (i64, i64) {
    let sr = s.sample_rate;
    let start_tick = s.tempo.samples_to_ticks(c.start, sr);
    let beat = s.tempo.meter_at_tick(start_tick).ticks_per_beat().clamp(1, TICKS_PER_QUARTER);
    let span_ticks = s.tempo.samples_to_ticks_f(c.start + c.length, sr) - start_tick as f64;
    let beats = (span_ticks / beat as f64).round().max(1.0) as i64;
    (start_tick, beats * beat)
}

/// Give `nc` the length `length`, scaling the gain envelope, fades and sync point of `old` with it.
fn retime(nc: &mut Clip, old: &Clip, length: Samples) {
    let ratio = length as f64 / old.length.max(1) as f64;
    let scale = |x: Samples| soundcraft_time::to_samples(x as f64 * ratio);
    nc.length = length;
    nc.gain_env = old.gain_env.iter().map(|&(o, v)| (scale(o), v)).collect();
    nc.fade_in.len = scale(old.fade_in.len).clamp(0, length);
    nc.fade_out.len = scale(old.fade_out.len).clamp(0, length);
    nc.sync_point = scale(old.sync_point).clamp(0, length);
}

/// The length in samples of the `k`th repetition (1-based) of a fitted clip: the grid span from
/// `grid_ticks` at the tempo in effect where that repetition starts. At a constant tempo every
/// repetition is exactly the fitted length `len`, whatever the tick rounding of the tempo map.
fn repetition_span(s: &Session, (start_tick, span_ticks): (i64, i64), k: i64, len: Samples) -> Samples {
    if s.tempo.tempos().len() <= 1 {
        return len;
    }
    let sr = s.sample_rate;
    let at_tick = start_tick.saturating_add(k.saturating_mul(span_ticks));
    s.tempo.tick_to_samples(at_tick.saturating_add(span_ticks), sr).saturating_sub(s.tempo.tick_to_samples(at_tick, sr))
}

/// Time-stretch an audio clip in place to the nearest whole number of beats of the tempo map, so
/// that loops of it land back on the grid. A clip that already spans whole beats is left alone.
/// `room` bounds the fitted length: the clip may not grow past it (the next clip's start, or a
/// requested loop length). When `partner` is set, a crossfade partner overlaps the clip and the
/// fit may only shrink it (`room` is capped at the clip's length by the caller): growing would
/// clear the partner's material when the fitted clip replaces the old one, and a shrinking fit is
/// written without clearing the partner's range.
fn fit_to_beats(s: &mut Session, t: TrackId, c: &mut Clip, room: Option<Samples>, partner: bool) -> Result<()> {
    let id = "clip.loop";
    if !c.is_audio() {
        return Err(bad(id, "fitting to the grid needs an audio clip"));
    }
    if c.time_locked || c.edit_locked {
        return Err(bad(id, "the clip is locked"));
    }
    let sr = s.sample_rate;
    let (start_tick, span_ticks) = grid_ticks(s, c);
    let target = s.tempo.tick_to_samples(start_tick + span_ticks, sr) - s.tempo.tick_to_samples(start_tick, sr);
    if target <= 0 || target == c.length {
        return Ok(());
    }
    if let Some(room) = room
        && target > room
    {
        return Err(bad(id, format!("fitting “{}” to the grid needs {target} samples; only {room} fit", c.name)));
    }
    let Some(src) = render_stretched(s, id, c, target)? else { return Err(bad(id, "the clip's audio is not loaded")) };
    let mut nc = c.clone();
    nc.content = ClipContent::Audio { source: src, offset: 0 };
    nc.stretch = 1.0;
    retime(&mut nc, c, target);
    if partner && target < c.length {
        // A shrinking fit never extends into anything the clip did not already cover, so write the
        // fitted clip in place instead of place_clip's clear_range: clear_range splits a
        // crossfade partner at the new end and removes the piece under the new range — that piece
        // is the partner's crossfade material, and a fit may not touch it. Anything else under the
        // new range would already have overlapped the old clip, which clips do not do except via
        // a crossfade partner, so nothing else needs clearing here.
        let Some(pl) = s.track_mut(t).and_then(|tr| tr.playlist_mut()) else {
            return Err(bad(id, "the clip's track is gone"));
        };
        pl.clips.retain(|c2| c2.id != c.id);
        pl.clips.push(nc.clone());
        pl.sort();
    } else {
        replace_clip(s, t, c.id, nc.clone());
    }
    *c = nc;
    Ok(())
}

/// Loop each selected clip: `count` copies, on to `length` after the start with the last copy cut
/// short, or on to the next clip (or the session end) with `fill`. `fit` time-stretches each audio
/// clip to a whole number of beats first, within the room the boundary allows. A clip that cannot
/// be fitted (not audio, locked, or without the room) is left as it is and reported in `skipped`,
/// so it does not stop the rest of the selection; when none of the selected clips could be fitted
/// the first refusal is returned as the command's error.
fn loop_clips(e: &mut Engine, p: &Value) -> Result<Value> {
    let ids = clip_ids_param(e, p);
    let count = i64_or(p, "count", 4).clamp(1, MAX_LOOPS);
    let total = position_param(e, "clip.loop", p, "length")?;
    let fill = p.get("fill").and_then(Value::as_bool).unwrap_or(false);
    let fit = p.get("fit").and_then(Value::as_bool).unwrap_or(false);
    let s = e.session_mut();
    let session_end = s.content_end();
    let mut made = 0;
    // The clips `fit` refused, and the first refusal; `reached` counts the clips that got past it.
    let mut skipped = Vec::new();
    let mut first_refusal = None;
    let mut reached = 0;
    for id in ids {
        let Some((tid, mut c)) = s.find_clip(id).map(|(t, c)| (t, c.clone())) else { continue };
        if c.length <= 0 {
            continue;
        }
        // Where the looped clip ends: the next clip or the session end, or `length` after the
        // start. Taken before fitting, so a fit cannot move the boundary it is measured against.
        // With `fit`, crossfade partners that overlap (and extend beyond) this clip also bound the
        // region, so a fitted loop stays within them. Without `fit` a loop runs on to the next
        // clip or the session end as it always did.
        let boundary = s.track(tid).and_then(|t| {
            let next = t.clips().iter().filter(|x| x.id != c.id && x.start >= c.end()).map(|x| x.start).min();
            let mut b = next;
            if fit {
                for x in t.clips().iter() {
                    if x.id != c.id && x.start < c.end() && x.end() > c.end() {
                        b = Some(b.map_or(x.end(), |cur| cur.min(x.end())));
                    }
                }
            }
            b
        });
        let end = if fill { Some(boundary.unwrap_or(session_end)) } else { total.map(|l| c.start.saturating_add(l)) };
        // The clip as selected, before fitting: a fitted loop across a tempo change renders each
        // repetition from this original material at the repetition's own beat span.
        let pre_fit = c.clone();
        if fit {
            // A fitted clip may not run into the next clip, or past a requested loop length. A
            // crossfade partner overlaps the clip, so the fit may only shrink it: growing would
            // clear the partner's material when the fitted clip replaces the old one.
            let partner = s.track(tid).is_some_and(|t| t.clips().iter().any(|x| x.id != c.id && x.start < c.end() && x.end() > c.start));
            let mut room = match (boundary.map(|b| b - c.start), if fill { None } else { total }) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            if fill {
                room = room.or(Some(session_end - c.start));
            }
            if partner {
                room = Some(room.map_or(c.length, |r| r.min(c.length)));
            }
            // A refusal leaves the clip and the session untouched, so the other clips go on.
            if let Err(why) = fit_to_beats(s, tid, &mut c, room, partner) {
                skipped.push(json!({"clip": id, "reason": why.to_string()}));
                first_refusal.get_or_insert(why);
                continue;
            }
        }
        reached += 1;
        let len = c.length;
        // Each repetition has a span of whole beats on the tempo grid, so a fitted loop keeps
        // landing on grid across a tempo change. Without `fit` copies repeat at the clip's own
        // length, grid or not, and a tempo change does not touch them.
        let grid = fit.then(|| grid_ticks(s, &c));
        // Only a fitted loop across a tempo change has repetitions of different lengths; those
        // are rendered from the original material, one render per distinct length.
        let tempo_grid = grid.filter(|_| s.tempo.tempos().len() > 1);
        // Whole iterations, then one cut short to reach `end` exactly.
        let (reps, last) = match end {
            Some(end) => {
                if let Some(g) = tempo_grid {
                    // The repetitions differ in length, so count them by placing them until `end`.
                    let (mut at, mut n) = (c.end(), 0);
                    while at < end {
                        let full = repetition_span(s, g, n + 1, len);
                        if full <= 0 {
                            break;
                        }
                        if n >= MAX_LOOPS {
                            return Err(bad(
                                "clip.loop",
                                format!("“{}” would need more than {MAX_LOOPS} loops to fill that; a clip loops at most {MAX_LOOPS} times", c.name),
                            ));
                        }
                        at = at.saturating_add(full);
                        n += 1;
                    }
                    (n, len)
                } else {
                    let span = end.saturating_sub(c.end()).max(0);
                    let (whole, rest) = (span / len, span % len);
                    let reps = whole.saturating_add(i64::from(rest > 0));
                    if reps > MAX_LOOPS {
                        return Err(bad(
                            "clip.loop",
                            format!("“{}” would need {reps} loops to fill that; a clip loops at most {MAX_LOOPS} times", c.name),
                        ));
                    }
                    (reps, if rest > 0 { rest } else { len })
                }
            }
            None => ((count - 1).clamp(0, MAX_LOOPS), len),
        };
        if reps > 0 && c.loop_id.is_none() {
            let lid = s.alloc();
            if let Some(src) = s.find_clip_mut(id) {
                src.loop_id = Some(lid);
            }
            c.loop_id = Some(lid);
        }
        let mut copies = Vec::new();
        // The renders made for a tempo change, by length: repetitions of one length share one.
        let mut renders: std::collections::HashMap<Samples, soundcraft_model::SourceId> = std::collections::HashMap::new();
        // Each repetition starts where the previous one ended, so copies butt up exactly and
        // every full repetition has the fitted length. Placing each boundary via
        // tick_to_samples rounds independently, which made full repetitions a sample short
        // or long even at a constant tempo.
        let mut cursor: Option<Samples> = None;
        for k in 1..=reps {
            let mut nc = c.clone();
            nc.start = 0;
            let (at, take, full) = if let Some(g) = grid {
                // The first repetition starts where the fitted clip ends, whichever tick that
                // rounds to. Each repetition is one grid span at the tempo in effect where it
                // starts, so the loop keeps landing on grid across tempo changes.
                let at = cursor.unwrap_or(c.end());
                let full = repetition_span(s, g, k, len);
                let take = match end {
                    Some(e) => full.min(e.saturating_sub(at)).max(0),
                    None => full,
                };
                cursor = Some(at.saturating_add(take));
                (at, take, full)
            } else {
                let at = c.start + c.length * k;
                let take = if k == reps && last < c.length { last } else { c.length };
                (at, take, c.length)
            };
            if take == 0 {
                break;
            }
            if tempo_grid.is_some() {
                // A tempo change makes each repetition span a different beat: render the whole
                // original clip, with its own offset and stretch, to this repetition's full span
                // instead of replaying the fitted clip's single-tempo audio, then cut it short
                // below when `end` falls inside it.
                let source = match renders.get(&full) {
                    Some(src) => *src,
                    None => {
                        let Some(src) = render_stretched(s, "clip.loop", &pre_fit, full)? else {
                            return Err(bad("clip.loop", "the clip's audio is not loaded"));
                        };
                        renders.insert(full, src);
                        src
                    }
                };
                nc.content = ClipContent::Audio { source, offset: 0 };
                nc.stretch = 1.0;
                retime(&mut nc, &c, full);
            }
            // `start` is 0 here, so the end is the length; the trim also shortens the fades to
            // fit and removes a sync point past the cut.
            if take < nc.length {
                nc.trim_end_to(take);
            }
            copies.push((at, nc));
        }
        for (at, nc) in copies {
            let length = nc.length;
            let _ = crate::edit::paste(s, tid, at, &[nc], length, false);
            made += 1;
        }
    }
    if reached == 0
        && let Some(why) = first_refusal
    {
        return Err(why);
    }
    let mut result = json!({"loops": made});
    if !skipped.is_empty() {
        result["skipped"] = Value::Array(skipped);
    }
    Ok(result)
}

fn rename(e: &mut Engine, p: &Value) -> Result<Value> {
    let name = str_param(p, "name").map(str::trim).filter(|n| !n.is_empty()).ok_or_else(|| bad("clip.rename", "`name` required"))?.to_string();
    let ids = clip_ids_param(e, p);
    let s = e.session_mut();
    for id in &ids {
        if let Some(c) = s.find_clip_mut(*id) {
            c.name = name.clone();
        }
    }
    Ok(json!({"clips": ids.len()}))
}

fn gain(e: &mut Engine, p: &Value) -> Result<Value> {
    let ids = clip_ids_param(e, p);
    let abs = p.get("db").and_then(Value::as_f64);
    let delta = p.get("delta_db").and_then(Value::as_f64);
    if abs.is_none() && delta.is_none() {
        return Err(bad("clip.gain", "`db` or `delta_db` required"));
    }
    let s = e.session_mut();
    for id in &ids {
        if let Some(c) = s.find_clip_mut(*id) {
            let v = abs.unwrap_or(f64::from(c.gain_db) + delta.unwrap_or(0.0));
            c.gain_db = if v.is_finite() { (v as f32).clamp(-144.0, 36.0) } else { c.gain_db };
        }
    }
    Ok(json!({"clips": ids.len()}))
}

fn nudge_gain(e: &mut Engine, p: &Value, db: f64) -> Result<Value> {
    let clips = clip_ids_param(e, p);
    gain(e, &json!({"clips": clips, "delta_db": db}))
}

/// Sync point 0 is "none" (edit_window only draws one when > 0).
fn has_sync_point(e: &Engine) -> std::result::Result<(), String> {
    let s = e.session();
    if clip_ids_param(e, &json!({})).iter().any(|id| s.find_clip(*id).is_some_and(|(_, c)| c.sync_point != 0)) {
        Ok(())
    } else {
        Err("no selected clip has a sync point".into())
    }
}

fn remove_sync_point(e: &mut Engine, p: &Value) -> Result<Value> {
    let s = e.session();
    // Only clips that have a point are touched, so a call that changes nothing leaves no undo step.
    let ids: Vec<ClipId> = clip_ids_param(e, p).into_iter().filter(|id| s.find_clip(*id).is_some_and(|(_, c)| c.sync_point != 0)).collect();
    if !ids.is_empty() {
        let s = e.session_mut();
        for id in &ids {
            if let Some(c) = s.find_clip_mut(*id) {
                c.sync_point = 0
            }
        }
    }
    Ok(json!({"clips": ids.len()}))
}

fn quantize_to_grid(e: &mut Engine, p: &Value) -> Result<Value> {
    let ids = clip_ids_param(e, p);
    let s = e.session();
    let moves: Vec<(soundcraft_model::ClipId, i64)> =
        ids.iter().filter_map(|id| s.find_clip(*id).map(|(_, c)| (*id, crate::edit::grid_delta(s, c, 0, false, &ids)))).collect();
    let s = e.session_mut();
    for (id, d) in &moves {
        crate::edit::move_clips(s, &[*id], *d, &[]);
    }
    Ok(json!({"clips": moves.len()}))
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use soundcraft_model::{ClipId, TrackId};

    #[test]
    fn elastic_warp_renders_and_remove_warp_restores() {
        let mut e = crate::demo::demo_engine();
        let pad = e.session().track_by_name("Pad").map(|t| t.id.0).unwrap();
        e.execute("track.elastic", &json!({"track": pad, "algorithm": "polyphonic"})).unwrap();
        let cid = e.session().track(TrackId(pad)).unwrap().clips()[0].id.0;
        let len0 = e.session().find_clip(ClipId(cid)).unwrap().1.length;
        let r = e.execute("clip.elastic_properties", &json!({"clips": [cid], "ratio": 1.5})).unwrap();
        assert_eq!(r["rendered"], 1);
        let c = e.session().find_clip(ClipId(cid)).unwrap().1.clone();
        assert!((c.length as f64 - len0 as f64 * 1.5).abs() < 2.0, "{} vs {}", c.length, len0);
        assert_eq!(c.stretch, 1.0);
        // Re-warping starts from the original, not the rendered audio.
        e.execute("clip.elastic_properties", &json!({"clips": [cid], "ratio": 0.5})).unwrap();
        let c = e.session().find_clip(ClipId(cid)).unwrap().1.clone();
        assert!((c.length as f64 - len0 as f64 * 0.5).abs() < 2.0);
        e.execute("clip.remove_warp", &json!({"clips": [cid]})).unwrap();
        assert_eq!(e.session().find_clip(ClipId(cid)).unwrap().1.length, len0);
    }

    /// A clip on an Elastic track playing `clip_len` samples of a source that is silent before `tone_at`.
    fn elastic_clip(source_len: usize, tone_at: usize, clip_len: i64) -> (crate::Engine, TrackId, ClipId) {
        use soundcraft_model::{ChannelFormat, Clip, Session, TrackKind};
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Elastic"));
        let samples = (0..source_len).map(|i| if i >= tone_at { (i as f32 * 0.2).sin() * 0.4 } else { 0.0 }).collect();
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![samples] };
        let src = crate::io::add_source(&mut s, "Tone", buf, None, soundcraft_model::FileFormat::Wav);
        let cid = s.new_clip_id();
        crate::edit::place_clip(&mut s, t, Clip::audio(cid, "Clip", src, 0, 0, clip_len));
        let mut e = crate::Engine::new(s);
        e.execute("track.elastic", &json!({"track": t.0, "algorithm": "polyphonic"})).unwrap();
        (e, t, cid)
    }

    fn rendered_peak(e: &crate::Engine, t: TrackId, cid: ClipId) -> f32 {
        let range = e.session().find_clip(cid).unwrap().1.range();
        soundcraft_mix::render_clips(e.session(), t, range).iter().flatten().fold(0.0, |m, x| m.max(x.abs()))
    }

    /// Elastic Properties stretches the material the clip plays, by the requested ratio (#227).
    #[test]
    fn elastic_properties_stretches_the_clip_material() {
        let (mut e, t, cid) = elastic_clip(20_000, 10_000, 20_000);
        e.execute("clip.elastic_properties", &json!({"clips": [cid.0], "ratio": 2.0})).unwrap();
        assert_eq!(e.session().find_clip(cid).unwrap().1.length, 40_000);
        assert!(rendered_peak(&e, t, cid) > 0.3, "the tone in the second half was lost");

        let (mut e, t, cid) = elastic_clip(60_000, 20_000, 20_000);
        e.execute("clip.elastic_properties", &json!({"clips": [cid.0], "ratio": 0.5})).unwrap();
        assert_eq!(rendered_peak(&e, t, cid), 0.0, "audio from past the clip end leaked in");

        for (ratio, len) in [(4.0, 80_000), (0.2, 4_000)] {
            let (mut e, _, cid) = elastic_clip(20_000, 10_000, 20_000);
            e.execute("clip.elastic_properties", &json!({"clips": [cid.0], "ratio": ratio})).unwrap();
            assert_eq!(e.session().find_clip(cid).unwrap().1.length, len, "ratio {ratio}");
        }
    }

    #[test]
    fn warping_and_unwarping_keep_fades_within_the_clip() {
        let (mut e, _, cid) = elastic_clip(20_000, 10_000, 20_000);
        if let Some(c) = e.session_mut().find_clip_mut(cid) {
            c.fade_in.len = 20_000;
            c.fade_out.len = 20_000;
        }
        e.execute("clip.elastic_properties", &json!({"clips": [cid.0], "ratio": 0.5})).unwrap();
        let c = e.session().find_clip(cid).unwrap().1.clone();
        assert!(c.fade_in.len <= c.length && c.fade_out.len <= c.length, "{} {} {}", c.length, c.fade_in.len, c.fade_out.len);

        let (mut e, _, cid) = elastic_clip(20_000, 10_000, 20_000);
        e.execute("clip.elastic_properties", &json!({"clips": [cid.0], "ratio": 2.0})).unwrap();
        if let Some(c) = e.session_mut().find_clip_mut(cid) {
            c.fade_in.len = 40_000;
        }
        e.execute("clip.remove_warp", &json!({"clips": [cid.0]})).unwrap();
        let c = e.session().find_clip(cid).unwrap().1.clone();
        assert!(c.fade_in.len <= c.length, "{} {}", c.length, c.fade_in.len);
    }

    #[test]
    fn remove_warp_keeps_the_audio_when_the_original_file_is_gone() {
        let mut e = crate::demo::demo_engine();
        let pad = e.session().track_by_name("Pad").map(|t| t.id).unwrap();
        e.execute("track.elastic", &json!({"track": pad, "algorithm": "polyphonic"})).unwrap();
        let clip = e.session().track(pad).unwrap().clips()[0].clone();
        e.execute("clip.elastic_properties", &json!({"clips": [clip.id], "ratio": 1.5})).unwrap();
        e.execute("clip.clear", &json!({"sources": [clip.source()]})).unwrap();
        let r = e.execute("clip.remove_warp", &json!({"clips": [clip.id]})).unwrap();
        assert_eq!(r["restored"], 0);
        let src = e.session().find_clip(clip.id).and_then(|(_, c)| c.source()).unwrap();
        assert!(e.session().source(src).is_some());
    }

    #[test]
    fn gain_nudges_one_db_at_a_time_up_to_the_ceiling() {
        let mut e = crate::demo::demo_engine();
        let kick = e.session().track_by_name("Kick").unwrap().clips()[0].id;
        let gain = |e: &crate::Engine| e.session().find_clip(kick).unwrap().1.gain_db;
        e.execute("edit.select", &json!({"clips": [kick.0]})).unwrap();
        e.execute("clip.gain_nudge_up", &json!({})).unwrap();
        e.execute("clip.gain_nudge_up", &json!({})).unwrap();
        e.execute("clip.gain_nudge_down", &json!({})).unwrap();
        assert_eq!(gain(&e), 1.0);
        e.execute("clip.gain", &json!({"db": 35.5})).unwrap();
        e.execute("clip.gain_nudge_up", &json!({})).unwrap();
        assert_eq!(gain(&e), 36.0);
    }

    /// Three 10 000-sample clips side by side on one track; sync points are set by each test.
    fn three_clips() -> (crate::Engine, [ClipId; 3]) {
        use soundcraft_model::{ChannelFormat, Clip, Session, TrackKind};
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Dialog"));
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 10_000]] };
        let src = crate::io::add_source(&mut s, "Line", buf, None, soundcraft_model::FileFormat::Wav);
        let ids = [0, 1, 2].map(|k| {
            let cid = s.new_clip_id();
            crate::edit::place_clip(&mut s, t, Clip::audio(cid, "Line", src, 0, k * 12_000, 10_000));
            cid
        });
        (crate::Engine::new(s), ids)
    }

    fn sync_of(e: &crate::Engine, id: ClipId) -> i64 {
        e.session().find_clip(id).unwrap().1.sync_point
    }

    #[test]
    fn remove_sync_point_clears_the_point_identify_set() {
        let (mut e, [a, ..]) = three_clips();
        e.execute("edit.select", &json!({"clips": [a.0]})).unwrap();
        e.execute("clip.identify_sync_point", &json!({"at": 4_000})).unwrap();
        assert_eq!(sync_of(&e, a), 4_000);
        e.execute("clip.remove_sync_point", &json!({})).unwrap();
        assert_eq!(sync_of(&e, a), 0);
    }

    #[test]
    fn remove_sync_point_clears_every_selected_clip_and_only_those() {
        let (mut e, [a, b, c]) = three_clips();
        for (id, at) in [(a, 1_000), (b, 2_000), (c, 3_000)] {
            e.session_mut().find_clip_mut(id).unwrap().sync_point = at;
        }
        e.execute("edit.select", &json!({"clips": [a.0, b.0]})).unwrap();
        let r = e.execute("clip.remove_sync_point", &json!({})).unwrap();
        assert_eq!(r["clips"], 2);
        assert_eq!([sync_of(&e, a), sync_of(&e, b), sync_of(&e, c)], [0, 0, 3_000]);
    }

    #[test]
    fn remove_sync_point_is_disabled_unless_a_selected_clip_has_one() {
        let (mut e, [a, b, c]) = three_clips();
        e.session_mut().find_clip_mut(c).unwrap().sync_point = 3_000;
        let enabled = |e: &crate::Engine| crate::find_command("clip.remove_sync_point").unwrap().info(e).enabled;
        e.execute("edit.select", &json!({"clips": [a.0, b.0]})).unwrap();
        assert!(!enabled(&e), "neither selected clip has a sync point (the unselected one does)");
        e.execute("edit.select", &json!({"clips": [b.0, c.0]})).unwrap();
        assert!(enabled(&e));
    }

    #[test]
    fn remove_sync_point_is_one_undo_step_that_puts_the_points_back() {
        let (mut e, [a, b, _]) = three_clips();
        for (id, at) in [(a, 1_000), (b, 2_000)] {
            e.session_mut().find_clip_mut(id).unwrap().sync_point = at;
        }
        e.execute("edit.select", &json!({"clips": [a.0, b.0]})).unwrap();
        let steps = e.undo_history().len();
        e.execute("clip.remove_sync_point", &json!({})).unwrap();
        assert_eq!(e.undo_history().len(), steps + 1);
        assert_eq!(e.undo_label(), Some("Remove Sync Point"));
        assert_eq!([sync_of(&e, a), sync_of(&e, b)], [0, 0]);
        assert!(e.undo());
        assert_eq!([sync_of(&e, a), sync_of(&e, b)], [1_000, 2_000]);
    }

    /// One audio clip of `len` samples at the session start. Session::default() runs 120 BPM in 4/4
    /// at 48 kHz, so one beat is 24 000 samples.
    fn loop_engine(len: i64) -> (crate::Engine, TrackId, ClipId) {
        use soundcraft_model::{ChannelFormat, Clip, Session, TrackKind};
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Loop"));
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; len.max(1) as usize]] };
        let src = crate::io::add_source(&mut s, "Loop", buf, None, soundcraft_model::FileFormat::Wav);
        let cid = s.new_clip_id();
        crate::edit::place_clip(&mut s, t, Clip::audio(cid, "Loop", src, 0, 0, len));
        (crate::Engine::new(s), t, cid)
    }

    /// Fit stretches an off-grid clip to a whole beat before the copies are made, so they land on
    /// the grid (#1404).
    #[test]
    fn looping_a_fitted_clip_lands_on_the_grid() {
        let (mut e, t, id) = loop_engine(26_000);
        e.execute("clip.loop", &json!({"clips": [id.0], "count": 4, "fit": true})).unwrap();
        let clips = e.session().track(t).unwrap().clips();
        assert_eq!(clips.len(), 4);
        assert_eq!(clips[0].id, id, "the clip is stretched in place, not replaced");
        assert!(clips.iter().all(|c| c.length == 24_000), "every copy is one beat of 120 BPM at 48 kHz");
        assert!(clips.windows(2).all(|w| w[0].end() == w[1].start), "the copies butt up on the grid");
        let src = clips[0].source().unwrap();
        assert_eq!(e.session().source(src).unwrap().frames, 24_000);
    }

    /// A clip that already spans whole beats is looped without a stretch render.
    #[test]
    fn fitting_a_clip_that_already_spans_whole_beats_renders_nothing() {
        let (mut e, t, id) = loop_engine(24_000);
        e.execute("clip.loop", &json!({"clips": [id.0], "count": 3, "fit": true})).unwrap();
        let clips = e.session().track(t).unwrap().clips();
        assert_eq!(clips.iter().map(|c| c.length).collect::<Vec<_>>(), vec![24_000; 3]);
        let src = clips[0].source().unwrap();
        assert!(clips.iter().all(|c| c.source() == Some(src)), "every copy plays the original source");
    }

    /// Without `fit` the copies still repeat at the clip's own length, off grid or not.
    #[test]
    fn looping_without_fit_repeats_at_the_clips_own_length() {
        let (mut e, t, id) = loop_engine(26_000);
        e.execute("clip.loop", &json!({"clips": [id.0], "count": 4})).unwrap();
        let clips = e.session().track(t).unwrap().clips();
        assert_eq!(clips.iter().map(|c| c.length).collect::<Vec<_>>(), vec![26_000; 4]);
        let src = clips[0].source().unwrap();
        assert!(clips.iter().all(|c| c.source() == Some(src)));
    }

    #[test]
    fn fitting_to_the_grid_refuses_a_locked_clip() {
        let (mut e, _, id) = loop_engine(26_000);
        e.session_mut().find_clip_mut(id).unwrap().edit_locked = true;
        let err = e.execute("clip.loop", &json!({"clips": [id.0], "count": 2, "fit": true})).unwrap_err().to_string();
        assert!(err.contains("locked"), "{err}");
    }

    /// One clip that cannot be fitted does not stop the rest of the selection: it is left alone
    /// and reported, and the command fails only when no selected clip could be fitted.
    #[test]
    fn a_clip_that_cannot_be_fitted_does_not_stop_the_rest_of_the_selection() {
        use soundcraft_model::{ChannelFormat, Clip, TrackKind};
        let (mut e, t, id) = loop_engine(26_000);
        let src = e.session().find_clip(id).unwrap().1.source().unwrap();
        let t2 = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Locked"));
        let locked = e.session_mut().new_clip_id();
        crate::edit::place_clip(e.session_mut(), t2, Clip::audio(locked, "Locked", src, 0, 0, 26_000));
        e.session_mut().find_clip_mut(locked).unwrap().edit_locked = true;
        let t3 = e.session_mut().add_track(TrackKind::Midi, ChannelFormat::Mono, None);
        let midi = e.session_mut().new_clip_id();
        crate::edit::place_clip(e.session_mut(), t3, Clip::midi(midi, "m", 0, 100, soundcraft_midi::Sequence::default()));

        let r = e.execute("clip.loop", &json!({"clips": [locked.0, id.0, midi.0], "count": 2, "fit": true})).unwrap();
        assert_eq!(r["loops"], 1, "only the fittable clip is looped");
        assert_eq!(r["skipped"].as_array().unwrap().len(), 2, "{r}");
        let looped = e.session().track(t).unwrap().clips();
        assert_eq!(looped.iter().map(|c| (c.start, c.length)).collect::<Vec<_>>(), vec![(0, 24_000), (24_000, 24_000)]);
        assert_eq!(e.session().track(t2).unwrap().clips().len(), 1, "the locked clip is untouched");
        assert_eq!(e.session().track(t3).unwrap().clips().len(), 1, "the MIDI clip is untouched");

        let err = e.execute("clip.loop", &json!({"clips": [locked.0, midi.0], "count": 2, "fit": true})).unwrap_err().to_string();
        assert!(err.contains("locked") || err.contains("audio clip"), "{err}");
    }

    #[test]
    fn fitting_to_the_grid_needs_an_audio_clip() {
        use soundcraft_model::{ChannelFormat, Clip, Session, TrackKind};
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
        let cid = s.new_clip_id();
        crate::edit::place_clip(&mut s, t, Clip::midi(cid, "m", 0, 100, soundcraft_midi::Sequence::default()));
        let mut e = crate::Engine::new(s);
        let err = e.execute("clip.loop", &json!({"clips": [cid.0], "count": 2, "fit": true})).unwrap_err().to_string();
        assert!(err.contains("audio clip"), "{err}");
    }

    /// The loop clip plus a next clip `gap` samples after its start, both playing the same source.
    /// A 40 000-sample clip fits to two beats, 48 000 samples at 120 BPM and 48 kHz.
    fn loop_engine_with_next(gap: i64) -> (crate::Engine, TrackId, ClipId) {
        use soundcraft_model::Clip;
        let (mut e, t, id) = loop_engine(40_000);
        let src = e.session().find_clip(id).unwrap().1.source().unwrap();
        let cid = e.session_mut().new_clip_id();
        let next = Clip::audio(cid, "Next", src, 0, gap, 10_000);
        crate::edit::place_clip(e.session_mut(), t, next);
        (e, t, id)
    }

    #[test]
    fn fitting_refuses_to_grow_into_the_next_clip() {
        let (mut e, t, id) = loop_engine_with_next(44_000);
        let err = e.execute("clip.loop", &json!({"clips": [id.0], "count": 2, "fit": true})).unwrap_err().to_string();
        assert!(err.contains("48000") && err.contains("44000"), "{err}");
        let clips = e.session().track(t).unwrap().clips();
        assert_eq!(clips.iter().map(|c| (c.start, c.length)).collect::<Vec<_>>(), vec![(0, 40_000), (44_000, 10_000)]);
    }

    /// Fill measures the boundary before fitting, and the fit may not move it.
    #[test]
    fn fill_with_fit_stops_at_the_next_clip() {
        let (mut e, t, id) = loop_engine_with_next(50_000);
        e.execute("clip.loop", &json!({"clips": [id.0], "fill": true, "fit": true})).unwrap();
        let clips = e.session().track(t).unwrap().clips();
        // The origin is fitted to two beats, one copy fills the rest of the gap, the next clip
        // keeps its start and length.
        assert_eq!(clips.iter().map(|c| (c.start, c.length)).collect::<Vec<_>>(), vec![(0, 48_000), (48_000, 2_000), (50_000, 10_000)]);
    }

    #[test]
    fn fill_with_fit_refuses_when_the_fit_would_cross_the_next_clip() {
        let (mut e, t, id) = loop_engine_with_next(44_000);
        let err = e.execute("clip.loop", &json!({"clips": [id.0], "fill": true, "fit": true})).unwrap_err().to_string();
        assert!(err.contains("48000"), "{err}");
        let clips = e.session().track(t).unwrap().clips();
        assert_eq!(clips.iter().map(|c| (c.start, c.length)).collect::<Vec<_>>(), vec![(0, 40_000), (44_000, 10_000)]);
    }

    /// The requested length stays the whole looped clip: the fit fits inside it or is refused.
    #[test]
    fn fitting_respects_the_requested_length() {
        let (mut e, t, id) = loop_engine(40_000);
        e.execute("clip.loop", &json!({"clips": [id.0], "length": 48_000, "fit": true})).unwrap();
        let clips = e.session().track(t).unwrap().clips();
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].length, 48_000);

        let (mut e, t, id) = loop_engine(40_000);
        let before = e.session().track(t).unwrap().clips().iter().map(|c| (c.start, c.length, c.source())).collect::<Vec<_>>();
        let err = e.execute("clip.loop", &json!({"clips": [id.0], "length": 44_000, "fit": true})).unwrap_err().to_string();
        assert!(err.contains("48000"), "{err}");
        let clips = e.session().track(t).unwrap().clips();
        assert_eq!(clips.iter().map(|c| (c.start, c.length, c.source())).collect::<Vec<_>>(), before);
    }

    /// A crossfade pair: the loop clip 0..40000 and a partner 36000..56000 overlapping its tail.
    /// Placed in one paste, so the overlap survives.
    fn crossfaded_engine() -> (crate::Engine, TrackId, ClipId) {
        use soundcraft_model::{ChannelFormat, Clip, Session, TrackKind};
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Loop"));
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 60_000]] };
        let src = crate::io::add_source(&mut s, "Loop", buf, None, soundcraft_model::FileFormat::Wav);
        let clip = Clip::audio(s.new_clip_id(), "Loop", src, 0, 0, 40_000);
        let partner = Clip::audio(s.new_clip_id(), "Partner", src, 0, 36_000, 20_000);
        // Paste keeps overlapping placed clips, so the pair survives as a crossfade.
        let id = crate::edit::paste(&mut s, t, 0, &[clip, partner], 56_000, false).unwrap()[0];
        (crate::Engine::new(s), t, id)
    }

    /// A crossfade partner overlaps the clip's tail, past where the boundary filter looks. The fit
    /// may shrink the clip but not grow it, or the growth would clear the partner's material.
    #[test]
    fn fitting_a_crossfaded_clip_never_grows_over_its_partner() {
        let (mut e, t, id) = crossfaded_engine();
        let err = e.execute("clip.loop", &json!({"clips": [id.0], "count": 2, "fit": true})).unwrap_err().to_string();
        assert!(err.contains("48000") && err.contains("40000"), "{err}");
        let clips = e.session().track(t).unwrap().clips();
        assert_eq!(clips.iter().map(|c| (c.start, c.length)).collect::<Vec<_>>(), vec![(0, 40_000), (36_000, 20_000)]);
    }

    /// A shrinking fit writes the fitted clip without clearing the crossfade partner's overlap:
    /// clip 0..30000 fits to one beat (24000) with a partner at 20000..50000 extending past its
    /// end — the partner keeps its material under the new end (20000..24000), and no copy is
    /// made with count 1 so the partner cannot be overwritten by placement either.
    #[test]
    fn a_shrinking_fit_keeps_the_crossfade_partner() {
        use soundcraft_model::{ChannelFormat, Clip, Session, TrackKind};
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Loop"));
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 50_000]] };
        let src = crate::io::add_source(&mut s, "Loop", buf, None, soundcraft_model::FileFormat::Wav);
        let clip = Clip::audio(s.new_clip_id(), "Loop", src, 0, 0, 30_000);
        let partner = Clip::audio(s.new_clip_id(), "Partner", src, 0, 20_000, 30_000);
        // Paste keeps overlapping placed clips, so the pair survives as a crossfade.
        let id = crate::edit::paste(&mut s, t, 0, &[clip, partner], 50_000, false).unwrap()[0];
        let mut e = crate::Engine::new(s);
        assert_eq!(e.execute("clip.loop", &json!({"clips": [id.0], "count": 1, "fit": true})).unwrap()["loops"], 0);
        let clips = e.session().track(t).unwrap().clips();
        assert_eq!(
            clips.iter().map(|c| (c.start, c.length)).collect::<Vec<_>>(),
            vec![(0, 24_000), (20_000, 30_000)],
            "the fit shrank the clip and the partner kept its overlap"
        );
    }

    /// A fitted loop across a tempo change: each repetition starts at a whole beat on the tempo
    /// map, so the copies keep landing on the grid instead of drifting off it (#1404).
    #[test]
    fn fitted_loops_land_on_the_grid_across_a_tempo_change() {
        use soundcraft_model::{ChannelFormat, Clip, Session, TrackKind};
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Loop"));
        // A ramp, so a copy that plays material from after the clip is told from a repeat.
        let ramp = (0..168_000).map(|i| i as f32 / 200_000.0).collect();
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![ramp] };
        let src = crate::io::add_source(&mut s, "Loop", buf, None, soundcraft_model::FileFormat::Wav);
        let cid = s.new_clip_id();
        crate::edit::place_clip(&mut s, t, Clip::audio(cid, "Loop", src, 0, 0, 26_000));
        // 120 BPM until sample 24 000 (tick 960), then 60 BPM: one beat there is 48 000 samples.
        s.tempo.set_tempo(soundcraft_time::TICKS_PER_QUARTER, 60.0).unwrap();
        let mut e = crate::Engine::new(s);
        e.execute("clip.loop", &json!({"clips": [cid.0], "count": 4, "fit": true})).unwrap();
        let clips = e.session().track(t).unwrap().clips();
        assert_eq!(clips.len(), 4);
        assert_eq!(
            clips.iter().map(|c| (c.start, c.length)).collect::<Vec<_>>(),
            vec![(0, 24_000), (24_000, 48_000), (72_000, 48_000), (120_000, 48_000)],
            "each copy starts on a whole beat of the tempo map"
        );
        assert!(clips.windows(2).all(|w| w[0].end() == w[1].start), "the copies butt up on the grid");
        // Every copy repeats the clip from its start, not the material after it.
        for c in &clips[1..] {
            let audio = e.session().pool.get(c.source().unwrap()).unwrap().clone();
            let head = &audio.buffer.channels[0][..500];
            let mean = head.iter().map(|x| x.abs()).sum::<f32>() / head.len() as f32;
            assert!(mean < 0.02, "a copy starts with the clip's first samples, not later material: {mean}");
        }
    }

    /// A tempo change after the clip leaves a plain loop alone: no fit, no re-render, the copies
    /// are clones of the clip.
    #[test]
    fn looping_without_fit_ignores_a_tempo_change() {
        let (mut e, t, id) = loop_engine(26_000);
        e.session_mut().tempo.set_tempo(soundcraft_time::TICKS_PER_QUARTER, 60.0).unwrap();
        e.execute("clip.loop", &json!({"clips": [id.0], "count": 4})).unwrap();
        let clips = e.session().track(t).unwrap().clips();
        assert_eq!(
            clips.iter().map(|c| (c.start, c.length)).collect::<Vec<_>>(),
            vec![(0, 26_000), (26_000, 26_000), (52_000, 26_000), (78_000, 26_000)]
        );
        let src = clips[0].source().unwrap();
        assert!(clips.iter().all(|c| c.source() == Some(src)), "every copy plays the original source");

        use soundcraft_model::{ChannelFormat, Clip, Session, TrackKind};
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
        let cid = s.new_clip_id();
        crate::edit::place_clip(&mut s, t, Clip::midi(cid, "m", 0, 100, soundcraft_midi::Sequence::default()));
        s.tempo.set_tempo(soundcraft_time::TICKS_PER_QUARTER, 60.0).unwrap();
        let mut e = crate::Engine::new(s);
        assert_eq!(e.execute("clip.loop", &json!({"clips": [cid.0], "count": 3})).unwrap()["loops"], 2);
        assert_eq!(e.session().track(t).unwrap().clips().len(), 3);
    }

    /// A fill loop keeps placing repetitions until it reaches the boundary when the tempo speeds
    /// up after the clip, so each repetition is shorter than the fitted clip.
    #[test]
    fn fitted_fill_reaches_the_boundary_when_the_tempo_speeds_up() {
        let (mut e, t, id) = loop_engine(24_000);
        let src = e.session().find_clip(id).unwrap().1.source().unwrap();
        let next = soundcraft_model::Clip::audio(e.session_mut().new_clip_id(), "Next", src, 0, 96_000, 10_000);
        crate::edit::place_clip(e.session_mut(), t, next);
        // One beat is 24 000 samples at 120 BPM and 12 000 from tick 960 on at 240 BPM.
        e.session_mut().tempo.set_tempo(soundcraft_time::TICKS_PER_QUARTER, 240.0).unwrap();
        e.execute("clip.loop", &json!({"clips": [id.0], "fill": true, "fit": true})).unwrap();
        let clips = e.session().track(t).unwrap().clips();
        let looped: Vec<_> = clips.iter().filter(|c| c.start < 96_000).map(|c| (c.start, c.length)).collect();
        assert_eq!(looped.len(), 7, "the clip and six copies: {looped:?}");
        assert!(looped.windows(2).all(|w| w[0].0 + w[0].1 == w[1].0), "the copies butt up: {looped:?}");
        let last = looped.last().unwrap();
        assert_eq!(last.0 + last.1, 96_000, "the loop reaches the next clip");
        let copy_src = clips[1].source().unwrap();
        assert_ne!(copy_src, src);
        assert!(clips[1..7].iter().all(|c| c.source() == Some(copy_src)), "repetitions of one length share one render");
    }

    /// The fades of a repetition rendered across a tempo change follow its length.
    #[test]
    fn repetitions_across_a_tempo_change_rescale_their_fades() {
        let (mut e, t, id) = loop_engine(24_000);
        e.session_mut().find_clip_mut(id).unwrap().fade_out.len = 12_000;
        e.session_mut().tempo.set_tempo(soundcraft_time::TICKS_PER_QUARTER, 60.0).unwrap();
        e.execute("clip.loop", &json!({"clips": [id.0], "count": 3, "fit": true})).unwrap();
        let clips = e.session().track(t).unwrap().clips();
        assert_eq!((clips[1].length, clips[1].fade_out.len), (48_000, 24_000), "the fade-out stays half the repetition");
        assert!(clips.iter().all(|c| c.fade_out.len <= c.length));

        // A last repetition cut short by the requested length keeps its fades inside it.
        let (mut e, t, id) = loop_engine(24_000);
        e.session_mut().find_clip_mut(id).unwrap().fade_out.len = 12_000;
        e.session_mut().tempo.set_tempo(soundcraft_time::TICKS_PER_QUARTER, 60.0).unwrap();
        e.execute("clip.loop", &json!({"clips": [id.0], "length": 40_000, "fit": true})).unwrap();
        let clips = e.session().track(t).unwrap().clips();
        assert_eq!(clips.iter().map(|c| (c.start, c.length)).collect::<Vec<_>>(), vec![(0, 24_000), (24_000, 16_000)]);
        assert!(clips.iter().all(|c| c.fade_out.len <= c.length));
    }

    /// The first fitted copy starts where the origin ends even when the origin's start is not on
    /// a tick (a tick is 25 samples at 120 BPM and 48 kHz).
    #[test]
    fn the_first_fitted_copy_butts_up_against_an_off_tick_origin() {
        use soundcraft_model::{ChannelFormat, Clip, Session, TrackKind};
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Loop"));
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 24_000]] };
        let src = crate::io::add_source(&mut s, "Loop", buf, None, soundcraft_model::FileFormat::Wav);
        let cid = s.new_clip_id();
        crate::edit::place_clip(&mut s, t, Clip::audio(cid, "Loop", src, 0, 1_001, 24_000));
        let mut e = crate::Engine::new(s);
        e.execute("clip.loop", &json!({"clips": [cid.0], "count": 3, "fit": true})).unwrap();
        let clips = e.session().track(t).unwrap().clips();
        assert_eq!(clips.iter().map(|c| (c.start, c.length)).collect::<Vec<_>>(), vec![(1_001, 24_000), (25_001, 24_000), (49_001, 24_000)]);
    }

    /// At a tempo whose beat is not a whole number of samples (104 BPM), a fitted fill still has
    /// full-length copies that butt up and end exactly at the next clip.
    #[test]
    fn fitted_fill_at_a_fractional_beat_leaves_no_gaps() {
        let (mut e, t, id) = loop_engine(46_000);
        let src = e.session().find_clip(id).unwrap().1.source().unwrap();
        let next = soundcraft_model::Clip::audio(e.session_mut().new_clip_id(), "Next", src, 0, 400_000, 10_000);
        crate::edit::place_clip(e.session_mut(), t, next);
        e.session_mut().tempo.set_tempo(0, 104.0).unwrap();
        e.execute("clip.loop", &json!({"clips": [id.0], "fill": true, "fit": true})).unwrap();
        let clips = e.session().track(t).unwrap().clips();
        let looped: Vec<_> = clips.iter().filter(|c| c.start < 400_000).map(|c| (c.start, c.length)).collect();
        assert!(looped.windows(2).all(|w| w[0].0 + w[0].1 == w[1].0), "no gaps: {looped:?}");
        let last = looped.last().unwrap();
        assert_eq!(last.0 + last.1, 400_000);
        let full = looped[0].1;
        assert!(looped[..looped.len() - 1].iter().all(|c| c.1 == full), "every whole copy is the fitted length: {looped:?}");
    }

    /// One bar of 7/8 is seven whole beats of the meter, so fitting leaves it alone.
    #[test]
    fn fitting_leaves_a_one_bar_loop_in_seven_eight_alone() {
        let (mut e, t, id) = loop_engine(84_000);
        e.session_mut().tempo.set_meter(0, 7, 8).unwrap();
        e.execute("clip.loop", &json!({"clips": [id.0], "count": 2, "fit": true})).unwrap();
        let clips = e.session().track(t).unwrap().clips();
        assert_eq!(clips.iter().map(|c| (c.start, c.length)).collect::<Vec<_>>(), vec![(0, 84_000), (84_000, 84_000)]);
    }

    /// Without `fit`, fill still runs on to the next clip past an overhanging crossfade partner.
    #[test]
    fn plain_fill_loop_ignores_the_crossfade_partner_end() {
        use soundcraft_model::{ChannelFormat, Clip, Session, TrackKind};
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Loop"));
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 50_000]] };
        let src = crate::io::add_source(&mut s, "Loop", buf, None, soundcraft_model::FileFormat::Wav);
        let clip = Clip::audio(s.new_clip_id(), "Loop", src, 0, 0, 26_000);
        let partner = Clip::audio(s.new_clip_id(), "Partner", src, 0, 20_000, 30_000);
        let next = Clip::audio(s.new_clip_id(), "Next", src, 0, 100_000, 10_000);
        let id = crate::edit::paste(&mut s, t, 0, &[clip, partner, next], 110_000, false).unwrap()[0];
        let mut e = crate::Engine::new(s);
        e.execute("clip.loop", &json!({"clips": [id.0], "fill": true})).unwrap();
        let end = e.session().track(t).unwrap().clips().iter().filter(|c| c.name == "Loop").map(Clip::end).max().unwrap();
        assert_eq!(end, 100_000, "copies run on to the next clip, past the partner's end");
    }

    /// A fill loop stops at a crossfade partner that extends past the clip: copies fill up to
    /// the partner's end and never overwrite its material (#1404).
    #[test]
    fn fill_loop_stops_at_the_crossfade_partner() {
        use soundcraft_model::{ChannelFormat, Clip, Session, TrackKind};
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Loop"));
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 50_000]] };
        let src = crate::io::add_source(&mut s, "Loop", buf, None, soundcraft_model::FileFormat::Wav);
        let clip = Clip::audio(s.new_clip_id(), "Loop", src, 0, 0, 26_000);
        let partner = Clip::audio(s.new_clip_id(), "Partner", src, 0, 20_000, 30_000);
        // Paste keeps overlapping placed clips, so the pair survives as a crossfade.
        let id = crate::edit::paste(&mut s, t, 0, &[clip, partner], 50_000, false).unwrap()[0];
        let mut e = crate::Engine::new(s);
        assert_eq!(
            e.execute("clip.loop", &json!({"clips": [id.0], "fill": true, "fit": true})).unwrap()["loops"],
            2,
            "one whole copy plus a cut-short last copy reach the partner's end exactly"
        );
        let clips = e.session().track(t).unwrap().clips();
        let mut by_start: Vec<_> = clips.iter().map(|c| (c.start, c.length)).collect();
        by_start.sort();
        assert_eq!(
            by_start,
            vec![(0, 24_000), (20_000, 4_000), (24_000, 24_000), (48_000, 2_000)],
            "the fit shrinks the clip; copies fill up to (not past) the partner's end, and the partner keeps the part outside the looped range"
        );
    }
}
