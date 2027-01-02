//! End to end: build the test VST3 plugin in `tests/fixture` (a cdylib outside the workspace),
//! install it as a `.vst3` bundle in a temp folder, then scan → instantiate → process → params →
//! notes.

use soundcraft_dsp::{Category, ParamAdmission, Plugin, Taper, Unit};

use crate::common::{
    fixture_dir, set_fixture_activation_mode, set_fixture_echo_memory, set_fixture_gain_hidden, set_fixture_gain_shown_doubled, take_fixture_calls,
};

fn id_of(name: &str) -> String {
    let found = soundcraft_vst3_host::scan_paths(&[fixture_dir().to_path_buf()]);
    found.into_iter().find(|d| d.name == name).unwrap().id
}

#[test]
fn mapped_program_changes_reach_the_instrument_at_each_event_offset() {
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Synth")).unwrap();
    p.prepare(48_000.0, 64, 2);
    p.midi(40, [0xC0, 2, 0]);
    p.midi(10, [0xC0, 5, 0]);
    let mut io = vec![vec![0.0f32; 64]; 2];
    p.process(&mut io, 64);
    assert_eq!(io[0][9], 0.0);
    assert!((io[0][10] - 15.0).abs() < 1e-5, "program 5/7 was dropped, mis-scaled or delivered late");
    assert!((io[0][39] - 15.0).abs() < 1e-5);
    assert!((io[0][40] - 12.0).abs() < 1e-5, "program 2 must not replace program 5's earlier point");
    assert!((io[0][63] - 12.0).abs() < 1e-5);
}

#[test]
fn a_program_the_instrument_does_not_have_is_ignored() {
    // Eight programs (0-7): Program Change 8 and 127 keep the current one, as a synth without
    // those patches does, instead of picking the last.
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Synth")).unwrap();
    p.prepare(48_000.0, 64, 2);
    p.midi(10, [0xC0, 5, 0]);
    p.midi(20, [0xC0, 8, 0]);
    p.midi(30, [0xC0, 127, 0]);
    p.midi(40, [0xC0, 7, 0]);
    let mut io = vec![vec![0.0f32; 64]; 2];
    p.process(&mut io, 64);
    assert!(io[0][10..40].iter().all(|&v| (v - 15.0).abs() < 1e-5), "program 5 stays through 8 and 127");
    assert_ne!(io[0][40], 15.0, "program 7 replaced program 5");
}

#[test]
fn a_bank_of_another_size_scales_program_changes_for_it() {
    // The instrument loads a bank of 16 programs (step count 15): Program Change 12 is the 13th of
    // 16, not out of range of the 8 it had when prepared.
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Synth")).unwrap();
    p.prepare(48_000.0, 64, 2);
    assert!(p.load_state(&[15]));
    p.midi(10, [0xC0, 12, 0]);
    let mut io = vec![vec![0.0f32; 64]; 2];
    p.process(&mut io, 64);
    assert!((io[0][10] - 22.0).abs() < 1e-4, "program 12 of 16, got {}", io[0][10]);
}

#[test]
fn mapped_program_and_cc7_both_play_in_one_sub_block() {
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Synth")).unwrap();
    p.prepare(48_000.0, 64, 2);
    p.midi(0, [0xC0, 5, 0]);
    p.midi(10, [0xB0, 7, 32]);
    let mut io = vec![vec![0.0f32; 64]; 2];
    p.process(&mut io, 64);
    assert!(io[0][..10].iter().all(|&sample| (sample - 15.0).abs() < 1e-5));
    assert!(io[0][10..].iter().all(|&sample| (sample - 32.0 / 127.0).abs() < 1e-5));
}

#[test]
fn dense_program_changes_keep_each_offset_across_process_splits() {
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Synth")).unwrap();
    let frames = 1024;
    p.prepare(48_000.0, 64, 2);
    for offset in (0..frames).rev() {
        p.midi(offset, [0xC0, if offset % 2 == 0 { 2 } else { 5 }, 0]);
    }
    let mut io = vec![vec![0.0f32; frames]; 2];
    p.process(&mut io, frames);
    for (offset, &sample) in io[0].iter().enumerate() {
        let expected = if offset % 2 == 0 { 12.0 } else { 15.0 };
        assert!((sample - expected).abs() < 1e-5, "program at offset {offset}");
    }
}

/// Equal offsets play in call order, though the first CC 7 and the last share a parameter.
#[test]
fn a_controller_written_again_after_a_program_change_at_one_sample_wins() {
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Synth")).unwrap();
    p.prepare(48_000.0, 64, 2);
    for offset in [0, 10] {
        p.midi(offset, [0xB0, 7, 127]);
        p.midi(offset, [0xC0, 5, 0]);
        p.midi(offset, [0xB0, 7, 32]);
    }
    let mut io = vec![vec![0.0f32; 64]; 2];
    p.process(&mut io, 64);
    assert!(io[0].iter().all(|&v| (v - 32.0 / 127.0).abs() < 1e-5), "the program replaced the later CC 7: {:?}", &io[0][..12]);
}

/// A program split adds to the `max_block` splits, so no parameter queue (eight points) gets more
/// controller points than without it.
#[test]
fn a_program_split_drops_no_controller_points() {
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Synth")).unwrap();
    p.prepare(48_000.0, 16, 2);
    p.midi(10, [0xC0, 5, 0]);
    for offset in 11..20u8 {
        p.midi(usize::from(offset), [0xB0, 7, offset]);
    }
    let mut io = vec![vec![0.0f32; 32]; 2];
    p.process(&mut io, 32);
    assert!((io[0][10] - 15.0).abs() < 1e-5);
    for (frame, &sample) in io[0].iter().enumerate().skip(11) {
        let want = frame.min(19) as f32 / 127.0;
        assert!((sample - want).abs() < 1e-5, "CC 7 at frame {frame}: {sample}");
    }
}

/// Nine program points are one more than a parameter queue holds: each still needs its split after
/// the plugin reassigns Program Change between the MIDI and the block.
#[test]
fn queued_program_changes_keep_their_splits_when_the_mapping_is_replaced() {
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Synth")).unwrap();
    p.prepare(48_000.0, 64, 2);
    assert!(p.load_state(&[7, 3]));
    for offset in 0..9 {
        p.midi(offset, [0xC0, if offset % 2 == 0 { 2 } else { 5 }, 0]);
    }
    // The fixture assigns no Program Change from this setup on.
    p.prepare(48_000.0, 64, 2);
    let mut io = vec![vec![0.0f32; 64]; 2];
    p.process(&mut io, 64);
    for (offset, &sample) in io[0].iter().take(9).enumerate() {
        let want = if offset % 2 == 0 { 12.0 } else { 15.0 };
        assert!((sample - want).abs() < 1e-5, "program at offset {offset}: {sample}");
    }
}

/// A plugin with 130 controllers per channel answers Program Change with the next channel's Bank
/// Select: that parameter must not get the program number.
#[test]
fn the_next_channels_bank_select_does_not_take_the_program_number() {
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Synth")).unwrap();
    p.prepare(48_000.0, 64, 2);
    assert!(p.load_state(&[7, 1]));
    p.midi(10, [0xC0, 5, 0]);
    let mut io = vec![vec![0.0f32; 64]; 2];
    p.process(&mut io, 64);
    assert!(io[0].iter().all(|&v| v == 0.0), "Bank Select got the program: {}", io[0][10]);
}

#[test]
fn an_unreported_program_parameter_gets_the_program_over_127() {
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Synth")).unwrap();
    p.prepare(48_000.0, 64, 2);
    assert!(p.load_state(&[7, 2]));
    p.midi(10, [0xC0, 5, 0]);
    let mut io = vec![vec![0.0f32; 64]; 2];
    p.process(&mut io, 64);
    assert!((io[0][10] - 5.0 / 127.0).abs() < 1e-5, "{}", io[0][10]);
}

#[test]
fn an_unmapped_program_channel_does_not_select_channel_one_programs() {
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Synth")).unwrap();
    p.prepare(48_000.0, 64, 2);
    p.midi(10, [0xC9, 5, 0]);
    p.midi(12, [0xB1, 0, 127]);
    p.midi(40, [0xC0, 5, 0]);
    let mut io = vec![vec![0.0f32; 64]; 2];
    p.process(&mut io, 64);
    assert!(io[0][..40].iter().all(|&v| v == 0.0));
    assert!((io[0][40] - 15.0).abs() < 1e-5);
}

#[test]
fn program_and_max_block_splits_advance_the_transport_from_the_block_start() {
    use soundcraft_dsp::Transport;
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Synth")).unwrap();
    p.prepare(48_000.0, 16, 2);
    p.set_transport(&Transport {
        playing: true,
        recording: false,
        tempo: 120.0,
        numerator: 4,
        denominator: 4,
        samples: 48_000,
        seconds: 1.0,
        quarters: 2.0,
        bar_start: 0.0,
        bar: 0,
    });
    p.midi(10, [0xC0, 7, 0]);
    p.midi(40, [0xC0, 7, 0]);
    let mut io = vec![vec![0.0f32; 64]; 2];
    p.process(&mut io, 64);
    for start in [10usize, 16, 32, 40, 48] {
        assert_eq!(io[0][start], (48_000 + start) as f32, "sample position at sub-block {start}");
        assert!((io[1][start] - (2.0 + start as f32 / 24_000.0)).abs() < 1e-6, "quarter-note position at sub-block {start}");
    }
}

