//! The scene and take of a field recording (View › Clip › Scene And Take), as recorders write them in a Wave file: the iXML
//! chunk, or `sSCENE=` and `sTAKE=` lines in the description of the Broadcast chunk.

use soundcraft_model::{Session, SourceId};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// More of a chunk than any recorder writes isn't read.
const MOST: u32 = 1 << 20;

/// Kept with the session: the copy a save makes of the file has neither chunk.
fn prefix(source: SourceId) -> String {
    format!("scene_take.{}=", source.0)
}

/// Remembers what the file at `path`, just imported as `source`, says.
pub(crate) fn note(s: &mut Session, source: SourceId, path: &str) {
    if let Some(said) = read(Path::new(path)) {
        s.edit.flags.insert(prefix(source) + &said);
    }
}

/// "12A / 3" for the recording `source`, when its file said so.
pub fn of(s: &Session, source: SourceId) -> Option<&str> {
    let prefix = prefix(source);
    s.edit.flags.range(prefix.clone()..).next()?.strip_prefix(&prefix)
}

fn read(path: &Path) -> Option<String> {
    let mut f = std::io::BufReader::new(crate::io::open_checked(path).ok()?);
    let mut head = [0u8; 12];
    f.read_exact(&mut head).ok()?;
    if !matches!(&head[..4], b"RIFF" | b"RF64" | b"BW64") || &head[8..] != b"WAVE" {
        return None;
    }
    let mut from_description = None;
    // A Wave file has a handful of chunks.
    for _ in 0..64 {
        let mut chunk = [0u8; 8];
        if f.read_exact(&mut chunk).is_err() {
            break;
        }
        let [a, b, c, d, len @ ..] = chunk;
        let len = u32::from_le_bytes(len);
        let id = [a, b, c, d];
        // The sound of an RF64 file is longer than this can say.
        if &id == b"data" && len == u32::MAX {
            break;
        }
        if matches!(&id, b"iXML" | b"bext") && len <= MOST {
            let mut body = vec![0u8; len as usize];
            f.read_exact(&mut body).ok()?;
            let body = String::from_utf8_lossy(&body).into_owned();
            if &id == b"iXML" {
                if let Some(found) = said(tag(&body, "SCENE"), tag(&body, "TAKE")) {
                    return Some(found);
                }
            } else {
                from_description = said(line(&body, "SCENE="), line(&body, "TAKE="));
            }
            f.seek(SeekFrom::Current(i64::from(len % 2))).ok()?;
        } else {
            f.seek(SeekFrom::Current(i64::from(len) + i64::from(len % 2))).ok()?;
        }
    }
    from_description
}

fn said(scene: Option<&str>, take: Option<&str>) -> Option<String> {
    let clean = |t: Option<&str>| t.map(|t| t.trim().chars().filter(|c| !c.is_control()).take(24).collect::<String>()).filter(|t| !t.is_empty());
    match (clean(scene), clean(take)) {
        (Some(s), Some(t)) => Some(format!("{s} / {t}")),
        (Some(one), None) | (None, Some(one)) => Some(one),
        (None, None) => None,
    }
}

fn tag<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let (_, rest) = xml.split_once(&format!("<{name}>"))?;
    rest.split_once(&format!("</{name}>")).map(|(value, _)| value)
}

/// `sSCENE=12A`: some recorders put another letter first, or none.
fn line<'a>(description: &'a str, key: &str) -> Option<&'a str> {
    description.split(['\r', '\n', '\0']).find_map(|l| l.split_once(key).filter(|(before, _)| before.trim().len() <= 1).map(|(_, v)| v))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wave(chunks: &[(&[u8; 4], &[u8])]) -> tempfile::NamedTempFile {
        let mut out = b"RIFF\0\0\0\0WAVE".to_vec();
        for (id, body) in chunks {
            out.extend(*id);
            out.extend((body.len() as u32).to_le_bytes());
            out.extend(*body);
            out.extend(vec![0; body.len() % 2]);
        }
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), out).unwrap();
        file
    }

    #[test]
    fn a_recorders_scene_and_take_are_read() {
        let xml = b"<BWFXML><SCENE>12A</SCENE><TAKE>3</TAKE></BWFXML>";
        let old = b"sSPEED=025.000-ND\r\nsSCENE=7\r\nsTAKE=02\r\n\0\0\0";
        assert_eq!(read(wave(&[(b"data", &[0; 7]), (b"iXML", xml)]).path()).as_deref(), Some("12A / 3"));
        assert_eq!(read(wave(&[(b"bext", old), (b"data", &[0; 8])]).path()).as_deref(), Some("7 / 02"));
        assert_eq!(read(wave(&[(b"iXML", b"<TAKE> </TAKE>"), (b"data", &[0; 8])]).path()), None);
        assert_eq!(read(Path::new("nowhere.wav")), None);
    }
}
