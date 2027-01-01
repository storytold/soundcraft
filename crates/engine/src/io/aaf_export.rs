//! Write the session as AAF or OMF: the interchange crate maps it, this module encodes the audio,
//! either into the file or as WAV files beside it, and calls craft-aaf's writer. Comments say AAF
//! for the exported file of either format.

use super::{
    ClipNames,
    aaf_output::{Destination, destination, publish},
    create_clip_file, full_export_dir, make_export_dir, remove_created, remove_empty_dir, sanitize_name,
};
use crate::{Engine, EngineError, Result};
use craft_audio::{AudioBuffer, BitDepth, BwfInfo, EncodeFormat, EncodeOptions};
use serde_json::{Value, json};
use soundcraft_interchange::aaf_export::{Export, Format, Media, build_with_frames, note, write};
use soundcraft_mix::{solo_mutes, source_frames, source_span, streamed};
use soundcraft_model::{BitDepthSetting, Session, TrackId};
use std::path::{Path, PathBuf};

// Budget for the PCM retained by the source, writer, compound streams and final
// file. The browser also needs address space for the running editor and encoder.
fn embedded_fits(bytes: u64, web: bool) -> bool {
    let budget = if web { 256u64 << 20 } else { 2u64 << 30 };
    bytes.saturating_mul(4) <= budget
}

#[cfg(test)]
#[test]
fn embedding_reserves_space_for_writer_copies() {
    assert!(embedded_fits(16 << 20, true));
    assert!(!embedded_fits(128 << 20, true));
    assert!(embedded_fits(128 << 20, false));
    assert!(!embedded_fits(1 << 30, false));
    assert!(!embedded_fits(u64::MAX, false));
}

fn bad(message: impl Into<String>) -> EngineError {
    EngineError::Io(message.into())
}

fn bits_param(session: &Session, p: &Value, notes: &mut Vec<String>) -> Result<u16> {
    match p.get("bit_depth") {
        None | Some(Value::Null) => Ok(match session.bit_depth {
            BitDepthSetting::Int16 => 16,
            BitDepthSetting::Int24 => 24,
            BitDepthSetting::Float32 => {
                notes.push("32-bit float audio was written as 24-bit".into());
                24
            }
        }),
        Some(v) => match (v.as_u64(), v.as_str()) {
            (Some(16), _) | (_, Some("16")) => Ok(16),
            (Some(24), _) | (_, Some("24")) => Ok(24),
            _ => Err(bad("`bit_depth` must be 16 or 24")),
        },
    }
}

// The encoder builds a complete mono WAV. Bound that allocation even for very long
// disk recordings and extreme stretches. Only the current channel is materialized.
// 134,217,728 frames: about 46 min at 48 kHz, 23 min at 96 kHz and 11 min at 192 kHz. The export
// dialog states these figures, so change them there too if this changes.
const MAX_CHANNEL_FRAMES: usize = (512 << 20) / std::mem::size_of::<f32>();

fn samples(session: &Session, media: &Media) -> Result<Vec<f32>> {
    let (Media::Pool { source, channel } | Media::Stretched { source, channel, .. }) = *media;
    let audio = session.pool.get(source).ok_or_else(|| bad("the audio to export is no longer loaded"))?;
    let length = source_frames(audio);
    let resident = audio.channel(channel).ok_or_else(|| bad("missing audio channel"))?;
    let on_disk = streamed(audio).is_some();
    let mut block = Vec::new();
    let mut start = 0;
    // Read forward in bounded spans. A short read inside the known recording is
    // an error, while interpolation beyond its end uses silence like playback.
    let mut at = |i: i64| -> Result<f32> {
        let Ok(i) = usize::try_from(i) else { return Ok(0.0) };
        if i >= length {
            return Ok(0.0);
        }
        if !on_disk {
            return resident.get(i).copied().ok_or_else(|| bad("incomplete audio channel"));
        }
        if i < start || i - start >= block.len() {
            // Keep one frame of overlap for fractional positions across a block boundary.
            start = i.saturating_sub(1);
            let size = (length - start).min(16_384);
            block = source_span(audio, start, size)
                .map_err(bad)?
                .into_iter()
                .nth(channel)
                .filter(|b| b.len() == size)
                .ok_or_else(|| bad("incomplete audio recording"))?;
        }
        Ok(block[i - start])
    };
    match *media {
        Media::Pool { .. } if !on_disk => Ok(resident.to_vec()),
        Media::Pool { .. } => (0..length).map(|i| at(i as i64)).collect(),
        Media::Stretched { offset, skip, stretch, frames, .. } => (0..frames)
            .map(|rel| {
                let f = offset as f64 + skip.saturating_add(rel as i64) as f64 / stretch;
                let x = f.floor();
                let (a, b) = (at(x as i64)?, at((x as i64).saturating_add(1))?);
                Ok(a + (b - a) * (f - x) as f32)
            })
            .collect(),
    }
}