#[test]
fn channel_ten_notes_and_controllers_reach_their_vst3_channel() {
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Synth")).unwrap();
    p.prepare(48_000.0, 64, 2);
    let mut io = vec![vec![0.0f32; 64]; 2];
    p.note_on_channel(10, 9, 60, 127);
    p.process(&mut io, 64);
    assert_eq!(io[0][9], 0.0);
    assert_eq!(io[0][10], 10.0, "fixture encodes channel + note velocity");
    p.midi(20, [0xB9, 7, 64]);
    p.process(&mut io, 64);
    assert!((io[0][20] - (9.0 + 64.0 / 127.0)).abs() < 1e-6, "CC7 must use channel 10's mapping");
    p.note_off_channel(12, 0, 60);
    p.process(&mut io, 64);
    assert!((io[0][12] - (9.0 + 64.0 / 127.0)).abs() < 1e-6, "channel-1 release must leave the channel-10 note sounding");
    p.note_off_channel(22, 9, 61);
    p.process(&mut io, 64);
    assert!((io[0][22] - (9.0 + 64.0 / 127.0)).abs() < 1e-6, "a different pitch must not release the held key");
    p.note_off_channel(30, 9, 60);
    p.process(&mut io, 64);
    assert_eq!(io[0][30], 0.0);
    p.note_on_channel(0, 9, 60, 127);
    p.process(&mut io, 64);
    p.reset();
    p.process(&mut io, 64);
    assert!(io[0].iter().all(|v| *v == 0.0));
}

#[test]
fn a_controller_on_channel_two_reaches_an_instrument_that_maps_channel_one_only() {
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Synth Channel 1")).unwrap();
    p.prepare(48_000.0, 64, 2);
    let mut io = vec![vec![0.0f32; 64]; 2];
    p.midi(20, [0xB1, 7, 64]);
    p.process(&mut io, 64);
    assert!((io[0][20] - 64.0 / 127.0).abs() < 1e-6, "CC7 on channel 2 must use channel 1's mapping, got {}", io[0][20]);
    assert_eq!(io[0][19], 0.0);
}

#[test]
fn scan_lists_both_audio_modules_but_not_the_controller_class() {
    let dir = fixture_dir();
    let found = soundcraft_vst3_host::scan_paths(&[dir.to_path_buf()]);
    assert_eq!(found.len(), 13, "{found:?}");
    let g = found.iter().find(|d| d.name == "Fixture Gain").unwrap();
    // `uid()` lays out the first 8 bytes differently on Windows (COM GUID order).
    let want = if cfg!(windows) { "vst3:001D0A5C111122223333444455556666" } else { "vst3:5C0A1D00111122223333444455556666" };
    assert_eq!(g.id, want);
    assert_eq!(g.vendor, "SoundCraft tests", "factory vendor fills an empty class vendor");
    assert_eq!(g.version, "1.2.3");
    assert_eq!(g.sdk_version, "VST 3.8.0");
    assert_eq!(g.sub_categories, vec!["Fx"]);
    assert_eq!(g.category, Category::Other);
    assert!(!g.is_instrument);
    assert!(g.path.ends_with("Fixture.vst3"));
    let s = found.iter().find(|d| d.name == "Fixture Synth").unwrap();
    assert_eq!(s.category, Category::Instrument);
    assert!(s.is_instrument);
    let global = soundcraft_vst3_host::scan();
    assert!(global.iter().any(|d| d.id == g.id) && global.iter().any(|d| d.id == s.id));
    if std::env::var_os("VST3_PATH").is_none() {
        assert!(global.iter().all(|d| d.path.starts_with(dir)), "the harness scan reads no system folder: {global:?}");
    }
}

#[test]
fn info_exposes_visible_params_with_plain_ranges() {
    let gain = id_of("Fixture Gain");
    let info = soundcraft_vst3_host::plugin_info(&gain).unwrap();
    assert_eq!(info.id, gain);
    assert_eq!(info.short_name, "Fixture ");
    let ids: Vec<&str> = info.params.iter().map(|p| p.id).collect();
    assert_eq!(ids, vec!["7", "3", "12", "13", "14", "15"], "hidden 9 and bypass 11 are skipped");
    let g = info.param("7").unwrap();
    assert_eq!((g.name, g.min, g.max, g.default, g.unit, g.taper), ("Gain", 0.0, 2.0, 1.0, Unit::Db, Taper::Linear));
    assert!(g.automatable);
    let mode = info.param("3").unwrap();
    assert_eq!((mode.unit, mode.min, mode.max), (Unit::Choice, 0.0, 2.0));
    // Choice labels come from the controller's text, which is main-thread only wherever editors
    // are hosted: macOS, Windows and X11 (Linux, BSDs). No test thread here is the main thread,
    // so the labels are step numbers. That info is provisional: the first lookup on the main
    // thread replaces it with the real labels (`editor_main_thread`). Elsewhere the host's check
    // is a stub and the labels are real.
    if cfg!(any(target_os = "macos", windows, unix)) {
        assert_eq!(mode.choices, &["0", "1", "2"], "test threads are not the main thread");
    } else {
        assert_eq!(mode.choices, &["A", "B", "C"]);
    }
    assert!(!mode.automatable, "kIsList alone does not set kCanAutomate");
    let f = info.param("12").unwrap();
    assert_eq!((f.unit, f.taper), (Unit::Hz, Taper::Log));
    assert!(!f.automatable);
    assert!((f.min - 20.0).abs() < 1e-3 && (f.max - 20_000.0).abs() < 1e-1, "{f:?}");
    // Cached: the same leaked info every time.
    assert!(std::ptr::eq(info, soundcraft_vst3_host::plugin_info(&gain).unwrap()));
}

/// #599: a plugin whose `normalizedParamToPlain` is the identity (JUCE, the SDK's default
/// `Parameter`) gives SoundCraft a 0..1 range; its real values are only in its own text, which the
/// editor handle reads from the controller on the main thread only (see `editor_main_thread`).
#[test]
fn identity_mapped_param_text_is_read_on_the_main_thread_only() {
    let id = id_of("Fixture Gain");
    let level = soundcraft_vst3_host::plugin_info(&id).unwrap().param("13").unwrap();
    assert_eq!((level.min, level.max, level.unit), (0.0, 1.0, Unit::Db));
    let mut p = soundcraft_vst3_host::instantiate_plugin(&id).unwrap();
    let mut ed = soundcraft_dsp::Plugin::editor(&mut p).expect("editor handle");
    // libtest workers are never the registered UI thread, on any platform (registration is
    // process-wide, so this binary must not register one); the positive case runs on the real
    // main thread in `editor_main_thread`.
    assert_eq!(ed.value_text("13", 0.375), None, "test threads are not the registered UI thread");
    assert_eq!(soundcraft_dsp::Plugin::value_text(&mut p, "13", 0.375), None, "the engine path too");
    assert_eq!(soundcraft_dsp::Plugin::value_from_text(&mut p, "13", "\u{2212}6.0 dB"), None);
    assert_eq!(soundcraft_dsp::Plugin::value_from_text(&mut p, "13", &"x".repeat(257)), None, "over 256 scalars is refused before the plugin parse");
    assert_eq!(ed.value_from_text("13", &"x".repeat(257)), None, "over 256 scalars is refused before the editor parse");
}

/// The halves introduce themselves by message as they are connected; the controller has no parameters before that.
#[test]
fn a_controller_introduced_by_a_message_has_its_parameters() {
    let id = id_of("Fixture Gain");
    let mut p = soundcraft_vst3_host::create(&id).unwrap();
    assert!(p.set_param("7", 1.5), "a value the song stores reaches the plugin");
    assert_eq!(soundcraft_vst3_host::plugin_info(&id).unwrap().params.len(), 6);
}

#[test]
fn idle_reads_a_latency_the_plugin_has_not_announced_yet() {
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Gain")).unwrap();
    p.prepare(48_000.0, 64, 2);
    assert_eq!(p.latency(), 3);
    assert!(p.set_param("3", 2.0), "mode C takes 16 samples");
    let mut io = vec![vec![0.5f32; 64]; 2];
    p.process(&mut io, 64);
    assert_eq!(p.latency(), 3, "no restartComponent came");
    p.idle();
    assert_eq!(p.latency(), 16);
}

#[test]
fn a_plugin_that_takes_mono_in_with_stereo_out_makes_stereo_from_mono() {
    let mono_in = id_of("Fixture Mono In");
    assert!(soundcraft_vst3_host::mono_to_stereo(&mono_in));
    assert!(!soundcraft_vst3_host::mono_to_stereo(&id_of("Fixture Gain")), "it takes the same width in and out");
    assert!(!soundcraft_vst3_host::mono_to_stereo(&id_of("Fixture Synth")), "no input");
    assert!(!soundcraft_vst3_host::mono_to_stereo(&id_of("Fixture Any Layout")), "accepting every layout says nothing");
    // On a stereo strip it runs in that layout, and hears both sides.
    let mut p = soundcraft_vst3_host::create(&mono_in).unwrap();
    p.prepare(48_000.0, 64, 2);
    let mut io = vec![vec![0.0f32; 64], vec![0.5f32; 64]];
    p.process(&mut io, 64);
    assert!(io[0][32] > 0.0, "the right input is heard");
    assert!(io[0][32] > io[1][32], "its two sides differ: {} {}", io[0][32], io[1][32]);
}

