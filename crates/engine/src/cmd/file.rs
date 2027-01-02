//! File menu commands.
use super::{
    CommandSpec, always, bad, bool_or, clip_ids_param, has_selection, has_tracks, i64_or, position_param, range_param, str_param, track_param,
    tracks_param, tracks_required,
};

use crate::io::ImportTo;
use crate::{Engine, EngineError, Result, cmd};
use serde_json::{Value, json};
use soundcraft_ltc::{Decoder, Encoder};
use soundcraft_model::{Session, TrackId, TrackKind};
use soundcraft_time::{FrameRate, SampleRate, Timecode};
use std::collections::BTreeSet;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(noundo "session.new", "New...", ["File"], Some("Cmd+N"), "{name?: 'Untitled', sample_rate?: 48000, bit_depth?: 24, template?: blank|demo|<path of a saved template> (a template keeps its tracks, routing and settings, but no clips, at its own sample rate: a different `sample_rate` is refused; it keeps its own bit depth unless `bit_depth` is given), replace?: false}", always, new_session),
        cmd!(noundo "session.open", "Open Session...", ["File"], Some("Cmd+O"), "{path, replace?: false}", always, |e, p| {
            let path = str_param(p, "path").ok_or_else(|| bad("session.open", "`path` required"))?.to_string();
            // Root confinement first, so a path outside the read root is refused as such (craft-contrib automation roots).
            crate::file_access::check_read(&path).map_err(|err| bad("session.open", err))?;
            refuse_discarding(e, "session.open", p)?;
            let missing = crate::io::open_session(e, &path)?;
            Ok(json!({"name": e.session().name, "tracks": e.session().tracks.len(), "missing": missing}))
        }),
        cmd!(noundo "session.close", "Close Session", ["File"], Some("Cmd+Shift+W"), "{replace?: false}", always, |e, p| {
            refuse_discarding(e, "session.close", p)?;
            let mut s = Session::default();
            crate::new_session_view(&mut s);
            e.replace_session(s);
            e.path = None;
            Ok(json!({}))
        }),
        cmd!(noundo "session.save", "Save Session", ["File"], Some("Cmd+S"), "{path?, replace?: false}", always, |e, p| {
            let path = str_param(p, "path").map(str::to_string).or_else(|| e.path.clone()).ok_or_else(|| bad("session.save", "no path yet: pass `path` (Save As)"))?;
            refuse_replacing(e, "session.save", &crate::io::session_file(&path), p)?;
            save(e, &path)
        }),
        cmd!(noundo "session.save_as", "Save Session As...", ["File"], Some("Cmd+Shift+S"), "{path, replace?: false}", always, |e, p| {
            let path = str_param(p, "path").ok_or_else(|| bad("session.save_as", "`path` required"))?.to_string();
            refuse_replacing(e, "session.save_as", &crate::io::session_file(&path), p)?;
            save(e, &path)
        }),
        cmd!(query "session.save_copy_preview", "Preview Session Copy", [], None, "{} — audio readiness and linked audio count", always, |e, _| {
            Ok(crate::io::session_copy_preview(e))
        }),
        cmd!(noundo "session.save_copy", "Save Session Copy In...", ["File"], None, "{path, replace?: false}", always, |e, p| {
            let path = str_param(p, "path").filter(|p| !p.trim().is_empty()).ok_or_else(|| bad("session.save_copy", "`path` required"))?.to_string();
            let file = crate::io::session_file(&path);
            refuse_replacing(e, "session.save_copy", &file, p)?;
            let (destination, written, linked, warnings) = crate::io::save_session_copy_to(e, file)?;
            if cfg!(target_arch="wasm32"){
                return Ok(json!({"path":destination,"delivery":"download_requested","bundled_sources":written,"full_session_portability":"not_assessed"}));
            }
            Ok(with_warning(json!({"path":destination, "audio_files_written":written, "linked_audio":linked, "audio_complete":linked == 0 && warnings.is_empty(), "full_session_portability":"not_assessed"}), &warnings))
        }),
        cmd!(noundo "session.save_template", "Save As Template...", ["File"], None, "{path, replace?: false}", always, |e, p| {
            let path = str_param(p, "path").ok_or_else(|| bad("session.save_template", "`path` required"))?.to_string();
            let file = crate::io::session_file(&path);
            refuse_replacing(e, "session.save_template", &file, p)?;
            let mut s = e.session().clone();
            strip_to_template(&mut s);
            let text = s.to_json().map_err(|err| EngineError::Io(err.to_string()))?;
            // A template too large to open is not saved (#892).
            crate::io::session_size(file.display(), text.len() as u64, true)?;
            if cfg!(target_arch = "wasm32") {
                crate::io::write_file(&file.to_string_lossy(), text.as_bytes())?;
            } else {
                crate::io::replace_file(&file.with_extension("scraft.tmp"), &file, text.as_bytes())?;
            }
            e.wrote_other_session(&file);
            Ok(json!({"path": file}))
        }),
        cmd!("session.comments", "Session Comments", [], None, "{comments}", always, |e, p| {
            let comments = str_param(p, "comments").ok_or_else(|| bad("session.comments", "`comments` required"))?.to_string();
            e.session_mut().comments = comments;
            Ok(json!({}))
        }),
        cmd!(noundo "session.revert", "Revert Session to Saved...", ["File"], None, "{replace?: false}", |e| if e.path.is_some() { Ok(()) } else { Err("the session has not been saved".into()) }, |e, p| {
            let path = e.path.clone().ok_or_else(|| bad("session.revert", "the session has not been saved"))?;
            if e.is_dirty() && !cmd::flag_param(p, "session.revert", "replace")? {
                return Err(bad("session.revert", "the open session has unsaved changes: pass `replace: true` to discard them"));
            }
            // Reloading the saved file keeps the same session's track IDs, so copied track markers whose track
            // ID is still the saved file's track stay. Not when the file was written over with something else,
            // nor for an ID that Undo made free for another track since the save.
            let markers = e.clipboard.marker_state();
            let (replaced, floor) = (e.file_replaced, e.id_floor);
            let missing = crate::io::open_session(e, &path)?;
            e.clipboard.restore_track_markers(markers, &e.doc, |track| !replaced && track.0 < floor);
            Ok(json!({"missing": missing}))
        }),
        cmd!(query "session.recovery.list", "List Unsaved Work", [], None, "{} → searched (folders), autosaving, autosave_error?, not_searched?, found: [{dir, name, session_file, autosaved_unix, unfinished_recording, session_file_newer}], newest first: work a SoundCraft that crashed or closed left unsaved", always, |e, _| crate::recovery::list(e)),
        cmd!(noundo "session.recovery.open", "Recover Unsaved Work", [], None, "{dir: from session.recovery.list, replace?: false (true drops the open session's unsaved changes)} → name, path (null: save it as a new session), missing, removed (the recovery folder goes once all of it is safe in this session's own autosave)", always, |e, p| {
            let left = crate::recovery::target(e, "session.recovery.open", p, e.is_dirty())?;
            crate::recovery::open(e, &left)
        }),
        cmd!(noundo "session.recovery.discard", "Discard Unsaved Work", [], None, "{dir: from session.recovery.list} — deletes that unsaved work for good", always, |e, p| {
            let left = crate::recovery::target(e, "session.recovery.discard", p, e.is_dirty())?;
            crate::recovery::discard(&left)
        }),
        cmd!(
            "file.import_audio",
            "Audio...",
            ["File", "Import"],
            Some("Cmd+Shift+I"),
            "{path | paths: [..], track?: target track, at?: position, new_tracks?: true (default; false uses `track` or the selected audio track), link?: false (true plays the file from where it is instead of copying it into the session), media_folder?: one of the Media Folders (copies the audio there as a new recording, and plays it from there)}",
            always,
            import_audio
        ),
        cmd!(
            query "file.preview_audio",
            "Preview Audio File",
            [],
            None,
            "{path, at?, download?: true (false leaves a file kept online, as in OneDrive or iCloud, alone)} — plays an audio file that is not in the session, from second `at` of it on, without importing it; playback, `file.preview_stop` or another preview ends it",
            always,
            preview_audio
        ),
        cmd!(query "file.preview_stop", "Stop Preview", [], None, "{}", always, |e, _| {
            if e.live_audio {
                e.transport_requests.push(crate::TransportRequest::PreviewStop);
            }
            Ok(json!({}))
        }),
        cmd!(
            "file.import_midi",
            "MIDI...",
            ["File", "Import"],
            Some("Cmd+Alt+I"),
            "{path, at?, tempo_map?: true (false keeps the session's tempo and meter map)} — the result's `tempo_map_changed` says whether the file's tempo or meter changes replaced the session's",
            always,
            |e, p| {
                let path = str_param(p, "path").ok_or_else(|| bad("file.import_midi", "`path` required"))?.to_string();
                let at = position_param(e, "file.import_midi", p, "at")?.unwrap_or(0);
                let bytes = crate::io::read_file(&path)?;
                let before = e.session().tempo.clone();
                let tracks = crate::io::import_midi_bytes(e, &bytes, at, bool_or(p, "tempo_map", true))?;
                let sysex_packets: usize = tracks
                    .iter()
                    .filter_map(|id| e.session().track(*id))
                    .flat_map(|t| t.clips())
                    .map(|c| match &c.content {
                        soundcraft_model::ClipContent::Midi { sequence } => sequence.sysex.len(),
                        _ => 0,
                    })
                    .sum();
                let mut result = json!({"tracks": tracks, "tempo_map_changed": e.session().tempo != before});
                if sysex_packets > 0 {
                    result["sysex_packets"] = json!(sysex_packets);
                    result["warnings"] = json!([
                        "SysEx packets play through a plug-in instrument only. Built-in instruments and external MIDI outputs do not get them."
                    ]);
                }
                Ok(result)
            }
        ),
        cmd!(
            "file.import_video",
            "Video...",
            ["File", "Import"],
            Some("Cmd+Ctrl+I"),
            "{path, at?} — adds a Video track clip for the movie's picture (H.264, ProRes, Motion JPEG) and imports its audio onto a new track",
            always,
            |e, p| {
                let path = str_param(p, "path").ok_or_else(|| bad("file.import_video", "`path` required"))?.to_string();
                let at = position_param(e, "file.import_video", p, "at")?.unwrap_or(0).max(0);
                // When the app's import queue handed a movie over (`Engine::offer_movie`), this only places it. A
                // direct call reads the file. The path is checked the same way either way.
                crate::file_access::check_read(std::path::Path::new(&path)).map_err(crate::EngineError::Io)?;
                match e.take_movie(std::path::Path::new(&path)) {
                    crate::OfferedMovie::Ready(movie) => crate::io::place_movie(e, &path, *movie, at),
                    // The queue runs this on the UI thread, where reading the file would hold the window up. It
                    // reads the file again on its worker.
                    crate::OfferedMovie::Stale => Err(crate::EngineError::Io(format!("{path}: the file changed while it was being imported"))),
                    crate::OfferedMovie::None => {
                        // As in `decode_for`: a session never saved has no folder here to convert a long soundtrack into.
                        let large = crate::io::LargeImport::for_session(e, None);
                        let (rate, quality) = (e.session().sample_rate.hz(), e.src_quality());
                        let room = crate::io::remaining_decoded_audio(e.session());
                        let movie = crate::io::prepare_movie(&path, rate, quality, room, large.as_ref())?;
                        crate::io::place_movie(e, &path, movie, at)
                    }
                }
            }
        ),
        cmd!(noundo "file.bounce_mix", "Bounce Mix...", ["File"], Some("Cmd+Alt+B"), "{path, format?: wav|aiff|flac, bit_depth?: 16|24|32f, sample_rate?: integer Hz (8000..768000; default session rate), start?, end?, source?: main|bus name, normalize?: false (peak to -0.1 dBFS), target_lufs?: integrated loudness to normalize to (-70..0), true_peak_ceiling_db?: -1 (with target_lufs, -30..0; the gain is lowered to keep the true peak under it), dither?: true, fold_down?: stereo, replace?: false} → lufs and true_peak_db as written; with target_lufs also gain_db and a warning when the ceiling or silence kept it from the target; a warning and failed_plugins: [{plugin, track}] when plugins put out invalid audio and the rest was rendered without them; a warning and missing_audio: [{audio, track}] when audio files are missing and the mix was rendered without them; a warning and missing_plugins: [{plugin, track, reason}] when plugins could not be loaded; a warning and left_out: [name] when plugins that would be heard in the file are switched off after a crash (plugins.load_again loads them), so it is without them", always, bounce),
        cmd!(noundo "file.bounce_stems", "Bounce Stems...", [], None, "{dir, format?: wav|aiff|flac, bit_depth?: 16|24|32f, start?, end?, dither?: true, fold_down?: stereo} → files; a warning, failed_plugins (each with the files it is missing from), missing_audio and missing_plugins as file.bounce_mix gives them; left_out as file.bounce_mix gives it", has_tracks, |e, p| {
            let mut stems = stems_job(e, p)?;
            while let Some(job) = stems.next_stem()? {
                let path = job.path().to_path_buf();
                stems.finish_stem(path, job.run()?);
            }
            Ok(stems.reply())
        }),
        cmd!(noundo "file.export_midi", "MIDI...", ["File", "Export"], None, "{path, tracks?, replace?: false}", always, |e, p| {
            let path = str_param(p, "path").ok_or_else(|| bad("file.export_midi", "`path` required"))?.to_string();
            refuse_replacing(e, "file.export_midi", std::path::Path::new(&path), p)?;
            let only = if p.get("tracks").is_some() || p.get("track").is_some() { Some(tracks_param(e, "file.export_midi", p)?) } else { None };
            let bytes = crate::io::export_midi(e, only.as_deref())?;
            crate::io::write_file(&path, &bytes)?;
            e.wrote_other_session(std::path::Path::new(&path));
            Ok(json!({"path": path, "bytes": bytes.len()}))
        }),
        cmd!(
            noundo
            "file.stripe_ltc",
            "Linear Timecode...",
            ["File", "Export"],
            None,
            "{path, start?: '01:00:00:00', seconds?: 60 (max 3600), rate?: frame-rate label (default session rate), sample_rate?: integer Hz (default session rate), level_db?: -20 (-60..0), replace?: false} — writes a mono 24-bit WAV of LTC at `level_db`",
            always,
            stripe_ltc
        ),
        cmd!(
            query
            "file.read_ltc",
            "Read Linear Timecode...",
            [],
            None,
            "{path, rate?: '30' (auto when omitted), channel?: 0, speed?: 1.0, max_frames?: 4096}",
            always,
            read_ltc
        ),
        cmd!(noundo "file.export_session_text", "Session Info as Text...", ["File", "Export"], None, "{path?, replace?: false}", always, |e, p| {
            let text = crate::inspect::session_text(e);
            if let Some(path) = str_param(p, "path") {
                refuse_replacing(e, "file.export_session_text", std::path::Path::new(path), p)?;
                crate::io::write_file(path, text.as_bytes())?;
                e.wrote_other_session(std::path::Path::new(path));
            }
            Ok(json!({"text": text}))
        }),
        cmd!(
            clip_export "file.export_clips",
            "Export Clips as Files...",
            [],
            Some("Cmd+Shift+K"),
            "{dir, clips?, format?: wav|aiff|flac, bit_depth?: 16|24|32f} → written, and clipped: how many of the clips went over full scale and were cut off there (none in 32f)",
            always,
            crate::io::ClipExport::prepare
        ),
        cmd!(noundo "file.export_selected_tracks_as_session", "Selected Tracks as New Session...", ["File", "Export"], None, "{path, tracks?, replace?: false}", has_selection, |e, p| {
            let path = str_param(p, "path").ok_or_else(|| bad("file.export_selected_tracks_as_session", "`path` required"))?.to_string();
            refuse_replacing(e, "file.export_selected_tracks_as_session", &crate::io::session_file(&path), p)?;
            let keep = tracks_required(e, "file.export_selected_tracks_as_session", p)?;
            let mut s = e.session().clone();
            s.tracks.retain(|t| keep.contains(&t.id) || t.kind == soundcraft_model::TrackKind::Master);
            super::more_util::drop_settings_without_a_track(&mut s);
            s.markers.retain(|m| m.track.is_none_or(|t| s.tracks.iter().any(|kept| kept.id == t)));
            keep_used_media(&mut s);
            let mut tmp = crate::Engine::new(s);
            let (_, why) = crate::io::save_session_warned(&mut tmp, &path)?;
            e.wrote_other_session(&crate::io::session_file(&path));
            Ok(with_warning(json!({"path": path}), &why))
        }),
        cmd!(noundo "file.export_sibelius", "MusicXML...", ["File", "Export"], None, "{path, tracks?, replace?: false} — MIDI tracks as MusicXML (.musicxml)", always, |e, p| {
            write_score(e, p, "file.export_sibelius", false)
        }),
        cmd!(noundo "file.send_to_sibelius", "MusicXML", ["File", "Send To..."], None, "{path?, tracks?, replace?: false} — writes MusicXML for a notation program (to the temp folder when no `path`; a browser downloads it)", always, |e, p| {
            write_score(e, p, "file.send_to_sibelius", false)
        }),
        cmd!(noundo "file.print_score", "Print Score...", ["File"], Some("Cmd+P"), "{path?, tracks?, replace?: false} — engraves the MIDI tracks as a printable SVG page", always, |e, p| {
            write_score(e, p, "file.print_score", true)
        }),
        cmd!(
            "file.score_setup",
            "Score Setup...",
            ["File"],
            None,
            "{title?, composer?, bars_per_system?: 1..16, show_track_names?: bool} — returns the current setup",
            always,
            |e, p| {
                let mut setup = crate::score::ScoreSetup::from_session(e.session());
                if let Some(t) = str_param(p, "title") {
                    setup.title = t.to_string();
                }
                if let Some(c) = str_param(p, "composer") {
                    setup.composer = c.to_string();
                }
                if let Some(b) = p.get("bars_per_system").and_then(serde_json::Value::as_f64) {
                    setup.bars_per_system = if b.is_finite() { b.clamp(1.0, 16.0) as u32 } else { 4 };
                }
                if let Some(b) = p.get("show_track_names").and_then(serde_json::Value::as_bool) {
                    setup.show_track_names = b;
                }
                setup.store(e.session_mut());
                Ok(
                    json!({"title": setup.title, "composer": setup.composer, "bars_per_system": setup.bars_per_system, "show_track_names": setup.show_track_names}),
                )
            }
        ),
        cmd!(noundo "file.export_clip_groups", "Export Clip Groups...", [], None, "{path, clips?, replace?: false} — writes a .scgrp clip group file with its audio", always, |e, p| {
            let path = str_param(p, "path").ok_or_else(|| bad("file.export_clip_groups", "`path` required"))?.to_string();
            refuse_replacing(e, "file.export_clip_groups", &crate::io::written_file("file.export_clip_groups", &path), p)?;
            let ids = clip_ids_param(e, "file.export_clip_groups", p)?;
            let n = crate::clip_group_file::export(e, &ids, &path)?;
            e.wrote_other_session(&crate::clip_group_file::with_extension(&path));
            Ok(json!({"path": path, "clips": n}))
        }),
        cmd!(
            "file.import_clip_groups",
            "Clip Groups...",
            ["File", "Import"],
            None,
            "{path, track?: first target track (default: the selected one; new tracks when it can't play the clips), at?}. `shortened` counts the MIDI clips whose last notes aren't heard at this tempo, because the next clip starts there",
            always,
            |e, p| {
                let id = "file.import_clip_groups";
                let path = str_param(p, "path").ok_or_else(|| bad(id, "`path` required"))?.to_string();
                let at = position_param(e, id, p, "at")?.unwrap_or(e.session().edit.selection.start).max(0);
                let tracks = tracks_param(e, id, p)?;
                let named = ["track", "tracks"].iter().any(|key| p.get(key).is_some_and(|v| !v.is_null()));
                let (placed, shortened) = crate::clip_group_file::import(e, &path, &tracks, named, at)?;
                // A group with nothing to place changes nothing: no dirty session, no undo step, the selection stays.
                if !placed.is_empty() {
                    e.session_mut().edit.selected_clips.clone_from(&placed);
                }
                let mut out = json!({"clips": placed.iter().map(|c| c.0).collect::<Vec<_>>()});
                if shortened > 0 {
                    out["shortened"] = json!(shortened);
                    let clips = if shortened == 1 { "1 MIDI clip has" } else { &format!("{shortened} MIDI clips have") };
                    e.message(format!(
                        "{clips} no room for the last notes at this tempo, because the next clip starts there. Pull out the end to hear them"
                    ));
                }
                Ok(out)
            }
        ),
        cmd!(query "file.get_info", "Get Info...", ["File"], None, "{}", always, |e, _| Ok(crate::inspect::session(e, false))),
        #[cfg(any(unix, windows))]
        cmd!(noundo "media.configure", "Media Catalog Settings", [], None, "{enabled, folders: [full path, ..], preferred?: one of the folders, record_to?: one of the folders, forget_drives?: [folder, ..] (use these as they are now, also where the drive they were on is away)} (this computer's Media Folders)", always, configure_media),
        #[cfg(any(unix, windows))]
        cmd!(noundo "media.refresh", "Scan Media Folders", [], None, "{} — list the recordings in the Media Folders and bring online those the session is missing", always, |e, _| {
            let found = match e.take_refresh() {
                Some(found) => found,
                None => crate::managed::Refresh::new(e)?.run(|| false)?,
            };
            let online = found.apply(e);
            Ok(found.report(&online))
        }),
        #[cfg(any(unix, windows))]
        cmd!(query "media.sources", "Source Locations", [], None, "{} — where each audio file of the session is, or why it is offline", always, source_locations),
        cmd!(noundo "app.quit", "Quit", [], Some("Cmd+Q"), "{discard?} — sent by a script, unsaved work is offered at the next launch, or dropped with discard: true", always, |_, _| Ok(json!({"quit": true}))),
    ]
}

