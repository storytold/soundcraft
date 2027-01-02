//! Movie tests on fixtures generated in process (no binary fixtures): H.264 made of I_PCM
//! macroblocks (exact, known colours), ProRes from the bundled encoder and Motion JPEG from craft-video's
//! `mjpeg` encoder, muxed with the bundled MP4/MOV writer. When `ffmpeg` with libx264 is on PATH,
//! real High-profile streams with B-frames are checked too (skipped otherwise).

use crate::isobmff::{Brand, ByteSource, Edit, FragmentedWriter, Mp4Writer, SampleEntry, TrackConfig, WriteSample, WriterOptions};
use crate::synth::{frame_color, h264_mp4, h264_mp4_with, mjpeg_mov, prores_mov};
use crate::{Movie, VideoError};
use std::io::Cursor;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

fn expected_rgb(i: usize) -> [u8; 3] {
    let [y, cb, cr] = frame_color(i);
    crate::convert::Matrix::new(false, false).rgb(y, cb, cr)
}

fn assert_solid(f: &crate::Frame, rgb: [u8; 3], tol: i32) {
    assert_eq!(f.rgba.len(), (f.width * f.height * 4) as usize);
    for px in f.rgba.as_chunks::<4>().0.iter().step_by(37) {
        for c in 0..3 {
            assert!((i32::from(px[c]) - i32::from(rgb[c])).abs() <= tol, "frame {} pixel {:?} expected {:?}", f.index, px, rgb);
        }
        assert_eq!(px[3], 255);
    }
}

#[test]
fn h264_info_and_exact_frames() {
    let bytes = h264_mp4(30, 10).unwrap();
    let mut m = Movie::open(bytes).unwrap();
    let info = m.info().clone();
    assert_eq!((info.width, info.height), (64, 48));
    assert_eq!(info.codec, "h264");
    assert_eq!(info.codec_detail, "H.264 Baseline");
    assert!(info.decodable && !info.has_audio && !info.quicktime);
    assert_eq!(info.frame_count, 30);
    assert!((info.frame_rate - 24.0).abs() < 1e-9);
    assert!((info.duration - 1.25).abs() < 1e-9);
    // Sequential playback: every frame exact, decoding forward (one decode per frame).
    for i in 0..30 {
        let f = m.frame_at(i as f64 / 24.0 + 0.001).unwrap();
        assert_eq!(f.index, i);
        assert_solid(&f, expected_rgb(i), 1);
    }
    assert!(m.decoded <= 31, "sequential decode re-decoded frames: {}", m.decoded);
    assert!(m.frame_at(1.25).is_err() && m.frame_at(-0.1).is_err() && m.frame_at(f64::NAN).is_err());
}

/// An edit list entry: how long it lasts in thousandths of a second, and where in the media it starts (-1: nowhere).
fn edit(segment_duration: u64, media_time: i64) -> Edit {
    Edit { segment_duration, media_time, media_rate: 0x1_0000 }
}

/// Seven pictures of 512 ticks, `scale` ticks a second, stored the way B-pictures are: the last one comes before the
/// one shown after it, and everything is shown two frames later than it is decoded. macOS stores the last one `held`
/// frames long.
fn reordered(scale: u32, held: u32, edits: Vec<Edit>) -> (TrackConfig, [(u32, i32); 7]) {
    let mut track = TrackConfig::new(SampleEntry::jpeg(32, 24), scale);
    track.edits = edits;
    let mut samples = [0, 3, 1, 2, 6, 4, 5].map(|shown| (512, shown));
    for (decoded, (_, offset)) in samples.iter_mut().enumerate() {
        *offset = (*offset - decoded as i32 + 2) * 512;
    }
    samples[6].0 = held * 512;
    (track, samples)
}

fn reordered_movie(scale: u32, held: u32, edits: Vec<Edit>) -> Movie {
    let (track, samples) = reordered(scale, held, edits);
    let mut mw = Mp4Writer::new(Cursor::new(Vec::new()), WriterOptions::new(Brand::Mov)).unwrap();
    let t = mw.add_track(track).unwrap();
    for (duration, composition_offset) in samples {
        mw.write_sample(t, WriteSample { data: &[0; 8], duration, composition_offset, is_sync: true }).unwrap();
    }
    Movie::open(mw.finish().unwrap().into_inner()).unwrap()
}

