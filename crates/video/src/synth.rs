//! Tiny synthetic movies, generated in code (for tests, demos and screenshots; nothing binary is
//! committed). H.264 pictures are made of I_PCM macroblocks, so their decoded samples are known
//! exactly; ProRes comes from the bundled encoder and Motion JPEG from craft-video's `mjpeg` encoder.
//! The bundled MP4/MOV and Matroska writers wrap the pictures.

use crate::bitstream::{BitWriter, escape_rbsp};
use crate::isobmff::{AvcConfig, Brand, Edit, FourCc, Mp4Writer, PcmConfig, SampleEntry, TrackConfig, WriteSample, WriterOptions};
use crate::{Result, VideoError};
use std::io::Cursor;

/// Macroblock grid of [`h264_mp4`] movies (64x48 pixels).
pub const MB_W: usize = 4;
pub const MB_H: usize = 3;

fn err(e: impl std::fmt::Display) -> VideoError {
    VideoError::Container(e.to_string())
}

fn nal_body(ref_idc: u8, t: u8, rbsp: &[u8]) -> Vec<u8> {
    let mut v = vec![(ref_idc << 5) | t];
    v.extend(escape_rbsp(rbsp));
    v
}

pub(crate) fn sps(mb_w: usize, mb_h: usize, progressive: bool) -> Vec<u8> {
    let mut w = BitWriter::new();
    w.write_bits(if progressive { 66 } else { 77 }, 8); // Baseline or Main
    w.write_bits(0, 8);
    w.write_bits(30, 8);
    w.write_ue(0); // sps id
    w.write_ue(0); // log2_max_frame_num - 4
    w.write_ue(2); // POC type 2: output order = decoding order
    w.write_ue(1); // max_num_ref_frames
    w.write_bit(false);
    w.write_ue(mb_w.saturating_sub(1) as u32);
    let map_units = if progressive { mb_h } else { mb_h / 2 };
    w.write_ue(map_units.saturating_sub(1) as u32);
    w.write_bit(progressive); // frame_mbs_only
    if !progressive {
        w.write_bit(false); // mb_adaptive_frame_field_flag
    }
    w.write_bit(true); // direct_8x8_inference
    w.write_bit(false); // cropping
    w.write_bit(false); // vui
    w.rbsp_trailing();
    nal_body(3, 7, &w.finish())
}

fn pps() -> Vec<u8> {
    let mut w = BitWriter::new();
    w.write_ue(0);
    w.write_ue(0);
    w.write_bit(false); // CAVLC
    w.write_bit(false);
    w.write_ue(0);
    w.write_ue(0);
    w.write_ue(0);
    w.write_bit(false);
    w.write_bits(0, 2);
    w.write_se(0);
    w.write_se(0);
    w.write_se(0);
    w.write_bit(true);
    w.write_bit(false);
    w.write_bit(false);
    w.rbsp_trailing();
    nal_body(3, 8, &w.finish())
}

/// One I picture (IDR or non-IDR reference) of I_PCM macroblocks, each a solid Y'CbCr colour.
fn pcm_picture(idr: bool, frame_num: u32, mb_w: usize, mb_h: usize, progressive: bool, color: &dyn Fn(usize, usize) -> [u8; 3]) -> Vec<u8> {
    let mut w = BitWriter::new();
    w.write_ue(0); // first_mb_in_slice
    w.write_ue(7); // I (all slices)
    w.write_ue(0); // pps id
    w.write_bits(frame_num % 16, 4);
    if !progressive {
        w.write_bit(false); // field_pic_flag: a frame in a field-capable sequence
    }
    if idr {
        w.write_ue(0); // idr_pic_id
        w.write_bit(false);
        w.write_bit(false);
    } else {
        w.write_bit(false); // adaptive_ref_pic_marking_mode_flag
    }
    w.write_se(0); // slice_qp_delta
    w.write_ue(0); // deblocking on (no effect on I_PCM at qP 0)
    w.write_se(0);
    w.write_se(0);
    for my in 0..mb_h {
        for mx in 0..mb_w {
            let [y, cb, cr] = color(mx, my);
            let mut mb = vec![y; 256];
            mb.extend([cb; 64]);
            mb.extend([cr; 64]);
            w.write_ue(25); // I_PCM
            w.align_zero();
            w.write_bytes(&mb);
        }
    }
    w.rbsp_trailing();
    nal_body(3, if idr { 5 } else { 1 }, &w.finish())
}

fn length_prefixed(nal: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(nal.len() + 4);
    v.extend(u32::try_from(nal.len()).unwrap_or(u32::MAX).to_be_bytes());
    v.extend(nal);
    v
}

/// Y'CbCr of frame `i` of [`h264_mp4`] (limited range; luma steps so every frame differs).
pub fn frame_color(i: usize) -> [u8; 3] {
    [(20 + (i * 7) % 200) as u8, (60 + (i * 13) % 130) as u8, (200 - (i * 11) % 130) as u8]
}