/// Frames of one media item, known without rendering it. A time-stretched clip is rendered from
/// only the part of its recording it plays, so its rendered length is what the encoder holds and
/// what the channel limit applies to; the length of the whole recording does not matter there.
fn frames(session: &Session, media: &Media) -> usize {
    match media {
        Media::Stretched { frames, .. } => *frames,
        Media::Pool { source, .. } => session.pool.get(*source).map_or(0, |a| source_frames(a)),
    }
}

fn wav(session: &Session, media: &Media, bits: u16, clipped: &mut bool) -> Result<Vec<u8>> {
    let samples = samples(session, media)?;
    *clipped |= samples.iter().any(|x| x.abs() > 1.0);
    let buffer = AudioBuffer { sample_rate: session.sample_rate.hz(), channels: vec![samples] };
    // No dither: audio already at this depth keeps its bits.
    let mut options = EncodeOptions::new(EncodeFormat::Wav).with_bit_depth(if bits == 16 { BitDepth::Int16 } else { BitDepth::Int24 });
    // A pool file keeps its recording's time stamp, which editors use to find alternate takes.
    if let Media::Pool { source, .. } = media
        && let Some(reference) = session.sources.iter().find(|s| s.id == *source).map(|s| s.time_reference).filter(|r| *r > 0)
    {
        options = options.with_bwf(BwfInfo::default().with_time_reference(reference));
    }
    craft_audio::encode(&buffer, &options).map_err(|e| bad(e.to_string()))
}

/// The contents of a WAV file's `data` chunk: the PCM an AAF embeds.
fn pcm(wav: &[u8]) -> Option<&[u8]> {
    let mut at = 12usize;
    loop {
        let header = wav.get(at..at.checked_add(8)?)?;
        let len = usize::try_from(u32::from_le_bytes(header.get(4..)?.try_into().ok()?)).ok()?;
        let body = at + 8;
        if header.starts_with(b"data") {
            return wav.get(body..body.checked_add(len)?);
        }
        at = body.checked_add(len)?.checked_add(len & 1)?;
    }
}

/// Text no other export has. The writer makes each media ID from the session's name and the source
/// keys, which say nothing about the audio or the edit: two sessions, or two states of one, would
/// share IDs, and a program that finds media by ID could play the wrong recording.
fn export_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    // The browser seeds the hashes alike every time, so the clock and a counter go in too.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let count = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let now = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    let random = || std::collections::hash_map::RandomState::new().build_hasher().finish();
    format!("{now:x}-{count:x}-{:016x}{:016x}", random(), random())
}