#[test]
fn a_movie_is_as_long_as_its_edit_list_says() {
    let frames = |held, edits| {
        let movie = reordered_movie(25 * 512, held, edits);
        (movie.info().duration * 25.0, movie)
    };
    let is = |found: f64, frames: f64| assert!((found - frames).abs() < 1e-9, "{found} frames instead of {frames}");

    // Rewrapped by macOS: the picture stored last is held for two frames more, and the edit ends with the movie.
    let (length, movie) = frames(3, vec![edit(280, 1_024)]);
    is(length, 7.0);
    assert_eq!([0.0, 0.041, 0.279].map(|at| movie.frame_index_at(at)), [Some(0), Some(1), Some(6)]);
    // A clip from an older version is a frame longer. It keeps the last picture, as it did.
    is(movie.info().untrimmed_duration * 25.0, 8.0);
    assert_eq!([0.281, 0.321].map(|at| movie.frame_index_at(at)), [Some(6), None]);

    // Cut by macOS without encoding again: three pictures before the start and two after the end stay in the file.
    let (length, movie) = frames(3, vec![edit(80, 1_024 + 3 * 512)]);
    is(length, 2.0);
    assert_eq!([0.0, 0.079].map(|at| movie.frame_index_at(at)), [Some(3), Some(4)]);
    is(movie.info().untrimmed_duration * 25.0, 8.0);

    // The picture starts half a second into the movie.
    is(frames(3, vec![edit(500, -1), edit(280, 1_024)]).0, 12.5 + 7.0);
    // An edit that runs past the pictures ends with them.
    is(frames(1, vec![edit(9_000, 1_024)]).0, 7.0);

    // Seven pictures at 24 frames a second last 291.67 ms. A whole number of thousandths can't say so.
    for (thousandths, seconds) in [(292, 7.0 / 24.0), (291, 7.0 / 24.0), (290, 0.290)] {
        let movie = reordered_movie(24 * 512, 1, vec![edit(thousandths, 1_024)]);
        assert!((movie.info().duration - seconds).abs() < 1e-9, "{thousandths}: {}", movie.info().duration);
    }
}

#[test]
fn an_edit_list_that_does_not_tell_the_length_leaves_it_alone() {
    let length = |edits| {
        let movie = reordered_movie(25 * 512, 1, edits);
        assert_eq!(movie.info().duration, movie.info().untrimmed_duration);
        (movie.info().duration * 25.0).round()
    };
    assert_eq!(length(vec![]), 9.0, "shown two frames late");
    assert_eq!(length(vec![edit(0, 1_024)]), 7.0, "no length");
    assert_eq!(length(vec![edit(40, 1_024), edit(40, 2_048)]), 7.0, "two parts");
    assert_eq!(length(vec![Edit { media_rate: 0, ..edit(40, 1_024) }]), 7.0, "a still picture");
    assert_eq!(length(vec![edit(40, 512_000)]), 7.0, "after the last picture");

    // The edit list of a fragmented file can be from before its fragments.
    let (track, samples) = reordered(25 * 512, 1, vec![edit(40, 1_024)]);
    let mut mw = FragmentedWriter::new(Vec::new(), WriterOptions::new(Brand::Mp4));
    let t = mw.add_track(track).unwrap();
    for (duration, composition_offset) in samples {
        mw.write_sample(t, WriteSample { data: &[0; 8], duration, composition_offset, is_sync: true }).unwrap();
    }
    assert!((Movie::open(mw.finish().unwrap()).unwrap().info().duration - 0.28).abs() < 1e-9);
}

#[test]
fn matroska_avc_pictures_seek_and_generate_thumbnails() {
    let bytes = crate::synth::h264_mkv(0, Some(0)).unwrap();
    let mut movie = Movie::open(bytes).unwrap();
    assert!(movie.info().decodable && movie.info().has_audio);
    assert_eq!(movie.info().frame_count, 3);
    assert!((movie.info().duration - 0.12).abs() < 1e-9);
    assert!((movie.info().frame_rate - 25.0).abs() < 1e-9);
    for (time, index) in [(0.001, 0), (0.041, 1), (0.081, 2), (0.001, 0)] {
        let frame = movie.frame_at(time).unwrap();
        assert_eq!(frame.index, index);
        assert_solid(&frame, expected_rgb(index), 1);
    }
    let thumb = movie.thumbnail_at(0.081, 24).unwrap();
    assert_eq!((thumb.index, thumb.width, thumb.height), (2, 32, 24));
    assert_solid(&thumb, expected_rgb(2), 1);
    assert!(movie.frame_at(0.121).is_err());

    let picture_only = Movie::open(crate::synth::h264_mkv(20_000_000, None).unwrap()).unwrap();
    assert!(!picture_only.info().has_audio);
    assert_eq!(picture_only.frame_index_at(0.019), None);
    assert_eq!(picture_only.frame_index_at(0.021), Some(0));
}

