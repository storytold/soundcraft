//! Clip menu commands.
use super::{CommandSpec, always, bad, clip_ids_param, f64_or, has_range, has_selection, i64_or, position_param, str_param, track_param};
use soundcraft_model::ClipId;
use soundcraft_time::Samples;

use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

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
        cmd!(
            "clip.remove_warp",
            "Remove Warp",
            ["Clip"],
            None,
            "{clips?, original_frames?} For one ambiguous legacy clip, confirm one of the two original frame counts reported by Remove Warp.",
            has_selection,
            remove_warp
        ),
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
    apply_elastic(e, p).map_err(|err| match err {
        crate::EngineError::BadParams(_, why) => bad("clip.elastic_properties", why),
        other => other,
    })
}
fn apply_elastic(e: &mut Engine, p: &Value) -> Result<Value> {
    let ids = clip_ids_param(e, p);
    let ratio = f64_or(p, "ratio", 1.0).clamp(0.05, 20.0);
    let mut staged = e.session().clone();
    let s = &mut staged;
    let mut rendered = 0;
    for id in &ids {
        let Some((t, c)) = s.find_clip(*id).map(|(t, c)| (t, c.clone())) else { continue };
        let elastic = s.track(t).and_then(|x| x.elastic.clone()).filter(|a| a != "varispeed");
        if s.edit
            .values
            .get(&format!("elastic.{}.src", id.0))
            .is_some_and(|v| !v.is_finite() || *v < 0. || v.fract() != 0. || *v > (1u64 << 53) as f64)
        {
            return Err(bad("clip.elastic_properties", "Invalid warp source"));
        }
        detach_baked_warp(s, *id);
        // Start from the unwarped original if this clip was warped before.
        let key = |k: &str| format!("elastic.{}.{k}", id.0);
        if s.edit.values.get(&format!("elastic.{}.src", id.0)).is_some_and(|x| s.source(soundcraft_model::SourceId(*x as u64)).is_none()) {
            clear_warp(s, *id);
        }
        let playback_only = elastic.is_none() || !c.is_audio();
        if playback_only && c.stretch == ratio {
            continue;
        }
        let orig = if playback_only { None } else { warp_original(s, *id, None)? };
        let mut base = c.clone();
        if let Some((src, off, len)) = orig {
            base.content = soundcraft_model::ClipContent::Audio { source: src, offset: off };
            base.length = len.max(1);
            base.stretch = 1.0;
        }
        if elastic.is_none() || !base.is_audio() {
            if s.edit.values.contains_key(&key("src")) || s.edit.values.contains_key(&format!("clip.len0.{}", id.0)) {
                // Keep the baked source and change its timeline duration consistently.
                let frames = playback_baseline(s, &c)?;
                s.edit.values.insert(format!("clip.len0.{}", id.0), frames);
                if let Some(cm) = s.find_clip_mut(*id) {
                    cm.length = soundcraft_time::to_samples(frames * ratio).max(1);
                    cm.clamp_fades();
                }
            }
            if let Some(cm) = s.find_clip_mut(*id) {
                cm.stretch = ratio;
            }
            continue;
        }
        let out_len = soundcraft_time::to_samples(base.length as f64 * ratio).max(1);
        let source_len = if orig.is_some() { base.length } else { source_frames(s, &base)? };
        // Read exactly the mapped input, not a second rounded inverse stretch.
        let mut input = base.clone();
        input.length = source_len;
        input.stretch = 1.;
        if let soundcraft_model::ClipContent::Audio { source, offset } = input.content
            && (offset < 0
                || s.pool.get(source).is_none_or(|audio| {
                    audio.buffer.sample_rate != s.sample_rate.hz()
                        || offset.saturating_add(source_len) as u64 > soundcraft_mix::source_frames(audio) as u64
                }))
        {
            return Err(bad("clip.elastic_properties", "Source audio unavailable or incomplete. Relink it before rendering."));
        }
        let Some(src) = super::more_util::render_stretched(s, "clip.elastic_properties", &input, out_len)? else { continue };
        if let soundcraft_model::ClipContent::Audio { source, offset } = base.content {
            s.edit.values.insert(key("src"), source.0 as f64);
            s.edit.values.insert(key("off"), offset as f64);
            s.edit.values.insert(key("len"), source_len as f64);
        }
        // A re-render starts a fresh, complete source-to-render mapping.
        for part in ["anchor", "base_off", "base_len", "legacy_input", "split_at", "split_frames"] {
            s.edit.values.remove(&key(part));
        }
        s.edit.values.insert(key("render"), src.0 as f64);
        s.edit.values.insert(format!("wave_private.{}", src.0), 1.);
        s.edit.values.insert(key("ratio"), out_len as f64 / source_len as f64);
        s.edit.values.remove(&format!("clip.len0.{}", id.0));
        let mut nc = base;
        nc.content = soundcraft_model::ClipContent::Audio { source: src, offset: 0 };
        nc.length = out_len;
        nc.stretch = 1.0;
        nc.clamp_fades();
        super::more_util::replace_clip(s, t, *id, nc);
        rendered += 1;
    }
    if s.edit.values != e.session().edit.values
        || ids.iter().any(|id| {
            s.find_clip(*id).zip(e.session().find_clip(*id)).is_some_and(|((_, a), (_, b))| {
                a.stretch != b.stretch || a.length != b.length || a.source() != b.source() || a.source_offset() != b.source_offset()
            })
        })
    {
        *e.session_mut() = staged;
    }
    Ok(json!({"ratio": ratio, "rendered": rendered}))
}

struct WarpRemoval {
    staged: Option<soundcraft_model::Session>,
    restored: usize,
}
impl WarpRemoval {
    fn apply(self, e: &mut Engine) -> Value {
        if let Some(staged) = self.staged {
            *e.session_mut() = staged;
        }
        json!({"restored": self.restored})
    }
}

/// Desktop-only validation of streamed originals. Only the exact document
/// used for the scan can consume this edit, through the normal undoable command.
#[cfg(any(windows, unix))]
pub struct PendingRemoveWarp {
    serial: u64,
    source: Arc<soundcraft_model::Session>,
    params: Value,
    streams: Vec<(Arc<soundcraft_mix::StreamedAudio>, WarpStamp)>,
    removal: WarpRemoval,
}

#[cfg(any(windows, unix))]
#[derive(PartialEq)]
struct WarpStamp {
    size: u64,
    modified: std::time::SystemTime,
    header: blake3::Hash,
}

#[cfg(any(windows, unix))]
impl PendingRemoveWarp {
    pub fn required(e: &Engine, params: &Value) -> bool {
        let s = e.session();
        crate::file_access::current().is_none()
            && clip_ids_param(e, params).into_iter().any(|id| {
                s.edit
                    .values
                    .get(&format!("elastic.{}.src", id.0))
                    .and_then(|n| s.pool.get(soundcraft_model::SourceId(*n as u64)))
                    .is_some_and(|audio| soundcraft_mix::streamed(audio).is_some())
            })
    }

    fn stamp(stream: &soundcraft_mix::StreamedAudio) -> Result<WarpStamp> {
        let changed = || bad("clip.remove_warp", "The original recording changed or is unavailable. Reopen it before removing the warp.");
        // Local playback follows the open file through renames. Scoped reads
        // still validate both the path and the handle in authorize_stream.
        let file = stream.backing_file().ok_or_else(changed)?;
        let meta = file.metadata().map_err(|_| changed())?;
        let mut buf = [0; 4096];
        let header = &mut buf[..meta.len().min(4096) as usize];
        if !header.is_empty() {
            craft_audio::ByteSource::read_at(file, 0, header).map_err(|_| changed())?;
        }
        Ok(WarpStamp { size: meta.len(), modified: meta.modified().map_err(|_| changed())?, header: blake3::hash(header) })
    }

    pub fn prepare(serial: u64, source: Arc<soundcraft_model::Session>, params: Value, cancelled: &AtomicBool) -> Result<Self> {
        if crate::file_access::current().is_some() {
            return Err(bad("clip.remove_warp", "Start warp recovery locally"));
        }
        let mut streams = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        let removal = stage_remove_warp(&source, &params, cancelled, |stream| {
            if seen.insert(Arc::as_ptr(&stream)) {
                let stamp = Self::stamp(&stream)?;
                streams.push((stream, stamp));
            }
            Ok(())
        })?;
        Ok(Self { serial, source, params, streams, removal })
    }

    pub fn install(self, e: &mut Engine) -> Result<Value> {
        if crate::file_access::current().is_some()
            || e.transport.recording
            || self.serial != e.session_serial()
            || !Arc::ptr_eq(&self.source, &e.session_arc())
        {
            return Err(bad("clip.remove_warp", "The session changed during warp recovery. Try again."));
        }
        for (stream, stamp) in &self.streams {
            // A rewritten header can invalidate the decoder without changing
            // size or mtime. The complete span scan stays on the worker.
            if !stream.check_pcm_decoder() {
                return Err(bad("clip.remove_warp", "Relink the original recording before removing the warp"));
            }
            if Self::stamp(stream)? != *stamp {
                return Err(bad("clip.remove_warp", "The original recording changed during warp recovery. Try again."));
            }
        }
        let params = self.params.clone();
        e.prepared_warp = Some(Box::new(self));
        let result = e.execute("clip.remove_warp", &params);
        e.prepared_warp = None;
        result
    }
}

