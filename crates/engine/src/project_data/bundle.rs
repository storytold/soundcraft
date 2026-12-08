use super::ProjectData;
use crate::{EngineError, Result};
use soundcraft_model::Session;
use std::io::{Cursor, Write};

impl ProjectData {
    /// Copy native stored audio without decoding or re-encoding it; replace only the JSON member.
    pub(crate) fn bundle(&self, bytes: Vec<u8>, session: &Session) -> Result<Vec<u8>> {
        if self.is_empty() {
            return Ok(bytes);
        }
        let text = self.write(session)?;
        crate::io::session_size("the bundled session", text.len() as u64, true)?;
        let fail = |e: zip::result::ZipError| EngineError::Io(format!("bundle metadata: {e}"));
        let mut input = zip::ZipArchive::new(Cursor::new(bytes)).map_err(fail)?;
        let total: u64 = input.decompressed_size().unwrap_or(u128::MAX).try_into().unwrap_or(u64::MAX);
        let mut output = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for i in 0..input.len() {
            let file = input.by_index(i).map_err(fail)?;
            let name = file.name().map_err(fail)?.into_owned();
            if !name.contains('/') && name.ends_with(".scraft") {
                if total.saturating_sub(file.size()).saturating_add(text.len() as u64) > 1 << 30 {
                    return Err(EngineError::Io("bundle metadata exceeds the bundle's 1 GiB limit".into()));
                }
                output.start_file(name, zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored)).map_err(fail)?;
                output.write_all(text.as_bytes()).map_err(|e| EngineError::Io(e.to_string()))?;
            } else {
                output.raw_copy_file(file).map_err(fail)?;
            }
        }
        output.finish().map(|c| c.into_inner()).map_err(fail)
    }
}
