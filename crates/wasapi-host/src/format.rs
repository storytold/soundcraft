//! Stream formats: reading and writing `WAVEFORMATEX` / `WAVEFORMATEXTENSIBLE` bytes, the order in
//! which exclusive mode tries formats, and converting samples to and from `f32`. Pure code, so it
//! is tested on every platform.

/// How one sample is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sample {
    /// 16-bit integer.
    I16,
    /// 24-bit integer in 3 bytes.
    I24,
    /// 24-bit integer left-justified in a 32-bit container (the low byte is zero).
    I24In32,
    /// 32-bit integer.
    I32,
    /// 32-bit IEEE float.
    F32,
}

impl Sample {
    /// Bytes per sample in the stream.
    pub fn bytes(self) -> usize {
        match self {
            Sample::I16 => 2,
            Sample::I24 => 3,
            Sample::I24In32 | Sample::I32 | Sample::F32 => 4,
        }
    }

    /// Bits that carry audio.
    pub fn valid_bits(self) -> u16 {
        match self {
            Sample::I16 => 16,
            Sample::I24 | Sample::I24In32 => 24,
            Sample::I32 | Sample::F32 => 32,
        }
    }

    /// How the format reads in logs and messages ("24-in-32-bit integer").
    pub fn describe(self) -> &'static str {
        match self {
            Sample::I16 => "16-bit integer",
            Sample::I24 => "24-bit integer",
            Sample::I24In32 => "24-in-32-bit integer",
            Sample::I32 => "32-bit integer",
            Sample::F32 => "32-bit float",
        }
    }
}

/// A PCM or float stream format: what a `WAVEFORMATEXTENSIBLE` says, for the formats SoundCraft
/// converts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WaveFormat {
    pub channels: u16,
    pub rate: u32,
    pub sample: Sample,
    /// The speaker positions of the channels (`dwChannelMask`); 0 means none, each channel goes
    /// to the device channel of the same number.
    pub channel_mask: u32,
}

const TAG_PCM: u16 = 1;
const TAG_FLOAT: u16 = 3;
const TAG_EXTENSIBLE: u16 = 0xFFFE;
/// The bytes of a `WAVEFORMATEXTENSIBLE`.
pub const EXTENSIBLE_LEN: usize = 40;
/// The bytes of a stand-alone `WAVEFORMATEX` (`cbSize` 0).
pub const PLAIN_LEN: usize = 18;
/// `KSDATAFORMAT_SUBTYPE_PCM` and `_IEEE_FLOAT` share these bytes after their first four, which
/// hold the format tag (1 or 3).
const SUBTYPE_TAIL: [u8; 12] = [0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71];

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

impl WaveFormat {
    /// Bytes per frame (`nBlockAlign`).
    pub fn block_align(&self) -> usize {
        usize::from(self.channels) * self.sample.bytes()
    }

    /// Read a `WAVEFORMATEX` or `WAVEFORMATEXTENSIBLE` (as `GetMixFormat` returns it, or as the
    /// `PKEY_AudioEngine_DeviceFormat` property stores it). `None` for a format the streams don't
    /// convert, or bytes too short for what they say.
    pub fn parse(b: &[u8]) -> Option<WaveFormat> {
        let (tag, channels, rate, bits) = (u16_at(b, 0)?, u16_at(b, 2)?, u32_at(b, 4)?, u16_at(b, 14)?);
        if channels == 0 || rate == 0 {
            return None;
        }
        let (float, valid, channel_mask) = match tag {
            TAG_PCM => (false, bits, 0),
            TAG_FLOAT => (true, bits, 0),
            TAG_EXTENSIBLE if u16_at(b, 16)? >= 22 => {
                let sub = u32_at(b, 24)?;
                if b.get(28..40)? != SUBTYPE_TAIL {
                    return None;
                }
                let valid = match u16_at(b, 18)? {
                    0 => bits,
                    v => v,
                };
                match sub {
                    1 => (false, valid, u32_at(b, 20)?),
                    3 => (true, valid, u32_at(b, 20)?),
                    _ => return None,
                }
            }
            _ => return None,
        };
        let sample = match (float, bits, valid) {
            (true, 32, 32) => Sample::F32,
            (false, 16, 16) => Sample::I16,
            (false, 24, 24) => Sample::I24,
            (false, 32, 24) => Sample::I24In32,
            (false, 32, 32) => Sample::I32,
            _ => return None,
        };
        Some(WaveFormat { channels, rate, sample, channel_mask })
    }

