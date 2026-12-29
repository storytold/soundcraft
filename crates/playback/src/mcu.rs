//! Mackie Control (MCU), the protocol of most control surfaces: what a surface sends, and what lights, moves and writes on
//! it. A main unit has eight strips, a master fader, a jog wheel and the transport keys; an extender only the strips.

/// The strips of one unit.
pub const STRIPS: usize = 8;
/// The master's number among a unit's faders.
pub const MASTER: u8 = 8;

/// What was done on a surface.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Event {
    /// Fader 0 to 7, or [`MASTER`], moved to 0..=1 of its way.
    Fader(u8, f32),
    /// A finger came to or left the fader.
    Touch(u8, bool),
    /// Rotary knob 0 to 7 turned this many steps, clockwise from 0 up.
    Knob(u8, i32),
    /// The wheel turned this many steps.
    Jog(i32),
    /// A key, by its note number, was pressed or let go.
    Key(u8, bool),
}

/// The keys, by their notes. The four of the strips are the first of eight.
pub mod key {
    pub const RECORD_ARM: u8 = 0x00;
    pub const SOLO: u8 = 0x08;
    pub const MUTE: u8 = 0x10;
    pub const SELECT: u8 = 0x18;
    pub const KNOB: u8 = 0x20;
    pub const SEND: u8 = 0x29;
    pub const PAN: u8 = 0x2A;
    pub const PLUGIN: u8 = 0x2B;
    pub const EQ: u8 = 0x2C;
    pub const INSTRUMENT: u8 = 0x2D;
    pub const BANK_LEFT: u8 = 0x2E;
    pub const BANK_RIGHT: u8 = 0x2F;
    pub const CHANNEL_LEFT: u8 = 0x30;
    pub const CHANNEL_RIGHT: u8 = 0x31;
    pub const FLIP: u8 = 0x32;
    pub const TIME: u8 = 0x35;
    pub const F1: u8 = 0x36;
    pub const F8: u8 = 0x3D;
    pub const SHIFT: u8 = 0x46;
    pub const READ: u8 = 0x4A;
    pub const WRITE: u8 = 0x4B;
    pub const TRIM: u8 = 0x4C;
    pub const TOUCH: u8 = 0x4D;
    pub const LATCH: u8 = 0x4E;
    pub const SAVE: u8 = 0x50;
    pub const UNDO: u8 = 0x51;
    pub const CANCEL: u8 = 0x52;
    pub const ENTER: u8 = 0x53;
    pub const MARKER: u8 = 0x54;
    pub const NUDGE: u8 = 0x55;
    pub const CYCLE: u8 = 0x56;
    pub const DROP: u8 = 0x57;
    pub const CLICK: u8 = 0x59;
    pub const CLEAR_SOLO: u8 = 0x5A;
    pub const REWIND: u8 = 0x5B;
    pub const FORWARD: u8 = 0x5C;
    pub const STOP: u8 = 0x5D;
    pub const PLAY: u8 = 0x5E;
    pub const RECORD: u8 = 0x5F;
    pub const UP: u8 = 0x60;
    pub const DOWN: u8 = 0x61;
    pub const LEFT: u8 = 0x62;
    pub const RIGHT: u8 = 0x63;
    pub const ZOOM: u8 = 0x64;
    pub const SCRUB: u8 = 0x65;
    /// The first of the nine a finger on a fader presses.
    pub const FINGER: u8 = 0x68;
    /// The lamps beside the time display.
    pub const TIMECODE_LAMP: u8 = 0x71;
    pub const BEATS_LAMP: u8 = 0x72;
    pub const ANY_SOLO_LAMP: u8 = 0x73;
}

/// Steps of a knob or the wheel: bit 7 of the value says which way.
fn steps(value: u8) -> i32 {
    let n = i32::from(value & 0x3F);
    if value & 0x40 == 0 { n } else { -n }
}

/// What `message` of a surface says; `None` for what is nothing of its controls.
pub fn read(message: &[u8]) -> Option<Event> {
    let [status, a, rest @ ..] = message else { return None };
    let b = rest.first().copied().unwrap_or(0);
    match (status & 0xF0, status & 0x0F) {
        (0xE0, ch @ 0..=8) => Some(Event::Fader(ch, f32::from(u16::from(b & 0x7F) << 7 | u16::from(a & 0x7F)) / 16383.0)),
        (0x90, 0) if (key::FINGER..=key::FINGER + 8).contains(a) => Some(Event::Touch(a - key::FINGER, b > 0)),
        (0x90, 0) => Some(Event::Key(*a, b > 0)),
        (0x80, 0) if (key::FINGER..=key::FINGER + 8).contains(a) => Some(Event::Touch(a - key::FINGER, false)),
        (0x80, 0) => Some(Event::Key(*a, false)),
        (0xB0, 0) if (0x10..=0x17).contains(a) => Some(Event::Knob(a - 0x10, steps(b))),
        (0xB0, 0) if *a == 0x3C => Some(Event::Jog(steps(b))),
        _ => None,
    }
}

