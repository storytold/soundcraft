//! What the Workspace window's list says of each file: its length, format, sample rate, channels
//! and date, read from the file's header (see [`super::reader`]).

use super::reader::{FromFile, Stamp};
use std::path::Path;

/// What is known of one file. What its header doesn't say, or what isn't audio, stays empty.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Details {
    pub stamp: Option<Stamp>,
    /// In seconds.
    pub length: Option<f64>,
    /// As the name's ending says, with the bits of a sample.
    pub format: String,
    pub rate: Option<u32>,
    pub channels: Option<u16>,
    /// Why the file can't be read.
    pub trouble: Option<String>,
}

impl Details {
    /// The file is kept online, so nothing but its name, size and date is known.
    pub fn online(&self) -> bool {
        self.stamp.is_some_and(|s| s.online)
    }
}

impl FromFile for Details {
    const THREAD: &'static str = "workspace-details";

    fn read(path: &Path, stamp: Option<Stamp>, wanted: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        if stamp.is_some_and(|s| s.online) {
            return Details { stamp, format: ending(path), ..Details::default() };
        }
        Details { stamp, ..read(path, stamp.map_or(0, |s| s.size), wanted) }
    }

    fn stamp(&self) -> Option<Stamp> {
        self.stamp
    }
}

/// The name's ending, in capitals.
fn ending(path: &Path) -> String {
    path.extension().and_then(std::ffi::OsStr::to_str).unwrap_or("").to_uppercase()
}

/// Reads the header of the file at `path`, of `size` bytes, giving up once `wanted` says no.
fn read(path: &Path, size: u64, wanted: impl Fn() -> bool + Send + Sync + 'static) -> Details {
    let ending = ending(path);
    if !super::is_audio(path) {
        return Details { format: if matches!(ending.as_str(), "MID" | "MIDI") { "MIDI".into() } else { String::new() }, ..Details::default() };
    }
    // A decoder that panics on a damaged file is a file that can't be read.
    let opened = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let dec = super::decoder(path, super::WHOLE, wanted)?;
        Ok::<_, String>((dec.info().clone(), dec.length_known()))
    }));
    let info = match opened {
        Ok(Ok(info)) => info,
        // (too large to be looked into here, which says nothing against it)
        Ok(Err(_)) if size > super::WHOLE => return Details { format: ending, ..Details::default() },
        Ok(Err(e)) => return Details { format: ending, trouble: Some(e), ..Details::default() },
        Err(_) => return Details { format: ending, trouble: Some("the file can't be read".into()), ..Details::default() },
    };
    let (info, length_known) = info;
    use craft_audio::SampleFormat as S;
    let bits = match info.sample_format {
        S::Int8 => " 8",
        S::Int16 => " 16",
        S::Int24 => " 24",
        S::Int32 => " 32",
        S::Float32 => " 32f",
        S::Float64 => " 64f",
        // (a lossy codec has no fixed depth)
        _ => "",
    };
    Details {
        length: (length_known && info.sample_rate > 0 && info.frames > 0).then(|| info.frames as f64 / f64::from(info.sample_rate)),
        format: format!("{ending}{bits}"),
        rate: Some(info.sample_rate),
        channels: Some(info.channels),
        ..Details::default()
    }
}