#[test]
fn gain_processes_audio_and_follows_params() {
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Gain")).unwrap();
    p.prepare(44_100.0, 256, 2);
    assert_eq!(p.latency(), 3);
    // The controller was synced from the component state (gain 0.5), not the declared default.
    assert_eq!(p.param("7"), Some(0.5));
    let mut io = vec![vec![0.5f32; 256], vec![-0.25f32; 256]];
    p.process(&mut io, 256);
    assert!(io[0].iter().all(|&x| (x - 0.25).abs() < 1e-6), "{:?}", &io[0][..4]);
    assert_eq!(p.admit_param("not-a-param", 1.0), ParamAdmission::Rejected);
    assert_eq!(p.admit_param("7", 2.0), ParamAdmission::Accepted);
    assert!(!p.set_param("9", 1.0), "hidden params are not exposed");
    assert!(!p.set_param("Gain", 1.0), "ids are VST3 ParamIDs");
    assert!(p.set_param("7", 5.0), "clamped");
    assert_eq!(p.param("7"), Some(2.0));
    assert!(p.set_param("12", 2000.0));
    assert!((p.param("12").unwrap() - 2000.0).abs() < 1e-2);
    assert!(p.set_param("3", 1.6));
    assert_eq!(p.param("3"), Some(2.0), "choices round");
    // A block larger than max_block is chunked.
    let mut io = vec![vec![0.5f32; 700], vec![-0.25f32; 700]];
    p.process(&mut io, 700);
    assert!(io[0].iter().all(|&x| (x - 1.0).abs() < 1e-6));
    assert!(io[1].iter().all(|&x| (x + 0.5).abs() < 1e-6));
    // Mono strip: the plugin accepts a mono arrangement; the session value is re-sent.
    p.prepare(48_000.0, 128, 1);
    let mut mono = vec![vec![0.25f32; 128]];
    p.process(&mut mono, 128);
    assert!(mono[0].iter().all(|&x| (x - 0.5).abs() < 1e-6), "{:?}", &mono[0][..4]);
    // Hostile shapes don't crash.
    p.process(&mut [], 64);
    let mut short = vec![vec![1.0f32; 4]];
    p.process(&mut short, 1_000_000);
    assert!(p.set_param("7", f32::NAN), "NaN becomes the default");
    assert_eq!(p.param("7"), Some(1.0));
    p.reset();
    p.prepare(f32::NAN, 0, 0);
    let mut io = vec![vec![0.1f32; 8]];
    p.process(&mut io, 8);
}

/// #722 (audit #885): `set_param` runs on the audio thread and must never call the plugin's
/// edit controller — real controllers are not internally synchronised, so a call racing the UI
/// thread's crashes the plugin and SoundCraft with it. The fixture aborts the process if a
/// controller method runs off the thread that created the instance.
#[test]
fn params_set_on_the_audio_thread_never_reach_the_controller() {
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Gain")).unwrap();
    p.prepare(48_000.0, 64, 2);
    let p = std::thread::spawn(move || {
        // "Gain" (plain 0..2 → normalized 0..1) and "Freq" (log) are both `Mapping::Plain`:
        // before the fix each `set_param` called `plainParamToNormalized` on this thread.
        assert!(p.set_param("7", 1.5));
        assert!(p.set_param("12", 2000.0));
        let mut io = vec![vec![0.5f32; 64]; 2];
        p.process(&mut io, 64);
        // Gain plain 1.5 → normalized 0.75 → out = in × 1.5.
        assert!(io[0].iter().all(|&x| (x - 0.75).abs() < 1e-6), "{:?}", &io[0][..4]);
        p
    })
    .join()
    .unwrap();
    assert!((p.param("12").unwrap() - 2000.0).abs() < 0.01);
}

/// The normalized value the processor receives for a logarithmic parameter ("Freq",
/// 20 * 1000^n Hz) maps back, through the plugin's own curve, to within a tenth of a cent of the
/// frequency that was set, also between the points the host sampled the curve at.
#[test]
fn log_param_reaches_the_processor_at_the_frequency_set() {
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Gain")).unwrap();
    p.prepare(48_000.0, 64, 2);
    let mut io = vec![vec![0.0f32; 64]; 2];
    let tenth_cent = 2f64.ln() / 12_000.0;
    for hz in [31.7f32, 440.0, 1234.5, 8765.4, 15_000.0] {
        // Off the host's sample grid (129 points over 0..=1), where it interpolates.
        let grid = f64::from(hz / 20.0).ln() / 1000f64.ln() * 128.0;
        assert!((grid - grid.round()).abs() > 0.1, "{hz} Hz is on the grid");
        assert!(p.set_param("12", hz));
        p.process(&mut io, 64);
        let calls = take_fixture_calls();
        let n: f64 = calls.last().and_then(|c| c.strip_prefix("freq=")).expect("the processor got a frequency").parse().unwrap();
        assert!((0.0..=1.0).contains(&n), "{hz} Hz: received {n}");
        let heard = 20.0 * 1000f64.powf(n);
        assert!((heard / f64::from(hz)).ln().abs() < tenth_cent, "{hz} Hz: the processor got {heard} Hz");
    }
}

/// "Shape" reads 0.5 over the middle half of its travel, so its plain value cannot say which of
/// those settings a session saved. The processor has the saved one from the loaded state, so `prepare`
/// sends none, and when the mixer sends the stored plain value, the processor gets the saved one,
/// until something changes the value.
#[test]
fn a_setting_restored_on_a_flat_of_the_curve_reaches_the_processor_as_saved() {
    let saved = 0.4f64;
    let mut state = b"SCV3".to_vec();
    state.extend_from_slice(&8u32.to_le_bytes());
    state.extend_from_slice(&0.5f64.to_le_bytes());
    state.extend_from_slice(&24u32.to_le_bytes());
    state.extend_from_slice(&0.5f64.to_le_bytes());
    // (the report of the connection between the halves, not a number until there is one)
    state.extend_from_slice(&f64::NAN.to_le_bytes());
    state.extend_from_slice(&saved.to_le_bytes());
    // What the processor gets in one block, on an audio thread (the fixture aborts when a
    // controller method runs there).
    let received = |p: &mut dyn Plugin, set: Option<f32>| {
        std::thread::scope(|s| {
            s.spawn(|| {
                if let Some(v) = set {
                    assert!(p.set_param("15", v));
                }
                p.process(&mut vec![vec![0.0f32; 64]; 2], 64);
                let calls = take_fixture_calls();
                calls.iter().find_map(|c| c.strip_prefix("shape=")).map(|n| n.parse::<f64>().unwrap())
            })
            .join()
            .unwrap()
        })
    };
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Gain")).unwrap();
    assert!(p.load_state(&state));
    p.prepare(48_000.0, 64, 2);
    let stored = p.param("15").unwrap();
    assert_eq!(received(p.as_mut(), None), None, "the loaded state holds the saved setting");
    assert_eq!(received(p.as_mut(), Some(stored)), Some(saved), "the stored value sent changes nothing");
    let edited = received(p.as_mut(), Some(0.2)).unwrap();
    assert!((edited - 0.1).abs() < 1e-3, "an edit wins: {edited}");
    p.prepare(48_000.0, 64, 2);
    assert_eq!(received(p.as_mut(), None), Some(edited), "and is what the next prepare sends");
}

#[test]
fn synth_plays_notes_at_their_offsets() {
    let id = id_of("Fixture Synth");
    let info = soundcraft_vst3_host::plugin_info(&id).unwrap();
    assert!(info.is_instrument);
    assert!(info.params.is_empty());
    let mut p = soundcraft_vst3_host::create(&id).unwrap();
    p.prepare(48_000.0, 64, 2);
    let mut io = vec![vec![9.0f32; 64], vec![9.0f32; 64]];
    p.note_on(10, 60, 127);
    p.note_off(40, 60);
    p.process(&mut io, 64);
    for (i, &x) in io[0].iter().enumerate() {
        let want = if (10..40).contains(&i) { 1.0 } else { 0.0 };
        assert!((x - want).abs() < 1e-6, "frame {i}: {x}");
    }
    assert_eq!(io[0], io[1]);
    // Offsets past the block are clamped into it; all_notes_off releases held notes.
    p.note_on(1000, 61, 64);
    let mut io = vec![vec![0.0f32; 64], vec![0.0f32; 64]];
    p.process(&mut io, 64);
    assert!(io[0][62].abs() < 1e-6 && (io[0][63] - 64.0 / 127.0).abs() < 1e-6);
    p.all_notes_off();
    p.process(&mut io, 64);
    assert!(io[0].iter().all(|x| x.abs() < 1e-6));
    // MIDI CC 7 reaches the parameter the plugin maps it to, and poly pressure arrives as an event,
    // each at its offset; an unmapped controller is dropped.
    p.midi(10, [0xA0, 60, 32]);
    p.midi(20, [0xB0, 7, 64]);
    p.midi(30, [0xB0, 1, 127]);
    p.process(&mut io, 64);
    assert!(io[0][9].abs() < 1e-6 && (io[0][10] - 32.0 / 127.0).abs() < 1e-6);
    assert!((io[0][20] - 64.0 / 127.0).abs() < 1e-6 && (io[0][63] - 64.0 / 127.0).abs() < 1e-6);
    p.midi(0, [0xB0, 7, 0]);
    p.process(&mut io, 64);
    // Notes in a later sub-block of a chunked call land at the right frame.
    p.prepare(48_000.0, 32, 2);
    let mut io = vec![vec![0.0f32; 96], vec![0.0f32; 96]];
    p.note_on(50, 62, 127);
    p.process(&mut io, 96);
    assert!(io[0][49].abs() < 1e-6 && (io[0][50] - 1.0).abs() < 1e-6 && (io[0][95] - 1.0).abs() < 1e-6);
    // A mono strip downmixes the stereo output.
    p.prepare(48_000.0, 64, 1);
    let mut mono = vec![vec![0.0f32; 64]];
    p.process(&mut mono, 64);
    assert!(mono[0].iter().all(|&x| (x - 1.0).abs() < 1e-6), "the note is still held");
}

/// One block through "Fixture CC": what its processor plays for (Volume, Expression).
fn played(p: &mut dyn soundcraft_dsp::Plugin) -> (f32, f32) {
    let mut io = vec![vec![0.0f32; 32]; 2];
    p.process(&mut io, 32);
    (io[0][31], io[1][31])
}

/// What the mixer and a re-activation do with a session nobody edited: restore the stored defaults.
fn restore_defaults(p: &mut dyn soundcraft_dsp::Plugin) {
    for q in p.info().params {
        assert_eq!(p.admit_restored_param(q.id, q.default), soundcraft_dsp::ParamAdmission::Accepted, "{}", q.id);
    }
    p.prepare(48_000.0, 64, 2);
}