    /// The format as a `WAVEFORMATEXTENSIBLE`, as `IsFormatSupported` and `Initialize` take it.
    pub fn to_bytes(&self) -> [u8; EXTENSIBLE_LEN] {
        let bytes = self.sample.bytes();
        let block = u16::try_from(self.block_align()).unwrap_or(u16::MAX);
        let mut b = [0u8; EXTENSIBLE_LEN];
        let mut put = |at: usize, v: &[u8]| {
            if let Some(dst) = b.get_mut(at..at + v.len()) {
                dst.copy_from_slice(v);
            }
        };
        put(0, &TAG_EXTENSIBLE.to_le_bytes());
        put(2, &self.channels.to_le_bytes());
        put(4, &self.rate.to_le_bytes());
        put(8, &self.rate.saturating_mul(u32::from(block)).to_le_bytes());
        put(12, &block.to_le_bytes());
        put(14, &(u16::try_from(bytes * 8).unwrap_or(32)).to_le_bytes());
        put(16, &22u16.to_le_bytes());
        put(18, &self.sample.valid_bits().to_le_bytes());
        put(20, &self.channel_mask.to_le_bytes());
        let sub: u32 = if self.sample == Sample::F32 { 3 } else { 1 };
        put(24, &sub.to_le_bytes());
        put(28, &SUBTYPE_TAIL);
        b
    }

    /// The format as a stand-alone `WAVEFORMATEX` (`WAVE_FORMAT_PCM`, `cbSize` 0), for the formats
    /// it describes exactly: 1 or 2 channels of integer PCM whose every bit carries audio, with no
    /// speaker positions or the standard ones. `None` for the others (24-in-32-bit, float, more
    /// channels, other speaker positions). Microsoft's "Device Formats" notes that some drivers
    /// take a 1- or 2-channel PCM format only in this form and refuse the same format as a
    /// `WAVEFORMATEXTENSIBLE`.
    pub fn to_plain_bytes(&self) -> Option<[u8; PLAIN_LEN]> {
        let exact = matches!(self.sample, Sample::I16 | Sample::I24 | Sample::I32);
        let mask = self.channel_mask == 0 || self.channel_mask == standard_mask(self.channels);
        if !(1..=2).contains(&self.channels) || !exact || !mask {
            return None;
        }
        let block = u16::try_from(self.block_align()).ok()?;
        let mut b = [0u8; PLAIN_LEN];
        b[0..2].copy_from_slice(&TAG_PCM.to_le_bytes());
        b[2..4].copy_from_slice(&self.channels.to_le_bytes());
        b[4..8].copy_from_slice(&self.rate.to_le_bytes());
        b[8..12].copy_from_slice(&self.rate.saturating_mul(u32::from(block)).to_le_bytes());
        b[12..14].copy_from_slice(&block.to_le_bytes());
        b[14..16].copy_from_slice(&self.sample.valid_bits().to_le_bytes());
        Some(b)
    }

    /// The ways exclusive mode describes this format to the driver, in the order it asks:
    /// `WAVEFORMATEXTENSIBLE` first, then, where it describes the same format
    /// ([`WaveFormat::to_plain_bytes`]), the stand-alone `WAVEFORMATEX`. Microsoft's "Device
    /// Formats" asks exclusive-mode applications to try both for 1- and 2-channel PCM. The bytes
    /// the driver accepts are the ones `Initialize` gets.
    pub fn exclusive_representations(&self) -> Vec<Vec<u8>> {
        std::iter::once(self.to_bytes().to_vec()).chain(self.to_plain_bytes().map(|b| b.to_vec())).collect()
    }

    /// How the format reads in logs and messages ("12 ch, 48000 Hz, 24-in-32-bit integer").
    pub fn describe(&self) -> String {
        format!("{} ch, {} Hz, {}", self.channels, self.rate, self.sample.describe())
    }

