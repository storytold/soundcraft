//! Write the session as AAF: the interchange crate maps it, this module encodes the audio, either
//! into the AAF or as WAV files beside it, and calls craft-aaf's writer.

use super::{ClipNames, create_clip_file, make_export_dir, remove_created, remove_empty_dir, sanitize_name, write_new_file, written_path};
use crate::{Engine, EngineError, Result};
use craft_audio::{AudioBuffer, BitDepth, BwfInfo, EncodeFormat, EncodeOptions};
use serde_json::{Value, json};
use soundcraft_interchange::aaf_export::{Export, Media, build_with_frames, write};
use soundcraft_mix::{source_frames, source_span, streamed};
use soundcraft_model::{BitDepthSetting, Session, TrackId};
use std::path::{Path, PathBuf};

/// The most audio an AAF holds inside itself: it is assembled in memory.
const MAX_EMBEDDED_BYTES: u64 = 2 << 30;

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

/// Frames of one media item, known without rendering it.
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

/// `file.export_aaf`. `audio` is `files` (mono WAV files in a folder beside the AAF, the default)
/// or `embedded` (the default in the browser, which can only hand over one file).
pub(crate) fn export_aaf(e: &Engine, path: &str, only: Option<&[TrackId]>, p: &Value) -> Result<Value> {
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
    let mut export = build_with_frames(session, only, source_frames).map_err(bad)?;
    if export.clips == 0 && export.markers == 0 {
        // Say why: every clip may have been left out (muted, offline, inactive track).
        let why = if export.notes.is_empty() { String::new() } else { format!(" ({})", export.notes.join("; ")) };
        return Err(bad(format!("nothing to export: no audio clips or markers on the chosen tracks{why}")));
    }
    let bits = bits_param(session, p, &mut export.notes)?;
    for source in &mut export.document.sources {
        source.bits = bits;
    }
    // Sized before anything is rendered: stretched clips are rendered one at a time below.
    let total = export.media.iter().fold(0u64, |sum, m| sum.saturating_add((frames(session, m) as u64).saturating_mul(u64::from(bits / 8))));
    if embedded && total > MAX_EMBEDDED_BYTES {
        return Err(bad(if web {
            "too much audio to embed in one AAF: export fewer tracks or use the desktop app with linked audio files"
        } else {
            "too much audio to embed in one AAF: export with audio files instead"
        }));
    }
    if export.media.iter().any(|media| frames(session, media) > MAX_CHANNEL_FRAMES) {
        return Err(bad("an audio channel is too long to encode in memory: split the recording before exporting"));
    }
    let mut written = Written::default();
    let replace = p.get("replace").and_then(Value::as_bool).unwrap_or(false);
    let target = destination(path, replace)?;
    let result = write_all(session, &target, bits, embedded, &mut export, &mut written);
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

struct Destination {
    path: PathBuf,
    #[cfg(any(unix, windows))]
    original: Option<(same_file::Handle, super::AafStamp)>,
}

// Resolve a link once, before writing any WAVs. A later retarget must not redirect the AAF.
fn destination(path: &str, replace: bool) -> Result<Destination> {
    crate::file_access::check_write(path).map_err(EngineError::Io)?;
    let path = if replace && !cfg!(target_arch = "wasm32") { written_path(path)? } else { PathBuf::from(path) };
    crate::file_access::check_write(&path).map_err(EngineError::Io)?;
    #[cfg(any(unix, windows))]
    let original = if replace && path.try_exists().map_err(|e| bad(e.to_string()))? {
        if !std::fs::symlink_metadata(&path).map_err(|e| bad(e.to_string()))?.is_file() {
            return Err(bad(format!("{}: not a regular file", path.display())));
        }
        let file = std::fs::OpenOptions::new().write(true).open(&path).map_err(|e| bad(format!("{}: {e}", path.display())))?;
        let stamp = super::AafStamp::new(&file)?;
        Some((same_file::Handle::from_file(file).map_err(|e| bad(e.to_string()))?, stamp))
    } else {
        None
    };
    Ok(Destination {
        path,
        #[cfg(any(unix, windows))]
        original,
    })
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

fn write_all(
    session: &Session,
    destination: &Destination,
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
        let folder = format!("{stem} Audio Files");
        // A lossy name would put the audio in another folder than the one the AAF's locators name.
        let dir = target.parent().unwrap_or_else(|| Path::new("")).join(&folder);
        let dir = dir.to_str().ok_or_else(|| bad(format!("the audio folder's path is not valid Unicode: {}", dir.display())))?.to_owned();
        let (created, occupied) = make_export_dir(&dir)?;
        if created {
            written.new_dir = Some(dir.clone());
        }
        if occupied {
            // Never deleted: the files may be what an earlier AAF, or something else, still uses.
            export.notes.push(format!("“{folder}” already held files; they were kept, and this export's audio was written beside them"));
        }
        let mut names = ClipNames::default();
        for (source, media) in export.document.sources.iter_mut().zip(&export.media) {
            let bytes = wav(session, media, bits, &mut clipped)?;
            let (mut file, created) = create_clip_file(&dir, &sidecar_stem(&source.name), &mut names)?;
            written.files.push(created.clone());
            std::io::Write::write_all(&mut file, &bytes).and_then(|()| file.sync_all()).map_err(|e| bad(format!("{}: {e}", created.display())))?;
            let name = created.file_name().and_then(|n| n.to_str()).ok_or_else(|| bad("audio file name is not valid text"))?;
            // Relative to the AAF, so the two can be moved together.
            source.path = Some(format!("{folder}/{name}"));
        }
    }
    if clipped {
        export.notes.push("Audio above full scale was clipped to fit integer samples".into());
    }
    let (bytes, changed) = write(&export.document, env!("CARGO_PKG_VERSION"), std::env::consts::OS).map_err(bad)?;
    publish(destination, &bytes)?;
    Ok((bytes.len(), changed))
}

fn publish(destination: &Destination, bytes: &[u8]) -> Result<()> {
    let target = &destination.path;
    #[cfg(any(unix, windows))]
    if let Some((original, stamp)) = &destination.original {
        use std::io::Write;
        crate::file_access::check_write(target).map_err(EngineError::Io)?;
        return stage_replacement(target, original, stamp, |file| file.write_all(bytes)).map_err(|e| bad(format!("{}: {e}", target.display())));
    }
    // Exclusive creation also protects a destination that appeared during encoding.
    let path = target.to_str().ok_or_else(|| bad("the AAF path is not valid Unicode"))?;
    write_new_file(path, bytes)
}

#[cfg(any(unix, windows))]
fn stage_replacement(
    target: &Path,
    original: &same_file::Handle,
    stamp: &super::AafStamp,
    write: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>,
) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    let meta = std::fs::symlink_metadata(target)?;
    if !meta.is_file() {
        return Err(Error::other("not a regular file"));
    }
    if meta.permissions().readonly() {
        return Err(ErrorKind::PermissionDenied.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if original.as_file().metadata()?.nlink() > 1 {
            return Err(super::hard_link_export_error());
        }
    }
    #[cfg(windows)]
    let _checked = super::open_existing_export(target)?;
    let dir = target.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let mut staged = tempfile::NamedTempFile::new_in(dir)?;
    write(staged.as_file_mut())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let new = staged.as_file().metadata()?;
        if (meta.uid(), meta.gid()) != (new.uid(), new.gid()) {
            return Err(Error::other("cannot preserve AAF ownership; choose a new export path"));
        }
        staged.as_file().set_permissions(std::fs::Permissions::from_mode(meta.mode() & 0o777))?;
    }
    staged.as_file().sync_all()?;
    let current = std::fs::symlink_metadata(target)?;
    if !current.is_file()
        || current.permissions() != meta.permissions()
        || same_file::Handle::from_path(target)? != *original
        || stamp.check_unchanged().is_err()
    {
        return Err(Error::other("AAF changed during export; choose a new path or try again"));
    }
    #[cfg(unix)]
    {
        staged.persist(target).map_err(|e| e.error)?;
        super::sync_dir(dir);
    }
    #[cfg(windows)]
    {
        // ReplaceFile carries the destination's access control list across the replacement.
        let tmp = staged.into_temp_path();
        let text = |p: &Path| p.to_str().map(str::to_owned).ok_or(ErrorKind::InvalidInput);
        winsafe::ReplaceFile(&text(target)?, &text(&tmp)?, None, winsafe::co::REPLACEFILE::default()).map_err(|e| Error::other(e.to_string()))?;
    }
    Ok(())
}