/// H.264 MP4 of `mb_w` × `mb_h` macroblocks, `n` frames at `fps` (integer), an IDR picture every
/// `gop` frames; `color(frame, mb_x, mb_y)` gives each macroblock's Y'CbCr.
pub fn h264_mp4_with(n: usize, gop: usize, mb_w: usize, mb_h: usize, fps: u32, color: &dyn Fn(usize, usize, usize) -> [u8; 3]) -> Result<Vec<u8>> {
    h264_mp4_tracks(n, gop, [mb_w, mb_h], fps, color, &[], None)
}

/// [`h264_mp4`] with a soundtrack: `sound` is its stereo frames, 16-bit at 48 kHz.
pub fn h264_mp4_with_sound(n: usize, gop: usize, sound: &[[i16; 2]]) -> Result<Vec<u8>> {
    h264_mp4_tracks(n, gop, [MB_W, MB_H], 24, &|i, _, _| frame_color(i), sound, None)
}

/// [`h264_mp4_with_sound`] whose sound starts `late_ms` after the picture, and leaves out its first `skipped` frames as
/// an encoder's priming is.
pub fn h264_mp4_with_late_sound(n: usize, gop: usize, sound: &[[i16; 2]], late_ms: u32, skipped: u32) -> Result<Vec<u8>> {
    h264_mp4_tracks(n, gop, [MB_W, MB_H], 24, &|i, _, _| frame_color(i), sound, Some((late_ms, skipped)))
}

fn h264_mp4_tracks(
    n: usize,
    gop: usize,
    [mb_w, mb_h]: [usize; 2],
    fps: u32,
    color: &dyn Fn(usize, usize, usize) -> [u8; 3],
    sound: &[[i16; 2]],
    late: Option<(u32, u32)>,
) -> Result<Vec<u8>> {
    let (mb_w, mb_h) = (mb_w.clamp(1, 120), mb_h.clamp(1, 68));
    let fps = fps.clamp(1, 240);
    let avcc = AvcConfig::new(vec![sps(mb_w, mb_h, true)], vec![pps()], 4);
    let mut mw = Mp4Writer::new(Cursor::new(Vec::new()), WriterOptions::new(Brand::Mp4)).map_err(err)?;
    let entry = SampleEntry::avc(avcc, (mb_w * 16) as u16, (mb_h * 16) as u16);
    let t = mw.add_track(TrackConfig::new(entry, fps * 100)).map_err(err)?;
    let mut frame_num = 0;
    for i in 0..n.min(100_000) {
        let idr = i % gop.max(1) == 0;
        if idr {
            frame_num = 0;
        }
        let au = length_prefixed(&pcm_picture(idr, frame_num, mb_w, mb_h, true, &|x, y| color(i, x, y)));
        frame_num += 1;
        mw.write_sample(t, WriteSample { data: &au, duration: 100, composition_offset: 0, is_sync: idr }).map_err(err)?;
    }
    if !sound.is_empty() {
        let pcm = PcmConfig { bits: 16, float: false, big_endian: false, signed: true, channels: 2, sample_rate: 48_000.0 };
        let mut track = TrackConfig::new(SampleEntry::pcm(pcm), 48_000);
        if let Some((late_ms, skipped)) = late {
            // Lengths in the movie's own scale, a thousandth of a second.
            let heard = (sound.len() as u64).saturating_sub(u64::from(skipped)) / 48;
            let edit = |segment_duration, media_time| Edit { segment_duration, media_time, media_rate: 0x1_0000 };
            track.edits = vec![edit(u64::from(late_ms), -1), edit(heard, i64::from(skipped))];
        }
        let a = mw.add_track(track).map_err(err)?;
        let bytes: Vec<u8> = sound.iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
        mw.write_sample(a, WriteSample { data: &bytes, duration: 0, composition_offset: 0, is_sync: true }).map_err(err)?;
    }
    Ok(mw.finish().map_err(err)?.into_inner())
}

/// 64x48 H.264 MP4, `n` solid frames ([`frame_color`]) at 24 fps, an IDR every `gop` frames.
pub fn h264_mp4(n: usize, gop: usize) -> Result<Vec<u8>> {
    h264_mp4_with(n, gop, MB_W, MB_H, 24, &|i, _, _| frame_color(i))
}

/// Three distinct Matroska H.264 pictures at 25 fps, optionally with 120 ms of mono 48 kHz PCM.
pub fn h264_mkv(picture_start_ns: i64, audio_start_ns: Option<i64>) -> Result<Vec<u8>> {
    h264_mkv_with_frame_coding(picture_start_ns, audio_start_ns, true)
}