    /// The formats exclusive mode tries, in order. In exclusive mode the format is negotiated
    /// with the driver directly, so Windows' default format for the endpoint does not limit the
    /// channels: at `rate` (the session's) and then at the device's own rate, the channel counts
    /// (the endpoint's device format's and [`CHANNEL_LADDER`]'s) go in the order `width` gives,
    /// each in the device's sample format, then 24-in-32-bit, packed 24-bit, 16-bit and 32-bit
    /// float. The device format's channels keep its own channel mask; the others take the
    /// standard one ([`standard_mask`]). `device` is the endpoint's device format, `mix` the
    /// shared-mode engine's, used when the device format can't be read.
    pub fn exclusive_candidates(device: Option<&WaveFormat>, mix: Option<&WaveFormat>, rate: Option<u32>, width: Width) -> Vec<WaveFormat> {
        let Some(base) = device.or(mix) else { return Vec::new() };
        let rates = rate.into_iter().chain([base.rate]);
        let counts = width.order(CHANNEL_LADDER.iter().copied().chain([base.channels]));
        let samples = [base.sample, Sample::I24In32, Sample::I24, Sample::I16, Sample::F32];
        let mut out: Vec<WaveFormat> = Vec::new();
        for r in rates {
            for &channels in &counts {
                let channel_mask = if channels == base.channels { base.channel_mask } else { standard_mask(channels) };
                for s in samples {
                    let f = WaveFormat { channels, rate: r, sample: s, channel_mask };
                    if !out.contains(&f) {
                        out.push(f);
                    }
                }
            }
        }
        out
    }

    /// Decode the frames in `bytes` into `out` (interleaved f32, full scale ±1.0). Returns the
    /// frames decoded: as many whole frames as both hold.
    pub fn decode(&self, bytes: &[u8], out: &mut [f32]) -> usize {
        let (size, ch) = (self.sample.bytes(), usize::from(self.channels).max(1));
        let frames = (bytes.len() / (size * ch)).min(out.len() / ch);
        let samples = frames * ch;
        let src = bytes.chunks_exact(size).take(samples);
        for (o, s) in out.iter_mut().zip(src) {
            *o = match (self.sample, s) {
                (Sample::I16, [a, b]) => f32::from(i16::from_le_bytes([*a, *b])) / 32_768.0,
                (Sample::I24, [a, b, c]) => (i32::from_le_bytes([0, *a, *b, *c]) as f32) / 2_147_483_648.0,
                (Sample::I24In32 | Sample::I32, [a, b, c, d]) => (i32::from_le_bytes([*a, *b, *c, *d]) as f32) / 2_147_483_648.0,
                (Sample::F32, [a, b, c, d]) => f32::from_le_bytes([*a, *b, *c, *d]),
                _ => 0.0,
            };
        }
        frames
    }

    /// Encode `input` (interleaved f32) into `out`, clipping at full scale. Returns the frames
    /// encoded: as many whole frames as both hold.
    pub fn encode(&self, input: &[f32], out: &mut [u8]) -> usize {
        let (size, ch) = (self.sample.bytes(), usize::from(self.channels).max(1));
        let frames = (out.len() / (size * ch)).min(input.len() / ch);
        let samples = frames * ch;
        for (x, o) in input.iter().take(samples).zip(out.chunks_exact_mut(size)) {
            let x = if x.is_finite() { x.clamp(-1.0, 1.0) } else { 0.0 };
            let int = |scale: f32, max: f32| (x * scale).round().clamp(-scale, max) as i32;
            match self.sample {
                Sample::I16 => o.copy_from_slice(&(int(32_768.0, 32_767.0) as i16).to_le_bytes()),
                Sample::I24 => o.copy_from_slice(&int(8_388_608.0, 8_388_607.0).to_le_bytes()[..3]),
                Sample::I24In32 => o.copy_from_slice(&(int(8_388_608.0, 8_388_607.0) << 8).to_le_bytes()),
                Sample::I32 => {
                    o.copy_from_slice(&((f64::from(x) * 2_147_483_648.0).round().clamp(-2_147_483_648.0, 2_147_483_647.0) as i32).to_le_bytes())
                }
                Sample::F32 => o.copy_from_slice(&x.to_le_bytes()),
            }
        }
        frames
    }
}