/// Writing over an existing file needs `replace: true` (see `io::replaces`).
pub(super) fn refuse_replacing(e: &Engine, id: &str, file: &std::path::Path, p: &Value) -> Result<()> {
    // First, so a path outside the write root is refused as such and never reported as existing.
    crate::file_access::check_write(file).map_err(EngineError::Io)?;
    if crate::io::replaces(e, id, file) && !bool_or(p, "replace", false) {
        return Err(bad(id, format!("{} already exists: pass `replace: true` to replace it", file.display())));
    }
    if !bool_or(p, "replace", false) && crate::io::changed_on_disk(e, id, file) {
        let why = "was changed outside this session since it was last opened or saved";
        return Err(bad(id, format!("{} {why}: pass `replace: true` to replace it, or save under another name", file.display())));
    }
    Ok(())
}

fn ltc_rate(e: &Engine, p: &Value, id: &str) -> Result<FrameRate> {
    let rate = match p.get("rate") {
        None => e.session().frame_rate,
        Some(value) => {
            let label = value.as_str().ok_or_else(|| bad(id, "`rate` must be a frame-rate label such as `30` or `29.97 Drop`"))?;
            FrameRate::ALL
                .into_iter()
                .find(|rate| rate.label().eq_ignore_ascii_case(label))
                .ok_or_else(|| bad(id, format!("unknown frame rate `{label}`")))?
        }
    };
    if !soundcraft_ltc::is_supported(rate) {
        return Err(bad(id, format!("LTC does not support {}", rate.label())));
    }
    Ok(rate)
}