/// A value chosen now (an edit, a factory reset, automation) reaches the processor even when it
/// equals the default the controller reports, while the same value restored from the session does
/// not. The fixture's processor plays 1.0 where its controller shows 0.0.
#[test]
fn a_chosen_default_of_a_midi_target_is_sent_but_a_restored_one_is_not() {
    let id = id_of("Fixture CC");
    let mut p = soundcraft_vst3_host::create(&id).unwrap();
    assert_eq!(p.admit_restored_param("1", 0.0), soundcraft_dsp::ParamAdmission::Accepted);
    assert_eq!(played(p.as_mut()), (1.0, 1.0), "restoring an untouched default sends nothing");
    assert!(p.set_param("1", 0.0));
    assert_eq!(played(p.as_mut()), (0.0, 1.0), "choosing it sends it");
    p.prepare(48_000.0, 64, 2);
    assert_eq!(played(p.as_mut()), (0.0, 1.0), "and re-activating keeps it");
    let mut q = soundcraft_vst3_host::create(&id).unwrap();
    assert!(q.set_param("2", 0.0));
    assert_eq!(played(q.as_mut()), (1.0, 0.0));
}

/// #1445: parameters that MIDI controllers drive (on channel 1, or only on channel 2) stay ordinary
/// parameters, but their untouched defaults never reach the processor.
#[test]
fn untouched_defaults_of_midi_targets_are_not_sent_but_chosen_values_are() {
    let id = id_of("Fixture CC");
    let info = soundcraft_vst3_host::plugin_info(&id).unwrap();
    assert_eq!(info.params.iter().map(|p| p.id).collect::<Vec<_>>(), vec!["1", "2"]);
    let mut p = soundcraft_vst3_host::create(&id).unwrap();
    assert_eq!(played(p.as_mut()), (1.0, 1.0), "activating sends nothing");
    restore_defaults(p.as_mut());
    assert_eq!(played(p.as_mut()), (1.0, 1.0), "nor do the stored defaults");
    assert!(p.set_param("1", 0.25));
    assert!(p.set_param("2", 0.5));
    assert_eq!((p.param("1"), p.param("2")), (Some(0.25), Some(0.5)));
    assert_eq!(played(p.as_mut()), (0.25, 0.5));
    p.prepare(48_000.0, 64, 2);
    assert_eq!(played(p.as_mut()), (0.25, 0.5));
    assert!(p.set_param("1", 0.0), "back to the default");
    assert_eq!(played(p.as_mut()), (0.0, 0.5));
}

#[test]
fn a_midi_target_moved_by_a_controller_or_a_state_can_be_set_to_its_default() {
    let id = id_of("Fixture CC");
    let mut p = soundcraft_vst3_host::create(&id).unwrap();
    // A message a reset dropped never reached the plugin.
    p.midi(0, [0xB0, 7, 0]);
    p.reset();
    restore_defaults(p.as_mut());
    assert_eq!(played(p.as_mut()), (1.0, 1.0));
    p.midi(0, [0xB0, 7, 127]);
    p.midi(0, [0xB0, 7, 64]);
    let cc = 64.0 / 127.0;
    assert!((played(p.as_mut()).0 - cc).abs() < 1e-6);
    p.prepare(48_000.0, 64, 2);
    assert!((played(p.as_mut()).0 - cc).abs() < 1e-6, "re-activating keeps the controller's value");
    assert!(p.set_param("1", 0.0));
    assert_eq!(played(p.as_mut()), (0.0, 1.0));
    // A loaded state away from the default: the default is then a real change.
    let state: Vec<u8> = [0.5f64, 0.5].iter().flat_map(|v| v.to_le_bytes()).collect();
    assert!(p.load_state(&state));
    assert_eq!(p.param("2"), Some(0.5));
    assert!(p.set_param("2", 0.0));
    assert_eq!(played(p.as_mut()), (0.5, 0.0));
}

#[test]
fn editor_edits_of_a_midi_target_are_reported() {
    let mut p = soundcraft_vst3_host::instantiate_plugin(&id_of("Fixture CC")).unwrap();
    let mut ed = soundcraft_dsp::Plugin::editor(&mut p).expect("editor handle");
    assert_eq!(ed.idle(), vec![("1".to_string(), 0.75)]);
}

/// What the mixer does with a stored value when it first gives a plugin its session: a restore.
fn restore(p: &mut Box<dyn soundcraft_dsp::Plugin>, id: &str, value: f32) {
    assert_eq!(p.admit_restored_param(id, value), soundcraft_dsp::ParamAdmission::Accepted, "{id}");
}

/// Id of the CC Synth's channel 1, controller `n` (see the fixture).
fn cc_param(n: u32) -> String {
    (1_000_000 + n).to_string()
}

/// A JUCE plugin plays every change to a MIDI controller stand-in as that controller. Preparing
/// must not re-send the untouched ones: CC 121 ("reset all controllers") at offset 0 would wipe
/// a value the host sends in the same block (MODO BASS 2 lost its CC 5 bend this way).
#[test]
fn prepare_does_not_play_untouched_midi_controller_params() {
    let id = id_of("Fixture CC Synth");
    let info = soundcraft_vst3_host::plugin_info(&id).unwrap();
    assert_eq!(info.params.len(), 16 * 130);
    let block = |p: &mut Box<dyn soundcraft_dsp::Plugin>| {
        let mut io = vec![vec![9.0f32; 64], vec![9.0f32; 64]];
        p.process(&mut io, 64);
        io[0][63]
    };

    // Automation: one value right after prepare (the mixer sends a steady value only once).
    let mut p = soundcraft_vst3_host::create(&id).unwrap();
    p.prepare(48_000.0, 64, 2);
    assert!(p.set_param(&cc_param(5), 1.0));
    assert!((block(&mut p) - 1.0).abs() < 1e-6, "CC 5 from automation was reset");
    assert!((block(&mut p) - 1.0).abs() < 1e-6);
    // A value the host set is part of the session: it comes back after preparing again. The
    // synth keeps its controllers across activation, so move it off that value first.
    p.midi(0, [0xB0, 5, 0]);
    assert!(block(&mut p).abs() < 1e-6, "CC 5 from a clip was not applied");
    p.prepare(48_000.0, 64, 2);
    assert!((block(&mut p) - 1.0).abs() < 1e-6, "CC 5 not re-sent on re-prepare");
    // Also when the host set it back to the default (0) and prepare dropped that waiting change.
    assert!(p.set_param(&cc_param(5), 0.0));
    p.prepare(48_000.0, 64, 2);
    assert!(block(&mut p).abs() < 1e-6, "CC 5 set to its default was lost on re-prepare");

    // A clip's controller message in the first block after prepare.
    let mut p = soundcraft_vst3_host::create(&id).unwrap();
    p.prepare(48_000.0, 64, 2);
    p.midi(0, [0xB0, 5, 64]);
    assert!((block(&mut p) - 64.0 / 127.0).abs() < 1e-6, "CC 5 from a clip was reset");
}

/// A session saved with every reported default stored (before #2681 was fixed) sets each of them on
/// the new instance. That must not play the untouched stand-ins either.
#[test]
fn stored_defaults_do_not_play_untouched_midi_controller_params() {
    let id = id_of("Fixture CC Synth");
    let info = soundcraft_vst3_host::plugin_info(&id).unwrap();
    let block = |p: &mut Box<dyn soundcraft_dsp::Plugin>| {
        let mut io = vec![vec![9.0f32; 64], vec![9.0f32; 64]];
        p.process(&mut io, 64);
        io[0][63]
    };
    let mut p = soundcraft_vst3_host::create(&id).unwrap();
    p.prepare(48_000.0, 64, 2);
    for param in info.params {
        restore(&mut p, param.id, param.default);
    }
    p.midi(0, [0xB0, 5, 127]);
    assert!((block(&mut p) - 1.0).abs() < 1e-6, "CC 5 from a clip was reset by a stored default");
    // Once a controller message has played, the plugin may have moved: the default is a change.
    assert!(p.set_param(&cc_param(5), 0.0));
    assert!(block(&mut p).abs() < 1e-6, "the default set after a controller message was not sent");
}

/// Setting a stand-in plays a controller message too: a "reset all controllers" set after it is a
/// change, though the host never set that one before. Not within one batch of stored values.
#[test]
fn a_controller_reset_set_after_another_stand_in_is_played() {
    let id = id_of("Fixture CC Synth");
    let info = soundcraft_vst3_host::plugin_info(&id).unwrap();
    let mut p = soundcraft_vst3_host::create(&id).unwrap();
    p.prepare(48_000.0, 64, 2);
    let mut io = vec![vec![9.0f32; 64], vec![9.0f32; 64]];
    // An old session: one stand-in was moved, all others are stored at their defaults.
    for param in info.params {
        restore(&mut p, param.id, if param.id == cc_param(5) { 1.0 } else { param.default });
    }
    p.process(&mut io, 64);
    assert!((io[0][63] - 1.0).abs() < 1e-6, "a stored default reset the stored CC 5");
    assert!(p.set_param(&cc_param(121), 0.0));
    p.process(&mut io, 64);
    assert!(io[0][63].abs() < 1e-6, "CC 121 set after CC 5 was not sent");
}

/// A stand-in the plugin reports away from its default after a state load is not untouched: its
/// processor may not have the value yet, so it is sent, also when the session stores that value.
#[test]
fn a_stand_in_restored_away_from_its_default_is_sent() {
    let value = 0.5f32;
    for stored in [false, true] {
        let mut p = soundcraft_vst3_host::create(&id_of("Fixture CC Synth")).unwrap();
        p.prepare(48_000.0, 64, 2);
        assert!(p.load_state(&f64::from(value).to_le_bytes()));
        assert_eq!(p.param(&cc_param(5)), Some(value));
        if stored {
            restore(&mut p, &cc_param(5), value);
        } else {
            p.prepare(48_000.0, 64, 2);
        }
        let mut io = vec![vec![9.0f32; 64], vec![9.0f32; 64]];
        p.process(&mut io, 64);
        assert!((io[0][63] - value).abs() < 1e-6, "CC 5 plays {}, restored at {value} (stored: {stored})", io[0][63]);
        // It played as a controller message, so a reset at its default is a change now.
        assert!(p.set_param(&cc_param(121), 0.0));
        p.process(&mut io, 64);
        assert!(io[0][63].abs() < 1e-6, "CC 121 set after the restored CC 5 was not sent (stored: {stored})");
    }
}