fn remove_warp(e: &mut Engine, p: &Value) -> Result<Value> {
    #[cfg(any(windows, unix))]
    if let Some(job) = e.prepared_warp.take() {
        return Ok(job.removal.apply(e));
    }
    let removal = stage_remove_warp(e.session(), p, &AtomicBool::new(false), |_| Ok(()))?;
    Ok(removal.apply(e))
}

fn stage_remove_warp(
    source: &soundcraft_model::Session,
    p: &Value,
    cancelled: &AtomicBool,
    mut inspect: impl FnMut(Arc<soundcraft_mix::StreamedAudio>) -> Result<()>,
) -> Result<WarpRemoval> {
    let check = || if cancelled.load(Ordering::Relaxed) { Err(bad("clip.remove_warp", "Warp recovery cancelled")) } else { Ok(()) };
    check()?;
    let ids = super::session_clip_ids(source, p);
    let confirmed = if let Some(value) = p.get("original_frames") {
        let [id] = ids.as_slice() else { return Err(bad("clip.remove_warp", "Confirm one clip at a time")) };
        if p.get("clip").is_some_and(|v| v.as_u64() != Some(id.0))
            || p.get("clips").is_some_and(|v| !matches!(v.as_array().map(Vec::as_slice), Some([v]) if v.as_u64() == Some(id.0)))
        {
            return Err(bad("clip.remove_warp", "Confirm one clip at a time"));
        }
        if source.find_clip(*id).is_none() {
            return Err(bad("clip.remove_warp", "Missing clip"));
        }
        Some(value.as_i64().filter(|n| *n > 0).ok_or_else(|| bad("clip.remove_warp", "Expected a positive original frame count"))?)
    } else {
        None
    };
    let mut staged = source.clone();
    let s = &mut staged;
    let mut n = 0;
    for id in &ids {
        check()?;
        if s.find_clip(*id).is_none() {
            continue;
        }
        if s.edit
            .values
            .get(&format!("elastic.{}.src", id.0))
            .is_some_and(|v| !v.is_finite() || *v < 0. || v.fract() != 0. || *v > (1u64 << 53) as f64)
        {
            return Err(bad("clip.remove_warp", "Invalid warp source"));
        }
        detach_baked_warp(s, *id);
        let missing =
            s.edit.values.get(&format!("elastic.{}.src", id.0)).is_some_and(|id| s.source(soundcraft_model::SourceId(*id as u64)).is_none());
        let orig = if missing && confirmed.is_none() { None } else { warp_original(s, *id, confirmed)? };
        // A re-render reads its own input. Restoration must check that every
        // block of the original span can be read before replacing the render.
        if let Some((src, off, len)) = orig
            && let Some(audio) = s.pool.get(src)
            && let Some(stream) = soundcraft_mix::streamed(audio)
        {
            inspect(stream)?;
            for start in (0..len as usize).step_by(65536) {
                check()?;
                let count = (len as usize - start).min(65536);
                if !matches!(soundcraft_mix::source_span(audio,off as usize+start,count),Ok(ch) if !ch.is_empty() && ch.iter().all(|c|c.len()==count))
                {
                    return Err(bad("clip.remove_warp", "Relink the original recording before removing the warp"));
                }
            }
        }
        let frames = match s.find_clip(*id) {
            Some((_, c)) if c.is_audio() && orig.is_none() && (missing || s.edit.values.contains_key(&format!("clip.len0.{}", id.0))) => {
                Some(source_frames(s, c)?)
            }
            _ => None,
        };
        if let Some(c) = s.find_clip_mut(*id) {
            c.stretch = 1.0;
            if let Some(len) = frames {
                c.length = len;
                c.clamp_fades();
            }
            if let Some((src, off, len)) = orig {
                c.content = soundcraft_model::ClipContent::Audio { source: src, offset: off };
                c.length = len.max(1);
                c.clamp_fades();
                n += 1;
            }
        }
        s.edit.values.remove(&format!("clip.len0.{}", id.0));
        for part in ["source", "offset", "length", "rate", "delta", "base", "end", "frame"] {
            s.edit.values.remove(&format!("wave_trim.{}.{part}", id.0));
        }
        clear_warp(s, *id);
    }
    check()?;
    let changed = s.edit.values != source.edit.values
        || ids.iter().any(|id| {
            s.find_clip(*id).zip(source.find_clip(*id)).is_some_and(|((_, a), (_, b))| {
                a.stretch != b.stretch || a.length != b.length || a.source() != b.source() || a.source_offset() != b.source_offset()
            })
        });
    Ok(WarpRemoval { staged: changed.then_some(staged), restored: n })
}

// Older builds could leave a complete mapping pointing to the pre-bake
// render. Only detach a demonstrable mismatch, never infer a missing origin.
pub(super) fn detach_baked_warp(s: &mut soundcraft_model::Session, id: ClipId) {
    let Some(actual) = s.find_clip(id).and_then(|(_, c)| c.source()) else { return };
    let read = |k: &str| {
        s.edit
            .values
            .get(&format!("elastic.{}.{k}", id.0))
            .copied()
            .filter(|v| v.is_finite() && *v >= 0. && v.fract() == 0. && *v <= (1_u64 << 53) as f64)
    };
    if let Some(render) = read("render")
        && read("src").is_some()
        && render != actual.0 as f64
        && s.pool.get(actual).is_some()
    {
        // The commit checks whether another clip or mapping still needs the original.
        clear_warp(s, id);
    }
}

pub(super) fn clear_warp(s: &mut soundcraft_model::Session, id: ClipId) {
    for k in ["src", "off", "len", "ratio", "render", "anchor", "base_off", "base_len", "legacy_input", "split_at", "split_frames"] {
        s.edit.values.remove(&format!("elastic.{}.{k}", id.0));
    }
}

pub(super) fn saved_frames(s: &soundcraft_model::Session, c: &soundcraft_model::Clip) -> Option<f64> {
    let &n = s.edit.values.get(&format!("clip.len0.{}", c.id.0))?;
    (n.is_finite()
        && n >= 1.
        && c.stretch.is_finite()
        && c.stretch > 0.
        && (trim_origin(s, c).is_some() || soundcraft_time::to_samples(n * c.stretch).max(1) == c.length))
        .then_some(n)
}

// Retain a fractional estimate through tempo changes. Round only when the
// consumer requires an integer sample count. BPM alone proves no endpoint.
pub(super) fn baseline(s: &soundcraft_model::Session, c: &soundcraft_model::Clip) -> Result<f64> {
    if c.length <= 0 || !c.stretch.is_finite() || c.stretch <= 0. {
        return Err(bad("clip.remove_warp", "Invalid stretched source duration"));
    }
    if let Some(n) = saved_frames(s, c) {
        return Ok(n);
    }
    let inverse = (c.length as f64 / c.stretch).max(1.);
    if let soundcraft_model::ClipContent::Audio { source, offset } = c.content
        && let Some(n) = s.source(source).and_then(|a| i64::try_from(a.frames).ok()).and_then(|n| n.checked_sub(offset))
        && n > 0
        && inverse >= n as f64
        && soundcraft_time::to_samples(n as f64 * c.stretch).max(1) == c.length
    {
        return Ok(n as f64);
    }
    Ok(inverse)
}

pub(super) fn source_frames(s: &soundcraft_model::Session, c: &soundcraft_model::Clip) -> Result<Samples> {
    Ok(soundcraft_time::to_samples(baseline(s, c)?).max(1))
}

pub(super) fn trim_endpoint(s: &soundcraft_model::Session, id: ClipId) -> Option<(i64, i64)> {
    let get = |key: &str| {
        s.edit
            .values
            .get(&format!("wave_trim.{}.{key}", id.0))
            .copied()
            .filter(|x| x.is_finite() && x.fract() == 0. && x.abs() <= (1u64 << 53) as f64)
            .map(|x| x as i64)
    };
    Some((get("end")?, get("frame").filter(|n| *n > 0)?))
}

// Only reuse a fractional trim while both handles and the recording still match.
pub(crate) fn trim_origin(s: &soundcraft_model::Session, c: &soundcraft_model::Clip) -> Option<(i64, i64)> {
    let soundcraft_model::ClipContent::Audio { source, offset } = c.content else { return None };
    let get = |key: &str| s.edit.values.get(&format!("wave_trim.{}.{key}", c.id.0)).copied();
    if get("source")? != source.0 as f64 || get("offset")? != offset as f64 || get("length")? != c.length as f64 || get("rate")? != c.stretch {
        return None;
    }
    let integer = |x: f64| (x.is_finite() && x.fract() == 0. && x.abs() <= (1u64 << 53) as f64).then_some(x as i64);
    let delta = integer(get("delta")?)?;
    let base = integer(get("base")?)?;
    (offset >= 0
        && base >= 0
        && c.stretch.is_finite()
        && c.stretch > 0.
        && base.checked_add(soundcraft_time::to_samples(delta as f64 / c.stretch)) == Some(offset))
    .then_some((base, delta))
}
// A tempo or rate change uses the current render even if the original
// span is ambiguous. Preserve both candidates for a later Remove Warp.
pub(super) fn playback_baseline(s: &mut soundcraft_model::Session, c: &soundcraft_model::Clip) -> Result<f64> {
    let unresolved = normalize_legacy(s, c.id, c.length).is_err();
    let frames = baseline(s, c)?;
    if unresolved && let Some(&legacy) = s.edit.values.get(&format!("clip.len0.{}", c.id.0)) {
        s.edit.values.entry(format!("elastic.{}.legacy_input", c.id.0)).or_insert(legacy);
    }
    Ok(frames)
}