fn detect_ltc_rate(channel: &[f32], sample_rate: SampleRate, speed: f64, fallback: FrameRate) -> FrameRate {
    let window = &channel[..channel.len().min((sample_rate.as_f64() * 10.0) as usize)];
    let mut best = fallback;
    let mut best_count = 0usize;
    let mut best_matches = false;
    let mut rates = vec![fallback];
    rates.extend(soundcraft_ltc::SUPPORTED_RATES.into_iter().filter(|rate| *rate != fallback));
    for rate in rates {
        let mut decoder = Decoder::new(sample_rate, rate);
        decoder.set_speed(speed);
        let mut count = 0usize;
        decoder.push(window, |_| count = count.saturating_add(1));
        // A higher hint can decode the same frames as the real rate. On a tie, prefer the
        // candidate whose measured rate agrees with itself.
        let matches = decoder.status().rate == Some(rate);
        if count > best_count || (count == best_count && matches && !best_matches) {
            best_count = count;
            best = rate;
            best_matches = matches;
        }
    }
    best
}

/// The most bytes `file.read_ltc` reads from a file: 512 MiB, about an hour of 48 kHz mono 24-bit audio.
const MAX_LTC_FILE_BYTES: u64 = 512 << 20;

/// The bytes of the file at `path`, read no further than one byte past `limit`: a file of exactly
/// `limit` bytes is read, a longer one (however it grew while being read) is refused.
fn read_ltc_bytes(path: &str, limit: u64) -> Result<Vec<u8>> {
    let bytes = crate::io::read_file_capped(path, limit)?;
    if bytes.len() as u64 > limit {
        return Err(EngineError::Io(format!("{path}: too large to read (at most {limit} bytes)")));
    }
    Ok(bytes)
}