#[test]
fn matroska_rejects_field_capable_avc_at_open() {
    // Both fixtures use ordinary AVC frame pictures. The second SPS also allows field coding,
    // which the pinned 8-bit playback decoder rejects even without container interlace metadata.
    let progressive = crate::synth::h264_mkv_with_frame_coding(0, Some(0), true).unwrap();
    assert!(Movie::open(progressive).unwrap().info().decodable);
    let field_capable = crate::synth::h264_mkv_with_frame_coding(0, Some(0), false).unwrap();
    assert!(matches!(Movie::open(field_capable), Err(VideoError::Unsupported(why)) if why.contains("interlaced")));

    // 8192×4320 exceeds the provider's default cap but fits Movie's configured decoder cap.
    // Check the level 6.2 parameter set without allocating a picture.
    let mut large = crate::synth::sps(512, 270, true);
    large[3] = 62;
    assert!(crate::movie::check_matroska_sps(&large).is_ok());
}

#[test]
fn h264_random_seeks_decode_from_the_keyframe() {
    let mut m = Movie::open(h264_mp4(40, 20).unwrap()).unwrap();
    m.set_cache_frames(1);
    for &i in &[37usize, 3, 19, 20, 5, 39, 0, 21, 21, 12] {
        let f = m.frame(i).unwrap();
        assert_eq!(f.index, i);
        assert_solid(&f, expected_rgb(i), 1);
    }
    // Backwards seek to 12 decoded at most frames 0..=12 again (+ the read-ahead).
    let before = m.decoded;
    m.frame(13).unwrap();
    assert!(m.decoded - before <= 1, "forward step should not restart");
}

#[test]
fn h264_thumbnails_use_keyframes() {
    let mut m = Movie::open(h264_mp4(30, 10).unwrap()).unwrap();
    let th = m.thumbnail_at(0.6, 12).unwrap();
    assert_eq!(th.height, 12);
    assert_eq!(th.width, 16);
    assert_eq!(th.index, 10, "thumbnail snaps to the keyframe before 0.6 s (frame 14)");
    assert_solid(&th, expected_rgb(10), 2);
    let all = m.thumbnails(6, 24);
    assert_eq!(all.len(), 6);
    assert!(all.iter().all(|(_, r)| r.as_ref().is_ok_and(|f| f.height == 24)));
}

#[test]
fn cold_thumbnails_match_warm_frames_and_convert_only_sampled_pixels() {
    use crate::convert::rgb_conversions;
    use crate::prores::Profile;

    let h264 = h264_mp4_with(3, 2, 7, 5, 24, &|i, x, y| {
        [((i * 17 + x * 71 + y * 31) % 256) as u8, ((x * 113 + y * 97) % 256) as u8, ((x * 41 + y * 137) % 256) as u8]
    })
    .unwrap();
    for (bytes, pixel_aspect, requests) in [
        (h264, 1.0, &[(1, 0), (2, 2)][..]),
        (patterned_anamorphic_prores(Profile::Hq), 0.5, &[(0, 0)]),
        (patterned_anamorphic_prores(Profile::P4444), 0.5, &[(0, 0)]),
    ] {
        let bytes: Arc<[u8]> = bytes.into();
        for &(request, key) in requests {
            let mut cold = Movie::open(Arc::clone(&bytes)).unwrap();
            let mut warm = Movie::open(Arc::clone(&bytes)).unwrap();
            let codec = cold.info().codec.clone();
            assert_eq!(cold.info().pixel_aspect, pixel_aspect);
            let secs = cold.frame_time(request).unwrap();
            let full = warm.frame(key).unwrap();
            let full_pixels = full.rgba.len() / 4;
            for requested_height in [0u32, 9, 1081] {
                let max_h = requested_height.clamp(4, 1080);
                let max_w = (f64::from(max_h) * cold.info().display_aspect()).round() as u32;
                let expected = full.fit(max_w, max_h);

                let before = rgb_conversions();
                let decodes = cold.decoded;
                let thumb = cold.thumbnail_at(secs, requested_height).unwrap();
                let conversions = rgb_conversions() - before;
                assert_eq!(*thumb, expected, "{codec}, frame {key}, height {requested_height}");
                assert_eq!(cold.decoded, decodes + 1);
                assert!(!cold.is_cached(key));
                let thumb_pixels = thumb.rgba.len() / 4;
                if thumb_pixels == full_pixels {
                    assert_eq!(conversions, full_pixels);
                } else {
                    assert!(conversions > 0 && conversions <= thumb_pixels * 16);
                    assert!(conversions < full_pixels, "{codec}: converted {conversions} of {full_pixels} pixels");
                }

                let before = rgb_conversions();
                let warm_decodes = warm.decoded;
                assert_eq!(*warm.thumbnail_at(secs, requested_height).unwrap(), expected);
                assert_eq!(warm.decoded, warm_decodes);
                assert!(Arc::ptr_eq(&cold.thumbnail_at(secs, requested_height).unwrap(), &thumb));
                assert_eq!(cold.decoded, decodes + 1);
                assert_eq!(rgb_conversions(), before);
            }
        }
    }
}