/// The channel counts exclusive mode tries besides the device format's, most first: the sizes of
/// common interfaces, up to 32. Each is one `IsFormatSupported` question; an output asks for the
/// fewest that hold the mix, so the wider counts concern inputs only.
pub const CHANNEL_LADDER: [u16; 12] = [32, 24, 20, 18, 16, 14, 12, 10, 8, 6, 4, 2];

/// How many channels an exclusive stream opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Width {
    /// The most the driver takes: what an input opens with, so every input of the interface can
    /// be recorded (#1942).
    Most,
    /// The fewest the driver takes that hold this many, then (when none does) the most below
    /// it: what an output opens with, as wide as what it plays and no wider, as the shared-mode
    /// output opens up to the main output's channels.
    Fewest(u16),
}

impl Width {
    /// `counts` in the order this width tries them, each once.
    pub fn order(self, counts: impl IntoIterator<Item = u16>) -> Vec<u16> {
        let mut c: Vec<u16> = counts.into_iter().filter(|&n| n > 0).collect();
        c.sort_unstable_by(|a, b| b.cmp(a));
        c.dedup();
        match self {
            Width::Most => c,
            Width::Fewest(need) => {
                let need = need.max(1);
                let (mut enough, short): (Vec<u16>, Vec<u16>) = c.into_iter().partition(|&n| n >= need);
                enough.reverse();
                enough.extend(short);
                enough
            }
        }
    }
}

/// The standard `dwChannelMask` for `channels` (stereo, quad, 5.1, 7.1), and 0 (no speaker
/// positions: channel N is device channel N) for other counts, as multichannel interfaces take.
pub fn standard_mask(channels: u16) -> u32 {
    match channels {
        1 => 0x4,
        2 => 0x3,
        4 => 0x33,
        6 => 0x3F,
        8 => 0x63F,
        _ => 0,
    }
}

/// `frames` at `rate` as a `REFERENCE_TIME` (100 ns units), rounded: the period to ask for again
/// after `Initialize` says `AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED` and `GetBufferSize` names the
/// aligned buffer.
pub fn frames_to_hns(frames: u32, rate: u32) -> i64 {
    if rate == 0 {
        return 0;
    }
    ((10_000_000.0 * f64::from(frames) / f64::from(rate)) + 0.5) as i64
}