/// Longest LTC file `file.stripe_ltc` writes, in seconds.
const MAX_LTC_SECONDS: f64 = 3600.0;

fn stripe_ltc(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "file.stripe_ltc";
    let path = str_param(p, "path").ok_or_else(|| bad(id, "`path` required"))?.to_string();
    let wav = std::path::Path::new(&path).extension().and_then(std::ffi::OsStr::to_str).is_some_and(|ext| ext.eq_ignore_ascii_case("wav"));
    if !wav {
        return Err(bad(id, "`path` must end in .wav"));
    }
    let replace = bool_or(p, "replace", false);
    refuse_replacing(e, id, std::path::Path::new(&path), p)?;
    crate::io::preflight_export_destination(e, id, std::path::Path::new(&path), replace)?;
    let rate = ltc_rate(e, p, id)?;
    let start_text = match p.get("start") {
        None => "01:00:00:00",
        Some(value) => value.as_str().ok_or_else(|| bad(id, "`start` must be a timecode string such as `01:00:00:00`"))?,
    };
    let start = Timecode::parse(start_text).map_err(|err| bad(id, err.to_string()))?;
    let seconds = match p.get("seconds") {
        None => 60.0,
        Some(value) => value.as_f64().filter(|seconds| seconds.is_finite()).ok_or_else(|| bad(id, "`seconds` must be a finite number"))?,
    };
    if seconds <= 0.0 {
        return Err(bad(id, "`seconds` must be greater than 0"));
    }
    if seconds > MAX_LTC_SECONDS {
        return Err(bad(id, format!("`seconds` must be at most {MAX_LTC_SECONDS:.0} s")));
    }
    let level_db = match p.get("level_db") {
        None => -20.0,
        Some(value) => value.as_f64().filter(|level| level.is_finite()).ok_or_else(|| bad(id, "`level_db` must be a finite number"))?,
    };
    if !(-60.0..=0.0).contains(&level_db) {
        return Err(bad(id, "`level_db` must be between -60 and 0 dBFS"));
    }
    let sample_rate = match p.get("sample_rate") {
        None => e.session().sample_rate,
        Some(value) => {
            let hz = value.as_u64().and_then(|n| u32::try_from(n).ok()).ok_or_else(|| bad(id, "`sample_rate` must be an integer number of Hz"))?;
            SampleRate::new(hz).map_err(|err| bad(id, err.to_string()))?
        }
    };
    let frames_f = sample_rate.as_f64() * seconds;
    if !frames_f.is_finite() || frames_f <= 0.0 || frames_f > crate::io::render_limit(1) as f64 {
        return Err(bad(id, "`seconds` is too long to generate at this sample rate"));
    }
    let frames = frames_f.round() as usize;
    if frames == 0 {
        return Err(bad(id, "`seconds` is too short to generate any samples"));
    }
    let mut encoder = Encoder::new(sample_rate, rate, level_db as f32).map_err(|err| bad(id, err.to_string()))?;
    encoder.start(start).map_err(|err| bad(id, err.to_string()))?;
    let mut samples = Vec::new();
    samples.try_reserve_exact(frames).map_err(|_| bad(id, "not enough memory to generate this LTC file"))?;
    samples.resize(frames, 0.0);
    encoder.fill(&mut samples);
    let buffer = craft_audio::AudioBuffer { sample_rate: sample_rate.hz(), channels: vec![samples] };
    let options = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Int24);
    let bytes = craft_audio::encode(&buffer, &options).map_err(|err| EngineError::Io(err.to_string()))?;
    write_ltc_file(e, id, &path, &bytes, replace)?;
    e.wrote_other_session(std::path::Path::new(&path));
    Ok(json!({
        "path": path,
        "bytes": bytes.len(),
        "channels": 1,
        "sample_rate": sample_rate.hz(),
        "frames": frames,
        "seconds": frames as f64 / sample_rate.as_f64(),
        "rate": rate.label(),
        "start": start.format(rate),
        "level_db": level_db,
    }))
}

/// Write the encoded LTC bytes after rechecking the destination: encoding can take a while, and
/// another process may have retargeted the path at session media or the open session meanwhile.
fn write_ltc_file(e: &Engine, id: &str, path: &str, bytes: &[u8], replace: bool) -> Result<()> {
    crate::io::preflight_export_destination(e, id, std::path::Path::new(path), replace)?;
    if replace { crate::io::write_file(path, bytes) } else { crate::io::write_file_new(path, bytes) }
}

fn read_ltc(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "file.read_ltc";
    let path = str_param(p, "path").ok_or_else(|| bad(id, "`path` required"))?.to_string();
    // Every parameter is checked before the file is read, so a bad request costs nothing.
    let channel_index = match p.get("channel") {
        None => 0,
        Some(value) => usize::try_from(value.as_u64().ok_or_else(|| bad(id, "`channel` must be a non-negative integer"))?)
            .map_err(|_| bad(id, "`channel` is out of range"))?,
    };
    let speed = match p.get("speed") {
        None => 1.0,
        Some(value) => value.as_f64().filter(|speed| speed.is_finite()).ok_or_else(|| bad(id, "`speed` must be a finite number"))?,
    };
    let speed = speed.clamp(0.25, 4.0);
    let explicit_rate = if p.get("rate").is_some() { Some(ltc_rate(e, p, id)?) } else { None };
    let max_frames = i64_or(p, "max_frames", 4096).clamp(1, 65_536) as usize;

    let bytes = read_ltc_bytes(&path, MAX_LTC_FILE_BYTES)?;
    let ext = std::path::Path::new(&path).extension().and_then(std::ffi::OsStr::to_str);
    // Decoding stops at the import limit, so a capture that is short on bytes but long in samples
    // (a compressed one) is refused instead of scanned.
    let opts = craft_audio::DecodeOptions::default().with_max_samples(crate::io::MAX_IMPORT_SAMPLES as u64);
    let (info, buffer) = craft_audio::decode_with(&bytes, ext, &opts).map_err(|err| match err {
        craft_audio::AudioError::TooLarge(_) => {
            EngineError::Io(format!("{path}: too large to read (at most {} samples): {err}", crate::io::MAX_IMPORT_SAMPLES))
        }
        _ => EngineError::Io(format!("{path}: {err}")),
    })?;
    let channel = buffer
        .channels
        .get(channel_index)
        .ok_or_else(|| bad(id, format!("channel {channel_index} is outside the file's {} channels", buffer.num_channels())))?;
    let sample_rate = SampleRate::new(info.sample_rate).map_err(|_| bad(id, "the file's sample rate is out of range"))?;
    let rate = match explicit_rate {
        Some(rate) => rate,
        None => {
            let fallback = if soundcraft_ltc::is_supported(e.session().frame_rate) { e.session().frame_rate } else { FrameRate::Fps30 };
            detect_ltc_rate(channel, sample_rate, speed, fallback)
        }
    };

    let mut decoder = Decoder::new(sample_rate, rate);
    decoder.set_speed(speed);
    let mut frames = Vec::new();
    let mut first = None;
    let mut last = None;
    let mut count = 0u64;
    let mut directions = std::collections::BTreeSet::new();
    decoder.push(channel, |frame| {
        count = count.saturating_add(1);
        first.get_or_insert((frame.timecode, frame.rate));
        last = Some((frame.timecode, frame.rate));
        directions.insert(frame.direction.as_str());
        if frames.len() < max_frames {
            frames.push(json!({
                "timecode": frame.timecode.format(frame.rate),
                "rate": frame.rate.label(),
                "direction": frame.direction.as_str(),
                "sample": frame.sample,
                "parity_ok": frame.parity_ok,
                "measured_fps": frame.measured_fps,
            }));
        }
    });
    let status = decoder.status();
    Ok(json!({
        "path": path,
        "sample_rate": info.sample_rate,
        "channels": info.channels,
        "frames_seen": count,
        "first": first.map(|(timecode, rate)| timecode.format(rate)),
        "last": last.map(|(timecode, rate)| timecode.format(rate)),
        "rate": status.rate.map(|rate| rate.label()),
        "directions": directions.into_iter().collect::<Vec<_>>(),
        "parity_errors": status.parity_errors,
        "errors": status.errors,
        "locked": status.locked,
        "speed": speed,
        "frames": frames,
        "truncated": count > max_frames as u64,
    }))
}

