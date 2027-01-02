//! End to end: build the test CLAP plugin in `tests/fixture` (a cdylib outside the workspace),
//! install it as a `.clap` in a temp folder, then scan → instantiate → process → params → notes.

use soundcraft_dsp::{Category, ParamAdmission, Unit};

use crate::common::{FIXTURE_PLUGINS, fixture_dir};

const GAIN: &str = "clap:org.soundcraft.test.gain";
const SYNTH: &str = "clap:org.soundcraft.test.synth";

#[test]
fn scan_lists_both_fixture_plugins() {
    let dir = fixture_dir();
    let found = soundcraft_clap_host::scan_paths(&[dir.to_path_buf()]);
    assert_eq!(found.len(), FIXTURE_PLUGINS);
    let g = found.iter().find(|d| d.id == GAIN).unwrap();
    assert_eq!(g.name, "Fixture Gain");
    assert_eq!(g.vendor, "SoundCraft tests");
    assert_eq!(g.features, vec!["audio-effect", "stereo"]);
    assert_eq!(g.category, Category::Other);
    assert!(!g.is_instrument);
    let s = found.iter().find(|d| d.id == SYNTH).unwrap();
    assert_eq!(s.category, Category::Instrument);
    assert!(s.is_instrument);
    let global = soundcraft_clap_host::scan();
    assert!(global.iter().any(|d| d.id == GAIN) && global.iter().any(|d| d.id == SYNTH));
    if std::env::var_os("CLAP_PATH").is_none() {
        assert!(global.iter().all(|d| d.path.starts_with(dir)), "the harness scan reads no system folder: {global:?}");
    }
}

#[test]
fn info_exposes_visible_params_with_names() {
    fixture_dir();
    let info = soundcraft_clap_host::plugin_info(GAIN).unwrap();
    assert_eq!(info.id, GAIN);
    assert_eq!(info.short_name, "Fixture ");
    let ids: Vec<&str> = info.params.iter().map(|p| p.id).collect();
    assert_eq!(ids, vec!["7", "3"], "hidden param 9 is skipped");
    let gain = info.param("7").unwrap();
    assert_eq!((gain.name, gain.min, gain.max, gain.default), ("Gain", 0.0, 2.0, 1.0));
    assert!(gain.automatable);
    let mode = info.param("3").unwrap();
    assert_eq!(mode.unit, Unit::Choice);
    assert!(!mode.automatable, "IS_STEPPED|IS_ENUM do not imply IS_AUTOMATABLE");
    // Choice labels come from `value_to_text`, which is [main-thread]. Test threads are not the
    // main thread on any platform, so the labels fall back to numbers here; the real labels are
    // checked in `editor_main_thread`.
    assert_eq!(mode.choices, &["0", "1", "2"], "test threads are not the main thread");
    // Cached: the same leaked info every time.
    assert!(std::ptr::eq(info, soundcraft_clap_host::plugin_info(GAIN).unwrap()));
}

#[test]
fn only_a_mono_in_stereo_out_plugin_makes_stereo_from_mono() {
    fixture_dir();
    assert!(soundcraft_clap_host::mono_to_stereo("clap:org.soundcraft.test.mono_in"));
    assert!(!soundcraft_clap_host::mono_to_stereo(GAIN), "stereo in and out");
    assert!(!soundcraft_clap_host::mono_to_stereo(SYNTH), "no input");
}

#[test]
fn parameter_text_is_refused_off_the_main_thread() {
    fixture_dir();
    let mut p = soundcraft_clap_host::create(GAIN).unwrap();
    // The standard harness never runs tests on the main thread, on any platform. The real round
    // trip is in `editor_main_thread`.
    assert_eq!(p.value_text("3", 1.0), None, "test threads are not the main thread");
    assert_eq!(p.value_from_text("3", "b"), None, "test threads are not the main thread");
}