/// Moves a fader to `way`, 0..=1 of its run.
pub fn fader(strip: u8, way: f32) -> Vec<u8> {
    let v = (way.clamp(0.0, 1.0) * 16383.0).round() as u16;
    vec![0xE0 | strip.min(MASTER), (v & 0x7F) as u8, (v >> 7) as u8]
}

/// Lights a key's lamp or puts it out.
pub fn lamp(key: u8, on: bool) -> Vec<u8> {
    vec![0x90, key & 0x7F, if on { 0x7F } else { 0 }]
}

/// How the ring of lamps round a knob shows its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ring {
    /// One lamp at the value.
    Dot,
    /// From the middle to the value.
    FromCenter,
    /// From the start to the value.
    Fill,
}

/// The ring of knob `strip` at `value`, 0..=1; dark without one.
pub fn ring(strip: u8, look: Ring, value: Option<f32>) -> Vec<u8> {
    let mode = match look {
        Ring::Dot => 0u8,
        Ring::FromCenter => 1,
        Ring::Fill => 2,
    };
    let at = value.map_or(0, |v| 1 + (v.clamp(0.0, 1.0) * 10.0).round() as u8);
    vec![0xB0, 0x30 + (strip & 7), if at == 0 { 0 } else { mode << 4 | at }]
}

/// The start of a message to the display of a main unit, or of an `extender`.
fn system(extender: bool) -> Vec<u8> {
    vec![0xF0, 0x00, 0x00, 0x66, if extender { 0x15 } else { 0x14 }]
}

/// Writes seven characters over strip `strip`, on the upper or the lower line.
pub fn text(extender: bool, strip: u8, lower: bool, words: &str) -> Vec<u8> {
    let mut m = system(extender);
    m.extend([0x12, (strip & 7) * 7 + if lower { 56 } else { 0 }]);
    let shown: Vec<u8> = words.chars().map(plain).take(7).collect();
    m.extend(shown.iter().copied().chain(std::iter::repeat(b' ')).take(7));
    m.push(0xF7);
    m
}

/// `c` as the display can write it, an accented letter without its accent.
fn plain(c: char) -> u8 {
    match c {
        'à' | 'â' | 'ä' | 'á' | 'ã' => b'a',
        'é' | 'è' | 'ê' | 'ë' => b'e',
        'î' | 'ï' | 'í' => b'i',
        'ô' | 'ö' | 'ó' | 'õ' => b'o',
        'ù' | 'û' | 'ü' | 'ú' => b'u',
        'ç' => b'c',
        'ñ' => b'n',
        'À' | 'Â' | 'Ä' => b'A',
        'É' | 'È' | 'Ê' | 'Ë' => b'E',
        'Î' | 'Ï' => b'I',
        'Ô' | 'Ö' => b'O',
        'Ù' | 'Û' | 'Ü' => b'U',
        'Ç' => b'C',
        '−' => b'-',
        '∞' => b'I',
        c if (' '..='~').contains(&c) => c as u8,
        _ => b'?',
    }
}

/// The level beside strip `strip`, in dBFS. The surface lets it fall by itself.
pub fn meter(strip: u8, db: f32) -> Vec<u8> {
    // The twelve lamps of the original, the last for a clip.
    const LAMPS: [f32; 13] = [-60.0, -50.0, -40.0, -30.0, -20.0, -14.0, -10.0, -8.0, -6.0, -4.0, -2.0, -1.0, 0.0];
    let lit = LAMPS.iter().filter(|l| db >= **l).count().min(13);
    vec![0xD0, (strip & 7) << 4 | lit as u8]
}

/// The ten digits of the time display, for `words` at its right end. A `.`, `:` or `|` is the point after the digit
/// before it. Gives a message per digit, from the right.
pub fn time(words: &str) -> Vec<Vec<u8>> {
    let mut digits: Vec<u8> = Vec::new();
    for c in words.chars() {
        if matches!(c, '.' | ':' | ';' | '|' | '+') {
            if let Some(last) = digits.last_mut() {
                *last |= 0x40;
            }
        } else {
            digits.push(plain(c.to_ascii_uppercase()) & 0x3F);
        }
    }
    let shown = digits.iter().rev().copied().chain(std::iter::repeat(0x20)).take(10);
    shown.zip(0x40..).map(|(digit, at)| vec![0xB0, at, digit]).collect()
}

/// The colours of the eight displays of a Behringer X-Touch, each the nearest of the seven it has to `rgb`; black, for a
/// strip without a track, is dark.
pub fn colors(extender: bool, rgb: [Option<[u8; 3]>; STRIPS]) -> Vec<u8> {
    let mut m = system(extender);
    m.push(0x72);
    m.extend(rgb.map(|c| {
        let Some(c) = c else { return 0 };
        let most = c.into_iter().max().unwrap_or(0);
        // A bit for each of red, green and blue that is more than half as strong as the strongest.
        let bits = c.iter().enumerate().fold(0u8, |bits, (i, v)| if u16::from(*v) * 5 > u16::from(most) * 3 { bits | 1 << i } else { bits });
        if bits == 0 { 7 } else { bits }
    }));
    m.push(0xF7);
    m
}