/// Refuses `id`, which puts another session in place of the open one, while the open one has
/// unsaved changes, unless `replace: true` says to discard them.
fn refuse_discarding(e: &Engine, id: &str, p: &Value) -> Result<()> {
    if e.is_dirty() && !cmd::flag_param(p, id, "replace")? {
        return Err(bad(id, "the open session has unsaved changes: save it first, or pass `replace: true` to discard them"));
    }
    Ok(())
}

fn new_session(e: &mut Engine, p: &Value) -> Result<Value> {
    let name = str_param(p, "name").unwrap_or("Untitled").to_string();
    let sr =
        SampleRate::new(i64_or(p, "sample_rate", 48_000).clamp(0, i64::from(u32::MAX)) as u32).map_err(|err| bad("session.new", err.to_string()))?;
    let bit_depth = match p.get("bit_depth").map(Value::to_string).as_deref().map(|depth| depth.trim_matches('"')) {
        None => None,
        Some("16") => Some(soundcraft_model::BitDepthSetting::Int16),
        Some("24") => Some(soundcraft_model::BitDepthSetting::Int24),
        Some("32" | "32f") => Some(soundcraft_model::BitDepthSetting::Float32),
        Some(_) => return Err(bad("session.new", "bit_depth must be 16, 24, 32, or \"32f\"")),
    };
    let mut s = match str_param(p, "template").map(str::trim) {
        None | Some("" | "blank") => {
            let mut s = Session::new(name.clone(), sr);
            crate::new_session_view(&mut s);
            s
        }
        Some("demo") => {
            let mut s = crate::demo::demo_session();
            crate::new_session_view(&mut s);
            s
        }
        Some(path) => template_session(path, requested_rate(p)?)?,
    };
    s.name = name;
    if let Some(bit_depth) = bit_depth {
        s.bit_depth = bit_depth;
    }
    refuse_discarding(e, "session.new", p)?;
    e.replace_session(s);
    e.path = None;
    Ok(json!({"name": e.session().name, "sample_rate": e.session().sample_rate.hz()}))
}

/// The sample rate `p` asks for, or `None` when it names none. Only a whole number of Hz is a
/// rate: any other value is refused rather than rounded or defaulted, so a template is never
/// measured against a rate the caller didn't give.
fn requested_rate(p: &Value) -> Result<Option<SampleRate>> {
    let refused = |v: &Value| bad("session.new", format!("`sample_rate` must be a whole number of Hz, not {v}"));
    let hz = match p.get("sample_rate") {
        None | Some(Value::Null) => return Ok(None),
        Some(v @ Value::Number(n)) => n
            .as_u64()
            .or_else(|| n.as_f64().filter(|f| f.fract() == 0.0 && *f >= 0.0 && *f <= f64::from(u32::MAX)).map(|f| f as u64))
            .and_then(|hz| u32::try_from(hz).ok())
            .ok_or_else(|| refused(v))?,
        Some(v) => return Err(refused(v)),
    };
    SampleRate::new(hz).map(Some).map_err(|err| bad("session.new", err.to_string()))
}

/// What a template keeps of `s`: its tracks, routing and settings, without clips or media, or
/// anything kept for a clip or file (MIDI performances, Auto Rename schemes, the selection of them,
/// the sample a Sampler plays, the impulse response a Convolution Reverb plays).
fn strip_to_template(s: &mut Session) {
    for t in &mut s.tracks {
        for pl in &mut t.playlists {
            pl.clips.clear()
        }
        // What a plugin plays names a source, and the sources go.
        for plugin in crate::track_plugins_mut(t) {
            plugin.sample = None;
        }
    }
    s.sources.clear();
    s.videos.clear();
    crate::clip_effects::clear_room_tone(s);
    s.midi_originals.clear();
    s.auto_names.clear();
    for key in super::event::stale_scale_spans(s, None) {
        s.edit.values.remove(&key);
    }
    s.edit.selected_clips.clear();
    s.edit.selected_sources.clear();
}

/// Drops the audio, movies and MIDI performances that no clip on any playlist and no plugin of the
/// session's tracks uses, as for a session made of some of another's tracks.
fn keep_used_media(s: &mut Session) {
    let clips: BTreeSet<_> = s.all_clips().map(|c| c.id).collect();
    let schemes: BTreeSet<_> = s.all_clips().filter_map(|c| c.auto_name).collect();
    let movies: BTreeSet<_> = s.all_clips().filter_map(|c| c.video_source()).collect();
    // A warped clip plays a rendered file and goes back to the one it was rendered from.
    let unwarped = s.all_clips().filter_map(|c| super::clip::warp_original(s, c.id)).map(|orig| orig.source);
    let played = s.all_clips().filter_map(|c| c.source()).chain(s.tracks.iter().flat_map(crate::plugin_sources));
    let audio: BTreeSet<_> = played.chain(unwarped).collect();
    for src in s.sources.iter().filter(|src| !audio.contains(&src.id)) {
        // Not `remove`: that hands the audio back, and reads a recording played from disk whole for it.
        s.pool.discard(src.id);
    }
    s.sources.retain(|src| audio.contains(&src.id));
    s.videos.retain(|v| movies.contains(&v.id));
    s.midi_originals.retain(|clip, _| clips.contains(&soundcraft_model::ClipId(*clip)));
    s.auto_names.retain(|id, _| schemes.contains(id));
    for key in super::event::stale_scale_spans(s, None) {
        s.edit.values.remove(&key);
    }
    // As when a file is cleared from the Clip List: nothing is left for the room tone to play.
    if s.room_tone.is_none_or(|t| !audio.contains(&t.source)) {
        crate::clip_effects::clear_room_tone(s);
    }
    s.edit.selected_clips.retain(|c| clips.contains(c));
    s.edit.selected_sources.retain(|f| audio.contains(f));
}

/// The session the template file at `path` starts, read with the checks and size limit any
/// session has. It has no clips, media or folder, whatever the file holds. Markers, automation
/// and the tempo map are kept in samples, so the template's own rate is kept: a different
/// `rate` is refused rather than moving them.
fn template_session(path: &str, rate: Option<SampleRate>) -> Result<Session> {
    let refused = |why: String| bad("session.new", format!("cannot use the template: {why}"));
    let text = crate::io::read_session_text(path).map_err(|err| refused(err.to_string()))?;
    let mut s = Session::from_json(&text).map_err(|err| refused(format!("{path}: {err}")))?;
    if let Some(rate) = rate
        && rate != s.sample_rate
    {
        return Err(refused(format!(
            "{path} is at {} Hz, not {} Hz: leave out `sample_rate` to use the template's rate",
            s.sample_rate.hz(),
            rate.hz()
        )));
    }
    strip_to_template(&mut s);
    s.folder = None;
    Ok(s)
}

