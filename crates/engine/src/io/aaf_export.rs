//! Write the session as AAF or OMF: the interchange crate maps it, this module encodes the audio,
//! either into the file or as WAV files beside it, and calls craft-aaf's writer.

use super::{ClipNames, create_clip_file, make_dir, remove_created, sanitize_name, write_file};
use crate::{Engine, EngineError, Result};
use craft_audio::{AudioBuffer, BitDepth, EncodeFormat, EncodeOptions};
use serde_json::{Value, json};
use soundcraft_interchange::aaf_export::{Export, Format, Media, build, write};
use soundcraft_model::{BitDepthSetting, Session, TrackId};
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

fn samples<'a>(session: &'a Session, media: &'a Media) -> Result<&'a [f32]> {
    match media {
        Media::Rendered(samples) => Ok(samples),
        Media::Pool { source, channel } => {
            session.pool.get(*source).and_then(|a| a.channel(*channel)).ok_or_else(|| bad("the audio to export is no longer loaded"))
        }
    }
}

fn wav(session: &Session, media: &Media, bits: u16) -> Result<Vec<u8>> {
    let buffer = AudioBuffer { sample_rate: session.sample_rate.hz(), channels: vec![samples(session, media)?.to_vec()] };
    // No dither: audio already at this depth keeps its bits.
    let options = EncodeOptions::new(EncodeFormat::Wav).with_bit_depth(if bits == 16 { BitDepth::Int16 } else { BitDepth::Int24 });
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
    let mut export = build(session, only, format);
    if export.clips == 0 && export.markers == 0 {
        return Err(bad("nothing to export: no audio clips or markers on the chosen tracks"));
    }
    let bits = bits_param(session, p, &mut export.notes)?;
    for source in &mut export.document.sources {
        source.bits = bits;
    }
    let mut clipped = false;
    let mut total = 0u64;
    for media in &export.media {
        let audio = samples(session, media)?;
        clipped |= audio.iter().any(|x| x.abs() > 1.0);
        total = total.saturating_add((audio.len() as u64).saturating_mul(u64::from(bits / 8)));
    }
    if embedded && total > MAX_EMBEDDED_BYTES {
        return Err(bad(format!("too much audio to embed in one {}: export with audio files instead", format.name())));
    }
    if clipped {
        export.notes.push("Audio above full scale was clipped to fit integer samples".into());
    }

    let mut written: Vec<PathBuf> = Vec::new();
    let result = write_all(session, path, format, bits, embedded, &mut export, &mut written);
    let (bytes, changed) = match result {
        Ok(ok) => ok,
        Err(error) => {
            // Leave no half an export behind: these files were all created just now.
            remove_created(&written);
            return Err(error);
        }
    };
    export.notes.extend(changed);
    Ok(json!({
        "path": path,
        "bytes": bytes,
        "audio": if embedded { "embedded" } else { "files" },
        "bit_depth": bits,
        "audio_files": written.iter().map(|f| f.to_string_lossy()).collect::<Vec<_>>(),
        "tracks": export.tracks,
        "clips": export.clips,
        "markers": export.markers,
        "notes": export.notes,
    }))
}

fn write_all(
    session: &Session,
    path: &str,
    format: Format,
    bits: u16,
    embedded: bool,
    export: &mut Export,
    written: &mut Vec<PathBuf>,
) -> Result<(usize, Vec<String>)> {
    if embedded {
        for (source, media) in export.document.sources.iter_mut().zip(&export.media) {
            let file = wav(session, media, bits)?;
            source.embedded = Some(pcm(&file).ok_or_else(|| bad("could not encode the audio"))?.to_vec());
        }
    } else if !export.media.is_empty() {
        let target = Path::new(path);
        let stem = target.file_stem().and_then(|s| s.to_str()).unwrap_or("Export");
        let folder = format!("{stem} Audio Files");
        let dir = target.parent().unwrap_or_else(|| Path::new("")).join(&folder).to_string_lossy().into_owned();
        make_dir(&dir)?;
        let mut names = ClipNames::default();
        for (source, media) in export.document.sources.iter_mut().zip(&export.media) {
            let bytes = wav(session, media, bits)?;
            let (mut file, created) = create_clip_file(&dir, &sanitize_name(&source.name), &mut names)?;
            written.push(created.clone());
            std::io::Write::write_all(&mut file, &bytes).map_err(|e| bad(format!("{}: {e}", created.display())))?;
            let name = created.file_name().and_then(|n| n.to_str()).ok_or_else(|| bad("audio file name is not valid text"))?;
            // Relative to the exported file, so the two can be moved together.
            source.path = Some(format!("{folder}/{name}"));
        }
    }
    let (bytes, changed) = write(&export.document, format, env!("CARGO_PKG_VERSION"), std::env::consts::OS).map_err(bad)?;
    write_file(path, &bytes)?;
    Ok((bytes.len(), changed))
}