/// `file.export_aaf` and `file.export_omf`. `audio` is `files` (mono WAV files in a folder beside
/// the exported file, the default) or `embedded` (the default in the browser, which can only hand
/// over one file).
pub(crate) fn export_interchange(e: &Engine, path: &str, only: Option<&[TrackId]>, p: &Value, format: Format) -> Result<Value> {
    let web = cfg!(target_arch = "wasm32");
    let embedded = match p.get("audio") {
        None | Some(Value::Null) => web,
        Some(v) => match v.as_str() {
            Some("embedded") => true,
            Some("files") if !web => false,
            Some("files") => return Err(bad("the browser can only export embedded audio")),
            _ => return Err(bad("`audio` must be \"files\" or \"embedded\"")),
        },
    };
    let session = e.session();
    let mut export = build_with_frames(session, only, format, source_frames).map_err(bad)?;
    if export.clips == 0 && export.markers == 0 {
        // Say why: every clip may have been left out (muted, offline, inactive track).
        let why = if export.missing.is_empty() { String::new() } else { format!(" ({})", export.missing.join("; ")) };
        return Err(bad(format!("nothing to export: no audio clips or markers on the chosen tracks{why}")));
    }
    // The mixer decides what a solo silences: neither format has a solo, so those tracks are heard there.
    let silenced = session.tracks.iter().filter(|t| export.heard.contains(&t.id) && solo_mutes(session, t)).map(|t| t.name.as_str());
    export.notes.extend(note("Solo was left out: these tracks are silent here and heard in the exported file", silenced));
    let bits = bits_param(session, p, &mut export.notes)?;
    let id = export_id();
    for source in &mut export.document.sources {
        source.bits = bits;
        source.key = format!("{id}:{}", source.key);
    }
    if !embedded {
        export.notes.append(&mut export.renamed);
    }
    // Sized before anything is rendered: stretched clips are rendered one at a time below.
    let total = export.media.iter().fold(0u64, |sum, m| sum.saturating_add((frames(session, m) as u64).saturating_mul(u64::from(bits / 8))));
    if embedded && !embedded_fits(total, web) {
        let instead = if web { "export fewer tracks or use the desktop app with linked audio files" } else { "export with audio files instead" };
        return Err(bad(format!("too much audio to embed in one {}: {instead}", format.name())));
    }
    let mut sources = export.document.sources.iter().zip(&export.media);
    if let Some((source, media)) = sources.find(|(_, media)| frames(session, media) > MAX_CHANNEL_FRAMES) {
        let name = &source.name;
        return Err(bad(if matches!(media, Media::Stretched { .. }) {
            format!("“{name}”: this time-stretched clip is too long to encode in memory. Split it into shorter clips")
        } else {
            format!(
                "“{name}”: this recording is too long to encode in memory. Both modes use the full recording, even for a short edit, so splitting a clip does not help. Consolidate the clip, or use a shorter recording"
            )
        }));
    }
    let mut written = Written::default();
    let replace = p.get("replace").and_then(Value::as_bool).unwrap_or(false);
    let target = destination(path, replace)?;
    let result = write_all(session, target, format, bits, embedded, &mut export, &mut written);
    let (bytes, changed) = match result {
        Ok(ok) => ok,
        Err(error) => {
            // Leave no half an export behind: these files, and the folder if it is new, were all
            // created just now.
            remove_created(&written.files);
            if let Some(dir) = &written.new_dir {
                remove_empty_dir(dir);
            }
            return Err(error);
        }
    };
    export.notes.extend(changed);
    Ok(json!({
        "path": path,
        "bytes": bytes,
        "audio": if embedded { "embedded" } else { "files" },
        "bit_depth": bits,
        "audio_files": written.files.iter().map(|f| f.to_string_lossy()).collect::<Vec<_>>(),
        "tracks": export.tracks,
        "clips": export.clips,
        "markers": export.markers,
        "notes": export.notes,
    }))
}

/// What an export has created so far, for removal if it fails.
#[derive(Default)]
struct Written {
    files: Vec<PathBuf>,
    /// The audio folder, when this export created it.
    new_dir: Option<String>,
}

// Leave room for the collision suffix "-10000" and ".wav" on byte-limited filesystems.
// Channel suffixes are part of the source name. Keep them when shortening a long stem.
fn sidecar_stem(name: &str) -> String {
    let (base, suffix) = match name.rsplit_once('.') {
        Some((base, tail)) if matches!(tail, "L" | "R") || (tail.len() <= 5 && tail.parse::<u16>().is_ok()) => (base, &name[base.len()..]),
        _ => (name, ""),
    };
    let mut stem = sanitize_name(base);
    while stem.len() + suffix.len() > 255 - "-10000.wav".len() {
        stem.pop();
    }
    stem.push_str(suffix);
    stem
}

/// The path the AAF gives for a WAV file: the full one, which the writer turns into a `file:` URL.
/// Other programs write that too, and some don't find a file by a path relative to the AAF. After a
/// move, importers look for the file by its name. `relative` is for a path that can't be a URL.
fn locator_path(dir: &str, relative: &str, name: &str) -> String {
    // Importers refuse a path with `..` in it.
    let full = full_export_dir(dir).and_then(|dir| dir.join(name).into_os_string().into_string().ok());
    // The writer reads a backslash as a separator, and only Windows has it as one.
    full.filter(|full| cfg!(windows) || !full.contains('\\')).unwrap_or_else(|| relative.to_owned())
}