/// The folders listed in `media.configure`'s optional parameter `key`.
#[cfg(any(unix, windows))]
fn p_paths(params: &Value, key: &str) -> Result<Vec<std::path::PathBuf>> {
    let list = params.get(key).cloned().unwrap_or_else(|| json!([]));
    serde_json::from_value(list).map_err(|err| bad("media.configure", format!("`{key}`: {err}")))
}

#[cfg(any(unix, windows))]
fn configure_media(e: &mut Engine, params: &Value) -> Result<Value> {
    let settings: crate::managed::Settings = serde_json::from_value(params.clone()).map_err(|err| bad("media.configure", err.to_string()))?;
    let mut old = e.media_catalog.clone();
    for folder in p_paths(params, "forget_drives")? {
        old.mounts.remove(&folder);
    }
    e.set_media_catalog(settings.replacing(&old)?);
    let mut set = json!(&e.media_catalog);
    // Where a drive is mounted can be outside the folders a caller may read.
    if let Some(set) = set.as_object_mut() {
        set.remove("mounts");
    }
    Ok(set)
}

#[cfg(any(unix, windows))]
fn source_locations(e: &mut Engine, _: &Value) -> Result<Value> {
    let s = e.session();
    let row = |src: &soundcraft_model::Source| {
        let location = src.reference.location.as_ref();
        let mut v = json!({
            "source": src.id,
            "name": src.name,
            "identity": src.media_identity,
            "linked": crate::io::linked(src),
            "saved_path": src.path,
            "active_path": location.and_then(|r| r.as_ref().ok()),
            "offline_reason": location.and_then(|r| r.as_ref().err()),
            "loaded": s.pool.contains(src.id),
        });
        crate::inspect::add_playback(&mut v, s, src);
        v
    };
    Ok(Value::Array(s.sources.iter().map(row).collect()))
}

/// Saves the session at `path`. `warning` says what could not be saved with it.
fn save(e: &mut Engine, path: &str) -> Result<Value> {
    let folder = match &e.recovered {
        Some(crate::autosave::Recovery::MissingAudio(left)) if crate::file_access::current().is_none() => Some(left.dir.clone()),
        _ => None,
    };
    let (written, why) = crate::io::save_session_warned(e, path)?;
    let mut result = json!({"path": path, "audio_files_written": written});
    if let Some(folder) = folder {
        result["recovery_folder"] = json!(folder.to_string_lossy());
        result["recovery_acknowledged"] = json!(e.recovered.is_none());
    }
    Ok(with_warning(result, &why))
}

/// `result` of a save, with what it could not do as its `warning`.
fn with_warning(mut result: Value, why: &[String]) -> Value {
    if !why.is_empty() {
        result["warning"] = json!(why.join("\n"));
    }
    result
}

/// The audio of `path`, read for `to`.
fn decode_for(e: &Engine, path: &str, to: ImportTo<'_>) -> Result<crate::io::DecodedImport> {
    let (rate, quality) = (e.session().sample_rate.hz(), e.src_quality());
    let room = crate::io::remaining_decoded_audio(e.session());
    match to {
        // A long file that can't play from disk as it is gets converted into the saved session's
        // folder. A session never saved has none here: the file is held in memory, or refused when
        // it is too long for that.
        ImportTo::Session => crate::io::decode_import_into(path, rate, quality, room, crate::io::LargeImport::for_session(e, None).as_ref()),
        #[cfg(any(unix, windows))]
        ImportTo::Link => crate::io::decode_link(path, rate, quality, room, &e.media_catalog),
        #[cfg(any(unix, windows))]
        ImportTo::MediaFolder(folder) => crate::io::decode_into(path, rate, quality, room, &e.media_catalog, folder),
        #[cfg(not(any(unix, windows)))]
        _ => Err(bad("file.import_audio", "the browser has no files to link")),
    }
}

/// `file.preview_audio`: hands the file to the host to play, which opens and reads it on a thread of
/// its own and says on the status line when it can't be played. For automation it is opened here,
/// under the folders it may read, and the reply says when that fails. Without an audio output nothing is
/// sent, and the reply says so.
#[cfg(not(target_arch = "wasm32"))]
fn preview_audio(e: &mut Engine, p: &Value) -> Result<Value> {
    let path = str_param(p, "path").ok_or_else(|| bad("file.preview_audio", "`path` required"))?;
    let at = match p.get("at") {
        None | Some(Value::Null) => 0.0,
        Some(v) => v.as_f64().filter(|at| *at >= 0.0).ok_or_else(|| bad("file.preview_audio", "`at` must be a number of seconds, 0 or more"))?,
    };
    let download = match p.get("download") {
        None | Some(Value::Null) => true,
        Some(v) => v.as_bool().ok_or_else(|| bad("file.preview_audio", "`download` must be true or false"))?,
    };
    // Judged by where the transport will be once the requests before this one have run.
    use crate::TransportRequest as R;
    let runs = e.transport_requests.iter().fold(e.transport.recording, |runs, r| match r {
        // (a second Record ends the take, and playback goes on)
        R::HalfSpeed | R::Record(_) | R::RecordInto(..) => true,
        R::Stop | R::Pause | R::TogglePlay | R::ResetSession => false,
        _ => runs,
    });
    if super::midi::plays_on(e) || runs {
        return Err(bad("file.preview_audio", "stop playback first"));
    }
    let file = std::path::Path::new(path);
    let now = !e.live_audio || crate::file_access::current().is_some();
    let source = if now { crate::io::PreviewSource::open(file)? } else { crate::io::PreviewSource::later(file) };
    let source = source.downloading(download);
    // A stalled output plays nothing either, until it asks for audio again.
    let heard = e.live_audio && !e.output_stalled;
    let mut reply = json!({"path": path, "sent": heard});
    if heard {
        e.preview = Some(source);
        // Only the newest is played: the host takes one file for one request.
        e.transport_requests.retain(|r| !matches!(r, crate::TransportRequest::Preview { .. }));
        e.transport_requests.push(crate::TransportRequest::Preview { path: path.to_owned(), at });
    } else {
        reply["reason"] = json!("no_audio_output");
        reply["message"] = json!("there is no audio output to play the file on (the CLI and headless MCP have none)");
    }
    Ok(reply)
}

#[cfg(target_arch = "wasm32")]
fn preview_audio(_: &mut Engine, _: &Value) -> Result<Value> {
    Err(bad("file.preview_audio", "the browser has no files to play"))
}

/// What `file.import_audio` is to do with its files.
fn import_to(p: &Value) -> Result<ImportTo<'_>> {
    match (bool_or(p, "link", false), p.get("media_folder").filter(|f| !f.is_null())) {
        (false, None) => Ok(ImportTo::Session),
        (true, None) => Ok(ImportTo::Link),
        (false, Some(Value::String(folder))) => Ok(ImportTo::MediaFolder(std::path::Path::new(folder))),
        (false, Some(_)) => Err(bad("file.import_audio", "`media_folder` is the path of a Media Folder")),
        (true, Some(_)) => Err(bad("file.import_audio", "`link` plays the file from where it is: it can't also go to a `media_folder`")),
    }
}