#[test]
fn gain_processes_audio_and_follows_params() {
    fixture_dir();
    let mut p = soundcraft_clap_host::create(GAIN).unwrap();
    p.prepare(44_100.0, 256, 2);
    assert_eq!(p.latency(), 3);
    assert_eq!(p.param("7"), Some(1.0));
    let mut io = vec![vec![0.5f32; 256], vec![-0.25f32; 256]];
    p.process(&mut io, 256);
    assert!(io[0].iter().all(|&x| (x - 0.5).abs() < 1e-6));
    assert_eq!(p.admit_param("not-a-param", 1.0), ParamAdmission::Rejected);
    assert_eq!(p.admit_param("7", 2.0), ParamAdmission::Accepted);
    assert!(!p.set_param("9", 1.0), "hidden params are not exposed");
    assert!(!p.set_param("Gain", 1.0), "ids are CLAP numbers");
    assert!(p.set_param("7", 5.0), "clamped");
    assert_eq!(p.param("7"), Some(2.0));
    // A block larger than max_block is chunked.
    let mut io = vec![vec![0.5f32; 700], vec![-0.25f32; 700]];
    p.process(&mut io, 700);
    assert!(io[0].iter().all(|&x| (x - 1.0).abs() < 1e-6));
    assert!(io[1].iter().all(|&x| (x + 0.5).abs() < 1e-6));
    // Mono strip: input duplicated into the stereo port, stereo output averaged back.
    p.prepare(48_000.0, 128, 1);
    let mut mono = vec![vec![0.25f32; 128]];
    p.process(&mut mono, 128);
    assert!(mono[0].iter().all(|&x| (x - 0.5).abs() < 1e-6));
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

/// A value counts as the plugin's once a block took it there, not while it waits for one, also when
/// playback starts elsewhere meanwhile.
#[test]
fn a_value_is_set_once_a_block_took_it_to_the_plugin() {
    fixture_dir();
    let mut p = soundcraft_clap_host::create(GAIN).unwrap();
    assert!(p.has_params_set(), "none was given");
    p.prepare(44_100.0, 256, 2);
    let mut io = vec![vec![0.5f32; 64], vec![0.5f32; 64]];
    p.set_param("7", 2.0);
    p.reset();
    assert!(!p.has_params_set());
    p.process(&mut io, 64);
    assert!(p.has_params_set() && io[0][63] == 1.0, "{}", io[0][63]);
}

#[test]
fn a_new_latency_counts_after_the_restart_the_plugin_asks_for() {
    fixture_dir();
    let mut p = soundcraft_clap_host::create(GAIN).unwrap();
    p.prepare(48_000.0, 64, 2);
    assert_eq!(p.latency(), 3);
    assert!(p.set_param("3", 2.0), "mode C takes 16 samples");
    let mut io = vec![vec![0.5f32; 64]; 2];
    p.process(&mut io, 64);
    assert_eq!(p.latency(), 3, "so far the plugin only asked for on_main_thread");
    // One idle runs both callbacks the plugin asks for (the second one asks for the restart).
    p.idle();
    assert_eq!((p.latency(), p.restarts()), (16, 1), "restarted with its new latency");
    assert_eq!(p.param("3"), Some(2.0));
    let mut io = vec![vec![0.5f32; 64]; 2];
    p.process(&mut io, 64);
    assert!(io[0].iter().all(|&x| (x - 0.5).abs() < 1e-6), "still processing after the restart: {:?}", &io[0][..4]);
    p.idle();
    assert_eq!(p.latency(), 16);
}

#[test]
fn synth_plays_notes_at_their_offsets() {
    fixture_dir();
    let info = soundcraft_clap_host::plugin_info(SYNTH).unwrap();
    assert!(info.is_instrument);
    let mut p = soundcraft_clap_host::create(SYNTH).unwrap();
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
    p.midi(20, [0xB0, 7, 64]);
    p.process(&mut io, 64);
    assert!(io[0][19].abs() < 1e-6 && (io[0][20] - 64.0 / 127.0).abs() < 1e-6, "controllers arrive as MIDI at their offset");
}

/// The plugin gets controllers and program changes itself, and either can move its volume. What
/// every start and stop sends moves nothing by itself.
#[test]
fn a_controller_or_program_change_can_move_any_parameter() {
    fixture_dir();
    let mut p = soundcraft_clap_host::create(SYNTH).unwrap();
    p.prepare(48_000.0, 64, 2);
    let volume = p.info().params.iter().position(|i| i.id == "12").unwrap();
    p.midi(0, [0xB0, 121, 0]);
    p.midi(0, [0xB0, 64, 0]);
    assert!(!p.moved_by_midi(volume));
    for msg in [[0xB0, 7, 64], [0xC0, 5, 0]] {
        p.midi(0, msg);
        assert!(p.moved_by_midi(volume), "{msg:?}");
        assert!(p.set_param("12", 1.0));
        assert!(!p.moved_by_midi(volume), "the host set it since");
    }
}

/// Renders one 64-frame stereo block of `p` and returns its left channel.
fn render_block(p: &mut dyn soundcraft_dsp::Plugin) -> Vec<f32> {
    let mut io = vec![vec![0.0f32; 64], vec![0.0f32; 64]];
    p.process(&mut io, 64);
    io.swap_remove(0)
}

/// Stop, Play and Locate run `all_notes_off` then `reset`: the releases reach a synth whose own
/// reset leaves its voices sounding, and a later block is silent (#1464).
#[test]
fn reset_delivers_the_releases_of_held_notes() {
    fixture_dir();
    let mut p = soundcraft_clap_host::create(SYNTH).unwrap();
    p.prepare(48_000.0, 64, 2);
    let silent = |b: &[f32]| b.iter().all(|x| x.abs() < 1e-6);

    // As the mix engine does on Stop: release the held note, then reset.
    p.note_on(0, 60, 127);
    assert!(render_block(p.as_mut()).iter().all(|&x| (x - 1.0).abs() < 1e-6), "the note sounds");
    p.all_notes_off();
    p.reset();
    assert!(silent(&render_block(p.as_mut())), "all_notes_off's release was dropped by reset");

    // A reset alone releases what is still held.
    p.note_on(0, 61, 127);
    render_block(p.as_mut());
    p.reset();
    assert!(silent(&render_block(p.as_mut())), "reset did not release the held note");

    // A release queued for a block that never ran is still delivered.
    p.note_on(0, 62, 127);
    render_block(p.as_mut());
    p.note_off(30, 62);
    p.reset();
    assert!(silent(&render_block(p.as_mut())), "the pending release was dropped by reset");

    // A note-on queued for the position being left is dropped, not played after the reset.
    p.note_on(10, 63, 127);
    p.reset();
    assert!(silent(&render_block(p.as_mut())), "a note-on from before the reset sounded");
}

/// A plugin that couldn't be activated comes back with what was played since then, not with what it missed.
#[test]
fn a_synth_that_was_off_plays_only_the_notes_after_it_is_back() {
    const REFUSED: f32 = 1_000_000.0;
    fixture_dir();
    let mut p = soundcraft_clap_host::create(SYNTH).unwrap();
    p.prepare(REFUSED, 64, 2);
    // No block runs between this note and the plugin coming back.
    p.note_on(0, 60, 127);
    p.prepare(48_000.0, 64, 2);
    assert!(render_block(p.as_mut()).iter().all(|x| x.abs() < 1e-6), "a note played while the plugin was off sounded");

    p.prepare(REFUSED, 64, 2);
    p.note_off(50, 60);
    render_block(p.as_mut());
    p.prepare(48_000.0, 64, 2);
    p.note_on(10, 61, 127);
    let block = render_block(p.as_mut());
    assert!(block[..10].iter().all(|x| x.abs() < 1e-6));
    assert!(block[10..].iter().all(|x| (x - 1.0).abs() < 1e-6), "an old release cut the new note short: {block:?}");
}

#[test]
fn every_output_can_be_read_on_its_own() {
    fixture_dir();
    let mut p = soundcraft_clap_host::create("clap:org.soundcraft.test.wide16").unwrap();
    p.prepare(48_000.0, 64, 2);
    let names: Vec<String> = p.output_buses().iter().map(|b| b.name.clone()).collect();
    assert_eq!(names.first().map(String::as_str), Some("wide 1"), "the main output comes first");
    assert_eq!(names.get(4).map(String::as_str), Some("wide 5"));

    let level = |p: &dyn soundcraft_dsp::Plugin, bus: usize| {
        let mut dst = vec![vec![9.0f32; 64]; 2];
        p.tap_output(bus, &mut dst, 64);
        assert!(dst.iter().flatten().all(|x| *x == dst[0][0]), "uneven output {bus}: {dst:?}");
        dst[0][0]
    };
    let mut io = vec![vec![0.0f32; 64]; 2];
    p.process(&mut io, 64);
    let main = level(p.as_ref(), 0);
    assert!(main > 0.0 && io[0][0] == main);
    assert!(level(p.as_ref(), 4) > level(p.as_ref(), 1), "each output has its own sound");
    assert_eq!(level(p.as_ref(), names.len()), 9.0, "there is no such output");

    // A block the plugin didn't play leaves nothing of the one before it in the outputs.
    io[0].fill(2000.0);
    p.process(&mut io, 64);
    assert_eq!(level(p.as_ref(), 4), 0.0, "the last block sounded again");
}

#[test]
fn out_of_order_clap_notes_release_the_sounding_channel_and_key() {
    fixture_dir();
    for arrival in [[200, 25, 75], [25, 75, 200]] {
        let mut p = soundcraft_clap_host::create(SYNTH).unwrap();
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
        assert_eq!(io[0][25], 1.0);
        assert_eq!(io[0][75], 0.0);
        assert_eq!(io[0][200], 1.0);
        p.note_off_channel(0, 0, 60);
        p.note_off_channel(0, 9, 61);
        assert!(render_block(p.as_mut()).iter().all(|&sample| sample == 1.0));
        p.all_notes_off();
        assert!(render_block(p.as_mut()).iter().all(|&sample| sample == 0.0), "arrival {arrival:?}");
    }
}

#[test]
fn all_notes_off_recovers_a_note_started_before_a_clap_process_error() {
    fixture_dir();
    let mut p = soundcraft_clap_host::create(SYNTH).unwrap();
    p.prepare(48_000.0, 64, 2);
    p.note_on_channel(0, 9, 60, 127);
    p.midi(1, [0xB0, 119, 1]);
    p.note_off_channel(2, 9, 60);
    render_block(p.as_mut());
    assert!(render_block(p.as_mut()).iter().all(|&sample| sample == 1.0), "fixture aborted before the release");
    p.all_notes_off();
    assert!(render_block(p.as_mut()).iter().all(|&sample| sample == 0.0));
}

#[test]
fn all_notes_off_retries_a_release_unconfirmed_after_a_clap_process_error() {
    fixture_dir();
    let mut p = soundcraft_clap_host::create(SYNTH).unwrap();
    p.prepare(48_000.0, 64, 2);
    p.note_on_channel(0, 9, 60, 127);
    assert!(render_block(p.as_mut()).iter().all(|&sample| sample == 1.0));
    p.midi(0, [0xB0, 119, 1]);
    p.note_off_channel(1, 9, 60);
    render_block(p.as_mut());
    p.all_notes_off();
    assert!(render_block(p.as_mut()).iter().all(|&sample| sample == 0.0));
}

#[test]
fn layouts_beyond_the_host_limits_are_rejected_not_truncated() {
    fixture_dir();
    // Control: 16 ports of 64 channels, the most a port may have, activates and gets its full layout.
    let mut p = soundcraft_clap_host::create("clap:org.soundcraft.test.wide16").unwrap();
    p.prepare(44_100.0, 64, 2);
    assert_eq!(p.latency(), 3);
    let mut io = vec![vec![0.5f32; 64]; 2];
    p.process(&mut io, 64);
    assert!(io.iter().flatten().all(|&x| x == 1.0), "16x64 layout delivered as advertised: {:?}", &io[0][..4]);
    // 65 ports, or a 65-channel port: never activated, never processed with a cut-down layout.
    for id in ["clap:org.soundcraft.test.wide65ports", "clap:org.soundcraft.test.wide65ch"] {
        let mut p = soundcraft_clap_host::create(id).unwrap();
        p.prepare(44_100.0, 64, 2);
        assert_eq!(p.latency(), 0, "{id}: not activated");
        let mut io = vec![vec![0.5f32; 64]; 2];
        p.process(&mut io, 64);
        assert!(io.iter().flatten().all(|&x| x == 0.5), "{id}: the plugin never ran: {:?}", &io[0][..4]);
    }
}

/// Big mixers and samplers have dozens of ports. Only the main one is heard, but the plugin must load and play.
#[test]
fn a_plugin_with_dozens_of_ports_plays() {
    fixture_dir();
    let mut p = soundcraft_clap_host::create("clap:org.soundcraft.test.wide49ports").unwrap();
    p.prepare(44_100.0, 64, 2);
    let mut io = vec![vec![0.5f32; 64]; 2];
    p.process(&mut io, 64);
    assert!(io.iter().flatten().all(|&x| x == 1.0), "it ran, with a buffer for every port: {:?}", &io[0][..4]);
}

#[test]
fn offline_renders_set_the_render_mode() {
    fixture_dir();
    for (offline, want) in [(false, 1.0), (true, 2.0)] {
        let mut p = soundcraft_clap_host::create("clap:org.soundcraft.test.wide16").unwrap();
        p.set_offline(offline);
        p.prepare(44_100.0, 64, 2);
        let mut io = vec![vec![0.5f32; 64]; 2];
        p.process(&mut io, 64);
        assert!(io.iter().flatten().all(|&x| x == want), "offline {offline}: {:?}", &io[0][..4]);
    }
}

#[test]
fn many_instances_create_and_drop_cleanly() {
    fixture_dir();
    for _ in 0..50 {
        let mut a = soundcraft_clap_host::create(GAIN).unwrap();
        let b = soundcraft_clap_host::create(SYNTH).unwrap();
        let mut io = vec![vec![0.0f32; 32]; 2];
        a.process(&mut io, 32);
        drop(b);
    }
}

#[test]
fn state_saves_and_restores_into_a_new_instance() {
    fixture_dir();
    let mut p = soundcraft_clap_host::create(GAIN).unwrap();
    p.prepare(48_000.0, 64, 2);
    assert!(p.set_param("7", 1.5));
    assert!(p.set_param("3", 2.0));
    let mut io = vec![vec![0.5f32; 64]; 2];
    p.process(&mut io, 64);
    let blob = p.save_state().expect("the gain fixture has clap.state");
    assert_eq!(blob.len(), 16);
    let mut q = soundcraft_clap_host::create(GAIN).unwrap();
    q.prepare(48_000.0, 64, 2);
    assert_eq!(q.param("7"), Some(1.0));
    assert!(q.load_state(&blob));
    assert_eq!((q.param("7"), q.param("3")), (Some(1.5), Some(2.0)), "values re-read after the load");
    let mut io = vec![vec![0.5f32; 64]; 2];
    q.process(&mut io, 64);
    assert!(io[0].iter().all(|&x| (x - 0.75).abs() < 1e-6), "{:?}", &io[0][..4]);
    // Hostile blobs are refused and leave the plugin as it was.
    assert!(!q.load_state(b"short"));
    assert!(!q.load_state(&[0xff; 16]), "NaN gain rejected by the plugin");
    assert!(!q.load_state(&[0u8; 4096]));
    assert_eq!(q.param("7"), Some(1.5));
    // A value read before a load says nothing about the loaded state.
    let mut unreadable = blob.clone();
    unreadable[8..].copy_from_slice(&0.5f64.to_le_bytes());
    assert!(q.load_state(&unreadable));
    assert_eq!((q.param("7"), q.param("3")), (Some(1.5), None), "the plugin reports no mode");
    assert!(q.set_param("3", 1.0));
    assert_eq!(q.param("3"), Some(1.0), "a value the session sets is known again");
    // Plugins without clap.state.
    let mut s = soundcraft_clap_host::create(SYNTH).unwrap();
    assert!(s.save_state().is_none());
    assert!(s.state_reader().is_none());
    assert!(!s.load_state(&blob));
    assert!(s.editor().is_some_and(|e| !e.has_window()), "the synth has no GUI");
    assert!(s.open_editor().is_err());
}

#[test]
fn state_reader_reads_while_another_thread_processes() {
    fixture_dir();
    let mut p = soundcraft_clap_host::create(GAIN).unwrap();
    p.prepare(48_000.0, 64, 2);
    assert!(p.set_param("7", 1.5));
    p.process(&mut vec![vec![0.5f32; 64]; 2], 64);
    let mut reader = p.state_reader().expect("the gain fixture has clap.state");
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
fn editors_refuse_to_open_off_the_main_thread() {
    fixture_dir();
    // Test threads are never the process main thread, on any platform (#901).
    let mut p = soundcraft_clap_host::create(GAIN).unwrap();
    let mut ed = p.editor().expect("the gain fixture has clap.gui");
    assert!(ed.open().unwrap_err().contains("main thread"));
    assert!(p.open_editor().is_err());
    assert!(!ed.is_open());
    ed.close();
    p.close_editor();
}

#[test]
fn setting_the_user_folders_keeps_folders_added_otherwise() {
    let dir = fixture_dir();
    soundcraft_clap_host::scan();
    let user = PrivateDir::new("sc-clap-user-dirs");
    let user = user.0.clone();
    // The user's folders change (the engine sets them on every read of its marks), with a scan already done.
    soundcraft_clap_host::set_search_dirs(vec![user.clone()]);
    soundcraft_clap_host::set_search_dirs(Vec::new());
    assert!(soundcraft_clap_host::search_dirs().1.iter().any(|d| d == dir), "the added folder is still searched");
    assert!(soundcraft_clap_host::cached().unwrap_or_default().iter().any(|d| d.id == GAIN), "and its plugins still listed");
}

/// The plugins an added folder holds stay listed when another file is read again, even when that read fails.
#[test]
fn reading_another_file_again_keeps_the_added_folders_plugins() {
    fixture_dir();
    let junk = PrivateDir::new("sc-clap-junk");
    let broken = junk.0.join("Broken.clap");
    std::fs::write(&broken, b"not a plugin").unwrap();
    assert!(soundcraft_clap_host::rescan_file(&broken).is_err());
    assert!(soundcraft_clap_host::cached().unwrap_or_default().iter().any(|d| d.id == GAIN), "the fixture is still listed");
}

/// A folder only this test can write, made fresh (never one that was already there, which someone else could have
/// filled with plugins) next to the test binary, and removed however the test ends.
struct PrivateDir(std::path::PathBuf);

impl PrivateDir {
    fn new(prefix: &str) -> Self {
        let exe = std::env::current_exe().expect("test binary path");
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| t.as_nanos());
        let d = exe.parent().expect("test binary folder").join(format!("{prefix}-{}-{nanos}", std::process::id()));
        #[cfg(unix)]
        let made = std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700).create(&d);
        #[cfg(not(unix))]
        let made = std::fs::DirBuilder::new().create(&d);
        made.unwrap_or_else(|e| panic!("cannot make the fresh folder {}: {e}", d.display()));
        PrivateDir(d)
    }
}