/// What counts as a controller message having played is what a block took: also a value for a real
/// parameter a controller drives, and not a message a reset dropped before any block.
#[test]
fn only_what_a_block_took_makes_a_stored_default_a_change() {
    let id = id_of("Fixture CC Synth");
    let info = soundcraft_vst3_host::plugin_info(&id).unwrap();
    let mut io = vec![vec![9.0f32; 64], vec![9.0f32; 64]];
    let mut p = soundcraft_vst3_host::create(&id).unwrap();
    p.prepare(48_000.0, 64, 2);
    assert!(p.set_param(&cc_param(11), 1.0));
    p.process(&mut io, 64);
    assert!((io[1][63] - 1.0).abs() < 1e-6);
    assert!(p.set_param(&cc_param(121), 0.0));
    p.process(&mut io, 64);
    assert!(io[1][63].abs() < 1e-6, "CC 121 set after CC 11 was not sent");
    // Also when CC 11 was only sent again by preparing.
    let mut p = soundcraft_vst3_host::create(&id).unwrap();
    p.prepare(48_000.0, 64, 2);
    p.process(&mut io, 64);
    assert!((io[1][63] - 0.75).abs() < 1e-6);
    assert!(p.set_param(&cc_param(121), 0.0));
    p.process(&mut io, 64);
    assert!(io[1][63].abs() < 1e-6, "CC 121 set after a re-sent CC 11 was not sent");

    let mut p = soundcraft_vst3_host::create(&id).unwrap();
    p.prepare(48_000.0, 64, 2);
    p.midi(0, [0xB0, 5, 64]);
    p.reset();
    for param in info.params {
        restore(&mut p, param.id, param.default);
    }
    p.midi(0, [0xB0, 5, 127]);
    p.process(&mut io, 64);
    assert!((io[0][63] - 1.0).abs() < 1e-6, "a stored default reset CC 5 after a dropped message");
}

/// A real, automatable parameter with a controller mapped to it that the plugin reports away from
/// its default: activating may have reset it, so it is sent again although the host never set it.
#[test]
fn an_automatable_parameter_with_a_controller_is_sent_again_after_activating() {
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture CC Synth")).unwrap();
    p.prepare(48_000.0, 64, 2);
    let mut io = vec![vec![9.0f32; 64], vec![9.0f32; 64]];
    p.process(&mut io, 64);
    assert!((io[1][63] - 0.75).abs() < 1e-6, "the plugin plays {}, its parameter is at 0.75", io[1][63]);
    assert!(io[0][63].abs() < 1e-6);
}

/// The gain fixture with a constant input, so the output is its gain (plain, 0 to 2) at each
/// sample. MIDI CC 5 drives the same parameter "7".
fn gain_block(p: &mut Box<dyn soundcraft_dsp::Plugin>) -> Vec<f32> {
    let mut io = vec![vec![1.0f32; 64]; 2];
    p.process(&mut io, 64);
    io.remove(0)
}

fn prepared_gain() -> Box<dyn soundcraft_dsp::Plugin> {
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Gain")).unwrap();
    p.prepare(48_000.0, 64, 2);
    p
}

/// A host value and a controller point for one parameter at the same sample: the later call wins,
/// whichever of the two it is.
#[test]
fn at_a_shared_sample_the_later_of_host_value_and_controller_wins() {
    let cc = 2.0 * 32.0 / 127.0;
    let mut p = prepared_gain();
    p.midi(0, [0xB0, 5, 32]);
    assert!(p.set_param("7", 2.0));
    assert!(!p.moved_by_midi(0));
    let out = gain_block(&mut p);
    assert!((out[0] - 2.0).abs() < 1e-6, "the newer host value lost to an older controller point: {}", out[0]);
    assert!((gain_block(&mut p)[63] - 2.0).abs() < 1e-6, "the host value did not stay");

    let mut p = prepared_gain();
    assert!(p.set_param("7", 2.0));
    p.midi(0, [0xB0, 5, 32]);
    assert!(p.moved_by_midi(0));
    let out = gain_block(&mut p);
    assert!((out[0] - cc).abs() < 1e-6, "the newer controller point lost to an older host value: {}", out[0]);
    assert!((gain_block(&mut p)[63] - cc).abs() < 1e-6, "the older host value came back");
}

/// A host value and later controller points for one parameter in one block all reach the
/// processor, each at its own offset.
#[test]
fn a_host_value_and_later_controller_points_in_one_block_all_arrive() {
    let (cc1, cc2) = (2.0 * 32.0 / 127.0, 2.0 * 96.0 / 127.0);
    let mut p = prepared_gain();
    assert!(p.set_param("7", 2.0));
    p.midi(20, [0xB0, 5, 32]);
    p.midi(40, [0xB0, 5, 96]);
    let out = gain_block(&mut p);
    for (range, want) in [(0..20, 2.0), (20..40, cc1), (40..64, cc2)] {
        assert!(out[range.clone()].iter().all(|x| (x - want).abs() < 1e-6), "{range:?} should be {want}: {out:?}");
    }
    assert!((gain_block(&mut p)[63] - cc2).abs() < 1e-6, "an older value came back");
}

/// A track can pick an instrument's second output while the song plays, when it is too late to switch it on (#1549): the
/// API allows that only while the plugin is inactive.
#[test]
fn an_instruments_second_output_plays_without_switching_it_on() {
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Synth")).unwrap();
    p.prepare(48_000.0, 64, 2);
    let mut io = vec![vec![0.0f32; 64]; 2];
    p.process(&mut io, 64);
    let mut second = vec![vec![0.0f32; 64]; 2];
    p.tap_output(1, &mut second, 64);
    assert!(second.iter().flatten().all(|x| x.abs() > 0.1), "the second output is silent");

    // A block the plugin refused leaves nothing of the one before it in the output.
    p.process(&mut io, 61);
    p.tap_output(1, &mut second, 61);
    assert!(second.iter().all(|c| c[..61].iter().all(|x| *x == 0.0)), "the last block sounded again");
}

#[test]
fn reset_after_all_notes_off_still_releases_held_voices() {
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Synth")).unwrap();
    p.prepare(48_000.0, 64, 2);
    p.note_on(0, 60, 127);
    let mut io = vec![vec![0.0f32; 64], vec![0.0f32; 64]];
    p.process(&mut io, 64);
    assert!((io[0][63] - 1.0).abs() < 1e-6, "the note sounds");
    // Mixer::reset calls these two in a row on an instrument (stop / seek).
    p.all_notes_off();
    p.reset();
    let mut io = vec![vec![9.0f32; 64], vec![9.0f32; 64]];
    p.process(&mut io, 64);
    assert!(io[0].iter().all(|x| x.abs() < 1e-6), "voice still sounding after reset: {}", io[0][63]);
    // A reset alone also releases what the host still holds.
    p.note_on(0, 61, 127);
    p.process(&mut io, 64);
    assert!((io[0][63] - 1.0).abs() < 1e-6);
    p.reset();
    p.process(&mut io, 64);
    assert!(io[0].iter().all(|x| x.abs() < 1e-6), "voice still sounding after reset: {}", io[0][63]);
}

/// A reset (stop, locate, play) drops what an effect still holds from before it (#2011): the
/// next block starts from silence, not from the old tail.
#[test]
fn reset_drops_what_an_effect_still_holds() {
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Echo")).unwrap();
    p.prepare(48_000.0, 64, 2);
    let mut io = vec![vec![0.5f32; 64]; 2];
    p.process(&mut io, 64);
    let mut io = vec![vec![0.0f32; 64]; 2];
    p.process(&mut io, 64);
    assert!(io[0][0] > 0.1, "the fixture carries its input into the next block");
    let mut io = vec![vec![0.5f32; 64]; 2];
    p.process(&mut io, 64);
    p.reset();
    let mut io = vec![vec![0.0f32; 64]; 2];
    p.process(&mut io, 64);
    assert!(io.iter().flatten().all(|x| x.abs() < 1e-6), "the old tail after a reset: {}", io[0][0]);
    // And it plays on as before once reset.
    let mut io = vec![vec![0.5f32; 64]; 2];
    p.process(&mut io, 64);
    assert!(io[0][1] > 0.1);
}

/// Started while the transport stands still, a plugin has nothing left to start in the first block
/// after Play, whose own reset must not undo it (#4065).
#[test]
fn a_plugin_started_ahead_does_not_start_again_in_the_first_block() {
    let mut p = fixture_gain();
    block(&mut p);
    take_fixture_calls();
    p.reset();
    assert!(p.start_ahead());
    assert_eq!(take_fixture_calls(), ["setProcessing(false)", "setProcessing(true)"]);
    assert!(!p.start_ahead(), "it runs already");
    p.reset();
    block(&mut p);
    let calls = take_fixture_calls();
    assert!(!calls.iter().any(|c| c.starts_with("setProcessing")), "{calls:?}");
    // It has processed again, so a reset drops what it holds.
    p.reset();
    assert_eq!(take_fixture_calls(), ["setProcessing(false)"]);
}