/// The faders' scale, as printed beside them: where each level is.
const SCALE: [(f32, f32); 11] = [
    (0.0, -144.0),
    (0.02, -60.0),
    (0.08, -50.0),
    (0.15, -40.0),
    (0.25, -30.0),
    (0.38, -20.0),
    (0.5, -10.0),
    (0.625, -5.0),
    (0.75, 0.0),
    (0.875, 5.0),
    (1.0, 10.0),
];

fn between(points: impl Iterator<Item = (f32, f32)>, x: f32) -> f32 {
    let mut last: Option<(f32, f32)> = None;
    for (a, v) in points {
        if x <= a {
            return last.map_or(v, |(b, w)| w + (v - w) * (x - b) / (a - b));
        }
        last = Some((a, v));
    }
    last.map_or(0.0, |(_, v)| v)
}

/// The level in dB of a fader at `way`, 0..=1 of its run.
pub fn level(way: f32) -> f32 {
    between(SCALE.into_iter(), way)
}

/// Where a fader of `db` stands.
pub fn way(db: f32) -> f32 {
    between(SCALE.into_iter().map(|(way, db)| (db, way)), db)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn what_a_surface_sends_is_read() {
        assert_eq!(read(&[0xE2, 0x7F, 0x7F]), Some(Event::Fader(2, 1.0)));
        assert_eq!(read(&[0xE8, 0, 0]), Some(Event::Fader(MASTER, 0.0)));
        assert_eq!(read(&[0x90, 0x68, 0x7F]), Some(Event::Touch(0, true)));
        assert_eq!(read(&[0x90, 0x70, 0]), Some(Event::Touch(MASTER, false)));
        assert_eq!((read(&[0xB0, 0x11, 3]), read(&[0xB0, 0x11, 0x42])), (Some(Event::Knob(1, 3)), Some(Event::Knob(1, -2))));
        assert_eq!(read(&[0xB0, 0x3C, 0x41]), Some(Event::Jog(-1)));
        assert_eq!(
            (read(&[0x90, key::PLAY, 0x7F]), read(&[0x80, key::PLAY, 0])),
            (Some(Event::Key(key::PLAY, true)), Some(Event::Key(key::PLAY, false)))
        );
        assert!([&[0xF8][..], &[], &[0x91, 5, 5], &[0xF0, 0, 0, 0xF7]].iter().all(|m| read(m).is_none()));
    }

    #[test]
    fn a_fader_moved_by_the_app_comes_back_as_it_was() {
        for db in [-144.0, -60.0, -23.5, -6.0, 0.0, 3.2, 10.0] {
            let sent = fader(4, way(db));
            let Some(Event::Fader(4, way)) = read(&sent) else { panic!("{sent:?}") };
            assert!((level(way) - db).abs() < 0.05, "{db}: {}", level(way));
        }
        assert_eq!(way(12.0), 1.0);
    }

    #[test]
    fn displays_and_lamps_have_the_bytes_the_protocol_asks_for() {
        assert_eq!(text(false, 1, true, "Été"), [0xF0, 0, 0, 0x66, 0x14, 0x12, 63, b'E', b't', b'e', b' ', b' ', b' ', b' ', 0xF7]);
        assert_eq!(text(true, 0, false, "Guitare 1").get(4..14), Some(&[0x15, 0x12, 0, b'G', b'u', b'i', b't', b'a', b'r', b'e'][..]));
        assert_eq!((lamp(key::PLAY, true), lamp(key::PLAY, false)), (vec![0x90, 0x5E, 0x7F], vec![0x90, 0x5E, 0]));
        assert_eq!((ring(0, Ring::FromCenter, Some(0.5)), ring(7, Ring::Fill, None)), (vec![0xB0, 0x30, 0x16], vec![0xB0, 0x37, 0]));
        assert_eq!((meter(3, -70.0), meter(3, 0.0), meter(0, -20.0)), (vec![0xD0, 0x30], vec![0xD0, 0x3D], vec![0xD0, 0x05]));
        let t = time("1:02.5");
        assert_eq!(t.len(), 10);
        assert_eq!(t[..5], [vec![0xB0, 0x40, 0x35], vec![0xB0, 0x41, 0x72], vec![0xB0, 0x42, 0x30], vec![0xB0, 0x43, 0x71], vec![0xB0, 0x44, 0x20]]);
        let c = colors(false, [Some([255, 0, 0]), Some([10, 200, 30]), Some([90, 90, 90]), None, None, None, None, None]);
        assert_eq!(c.get(5..10), Some(&[0x72, 1, 2, 7, 0][..]));
    }
}