impl Drop for PrivateDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

mod invalid_id {
    use std::cell::RefCell;

    use super::fixture_dir;

    const INVALID: &str = "clap:org.soundcraft.test.invalid_id";
    /// A gain-like fixture with valid ids that no other test in this binary asks for, so its parameters
    /// are first read inside `warnings_of` rather than served from the cache.
    const VALID: &str = "clap:org.soundcraft.test.reporter";

    thread_local! {
        static WARNINGS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    struct Capture;

    impl log::Log for Capture {
        fn enabled(&self, m: &log::Metadata) -> bool {
            m.level() <= log::Level::Warn
        }
        fn log(&self, r: &log::Record) {
            if self.enabled(r.metadata()) {
                WARNINGS.with(|w| w.borrow_mut().push(r.args().to_string()));
            }
        }
        fn flush(&self) {}
    }

    fn warnings_of<T>(f: impl FnOnce() -> T) -> (T, Vec<String>) {
        static CAPTURE: Capture = Capture;
        let _ = log::set_logger(&CAPTURE);
        log::set_max_level(log::LevelFilter::Warn);
        WARNINGS.with(|w| w.borrow_mut().clear());
        let out = f();
        (out, WARNINGS.with(|w| w.borrow_mut().drain(..).collect()))
    }

    #[test]
    fn a_plugin_reporting_the_invalid_id_is_warned_about_and_keeps_the_parameter() {
        fixture_dir();
        let (info, warned) = warnings_of(|| soundcraft_clap_host::plugin_info(INVALID).unwrap());
        assert!(warned.len() == 1 && warned[0].contains("CLAP_INVALID_ID") && warned[0].contains("Gain"), "{warned:?}");
        let ids: Vec<&str> = info.params.iter().map(|p| p.id).collect();
        assert_eq!(ids, vec![u32::MAX.to_string().as_str(), "3"], "the parameter stays listed");
    }

    #[test]
    fn a_plugin_with_valid_ids_is_not_warned_about() {
        fixture_dir();
        let (_, warned) = warnings_of(|| soundcraft_clap_host::plugin_info(VALID).unwrap());
        assert!(warned.is_empty(), "{warned:?}");
    }
}

/// A SysEx message plays at its place, after a note-off and before a note given at the same sample, and one that waits is
/// gone after a reset.
#[test]
fn a_sysex_message_reaches_the_plugin_in_order() {
    fixture_dir();
    let mut p = soundcraft_clap_host::create(SYNTH).unwrap();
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

/// A SysEx message can set any of the plugin's parameters: it may hold a whole patch.
#[test]
fn a_sysex_message_can_move_any_parameter() {
    fixture_dir();
    let mut p = soundcraft_clap_host::create(SYNTH).unwrap();
    p.prepare(48_000.0, 64, 2);
    let volume = p.info().params.iter().position(|i| i.id == "12").unwrap();
    p.sysex(0, &mut [&[0xF0, 0x7D, 64, 0xF7][..]].into_iter());
    assert!(p.moved_by_midi(volume));
    assert!(p.set_param("12", 1.0));
    assert!(!p.moved_by_midi(volume), "the host set it since");
}