#[test]
fn queued_notes_are_released_in_playback_order_on_seek_and_reset() {
    for arrival in [[200, 25, 75], [25, 75, 200]] {
        for reset in [false, true] {
            let mut p = soundcraft_vst3_host::create(&id_of("Fixture Synth")).unwrap();
            p.prepare(48_000.0, 64, 2);
            let mut io = vec![vec![0.0f32; 256]; 2];
            for offset in arrival {
                if offset == 75 {
                    p.note_off_channel(offset, 9, 60);
                } else {
                    p.note_on_channel(offset, 9, 60, 127);
                }
            }
            p.process(&mut io, 256);
            assert_eq!(io[0][25], 10.0);
            assert_eq!(io[0][75], 0.0);
            assert_eq!(io[0][200], 10.0);
            if reset {
                p.reset();
            } else {
                p.all_notes_off();
            }
            p.process(&mut io, 256);
            assert!(io[0].iter().all(|&sample| sample == 0.0), "arrival {arrival:?}, reset {reset}");
        }
    }
}

#[test]
fn reset_releases_a_sounding_voice_with_a_full_pending_queue() {
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Synth")).unwrap();
    p.prepare(48_000.0, 64, 2);
    let mut io = vec![vec![0.0f32; 64]; 2];
    p.note_on_channel(0, 9, 60, 127);
    p.process(&mut io, 64);
    assert_eq!(io[0][63], 10.0);
    for offset in 0..8192 {
        p.note_off_channel(offset, 0, (offset % 128) as u8);
    }
    p.reset();
    p.process(&mut io, 64);
    assert!(io[0].iter().all(|&sample| sample == 0.0));
}

#[test]
fn many_instances_create_and_drop_cleanly() {
    let (g, s) = (id_of("Fixture Gain"), id_of("Fixture Synth"));
    for _ in 0..50 {
        let mut a = soundcraft_vst3_host::create(&g).unwrap();
        let b = soundcraft_vst3_host::create(&s).unwrap();
        let mut io = vec![vec![0.0f32; 32]; 2];
        a.process(&mut io, 32);
        drop(b);
    }
}

/// Smoke test against whatever real VST3 plugins are installed (none are required): scan, then
/// instantiate, prepare and process each one briefly. Set `SOUNDCRAFT_VST3_SMOKE=1` to run it, on its
/// own: it turns the system folders back on.
#[test]
fn installed_plugins_smoke() {
    if std::env::var_os("SOUNDCRAFT_VST3_SMOKE").is_none() {
        return;
    }
    soundcraft_vst3_host::set_system_folders(true);
    for d in soundcraft_vst3_host::rescan() {
        eprintln!("found {} ({}) {:?} [{}] at {}", d.name, d.vendor, d.category, d.sub_categories.join("|"), d.path.display());
        let info = soundcraft_vst3_host::plugin_info(&d.id);
        eprintln!(
            "  info: {:?}",
            info.map(|i| (i.params.len(), i.params.iter().take(5).map(|p| (p.id, p.name, p.min, p.max, p.unit)).collect::<Vec<_>>()))
        );
        match soundcraft_vst3_host::instantiate(&d.id) {
            Ok(mut p) => {
                p.prepare(48_000.0, 512, 2);
                let mut io = vec![vec![0.1f32; 512], vec![0.1f32; 512]];
                p.process(&mut io, 512);
                eprintln!("  processed; latency {} out[0] {}", p.latency(), io[0][0]);
            }
            Err(e) => eprintln!("  instantiate: {e}"),
        }
    }
}

#[test]
fn state_saves_component_and_controller_and_restores_them() {
    let id = id_of("Fixture Gain");
    let mut p = soundcraft_vst3_host::create(&id).unwrap();
    p.prepare(48_000.0, 64, 2);
    assert!(p.set_param("7", 1.5));
    let mut io = vec![vec![0.5f32; 64]; 2];
    p.process(&mut io, 64);
    let blob = p.save_state().expect("component state");
    assert!(blob.starts_with(b"SCV3"));
    let mut q = soundcraft_vst3_host::create(&id).unwrap();
    q.prepare(48_000.0, 64, 2);
    assert_eq!(q.param("7"), Some(0.5));
    assert!(q.load_state(&blob));
    assert_eq!(q.param("7"), Some(1.5), "controller synced from the restored component state");
    let mut io = vec![vec![0.5f32; 64]; 2];
    q.process(&mut io, 64);
    assert!(io[0].iter().all(|&x| (x - 0.75).abs() < 1e-6), "{:?}", &io[0][..4]);
    // The controller part (Freq) round-trips too: write one by hand.
    let mut custom = b"SCV3".to_vec();
    custom.extend_from_slice(&8u32.to_le_bytes());
    custom.extend_from_slice(&0.25f64.to_le_bytes());
    custom.extend_from_slice(&8u32.to_le_bytes());
    custom.extend_from_slice(&1.0f64.to_le_bytes());
    assert!(q.load_state(&custom));
    assert_eq!(q.param("7"), Some(0.5));
    assert!((q.param("12").unwrap() - 20_000.0).abs() < 1.0, "{:?}", q.param("12"));
    // A bare component state is accepted; hostile blobs are refused.
    assert!(q.load_state(&0.5f64.to_le_bytes()));
    assert_eq!(q.param("7"), Some(1.0));
    for bad in [&b""[..], b"SCV3", b"SCV3\xff\xff\xff\xff", &[0xffu8; 8][..], b"abc"] {
        assert!(!q.load_state(bad), "{bad:?}");
    }
    assert_eq!(q.param("7"), Some(1.0));
}

/// A controller point queued before a state load is dropped with the other queued changes, so it
/// cannot overwrite the loaded value in the next block.
#[test]
fn a_controller_point_queued_before_a_state_load_is_dropped() {
    let mut p = prepared_gain();
    p.midi(0, [0xB0, 5, 32]);
    assert!(p.load_state(&0.5f64.to_le_bytes()));
    let out = gain_block(&mut p);
    assert!(out.iter().all(|&x| (x - 1.0).abs() < 1e-6), "the older controller point replaced the loaded value: {:?}", &out[..4]);
}

#[test]
fn state_reader_reads_while_another_thread_processes() {
    let id = id_of("Fixture Gain");
    let mut p = soundcraft_vst3_host::create(&id).unwrap();
    p.prepare(48_000.0, 64, 2);
    assert!(p.set_param("7", 1.5));
    p.process(&mut vec![vec![0.5f32; 64]; 2], 64);
    let mut reader = p.state_reader().expect("every VST3 component has a state");
    let blob = p.save_state().unwrap();
    let audio = std::thread::spawn(move || {
        for _ in 0..2_000 {
            p.process(&mut vec![vec![0.5f32; 64]; 2], 64);
        }
        p
    });
    while !audio.is_finished() {
        assert_eq!(reader.save_state().as_ref(), Some(&blob));
    }
    let p = audio.join().unwrap();
    assert_eq!(reader.save_state(), Some(blob));
    drop(p);
    assert_eq!(reader.save_state(), None);
}

#[test]
fn host_set_controller_param_survives_state_round_trip() {
    // Freq lives only in the controller (the processor ignores it), so processing never carries
    // the host's value there: the state save has to.
    let id = id_of("Fixture Gain");
    let mut p = soundcraft_vst3_host::create(&id).unwrap();
    p.prepare(48_000.0, 64, 2);
    assert!(p.set_param("7", 1.5));
    assert!(p.set_param("12", 200.0));
    let mut p = std::thread::spawn(move || {
        let mut io = vec![vec![0.5f32; 64]; 2];
        p.process(&mut io, 64);
        assert!(io.iter().flatten().all(|&x| (x - 0.75).abs() < 1e-4));
        p
    })
    .join()
    .unwrap();
    assert!((p.param("12").unwrap() - 200.0).abs() < 0.01);
    let blob = p.save_state().expect("state");
    let mut q = soundcraft_vst3_host::create(&id).unwrap();
    assert!(q.load_state(&blob));
    assert!((q.param("7").unwrap() - 1.5).abs() < 1e-4, "{:?}", q.param("7"));
    assert!((q.param("12").unwrap() - 200.0).abs() < 0.01, "{:?}", q.param("12"));
    assert!(q.set_param("12", 300.0));
    assert!(q.load_state(&blob));
    let mut r = soundcraft_vst3_host::create(&id).unwrap();
    assert!(r.load_state(&q.save_state().unwrap()));
    assert!((r.param("12").unwrap() - 200.0).abs() < 0.01, "a loaded state replaces earlier edits: {:?}", r.param("12"));
}

#[test]
fn layouts_beyond_the_host_limits_are_rejected_not_truncated() {
    // Control: exactly at the limits (16 buses of 64 channels) activates and gets its full layout.
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Wide 16x64")).unwrap();
    p.prepare(44_100.0, 64, 2);
    assert_eq!(p.latency(), 3);
    let mut io = vec![vec![0.5f32; 64]; 2];
    p.process(&mut io, 64);
    assert!(io.iter().flatten().all(|&x| x == 1.0), "16x64 layout delivered as advertised: {:?}", &io[0][..4]);
    // 65 buses, or a 65-channel bus: never activated, never processed with a cut-down layout.
    for name in ["Fixture Wide 65 buses", "Fixture Wide 65 channels"] {
        let mut p = soundcraft_vst3_host::create(&id_of(name)).unwrap();
        p.prepare(44_100.0, 64, 2);
        assert_eq!(p.latency(), 0, "{name}: not activated");
        let mut io = vec![vec![0.5f32; 64]; 2];
        p.process(&mut io, 64);
        assert!(io.iter().flatten().all(|&x| x == 0.5), "{name}: the plugin never ran: {:?}", &io[0][..4]);
    }
}

#[test]
fn offline_renders_set_up_and_process_in_offline_mode() {
    for (offline, want) in [(false, 1.0), (true, 2.0)] {
        let mut p = soundcraft_vst3_host::create(&id_of("Fixture Wide 16x64")).unwrap();
        p.set_offline(offline);
        p.prepare(44_100.0, 64, 2);
        let mut io = vec![vec![0.5f32; 64]; 2];
        p.process(&mut io, 64);
        assert!(io.iter().flatten().all(|&x| x == want), "offline {offline}: {:?}", &io[0][..4]);
    }
}