pub(super) fn normalize_legacy(s: &mut soundcraft_model::Session, id: ClipId, length: i64) -> Result<()> {
    if s.edit.values.contains_key(&format!("elastic.{}.src", id.0))
        && !s.edit.values.contains_key(&format!("elastic.{}.render", id.0))
        && let Some(map) = WarpMap::read(s, id, length)?
        && let Some(src) = s.find_clip(id).and_then(|(_, c)| c.source())
    {
        if let Some((frames, _, _)) = map.exact {
            s.edit.values.entry(format!("clip.len0.{}", id.0)).or_insert(frames as f64);
        }
        for (k, v) in [("render", src.0 as f64), ("ratio", map.ratio), ("base_off", map.offset as f64), ("base_len", map.length as f64)] {
            s.edit.values.insert(format!("elastic.{}.{k}", id.0), v);
        }
    }
    Ok(())
}
/// Keep the entire input span independent of the currently exposed trim handles.
#[derive(Clone, Copy)]
pub(super) struct WarpMap {
    pub source: soundcraft_model::SourceId,
    pub offset: Samples,
    pub length: Samples,
    pub anchor: Samples,
    pub ratio: f64,
    exact: Option<(Samples, Samples, f64)>,
}
impl WarpMap {
    pub(super) fn read(s: &soundcraft_model::Session, id: ClipId, render_length: Samples) -> Result<Option<Self>> {
        Self::resolve(s, id, render_length, None)
    }

    fn resolve(s: &soundcraft_model::Session, id: ClipId, render_length: Samples, confirmed: Option<Samples>) -> Result<Option<Self>> {
        match Self::candidates(s, id, render_length)? {
            Some((stored, Some(alternate))) => match confirmed {
                Some(n) if n == stored.length => Ok(Some(stored)),
                Some(n) if n == alternate.length => Ok(Some(alternate)),
                _ => Err(bad(
                    "clip.remove_warp",
                    format!(
                        "Clip {} has two possible original lengths. Run clip.remove_warp for this clip with original_frames set to {} or {}. The render is unchanged.",
                        id.0, stored.length, alternate.length
                    ),
                )),
            },
            _ if confirmed.is_some() => Err(bad("clip.remove_warp", "Only an ambiguous legacy warp accepts original_frames")),
            other => Ok(other.map(|(map, _)| map)),
        }
    }

    fn candidates(s: &soundcraft_model::Session, id: ClipId, render_length: Samples) -> Result<Option<(Self, Option<Self>)>> {
        let get = |k: &str| s.edit.values.get(&format!("elastic.{}.{k}", id.0)).copied();
        let invalid = || bad("clip.remove_warp", "Incomplete original audio mapping. The clip was left unchanged.");
        let Some(src) = get("src") else {
            // Older builds remove the original keys but leave newer extension fields.
            if ["len", "off", "ratio"].iter().any(|k| get(k).is_some()) {
                return Err(invalid());
            }
            return Ok(None);
        };
        let number = |x: Option<f64>| {
            x.filter(|v| v.is_finite() && *v >= 0. && v.fract() == 0. && *v <= (1_u64 << 53) as f64).map(|v| v as i64).ok_or_else(invalid)
        };
        let source = soundcraft_model::SourceId(number(Some(src))? as u64);
        let offset = number(get("base_off").or_else(|| get("off")))?;
        let mut length = number(get("base_len").or_else(|| get("len")))?;
        let anchor = number(get("anchor").or(Some(0.)))?;
        let mut ratio = get("ratio").unwrap_or(render_length as f64 / length as f64);
        let mut alternative = None;

        if get("render").is_none()
            && get("base_len").is_none()
            && let (Some(input), Some(&bpm)) = (
                get("legacy_input").or_else(|| s.edit.values.get(&format!("clip.len0.{}", id.0)).copied()),
                s.edit.values.get(&format!("clip.bpm.{}", id.0)),
            )
            && input >= 1.
            && input.fract() == 0.
            && input != length as f64
            && bpm.is_finite()
            && bpm > 0.
        {
            let available = s
                .pool
                .get(source)
                .map(|a| soundcraft_mix::source_frames(a) as u64)
                .or_else(|| s.source(source).map(|a| a.frames))
                .ok_or_else(invalid)?;
            let fits = |frames: i64| offset.checked_add(frames).is_some_and(|end| end >= 0 && end as u64 <= available);
            let input_frames = number(Some(input))?;
            match (fits(length), fits(input_frames)) {
                (true, false) => {}
                (true, true) => alternative = Some(input_frames),
                (false, true) => {
                    ratio = soundcraft_time::to_samples(length as f64 * ratio).max(1) as f64 / input;
                    length = input_frames;
                }
                _ => return Err(invalid()),
            }
        }
        if length == 0 || !ratio.is_finite() || ratio <= 0. || get("base_off").is_some() != get("base_len").is_some() {
            return Err(invalid());
        }
        if let Some(render) = get("render")
            && s.find_clip(id).and_then(|(_, c)| c.source()).map(|x| x.0 as f64) != Some(render)
        {
            return Err(invalid());
        }
        let exact = s.find_clip(id).and_then(|(_, c)| {
            // Some older varispeed edits changed only stretch. If the
            // inverse would run past the entire render, its saved length
            // is the only possible endpoint. A shorter visible span
            // remains a real trim and must still use inverse stretch.
            let full_render = c.stretch > 0.
                && c.stretch < 1.
                && get("ratio").is_some()
                && matches!(c.content, soundcraft_model::ClipContent::Audio { source, offset }
                    if offset == anchor && offset == 0
                        && s.pool.get(source).is_some_and(|a| i64::try_from(soundcraft_mix::source_frames(a)).ok() == Some(c.length)));
            let legacy = (c.stretch == 1. || full_render)
                && get("render").is_none()
                && get("base_len").is_none()
                && c.length == soundcraft_time::to_samples(length as f64 * ratio)
                && !s.edit.values.contains_key(&format!("clip.len0.{}", id.0));
            let n = if legacy { c.length } else { source_frames(s, c).ok()? };
            Some((n, c.length, c.stretch))
        });
        let map = Self { source, offset, length, anchor, ratio, exact };
        // Both histories describe the same render. Only the original span
        // and its conversion to rendered frames differ.
        let other = alternative.map(|frames| Self {
            length: frames,
            ratio: soundcraft_time::to_samples(length as f64 * ratio).max(1) as f64 / frames as f64,
            ..map
        });
        Ok(Some((map, other)))
    }
    pub(super) fn span(&self, c: &soundcraft_model::Clip) -> Result<(Samples, Samples)> {
        self.mapped_span(c, false)
    }
    pub(super) fn mapped_span(&self, c: &soundcraft_model::Clip, split: bool) -> Result<(Samples, Samples)> {
        let invalid = || bad("clip.remove_warp", "The original span cannot be determined safely. The clip was left unchanged.");
        let soundcraft_model::ClipContent::Audio { offset, .. } = c.content else { return Err(invalid()) };
        let start = offset.checked_sub(self.anchor).filter(|x| *x >= 0).ok_or_else(invalid)?;
        let frames = match self.exact {
            Some((n, len, stretch)) if len == c.length && stretch == c.stretch => n,
            _ if c.stretch.is_finite() && c.stretch > 0. && c.length > 0 => soundcraft_time::to_samples(c.length as f64 / c.stretch).max(1),
            _ => return Err(invalid()),
        };
        let end = start.checked_add(frames).ok_or_else(invalid)?;
        let full = soundcraft_time::to_samples(self.length as f64 * self.ratio).max(1);
        if end > full {
            return Err(invalid());
        }
        let map = |x: Samples| if x == full { self.length } else { soundcraft_time::to_samples(x as f64 / self.ratio).min(self.length) };
        let (a, b) = (map(start), map(end));
        // Preserve the enclosing source sample on a page boundary. Explicit
        // destructive trims still reject a collapsed source interval.
        if split && a == b {
            return Ok((self.offset.checked_add(((start as f64 / self.ratio).floor() as i64).min(self.length - 1)).ok_or_else(invalid)?, 1));
        }
        if b <= a {
            return Err(invalid());
        }
        Ok((self.offset.checked_add(a).ok_or_else(invalid)?, b - a))
    }
}

impl Engine {
    /// Full original lengths for a legacy warp with two possible histories.
    /// Reading choices does not decode audio or change the document.
    pub fn warp_recovery_choices(&self, id: ClipId) -> Option<[Samples; 2]> {
        let s = self.session();
        let (_, clip) = s.find_clip(id)?;
        let (stored, Some(alternate)) = WarpMap::candidates(s, id, clip.length).ok()?? else { return None };
        s.source(stored.source)?;
        let audio = s.pool.get(stored.source)?;
        if audio.buffer.sample_rate != s.sample_rate.hz() {
            return None;
        }
        stored.span(clip).ok()?;
        alternate.span(clip).ok()?;
        Some([stored.length, alternate.length])
    }
}

