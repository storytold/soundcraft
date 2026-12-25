//! The state an ARA insert stores in the session: the plugin's own archive of its edits, which clips those belong to, and
//! the state of the plugin's window.

use serde::{Deserialize, Serialize};

const MAGIC: &[u8] = b"SARA1\0";

/// A clip as it was when the state was stored: enough to find the edits of a clip cut from it since.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoredClip {
    pub id: u64,
    pub source: u64,
    /// The part of the recording it played, in frames.
    pub from: f64,
    pub to: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Header {
    /// The plugin's `documentArchiveID`: which kind of archive this is.
    pub archive: String,
    pub clips: Vec<StoredClip>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stored {
    pub header: Header,
    pub document: Vec<u8>,
    pub view: Vec<u8>,
}

impl Stored {
    pub fn encode(&self) -> Option<Vec<u8>> {
        let header = serde_json::to_vec(&self.header).ok()?;
        let mut out = Vec::with_capacity(MAGIC.len() + 24 + header.len() + self.document.len() + self.view.len());
        out.extend_from_slice(MAGIC);
        for part in [&header, &self.document, &self.view] {
            out.extend_from_slice(&u64::try_from(part.len()).ok()?.to_le_bytes());
            out.extend_from_slice(part);
        }
        Some(out)
    }

    /// Reads a stored state. The data comes from a session file: every length is checked.
    pub fn decode(data: &[u8]) -> Option<Stored> {
        let mut rest = data.strip_prefix(MAGIC)?;
        let mut part = || {
            let (len, after) = rest.split_at_checked(8)?;
            let len = usize::try_from(u64::from_le_bytes(len.try_into().ok()?)).ok()?;
            let (bytes, after) = after.split_at_checked(len)?;
            rest = after;
            Some(bytes.to_vec())
        };
        let (header, document, view) = (part()?, part()?, part()?);
        let header: Header = serde_json::from_slice(&header).ok()?;
        header.clips.iter().all(|c| c.from.is_finite() && c.to.is_finite()).then_some(Stored { header, document, view })
    }
}

/// Whether `state` is one an ARA insert stored (rather than the plugin's state as an ordinary insert).
pub fn is_ara_state(state: &[u8]) -> bool {
    state.starts_with(MAGIC)
}

/// The state of the plugin's window in an ARA insert's state; empty when it never opened one.
pub fn view_state(state: &[u8]) -> Option<Vec<u8>> {
    Stored::decode(state).map(|s| s.view)
}

#[cfg(test)]
mod tests {
    use super::{Header, MAGIC, Stored, StoredClip, is_ara_state};

    #[test]
    fn a_state_comes_back_as_it_was_stored() {
        let clips = vec![StoredClip { id: 7, source: 3, from: 0.0, to: 4800.5 }];
        let s = Stored { header: Header { archive: "com.x.y".into(), clips }, document: vec![1, 2, 3], view: vec![9] };
        let bytes = s.encode().unwrap();
        assert!(is_ara_state(&bytes));
        assert_eq!(Stored::decode(&bytes), Some(s));
    }

    #[test]
    fn damaged_states_are_refused() {
        let bytes = Stored { document: vec![5; 40], ..Stored::default() }.encode().unwrap();
        for cut in 0..bytes.len() {
            assert_eq!(Stored::decode(&bytes[..cut]), None, "{cut}");
        }
        let mut huge = MAGIC.to_vec();
        huge.extend_from_slice(&u64::MAX.to_le_bytes());
        assert_eq!(Stored::decode(&huge), None);
        assert_eq!(Stored::decode(b"SCV3"), None);
    }
}