/// Original in-process fixture with odd dimensions, distinct samples on every plane and non-square pixels.
fn patterned_anamorphic_prores(profile: crate::prores::Profile) -> Vec<u8> {
    use crate::isobmff::FourCc;
    use crate::prores::{Encoder, Frame};

    let (w, h) = (67, 49);
    let mut frame = Frame::new(w, h, profile.chroma(), 10, false).unwrap();
    let cw = frame.chroma_width() as usize;
    for (plane, stride, sx, sy) in [(&mut frame.y, w as usize, 71, 29), (&mut frame.cb, cw, 113, 47), (&mut frame.cr, cw, 53, 137)] {
        for (i, sample) in plane.iter_mut().enumerate() {
            *sample = (64 + ((i % stride) * sx + (i / stride) * sy) % 896) as u16;
        }
    }
    let data = Encoder::new(profile, w, h).encode(&frame).unwrap();
    let mut entry = SampleEntry::prores(FourCc(profile.fourcc()), w as u16, h as u16);
    entry.video.as_mut().unwrap().pixel_aspect = Some((1, 2));
    let mut mux = Mp4Writer::new(Cursor::new(Vec::new()), WriterOptions::new(Brand::Mov)).unwrap();
    let track = mux.add_track(TrackConfig::new(entry, 25)).unwrap();
    mux.write_sample(track, WriteSample { data: &data, duration: 1, composition_offset: 0, is_sync: true }).unwrap();
    mux.finish().unwrap().into_inner()
}

#[test]
fn prores_and_mjpeg_decode() {
    let mut m = Movie::open(prores_mov(5).unwrap()).unwrap();
    assert_eq!(m.info().codec, "prores");
    assert_eq!(m.info().codec_detail, "Apple ProRes 422 HQ");
    assert!(m.info().quicktime);
    assert!((m.info().frame_rate - 25.0).abs() < 1e-9);
    for i in [4usize, 0, 2] {
        let f = m.frame(i).unwrap();
        assert_eq!((f.width, f.height), (64, 48));
        let y = 16 + 8 * i as u8;
        let grey = crate::convert::Matrix::new(false, false).rgb(y, 128, 128);
        assert_solid(&f, grey, 3);
    }
    let mut j = Movie::open(mjpeg_mov(4).unwrap()).unwrap();
    assert_eq!(j.info().codec, "mjpeg");
    for i in 0..4 {
        let f = j.frame_at(i as f64 / 10.0).unwrap();
        assert_eq!((f.width, f.height), (32, 24));
        assert_solid(&f, [(30 * i) as u8; 3], 4);
    }
}

/// A 64x48 ProRes frame whose header claims `w`x`h`.
fn prores_frame_claiming(w: u16, h: u16) -> Vec<u8> {
    use crate::prores::{ChromaFormat, Encoder, Frame, Profile};
    let mut data = Encoder::new(Profile::Hq, 64, 48).encode(&Frame::new(64, 48, ChromaFormat::Yuv422, 10, false).unwrap()).unwrap();
    data[16..18].copy_from_slice(&w.to_be_bytes());
    data[18..20].copy_from_slice(&h.to_be_bytes());
    data
}

#[test]
fn prores_frame_size_is_checked_before_decoding() {
    use crate::prores::{DecodeOptions, Error, decode_frame_with};
    let huge = decode_frame_with(&prores_frame_claiming(65535, 65535), &DecodeOptions::default());
    assert!(matches!(huge, Err(Error::Invalid("frame dimensions exceed the decoder memory limit"))), "{huge:?}");
    // A frame that differs from the track's declared size is refused, not decoded at its own size.
    let mut mw = Mp4Writer::new(Cursor::new(Vec::new()), WriterOptions::new(Brand::Mov)).unwrap();
    let t = mw.add_track(TrackConfig::new(SampleEntry::prores(crate::isobmff::FourCc(*b"apch"), 64, 48), 25)).unwrap();
    mw.write_sample(t, WriteSample { data: &prores_frame_claiming(56, 48), duration: 1, composition_offset: 0, is_sync: true }).unwrap();
    let mut m = Movie::open(mw.finish().unwrap().into_inner()).unwrap();
    assert!(matches!(m.frame(0), Err(VideoError::Decode(e)) if e.contains("56x48 frame in a 64x48 track")));
}