fn warp_original(
    s: &soundcraft_model::Session,
    id: ClipId,
    choice: Option<Samples>,
) -> Result<Option<(soundcraft_model::SourceId, Samples, Samples)>> {
    let Some((_, c)) = s.find_clip(id) else { return Ok(None) };
    let Some(map) = WarpMap::resolve(s, id, c.length, choice)? else { return Ok(None) };
    // A passive page split may enclose a fractional source sample. Do not
    // extend this exception to a user trim or a subsequently moved handle.
    let marker = |k: &str| s.edit.values.get(&format!("elastic.{}.{k}", id.0)).copied();
    let split = matches!(c.content,soundcraft_model::ClipContent::Audio{offset,..}
        if marker("split_at")==Some(offset as f64) && marker("split_frames")==Some(source_frames(s,c)? as f64));
    let (off, len) = map.mapped_span(c, split)?;
    if s.source(map.source).is_none()
        || s.pool.get(map.source).is_none_or(|audio| {
            audio.buffer.sample_rate != s.sample_rate.hz() || off.saturating_add(len) as u64 > soundcraft_mix::source_frames(audio) as u64
        })
    {
        return Err(bad("clip.remove_warp", "Original audio unavailable or incomplete. Relink it before changing the warp."));
    }
    if let Some(audio) = s.pool.get(map.source)
        && let Some(stream) = soundcraft_mix::streamed(audio)
    {
        super::waveform::authorize_stream(&stream)?;
    }
    Ok(Some((map.source, off, len)))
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

fn loop_clips(e: &mut Engine, p: &Value) -> Result<Value> {
    let ids = clip_ids_param(e, p);
    let count = i64_or(p, "count", 4).clamp(1, MAX_LOOPS);
    let total = position_param(e, "clip.loop", p, "length")?;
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
            let _ = crate::edit::paste(s, tid, at, &[nc], length, false);
            made += 1;
        }
    }
    Ok(json!({"loops": made}))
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

/// The audio clips `p` names (or the selected ones) that span session position `at`, ends included.
fn audio_clips_at(e: &Engine, p: &Value, at: Samples) -> Vec<ClipId> {
    let s = e.session();
    clip_ids_param(e, p).into_iter().filter(|id| s.find_clip(*id).is_some_and(|(_, c)| c.is_audio() && at >= c.start && at <= c.end())).collect()
}

/// Put a breakpoint at `at` (from the clip start) in an envelope kept in time order, replacing one already there.
fn set_env_point(env: &mut Vec<(Samples, f32)>, at: Samples, db: f32) {
    let i = env.iter().position(|&(o, _)| o >= at).unwrap_or(env.len());
    match env.get_mut(i) {
        Some(p) if p.0 == at => p.1 = db,
        _ => env.insert(i, (at, db)),
    }
}

fn gain_point(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "clip.gain_point";
    let at = position_param(e, CMD, p, "at")?.ok_or_else(|| bad(CMD, "`at` required"))?;
    let db = p.get("db").and_then(Value::as_f64).filter(|v| v.is_finite()).ok_or_else(|| bad(CMD, "`db` required"))?;
    let db = (db as f32).clamp(-144.0, 36.0);
    let from = position_param(e, CMD, p, "from")?;
    let anchor = p.get("anchor").and_then(Value::as_bool).unwrap_or(true);
    let mut ids = audio_clips_at(e, p, at);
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
            if let Some(from) = from {
                let from = from.saturating_sub(c.start);
                c.gain_env.retain(|&(o, _)| o != from);
            } else if anchor && c.gain_env.is_empty() {
                c.gain_env = vec![(0, 0.0), (c.length, 0.0)];
            }
            set_env_point(&mut c.gain_env, at.saturating_sub(c.start), db - c.gain_db);
        }
    }
    Ok(json!({"clips": ids.len(), "at": at, "db": db}))
}

