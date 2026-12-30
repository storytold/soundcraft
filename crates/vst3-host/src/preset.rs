//! `.vstpreset` files. Layout and folders: the "Preset Format" and "Preset Locations" pages of Steinberg's VST 3
//! Developer Portal; the chunk names and the byte order, which they leave out: `vstpresetfile.cpp` of the SDK (MIT).
use crate::parse_id;
use std::path::PathBuf;

/// Magic of Orion-Studio's state container: `SCV3` + u32 LE component length + component state +
/// u32 LE controller length + controller state.
pub(crate) const STATE_MAGIC: &[u8; 4] = b"SCV3";

/// How much of the start of a file [`preset_is_for`] reads.
pub const PRESET_HEAD: usize = 48;

fn class_text(cid: [u8; 16], windows: bool) -> String {
    let [a, b, c, d, e, f, g, h, rest @ ..] = cid;
    let first = if windows { [d, c, b, a, f, e, h, g] } else { [a, b, c, d, e, f, g, h] };
    first.iter().chain(&rest).map(|b| format!("{b:02X}")).collect()
}

/// Whether the preset is one of plugin `id` (`vst3:…`); `None` when `data` doesn't start as a preset file.
pub fn preset_is_for(data: &[u8], id: &str) -> Option<bool> {
    let class = data.strip_prefix(b"VST3")?.get(4..36)?;
    data.get(..PRESET_HEAD)?;
    Some(parse_id(id).is_some_and(|cid| class.eq_ignore_ascii_case(class_text(cid, cfg!(windows)).as_bytes())))
}

fn offset(data: &[u8], at: usize) -> Option<usize> {
    let bytes = data.get(at..at.checked_add(8)?)?;
    usize::try_from(i64::from_le_bytes(bytes.try_into().ok()?)).ok()
}

/// The preset's settings as a state the plugin loads; `None` when the file is damaged or holds no component state.
pub fn preset_state(data: &[u8]) -> Option<Vec<u8>> {
    let list = data.get(offset(data, 40)?..)?.strip_prefix(b"List")?;
    let count = usize::try_from(u32::from_le_bytes(list.get(..4)?.try_into().ok()?)).ok()?;
    let entries = list.get(4..)?.get(..count.checked_mul(20)?)?.as_chunks::<20>().0;
    let find = |name: &[u8]| entries.iter().find(|entry| entry.starts_with(name));
    let chunk = |entry: &[u8]| {
        let (start, size) = (offset(entry, 4)?, offset(entry, 12)?);
        data.get(start..start.checked_add(size)?)
    };
    let component = chunk(find(b"Comp")?)?;
    let controller = match find(b"Cont") {
        Some(entry) => chunk(entry)?,
        None => &[],
    };
    let mut state = STATE_MAGIC.to_vec();
    for part in [component, controller] {
        state.extend_from_slice(&u32::try_from(part.len()).ok()?.to_le_bytes());
        state.extend_from_slice(part);
    }
    Some(state)
}

/// The standard preset folders of this system, the user's first, whether or not they exist.
pub fn preset_dirs() -> Vec<PathBuf> {
    let under = |var: &str, rest: &str| std::env::var_os(var).map(|base| PathBuf::from(base).join(rest));
    if cfg!(target_os = "macos") {
        let shared = ["/Library/Audio/Presets", "/Network/Library/Audio/Presets"].map(PathBuf::from);
        under("HOME", "Library/Audio/Presets").into_iter().chain(shared).collect()
    } else if cfg!(windows) {
        let known = [("USERPROFILE", "Documents/VST3 Presets"), ("APPDATA", "VST3 Presets"), ("PROGRAMDATA", "VST3 Presets")];
        known.iter().filter_map(|(var, rest)| under(var, rest)).collect()
    } else {
        let shared = ["/usr/share/vst3/presets", "/usr/local/share/vst3/presets"].map(PathBuf::from);
        under("HOME", ".vst3/presets").into_iter().chain(shared).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "vst3:00112233445566778899AABBCCDDEEFF";

    fn preset(chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let mut data = [&b"VST3\x01\0\0\0"[..], class_text(parse_id(ID).unwrap(), cfg!(windows)).as_bytes(), &[0; 8]].concat();
        let mut list = [&b"List"[..], &(chunks.len() as u32).to_le_bytes()].concat();
        for (name, bytes) in chunks {
            list.extend([&name[..], &(data.len() as i64).to_le_bytes(), &(bytes.len() as i64).to_le_bytes()].concat());
            data.extend_from_slice(bytes);
        }
        let at = (data.len() as i64).to_le_bytes();
        data[40..48].copy_from_slice(&at);
        [data, list].concat()
    }

    #[test]
    fn a_preset_gives_its_plugin_and_both_states() {
        let data = preset(&[(b"Info", b"<x/>"), (b"Comp", b"abc"), (b"Cont", b"de")]);
        assert_eq!(preset_is_for(&data, ID), Some(true));
        assert_eq!(preset_is_for(&data, &ID.replace("00", "01")), Some(false));
        assert_eq!(preset_state(&data).unwrap(), b"SCV3\x03\0\0\0abc\x02\0\0\0de");
        assert_eq!(preset_state(&preset(&[(b"Comp", b"abc")])).unwrap(), b"SCV3\x03\0\0\0abc\0\0\0\0");
        assert_eq!(preset_state(&preset(&[(b"Prog", b"abc")])), None);
        assert_eq!(class_text(parse_id(ID).unwrap(), true), "33221100554477668899AABBCCDDEEFF");
    }

    #[test]
    fn a_damaged_preset_gives_no_state() {
        let good = preset(&[(b"Comp", b"abc"), (b"Cont", b"de")]);
        for len in 0..good.len() {
            preset_is_for(&good[..len], ID);
            assert_eq!(preset_state(&good[..len]), None, "cut to {len}");
        }
        for at in 40..good.len() {
            for edge in [i64::MAX, i64::MIN, -1, good.len() as i64] {
                let mut bad = good.clone();
                bad.splice(at..(at + 8).min(good.len()), edge.to_le_bytes());
                preset_state(&bad);
            }
        }
        let mut bad = good.clone();
        let cont = good.len() - 20;
        bad[cont + 4..cont + 12].copy_from_slice(&(-1i64).to_le_bytes());
        assert_eq!(preset_state(&bad), None, "a damaged controller entry isn't a missing one");
        assert_eq!(preset_is_for(b"RIFF", ID), None);
    }
}