/// In-memory movie bytes, zero-padded up to `len` without storing the padding. Counts
/// reads, records their largest size, and refuses reads over 32 MiB.
struct PaddedSource {
    bytes: Vec<u8>,
    len: u64,
    largest: AtomicUsize,
    reads: AtomicUsize,
}

impl ByteSource for PaddedSource {
    fn len(&self) -> u64 {
        self.len
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
        self.largest.fetch_max(buf.len(), Ordering::Relaxed);
        self.reads.fetch_add(1, Ordering::Relaxed);
        if buf.len() > 32 << 20 {
            return Err(std::io::Error::other("read too large for the test source"));
        }
        let start = usize::try_from(offset).unwrap_or(usize::MAX);
        for (i, b) in buf.iter_mut().enumerate() {
            *b = self.bytes.get(start.saturating_add(i)).copied().unwrap_or(0);
        }
        Ok(())
    }
}

#[test]
fn h264_sample_reads_are_capped() {
    // One frame whose `stsz` entry claims 300 MiB, in a source long enough to hold it.
    let mut bytes = h264_mp4(1, 1).unwrap();
    let at = bytes.windows(4).position(|w| w == b"stsz").unwrap();
    // After the type: version and flags, the constant size (0: one size per sample), the count.
    let field = if bytes[at + 8..at + 12] == [0; 4] { at + 16 } else { at + 8 };
    bytes[field..field + 4].copy_from_slice(&(300u32 << 20).to_be_bytes());
    let src = Arc::new(PaddedSource { bytes, len: 1 << 30, largest: AtomicUsize::new(0), reads: AtomicUsize::new(0) });
    let mut m = Movie::open_source(src.clone()).unwrap();
    let r = m.frame(0);
    assert!(matches!(&r, Err(VideoError::Decode(e)) if e.contains("sample larger than 256 MiB")), "{r:?}");
    let largest = src.largest.load(Ordering::Relaxed);
    assert!(largest <= 256 << 20, "a {largest}-byte read reached the source");
}

#[test]
fn one_frame_request_reads_a_bounded_amount_of_samples() {
    // Keep the 65-sample GOP, but scale the declared sample size and the per-request budget
    // together: exactly 64 samples fit, and the 65th must be refused before it is read.
    const SAMPLE_BYTES: u32 = 16 << 10;
    let mut bytes = h264_mp4(65, 65).unwrap();
    let at = bytes.windows(4).position(|w| w == b"stsz").unwrap();
    if bytes[at + 8..at + 12] == [0; 4] {
        // one size per sample
        for i in 0..65 {
            let field = at + 16 + 4 * i;
            bytes[field..field + 4].copy_from_slice(&SAMPLE_BYTES.to_be_bytes());
        }
    } else {
        // the writer stored one size for all the (equally large) samples
        bytes[at + 8..at + 12].copy_from_slice(&SAMPLE_BYTES.to_be_bytes());
    }
    let src = Arc::new(PaddedSource { bytes, len: 3 << 30, largest: AtomicUsize::new(0), reads: AtomicUsize::new(0) });
    let mut m = Movie::open_source(src.clone()).unwrap();
    assert_eq!(m.max_request_bytes(), 2 << 30);
    m.request_bytes_override = Some(64 * SAMPLE_BYTES as usize);
    src.reads.store(0, Ordering::Relaxed); // Don't count reads made when opening the movie.
    let r = m.frame(64);
    assert!(matches!(&r, Err(VideoError::Decode(e)) if e.contains("needs more than 2048 MiB of samples")), "{r:?}");
    assert_eq!(src.reads.swap(0, Ordering::Relaxed), 64, "the first request must stop before reading the refused sample");
    // the sample that was refused is not skipped: asking again fails the same way instead of decoding past it
    let again = m.frame(64);
    assert!(matches!(&again, Err(VideoError::Decode(e)) if e.contains("needs more than 2048 MiB of samples")), "{again:?}");
    assert_eq!(src.reads.load(Ordering::Relaxed), 64, "the retry must start from the keyframe and stop before the refused sample");
}