fn write_all(
    session: &Session,
    destination: Destination,
    format: Format,
    bits: u16,
    embedded: bool,
    export: &mut Export,
    written: &mut Written,
) -> Result<(usize, Vec<String>)> {
    let mut clipped = false;
    if embedded {
        for (source, media) in export.document.sources.iter_mut().zip(&export.media) {
            let file = wav(session, media, bits, &mut clipped)?;
            source.embedded = Some(pcm(&file).ok_or_else(|| bad("could not encode the audio"))?.to_vec());
        }
    } else if !export.media.is_empty() {
        let target = &destination.path;
        let stem = target.file_stem().and_then(|s| s.to_str()).unwrap_or("Export");
        // Bound the component in bytes without splitting a UTF-8 character.
        let suffix = " Audio Files";
        let stem = &stem[..stem.floor_char_boundary(255 - suffix.len())];
        // A colon in the first locator component would be read as a URI scheme.
        let folder = format!("{}{suffix}", stem.replace(':', "_"));
        // A lossy name would put the audio in another folder than the one the AAF's locators name.
        let dir = target.parent().unwrap_or_else(|| Path::new("")).join(&folder);
        let dir = dir.to_str().ok_or_else(|| bad(format!("the audio folder's path is not valid Unicode: {}", dir.display())))?.to_owned();
        #[cfg(unix)]
        let mode = destination.access.dir_mode();
        #[cfg(not(unix))]
        let mode = 0o777;
        let (created, occupied) = make_export_dir(&dir, mode)?;
        if created {
            written.new_dir = Some(dir.clone());
            // A folder that was already there is someone's: its permissions are left as they are.
            #[cfg(unix)]
            destination.access.apply_to_dir(Path::new(&dir)).map_err(|e| bad(format!("{dir}: {e}")))?;
        }
        #[cfg(unix)]
        if !created && destination.access.dir_admits_fewer(Path::new(&dir)) {
            export.notes.push(format!("“{folder}” keeps its own permissions, which let fewer people in than the {} does", format.name()));
        }
        if occupied {
            // Never deleted: the files may be what an earlier AAF, or something else, still uses.
            export.notes.push(format!("“{folder}” already held files; they were kept, and this export's audio was written beside them"));
        }
        #[cfg(unix)]
        let acl = {
            let folder = target.parent().unwrap_or_else(|| Path::new(""));
            destination.access.expected_acl(folder).map_err(|e| bad(format!("{}: {e}", folder.display())))?
        };
        let mut names = ClipNames::default();
        for (source, media) in export.document.sources.iter_mut().zip(&export.media) {
            let bytes = wav(session, media, bits, &mut clipped)?;
            // Created private, then given the AAF's access before any audio is in it: no one the
            // AAF keeps out can open it in between.
            let (mut file, created) = create_clip_file(&dir, &sidecar_stem(&source.name), "wav", &mut names, true)?;
            written.files.push(created.clone());
            #[cfg(unix)]
            {
                let access = |e: std::io::Error| bad(format!("{}: {e}", created.display()));
                destination.access.apply_to_file(&file).map_err(access)?;
                if super::aaf_output::acl_of(&file, &created).map_err(access)? != acl {
                    return Err(bad(format!(
                        "{}: the audio folder's access control list would give this file other access than its {}; choose another export folder",
                        created.display(),
                        format.name()
                    )));
                }
            }
            std::io::Write::write_all(&mut file, &bytes)
                .and_then(|()| craft_atomic::sync_file(&file))
                .map_err(|e| bad(format!("{}: {e}", created.display())))?;
            let name = created.file_name().and_then(|n| n.to_str()).ok_or_else(|| bad("audio file name is not valid text"))?;
            source.path = Some(locator_path(&dir, &format!("{folder}/{name}"), name));
        }
        // The WAVs and their directory entries must be durable before the AAF references them.
        #[cfg(unix)]
        super::sync_export_dir(Path::new(&dir), created)?;
    }
    if clipped {
        export.notes.push("Audio above full scale was clipped to fit integer samples".into());
    }
    let (bytes, changed) = write(&export.document, format, env!("CARGO_PKG_VERSION"), std::env::consts::OS).map_err(bad)?;
    #[cfg(unix)]
    let output = destination.path.clone();
    publish(destination, &bytes)?;
    // The AAF is visible now. Returning an error here would roll back its linked WAVs.
    #[cfg(unix)]
    {
        let parent = output.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        if let Err(error) = super::sync_export_dir(parent, false) {
            export
                .notes
                .push(format!("{} written, but its directory could not be synced. A power failure could lose the export ({error}).", format.name()));
        }
    }
    Ok((bytes.len(), changed))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn windows_drives_and_network_folders_are_named_in_full() {
        for dir in [r"C:\Musik\Größe #1 50% Audio Files", r"\\server\folder\Größe #1 50% Audio Files"] {
            assert_eq!(locator_path(dir, "Größe #1 50% Audio Files/a b.wav", "a b.wav"), format!(r"{dir}\a b.wav"));
        }
    }
}