#[test]
fn many_buses_like_multi_out_instruments_are_activated() {
    // Multi-out instruments declare dozens of buses (SSD Sampler 5: 32); only the main one is
    // active, but the plugin must still load, get buffers for every bus and play (#1247).
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Wide 32 buses")).unwrap();
    p.prepare(44_100.0, 64, 2);
    assert_eq!(p.latency(), 3, "32-bus plugin activated");
    let mut io = vec![vec![0.5f32; 64]; 2];
    p.process(&mut io, 64);
    assert!(io.iter().flatten().all(|&x| x == 1.0), "32-bus layout delivered as advertised: {:?}", &io[0][..4]);
}

#[test]
fn editor_view_is_probed_and_edits_come_back_as_plain_values() {
    let id = id_of("Fixture Gain");
    let mut p = soundcraft_vst3_host::instantiate_plugin(&id).unwrap();
    // Editor windows are hosted on macOS, Windows and X11 (Linux, BSDs); elsewhere the probe reports "unsupported".
    if cfg!(any(target_os = "macos", windows, unix)) {
        assert_eq!(p.editor_size(), Ok((320, 240)));
    } else {
        assert!(p.editor_size().is_err());
    }
    let mut ed = soundcraft_dsp::Plugin::editor(&mut p).expect("editor handle");
    // The fixture "edits" Gain to 0.9 (normalized) when it gets the component handler.
    assert_eq!(ed.idle(), vec![("7".to_string(), 1.8)]);
    assert_eq!(ed.gestures(), vec![soundcraft_dsp::ParamGesture { id: "7".into(), value: 1.8, before: None, held: false }]);
    assert!(ed.idle().is_empty());
    if cfg!(any(target_os = "macos", windows, unix)) {
        assert!(ed.open().unwrap_err().contains("main thread"), "test threads are not the main thread");
        assert!(p.editor_resize(640, 480).unwrap_err().contains("main thread"), "no view is created off the main thread");
    } else {
        assert!(ed.open().is_err(), "unsupported elsewhere");
    }
    assert!(!ed.is_open());
    // The synth's controller has no view.
    let synth = soundcraft_vst3_host::instantiate_plugin(&id_of("Fixture Synth")).unwrap();
    assert!(synth.editor_size().is_err());
    assert!(synth.editor_resize(640, 480).is_err());
}

fn block_of(p: &mut soundcraft_vst3_host::Vst3Plugin, sample: f32) -> f32 {
    let mut io = vec![vec![sample; 64], vec![sample; 64]];
    soundcraft_dsp::Plugin::process(p, &mut io, 64);
    io[0][0]
}

fn block(p: &mut soundcraft_vst3_host::Vst3Plugin) -> f32 {
    block_of(p, 1.0)
}

fn fixture_gain() -> soundcraft_vst3_host::Vst3Plugin {
    let mut p = soundcraft_vst3_host::instantiate_plugin(&id_of("Fixture Gain")).unwrap();
    soundcraft_dsp::Plugin::prepare(&mut p, 44_100.0, 256, 2);
    p
}

#[test]
fn reactivate_cycles_processing_and_activation_in_order_and_keeps_params() {
    let mut p = fixture_gain();
    soundcraft_dsp::Plugin::set_param(&mut p, "7", 1.5);
    assert_eq!(block(&mut p), 1.5);
    let before = take_fixture_calls();
    assert!(before.contains(&"setProcessing(true)".to_string()), "the first block started processing: {before:?}");
    p.reactivate().unwrap();
    assert_eq!(
        take_fixture_calls(),
        ["setProcessing(false)", "setActive(false)", "setActive(true)", "setProcessing(true)"],
        "processing was on, so the four calls, in this order and nothing else"
    );
    assert_eq!(soundcraft_dsp::Plugin::param(&p, "7"), Some(1.5), "parameters survive");
    assert_eq!(block(&mut p), 1.5, "still processes afterwards");
    p.reactivate().unwrap();
}

#[test]
fn reactivate_right_after_prepare_never_stops_processing_that_never_started() {
    let mut p = fixture_gain();
    take_fixture_calls();
    p.reactivate().unwrap();
    assert_eq!(take_fixture_calls(), ["setActive(false)", "setActive(true)"], "no setProcessing before the first block");
    block(&mut p);
    assert_eq!(take_fixture_calls(), ["setProcessing(true)"], "the first block starts processing, as after prepare");
}

#[test]
fn reactivate_sends_every_parameter_again_when_the_plugin_forgot_them() {
    let mut p = fixture_gain();
    soundcraft_dsp::Plugin::set_param(&mut p, "7", 1.5);
    assert_eq!(block(&mut p), 1.5, "this block consumed the queued value");
    set_fixture_activation_mode(false, true);
    p.reactivate().unwrap();
    assert_eq!(block(&mut p), 1.5, "the saved value was queued again after the plugin reset itself");
    set_fixture_activation_mode(false, false);
}

/// The plugin's own value of a parameter it can't report (here from its saved state) survives
/// `prepare` and `reactivate`: neither sends the reported default over it. A value the session
/// sets is sent as usual.
#[test]
fn a_value_the_plugin_cannot_report_is_not_replaced_by_its_default() {
    use soundcraft_dsp::Plugin;
    let mut p = fixture_gain();
    p.set_param("7", 1.5);
    assert_eq!(block(&mut p), 1.5);
    let state = p.save_state().unwrap();
    set_fixture_gain_hidden(true);
    let mut p = fixture_gain();
    assert!(p.load_state(&state));
    assert_eq!(p.param("7"), None, "the plugin reports no gain");
    p.prepare(44_100.0, 256, 2);
    assert_eq!(block(&mut p), 1.5, "after prepare");
    p.reactivate().unwrap();
    assert_eq!(block(&mut p), 1.5, "after reactivate");
    p.set_param("7", 0.5);
    p.reactivate().unwrap();
    assert_eq!(block(&mut p), 0.5, "the session's value is sent again");
    set_fixture_gain_hidden(false);
}

/// A plugin that shows another value than it saved plays what it saved: neither `prepare` nor
/// `reactivate` sends the shown value back. One the session sets is sent, also again.
/// A MIDI controller drives the gain, and the value shown is not its default (1): that makes no difference.
#[test]
fn a_value_shown_other_than_saved_is_not_sent_back() {
    use soundcraft_dsp::Plugin;
    let mut p = fixture_gain();
    p.set_param("7", 0.25);
    block(&mut p);
    let state = p.save_state().unwrap();
    set_fixture_gain_shown_doubled(true);
    let mut p = soundcraft_vst3_host::instantiate_plugin(&id_of("Fixture Gain")).unwrap();
    assert!(p.load_state(&state));
    assert_eq!(p.param("7"), Some(0.5), "the plugin shows twice the gain");
    p.prepare(44_100.0, 256, 2);
    assert_eq!(block(&mut p), 0.25, "after prepare");
    p.reactivate().unwrap();
    assert_eq!(block(&mut p), 0.25, "after reactivate");
    assert!(p.has_params_set());
    p.set_param("7", 1.5);
    p.prepare(44_100.0, 256, 2);
    assert!(!p.has_params_set(), "it waits for a block");
    assert_eq!(block(&mut p), 1.5, "the session's value");
    assert!(p.has_params_set());
    set_fixture_gain_shown_doubled(false);
}

/// A stand-in is no knob: the plugin gets the controller message, and which of its knobs that moves only the plugin
/// knows. So after one, no knob counts as unmoved until the host sets it again.
#[test]
fn a_controller_played_through_a_stand_in_can_move_any_knob() {
    let mut p = soundcraft_vst3_host::instantiate_plugin(&id_of("Fixture CC Synth")).unwrap();
    p.prepare(48_000.0, 64, 2);
    let knob = p.info().params.iter().position(|i| i.automatable).unwrap();
    let id = p.info().params[knob].id;
    p.set_param(id, 0.5);
    assert!(!p.moved_by_midi(knob));
    // What every start and stop sends moves nothing by itself.
    p.midi(0, [0xB0, 121, 0]);
    p.midi(0, [0xB0, 64, 0]);
    assert!(!p.moved_by_midi(knob), "no controller has played");
    p.midi(0, [0xB0, 7, 20]);
    assert!(p.moved_by_midi(knob), "the synth can have moved it on CC 7");
    p.set_param(id, 0.5);
    assert!(!p.moved_by_midi(knob), "the host set it since");
}

/// Another program can set any of the plugin's knobs.
#[test]
fn a_program_change_can_move_any_knob() {
    let mut p = soundcraft_vst3_host::instantiate_plugin(&id_of("Fixture CC")).unwrap();
    p.prepare(48_000.0, 64, 2);
    let knob = p.info().params.iter().position(|i| i.id == "1").unwrap();
    p.set_param("1", 0.5);
    assert!(!p.moved_by_midi(knob));
    p.midi(0, [0xC0, 5, 0]);
    assert!(p.moved_by_midi(knob));
}

/// A value read before a state load says nothing about the loaded state: when the plugin no longer
/// reports the parameter, the old value is not sent over the loaded one.
#[test]
fn a_value_the_plugin_stops_reporting_after_a_state_load_is_not_sent_again() {
    use soundcraft_dsp::Plugin;
    let mut p = fixture_gain();
    p.set_param("7", 1.5);
    block(&mut p);
    let state = p.save_state().unwrap();
    let mut p = fixture_gain();
    p.set_param("7", 0.5);
    assert_eq!(block(&mut p), 0.5);
    set_fixture_gain_hidden(true);
    assert!(p.load_state(&state));
    assert_eq!(p.param("7"), None, "the plugin reports no gain");
    p.reactivate().unwrap();
    assert_eq!(block(&mut p), 1.5, "the loaded value");
    set_fixture_gain_hidden(false);
}