/// A source that, once `failing` is set, cannot be read at all.
struct UnreadableSamples {
    bytes: Vec<u8>,
    failing: std::sync::atomic::AtomicBool,
}

impl ByteSource for UnreadableSamples {
    fn len(&self) -> u64 {
        self.bytes.len() as u64
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
        let start = usize::try_from(offset).unwrap_or(usize::MAX);
        if self.failing.load(Ordering::Relaxed) || start.saturating_add(buf.len()) > self.bytes.len() {
            return Err(std::io::Error::other("unreadable"));
        }
        buf.copy_from_slice(&self.bytes[start..start + buf.len()]);
        Ok(())
    }
}

#[test]
fn a_request_over_unreadable_samples_stops_at_the_no_picture_budget() {
    // 400 frames of one GOP, none of whose samples can be read once the movie is open: the walk gives up after 256 skipped samples
    let bytes = h264_mp4(400, 400).unwrap();
    let src = Arc::new(UnreadableSamples { bytes, failing: false.into() });
    let mut m = Movie::open_source(src.clone()).unwrap();
    src.failing.store(true, Ordering::Relaxed);
    let r = m.frame(399);
    assert!(matches!(&r, Err(VideoError::Decode(e)) if e.contains("no picture in 256 samples")), "{r:?}");
}

/// A source that gives zeros for one read, as for a damaged part of a file, and counts the reads.
struct OneDamagedRead {
    bytes: Vec<u8>,
    damaged: AtomicUsize,
    reads: AtomicUsize,
}

impl ByteSource for OneDamagedRead {
    fn len(&self) -> u64 {
        self.bytes.len() as u64
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
        let start = usize::try_from(offset).unwrap_or(usize::MAX);
        let kept = self.bytes.get(start..start.saturating_add(buf.len())).ok_or_else(|| std::io::Error::other("past the end"))?;
        if self.reads.fetch_add(1, Ordering::Relaxed) == self.damaged.load(Ordering::Relaxed) {
            buf.fill(0);
        } else {
            buf.copy_from_slice(kept);
        }
        Ok(())
    }
}

/// One damaged picture never comes out of the decoder. The request for it used to decode the rest of the movie.
#[test]
fn a_damaged_picture_does_not_decode_the_rest_of_the_movie() {
    let src = Arc::new(OneDamagedRead { bytes: h264_mp4(600, 1).unwrap(), damaged: usize::MAX.into(), reads: 0.into() });
    let mut m = Movie::open_source(src.clone()).unwrap();
    for _ in 0..2 {
        // Every picture is a keyframe here, so the first sample read is the one of picture 10.
        src.damaged.store(src.reads.load(Ordering::Relaxed), Ordering::Relaxed);
        let before = src.reads.load(Ordering::Relaxed);
        let r = m.frame(10);
        assert!(matches!(&r, Err(VideoError::Decode(_))), "{r:?}");
        let read = src.reads.load(Ordering::Relaxed) - before;
        assert!(read < 30, "{read} samples read for one picture");
        // The picture after it is there, already decoded on the way.
        let before = src.reads.load(Ordering::Relaxed);
        assert_solid(&m.frame(11).unwrap(), expected_rgb(11), 1);
        assert_eq!(src.reads.load(Ordering::Relaxed), before, "nothing is read again for the next picture");
    }
}

#[test]
fn mjpeg_frame_size_is_capped_from_its_header_but_may_differ_from_the_track() {
    // A frame whose header differs from the track's size still decodes (within the dimension cap, as before)...
    let mut bytes = mjpeg_mov(2).unwrap();
    let sof = bytes.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap();
    bytes[sof + 5..sof + 9].copy_from_slice(&[0, 8, 0, 8]);
    let mut m = Movie::open(bytes).unwrap();
    assert!(m.frame(0).is_ok());
    // ...but one claiming 16 000 x 16 000 is refused from the header, not decoded.
    let mut bytes = mjpeg_mov(2).unwrap();
    let sof = bytes.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap();
    bytes[sof + 5..sof + 9].copy_from_slice(&[0x3E, 0x80, 0x3E, 0x80]);
    let mut m = Movie::open(bytes).unwrap();
    let r = m.frame(0);
    assert!(matches!(&r, Err(VideoError::Decode(e)) if e.contains("picture too large")), "{r:?}");
    assert!(m.frame(1).is_ok(), "the untouched frame still decodes");
}

