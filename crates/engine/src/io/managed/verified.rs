//! Keep the handle that was hashed. Check each block again when fetching it for
//! playback, so an in-place edit cannot splice different audio into the session.
use craft_audio::ByteSource;
use std::{io, sync::Mutex};

pub(super) const BLOCK: usize = 128 * 1024;

pub(super) struct Verified<S> {
    file: S,
    size: u64,
    hashes: Vec<blake3::Hash>,
    cached: Mutex<(Option<u64>, Vec<u8>)>,
}

impl<S: ByteSource> Verified<S> {
    /// Reads all of `file` for its digest, giving up (with an error) between blocks when `stop` says to.
    pub(super) fn new(file: S, stop: &dyn Fn() -> bool) -> io::Result<(Self, [u8; 32])> {
        let size = file.len();
        let mut hashes = Vec::new();
        let mut hash = blake3::Hasher::new();
        let mut buf = vec![0; BLOCK];
        for start in (0..size).step_by(BLOCK) {
            if stop() {
                return Err(io::Error::other("stopped"));
            }
            let bytes = &mut buf[..(size - start).min(BLOCK as u64) as usize];
            file.read_at(start, bytes)?;
            hash.update(bytes);
            hashes.push(blake3::hash(bytes));
        }
        Ok((Self { file, size, hashes, cached: Mutex::new((None, buf)) }, *hash.finalize().as_bytes()))
    }
}

impl<S: ByteSource> ByteSource for Verified<S> {
    fn len(&self) -> u64 {
        self.size
    }
    fn read_at(&self, mut offset: u64, mut dst: &mut [u8]) -> io::Result<()> {
        if offset.checked_add(dst.len() as u64).is_none_or(|end| end > self.size) {
            return Err(io::Error::other("range outside recording"));
        }
        let mut cache = self.cached.lock().map_err(|_| io::Error::other("recording cache unavailable"))?;
        while !dst.is_empty() {
            let index = offset / BLOCK as u64;
            let start = index * BLOCK as u64;
            if cache.0 != Some(index) {
                cache.0 = None;
                cache.1.resize((self.size - start).min(BLOCK as u64) as usize, 0);
                // A file that is shorter now is an error of its own: the end of a file reads as damaged audio,
                // which the decoder fills with silence.
                self.file.read_at(start, &mut cache.1).map_err(io::Error::other)?;
                if self.hashes.get(index as usize) != Some(&blake3::hash(&cache.1)) {
                    return Err(io::Error::other("recording changed after verification"));
                }
                cache.0 = Some(index);
            }
            let bytes = &cache.1[(offset - start) as usize..];
            let n = dst.len().min(bytes.len());
            dst[..n].copy_from_slice(&bytes[..n]);
            dst = &mut dst[n..];
            offset += n as u64;
        }
        Ok(())
    }
}