fn gain_point_remove(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "clip.gain_point_remove";
    let at = position_param(e, CMD, p, "at")?.ok_or_else(|| bad(CMD, "`at` required"))?;
    let s = e.session();
    let has_point = |c: &soundcraft_model::Clip| c.gain_env.iter().any(|&(o, _)| o == at.saturating_sub(c.start));
    let ids: Vec<ClipId> = clip_ids_param(e, p).into_iter().filter(|id| s.find_clip(*id).is_some_and(|(_, c)| has_point(c))).collect();
    if ids.is_empty() {
        return Err(bad(CMD, "no clip gain breakpoint at `at`"));
    }
    let s = e.session_mut();
    for id in &ids {
        if let Some(c) = s.find_clip_mut(*id) {
            let rel = at.saturating_sub(c.start);
            c.gain_env.retain(|&(o, _)| o != rel);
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

    #[cfg(any(windows, unix))]
    mod streamed_warp {
        use super::{ClipId, elastic_clip, json};
        use crate::cmd::PendingRemoveWarp;
        use std::sync::{
            Arc,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        };

        fn wav_fixture(path: &std::path::Path) -> (crate::Engine, ClipId, soundcraft_model::SourceId) {
            let (mut e, _, id) = elastic_clip(24_000, 500, 12_000);
            let original = e.session().find_clip(id).unwrap().1.source().unwrap();
            let audio = &e.session().pool.get(original).unwrap().buffer;
            std::fs::write(path, craft_audio::encode(audio, &craft_audio::EncodeOptions::default()).unwrap()).unwrap();
            e.execute("clip.elastic_properties", &json!({"clip":id.0,"ratio":2.})).unwrap();
            let streamed = soundcraft_mix::open_streamed(path, e.session().sample_rate.hz(), 0).unwrap().unwrap();
            e.session_mut().pool.insert(original, streamed);
            (e, id, original)
        }

        #[test]
        fn local_recovery_follows_the_open_file_while_scoped_recovery_checks_the_path() {
            use crate::file_access::{AutomationRoots, confine};
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("take.wav");
            let (mut e, id, original) = wav_fixture(&path);
            let audio = e.session().pool.get(original).unwrap().clone();
            let moved = dir.path().join("moved.wav");
            std::fs::rename(&path, &moved).unwrap();
            let params = json!({"clip":id.0});
            let roots = AutomationRoots::local();
            assert!(confine(Some(&roots), || e.execute("clip.remove_warp", &params)).is_err());
            let job = PendingRemoveWarp::prepare(e.session_serial(), e.session_arc(), params.clone(), &AtomicBool::new(false)).unwrap();
            std::fs::write(&path, b"unrelated recording").unwrap();
            assert!(confine(Some(&roots), || e.execute("clip.remove_warp", &params)).is_err());
            assert_eq!(job.install(&mut e).unwrap()["restored"], 1);
            assert_eq!(e.session().find_clip(id).unwrap().1.source(), Some(original));
            assert!(Arc::ptr_eq(e.session().pool.get(original).unwrap(), &audio));
            assert!(soundcraft_mix::source_span(&audio, 500, 100).unwrap()[0].iter().any(|&v| v != 0.));
        }

        #[test]
        fn damaged_wav_with_restored_file_stamp_cannot_replace_the_render() {
            use std::io::Write;
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("take.wav");
            let (mut e, id, _) = wav_fixture(&path);
            let rendered = e.session().find_clip(id).unwrap().1.clone();
            let values = e.session().edit.values.clone();
            let job = PendingRemoveWarp::prepare(e.session_serial(), e.session_arc(), json!({"clip":id.0}), &AtomicBool::new(false)).unwrap();
            let mut file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
            let before = file.metadata().unwrap();
            file.write_all(&[0; 12]).unwrap();
            file.set_modified(before.modified().unwrap()).unwrap();
            drop(file);
            let after = std::fs::metadata(&path).unwrap();
            assert_eq!((after.len(), after.modified().unwrap()), (before.len(), before.modified().unwrap()));
            let err = job.install(&mut e).unwrap_err();
            assert!(err.to_string().contains("Relink the original recording"));
            assert_eq!(e.session().find_clip(id).unwrap().1, &rendered);
            assert_eq!(e.session().edit.values, values);
        }

        fn fixture(length: i64, read: impl Fn(usize) + Send + Sync + 'static) -> (crate::Engine, ClipId, tempfile::NamedTempFile) {
            let (mut e, _, id) = elastic_clip(96_000, 500, length);
            let original = e.session().find_clip(id).unwrap().1.source().unwrap();
            e.execute("clip.elastic_properties", &json!({"clip":id.0,"ratio":2.})).unwrap();
            let file = tempfile::NamedTempFile::new().unwrap();
            let audio = soundcraft_mix::open_streamed_mono(file.path(), 48_000, 96_000, move |_, n| {
                read(n);
                Ok(vec![0.; n])
            })
            .unwrap();
            soundcraft_mix::streamed(&audio).unwrap().bind_file(Arc::new(file.as_file().try_clone().unwrap()));
            e.session_mut().pool.insert(original, audio);
            e.session_mut().edit.selected_clips = vec![id];
            (e, id, file)
        }

        #[test]
        fn normal_and_confirmed_removals_install_without_a_second_scan_and_undo_to_the_render() {
            let reads = Arc::new(AtomicUsize::new(0));
            let observed = reads.clone();
            let (mut e, id, _file) = fixture(12_000, move |n| {
                observed.fetch_add(n, Ordering::Relaxed);
            });
            for frames in [None, Some(12_000), Some(24_000)] {
                if frames == Some(12_000) {
                    e.execute("clip.conform_to_tempo", &json!({"clips":[id.0],"source_bpm":60})).unwrap();
                    for field in ["render", "base_len", "base_off"] {
                        e.session_mut().edit.values.remove(&format!("elastic.{}.{field}", id.0));
                    }
                    assert!(e.warp_recovery_choices(id).is_some());
                    assert!(PendingRemoveWarp::prepare(e.session_serial(), e.session_arc(), json!({}), &AtomicBool::new(false)).is_err());
                }
                let params = frames.map_or_else(|| json!({}), |n| json!({"clip":id.0,"original_frames":n}));
                assert!(PendingRemoveWarp::required(&e, &params));
                let rendered = e.session().find_clip(id).unwrap().1.clone();
                let (serial, session) = (e.session_serial(), e.session_arc());
                reads.store(0, Ordering::Relaxed);
                let job =
                    std::thread::spawn(move || PendingRemoveWarp::prepare(serial, session, params, &AtomicBool::new(false))).join().unwrap().unwrap();
                let count = reads.load(Ordering::Relaxed);
                assert_eq!(count, frames.unwrap_or(12_000));
                assert_eq!(job.install(&mut e).unwrap()["restored"], 1);
                assert_eq!(e.session().find_clip(id).unwrap().1.length, count as i64);
                assert_eq!(reads.load(Ordering::Relaxed), count);
                assert!(e.undo());
                assert_eq!(e.session().find_clip(id).unwrap().1, &rendered);
            }
        }

        #[test]
        fn cancellation_and_stale_results_keep_the_render() {
            let cancelled = Arc::new(AtomicBool::new(false));
            let stop = cancelled.clone();
            let seen = Arc::new(AtomicUsize::new(0));
            let read = seen.clone();
            let (mut e, id, file) = fixture(72_000, move |n| {
                read.fetch_add(n, Ordering::Relaxed);
                stop.store(true, Ordering::Relaxed);
            });
            let rendered = e.session().find_clip(id).unwrap().1.clone();
            cancelled.store(false, Ordering::Relaxed);
            seen.store(0, Ordering::Relaxed);
            let prepare = |e: &crate::Engine, cancel: &AtomicBool| {
                PendingRemoveWarp::prepare(e.session_serial(), e.session_arc(), json!({"clip":id.0}), cancel)
            };
            assert!(prepare(&e, &cancelled).is_err());
            assert!((1..72_000).contains(&seen.load(Ordering::Relaxed)));
            let job = prepare(&e, &AtomicBool::new(false)).unwrap();
            file.as_file().set_len(1).unwrap();
            assert!(job.install(&mut e).is_err());
            let job = prepare(&e, &AtomicBool::new(false)).unwrap();
            e.transport.recording = true;
            assert!(job.install(&mut e).is_err());
            e.transport.recording = false;
            let job = prepare(&e, &AtomicBool::new(false)).unwrap();
            e.session_mut().edit.selected_clips.clear();
            assert!(job.install(&mut e).is_err());
            assert_eq!(e.session().find_clip(id).unwrap().1, &rendered);
            assert!(e.session().edit.selected_clips.is_empty());
        }
    }

    #[test]
    fn waveform_safety_offline_original_preserves_render_and_mapping() {
        let (mut e, _, id) = elastic_clip(12000, 500, 12000);
        let source = e.session().find_clip(id).unwrap().1.source().unwrap();
        e.execute("clip.elastic_properties", &json!({"clips":[id.0],"ratio":2.})).unwrap();
        let rendered = e.session().find_clip(id).unwrap().1.clone();
        let values = e.session().edit.values.clone();
        let audio = std::sync::Arc::clone(e.session().pool.get(source).unwrap());
        e.session_mut().pool.remove(source);
        let args = json!({"clips":[id.0]});
        assert!(e.execute("clip.remove_warp", &args).is_err());
        assert_eq!(e.session().find_clip(id).unwrap().1, &rendered);
        assert_eq!(e.session().edit.values, values);
        e.session_mut().pool.insert(source, audio);
        assert_eq!(e.execute("clip.remove_warp", &args).unwrap()["restored"], 1);
    }
    #[test]
    fn waveform_safety_inactive_playlist_survives_copy_save_reopen() {
        let (mut e, t, id) = elastic_clip(12000, 500, 12000);
        e.execute("clip.waveform_edit", &json!({"clip":id.0,"operation":"reverse","start":0,"end":12000})).unwrap();
        let original = e.session().find_clip(id).unwrap().1.source().unwrap();
        let before = e.session().pool.get(original).unwrap().buffer.channels[0].clone();
        e.execute("clip.elastic_properties", &json!({"clips":[id.0],"ratio":2.})).unwrap();
        e.execute("track.playlist_new", &json!({"track":t.0})).unwrap();
        assert!(e.session().find_clip(id).is_none());
        e.execute("edit.copy", &json!({"tracks":[t.0],"start":0,"end":1000})).unwrap();
        assert!(e.session().source(original).is_some());
        assert!(e.session().pool.get(original).is_some());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Playlist.scraft");
        crate::io::save_session(&mut e, path.to_str().unwrap()).unwrap();
        let mut e = crate::Engine::default();
        crate::io::open_session(&mut e, &path).unwrap();
        e.execute("track.playlist_select", &json!({"track":t.0,"index":0})).unwrap();
        let result = e.execute("clip.remove_warp", &json!({"clips":[id.0]})).unwrap();
        assert_eq!(result["restored"], 1);
        assert_eq!(e.session().find_clip(id).unwrap().1.source(), Some(original));
        let restored = &e.session().pool.get(original).unwrap().buffer.channels[0];
        assert_eq!(before.len(), restored.len());
        assert!(before.iter().zip(restored).all(|(a, b)| (a - b).abs() < 1e-6));
    }
    #[test]
    fn waveform_safety_extend_after_trim_restores_whole_original() {
        let (mut e, _, id) = elastic_clip(12000, 500, 12000);
        let original = e.session().find_clip(id).unwrap().1.clone();
        let ids = json!({"clips":[id.0]});
        e.execute("clip.elastic_properties", &json!({"clips":[id.0],"ratio":2.})).unwrap();
        e.execute("clip.waveform_edit", &json!({"clip":id.0,"operation":"trim","start":200,"end":12000})).unwrap();
        e.execute("edit.trim_to_file_boundaries", &ids).unwrap();
        assert_eq!(e.session().find_clip(id).unwrap().1.length, 24000);
        assert_eq!(e.execute("clip.remove_warp", &ids).unwrap()["restored"], 1);
        let restored = e.session().find_clip(id).unwrap().1;
        assert_eq!(restored.length, original.length);
        assert_eq!(restored.content, original.content);
    }
    #[test]
    fn waveform_safety_collapsed_trim_is_atomic() {
        let (mut e, _, id) = elastic_clip(12000, 500, 12000);
        e.execute("clip.elastic_properties", &json!({"clips":[id.0],"ratio":2.})).unwrap();
        let before = e.session().find_clip(id).unwrap().1.clone();
        let values = e.session().edit.values.clone();
        assert!(e.execute("clip.waveform_edit", &json!({"clip":id.0,"operation":"trim","start":1,"end":2})).is_err());
        assert_eq!(e.session().find_clip(id).unwrap().1, &before);
        assert_eq!(e.session().edit.values, values);
    }
    #[test]
    fn waveform_conform_before_and_after_render_preserves_source() {
        for before in [true, false] {
            let (mut e, _, id) = elastic_clip(12000, 500, 12000);
            let original = e.session().find_clip(id).unwrap().1.clone();
            let args = json!({"clips":[id.0],"ratio":2.});
            if before {
                e.execute("clip.conform_to_tempo", &json!({"clips":[id.0],"source_bpm":240})).unwrap();
            }
            e.execute("clip.elastic_properties", &args).unwrap();
            if !before {
                e.execute("clip.conform_to_tempo", &json!({"clips":[id.0],"source_bpm":60})).unwrap();
            }
            e.execute("clip.remove_warp", &args).unwrap();
            let clip = e.session().find_clip(id).unwrap().1;
            assert_eq!(clip.length, original.length);
            assert_eq!(clip.content, original.content);
        }
    }
    #[test]
    fn waveform_collapsed_handles_reject_restore_and_render() {
        let (mut e, _, id) = elastic_clip(12000, 500, 12000);
        let args = json!({"clips":[id.0],"ratio":2.});
        e.execute("clip.elastic_properties", &args).unwrap();
        let c = e.session_mut().find_clip_mut(id).unwrap();
        c.length = 1;
        if let soundcraft_model::ClipContent::Audio { offset, .. } = &mut c.content {
            *offset = 1;
        }
        let before = c.clone();
        let values = e.session().edit.values.clone();
        for cmd in ["clip.remove_warp", "clip.elastic_properties"] {
            assert!(e.execute(cmd, &args).is_err());
            assert_eq!(e.session().find_clip(id).unwrap().1, &before);
            assert_eq!(e.session().edit.values, values);
        }
    }
    #[test]
    fn waveform_cancelling_ratios_use_source_bounds() {
        for (timeline, ratio, bpm, recover) in [(24000., 0.5, 240., true), (6000., 2., 60., false)] {
            let (mut e, _, id) = elastic_clip(12000, 500, 12000);
            let args = json!({"clips":[id.0],"ratio":1.});
            e.execute("clip.elastic_properties", &args).unwrap();
            let rendered = e.session().find_clip(id).unwrap().1.source();
            let v = &mut e.session_mut().edit.values;
            v.remove(&format!("elastic.{}.render", id.0));
            for (name, x) in [("elastic.len", timeline), ("elastic.ratio", ratio), ("clip.bpm", bpm), ("clip.len0", 12000.)] {
                let key =
                    if let Some(part) = name.strip_prefix("elastic.") { format!("elastic.{}.{part}", id.0) } else { format!("{name}.{}", id.0) };
                v.insert(key, x);
            }
            assert_eq!(e.execute("clip.remove_warp", &args).is_ok(), recover);
            let c = e.session().find_clip(id).unwrap().1;
            assert_eq!(c.length, 12000);
            assert_eq!(c.source() == rendered, !recover);
        }
    }
    #[test]
    fn waveform_worker_hum_matches_direct_and_refuses_stale_audio() {
        use crate::cmd::waveform::PreparedHum;
        let (mut direct, _, id) = elastic_clip(12000, 500, 12000);
        let mut worker = crate::Engine::new(direct.session().clone());
        let params = json!({"clip":id.0,"start":500,"end":11500,"operation":"hum50","channel":"both","page":0});
        let prepare = || PreparedHum::prepare(worker.session_serial(), worker.session_arc(), params.clone()).unwrap();
        let job = prepare();
        let stale = prepare();
        direct.execute("clip.waveform_edit", &params).unwrap();
        job.install(&mut worker).unwrap();
        let samples = |e: &crate::Engine| crate::cmd::waveform::samples(e.session(), id).unwrap();
        assert_eq!(samples(&direct), samples(&worker));
        assert!(stale.install(&mut worker).is_err());
        assert!(worker.undo());
    }
    #[test]
    fn waveform_paste_keeps_exact_right_edge_and_bpm() {
        let (mut e, t, id) = elastic_clip(20000, 500, 12001);
        e.execute("clip.conform_to_tempo", &json!({"clips":[id.0],"source_bpm":30})).unwrap();
        let length = e.session().find_clip(id).unwrap().1.length;
        e.execute("edit.copy", &json!({"tracks":[t.0],"start":0,"end":length})).unwrap();
        e.execute("edit.paste", &json!({"tracks":[t.0],"at":20000})).unwrap();
        let copy = e.session().track(t).unwrap().clips().iter().find(|c| c.id != id).unwrap().id;
        e.execute("clip.conform_to_tempo", &json!({"clips":[copy.0]})).unwrap();
        assert_eq!(e.session().find_clip(copy).unwrap().1.length, length);
        e.execute("clip.remove_warp", &json!({"clips":[copy.0]})).unwrap();
        assert_eq!(e.session().find_clip(copy).unwrap().1.length, 12001);
    }
    #[test]
    fn waveform_editor_trim_recovers_exact_endpoint() {
        let (mut e, _, id) = elastic_clip(12009, 500, 12009);
        e.execute("clip.conform_to_tempo", &json!({"clips":[id.0],"source_bpm":6})).unwrap();
        let end = e.session().find_clip(id).unwrap().1.end();
        e.execute("clip.waveform_edit", &json!({"clip":id.0,"operation":"trim","start":0,"end":599})).unwrap();
        e.execute("edit.trim_clip", &json!({"clip":id.0,"end":end})).unwrap();
        assert_eq!(super::source_frames(e.session(), e.session().find_clip(id).unwrap().1).unwrap(), 12009);
    }
    #[test]
    fn waveform_returning_trim_recovers_exact_endpoint() {
        let (mut e, _, id) = elastic_clip(20000, 500, 12009);
        e.execute("clip.conform_to_tempo", &json!({"clips":[id.0],"source_bpm":6})).unwrap();
        let end = e.session().find_clip(id).unwrap().1.end();
        for stop in [end - 1, end] {
            e.execute("edit.trim_clip", &json!({"clip":id.0,"end":stop})).unwrap();
        }
        e.execute("clip.remove_warp", &json!({"clips":[id.0]})).unwrap();
        assert_eq!(e.session().find_clip(id).unwrap().1.length, 12009);
    }
    #[test]
    fn waveform_outward_trim_uses_a_stable_origin() {
        let offset = |extra: bool| {
            let (mut e, _, id) = elastic_clip(30000, 500, 12000);
            let c = e.session_mut().find_clip_mut(id).unwrap();
            c.stretch = 1.5;
            c.start = 20000;
            if let soundcraft_model::ClipContent::Audio { offset, .. } = &mut c.content {
                *offset = 1000;
            }
            if extra {
                e.execute("edit.trim_clip", &json!({"clip":id.0,"start":19998})).unwrap();
            }
            e.execute("edit.trim_clip", &json!({"clip":id.0,"start":19999})).unwrap();
            e.session().find_clip(id).unwrap().1.source_offset()
        };
        assert_eq!(offset(false), offset(true));
    }
    #[test]
    fn waveform_shuffle_trim_preserves_left_displacement() {
        let (mut e, _, id) = elastic_clip(20000, 500, 12000);
        e.session_mut().find_clip_mut(id).unwrap().stretch = 2.;
        e.session_mut().edit.edit_mode = soundcraft_model::EditMode::Shuffle;
        e.execute("edit.trim_clip", &json!({"clip":id.0,"start":1000,"end":9000})).unwrap();
        let c = e.session().find_clip(id).unwrap().1;
        assert_eq!((c.start, c.source_offset(), c.length), (0, 500, 9000));
    }
    #[test]
    fn waveform_true_legacy_warp_needs_unique_source_units() {
        for available in [12000, 48000] {
            let (mut e, _, id) = elastic_clip(available, 500, 12000);
            let args = json!({"clips":[id.0],"ratio":2.});
            e.execute("clip.elastic_properties", &args).unwrap();
            e.execute("clip.conform_to_tempo", &json!({"clips":[id.0],"source_bpm":60})).unwrap();
            for field in ["render", "base_len", "base_off"] {
                e.session_mut().edit.values.remove(&format!("elastic.{}.{field}", id.0));
            }
            let rendered = e.session().find_clip(id).unwrap().1.source();
            let result = e.execute("clip.remove_warp", &args);
            if available == 12000 {
                result.unwrap();
                assert_ne!(e.session().find_clip(id).unwrap().1.source(), rendered);
                assert_eq!(e.session().find_clip(id).unwrap().1.length, 12000);
            } else {
                // A previous 24000-frame clip conformed before rendering
                // can yield the same saved lengths and ratios.
                assert!(result.is_err());
                assert_eq!(e.session().find_clip(id).unwrap().1.source(), rendered);
            }
        }
    }
    #[test]
    fn waveform_legacy_warp_confirms_only_the_two_bounded_lengths_and_undo_keeps_the_render() {
        let (mut e, _, id) = elastic_clip(48000, 500, 12000);
        let original = e.session().find_clip(id).unwrap().1.source();
        let args = json!({"clip":id.0,"ratio":2.});
        e.execute("clip.elastic_properties", &args).unwrap();
        e.execute("clip.conform_to_tempo", &json!({"clips":[id.0],"source_bpm":60})).unwrap();
        let rendered = e.session().find_clip(id).unwrap().1.clone();
        let confirm = |frames: i64| json!({"clip":id.0,"original_frames":frames});
        assert!(e.execute("clip.remove_warp", &confirm(12000)).is_err());
        for field in ["render", "base_len", "base_off"] {
            e.session_mut().edit.values.remove(&format!("elastic.{}.{field}", id.0));
        }
        let choices = e.warp_recovery_choices(id).unwrap();
        let error = e.execute("clip.remove_warp", &args).unwrap_err().to_string();
        for n in choices {
            assert!(error.contains(&n.to_string()));
        }
        for invalid in
            [confirm(16000), confirm(0), json!({"clip":id.0,"original_frames":"12000"}), json!({"clips":[id.0,9999],"original_frames":12000})]
        {
            assert!(e.execute("clip.remove_warp", &invalid).is_err());
            assert_eq!(e.session().find_clip(id).unwrap().1, &rendered);
        }
        for n in [12000, 24000] {
            let result = e.execute("clip.remove_warp", &confirm(n)).unwrap();
            assert_eq!(result["restored"], 1);
            let clip = e.session().find_clip(id).unwrap().1;
            assert_eq!((clip.source(), clip.length), (original, n));
            assert!(e.warp_recovery_choices(id).is_none());
            e.execute("edit.undo", &json!({})).unwrap();
            assert_eq!(e.session().find_clip(id).unwrap().1, &rendered);
            assert_eq!(e.warp_recovery_choices(id), Some(choices));
        }
    }
    #[test]
    fn waveform_ambiguous_varispeed_preserves_both_baselines() {
        for playback in [true, false] {
            let (mut e, t, id) = elastic_clip(48000, 500, 12001);
            let args = json!({"clips":[id.0],"ratio":2.});
            e.execute("clip.elastic_properties", &args).unwrap();
            let key = format!("clip.len0.{}", id.0);
            if playback {
                e.execute("clip.conform_to_tempo", &json!({"clips":[id.0],"source_bpm":36})).unwrap();
            } else {
                // The old layout can keep the pre-render input in len0.
                let v = &mut e.session_mut().edit.values;
                v.insert(format!("elastic.{}.len", id.0), 24002.);
                v.insert(format!("elastic.{}.ratio", id.0), 1.);
                v.insert(format!("clip.bpm.{}", id.0), 240.);
                v.insert(key.clone(), 12001.);
            }
            for field in ["render", "base_len", "base_off"] {
                e.session_mut().edit.values.remove(&format!("elastic.{}.{field}", id.0));
            }
            e.execute("track.elastic", &json!({"track":t.0,"algorithm":"varispeed"})).unwrap();
            for ratio in [0.05, 1.] {
                e.execute("clip.elastic_properties", &json!({"clips":[id.0],"ratio":ratio})).unwrap();
                assert_eq!(e.session().edit.values[&key], 24002.);
                assert!(e.execute("clip.remove_warp", &args).is_err());
            }
            assert_eq!(e.session().find_clip(id).unwrap().1.length, 24002);
        }
    }
    #[test]
    fn waveform_conform_detaches_the_previous_baked_render() {
        let (mut e, _, id) = elastic_clip(12000, 500, 12000);
        let args = json!({"clips":[id.0],"ratio":2.});
        e.execute("clip.elastic_properties", &args).unwrap();
        let old = e.session().edit.values.clone();
        e.execute("clip.gain_render", &args).unwrap();
        let baked = e.session().find_clip(id).unwrap().1.source();
        e.session_mut().edit.values.extend(old);
        e.execute("clip.conform_to_tempo", &json!({"clips":[id.0],"source_bpm":60})).unwrap();
        assert_eq!(e.session().find_clip(id).unwrap().1.source(), baked);
        assert!(!e.session().edit.values.contains_key(&format!("elastic.{}.src", id.0)));
    }
    #[test]
    fn waveform_post_render_conform_keeps_explicit_units_without_render_marker() {
        let (mut e, _, id) = elastic_clip(48000, 500, 12000);
        let args = json!({"clips":[id.0],"ratio":2.});
        e.execute("clip.elastic_properties", &args).unwrap();
        e.execute("clip.conform_to_tempo", &json!({"clips":[id.0],"source_bpm":60})).unwrap();
        e.session_mut().edit.values.remove(&format!("elastic.{}.render", id.0));
        e.execute("clip.remove_warp", &args).unwrap();
        assert_eq!(e.session().find_clip(id).unwrap().1.length, 12000);
    }
    #[test]
    fn waveform_old_varispeed_cannot_read_beyond_the_entire_render() {
        let (mut e, _, id) = elastic_clip(12000, 500, 12000);
        let original = e.session().find_clip(id).unwrap().1.source();
        let args = json!({"clips":[id.0],"ratio":2.});
        e.execute("clip.elastic_properties", &args).unwrap();
        for field in ["render", "base_len", "base_off"] {
            e.session_mut().edit.values.remove(&format!("elastic.{}.{field}", id.0));
        }
        e.session_mut().find_clip_mut(id).unwrap().stretch = 0.5;
        e.execute("clip.remove_warp", &args).unwrap();
        let restored = e.session().find_clip(id).unwrap().1;
        assert_eq!((restored.source(), restored.length), (original, 12000));
    }
    #[test]
    fn waveform_legacy_varispeed_uses_only_visible_render_frames() {
        let (mut e, _, id) = elastic_clip(12000, 500, 12000);
        let args = json!({"clips":[id.0],"ratio":2.});
        e.execute("clip.elastic_properties", &args).unwrap();
        e.session_mut().edit.values.remove(&format!("elastic.{}.render", id.0));
        e.session_mut().find_clip_mut(id).unwrap().stretch = 2.;
        e.execute("clip.remove_warp", &args).unwrap();
        assert_eq!(e.session().find_clip(id).unwrap().1.length, 6000);
    }
    #[test]
    fn waveform_conform_recovers_an_exact_file_boundary_after_paste() {
        let (mut e, _, id) = elastic_clip(12001, 500, 12001);
        let params = json!({"clips":[id.0],"source_bpm":60});
        e.execute("clip.conform_to_tempo", &params).unwrap();
        // A whole pasted clip has no baseline on its new id.
        e.session_mut().edit.values.remove(&format!("clip.len0.{}", id.0));
        e.execute("clip.conform_to_tempo", &params).unwrap();
        e.execute("clip.remove_warp", &params).unwrap();
        assert_eq!(e.session().find_clip(id).unwrap().1.length, 12001);
    }
    #[test]
    fn waveform_repeated_fractional_conform_is_stable() {
        let (mut e, t, id) = elastic_clip(9601, 100, 9601);
        e.execute("track.elastic", &json!({"track":t.0,"algorithm":"varispeed"})).unwrap();
        e.execute("clip.elastic_properties", &json!({"clips":[id.0],"ratio":2.})).unwrap();
        for _ in 0..3 {
            e.execute("clip.conform_to_tempo", &json!({"clips":[id.0],"source_bpm":240})).unwrap();
            assert_eq!(e.session().find_clip(id).unwrap().1.length, 9601);
        }
    }
    #[test]
    fn waveform_rejects_an_incomplete_warp_without_creating_media() {
        let (mut e, _, id) = elastic_clip(12000, 500, 13000);
        let count = e.session().sources.len();
        assert!(e.execute("clip.elastic_properties", &json!({"clips":[id.0],"ratio":2.})).is_err());
        assert_eq!(e.session().sources.len(), count);
    }
    #[test]
    fn waveform_fractional_trim_keeps_the_exact_endpoints() {
        for (bpm, end, expected) in [(180, 18002, 12000), (90, 5, 6)] {
            let (mut e, _, id) = elastic_clip(12001, 500, 12001);
            let args = json!({"clips":[id.0],"source_bpm":bpm});
            e.execute("clip.conform_to_tempo", &args).unwrap();
            e.execute("clip.waveform_edit", &json!({"clip":id.0,"operation":"trim","start":1,"end":end})).unwrap();
            e.execute("clip.remove_warp", &args).unwrap();
            assert_eq!(e.session().find_clip(id).unwrap().1.length, expected);
        }
    }
    #[test]
    fn waveform_post_render_conform_keeps_original_length() {
        let (mut e, _, id) = elastic_clip(12000, 500, 12000);
        let args = json!({"clips":[id.0],"ratio":2.});
        e.execute("clip.elastic_properties", &args).unwrap();
        e.execute("clip.conform_to_tempo", &json!({"clips":[id.0],"source_bpm":60})).unwrap();
        e.session_mut().edit.values.remove(&format!("elastic.{}.render", id.0));
        e.execute("clip.remove_warp", &args).unwrap();
        assert_eq!(e.session().find_clip(id).unwrap().1.length, 12000);
    }
    #[test]
    fn waveform_ambiguous_legacy_conform_preserves_the_render() {
        let (mut e, _, id) = elastic_clip(30000, 500, 12000);
        let args = json!({"clips":[id.0],"ratio":2.});
        e.execute("clip.elastic_properties", &args).unwrap();
        let original = e.session().find_clip(id).unwrap().1.source();
        let v = &mut e.session_mut().edit.values;
        v.remove(&format!("elastic.{}.render", id.0));
        v.insert(format!("elastic.{}.len", id.0), 24000.);
        v.insert(format!("elastic.{}.ratio", id.0), 1.);
        v.insert(format!("clip.bpm.{}", id.0), 240.);
        v.insert(format!("clip.len0.{}", id.0), 12000.);
        assert!(e.execute("clip.remove_warp", &args).is_err());
        e.session_mut().edit.values.insert(format!("clip.bpm.{}", id.0), 180.);
        assert!(e.execute("clip.remove_warp", &args).is_err());
        for (bpm, length) in [(60, 12000), (180, 36000)] {
            e.execute("clip.conform_to_tempo", &json!({"clips":[id.0],"source_bpm":bpm})).unwrap();
            assert_eq!(e.session().find_clip(id).unwrap().1.length, length);
            assert!(e.execute("clip.remove_warp", &args).is_err());
            assert!(e.execute("clip.elastic_properties", &args).is_err());
        }
        assert_eq!(e.session().find_clip(id).unwrap().1.source(), original);
    }
    #[test]
    fn waveform_legacy_conformed_render_restores_input_units() {
        let (mut e, _, id) = elastic_clip(12000, 500, 12000);
        let args = json!({"clips":[id.0],"ratio":2.});
        e.execute("clip.elastic_properties", &args).unwrap();
        let v = &mut e.session_mut().edit.values;
        v.remove(&format!("elastic.{}.render", id.0));
        v.insert(format!("elastic.{}.len", id.0), 24000.);
        v.insert(format!("elastic.{}.ratio", id.0), 1.);
        v.insert(format!("clip.bpm.{}", id.0), 240.);
        v.insert(format!("clip.len0.{}", id.0), 12000.);
        e.execute("clip.remove_warp", &args).unwrap();
        assert_eq!(e.session().find_clip(id).unwrap().1.length, 12000);
    }
    #[test]
    fn waveform_trim_keeps_the_exact_conformed_end() {
        for (a, expected) in [(0, 12001), (1, 11999)] {
            let (mut e, _, id) = elastic_clip(12001, 500, 12001);
            let args = json!({"clips":[id.0],"source_bpm":60});
            e.execute("clip.conform_to_tempo", &args).unwrap();
            let result = e.execute("clip.waveform_edit", &json!({"clip":id.0,"operation":"trim","start":a,"end":6001})).unwrap();
            if a == 0 {
                assert_eq!(result["unchanged"], true);
            }
            e.execute("clip.remove_warp", &args).unwrap();
            assert_eq!(e.session().find_clip(id).unwrap().1.length, expected);
        }
    }
    #[test]
    fn waveform_conform_before_and_after_baking_uses_the_exact_input() {
        let (mut e, _, id) = elastic_clip(12001, 500, 12001);
        let half = json!({"clips":[id.0],"source_bpm":60});
        let warp = json!({"clips":[id.0],"ratio":2.});
        e.execute("clip.conform_to_tempo", &half).unwrap();
        e.execute("clip.elastic_properties", &warp).unwrap();
        assert_eq!(e.session().edit.values[&format!("elastic.{}.len", id.0)], 12001.);
        e.execute("clip.conform_to_tempo", &half).unwrap();
        assert_eq!(e.session().find_clip(id).unwrap().1.length, 6001);
        e.execute("clip.remove_warp", &warp).unwrap();
        assert_eq!(e.session().find_clip(id).unwrap().1.length, 12001);
        e.execute("clip.conform_to_tempo", &half).unwrap();
        assert_eq!(e.session().find_clip(id).unwrap().1.length, 6001);
    }
    #[test]
    fn waveform_odd_conform_and_varispeed_restore_original() {
        for varispeed in [false, true] {
            let (mut e, t, id) = elastic_clip(12001, 500, 12001);
            let args = json!({"clips":[id.0],"ratio":1.});
            e.execute("clip.elastic_properties", &args).unwrap();
            if varispeed {
                e.execute("track.elastic", &json!({"track":t.0,"algorithm":"varispeed"})).unwrap();
                e.execute("clip.elastic_properties", &json!({"clips":[id.0],"ratio":0.5})).unwrap();
            } else {
                e.execute("clip.conform_to_tempo", &json!({"clips":[id.0],"source_bpm":60})).unwrap();
            }
            assert_eq!(e.session().find_clip(id).unwrap().1.length, 6001);
            e.execute("clip.remove_warp", &args).unwrap();
            assert_eq!(e.session().find_clip(id).unwrap().1.length, 12001);
        }
    }
    #[test]
    fn waveform_legacy_bake_keeps_audio_on_trim_and_rewarp() {
        let (mut e, _, id) = elastic_clip(12000, 500, 12000);
        let args = json!({"clips":[id.0],"ratio":2.});
        e.execute("clip.elastic_properties", &args).unwrap();
        let old = e.session().edit.values.clone();
        e.execute("clip.gain_render", &args).unwrap();
        let baked = e.session().find_clip(id).unwrap().1.source();
        e.session_mut().edit.values.extend(old);
        e.execute("clip.waveform_edit", &json!({"clip":id.0,"operation":"trim","start":5,"end":5000})).unwrap();
        assert_eq!(e.session().find_clip(id).unwrap().1.source(), baked);
        assert!(!e.session().edit.values.contains_key(&format!("elastic.{}.src", id.0)));
        assert!(e.undo());
        e.execute("clip.elastic_properties", &args).unwrap();
        e.execute("clip.remove_warp", &args).unwrap();
        assert_eq!(e.session().find_clip(id).unwrap().1.source(), baked);
    }
    #[test]
    fn waveform_rewarping_retires_only_the_displaced_private_render() {
        let (mut e, _, id) = elastic_clip(12000, 500, 12000);
        let original = e.session().find_clip(id).unwrap().1.source().unwrap();
        let args = json!({"clips":[id.0],"ratio":2.});
        e.execute("clip.elastic_properties", &args).unwrap();
        let first = e.session().find_clip(id).unwrap().1.source().unwrap();
        e.execute("clip.elastic_properties", &json!({"clips":[id.0],"ratio":0.75})).unwrap();
        let second = e.session().find_clip(id).unwrap().1.source().unwrap();
        assert_ne!(first, second);
        assert!(e.session().pool.get(first).is_none() && e.session().source(first).is_none());
        assert!(e.session().pool.get(original).is_some());
        assert!(e.undo());
        assert!(e.session().pool.get(first).is_some());
        assert!(e.redo());
        e.execute("clip.remove_warp", &args).unwrap();
        assert_eq!(e.session().find_clip(id).unwrap().1.source(), Some(original));
        assert!(e.session().pool.get(second).is_none());
    }

    #[test]
    fn waveform_baking_keeps_private_original() {
        let (mut e, _, id) = elastic_clip(12000, 500, 12000);
        e.execute("clip.waveform_edit", &json!({"clip":id.0,"operation":"reverse","start":0,"end":12000})).unwrap();
        let original = e.session().find_clip(id).unwrap().1.source().unwrap();
        let args = json!({"clips":[id.0],"ratio":2.});
        e.execute("clip.elastic_properties", &args).unwrap();
        e.execute("clip.gain_render", &args).unwrap();
        assert!(e.session().pool.get(original).is_some());
        assert!(e.session().source(original).is_some());
    }
    #[test]
    fn waveform_baked_gain_can_warp_again_and_undo_restores_mapping() {
        let (mut e, _, id) = elastic_clip(12000, 500, 12000);
        let args = json!({"clips":[id.0],"ratio":2.});
        e.execute("clip.elastic_properties", &args).unwrap();
        let k = format!("elastic.{}.src", id.0);
        e.execute("clip.gain_render", &args).unwrap();
        assert!(!e.session().edit.values.contains_key(&k));
        assert!(e.undo());
        assert!(e.session().edit.values.contains_key(&k));
        assert!(e.redo());
        let baked = e.session().find_clip(id).unwrap().1.source().unwrap();
        e.execute("clip.elastic_properties", &args).unwrap();
        e.execute("clip.remove_warp", &args).unwrap();
        assert_eq!(e.session().find_clip(id).unwrap().1.source(), Some(baked));
    }
    #[test]
    fn waveform_zero_repair_preserves_warp_and_history() {
        let (mut e, _, id) = elastic_clip(12000, 500, 12000);
        let args = json!({"clips":[id.0],"ratio":2.});
        e.execute("clip.elastic_properties", &args).unwrap();
        let before = e.session_arc();
        e.execute("clip.waveform_edit", &json!({"clip":id.0,"operation":"repair","low_hz":100,"high_hz":400,"strength":0,"start":5000,"end":8000}))
            .unwrap();
        assert!(std::sync::Arc::ptr_eq(&before, &e.session_arc()));
        assert_eq!(e.execute("clip.remove_warp", &args).unwrap()["restored"], 1);
    }
    #[test]
    fn waveform_safety_repeated_trims_round_once() {
        let (mut e, _, id) = elastic_clip(12000, 500, 12000);
        e.execute("clip.elastic_properties", &json!({"clips":[id.0],"ratio":2.})).unwrap();
        for end in [24000, 23999] {
            e.execute("clip.waveform_edit", &json!({"clip":id.0,"operation":"trim","start":1,"end":end})).unwrap();
        }
        e.execute("clip.remove_warp", &json!({"clips":[id.0]})).unwrap();
        assert_eq!(e.session().find_clip(id).unwrap().1.length, 11999);
    }
    #[test]
    fn waveform_safety_different_rate_paste_is_atomic() {
        let (mut e, t, id) = elastic_clip(12000, 500, 12000);
        e.execute("clip.waveform_edit", &json!({"clip":id.0,"operation":"reverse","start":0,"end":12000})).unwrap();
        e.execute("edit.copy", &json!({"tracks":[t.0],"start":0,"end":12000})).unwrap();
        assert!(e.undo());
        assert!(!e.clipboard.retained_audio.is_empty());
        let mut s = soundcraft_model::Session { sample_rate: soundcraft_time::SampleRate::new(44100).unwrap(), ..Default::default() };
        let track = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        e.replace_session(s);
        let cb = e.clipboard.clone();
        let rev = e.revision;
        assert!(e.execute("edit.paste", &json!({"tracks":[track.0],"at":0})).is_err());
        assert_eq!(e.revision, rev);
        assert_eq!(e.clipboard, cb);
        assert!(e.session().sources.is_empty());
        assert_eq!(e.session().all_clips().count(), 0);
    }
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