#[test]
fn unsupported_codec_opens_but_does_not_decode() {
    let mut mw = Mp4Writer::new(Cursor::new(Vec::new()), WriterOptions::new(Brand::Mp4)).unwrap();
    let t = mw.add_track(TrackConfig::new(SampleEntry::hevc(Default::default(), 64, 48), 24)).unwrap();
    mw.write_sample(t, WriteSample { data: &[0, 0, 0, 1, 0x40], duration: 1, composition_offset: 0, is_sync: true }).unwrap();
    let bytes = mw.finish().unwrap().into_inner();
    let mut m = Movie::open(bytes).unwrap();
    assert_eq!(m.info().codec, "hevc");
    assert!(!m.info().decodable);
    assert!(matches!(m.frame(0), Err(VideoError::Unsupported(_))));
    assert!(matches!(m.thumbnail_at(0.0, 20), Err(VideoError::Unsupported(_))));
}

#[test]
fn garbage_and_audio_only_are_errors() {
    assert!(matches!(Movie::open(Vec::new()), Err(VideoError::Container(_))));
    assert!(Movie::open(vec![0u8; 64]).is_err());
    assert!(Movie::open(b"RIFF\0\0\0\0WAVEfmt ".to_vec()).is_err());
}

/// Deterministic xorshift.
fn rng(seed: &mut u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed
}

#[test]
fn mutated_and_truncated_movies_never_panic() {
    let sources = [h264_mp4(12, 4).unwrap(), prores_mov(3).unwrap(), mjpeg_mov(3).unwrap(), crate::synth::h264_mkv(0, Some(0)).unwrap()];
    let mut seed = 0x5eed_u64;
    for src in &sources {
        for round in 0..150 {
            let mut b = src.clone();
            if round % 3 == 0 {
                let cut = (rng(&mut seed) as usize) % b.len().max(1);
                b.truncate(cut);
            } else {
                for _ in 0..1 + rng(&mut seed) % 8 {
                    let at = (rng(&mut seed) as usize) % b.len().max(1);
                    if let Some(x) = b.get_mut(at) {
                        *x = rng(&mut seed) as u8;
                    }
                }
            }
            if let Ok(mut m) = Movie::open(b) {
                let d = m.info().duration;
                for k in 0..4 {
                    let _ = m.frame_at(d * f64::from(k) / 4.0);
                }
                let _ = m.thumbnails(3, 16);
            }
        }
    }
}

/// Real encoder output (B-frames, CABAC, 8x8 transform), when ffmpeg + libx264 are available.
#[test]
fn ffmpeg_h264_high_with_bframes() {
    let Some(dir) = ffmpeg_dir() else { return };
    let path = dir.join("high_bframes.mp4");
    let ok = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=160x96:rate=24:duration=2", "-c:v", "libx264", "-profile:v", "high"])
        .args(["-pix_fmt", "yuv420p", "-bf", "3", "-g", "12", "-movflags", "+faststart"])
        .arg(&path)
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        eprintln!("skipping: ffmpeg could not encode H.264 (libx264 missing?)");
        return;
    }
    let bytes = std::fs::read(&path).unwrap();
    let mut m = Movie::open(bytes.clone()).unwrap();
    assert_eq!(m.info().codec_detail, "H.264 High");
    assert_eq!((m.info().width, m.info().height), (160, 96));
    assert_eq!(m.info().frame_count, 48);
    // Sequential frames must equal frames decoded after random seeks (decoder state independence).
    let seq: Vec<Vec<u8>> = (0..48).map(|i| m.frame(i).unwrap().rgba.clone()).collect();
    let mut r = Movie::open(bytes).unwrap();
    r.set_cache_frames(1);
    for &i in &[47usize, 13, 0, 25, 24, 11, 36, 2] {
        assert!(r.frame(i).unwrap().rgba == seq[i], "frame {i} differs after a seek");
    }
    // testsrc2 frames differ from each other.
    assert!(seq[0] != seq[1]);
    let _ = std::fs::remove_dir_all(dir);
}