fn import_audio(e: &mut Engine, p: &Value) -> Result<Value> {
    let mut paths: Vec<String> =
        p.get("paths").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
    if let Some(one) = str_param(p, "path") {
        paths.push(one.to_string());
    }
    if paths.is_empty() {
        return Err(bad("file.import_audio", "`path` or `paths` required"));
    }
    let at = position_param(e, "file.import_audio", p, "at")?.unwrap_or(0).max(0);
    let target = import_audio_target(e, p)?;
    let to = import_to(p)?;
    #[cfg(any(unix, windows))]
    if let ImportTo::MediaFolder(folder) = to {
        e.media_catalog.check_destination(folder)?;
    }
    #[cfg(any(unix, windows))]
    let mut copies = Vec::new();
    let mut out = Vec::new();
    // Files converted on the way are kept only once every file is placed.
    let mut converted: Vec<crate::io::Placed> = Vec::new();
    for path in &paths {
        let file = std::path::Path::new(path);
        let name = file.file_name().and_then(std::ffi::OsStr::to_str).unwrap_or("Audio").to_string();
        // Audio the app decoded on a worker thread (`Engine::offer_import`) is only placed here;
        // the path is checked the same way either way.
        crate::file_access::check_read(file).map_err(crate::EngineError::Io)?;
        // The session may hold more by now than it did when that began: then it is read again.
        let d = match e.take_import(file, to) {
            Some(d) if d.fits(e.session()) => d,
            // (dropped before the file is read again, so its audio is not held twice)
            stale => {
                let no_folder = stale.and_then(|d| d.no_folder);
                decode_for(e, path, to).map_err(|err| crate::io::why_unconverted(err, no_folder.as_deref()))?
            }
        };
        if to == ImportTo::Link
            && let Some(why) = d.link.as_ref().and_then(|l| l.refusal(e.path.as_deref()))
        {
            return Err(bad("file.import_audio", format!("a session couldn't open {path} again ({why}): import it instead of linking it")));
        }
        #[cfg(any(unix, windows))]
        let d = {
            let mut d = d;
            copies.extend(d.take_copy()?);
            d
        };
        let (r, placed) = crate::io::place_decoded(e, &name, d, Some(path.as_str()), target, at)?;
        out.push(r);
        converted.push(placed);
    }
    // All of them or none, and only once every clip has its place: an error undoes the clips.
    #[cfg(any(unix, windows))]
    craft_media_catalog::PendingWave::publish_batch(copies).map_err(|err| crate::EngineError::Io(err.to_string()))?;
    converted.into_iter().for_each(crate::io::Placed::keep);
    let warnings: Vec<&str> = out.iter().filter_map(|r| r["warning"].as_str()).collect();
    let warning = (!warnings.is_empty()).then(|| warnings.join("\n"));
    let mut r = json!({"imported": out});
    if let Some(why) = warning {
        r["warning"] = json!(why);
    }
    Ok(r)
}

/// Destination for `file.import_audio`: an explicit `track` wins; otherwise `new_tracks`
/// (default true) creates a new track per file, and `new_tracks: false` uses the selected
/// audio track or errors when none is selected.
fn import_audio_target(e: &Engine, p: &Value) -> Result<Option<TrackId>> {
    if let Some(t) = track_param(e, "file.import_audio", p, "track")? {
        return Ok(Some(t));
    }
    if bool_or(p, "new_tracks", true) {
        return Ok(None);
    }
    let s = e.session();
    let selected = s.edit.selected_tracks.iter().find_map(|id| s.track(*id).filter(|t| t.kind == TrackKind::Audio).map(|t| t.id));
    selected.map(Some).ok_or_else(|| bad("file.import_audio", "`new_tracks: false` needs `track` or a selected audio track"))
}

/// `source` omitted or `main` is the main mix. Any other name is a bus, and an unknown bus is an error.
fn bounce_bus(e: &Engine, p: &Value) -> Result<Option<soundcraft_model::BusId>> {
    let Some(name) = str_param(p, "source").map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if name.eq_ignore_ascii_case("main") {
        return Ok(None);
    }
    e.session().bus_by_name(name).map(|b| Some(b.id)).ok_or_else(|| bad("file.bounce_mix", format!("unknown bus `{name}`")))
}

/// `fold_down: "stereo"` bounces an ITU stereo fold-down of a surround mix.
fn fold_down_param(p: &Value, id: &str) -> Result<bool> {
    match str_param(p, "fold_down").map(str::trim) {
        None | Some("") | Some("none") => Ok(false),
        Some(f) if f.eq_ignore_ascii_case("stereo") => Ok(true),
        Some(f) => Err(bad(id, format!("unknown fold_down `{f}` (use \"stereo\")"))),
    }
}

/// The range to bounce. A `start` alone goes on to the end of the session; an empty range means the whole session.
fn bounce_range(e: &Engine, id: &str, p: &Value) -> Result<soundcraft_time::Range> {
    let r = range_param(e, id, p)?;
    if !r.is_empty() {
        return Ok(r);
    }
    let given = |key: &str| p.get(key).is_some_and(|v| !v.is_null());
    let end = crate::io::sounding_end(e.session()).max(1);
    if !given("start") || given("end") || given("length") {
        return Ok(soundcraft_time::Range::new(0, end));
    }
    if r.start >= end {
        return Err(bad(id, "`start` is at or after the end of the session: give an `end` too"));
    }
    Ok(soundcraft_time::Range::new(r.start, end))
}

fn bounce(e: &mut Engine, p: &Value) -> Result<Value> {
    let job = bounce_job(e, p)?;
    let path = job.path().to_string_lossy().into_owned();
    let sample_rate = job.sample_rate();
    let target = loudness_target(p)?;
    let done = job.run()?;
    let seconds = done.frames as f64 / sample_rate.as_f64();
    let mut out = json!({
        "path": path,
        "bytes": done.bytes,
        "seconds": seconds,
        "sample_rate": sample_rate.hz(),
        "frames": done.frames,
        "peak_db": done.peak_db,
        "lufs": done.lufs,
        "true_peak_db": done.true_peak_db,
    });
    if let (Some(t), Some(outcome), Some(o)) = (target, done.loudness, out.as_object_mut()) {
        o.insert("gain_db".into(), json!(done.gain_db));
        let warning = match outcome {
            crate::io::LoudnessOutcome::Reached => None,
            crate::io::LoudnessOutcome::CeilingHeld if done.lufs <= soundcraft_dsp::MIN_DB => Some(format!(
                "the {} dBTP true-peak ceiling lowered the gain until every 400 ms block fell under the -70 LUFS gate, so the file's loudness cannot be measured (target {} LUFS)",
                t.true_peak_ceiling_db, t.lufs
            )),
            crate::io::LoudnessOutcome::CeilingHeld => Some(format!(
                "the {} dBTP true-peak ceiling held the gain back: {:.1} LUFS, short of the {} LUFS target",
                t.true_peak_ceiling_db, done.lufs, t.lufs
            )),
            crate::io::LoudnessOutcome::Unmeasured => Some(unmeasured("silent, or too short to measure loudness (under 400 ms)", done.gain_db, t)),
            crate::io::LoudnessOutcome::TooQuiet => {
                Some(unmeasured("too quiet to measure loudness (every 400 ms block is under the -70 LUFS gate)", done.gain_db, t))
            }
            crate::io::LoudnessOutcome::Missed if done.lufs <= soundcraft_dsp::MIN_DB => Some(format!(
                "the gain took every 400 ms block under the -70 LUFS gate, so the file's loudness cannot be measured (target {} LUFS)",
                t.lufs
            )),
            crate::io::LoudnessOutcome::CeilingExceeded => Some(format!(
                "the written true peak, {:.2} dBTP, is over the {} dBTP ceiling: the mix rendered louder than when it was measured (a plugin that does not render the same twice)",
                done.true_peak_db, t.true_peak_ceiling_db
            )),
            crate::io::LoudnessOutcome::Missed => Some(format!(
                "{:.1} LUFS, not the {} LUFS target: the gain took the quieter parts under the -70 LUFS gate, so they no longer count",
                done.lufs, t.lufs
            )),
        };
        if let Some(w) = warning {
            o.insert("warning".into(), json!(w));
        }
    }
    crate::io::report_missing_audio(&mut out, &done.missing_audio);
    crate::io::report_failed_plugins(&mut out, &done.failed_plugins);
    crate::io::report_missing_plugins(&mut out, &done.missing_plugins);
    crate::io::name_left_out(&mut out, &done.left_out);
    Ok(out)
}