pub(crate) fn h264_mkv_with_frame_coding(picture_start_ns: i64, audio_start_ns: Option<i64>, progressive: bool) -> Result<Vec<u8>> {
    use craft_media::matroska::{MkvWriter, MuxOptions, TrackKind, TrackSpec};

    const FRAME_NS: i64 = 40_000_000;
    let mut video = TrackSpec::new(TrackKind::Video, "V_MPEG4/ISO/AVC");
    let mb_h = if progressive { MB_H } else { MB_H.next_multiple_of(2) };
    video.video_size = Some(((MB_W * 16) as u32, (mb_h * 16) as u32));
    video.codec_private = AvcConfig::new(vec![sps(MB_W, mb_h, progressive)], vec![pps()], 4).to_bytes();
    video.default_duration_ns = Some(FRAME_NS as u64);
    let mut tracks = vec![video];
    if audio_start_ns.is_some() {
        let mut audio = TrackSpec::new(TrackKind::Audio, "A_PCM/INT/LIT");
        audio.audio = Some((48_000.0, 1, Some(16)));
        tracks.push(audio);
    }

    let mut writer = MkvWriter::new(Cursor::new(Vec::new()), tracks, MuxOptions::default()).map_err(err)?;
    for index in 0..3 {
        let picture = pcm_picture(true, 0, MB_W, mb_h, progressive, &|_, _| frame_color(index));
        let picture_time = picture_start_ns + index as i64 * FRAME_NS;
        writer.write_frame(0, picture_time, true, &length_prefixed(&picture), None).map_err(err)?;
    }
    if let Some(audio_start_ns) = audio_start_ns {
        let pcm = 1000i16.to_le_bytes().repeat(5_760);
        writer.write_frame(1, audio_start_ns, true, &pcm, Some(3 * FRAME_NS as u64)).map_err(err)?;
    }
    Ok(writer.finish().map_err(err)?.into_inner())
}

/// A colour-bar test movie for demos and screenshots: `secs` seconds at 24 fps, 320x192, bars with
/// a white block that moves one macroblock per frame (so frames are visibly different).
pub fn test_pattern_mp4(secs: u32) -> Result<Vec<u8>> {
    // Limited-range BT.601 Y'CbCr of 75 % bars: white, yellow, cyan, green, magenta, red, blue.
    const BARS: [[u8; 3]; 7] = [[180, 128, 128], [162, 44, 142], [131, 156, 44], [112, 72, 58], [84, 184, 198], [65, 100, 212], [35, 212, 114]];
    let (w, h) = (20usize, 12usize);
    h264_mp4_with(secs.clamp(1, 600) as usize * 24, 24, w, h, 24, &|i, x, y| {
        if y == 9 && x == i % w {
            [235, 128, 128]
        } else if y >= 8 {
            [16 + (x * 219 / w) as u8, 128, 128]
        } else {
            BARS.get(x * BARS.len() / w).copied().unwrap_or([16, 128, 128])
        }
    })
}

/// A MOV with `n` ProRes 422 HQ frames (64x48) at 25 fps; frame i has luma 16 + 8 i (8-bit scale).
pub fn prores_mov(n: usize) -> Result<Vec<u8>> {
    use crate::prores::{ChromaFormat, Encoder, Frame, Profile};
    let (w, h) = (64u32, 48u32);
    let mut enc = Encoder::new(Profile::Hq, w, h);
    let mut mw = Mp4Writer::new(Cursor::new(Vec::new()), WriterOptions::new(Brand::Mov)).map_err(err)?;
    let t = mw.add_track(TrackConfig::new(SampleEntry::prores(FourCc(*b"apch"), w as u16, h as u16), 25)).map_err(err)?;
    for i in 0..n.min(10_000) {
        let mut f = Frame::new(w, h, ChromaFormat::Yuv422, 10, false).map_err(err)?;
        let y = ((16 + 8 * (i as u32 % 27)) << 2) as u16;
        f.y.iter_mut().for_each(|s| *s = y);
        let data = enc.encode(&f).map_err(err)?;
        mw.write_sample(t, WriteSample { data: &data, duration: 1, composition_offset: 0, is_sync: true }).map_err(err)?;
    }
    Ok(mw.finish().map_err(err)?.into_inner())
}

/// A MOV with `n` Motion JPEG frames (32x24) at 10 fps; frame i is grey level 30 i.
pub fn mjpeg_mov(n: usize) -> Result<Vec<u8>> {
    let (w, h) = (32u32, 24u32);
    let mut mw = Mp4Writer::new(Cursor::new(Vec::new()), WriterOptions::new(Brand::Mov)).map_err(err)?;
    let t = mw.add_track(TrackConfig::new(SampleEntry::jpeg(w as u16, h as u16), 10)).map_err(err)?;
    let encoder = craft_video::mjpeg::Encoder::new(craft_video::mjpeg::EncoderConfig { quality: 95, ..Default::default() }).map_err(err)?;
    for i in 0..n.min(10_000) {
        let pixels = vec![(30 * (i % 9)) as u8; (w * h * 3) as usize];
        let jpg = encoder.encode(w, h, 3, &pixels).map_err(err)?;
        mw.write_sample(t, WriteSample { data: &jpg, duration: 1, composition_offset: 0, is_sync: true }).map_err(err)?;
    }
    Ok(mw.finish().map_err(err)?.into_inner())
}