fn ffmpeg_dir() -> Option<std::path::PathBuf> {
    let found = std::process::Command::new("ffmpeg").arg("-version").output().is_ok_and(|o| o.status.success());
    if !found {
        eprintln!("skipping: ffmpeg not on PATH");
        return None;
    }
    let dir = std::env::temp_dir().join(format!("soundcraft-video-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

#[test]
fn test_pattern_moves() {
    let mut m = Movie::open(crate::synth::test_pattern_mp4(1).unwrap()).unwrap();
    assert_eq!((m.info().width, m.info().height, m.info().frame_count), (320, 192, 24));
    let white_x = |f: &crate::Frame| (0..20).find(|&mx| f.rgba[((9 * 16 + 8) * 320 + mx * 16 + 8) * 4] > 250);
    let f3 = m.frame(3).unwrap();
    assert_eq!(white_x(&f3), Some(3));
    let f17 = m.frame_at(17.5 / 24.0).unwrap();
    assert_eq!(white_x(&f17), Some(17));
}

#[test]
fn mjpeg_grey_twelve_bit_and_odd_channel_pictures_map_to_rgba() {
    use craft_video::mjpeg::{Frame as Jpeg, Samples};
    let grey = Jpeg { width: 2, height: 1, channels: 1, samples: Samples::U8(vec![7, 200]), damaged: false };
    assert_eq!(crate::movie::mjpeg_rgba(&grey).unwrap(), [7, 7, 7, 255, 200, 200, 200, 255]);
    // 12-bit samples arrive scaled to 16 bits; the top 8 bits are kept.
    let deep = Jpeg { width: 1, height: 1, channels: 3, samples: Samples::U16(vec![0xFFFF, 0x8000, 0x00FF]), damaged: false };
    assert_eq!(crate::movie::mjpeg_rgba(&deep).unwrap(), [255, 128, 0, 255]);
    let odd = Jpeg { width: 1, height: 1, channels: 2, samples: Samples::U8(vec![1, 2]), damaged: false };
    assert!(matches!(crate::movie::mjpeg_rgba(&odd), Err(VideoError::Decode(e)) if e.contains("2-channel")));
}

#[test]
fn grey_mjpeg_packets_decode_through_the_shared_decoder() {
    // A one-channel packet, as some cameras write, decodes to equal R, G and B.
    let enc = craft_video::mjpeg::Encoder::new(craft_video::mjpeg::EncoderConfig { quality: 95, ..Default::default() }).unwrap();
    let packet = enc.encode(16, 8, 1, &[90; 16 * 8]).unwrap();
    let frame = craft_video::mjpeg::Decoder::new().decode(&packet).unwrap();
    let rgba = crate::movie::mjpeg_rgba(&frame).unwrap();
    assert_eq!(rgba.len(), 16 * 8 * 4);
    assert!(rgba.as_chunks::<4>().0.iter().all(|p| p[0] == p[1] && p[1] == p[2] && p[0].abs_diff(90) <= 2 && p[3] == 255));
}

#[test]
fn shared_codec_playback_and_seek_parity() {
    for (label, bytes, expected_codec, seek_order) in [
        ("h264", h264_mp4(24, 8).unwrap(), "h264", vec![23, 0, 15, 7, 8, 2, 19, 1]),
        ("prores", prores_mov(8).unwrap(), "prores", vec![7, 0, 4, 2, 6, 1, 5, 3]),
        ("mjpeg", mjpeg_mov(8).unwrap(), "mjpeg", vec![7, 0, 4, 2, 6, 1, 5, 3]),
    ] {
        let mut seq_movie = Movie::open(bytes.clone()).unwrap();
        let info = seq_movie.info().clone();
        assert_eq!(info.codec, expected_codec, "{label}: unexpected codec");
        let count = info.frame_count;
        let mut sequential = Vec::with_capacity(count);
        for i in 0..count {
            let t = seq_movie.frame_time(i).unwrap() + 0.001;
            let frame = seq_movie.frame_at(t).unwrap();
            assert_eq!(frame.index, i, "{label}: sequential index mismatch");
            sequential.push(frame);
        }

        let mut seek_movie = Movie::open(bytes).unwrap();
        seek_movie.set_cache_frames(1);
        for i in seek_order {
            let sought = seek_movie.frame(i).unwrap();
            assert_eq!(sought.index, sequential[i].index, "{label}: seek index mismatch at {i}");
            assert_eq!(sought.width, sequential[i].width, "{label}: seek width mismatch at {i}");
            assert_eq!(sought.height, sequential[i].height, "{label}: seek height mismatch at {i}");
            assert_eq!(sought.rgba, sequential[i].rgba, "{label}: seek RGBA differs from sequential at {i}");
        }

        let thumb = seek_movie.thumbnail_at(info.duration * 0.5, 16).unwrap();
        assert_eq!(thumb.height, 16, "{label}: thumbnail height mismatch");
        assert!(matches!(seek_movie.frame_at(info.duration), Err(VideoError::OutOfRange)));
        assert!(matches!(seek_movie.frame_at(-0.1), Err(VideoError::OutOfRange)));
        assert!(matches!(seek_movie.frame_at(f64::NAN), Err(VideoError::OutOfRange)));
    }
}