/// An edit in the plugin's own window (`performEdit`) reaches the processor, and so a saved state,
/// without the session: that doesn't hold every parameter of an instrument.
#[test]
fn an_edit_in_the_plugins_window_reaches_the_processor() {
    use soundcraft_dsp::Plugin;
    let mut p = fixture_gain();
    let mut state = p.state_reader().unwrap();
    assert_eq!(block(&mut p), 0.5, "before the window's edits are read");
    // The fixture's controller reports an edit of its gain to 1.8 when it is set up.
    let mut editor = p.editor().unwrap();
    assert_eq!(editor.idle(), [("7".to_string(), 1.8)]);
    assert_eq!(block(&mut p), 0.5, "until the host passes it on");
    editor.pass_on("7", 1.8);
    assert_eq!(block(&mut p), 1.8);
    assert_eq!(p.param("7"), Some(1.8));
    let mut reopened = fixture_gain();
    assert!(reopened.load_state(&state.save_state().unwrap()));
    assert_eq!(block(&mut reopened), 1.8, "saved with the state");
}

/// What the host does after an edit in the plugin's window wins: a value it sets, or a state.
#[test]
fn an_edit_in_the_plugins_window_does_not_undo_what_the_host_does_after_it() {
    use soundcraft_dsp::Plugin;
    let mut p = fixture_gain();
    p.set_param("7", 1.5);
    block(&mut p);
    let state = p.save_state().unwrap();
    for load in [false, true] {
        let mut p = fixture_gain();
        let mut editor = p.editor().unwrap();
        assert_eq!(editor.idle().len(), 1);
        editor.pass_on("7", 1.8);
        if load {
            assert!(p.load_state(&state));
        } else {
            p.set_param("7", 1.5);
        }
        assert_eq!(block(&mut p), 1.5, "loading a state: {load}");
    }
}

/// The resend after a reactivation is the host value written before a controller point that came
/// in meanwhile, so at their shared sample the controller point still wins.
#[test]
fn a_resent_host_value_does_not_beat_a_later_controller_point() {
    use soundcraft_dsp::Plugin;
    let mut p = fixture_gain();
    assert!(Plugin::set_param(&mut p, "7", 2.0));
    Plugin::midi(&mut p, 0, [0xB0, 5, 32]);
    p.reactivate().unwrap();
    let mut io = vec![vec![1.0f32; 64]; 2];
    Plugin::process(&mut p, &mut io, 64);
    let cc = 2.0 * 32.0 / 127.0;
    assert!((io[0][0] - cc).abs() < 1e-6, "the resent value replaced the later controller point: {}", io[0][0]);
    assert!((io[0][63] - cc).abs() < 1e-6, "the older host value came back: {}", io[0][63]);
}

#[test]
fn reactivate_after_a_failed_activation_is_refused_without_calling_the_plugin() {
    let mut p = fixture_gain();
    block(&mut p);
    take_fixture_calls();
    set_fixture_activation_mode(true, false);
    assert!(p.reactivate().is_err(), "the plugin refused setActive(true)");
    assert_eq!(take_fixture_calls(), ["setProcessing(false)", "setActive(false)", "setActive(true)"]);
    assert!(p.reactivate().is_err(), "an inactive plugin is not reactivated");
    assert!(take_fixture_calls().is_empty(), "the retry did not send setProcessing(false) or anything else");
    // Preparing again starts it afresh, and reactivation works again.
    soundcraft_dsp::Plugin::prepare(&mut p, 44_100.0, 256, 2);
    p.reactivate().unwrap();
}

#[test]
fn reactivate_flushes_internal_state_while_state_survives_without_it() {
    let mut p = fixture_gain();
    set_fixture_echo_memory(true);
    // Feed a 1.0 block so the fixture's internal memory holds 1.0.
    block(&mut p);
    assert_eq!(block_of(&mut p, 0.0), 1.0, "without reactivate, prior state leaks into silence");
    // Prime the memory again, then reactivate and verify silence comes back clean.
    block(&mut p);
    p.reactivate().unwrap();
    assert_eq!(block_of(&mut p, 0.0), 0.0, "reactivate clears the fixture's internal state");
    set_fixture_echo_memory(false);
}

fn gain_with_automation() -> (soundcraft_vst3_host::Vst3Plugin, usize, soundcraft_dsp::AutomationBases) {
    let mut p = fixture_gain();
    let index = p.info().params.iter().position(|x| x.id == "7").unwrap();
    let bases = soundcraft_dsp::AutomationBases::new(p.info().params.len());
    *p.automation_bases().unwrap() = bases.clone();
    assert_eq!(block(&mut p), 0.5);
    p.publish_automation_base(index, Some(0.5));
    assert!(p.set_param("7", 1.5));
    assert_eq!(block(&mut p), 1.5);
    (p, index, bases)
}

/// A state read can fall between queueing the return to the plugin's own value and rendering it.
#[test]
fn a_vst3_release_stays_published_until_the_component_has_it() {
    let (mut p, index, bases) = gain_with_automation();
    let mut reader = p.state_reader().unwrap();
    assert!(p.set_param("7", 0.5));
    p.publish_automation_base(index, None);

    let mut copy = fixture_gain();
    assert!(copy.load_state(&reader.save_state().unwrap()));
    assert_eq!(block(&mut copy), 1.5, "the component still saves the driven value");
    assert_eq!(bases.get(index), Some(0.5));
    assert_eq!(block(&mut p), 0.5);
    assert_eq!(bases.get(index), None);
    assert!(p.set_param("7", 0.75));
    assert_eq!(block(&mut p), 0.75);
    assert!(copy.load_state(&reader.save_state().unwrap()));
    assert_eq!(block(&mut copy), 0.75);
}

#[test]
fn a_vst3_restore_refused_by_the_processor_waits_for_that_parameter_again() {
    let (mut p, index, bases) = gain_with_automation();
    // This fixture rate rejects the first process call, leaving the component active.
    p.prepare(123_456.0, 256, 2);
    assert!(p.is_ready());
    assert!(p.set_param("7", 0.5));
    p.publish_automation_base(index, None);
    block(&mut p);
    assert!(!p.restored_params_applied());
    assert_eq!(block(&mut p), 1.5);
    assert!(!p.restored_params_applied());
    assert!(p.set_param("3", 1.0), "an unrelated edit");
    assert_eq!(block(&mut p), 1.5);
    assert_eq!(bases.get(index), Some(0.5));
    assert!(p.set_param("7", 0.5));
    assert_eq!(block(&mut p), 0.5);
    assert!(p.restored_params_applied());
    assert_eq!(bases.get(index), None);
}

#[test]
fn a_vst3_hold_can_start_again_before_its_previous_release_plays() {
    let (mut p, index, bases) = gain_with_automation();
    assert!(p.set_param("7", 0.5));
    p.publish_automation_base(index, None);
    p.publish_automation_base(index, Some(0.5));
    assert!(p.set_param("7", 1.25));
    assert_eq!(block(&mut p), 1.25);
    assert_eq!(bases.get(index), Some(0.5));
}

#[test]
fn a_vst3_release_can_finish_with_an_editor_flush_or_a_state_load() {
    for load in [false, true] {
        let (mut p, index, bases) = gain_with_automation();
        assert!(p.set_param("7", 0.5));
        p.publish_automation_base(index, None);
        assert_eq!(bases.get(index), Some(0.5));
        if load {
            let mut other = fixture_gain();
            assert!(other.set_param("7", 1.8));
            assert_eq!(block(&mut other), 1.8);
            assert!(p.load_state(&other.state_reader().unwrap().save_state().unwrap()));
        } else {
            let mut editor = p.editor().unwrap();
            editor.pass_on("7", 1.8);
            p.flush_edits();
        }
        assert_eq!(bases.get(index), None);
        assert_eq!(block(&mut p), 1.8);
    }
}

/// A SysEx message plays at its place, after a note-off and before a note given at the same sample, and one that waits is
/// gone after a reset.
#[test]
fn a_sysex_message_reaches_the_plugin_in_order() {
    let mut p = soundcraft_vst3_host::create(&id_of("Fixture Synth")).unwrap();
    p.prepare(48_000.0, 64, 2);
    let mut io = vec![vec![0.0f32; 64]; 2];
    let half: [&[u8]; 2] = [&[0xF0], &[0x7D, 64, 0xF7]];
    let long = vec![1; 40_000];
    // The long messages do not fit at once, but each block makes room again.
    for _ in 0..3 {
        p.sysex(0, &mut [&[0xF0][..], &long, &[0xF7]].into_iter());
        p.sysex(5, &mut half.into_iter());
        p.sysex(20, &mut [&[0xF0, 0x7D, 0, 0xF7][..]].into_iter());
        p.sysex(40, &mut half.into_iter());
        p.note_on(40, 60, 127);
        p.note_off(50, 60);
        p.sysex(50, &mut half.into_iter());
        p.process(&mut io, 64);
        let level = |at: usize| io[0][at];
        assert!((level(5) - 64.0 / 127.0).abs() < 1e-6 && level(20) == 0.0 && level(40) == 1.0, "{:?}", io[0]);
        assert!((level(50) - 64.0 / 127.0).abs() < 1e-6, "{:?}", io[0]);
    }
    p.sysex(0, &mut [&[0xF0, 0x7D, 0, 0xF7][..]].into_iter());
    p.reset();
    p.process(&mut io, 64);
    assert!((io[0][63] - 64.0 / 127.0).abs() < 1e-6, "a message from before the reset arrived");
}

/// A SysEx message can set any of the plugin's knobs: it may hold a whole patch.
#[test]
fn a_sysex_message_can_move_any_knob() {
    let mut p = soundcraft_vst3_host::instantiate_plugin(&id_of("Fixture CC Synth")).unwrap();
    p.prepare(48_000.0, 64, 2);
    let knob = p.info().params.iter().position(|i| i.automatable).unwrap();
    p.sysex(0, &mut [&[0xF0, 0x7D, 64, 0xF7][..]].into_iter());
    assert!(p.moved_by_midi(knob));
    p.set_param(p.info().params[knob].id, 0.5);
    assert!(!p.moved_by_midi(knob), "the host set it since");
}
