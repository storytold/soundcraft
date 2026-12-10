//! Write the session as AAF or OMF: the interchange crate maps it, this module encodes the audio,
//! either into the file or as WAV files beside it, and calls craft-aaf's writer.

use super::{
    ClipNames, create_clip_file, make_export_dir, remove_created, remove_empty_dir, sanitize_name, write_file, write_new_file, written_path,
};
use crate::{Engine, EngineError, Result};
use craft_audio::{AudioBuffer, BitDepth, BwfInfo, EncodeFormat, EncodeOptions};
use serde_json::{Value, json};
use soundcraft_interchange::aaf_export::{Export, Format, Media, build, write};
use soundcraft_model::{BitDepthSetting, Session, TrackId};
use std::borrow::Cow;
use std::path::{Path, PathBuf};

/// The most audio an AAF or OMF holds inside itself: it is assembled in memory.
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

fn samples<'a>(session: &'a Session, media: &Media) -> Result<Cow<'a, [f32]>> {
    let gone = || bad("the audio to export is no longer loaded");
    match media {
        // On wasm32 a `Vec<f32>` holds at most `isize::MAX` bytes: refuse instead of aborting.
        Media::Stretched { frames, .. } if *frames > isize::MAX as usize / std::mem::size_of::<f32>() => {
            Err(bad("a stretched clip is too long to render on this platform: export it unstretched"))
        }
        Media::Stretched { .. } => media.render(session).map(Cow::Owned).ok_or_else(gone),
        Media::Pool { source, channel } => session.pool.get(*source).and_then(|a| a.channel(*channel)).map(Cow::Borrowed).ok_or_else(gone),
    }
}

/// Frames of one media item, known without rendering it.
fn frames(session: &Session, media: &Media) -> usize {
    match media {
        Media::Stretched { frames, .. } => *frames,
        Media::Pool { source, channel } => session.pool.get(*source).and_then(|a| a.channel(*channel)).map_or(0, <[f32]>::len),
    }
}

fn wav(session: &Session, media: &Media, bits: u16) -> Result<Vec<u8>> {
    let buffer = AudioBuffer { sample_rate: session.sample_rate.hz(), channels: vec![samples(session, media)?.into_owned()] };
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
    let mut export = build(session, only, format).map_err(bad)?;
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
        return Err(bad(format!("too much audio to embed in one {}: export with audio files instead", format.name())));
    }
    let mut clipped = false;
    for media in &export.media {
        clipped |= samples(session, media)?.iter().any(|x| x.abs() > 1.0);
    }
    if clipped {
        export.notes.push("Audio above full scale was clipped to fit integer samples".into());
    }

    let mut written = Written::default();
    let replace = p.get("replace").and_then(Value::as_bool).unwrap_or(false);
    // Without `replace`, a file that appeared while the audio was written is left alone.
    let result = write_all(session, path, format, bits, embedded, &mut export, &mut written)
        .and_then(|(bytes, changed)| if replace { write_file(path, &bytes) } else { write_new_file(path, &bytes) }.map(|()| (bytes.len(), changed)));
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

/// Writes the audio (embedded or as files) and serialises the document; the caller commits the bytes.
fn write_all(
    session: &Session,
    path: &str,
    format: Format,
    bits: u16,
    embedded: bool,
    export: &mut Export,
    written: &mut Written,
) -> Result<(Vec<u8>, Vec<String>)> {
    if embedded {
        for (source, media) in export.document.sources.iter_mut().zip(&export.media) {
            let file = wav(session, media, bits)?;
            source.embedded = Some(pcm(&file).ok_or_else(|| bad("could not encode the audio"))?.to_vec());
        }
    } else if !export.media.is_empty() {
        // `write_file` follows a link to the exported file, so the audio goes beside the file it points to.
        let target = written_path(path)?;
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
            let bytes = wav(session, media, bits)?;
            let (mut file, created) = create_clip_file(&dir, &sanitize_name(&source.name), &mut names)?;
            written.files.push(created.clone());
            std::io::Write::write_all(&mut file, &bytes).map_err(|e| bad(format!("{}: {e}", created.display())))?;
            let name = created.file_name().and_then(|n| n.to_str()).ok_or_else(|| bad("audio file name is not valid text"))?;
            // Relative to the exported file, so the two can be moved together.
            source.path = Some(format!("{folder}/{name}"));
        }
    }
    let (bytes, changed) = write(&export.document, format, env!("CARGO_PKG_VERSION"), std::env::consts::OS).map_err(bad)?;
    Ok((bytes, changed))
}
