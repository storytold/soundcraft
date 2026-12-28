//! Clip menu commands.
use super::{CommandSpec, always, bad, clip_ids_param, f64_or, has_range, has_selection, i64_or, position_param, str_param, track_param};
use soundcraft_model::ClipId;
use soundcraft_time::{Range, Samples};

use crate::{Engine, Result, cmd};
use serde_json::{Value, json};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!("clip.edit_lock", "Edit Lock/Unlock", ["Clip"], Some("Cmd+L"), "{clips?}", has_selection, |e, p| flag(
            e,
            "clip.edit_lock",
            p,
            |c| c.edit_locked,
            |c, v| c.edit_locked = v
        )),
        cmd!("clip.time_lock", "Time Lock/Unlock", ["Clip"], Some("Ctrl+Alt+L"), "{clips?}", has_selection, |e, p| flag(
            e,
            "clip.time_lock",
            p,
            |c| c.time_locked,
            |c, v| c.time_locked = v
        )),
        cmd!("clip.send_to_back", "Send to Back", ["Clip"], Some("Alt+Shift+B"), "{clips?}", has_selection, |e, p| layer(
            e,
            "clip.send_to_back",
            p,
            false
        )),
        cmd!("clip.bring_to_front", "Bring to Front", ["Clip"], Some("Alt+Shift+F"), "{clips?}", has_selection, |e, p| layer(
            e,
            "clip.bring_to_front",
            p,
            true
        )),
        cmd!("clip.rating", "Rating", ["Clip", "Rating"], Some("Cmd+Alt+0-5"), "{clips?, rating: 0..5}", has_selection, |e, p| {
            let ids = clip_ids_param(e, "clip.rating", p)?;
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
            let ids = clip_ids_param(e, "clip.group", p)?;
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
            let ids = clip_ids_param(e, "clip.ungroup", p)?;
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
            "{clips?, count?: n, length?: samples, fill?: bool}: count is the clip plus its loops; length is the whole looped clip, with the last loop cut short to fit; fill loops up to the next clip on the track, or else to the session end",
            has_selection,
            loop_clips
        ),
        cmd!("clip.rename", "Rename...", ["Clip"], Some("Cmd+Alt+Shift+R"), "{clip?, name}", has_selection, rename),
        cmd!("clip.gain", "Clip Gain", [], None, "{clips?, db | delta_db}", has_selection, gain),
        cmd!(
            "clip.gain_point",
            "Set Clip Gain Breakpoint",
            [],
            None,
            "{clip?, at, db, from?, anchor?: true}: at is a session position inside the clip; db is the gain line's level there (the clip gain plus the point), -144..+36; from moves the point at that position to `at` instead of adding one; on a flat line, anchor first puts points at the clip's start and end at its level, so the new point shapes only its part of the clip",
            always,
            gain_point
        ),
        cmd!(
            "clip.gain_point_remove",
            "Remove Clip Gain Breakpoint",
            [],
            None,
            "{clip?, at}: at is the session position of the point to remove",
            always,
            gain_point_remove
        ),
        cmd!("clip.gain_nudge_up", "Nudge Clip Gain Up", [], Some("Ctrl+Shift+Up"), "{clips?}", has_selection, |e, p| nudge_gain(
            e,
            "clip.gain_nudge_up",
            p,
            1.0
        )),
        cmd!("clip.gain_nudge_down", "Nudge Clip Gain Down", [], Some("Ctrl+Shift+Down"), "{clips?}", has_selection, |e, p| nudge_gain(
            e,
            "clip.gain_nudge_down",
            p,
            -1.0
        )),
        cmd!("clip.gain_render", "Render", ["Clip", "Clip Gain"], None, "{clips?}", has_selection, |e, p| {
            let ids = clip_ids_param(e, "clip.gain_render", p)?;
            let mut n = 0;
            for id in &ids {
                if crate::io::render_clip_gain(e, "clip.gain_render", *id, false)? {
                    n += 1
                }
            }
            if n == 0 && ids.iter().any(|id| soundcraft_mix::clip_gain_bypassed(e.session(), *id)) {
                return Err(bad("clip.gain_render", "the clip gain is bypassed, so there is nothing to render"));
            }
            Ok(json!({"rendered": n}))
        }),
        cmd!(
            "clip.gain_bypass",
            "Bypass",
            ["Clip", "Clip Gain"],
            None,
            "{clips?, value?} — bypass the clips' gain but keep it, or make it count again; value is true or false, left out to toggle",
            has_selection,
            gain_bypass
        ),
        cmd!("clip.identify_sync_point", "Identify Sync Point", ["Clip"], Some("Cmd+,"), "{clip?, at?}", has_selection, |e, p| {
            let at = position_param(e, "clip.identify_sync_point", p, "at")?.unwrap_or(e.session().edit.selection.start);
            let ids = clip_ids_param(e, "clip.identify_sync_point", p)?;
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
            let ids = clip_ids_param(e, "clip.color", p)?;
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
            "{clips?, ratio?: 1.0} — on Elastic Audio tracks (polyphonic/rhythmic/monophonic/x-form) the stretch is rendered pitch-preserving, a ratio at which the given clips would cover each other is refused, and a clip whose audio is missing stays as it is and counts as `skipped`; elsewhere it is varispeed",
            has_selection,
            elastic
        ),
        cmd!("clip.remove_warp", "Remove Warp", ["Clip"], None, "{clips?}", has_selection, remove_warp),
        cmd!(
            "clip.place_source",
            "Place Audio File",
            [],
            None,
            "{source: id, track?: id|name of an audio track with at least the file's channels (default: a new track), at?: position}",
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
                if let Some(why) = track.and_then(|t| crate::edit::source_refusal(e.session(), src, t)) {
                    return Err(bad("clip.place_source", why));
                }
                let s = e.session_mut();
                let t = match track {
                    Some(t) => t,
                    None => {
                        let t = s.add_track(soundcraft_model::TrackKind::Audio, crate::io::new_track_format(chans), Some(&name));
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
            let ids = clip_ids_param(e, "clip.capture", p)?;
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
    let ids = clip_ids_param(e, "clip.elastic_properties", p)?;
    let ratio = f64_or(p, "ratio", 1.0).clamp(0.05, 20.0);
    refuse_covered_clips(e.session(), &ids, ratio)?;
    let folder = crate::io::RenderFolder::for_session(e);
    let s = e.session_mut();
    let mut rendered = 0;
    let mut skipped = 0;
    for id in &ids {
        let Some((t, c)) = s.find_clip(*id).map(|(t, c)| (t, c.clone())) else { continue };
        let elastic = s.track(t).and_then(|x| x.elastic.clone()).filter(|a| a != "varispeed");
        // Start from the unwarped original if this clip was warped before.
        let key = |k: &str| format!("elastic.{}.{k}", id.0);
        let orig = warp_original(s, *id);
        let mut base = c.clone();
        if let Some(orig) = orig {
            orig.put_back(&mut base);
        }
        if elastic.is_none() || !base.is_audio() {
            if let Some(cm) = s.find_clip_mut(*id) {
                cm.stretch = ratio;
            }
            continue;
        }
        let out_len = soundcraft_time::to_samples(base.length as f64 * ratio).max(1);
        let Some(src) = super::more_util::render_stretched(s, folder.as_ref(), "clip.elastic_properties", &base, out_len)? else {
            skipped += 1;
            continue;
        };
        if orig.is_none()
            && let soundcraft_model::ClipContent::Audio { source, offset } = base.content
        {
            s.edit.values.insert(key("src"), source.0 as f64);
            s.edit.values.insert(key("off"), offset as f64);
            s.edit.values.insert(key("len"), base.length as f64);
            s.edit.values.insert(key("stretch"), base.stretch);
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
    Ok(json!({"ratio": ratio, "rendered": rendered, "skipped": skipped}))
}

/// Refuses a `ratio` at which one of the clips `ids`, stretched from its start, would cover another of them. [`elastic`]
/// replaces them one after the other, in this order, and each overwrites what it covers, stretched already or not.
fn refuse_covered_clips(s: &soundcraft_model::Session, ids: &[ClipId], ratio: f64) -> Result<()> {
    /// Where a clip is now and once `elastic` has been at it: the same place, unless it is `rendered`.
    struct Stretch {
        id: ClipId,
        track: soundcraft_model::TrackId,
        was: Range,
        to: Range,
        rendered: bool,
    }
    let stretch = |id: &ClipId| {
        let (track, c) = s.find_clip(*id)?;
        let (source, len) = warp_original(s, *id).map_or((c.source(), c.length), |orig| (Some(orig.source), orig.length));
        let elastic = s.track(track)?.elastic.as_deref().is_some_and(|a| a != "varispeed");
        let rendered = elastic && source.is_some_and(|src| s.pool.get(src).is_some());
        let len = if rendered { soundcraft_time::to_samples(len as f64 * ratio).max(1) } else { c.length };
        Some(Stretch { id: *id, track, was: c.range(), to: Range::new(c.start, c.start.saturating_add(len)), rendered })
    };
    let clips: Vec<Stretch> = ids.iter().filter_map(stretch).collect();
    let covers_another = |(turn, c): (usize, &Stretch)| {
        clips.iter().enumerate().filter(|(_, other)| other.track == c.track && other.id != c.id).any(|(i, other)| {
            let there = if i < turn { other.to } else { other.was };
            c.to.overlaps(&there) && !super::more_util::keeps_crossfade(there, c.was, c.to)
        })
    };
    if clips.iter().enumerate().filter(|(_, c)| c.rendered).any(covers_another) {
        return Err(bad("clip.elastic_properties", "the stretched clips would cover each other; use a smaller ratio, or move them apart first"));
    }
    Ok(())
}

fn remove_warp(e: &mut Engine, p: &Value) -> Result<Value> {
    let ids = clip_ids_param(e, "clip.remove_warp", p)?;
    let s = e.session_mut();
    let mut n = 0;
    for id in &ids {
        let key = |k: &str| format!("elastic.{}.{k}", id.0);
        let orig = warp_original(s, *id);
        // Without a rendered warp there is only the speed that Elastic Properties sets on a track without Elastic Audio.
        // The stretch of a conformed clip belongs to its length: the clip would lose audio without it.
        let conformed = s.edit.values.contains_key(&format!("clip.bpm.{}", id.0));
        let speed_only = !conformed && s.find_clip(*id).is_some_and(|(t, _)| !renders_warps(s, t));
        if let Some(c) = s.find_clip_mut(*id) {
            if let Some(orig) = orig {
                orig.put_back(c);
                c.clamp_fades();
                n += 1;
            } else if speed_only {
                c.stretch = 1.0;
            }
        }
        for k in ["src", "off", "len", "stretch", "ratio"] {
            s.edit.values.remove(&key(k));
        }
    }
    Ok(json!({"restored": n}))
}

/// Whether warping a clip on track `t` renders its audio. Otherwise only the clip's speed changes.
fn renders_warps(s: &soundcraft_model::Session, t: soundcraft_model::TrackId) -> bool {
    s.track(t).and_then(|x| x.elastic.as_deref()).is_some_and(|a| a != "varispeed")
}

/// What a clip played before its first warp.
#[derive(Clone, Copy)]
pub(super) struct WarpOriginal {
    pub(super) source: soundcraft_model::SourceId,
    offset: Samples,
    length: Samples,
    /// How much Conform to Tempo had stretched the clip by then: `length` holds `length / stretch` samples of the file.
    stretch: f64,
}

impl WarpOriginal {
    fn put_back(self, c: &mut soundcraft_model::Clip) {
        c.content = soundcraft_model::ClipContent::Audio { source: self.source, offset: self.offset };
        c.length = self.length;
        c.stretch = self.stretch;
    }
}

/// The audio a warped clip was rendered from, while that file is still in the session.
pub(super) fn warp_original(s: &soundcraft_model::Session, id: ClipId) -> Option<WarpOriginal> {
    let v = |k: &str| s.edit.values.get(&format!("elastic.{}.{k}", id.0)).copied();
    let source = soundcraft_model::SourceId(v("src")? as u64);
    s.source(source)?;
    // Sessions saved before the stretch was recorded don't have it.
    let stretch = v("stretch").filter(|x| x.is_finite() && *x > 0.0).unwrap_or(1.0);
    Some(WarpOriginal { source, offset: v("off")? as i64, length: (v("len")? as i64).max(1), stretch })
}

/// The ratio `clip.elastic_properties` would be given to leave clip `id` as fast as it is, within the range the command
/// takes. As long too, unless a warped clip was trimmed, split or fitted since: the command renders all of the audio
/// before the warp. Neither is certain for a clip conformed to the tempo both before and after its first warp: Conform to
/// Tempo goes on from the length it recorded the first time. None when it isn't an audio clip.
pub fn elastic_ratio(s: &soundcraft_model::Session, id: ClipId) -> Option<f64> {
    let (t, c) = s.find_clip(id).filter(|(_, c)| c.is_audio())?;
    let stretch = if c.stretch.is_finite() && c.stretch > 0.0 { c.stretch } else { 1.0 };
    let ratio = if !renders_warps(s, t) {
        stretch
    } else if warp_original(s, id).is_some() {
        // Counted from the audio before the warp; Conform to Tempo may have stretched the warped clip since.
        s.edit.value(&format!("elastic.{}.ratio", id.0), 1.0) * stretch
    } else {
        // The first warp starts from the clip as it is, conformed or not.
        1.0
    };
    Some(ratio.clamp(0.05, 20.0))
}

fn flag(e: &mut Engine, cmd: &str, p: &Value, get: fn(&soundcraft_model::Clip) -> bool, set: fn(&mut soundcraft_model::Clip, bool)) -> Result<Value> {
    let ids = clip_ids_param(e, cmd, p)?;
    let s = e.session_mut();
    let v = p.get("value").and_then(Value::as_bool).unwrap_or_else(|| !ids.iter().all(|id| s.find_clip(*id).is_some_and(|(_, c)| get(c))));
    for id in &ids {
        if let Some(c) = s.find_clip_mut(*id) {
            set(c, v);
        }
    }
    Ok(json!({"value": v, "clips": ids.len()}))
}

fn layer(e: &mut Engine, cmd: &str, p: &Value, front: bool) -> Result<Value> {
    let ids = clip_ids_param(e, cmd, p)?;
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

fn loop_clips(e: &mut Engine, p: &Value) -> Result<Value> {
    let ids = clip_ids_param(e, "clip.loop", p)?;
    let count = i64_or(p, "count", 4).clamp(1, MAX_LOOPS);
    let total = super::sample_amount_param(e, "clip.loop", p, "length")?;
    let fill = p.get("fill").and_then(Value::as_bool).unwrap_or(false);
    let s = e.session_mut();
    let session_end = s.content_end();
    let mut made = 0;
    for id in ids {
        let Some((tid, mut c)) = s.find_clip(id).map(|(t, c)| (t, c.clone())) else { continue };
        if c.length <= 0 {
            continue;
        }
        let len = c.length;
        // Where the looped clip ends: the next clip or the session end, or `length` after the start.
        let end = if fill {
            let next = s.track(tid).and_then(|t| t.clips().iter().filter(|x| x.id != c.id && x.start >= c.end()).map(|x| x.start).min());
            Some(next.unwrap_or(session_end))
        } else {
            total.map(|l| c.start.saturating_add(l))
        };
        // Whole iterations, then one cut short to reach `end` exactly.
        let (reps, last) = match end {
            Some(end) => {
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
        for k in 1..=reps {
            let mut nc = c.clone();
            nc.start = 0;
            if k == reps && last < c.length {
                // `start` is 0 here, so the end is the length; the trim also shortens the fades to fit and removes a sync point past the cut.
                nc.trim_end_to(last);
            }
            copies.push((c.start + c.length * k, nc));
        }
        for (at, nc) in copies {
            let length = nc.length;
            let placed = crate::edit::paste(s, tid, at, &[nc], length, false).unwrap_or_default();
            crate::clip_effects::share(s, placed.into_iter().map(|copy| (id, copy)));
            made += 1;
        }
    }
    Ok(json!({"loops": made}))
}

fn rename(e: &mut Engine, p: &Value) -> Result<Value> {
    let name = str_param(p, "name").map(str::trim).filter(|n| !n.is_empty()).ok_or_else(|| bad("clip.rename", "`name` required"))?.to_string();
    let ids = clip_ids_param(e, "clip.rename", p)?;
    let s = e.session_mut();
    for id in &ids {
        if let Some(c) = s.find_clip_mut(*id) {
            c.name = name.clone();
        }
    }
    Ok(json!({"clips": ids.len()}))
}

fn gain(e: &mut Engine, p: &Value) -> Result<Value> {
    let ids = clip_ids_param(e, "clip.gain", p)?;
    let abs = p.get("db").and_then(Value::as_f64);
    let delta = p.get("delta_db").and_then(Value::as_f64);
    if abs.is_none() && delta.is_none() {
        return Err(bad("clip.gain", "`db` or `delta_db` required"));
    }
    let s = e.session_mut();
    for id in &ids {
        if let Some(c) = s.find_clip_mut(*id) {
            let v = abs.unwrap_or(f64::from(c.gain_db) + delta.unwrap_or(0.0));
            c.gain_db = if v.is_finite() { (v as f32).clamp(-144.0, super::mix::CLIP_GAIN_SET_MAX_DB) } else { c.gain_db };
        }
    }
    Ok(json!({"clips": ids.len()}))
}

/// The clips among `ids` with a clip gain to bypass, or one that is bypassed.
fn with_gain(s: &soundcraft_model::Session, ids: Vec<ClipId>) -> Vec<ClipId> {
    let has_gain = |c: &soundcraft_model::Clip| c.is_audio() && (c.gain_db != 0.0 || !c.gain_env.is_empty());
    ids.into_iter().filter(|id| soundcraft_mix::clip_gain_bypassed(s, *id) || s.find_clip(*id).is_some_and(|(_, c)| has_gain(c))).collect()
}

/// Whether the clip gain of the selected clips is bypassed: all of it, where some have none.
pub fn selected_gain_is_bypassed(e: &Engine) -> bool {
    let s = e.session();
    let clips = with_gain(s, e.target_clips());
    !clips.is_empty() && clips.iter().all(|id| soundcraft_mix::clip_gain_bypassed(s, *id))
}

fn gain_bypass(e: &mut Engine, p: &Value) -> Result<Value> {
    // Toggles only when `value` is left out: any other non-boolean is an error that changes nothing.
    let value = match p.get("value") {
        None => None,
        Some(v) => Some(v.as_bool().ok_or_else(|| bad("clip.gain_bypass", "value must be true or false, or left out to toggle"))?),
    };
    let s = e.session();
    let ids = with_gain(s, clip_ids_param(e, "clip.gain_bypass", p)?);
    if ids.is_empty() {
        return Err(bad("clip.gain_bypass", "the clip has no clip gain"));
    }
    let on = value.unwrap_or_else(|| !ids.iter().all(|id| soundcraft_mix::clip_gain_bypassed(s, *id)));
    let s = e.session_mut();
    for id in &ids {
        crate::clip_effects::bypass_gain(s, *id, on);
    }
    Ok(json!({"bypass": on, "clips": ids.len()}))
}

/// The audio clips `p` names (or the selected ones) that span session position `at`, ends included.
fn audio_clips_at(e: &Engine, cmd: &str, p: &Value, at: Samples) -> Result<Vec<ClipId>> {
    let s = e.session();
    let ids = clip_ids_param(e, cmd, p)?;
    Ok(ids.into_iter().filter(|id| s.find_clip(*id).is_some_and(|(_, c)| c.is_audio() && at >= c.start && at <= c.end())).collect())
}

/// Put a breakpoint at `at` (from the clip start) in an envelope kept in time order, replacing one already there.
fn set_env_point(env: &mut Vec<(Samples, f32)>, at: Samples, db: f32) {
    let i = env.iter().position(|&(o, _)| o >= at).unwrap_or(env.len());
    match env.get_mut(i) {
        Some(p) if p.0 == at => p.1 = db,
        _ => env.insert(i, (at, db)),
    }
}

/// The clip gain line's level at each edge of `c` that a trim or a cut has left points beyond.
fn hidden_edges(c: &soundcraft_model::Clip) -> Vec<(Samples, f32)> {
    let start = c.gain_env.first().is_some_and(|p| p.0 < 0).then_some(0);
    let end = c.gain_env.last().is_some_and(|p| p.0 > c.length).then_some(c.length);
    [start, end].into_iter().flatten().map(|at| (at, c.env_db_at(at))).collect()
}

/// Put a point at each of `edges` ([`hidden_edges`], from before an edit of the points in sight) that has none, so
/// the edit leaves the level there and the hidden part of the line as they were.
fn pin_edges(c: &mut soundcraft_model::Clip, edges: &[(Samples, f32)]) {
    for &(at, db) in edges {
        if !c.gain_env.iter().any(|&(o, _)| o == at) {
            set_env_point(&mut c.gain_env, at, db);
        }
    }
}

fn gain_point(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "clip.gain_point";
    let at = position_param(e, CMD, p, "at")?.ok_or_else(|| bad(CMD, "`at` required"))?;
    let db = p.get("db").and_then(Value::as_f64).filter(|v| v.is_finite()).ok_or_else(|| bad(CMD, "`db` required"))?;
    let db = (db as f32).clamp(-144.0, 36.0);
    let from = position_param(e, CMD, p, "from")?;
    let anchor = p.get("anchor").and_then(Value::as_bool).unwrap_or(true);
    let mut ids = audio_clips_at(e, CMD, p, at)?;
    if ids.is_empty() {
        return Err(bad(CMD, "no audio clip at `at`"));
    }
    if let Some(from) = from {
        // A move needs a point to move: without one the clip would get a lone point, which sets the whole clip's level.
        let s = e.session();
        ids.retain(|id| s.find_clip(*id).is_some_and(|(_, c)| c.gain_env.iter().any(|&(o, _)| o == from.saturating_sub(c.start))));
        if ids.is_empty() {
            return Err(bad(CMD, "no clip gain breakpoint at `from`"));
        }
    }
    let s = e.session_mut();
    for id in &ids {
        if let Some(c) = s.find_clip_mut(*id) {
            let edges = hidden_edges(c);
            if let Some(from) = from {
                let from = from.saturating_sub(c.start);
                c.gain_env.retain(|&(o, _)| o != from);
            } else if anchor && c.gain_env.is_empty() {
                c.gain_env = vec![(0, 0.0), (c.length, 0.0)];
            }
            set_env_point(&mut c.gain_env, at.saturating_sub(c.start), db - c.gain_db);
            pin_edges(c, &edges);
        }
    }
    Ok(json!({"clips": ids.len(), "at": at, "db": db}))
}

fn gain_point_remove(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "clip.gain_point_remove";
    let at = position_param(e, CMD, p, "at")?.ok_or_else(|| bad(CMD, "`at` required"))?;
    let s = e.session();
    let has_point = |c: &soundcraft_model::Clip| c.gain_env.iter().any(|&(o, _)| o == at.saturating_sub(c.start));
    let ids: Vec<ClipId> = clip_ids_param(e, CMD, p)?.into_iter().filter(|id| s.find_clip(*id).is_some_and(|(_, c)| has_point(c))).collect();
    if ids.is_empty() {
        return Err(bad(CMD, "no clip gain breakpoint at `at`"));
    }
    let s = e.session_mut();
    for id in &ids {
        if let Some(c) = s.find_clip_mut(*id) {
            let rel = at.saturating_sub(c.start);
            // Without its own point an edge takes its level from the hidden ones again.
            let edges: Vec<_> = hidden_edges(c).into_iter().filter(|&(at, _)| at != rel).collect();
            c.gain_env.retain(|&(o, _)| o != rel);
            pin_edges(c, &edges);
        }
    }
    Ok(json!({"clips": ids.len()}))
}

fn nudge_gain(e: &mut Engine, cmd: &str, p: &Value, db: f64) -> Result<Value> {
    let clips = clip_ids_param(e, cmd, p)?;
    gain(e, &json!({"clips": clips, "delta_db": db}))
}

/// Sync point 0 is "none" (edit_window only draws one when > 0).
fn has_sync_point(e: &Engine) -> std::result::Result<(), String> {
    let s = e.session();
    if e.target_clips().iter().any(|id| s.find_clip(*id).is_some_and(|(_, c)| c.sync_point != 0)) {
        Ok(())
    } else {
        Err("no selected clip has a sync point".into())
    }
}

fn remove_sync_point(e: &mut Engine, p: &Value) -> Result<Value> {
    let s = e.session();
    // Only clips that have a point are touched, so a call that changes nothing leaves no undo step.
    let ids: Vec<ClipId> =
        clip_ids_param(e, "clip.remove_sync_point", p)?.into_iter().filter(|id| s.find_clip(*id).is_some_and(|(_, c)| c.sync_point != 0)).collect();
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
    let ids = clip_ids_param(e, "clip.quantize_to_grid", p)?;
    let s = e.session();
    let moves: Vec<(soundcraft_model::ClipId, i64)> =
        ids.iter().filter_map(|id| s.find_clip(*id).map(|(_, c)| (*id, crate::edit::grid_delta(s, c, 0, false, &ids)))).collect();
    let s = e.session_mut();
    // One clip at a time by the amounts planned above; their automation is read before any moves.
    let order: Vec<ClipId> = moves.iter().map(|(id, _)| *id).collect();
    crate::edit::move_clips_in_turn(s, &order, |_, id| moves.iter().find(|(m, _)| *m == id).map(|(_, d)| *d));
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

    /// An [`elastic_clip`] of 20,000 samples at 0 and one as long, with audio of its own, at `start` on the same track.
    fn two_elastic_clips(start: i64) -> (crate::Engine, TrackId, [ClipId; 2]) {
        let (mut e, t, a) = elastic_clip(20_000, 10_000, 20_000);
        let s = e.session_mut();
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 20_000]] };
        let src = crate::io::add_source(s, "Next", buf, None, soundcraft_model::FileFormat::Wav);
        let b = s.new_clip_id();
        crate::edit::place_clip(s, t, soundcraft_model::Clip::audio(b, "Next", src, 0, start, 20_000));
        (e, t, [a, b])
    }

    /// Each clip's length; none for a clip that is gone.
    fn lengths(e: &crate::Engine, clips: [ClipId; 2]) -> [Option<i64>; 2] {
        clips.map(|id| e.session().find_clip(id).map(|(_, c)| c.length))
    }

    fn lose_audio(e: &mut crate::Engine, id: ClipId) {
        let src = e.session().find_clip(id).and_then(|(_, c)| c.source()).unwrap();
        e.session_mut().pool.remove(src);
    }

    /// The clips are replaced one after the other: a longer one removed the next, or cut it down to a new clip that
    /// wasn't stretched.
    #[test]
    fn elastic_properties_refuses_a_ratio_at_which_its_clips_cover_each_other() {
        for (ratio, first) in [(2.0, 0), (2.0, 1), (1.1, 0), (1.1, 1)] {
            let (mut e, _, clips) = two_elastic_clips(20_000);
            let (before, steps) = (e.session().clone(), e.undo_history().len());
            let result = e.execute("clip.elastic_properties", &json!({"clips": [clips[first], clips[1 - first]], "ratio": ratio}));
            assert_eq!(lengths(&e, clips), [Some(20_000); 2], "ratio {ratio}, clip {first} first: {result:?}");
            assert!(result.unwrap_err().to_string().contains("cover each other"));
            assert!(*e.session() == before && e.undo_history().len() == steps, "nothing changed, and there is nothing to undo");
        }
        // The one that would be covered can't be stretched itself.
        let (mut e, _, clips) = two_elastic_clips(20_000);
        lose_audio(&mut e, clips[1]);
        let result = e.execute("clip.elastic_properties", &json!({"clips": clips, "ratio": 2.0}));
        assert_eq!(lengths(&e, clips), [Some(20_000); 2], "{result:?}");
        assert!(result.is_err());
        // A clip it wasn't given is overwritten, as by any clip that grows.
        let (mut e, _, clips) = two_elastic_clips(20_000);
        e.execute("clip.elastic_properties", &json!({"clips": [clips[0]], "ratio": 2.0})).unwrap();
        assert_eq!(lengths(&e, clips), [Some(40_000), None]);
    }

    #[test]
    fn elastic_properties_stretches_clips_that_stay_clear_of_each_other() {
        for ratio in [1.0, 0.5] {
            let (mut e, _, clips) = two_elastic_clips(20_000);
            let r = e.execute("clip.elastic_properties", &json!({"clips": clips, "ratio": ratio})).unwrap();
            assert_eq!(r["rendered"], 2, "ratio {ratio}");
            assert_eq!(lengths(&e, clips), [Some((20_000.0 * ratio) as i64); 2]);
        }
        // At the same place on another track.
        let (mut e, t, clips) = two_elastic_clips(20_000);
        let other = TrackId(e.execute("track.new", &json!({"count": 1})).unwrap()["tracks"][0].as_u64().unwrap());
        e.execute("track.elastic", &json!({"track": other.0, "algorithm": "polyphonic"})).unwrap();
        let s = e.session_mut();
        let next = s.track_mut(t).and_then(|t| t.playlist_mut()).and_then(|pl| pl.clips.pop()).unwrap();
        crate::edit::place_clip(s, other, next);
        e.execute("clip.elastic_properties", &json!({"clips": clips, "ratio": 2.0})).unwrap();
        assert_eq!(lengths(&e, clips), [Some(40_000); 2], "on two tracks");
        // Clips that aren't rendered keep their length: on a track without Elastic Audio, and one without its audio.
        let (mut e, t, clips) = two_elastic_clips(20_000);
        e.execute("track.elastic", &json!({"track": t.0, "algorithm": "varispeed"})).unwrap();
        e.execute("clip.elastic_properties", &json!({"clips": clips, "ratio": 2.0})).unwrap();
        assert_eq!(lengths(&e, clips), [Some(20_000); 2], "varispeed");
        let (mut e, _, clips) = two_elastic_clips(20_000);
        lose_audio(&mut e, clips[0]);
        let r = e.execute("clip.elastic_properties", &json!({"clips": clips, "ratio": 2.0})).unwrap();
        assert_eq!((&r["rendered"], &r["skipped"]), (&json!(1), &json!(1)));
        assert_eq!(lengths(&e, clips), [Some(20_000), Some(40_000)], "the first without its audio");
    }

    /// A warp starts from the audio before the last one, so that length counts and not the present one.
    #[test]
    fn elastic_properties_counts_a_warped_clip_from_its_original_length() {
        // Warped to half its length, with the next clip where it ends now.
        let (mut e, _, clips) = two_elastic_clips(20_000);
        e.execute("clip.elastic_properties", &json!({"clips": [clips[0]], "ratio": 0.5})).unwrap();
        e.session_mut().find_clip_mut(clips[1]).unwrap().start = 10_000;
        let result = e.execute("clip.elastic_properties", &json!({"clips": clips, "ratio": 1.0}));
        assert_eq!(lengths(&e, clips), [Some(10_000), Some(20_000)], "{result:?}");
        assert!(result.unwrap_err().to_string().contains("cover each other"));
        // Warped to twice its length, with the next clip where it ends now: 1.5 is shorter.
        let (mut e, _, clips) = two_elastic_clips(40_000);
        e.execute("clip.elastic_properties", &json!({"clips": [clips[0]], "ratio": 2.0})).unwrap();
        e.execute("clip.elastic_properties", &json!({"clips": clips, "ratio": 1.5})).unwrap();
        assert_eq!(lengths(&e, clips), [Some(30_000); 2]);
    }

    /// On an Elastic Audio track and on a plain one, before and after a warp and Conform to Tempo.
    #[test]
    fn a_clips_own_elastic_ratio_keeps_its_length_and_speed() {
        let steps: [&[&str]; 4] = [&[], &["warp"], &["conform"], &["warp", "conform"]];
        for (algorithm, before) in ["polyphonic", "none"].into_iter().flat_map(|a| steps.map(|b| (a, b))) {
            let (mut e, t, cid) = elastic_clip(20_000, 10_000, 20_000);
            e.execute("track.elastic", &json!({"track": t.0, "algorithm": algorithm})).unwrap();
            for step in before {
                match *step {
                    "warp" => e.execute("clip.elastic_properties", &json!({"clips": [cid], "ratio": 1.5})).unwrap(),
                    _ => e.execute("clip.conform_to_tempo", &json!({"clips": [cid], "source_bpm": 60.0})).unwrap(),
                };
            }
            let shape = |e: &crate::Engine| e.session().find_clip(cid).map(|(_, c)| (c.length, c.stretch)).unwrap();
            let (length, stretch) = shape(&e);
            let ratio = super::elastic_ratio(e.session(), cid).unwrap();
            e.execute("clip.elastic_properties", &json!({"clips": [cid], "ratio": ratio})).unwrap();
            assert_eq!(shape(&e).0, length, "{algorithm} after {before:?}: {ratio}");
            // On the Elastic Audio track the stretch is in the rendered audio.
            assert_eq!(shape(&e).1, if algorithm == "none" { stretch } else { 1.0 }, "{algorithm} after {before:?}: {ratio}");
        }
    }

    /// A clip conformed from 60 to the session's 120 BPM, half its length, with its tone in the second half only.
    fn conformed_clip() -> (crate::Engine, TrackId, ClipId) {
        let (mut e, t, cid) = elastic_clip(20_000, 10_000, 20_000);
        e.execute("clip.conform_to_tempo", &json!({"clips": [cid], "source_bpm": 60.0})).unwrap();
        (e, t, cid)
    }

    /// The loudest sample in the first and in the second half of the clip.
    fn half_peaks(e: &crate::Engine, t: TrackId, cid: ClipId) -> [f32; 2] {
        let range = e.session().find_clip(cid).unwrap().1.range();
        let mid = range.start + range.len() / 2;
        let peak = |a, b| {
            soundcraft_mix::render_clips(e.session(), t, soundcraft_time::Range::new(a, b)).iter().flatten().fold(0.0f32, |m, x| m.max(x.abs()))
        };
        // Clear of the middle, where the stretched tone may start a little early.
        [peak(range.start, mid - range.len() / 10), peak(mid + range.len() / 10, range.end)]
    }

    /// Every warp of a conformed clip plays all of what the clip played, not only the first one, and Remove Warp gives it
    /// back conformed.
    #[test]
    fn a_conformed_clip_keeps_all_its_audio_when_warped_again() {
        let (mut e, t, cid) = conformed_clip();
        let whole = |e: &crate::Engine, what: &str| {
            let [first, second] = half_peaks(e, t, cid);
            assert!(first < 0.05 && second > 0.3, "{what}: {first} then {second}");
        };
        let before = e.session().find_clip(cid).unwrap().1.clone();
        whole(&e, "conformed");
        for ratio in [1.0, 1.5, 1.5, 0.8, 1.0] {
            e.execute("clip.elastic_properties", &json!({"clips": [cid], "ratio": ratio})).unwrap();
            let length = e.session().find_clip(cid).unwrap().1.length;
            assert_eq!(length, soundcraft_time::to_samples(before.length as f64 * ratio), "ratio {ratio}");
            assert_eq!(super::elastic_ratio(e.session(), cid), Some(ratio));
            whole(&e, &format!("ratio {ratio}"));
        }
        e.execute("clip.remove_warp", &json!({"clips": [cid]})).unwrap();
        let after = e.session().find_clip(cid).unwrap().1.clone();
        assert_eq!((&after.content, after.length, after.stretch), (&before.content, before.length, before.stretch));
        assert!(!e.session().edit.values.keys().any(|k| k.starts_with(&format!("elastic.{}.", cid.0))));
    }

    /// Without the recorded stretch, as saved by older versions, a warped clip is taken as before.
    #[test]
    fn a_warped_clip_without_a_recorded_stretch_warps_and_unwarps_as_before() {
        for saved in [None, Some(0.0), Some(f64::NAN)] {
            let (mut e, _, cid) = conformed_clip();
            e.execute("clip.elastic_properties", &json!({"clips": [cid], "ratio": 1.5})).unwrap();
            let key = format!("elastic.{}.stretch", cid.0);
            e.session_mut().edit.values.remove(&key).unwrap();
            e.session_mut().edit.values.extend(saved.map(|x| (key, x)));
            e.execute("clip.elastic_properties", &json!({"clips": [cid], "ratio": 2.0})).unwrap();
            assert_eq!(e.session().find_clip(cid).unwrap().1.length, 20_000);
            e.execute("clip.remove_warp", &json!({"clips": [cid]})).unwrap();
            let c = e.session().find_clip(cid).unwrap().1;
            assert_eq!((c.length, c.stretch), (10_000, 1.0), "{saved:?}");
        }
    }

    /// Remove Warp has nothing to take from a clip that is only conformed, nor from one whose warp is gone already.
    #[test]
    fn remove_warp_leaves_a_clip_without_a_warp_as_it_plays() {
        for warped in [false, true] {
            let (mut e, t, cid) = conformed_clip();
            let before = e.session().find_clip(cid).unwrap().1.clone();
            // The second piece of a split has no tempo recorded for it.
            let pieces = if warped {
                e.execute("clip.elastic_properties", &json!({"clips": [cid], "ratio": 1.5})).unwrap();
                e.execute("clip.remove_warp", &json!({"clips": [cid]})).unwrap();
                vec![before]
            } else {
                assert_eq!(crate::edit::separate_at(e.session_mut(), t, before.start + before.length / 4), 1);
                e.session().track(t).unwrap().clips().to_vec()
            };
            let ids: Vec<_> = pieces.iter().map(|c| c.id).collect();
            let out = e.execute("clip.remove_warp", &json!({"clips": ids})).unwrap();
            assert_eq!(out["restored"], 0);
            for c in &pieces {
                let after = e.session().find_clip(c.id).unwrap().1;
                assert_eq!((&after.content, after.length, after.stretch), (&c.content, c.length, c.stretch), "warped before: {warped}");
            }
            let [first, second] = half_peaks(&e, t, pieces.last().unwrap().id);
            assert!(second > 0.3, "warped before: {warped}, {first} then {second}");
        }
    }

    /// On a track without Elastic Audio, Elastic Properties changes only the speed, and Remove Warp takes that back.
    #[test]
    fn remove_warp_takes_back_the_speed_of_a_clip_without_elastic_audio() {
        let (mut e, t, cid) = elastic_clip(20_000, 10_000, 20_000);
        e.session_mut().track_mut(t).unwrap().elastic = None;
        e.execute("clip.elastic_properties", &json!({"clips": [cid], "ratio": 1.5})).unwrap();
        assert_eq!(e.session().find_clip(cid).unwrap().1.stretch, 1.5);
        e.execute("clip.remove_warp", &json!({"clips": [cid]})).unwrap();
        assert_eq!(e.session().find_clip(cid).unwrap().1.stretch, 1.0);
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

    /// The gain line's level in dB `rel` samples into the clip: the clip gain plus its envelope.
    fn line_db(e: &crate::Engine, id: ClipId, rel: i64) -> f32 {
        let c = e.session().find_clip(id).unwrap().1;
        c.gain_db + c.env_db_at(rel)
    }

    fn points(e: &crate::Engine, id: ClipId) -> Vec<i64> {
        e.session().find_clip(id).unwrap().1.gain_env.iter().map(|p| p.0).collect()
    }

    #[test]
    fn a_gain_point_shapes_its_part_of_the_line_and_undo_removes_it() {
        let (mut e, [a, ..]) = three_clips();
        e.execute("clip.gain", &json!({"clips": [a.0], "db": -6.0})).unwrap();
        let (start, end) = (line_db(&e, a, 0), line_db(&e, a, 10_000));
        e.execute("clip.gain_point", &json!({"clip": a.0, "at": 5_000, "db": -20.0})).unwrap();
        assert!(line_db(&e, a, 5_000) < line_db(&e, a, 2_500), "the line dips toward the point");
        assert!(line_db(&e, a, 2_500) < start);
        assert!((line_db(&e, a, 0) - start).abs() < 1e-4 && (line_db(&e, a, 10_000) - end).abs() < 1e-4, "the clip's ends keep their level");
        assert_eq!(e.undo_label(), Some("Set Clip Gain Breakpoint"));
        assert!(e.undo());
        assert!(points(&e, a).is_empty());
    }

    #[test]
    fn dragging_a_gain_point_is_one_undo_step() {
        let (mut e, [a, ..]) = three_clips();
        e.execute("clip.gain_point", &json!({"clip": a.0, "at": 5_000, "db": -12.0})).unwrap();
        let before = points(&e, a);
        let steps = e.undo_history().len();
        let mut from = 5_000;
        for to in [5_500, 6_000, 7_000] {
            e.execute_merged("clip.gain_point", &json!({"clip": a.0, "from": from, "at": to, "db": -3.0}), "drag").unwrap();
            from = to;
        }
        assert_eq!(e.undo_history().len(), steps + 1);
        assert_eq!(points(&e, a).len(), before.len(), "the point moved rather than multiplied");
        assert!(points(&e, a).contains(&7_000) && !points(&e, a).contains(&5_000));
        assert!(points(&e, a).windows(2).all(|w| w[0] < w[1]), "points stay in time order");
        assert!(e.undo());
        assert_eq!(points(&e, a), before);
    }

    #[test]
    fn gain_points_clamp_like_clip_gain_and_refuse_positions_off_the_clip() {
        let (mut e, [a, b, _]) = three_clips();
        e.execute("clip.gain", &json!({"clips": [b.0], "db": 100.0})).unwrap();
        e.execute("clip.gain_point", &json!({"clip": a.0, "at": 5_000, "db": 100.0})).unwrap();
        assert_eq!(line_db(&e, a, 5_000), line_db(&e, b, 0));
        let off = e.execute("clip.gain_point", &json!({"clip": a.0, "at": 11_000, "db": 0.0}));
        assert!(off.is_err(), "a point outside the clip is refused");
    }

    #[test]
    fn moving_a_gain_point_that_is_not_there_is_refused() {
        let (mut e, [a, ..]) = three_clips();
        e.execute("clip.gain_point", &json!({"clip": a.0, "at": 5_000, "db": -12.0})).unwrap();
        let with = points(&e, a);
        let steps = e.undo_history().len();
        let moved = e.execute("clip.gain_point", &json!({"clip": a.0, "from": 4_000, "at": 6_000, "db": -30.0}));
        assert!(moved.is_err(), "no point at `from` to move");
        assert_eq!(points(&e, a), with, "the line is unchanged");
        assert_eq!(e.undo_history().len(), steps);
    }

    #[test]
    fn removing_a_gain_point_is_undoable_and_refuses_where_there_is_none() {
        let (mut e, [a, ..]) = three_clips();
        e.execute("clip.gain_point", &json!({"clip": a.0, "at": 5_000, "db": -12.0})).unwrap();
        let with = points(&e, a);
        e.execute("clip.gain_point_remove", &json!({"clip": a.0, "at": 5_000})).unwrap();
        assert!(!points(&e, a).contains(&5_000));
        assert!(e.execute("clip.gain_point_remove", &json!({"clip": a.0, "at": 5_000})).is_err());
        assert!(e.undo());
        assert_eq!(points(&e, a), with);
    }

    #[test]
    fn an_edit_of_a_gain_point_after_a_cut_keeps_the_level_at_the_cut() {
        for (left, command, at, params) in [
            (false, "clip.gain_point", 7_000, json!({"db": -12.0})),
            (false, "clip.gain_point", 8_000, json!({"db": -12.0, "from": 8_000})),
            (false, "clip.gain_point_remove", 8_000, json!({})),
            (true, "clip.gain_point", 3_000, json!({"db": -12.0})),
            (true, "clip.gain_point_remove", 1_000, json!({})),
        ] {
            let (mut e, [a, ..]) = three_clips();
            for (at, db) in [(1_000, 0.0), (8_000, -7.0), (9_000, -20.0)] {
                e.execute("clip.gain_point", &json!({"clip": a.0, "at": at, "db": db})).unwrap();
            }
            let track = e.session().find_clip(a).unwrap().0;
            e.execute("edit.separate", &json!({"tracks": [track.0], "at": 6_000})).unwrap();
            let start = if left { 0 } else { 6_000 };
            let piece = e.session().track(track).unwrap().clips().iter().find(|c| c.start == start).unwrap().id;
            let (cut, beyond) = if left { (6_000, 9_000) } else { (0, -6_000) };
            let before = (line_db(&e, piece, cut), line_db(&e, piece, beyond));
            let mut params = params;
            (params["clip"], params["at"]) = (json!(piece.0), json!(at));
            e.execute(command, &params).unwrap();
            assert_eq!((line_db(&e, piece, cut), line_db(&e, piece, beyond)), before, "{command} at {at}");

            // A drag moves the point at the cut in steps. The cut keeps its level, however many there are.
            let points_then = points(&e, piece).len();
            let step = if left { -100 } else { 100 };
            for from in [6_000, 6_000 + step] {
                e.execute("clip.gain_point", &json!({"clip": piece.0, "from": from, "at": from + step, "db": -30.0})).unwrap();
            }
            assert_eq!(line_db(&e, piece, cut), before.0, "{command} at {at}, then a drag");
            assert_eq!(points(&e, piece).len(), points_then + 1);
        }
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
}