#[cfg(all(test, any(unix, windows)))]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn aaf_export_partial_write_keeps_previous_file_and_removes_stage() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("old.aaf");
        std::fs::write(&target, b"good").unwrap();
        let dest = destination(target.to_str().unwrap(), true).unwrap();
        let (original, stamp) = dest.original.as_ref().unwrap();
        let err = stage_replacement(&target, original, stamp, |file| {
            file.write_all(b"partial")?;
            Err(std::io::Error::other("simulated full disk"))
        })
        .unwrap_err();
        assert_eq!(err.to_string(), "simulated full disk");
        assert_eq!(std::fs::read(&target).unwrap(), b"good");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn aaf_export_does_not_overwrite_an_intervening_save() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("project.aaf");
        std::fs::write(&file, b"old").unwrap();
        let dest = destination(file.to_str().unwrap(), true).unwrap();
        std::fs::write(&file, b"later edit").unwrap();
        assert!(publish(&dest, b"export").is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"later edit");
    }

    #[cfg(unix)]
    #[test]
    fn aaf_export_retargeted_link_does_not_redirect_publication() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first.aaf");
        let second = dir.path().join("second.aaf");
        let link = dir.path().join("link.aaf");
        std::fs::write(&first, b"old").unwrap();
        std::fs::write(&second, b"other").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&first, std::fs::Permissions::from_mode(0o640)).unwrap();
        symlink(&first, &link).unwrap();
        let resolved = destination(link.to_str().unwrap(), true).unwrap();
        std::fs::remove_file(&link).unwrap();
        symlink(&second, &link).unwrap();
        publish(&resolved, b"updated").unwrap();
        assert_eq!(std::fs::metadata(&first).unwrap().permissions().mode() & 0o777, 0o640);
        assert_eq!(std::fs::read(first).unwrap(), b"updated");
        assert_eq!(std::fs::read(link).unwrap(), b"other");
    }
}