/// A `REFERENCE_TIME` (100 ns units) at `rate` as frames, rounded.
pub fn hns_to_frames(hns: i64, rate: u32) -> u32 {
    ((hns.max(0) as f64 * f64::from(rate) / 10_000_000.0) + 0.5) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fmt(channels: u16, rate: u32, sample: Sample) -> WaveFormat {
        WaveFormat { channels, rate, sample, channel_mask: 0 }
    }

    /// A format written for `Initialize` reads back as the same format, for every sample type.
    #[test]
    fn a_format_reads_back_as_written() {
        for sample in [Sample::I16, Sample::I24, Sample::I24In32, Sample::I32, Sample::F32] {
            let f = WaveFormat { channels: 12, rate: 48_000, sample, channel_mask: 0x3F };
            assert_eq!(WaveFormat::parse(&f.to_bytes()), Some(f), "{sample:?}");
        }
    }

    /// The shared engine's mix format comes as a plain `WAVEFORMATEX` (tag 3, no extension), as
    /// the stuck property in #1942 does; plain PCM reads too. Odd formats and short bytes don't.
    #[test]
    fn plain_waveformatex_reads_and_odd_formats_do_not() {
        let plain = |tag: u16, ch: u16, rate: u32, bits: u16| {
            let block = ch * bits / 8;
            [
                &tag.to_le_bytes()[..],
                &ch.to_le_bytes(),
                &rate.to_le_bytes(),
                &(rate * u32::from(block)).to_le_bytes(),
                &block.to_le_bytes(),
                &bits.to_le_bytes(),
                &0u16.to_le_bytes(),
            ]
            .concat()
        };
        assert_eq!(WaveFormat::parse(&plain(3, 2, 48_000, 32)), Some(fmt(2, 48_000, Sample::F32)));
        assert_eq!(WaveFormat::parse(&plain(1, 2, 44_100, 16)), Some(fmt(2, 44_100, Sample::I16)));
        assert_eq!(WaveFormat::parse(&plain(1, 2, 44_100, 8)), None, "8-bit is not converted");
        assert_eq!(WaveFormat::parse(&plain(2, 2, 44_100, 16)), None, "ADPCM");
        assert_eq!(WaveFormat::parse(&plain(1, 2, 44_100, 16)[..12]), None);
        let mut ext = fmt(2, 48_000, Sample::I16).to_bytes();
        ext[24] = 2;
        assert_eq!(WaveFormat::parse(&ext), None, "an unknown subformat");
        assert_eq!(WaveFormat::parse(&fmt(2, 48_000, Sample::I16).to_bytes()[..30]), None);
    }

    /// The device's own channels and sample format come first at the session rate, then the
    /// sample fallbacks, then fewer channels; then the same at the device rate; nothing is tried
    /// twice.
    #[test]
    fn exclusive_mode_tries_the_device_format_first_then_the_fallbacks() {
        let device = WaveFormat { channels: 40, rate: 44_100, sample: Sample::I24, channel_mask: 0 };
        let mix = fmt(2, 48_000, Sample::F32);
        let c = WaveFormat::exclusive_candidates(Some(&device), Some(&mix), Some(48_000), Width::Most);
        use Sample::{F32, I16, I24, I24In32};
        let head: Vec<_> = c.iter().take(4).map(|f| (f.channels, f.rate, f.sample, f.channel_mask)).collect();
        assert_eq!(head, [(40, 48_000, I24, 0), (40, 48_000, I24In32, 0), (40, 48_000, I16, 0), (40, 48_000, F32, 0)]);
        let at = |rate| c.iter().filter(move |f| f.rate == rate);
        assert!(at(48_000).zip(at(48_000).skip(1)).all(|(a, b)| a.channels >= b.channels), "fewer channels only after more");
        let last_48k = c.iter().rposition(|f| f.rate == 48_000).unwrap_or(0);
        assert!(c.iter().position(|f| f.rate == 44_100).is_some_and(|i| i > last_48k), "the session rate first");
        assert!(c.iter().all(|f| f.channels <= 40), "nothing above the device's 40");
        let unique: std::collections::HashSet<_> = c.iter().collect();
        assert_eq!(unique.len(), c.len(), "nothing tried twice");
        let same_rate = WaveFormat::exclusive_candidates(Some(&device), Some(&mix), Some(44_100), Width::Most);
        assert!(same_rate.iter().all(|f| f.rate == 44_100), "the session rate is the device's");
        let mix_only = WaveFormat::exclusive_candidates(None, Some(&mix), None, Width::Most);
        assert!(mix_only.iter().all(|f| f.rate == 48_000) && mix_only[0].channels == 32);
        assert!(WaveFormat::exclusive_candidates(None, None, Some(48_000), Width::Most).is_empty());
    }

    /// Windows' default format does not limit the channels in exclusive mode: with the endpoint
    /// at 2 ch, 32 ch is tried first, then every size of common interfaces (16 and 18 ch too);
    /// the device's own 2 ch keep its mask, the others the standard one; a device format wider
    /// than the ladder comes first.
    #[test]
    fn exclusive_mode_tries_more_channels_than_windows_default_format() {
        let stereo = WaveFormat { channels: 2, rate: 48_000, sample: Sample::I24, channel_mask: 0x3 };
        let c = WaveFormat::exclusive_candidates(Some(&stereo), None, Some(48_000), Width::Most);
        let counts: Vec<u16> = c.iter().map(|f| f.channels).collect();
        assert_eq!(counts.first(), Some(&32));
        for n in CHANNEL_LADDER {
            assert!(counts.contains(&n), "{n} ch is tried");
        }
        assert!(c.iter().filter(|f| f.channels > 8).all(|f| f.channel_mask == 0), "no speaker positions above 7.1");
        assert!(c.iter().filter(|f| f.channels == 6).all(|f| f.channel_mask == standard_mask(6)));
        let wide = WaveFormat { channels: 64, ..stereo };
        assert_eq!(WaveFormat::exclusive_candidates(Some(&wide), None, None, Width::Most)[0].channels, 64);
        for n in [2u16, 4, 6, 8] {
            assert_eq!(standard_mask(n).count_ones(), u32::from(n), "{n} ch has {n} speaker positions");
        }
    }

    /// An output opens as wide as it plays: a stereo mix asks for 2 ch first (not the 8 or 12 an
    /// input takes), then the next wider; a 5.1 mix 6 ch; a need above every count the device
    /// offers falls back to the most it has. An input still asks for the most.
    #[test]
    fn an_output_asks_for_the_fewest_channels_that_hold_the_mix() {
        let stereo = WaveFormat { channels: 2, rate: 48_000, sample: Sample::I24, channel_mask: 0x3 };
        let counts = |width| {
            let mut seen = Vec::new();
            for f in WaveFormat::exclusive_candidates(Some(&stereo), None, Some(48_000), width) {
                if f.rate == 48_000 && !seen.contains(&f.channels) {
                    seen.push(f.channels);
                }
            }
            seen
        };
        assert_eq!(counts(Width::Fewest(2)), [2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 24, 32]);
        assert_eq!(counts(Width::Fewest(6)), [6, 8, 10, 12, 14, 16, 18, 20, 24, 32, 4, 2]);
        assert_eq!(counts(Width::Fewest(40)), [32, 24, 20, 18, 16, 14, 12, 10, 8, 6, 4, 2], "wider than the device: its most first");
        assert_eq!(counts(Width::Most), [32, 24, 20, 18, 16, 14, 12, 10, 8, 6, 4, 2]);
        let first = WaveFormat::exclusive_candidates(Some(&stereo), None, Some(48_000), Width::Fewest(2))[0];
        assert_eq!((first.channels, first.channel_mask, first.sample), (2, 0x3, Sample::I24), "the device format's own mask and sample");
        assert_eq!(Width::Fewest(0).order([2, 8]), [2, 8], "a need of none is a need of one");
    }

    /// Full scale, half scale and the most negative value decode to ±1.0 and ±0.5 in every
    /// integer format, and decoding what was encoded gives back the input.
    #[test]
    fn samples_convert_at_full_scale_in_every_format() {
        let input = [1.0f32, -1.0, 0.5, -0.5, 0.0, 0.25];
        for sample in [Sample::I16, Sample::I24, Sample::I24In32, Sample::I32, Sample::F32] {
            let f = fmt(2, 48_000, sample);
            let mut bytes = vec![0u8; f.block_align() * 3];
            assert_eq!(f.encode(&input, &mut bytes), 3);
            let mut back = [9.0f32; 6];
            assert_eq!(f.decode(&bytes, &mut back), 3);
            for (a, b) in input.iter().zip(back) {
                assert!((a - b).abs() <= 1.0 / 32_768.0, "{sample:?}: {a} came back as {b}");
            }
        }
        // The most negative integer is exactly -1.0; 24-in-32's low byte carries nothing.
        assert_eq!(fmt(1, 48_000, Sample::I16).decode(&i16::MIN.to_le_bytes(), &mut [0.0]), 1);
        let mut x = [0.0f32];
        fmt(1, 48_000, Sample::I24).decode(&[0x00, 0x00, 0x80], &mut x);
        assert_eq!(x, [-1.0]);
        fmt(1, 48_000, Sample::I24In32).decode(&[0x00, 0x00, 0x00, 0x40], &mut x);
        assert_eq!(x, [0.5]);
        let mut b = [0u8; 4];
        fmt(1, 48_000, Sample::I24In32).encode(&[0.5], &mut b);
        assert_eq!(b, [0x00, 0x00, 0x00, 0x40]);
    }

    /// Output clips at full scale, and NaN plays as silence.
    #[test]
    fn encoding_clips_and_silences_nan() {
        let f = fmt(1, 48_000, Sample::I16);
        let mut b = [0u8; 6];
        f.encode(&[2.0, -2.0, f32::NAN], &mut b);
        assert_eq!(b, [0xFF, 0x7F, 0x00, 0x80, 0x00, 0x00]);
    }

    /// A short buffer decodes only whole frames.
    #[test]
    fn only_whole_frames_convert() {
        let f = fmt(2, 48_000, Sample::I16);
        let mut out = [0.0f32; 8];
        assert_eq!(f.decode(&[0u8; 7], &mut out), 1, "7 bytes hold one 4-byte frame");
        assert_eq!(f.decode(&[0u8; 400], &mut out[..5]), 2, "room for two frames");
    }

    /// Stereo and mono integer PCM also go as a stand-alone `WAVEFORMATEX`: tag 1, the same
    /// channels, rate, bytes per second, block and bits, `cbSize` 0, 18 bytes; it reads back as
    /// the same format.
    #[test]
    fn mono_and_stereo_pcm_also_go_as_plain_waveformatex() {
        let f = WaveFormat { channels: 2, rate: 48_000, sample: Sample::I24, channel_mask: 0x3 };
        let b = f.to_plain_bytes().expect("stereo 24-bit PCM has a plain form");
        let mut want = Vec::new();
        for part in [&1u16.to_le_bytes()[..], &2u16.to_le_bytes(), &48_000u32.to_le_bytes(), &288_000u32.to_le_bytes(), &6u16.to_le_bytes()] {
            want.extend_from_slice(part);
        }
        want.extend_from_slice(&24u16.to_le_bytes());
        want.extend_from_slice(&0u16.to_le_bytes());
        assert_eq!(b.to_vec(), want);
        assert_eq!(WaveFormat::parse(&b), Some(WaveFormat { channel_mask: 0, ..f }));
        for sample in [Sample::I16, Sample::I24, Sample::I32] {
            for channels in [1, 2] {
                let g = WaveFormat { channels, rate: 44_100, sample, channel_mask: 0 };
                assert_eq!(WaveFormat::parse(&g.to_plain_bytes().unwrap_or_default()), Some(g), "{g:?}");
                let std = WaveFormat { channel_mask: standard_mask(channels), ..g };
                assert!(std.to_plain_bytes().is_some(), "the standard speaker positions are what plain implies: {std:?}");
            }
        }
    }

    /// Only formats a plain `WAVEFORMATEX` describes exactly get one: not 24-in-32-bit (its
    /// valid bits), not float, not more than 2 channels, not other speaker positions.
    #[test]
    fn other_formats_have_no_plain_form() {
        let f = |channels, sample, channel_mask| WaveFormat { channels, rate: 48_000, sample, channel_mask };
        assert_eq!(f(2, Sample::I24In32, 0x3).to_plain_bytes(), None);
        assert_eq!(f(2, Sample::F32, 0x3).to_plain_bytes(), None);
        assert_eq!(f(4, Sample::I16, 0).to_plain_bytes(), None);
        assert_eq!(f(12, Sample::I24, 0).to_plain_bytes(), None);
        assert_eq!(f(2, Sample::I16, 0x600).to_plain_bytes(), None, "side left/right");
    }

    /// Exclusive mode asks with `WAVEFORMATEXTENSIBLE` first, then with the plain form where
    /// there is one; a format without one is asked about once.
    #[test]
    fn exclusive_mode_asks_extensible_first_then_plain() {
        let stereo = WaveFormat { channels: 2, rate: 48_000, sample: Sample::I16, channel_mask: 0x3 };
        let r = stereo.exclusive_representations();
        assert_eq!(r.len(), 2);
        assert_eq!(r[0], stereo.to_bytes().to_vec());
        assert_eq!(r[1].len(), PLAIN_LEN);
        assert_eq!(u16_at(&r[1], 0), Some(TAG_PCM));
        let wide = WaveFormat { channels: 12, sample: Sample::I24, channel_mask: 0, ..stereo };
        assert_eq!(wide.exclusive_representations(), [wide.to_bytes().to_vec()]);
    }

    /// The period asked for again after a misaligned buffer covers the frames the driver named.
    #[test]
    fn an_aligned_period_covers_the_buffer_the_driver_named() {
        for (frames, rate) in [(448, 48_000), (441, 44_100), (480, 48_000), (1_000, 96_000)] {
            assert_eq!(hns_to_frames(frames_to_hns(frames, rate), rate), frames);
        }
        assert_eq!(frames_to_hns(480, 0), 0);
    }
}