/// The warning for a bounce whose loudness could not be measured: not normalized, but lowered to the
/// true-peak ceiling when it was over it.
fn unmeasured(why: &str, gain_db: f32, t: crate::io::LoudnessTarget) -> String {
    if gain_db < 0.0 {
        format!("{why}: not normalized, but lowered {:.1} dB to the {} dBTP true-peak ceiling", -gain_db, t.true_peak_ceiling_db)
    } else {
        format!("{why}: written at unity gain")
    }
}

/// `target_lufs` and `true_peak_ceiling_db` (default -1 dBTP), when a loudness was asked for.
fn loudness_target(p: &Value) -> Result<Option<crate::io::LoudnessTarget>> {
    let num = |k: &str| {
        p.get(k)
            .filter(|v| !v.is_null())
            .map(|v| v.as_f64().filter(|x| x.is_finite()).ok_or_else(|| bad("file.bounce_mix", format!("`{k}` must be a number"))))
    };
    let Some(lufs) = num("target_lufs").transpose()? else {
        if p.get("true_peak_ceiling_db").is_some_and(|v| !v.is_null()) {
            return Err(bad("file.bounce_mix", "`true_peak_ceiling_db` goes with `target_lufs`"));
        }
        return Ok(None);
    };
    let ceiling = num("true_peak_ceiling_db").transpose()?.unwrap_or(-1.0);
    if !(-70.0..=0.0).contains(&lufs) {
        return Err(bad("file.bounce_mix", "`target_lufs` must be between -70 and 0"));
    }
    if !(-30.0..=0.0).contains(&ceiling) {
        return Err(bad("file.bounce_mix", "`true_peak_ceiling_db` must be between -30 and 0"));
    }
    if bool_or(p, "normalize", false) {
        return Err(bad("file.bounce_mix", "`normalize` (peak) and `target_lufs` (loudness) can't be used together"));
    }
    Ok(Some(crate::io::LoudnessTarget { lufs: lufs as f32, true_peak_ceiling_db: ceiling as f32 }))
}

/// The `format` (WAV when left out) and `bit_depth` of an export that writes several files.
pub(crate) fn encode_options(name: &str, p: &Value, format: Option<&Value>) -> Result<craft_audio::EncodeOptions> {
    let format_name = match format {
        None => "wav",
        Some(value) => value.as_str().ok_or_else(|| bad(name, "`format` must be a string"))?,
    };
    let format = craft_audio::encode_format_for(format_name).ok_or_else(|| {
        let supported = craft_audio::ENCODE_EXTENSIONS.join(", ");
        bad(name, format!("cannot write `{format_name}` files (supported: {supported})"))
    })?;
    Ok(craft_audio::EncodeOptions::new(format).with_bit_depth(bounce_bit_depth(name, p)?))
}

/// The `bit_depth` of a bounce: 16, 24 (default) or 32 / "32f" (float), as a number or a string.
/// Any other depth is refused rather than bounced at 24-bit, so a successful bounce has the
/// depth that was asked for.
fn bounce_bit_depth(name: &str, p: &Value) -> Result<craft_audio::BitDepth> {
    match p.get("bit_depth").filter(|b| !b.is_null()).map(|b| b.to_string().trim_matches('"').to_string()).as_deref() {
        Some("16") => Ok(craft_audio::BitDepth::Int16),
        None | Some("24") => Ok(craft_audio::BitDepth::Int24),
        Some("32") | Some("32f") => Ok(craft_audio::BitDepth::Float32),
        Some(other) => Err(bad(name, format!("bit_depth must be 16, 24, 32 or \"32f\", not {other}"))),
    }
}

/// The stems `file.bounce_stems` writes for `p`, none of them rendered yet.
pub fn stems_job(e: &Engine, p: &Value) -> Result<crate::io::StemBounce> {
    let id = crate::io::BOUNCE_STEMS_ID;
    // The window starts a stems bounce here, past the check the command makes.
    has_tracks(e).map_err(|why| EngineError::Disabled(id.into(), why))?;
    let dir = str_param(p, "dir").ok_or_else(|| bad(id, "`dir` required"))?;
    let r = bounce_range(e, id, p)?;
    let opts = encode_options(id, p, p.get("format"))?.with_dither(bool_or(p, "dither", true));
    let fold = fold_down_param(p, id)?;
    crate::io::StemBounce::new(e, dir, r, &opts, fold)
}

/// The bounce `file.bounce_mix` runs for `p`, not rendered yet.
pub fn bounce_job(e: &Engine, p: &Value) -> Result<crate::io::Bounce> {
    let path = str_param(p, "path").ok_or_else(|| bad("file.bounce_mix", "`path` required"))?.to_string();
    let r = bounce_range(e, "file.bounce_mix", p)?;
    let ext = std::path::Path::new(&path).extension().and_then(std::ffi::OsStr::to_str).unwrap_or("wav").to_ascii_lowercase();
    let format_name = str_param(p, "format").unwrap_or(ext.as_str());
    let format = craft_audio::encode_format_for(format_name).ok_or_else(|| {
        let supported = craft_audio::ENCODE_EXTENSIONS.join(", ");
        bad("file.bounce_mix", format!("cannot write `{format_name}` files (supported: {supported})"))
    })?;
    let bit_depth = bounce_bit_depth("file.bounce_mix", p)?;
    let opts = craft_audio::EncodeOptions::new(format).with_bit_depth(bit_depth).with_dither(bool_or(p, "dither", true));
    let normalize = bool_or(p, "normalize", false);
    let fold = fold_down_param(p, "file.bounce_mix")?;
    let bus = bounce_bus(e, p)?;
    let target = loudness_target(p)?;
    let path = std::path::Path::new(&path);
    let replace = bool_or(p, "replace", false);
    crate::io::preflight_export_destination(e, "file.bounce_mix", path, replace)?;
    let job = match p.get("sample_rate") {
        None => crate::io::Bounce::new(e.session_arc(), path, r, &opts, bus, normalize, fold)?,
        Some(value) => {
            let hz = value
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(|| bad("file.bounce_mix", "`sample_rate` must be an integer number of Hz"))?;
            let sample_rate = SampleRate::new(hz).map_err(|err| bad("file.bounce_mix", err.to_string()))?;
            crate::io::Bounce::new_at_rate(
                e.session_arc(),
                path,
                r,
                &opts,
                bus,
                crate::io::BounceDelivery { sample_rate, normalize, fold_stereo: fold },
            )?
        }
    };
    let job = job.with_replace(replace);
    Ok(match target {
        Some(t) => job.with_loudness(t),
        None => job,
    })
}

/// Write the score of the chosen MIDI tracks as MusicXML (or SVG when `svg`).
fn write_score(e: &mut Engine, p: &Value, id: &str, svg: bool) -> Result<Value> {
    let tracks = if p.get("tracks").is_some() || p.get("track").is_some() { tracks_param(e, id, p)? } else { Vec::new() };
    let parts = crate::score::layout(e.session(), &tracks);
    if parts.is_empty() {
        return Err(bad(id, "no MIDI or instrument tracks to notate"));
    }
    let setup = crate::score::ScoreSetup::from_session(e.session());
    let (text, ext) = if svg {
        (crate::score::svg(&parts, &setup).map_err(|m| bad(id, m))?, "svg")
    } else {
        (crate::score::musicxml(&parts, &setup).map_err(|m| bad(id, m))?, "musicxml")
    };
    let path = match str_param(p, "path") {
        Some(path) => {
            refuse_replacing(e, id, std::path::Path::new(path), p)?;
            path.to_string()
        }
        None => {
            let name = crate::io::with_ending(&crate::io::sanitize_name(&setup.title), &format!(".{ext}"));
            // The browser has no folders: `write_file` hands the file over by its name there.
            if cfg!(target_arch = "wasm32") { name } else { std::env::temp_dir().join(name).to_string_lossy().to_string() }
        }
    };
    crate::io::write_file(&path, text.as_bytes())?;
    e.wrote_other_session(std::path::Path::new(&path));
    let measures = parts.iter().map(|p| p.measures.len()).max().unwrap_or(0);
    Ok(json!({"path": path, "parts": parts.len(), "measures": measures}))
}

#[cfg(test)]
mod tests;
