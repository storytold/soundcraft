use super::services::Services;
use super::state::MainWindow;
use super::{
    ControlRequest, Engine, Gesture, HashMap, HashSet, METER_BARS, MeterDisplay, OutputTrouble, Player, Range, Receiver, Samples, SoundApp, TrackId,
    TransportRequest, Trouble, UiState, Value, VecDeque, aaf_import, bounce, dialogs, edit_window, extra_windows, fonts, import, json, menus,
    midi_editor, mix_window, opening, ops_windows, palette, panels, plugin_crash, preferences, recovery, sampler_window, score_editor, shortcuts,
    theme, updates_ui, video_track, video_window, windows,
};

mod audio;
pub(crate) mod commands;
mod control;
mod files;
mod input;
mod midi;
mod midi_learn;
pub(crate) mod param_touch;
pub(crate) use midi::RetroBuffer;
pub(crate) mod playback;
pub(crate) mod plugin_watch;
mod plugins;
mod wait_note;

#[cfg(test)]
pub(crate) use audio::InputDriver;
pub(crate) use audio::{InputWidth, LowLatency, PendingReopen, SignalWatch, Stall, save_left_audio_out};
pub(crate) use audio::{OutputOpen, OutputOpener};
pub(crate) use commands::shown_section_text;
pub(crate) use input::{HeldPress, mix_raw_input};
pub(crate) use midi::MidiPreview;
pub(crate) use midi::MidiTakeChanges;
pub(crate) use midi_learn::context_menu;
pub(crate) use param_touch::ParamTouches;
pub(crate) use playback::PASS;
#[cfg(test)]
pub(crate) use playback::automation_step_due;
#[cfg(test)]
pub(crate) use plugins::is_current;
pub(crate) use plugins::{HistoryMove, LinkEchoes, PluginTurn, trying_in, trying_note, unanswered_note};
#[cfg(test)]
pub(crate) use plugins::{editor_changes, editor_states_due, failed_plugin_status};

impl SoundApp {
    /// Whether fonts installed from the system are used besides the bundled ones (on by default).
    /// Set it before the first frame installs the fonts: after that a change waits for a language switch, which installs
    /// them again.
    pub fn set_system_fonts(&mut self, on: bool) {
        self.system_fonts = on;
    }

    /// Build an app around an engine and optional player, initialising UI, recording, autosave, control and
    /// synthetic-input state.
    pub fn new(engine: Engine, player: Option<Player>, services: Services) -> Self {
        #[cfg(any(unix, windows))]
        let engine = {
            let mut engine = engine;
            engine.defer_catalog = true;
            engine
        };
        let mut app = SoundApp {
            recent_seen: engine.path.clone(),
            recent_changed: false,
            recent_checked: None,
            menu_model: None,
            edit_states: None,
            recent_checking: None,
            recent_opened_since: Vec::new(),
            recent_repaint: Default::default(),
            start_hint_frame: None,
            engine,
            player: None,
            recorder: None,
            bus_recorders: Vec::new(),
            tuner: Default::default(),
            loopback: Default::default(),
            tuner_opened_input: false,
            tuner_only_input: false,
            window_hidden: false,
            record_start: 0,
            drawing_separate_mix: false,
            record_heard_lag: 0,
            take_plan_stopped: false,
            last_take_kept: false,
            punch: None,
            input_error: None,
            record_loss: None,
            output_open: None,
            output_opener: OutputOpener::default(),
            selection_cued: false,
            record_selection: None,
            midi_punch: None,
            pass_moved: false,
            pass_ended: false,
            play_end: None,
            punch_reached: false,
            recorder_failed: false,
            default_input_unchecked: false,
            default_input_tuner_checked: false,
            input_problem: None,
            auto_reopened: None,
            reopen_pending: None,
            clock_stop: None,
            input_width: InputWidth::default(),
            low_latency_said: None,
            stop_note: Vec::new(),
            stopped_take: None,
            lost_refusal: None,
            stall: None,
            lost_output: false,
            loss_said: None,
            output_wait_said: false,
            audio_problem: None,
            presses_after_panels: Vec::new(),
            before_first_frame: true,
            signal: Default::default(),
            midi_inputs: None,
            midi_learn_mode: Default::default(),
            midi_learn_target: None,
            midi_learn_escape: false,
            ui_input_time: None,
            midi_route_revision: None,
            midi_moves: Vec::new(),
            midi_moved_at: i64::MIN,
            touched_pans: Default::default(),
            midi_scan_at: 0.0,
            midi_output_ports: None,
            midi_output_scan_at: 0.0,
            midi_output_menu_open: false,
            midi_output_scanner: Default::default(),
            applied_midi_output: None,
            last_midi_sync_error: None,
            midi_take: Vec::new(),
            midi_take_sysex: Default::default(),
            midi_take_lost: 0,
            midi_preview: Default::default(),
            retro: RetroBuffer::default(),
            midi_take_inputs: Vec::new(),
            midi_take_changes: Default::default(),
            play_loop: None,
            paused_play_range: None,
            auditioning: false,
            lost_shown: 0,
            take_plan: None,
            take_inputs: Vec::new(),
            record_alignment_pending: false,
            punch_tail_deadline: None,
            pass_dropouts: 0,
            take_skipped: false,
            #[cfg(test)]
            arm_in_test: None,
            take_tail: None,
            post_roll_take: None,
            take_unread: false,
            take_notice: None,
            take_just_ended: false,
            take_unsaved: false,
            finishing: None,
            before_unshown_take: None,
            ui: UiState::default(),
            playback_engine_section: super::PlaybackEngineSection::default(),
            playback_engine_section_request: None,
            document_command_status: None,
            separate_status: None,
            status_seen: (String::new(), 0),
            copy_to_send_status: None,
            save_note: None,
            stems_note: None,
            bounce_settings_warning: None,
            audio_health_report: None,
            services,
            native_menu_bar: false,
            autosave_dir: None,
            fallback_take_dir: None,
            autosaver: None,
            unanswering: None,
            unasked: Vec::new(),
            stayed_open_for: Default::default(),
            bounce_unasked: None,
            autosaved_rev: 0,
            late_copy: crate::LateCopy::None,
            recovery_retention: crate::RecoveryRetention::Normal,
            leftovers: Vec::new(),
            plugin_crash_notices: Vec::new(),
            playback_crash: None,
            playback_noted: (false, 0, 0),
            open_after_crash_notice: Vec::new(),
            panic_rev: 0,
            autosave_failure_heard: false,
            preset_dir: None,
            last_autosave: None,
            dialogs: dialogs::Dialogs::default(),
            plugin_manager: crate::plugin_manager::PluginManager::default(),
            plugin_browser: crate::plugin_browser::PluginBrowser::default(),
            workspace: Default::default(),
            plugin_slot: crate::plugin_slot::SlotPanel::default(),
            aaf_import: aaf_import::ImportState::default(),
            updates_rt: updates_ui::Runtime::default(),
            meters: HashMap::new(),
            main_meter: MeterDisplay::default(),
            listen_meter: MeterDisplay::default(),
            listen_level_closed_by_press: false,
            solo_seen: None,
            solo_said_at: 0,
            solo_frame_mark: 0,
            solos_cleared: false,
            solo_after_open: false,
            focus_afl_pfl_path: false,
            level_press: None,
            listen_level_at: None,
            focus_listen_level: false,
            meter_snapshot: soundcraft_playback::MeterSnapshot::default(),
            gesture: None,
            zoom_drag: Default::default(),
            fader_gesture_in_mix: false,
            stopped_volume_overrides: Default::default(),
            stopped_send_overrides: Default::default(),
            carried: std::collections::HashMap::new(),
            edit_layout: edit_window::EditLayout::default(),
            midi: midi_editor::MidiEditorState::default(),
            ops: ops_windows::OpsState::default(),
            extra: extra_windows::ExtraState::default(),
            palette: palette::PaletteState::default(),
            preferences: preferences::PreferencesState::default(),
            forward: None,
            escape_for_main: false,
            text_focused_in_other_window: false,
            video_window: video_window::SeparateState::default(),
            native_plugins: Default::default(),
            pending_send_pre_fader: HashMap::new(),
            song_start_warning_doc: None,
            edit_scroll_into_view: None,
            marker_shown: None,
            mix_scroll_into_view: None,
            mix_find: mix_window::MixFind::default(),
            synthetic: Vec::new(),
            synthetic_batch: None,
            synthetic_pointer_active: false,
            synthetic_modifiers: None,
            host_modifiers: egui::Modifiers::NONE,
            cancel_synthetic_pointer: false,
            held_press: HeldPress::default(),
            injected_acks: VecDeque::new(),
            cancel_synthetic_keys: false,
            cancel_synthetic_scroll: false,
            input_before_scroll: None,
            injected_events: Vec::new(),
            injected_at: 0,
            host_keys_down: None,
            pointer_down: false,
            edit_volume_press: false,
            wants_keyboard: false,
            sample_drop_targets: Vec::new(),
            file_drops: Default::default(),
            impulse_drop_targets: Vec::new(),
            sample_drop_fronts: Vec::new(),
            impulse_drop_fronts: Vec::new(),
            pending_drops: Vec::new(),
            host_drops: Vec::new(),
            sample_reads: Vec::new(),
            synthetic_grace: 0,
            control_rx: None,
            #[cfg(not(target_arch = "wasm32"))]
            agents: None,
            agent_input_roots: None,
            agent_input_hold: false,
            gesture_frame: None,
            remote_request: false,
            gesture_acks: VecDeque::new(),
            pending_shots: Vec::new(),
            doc_epoch: 0,
            plugin_header: Default::default(),
            plugin_docks: Default::default(),
            host_geometry: None,
            last_tick: None,
            clock_offset: std::time::Duration::ZERO,
            test_clock: None,
            uptime: 0.0,
            last_rendered_tick: None,
            pending_open: None,
            waiting_picks: Vec::new(),
            tries_ended: 0,
            picks_due: false,
            typing: false,
            player_due: false,
            loading_plugins: None,
            reopening: Vec::new(),
            pending_editors: Vec::new(),
            drag_origin: None,
            last_rev: 0,
            last_audition_rev: 0,
            held_auditions: Vec::new(),
            shown_plugin_windows: Vec::new(),
            last_gen_count: 0,
            last_releases: soundcraft_dsp::plugin_activity::releases(),
            fonts_ready: false,
            fonts_installed: false,
            font_language: crate::localization::Language::default(),
            system_fonts: true,
            theme_applied: None,
            look_applied: crate::look::CustomLook::default(),
            frame_os_theme: None,
            docking_context: None,
            docks: crate::docking::LiveDocks::default(),
            framework_dialogs: craft_ui::dialog::DialogHost::new(),
            framework_host: crate::framework::host(),
            sim: None,
            record_hint: None,
            record_ready_lost: None,
            note_wait: false,
            note_start: None,
            record_ready_asked: None,
            note_lead: None,
            quit_requested: false,
            take_at_quit: false,
            quit_keeps_work: false,
            bounce_close_pending: false,
            bounce_close_decided: false,
            arrange_request: false,
            write_start: 0,
            touched: HashSet::new(),
            keep_merge: false,
            key_hold: None,
            key_visit: None,
            touched_sends: Default::default(),
            touched_params: ParamTouches::default(),
            last_write_at: i64::MIN,
            write_pass: crate::WritePass::default(),
            editor_states: Vec::new(),
            unstored_plugins: Vec::new(),
            replaced_states: Default::default(),
            linked_echoes: LinkEchoes::default(),
            history_moves: Vec::new(),
            plugin_turn: None,
            instrument_panel_step: None,
            panel_corrections: std::collections::HashSet::new(),
            editor_poll_due: true,
            watched_plugins: std::collections::BTreeMap::new(),
            export_edits: Vec::new(),
            #[cfg(test)]
            editor_poll_fixture: None,
            #[cfg(test)]
            resent_params: Vec::new(),
            #[cfg(test)]
            live_generation_fixture: None,
            #[cfg(test)]
            opened_player_session: None,
            editor_instrument_params: Vec::new(),
            #[cfg(test)]
            editor_corrections: None,
            #[cfg(test)]
            given_own: Vec::new(),
            frame_ms: 0.0,
            last_frame: None,
            menu_scans: Default::default(),
            native_presets: None,
            last_meter_poll: f64::NEG_INFINITY,
            last_meter_block: f64::NEG_INFINITY,
            video: video_track::VideoPool::default(),
            bounce: None,
            #[cfg(not(target_arch = "wasm32"))]
            track_bounce: None,
            freeze: None,
            freeze_storing: false,
            freeze_unasked: None,
            stems: None,
            imports: import::Imports::default(),
            #[cfg(not(target_arch = "wasm32"))]
            clip_export: crate::clip_export::ClipExportState::default(),
            work: crate::work::Works::default(),
            opening: opening::Opening::default(),
            #[cfg(any(unix, windows))]
            media: Default::default(),
            #[cfg(test)]
            _palette_lock: theme::lock_test_palette(),
            #[cfg(test)]
            captured_states_for_test: None,
            #[cfg(test)]
            captured_generation_for_test: None,
            #[cfg(test)]
            synthetic_applied_batches: 0,
            #[cfg(test)]
            take_finished_at_speed: None,
        };
        // Loading a hosted plugin to read parameter text would stall the window: the app reads
        // text only through the running instance.
        app.engine.set_temporary_plugins(false);
        app.set_player(player);
        app.note_output();
        // The solo mode it starts in is no news: what changes it is.
        app.take_solo_mode();
        app
    }

    /// Take the saved preferences at launch (they replace the UI state, the status line included),
    /// then say again what the output opened at launch needs said ([`SoundApp::note_output`]).
    pub fn set_preferences(&mut self, prefs: UiState) {
        self.set_ui_state(prefs);
        // The saved language, as `logic` and `ui` enter it: outside them text is English.
        let _language = crate::localization::enter(self.ui.language);
        self.note_output();
    }

    /// The output opened at launch: say why it did not open, or that it runs at a larger buffer
    /// (#1963), as a later reopen does.
    fn note_output(&mut self) {
        if let Some(player) = self.player.take() {
            self.note_open_error(&player);
            self.player = Some(player);
        }
    }

    /// The open audio player.
    pub fn player(&self) -> Option<&Player> {
        self.player.as_ref()
    }

    /// The open audio player, to change its fields. Replacing it goes through
    /// [`Self::set_player`], which keeps the engine's live plugins in step.
    pub fn player_mut(&mut self) -> Option<&mut Player> {
        self.player.as_mut()
    }

    /// Get the player ready to be dropped: the engine lets go of its live plugins, it stops, and its
    /// plugin editor windows close. That must happen here, on the main thread: the instances may be
    /// dropped on another one, which can't close a window and would leave it on screen.
    ///
    /// The old player's Stop silences a note the MIDI Editor holds, and its replacement never gets
    /// that note-on: the editor treats it as cut by a Stop (its key goes dark, and is not struck
    /// again until let go). A note-on still waiting in the transport requests goes to the new
    /// player, so that note stays held.
    pub(crate) fn retire_player(&mut self) {
        self.engine.set_live_plugins(None);
        if let Some(old) = &self.player {
            old.stop();
            old.close_editors();
            let waiting = std::mem::take(&mut self.engine.transport_requests);
            crate::panels::midi_editor::audition_cancelled(self, &waiting);
            self.engine.transport_requests = waiting;
        }
    }

    /// Replace the audio player. The previous live source is cleared before the old player is
    /// dropped, and the new source is installed before the new player is stored. `None` leaves
    /// the engine with no live source. A new player starts with the auditions in force: they are not
    /// in the session it is given.
    pub fn set_player(&mut self, player: Option<Player>) {
        self.retire_player();
        self.audio_problem = None;
        self.player = None;
        // The next player's input may be another device.
        self.input_width.reset();
        if let Some(player) = player {
            audio::install_live_plugins(&mut self.engine, &player);
            player.set_auditions(self.engine.auditions());
            watch_inserts(&player, &[], &self.shown_plugin_windows);
            self.last_audition_rev = self.engine.auditions_rev();
            // The input opened first on the output's device (see `Player::with_input`) comes with it.
            let input = player.take_opened_input();
            self.player = Some(player);
            self.ready_to_read_settings();
            // The new player's MIDI output starts with no ports.
            self.applied_midi_output = None;
            if input.is_some() {
                self.adopt_input(input);
            } else {
                self.default_input_unchecked = false;
            }
        }
    }

    /// Stops a bounce, a freeze or a command running in the background, and removes what it had written: the
    /// session stays as it was. For when the app ends without SoundCraft's own Quit (macOS ends it on
    /// log out), before the plugin hosts shut down: a running render holds plugins of its own.
    pub fn stop_background_work(&mut self) {
        self.work = Default::default();
        self.bounce = None;
        self.freeze = None;
    }

    pub fn with_control(mut self, rx: Receiver<ControlRequest>) -> Self {
        self.control_rx = Some(rx);
        self
    }

    /// Lets agents into this window while they may use it ([`crate::agents::Agents::allowed`]).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn with_agents(mut self, agents: crate::agents::Agents) -> Self {
        self.agents = Some(agents);
        self
    }

    /// The agents link, for the AI Agents page of Preferences.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn agents(&self) -> Option<&crate::agents::Agents> {
        self.agents.as_ref()
    }

    /// The agents link, for `ui.agent_settings`.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn agents_mut(&mut self) -> Option<&mut crate::agents::Agents> {
        self.agents.as_mut()
    }

    /// The end of a UI pass: once an agent's input has all been applied, its folders are due for release. They stay
    /// until the next frame has run the menu bar row that input may have picked (`end_agent_input`), however many
    /// passes this frame takes.
    pub(crate) fn release_agent_input(&mut self) {
        if !crate::control::gesture_pending(self) {
            self.agent_input_hold = false;
        }
    }

    /// The start of a frame, after `menubar::take_fired` and before the frame's own input: an agent's input applied in
    /// an earlier frame is over, so what runs next is the person's again. Input not yet through a UI pass keeps its
    /// folders (`run_request` sets `agent_input_hold` with them).
    pub(crate) fn end_agent_input(&mut self) {
        if !self.agent_input_hold && !crate::control::gesture_pending(self) {
            self.agent_input_roots = None;
        }
    }

    /// Takes the saved preferences (`ui.json`) at start, and gives the engine the ones it keeps
    /// itself: the Sample Rate Conversion Quality.
    pub fn set_ui_state(&mut self, ui: UiState) {
        self.ui = ui;
        self.sync_src_quality();
    }

    /// Gives the engine the saved Sample Rate Conversion Quality (the default for an unknown one),
    /// when it differs. Called when the preference is loaded or changed, not every frame.
    pub(crate) fn sync_src_quality(&mut self) {
        let q = preferences::src_quality(&self.ui.src_quality);
        if q != self.engine.src_quality() {
            self.engine.set_src_quality(q);
        }
    }

    /// Per-frame logic: control channel, transport, document sync.
    ///
    /// eframe calls this once per layout pass and also on logic-only ticks while hidden. Consumed
    /// queues are one-shot, autosave is revision/instant based, and the monotonic clock decides
    /// timed work. Bounce and import polling run only on pass zero, including hidden logic ticks.
    /// Each host iteration starts with `raw_input_hook`; its editor-poll admission prevents an
    /// empty queue on a discarded pass from ending a still-active plugin gesture.
    pub fn logic(&mut self, ctx: &egui::Context) {
        let _language = crate::localization::enter(self.ui.language);
        let _no_wait = soundcraft_mix::TryWaiting::set(false);
        soundcraft_dsp::load_turn::begin();
        self.ui.undo_levels = self.ui.undo_levels.clamp(1, 64);
        self.engine.set_history_limit(self.ui.undo_levels);
        self.engine.set_link_record_play_faders(self.ui.link_record_play_faders);
        // Saved preferences are read as they are: a record offset out of range would place every
        // take that far off, and a punch would wait that long for it.
        self.ui.record_offset = self.ui.record_offset.clamp(-crate::RECORD_OFFSET_LIMIT, crate::RECORD_OFFSET_LIMIT);
        self.ui.input_offsets = crate::input_offsets::sanitized(&self.ui.input_offsets);
        self.follow_record_offset();
        // A saved state (a hand-edited `ui.json`) can hold more than the menu keeps: keep the newest
        // (the list is newest first) and have the host save the corrected list.
        if self.ui.recent_sessions.len() > crate::dialogs::recent::MAX_RECENT {
            self.ui.recent_sessions.truncate(crate::dialogs::recent::MAX_RECENT);
            self.recent_changed = true;
        }
        // A language switch reorders the CJK fallbacks (Han before Hangul except under Korean),
        // so the fonts are installed again for the new language.
        if self.font_language != self.ui.language {
            self.font_language = self.ui.language;
            self.fonts_installed = false;
        }
        // Fonts set now take effect next frame, so the first frame draws only after them. A later install keeps drawing:
        // the old fonts are still valid, and a pass under way is repeated with the new ones.
        if !self.fonts_installed {
            fonts::install(ctx, self.system_fonts);
            self.fonts_installed = true;
            ctx.request_repaint();
        } else if !self.fonts_ready {
            self.fonts_ready = true;
        }
        // A logic-only tick while hidden gets no fresh events: `ctx.input` still says what the last
        // completed pass saw. Do not let that stale pointer/keyboard state keep writing automation
        // or hold a transient fader gesture (loss of visibility cancels a Touch drag by design).
        // `ui` (the known UI phase) caches this pass's real state for the next `logic` call.
        // Behind a separate Mix window that can be seen, the main window still gets its UI passes: Mix is drawn in them.
        let mix_seen = |i: &egui::InputState| {
            self.ui.mix_separate && i.raw.viewports.get(&crate::mix_window::separate_viewport()).is_some_and(|mix| mix.visible() != Some(false))
        };
        let plugin_seen = |i: &egui::InputState| i.raw.viewports.iter().any(|(id, w)| self.native_plugins.has(*id) && w.visible() != Some(false));
        let hidden = ctx.input(|i| i.viewport().visible() == Some(false) && !mix_seen(i) && !plugin_seen(i));
        self.window_hidden = hidden;
        if hidden {
            self.pointer_down = false;
            self.end_key_hold();
            self.wants_keyboard = false;
            if matches!(self.gesture, Some(Gesture::Fader { .. } | Gesture::SendFader { .. } | Gesture::Pan { .. })) {
                self.gesture = None;
            }
            // Nor hold a MIDI Keyboard window note: its release would only be seen by a UI pass.
            crate::panels::windows::release_midi_keyboard(self, ctx);
        }
        // UI input time is stale on logic-only ticks and identical across passes of one frame.
        // Frame pacing and the transport simulation use a monotonic host clock instead.
        let dt = self.tick_dt();
        self.last_frame = Some(self.uptime);
        // No UI pass comes while the window is hidden: a note the MIDI Editor sounds ends here then.
        crate::midi_editor::tick_audition(self, hidden);
        crate::control::expire_gestures(self, ctx);
        // A control request may audition a note before `handle_transport` runs.
        self.sync_live_audio();
        // Before the drain: a command would end the press's undo step, and what it selects would be replaced.
        edit_window::scroll::undo_pinched_press(self, ctx);
        edit_window::scroll::drain(self, ctx);
        // A device with more or fewer outputs, or a session no command opened (a recovery).
        self.follow_solo_frame();
        crate::control::drain(self, ctx);
        #[cfg(target_os = "macos")]
        crate::os_dialog::follow_control(self, ctx);
        // After the drain, so a `ui.theme` or `ui.theme.color` request it accepted paints SoundCraft's own painting and
        // egui's widgets this frame. craft-ui took its root theme when the pass began, so its widgets follow from the
        // next frame.
        self.sync_look();
        // The OS theme `before_input` read for this frame, so craft-ui's root and this palette agree; a frame without
        // that hook (an offscreen render), or one whose hook ran in Dark or Light, reads it here, and only for Follow
        // System.
        let os = match self.frame_os_theme {
            Some((frame, os)) if frame == ctx.cumulative_frame_nr() => os,
            _ if self.ui.theme == theme::ThemeMode::System => theme::os_theme(ctx, ctx.system_theme()),
            _ => None,
        };
        let light = theme::wants_light(self.ui.theme, os);
        theme::dress_windows(ctx, self.ui.theme);
        let want = (light, theme::look_generation());
        if self.theme_applied != Some(want) || theme::is_light() != light {
            theme::apply(ctx, light);
            self.theme_applied = Some(want);
        }
        crate::menus::dynamic::follow_scans(self, ctx);
        crate::plugin_browser::follow_scan(self, ctx);
        self.follow_tries(ctx);
        self.note_recent_session();
        self.apply_editor_keys();
        self.apply_editor_edits();
        self.watch_plugin_windows();
        // A multi-pass frame runs this logic once per pass; bounce slices and background-import
        // polling are per host frame.
        if ctx.current_pass_index() == 0 {
            bounce::step(self, ctx);
            opening::step(self);
            crate::freeze::step(self, ctx);
            import::step(self, ctx);
            #[cfg(not(target_arch = "wasm32"))]
            crate::clip_export::step(self, ctx);
            crate::work::step(self, ctx);
            #[cfg(any(unix, windows))]
            crate::media_catalog::step(self, ctx);
            updates_ui::tick(self, ctx);
        }
        self.expire_midi_moves();
        let keep_merge = std::mem::take(&mut self.keep_merge);
        self.expire_key_hold(ctx);
        if !self.pointer_down {
            // The Edit window ends its own drags at the release, but it isn't drawn while the Mix window is shown: a
            // drag let go there is over, and would otherwise hold back a take waiting to be placed.
            let edit_shown = self.ui.mix_separate || self.ui.window == MainWindow::Edit;
            if self.key_hold.is_none()
                && (!edit_shown || matches!(self.gesture, Some(Gesture::Fader { .. } | Gesture::SendFader { .. } | Gesture::Pan { .. })))
            {
                self.gesture = None;
            }
            // The CleanQ editor's wheel or key gesture goes on: it stays one undo step.
            if !keep_merge && !self.wants_keyboard {
                self.end_idle_merge();
            }
        }
        self.poll_output_open();
        // A punch's tail ends on a frame of its own: the input took in all the punch needs.
        if let Some(left) = self.poll_take_tail() {
            ctx.request_repaint_after(left);
        }
        self.watch_output();
        self.watch_input();
        crate::panels::loopback::tick(self, ctx);
        self.watch_signal();
        // Stop the old playback before sending a replacement session to the audio thread.
        self.handle_transport(dt);
        self.service_midi(self.uptime);
        self.service_midi_controls(ctx);
        // A Stop just handled can have started a punch's tail: its frame is asked for now, or an
        // idle or hidden window would finish the take only at the next idle tick, up to a second on.
        if let Some(left) = self.poll_take_tail() {
            ctx.request_repaint_after(left);
        }
        self.note_playback(false);
        // A state given again unchanged moves only the generations, which the player must have too.
        let releases = soundcraft_dsp::plugin_activity::releases();
        if std::mem::take(&mut self.player_due)
            || self.engine.revision != self.last_rev
            || self.engine.state_generation_count() != self.last_gen_count
            || releases != self.last_releases
        {
            // Turned on over the control port: that answers the question after a crash during playback.
            if releases != self.last_releases && !soundcraft_dsp::plugin_activity::all_held() {
                self.playback_crash = None;
            }
            self.last_releases = releases;
            self.update_player_session();
        }
        self.note_loading_plugins(ctx);
        // After the player has the session as it is now: the plugin states a late output takes
        // over are read from the player's instances and stored by track and slot, so they must
        // be the instances of the plugins the session has there, not of ones just replaced.
        self.await_output();
        self.say_unasked_settings();
        // While hidden the pointer state is stale (see above): a held audition ends.
        self.follow_auditions(!hidden && (ctx.input(|i| i.pointer.any_down()) || self.native_plugins.pointer_down(ctx)));
        // Auditions go after the session that has their track.
        self.forward_auditions_in_frame();
        self.open_inserted();
        // Plugin windows stay above SoundCraft's, where its questions are drawn. After the session went to the
        // player, so the window of a plugin the answer removed is gone and doesn't flash up again.
        if let Some(p) = &self.player {
            p.set_editors_aside(crate::framework::question_open(self, ctx));
        }
        self.autosave_changes();
        self.write_automation();
        self.autosave();
        self.service_wait_for_note(ctx);
        self.service_midi_output(self.uptime);
        self.update_midi_preview();
        // Not while the output device's answer is outstanding: the input opens on this thread,
        // through the audio system that has not answered, and would hold the window up as the
        // output did (#2222). It opens on the first frame after the output is settled.
        let output_pending = self.player.as_ref().is_some_and(Player::output_pending);
        // Here too and not only where the window is drawn: a hidden SoundCraft draws nothing, and an agent can close it.
        if !self.ui.show_tuner {
            self.release_tuner_input();
        }
        if !output_pending && self.input_wanted_now() {
            self.ensure_input();
        }
        self.tell_plugin_trouble();
        self.say_low_latency_monitoring();
        // Autosave and the macOS menu bar only run on frames, and plugin editors are native windows egui never hears from.
        // egui 0.37 schedules the delay as given (it no longer subtracts the predicted frame time),
        // so ask for the real interval instead of adding that time back.
        // The end of a pass being finished on another thread is also only seen on a frame.
        let soon = self.finishing.is_some() || self.player.as_ref().is_some_and(Player::any_editor_open);
        // A covered window gets no other frames, and a playing plugin may change its latency.
        // An output opening off the UI thread is taken on the first frame after it is there.
        let plugins_play = self.is_playing() && self.player.as_ref().is_some_and(Player::has_hosted_plugins);
        ctx.request_repaint_after_secs(if soon || self.output_opening() {
            0.03
        } else if plugins_play {
            0.1
        } else {
            1.0
        });
        crate::control::drain_screenshots(self, ctx);
        if crate::control::screenshots_need_paint(self) {
            // An admitted capture that has not reached a UI pass needs an explicit hidden paint;
            // the screenshot command itself only paints once it has been issued.
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
            ctx.request_repaint();
        }
        if self.synthetic_batch.is_some() {
            // A batch waiting for a settled pass (or the UI pass that would apply it) needs a real
            // UI paint, not just logic ticks: a hidden window runs no layout otherwise.
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
        }
        if self.synthetic_batch.is_some() || !self.synthetic.is_empty() {
            ctx.request_repaint();
        }
    }

    /// Monotonic seconds since the previous tick, clamped to a sane frame step.
    fn tick_dt(&mut self) -> f32 {
        let now = self.clock_now();
        let elapsed = self.last_tick.replace(now).map_or(1.0 / 60.0, |prev| now.duration_since(prev).as_secs_f64());
        self.uptime += elapsed;
        (elapsed as f32).clamp(0.0, 0.25)
    }

    /// Lay out the whole window. While an agent's queued input is applied, the commands it runs
    /// (shortcuts, clicks on menus and dialogs) stay inside the agent's folders.
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        let roots = self.agent_input_roots.clone();
        let _no_wait = soundcraft_mix::TryWaiting::set(false);
        soundcraft_engine::file_access::confine(roots.as_ref(), || {
            self.ui_pass(ui);
            // After every insert slot is drawn: the mouse bypass gesture's path and release. A
            // cancelled synthetic press's events are not read: like `ui_pass`, wait for the next
            // input hook to cancel it, so its release is not taken for a click.
            if !self.cancel_synthetic_pointer {
                let _language = crate::localization::enter(self.ui.language);
                crate::mix_window::finish_bypass_gesture(self, &ui.ctx().clone());
            }
        });
        self.release_agent_input();
        // Drawing may have asked for a plugin that now waits for its turn.
        if soundcraft_dsp::load_turn::next().is_some() {
            ui.ctx().request_repaint();
        }
    }

    fn ui_pass(&mut self, ui: &mut egui::Ui) {
        let _language = crate::localization::enter(self.ui.language);
        let ctx = ui.ctx().clone();
        self.ui_input_time = Some(ctx.input(|i| i.time));
        // egui just processed the scripted key events. A scripted release while the host still
        // physically holds the key would report it up; put the host-only state back before any
        // shortcut or widget reads it.
        if let Some(host_down) = self.host_keys_down.take() {
            ctx.input_mut(|i| i.keys_down = host_down);
        }
        // Dropped files arrive in a real UI pass. Capture and clear them before the font gate, so a
        // first frame that returns before layout keeps them in a one-shot queue for the next
        // laid-out pass, and a forced hidden paint handles them like any other.
        let dropped: Vec<(egui::DroppedFileHandle, Option<egui::Pos2>)> = ctx.input_mut(|i| {
            let pos = i.pointer.latest_pos();
            if !i.raw.dropped_files.is_empty() {
                self.file_drops.released(i);
            }
            i.raw.dropped_files.drain(..).map(|f| (f, pos)).collect()
        });
        self.pending_drops.extend(dropped);
        if self.cancel_synthetic_pointer {
            // The deadline may have crossed in logic after this frame's raw-input hook. Do not
            // dispatch its stale press/release to widgets; the next hook cancels it safely before
            // egui computes interactions. Captured drops remain queued for that drawn pass.
            ctx.request_repaint();
            return;
        }
        // A discard rerun gets a fresh `RawInput`, so it never contains the injected run. Only
        // replay/remove when this pass really received it; otherwise a later pass would dispatch
        // the earlier pass's host key/text events twice and roll its time back.
        let received_injected = self.pass_received_injected(&ctx);
        if std::mem::take(&mut self.cancel_synthetic_keys) {
            // A key/text batch crossed its deadline in logic, after the hook had already handed it
            // to this pass. Drop that copy before widgets, shortcuts and egui's end-of-pass
            // quit/zoom shortcuts can execute it. A discard rerun did not receive the batch, so it
            // has nothing to remove and must keep its own input.
            if received_injected && !self.remove_received_injected(&ctx) {
                // The stale copy could not be identified. Do not lay out a pass that might execute
                // it; the next hook drops the retained raw copy.
                ctx.request_repaint();
                return;
            }
            // This real pass consumed the hook-mutated raw. Keep drawing when the stale copy was
            // removed so unrelated host key/text events in the same pass still reach shortcuts and
            // widgets; clearing the recorded run also stops the next hook stripping a genuine
            // identical host event.
            self.injected_events.clear();
            ctx.request_repaint();
        }
        if std::mem::take(&mut self.cancel_synthetic_scroll) {
            if received_injected {
                // A scroll/zoom batch expired after the hook injected it. Rebuild this pass's input
                // without it before widgets read scroll aggregates, then keep drawing so a
                // simultaneous real host key, wheel or pointer event is still dispatched.
                self.rebuild_input_without_expired_scroll(&ctx);
            } else {
                // The batch was not injected into this pass (for example a discarded rerun after a
                // font-gated pass). Replaying the earlier pass's host raw would dispatch its key
                // and text events twice and roll back this pass's time.
                self.input_before_scroll = None;
                self.injected_events.clear();
                ctx.request_repaint();
            }
        }
        // Input preparation: remember this pass's real pointer/keyboard state, which `logic` (run
        // before `ui` in each pass and alone on hidden ticks) uses for gestures and automation.
        // A press held in a dialog's own window (Clip Effects on macOS) is a gesture too: each window has its own input.
        // Only while that window has the focus: a window that lost it mid-press may never see the release.
        let windows = ctx.input(|i| i.raw.viewports.keys().copied().collect::<Vec<_>>());
        let was_down = self.pointer_down;
        self.pointer_down =
            ctx.input(|i| i.pointer.any_down()) || windows.into_iter().any(|window| ctx.input_for(window, |i| i.focused && i.pointer.any_down()));
        if self.pointer_down {
            // Before the widgets: a fader the mouse grabs in this pass is the mouse's.
            self.end_key_hold();
            if !was_down {
                self.end_plugin_turn();
            }
        }
        self.typing = ctx.memory(|m| m.focused()).is_some() && ctx.text_edit_focused();
        self.wants_keyboard = crate::framework::widget_has_keyboard(&ctx);
        if self.end_step_at_new_gesture(&ctx) {
            self.wants_keyboard = false;
        }
        // The integration creates this Ui before logic resolves the current frame's palette.
        ui.set_style(ctx.global_style());
        if !self.fonts_ready {
            ctx.request_repaint();
            return;
        }
        if self.arrange_request {
            self.arrange_request = false;
            ctx.memory_mut(|m| m.reset_areas());
        }
        // Capture whether this pass received the batch *before* menus and widgets run. egui widgets
        // legitimately consume matching events from `InputState.events` (`consume_key` in docking,
        // `DragValue` and text completion), so checking afterwards would see them missing, leave
        // the batch pending, and inject the same edit/navigation/cut again next frame.
        let received_synthetic = self.pass_received_synthetic(&ctx);
        if self.midi_learn_target.is_some() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.cancel_midi_learn();
        }
        let held = shortcuts::keys_from_tool_windows(self, &ctx);
        shortcuts::clipboard_keys(&ctx, &self.scripted_key_press_indices());
        edit_window::file_drop::cancel_on_escape(self, &ctx);
        shortcuts::handle(self, &ctx);
        if let Some(keys) = held {
            ctx.input_mut(|i| i.keys_down = keys);
        }
        self.sample_drop_targets.clear();
        self.file_drops.begin_frame();
        self.impulse_drop_targets.clear();
        self.sample_drop_fronts.clear();
        self.impulse_drop_fronts.clear();
        if !self.native_menu_bar {
            menus::menu_bar(self, ui);
        }
        plugin_crash::strip(self, ui);
        // Here and not in the Edit window, which isn't drawn while the Mix window is shown.
        crate::waveform::sweep(&ctx);
        // With the Mix window in its own native window, the main window keeps Edit.
        if !self.ui.mix_separate && self.ui.window != MainWindow::Edit {
            ctx.input(|i| self.edit_layout.release_presses(i));
            edit_window::show_stopped(self, ui);
            self.edit_layout.cancel_middle_pan();
            // An Edit window drag let go here has nowhere to land. One still held goes on when that window is back.
            let let_go = !self.pointer_down || ctx.input(starts_gesture);
            if let_go && !matches!(self.gesture, Some(Gesture::Fader { .. } | Gesture::SendFader { .. })) {
                self.gesture = None;
            }
        }
        // A take placed by now is drawn in this pass, when the Edit window is.
        let draws_take = (self.ui.mix_separate || self.ui.window == MainWindow::Edit) && self.before_unshown_take.is_some();
        match if self.ui.mix_separate { MainWindow::Edit } else { self.ui.window } {
            MainWindow::Edit => edit_window::show(self, ui),
            MainWindow::Mix => mix_window::show(self, ui),
        }
        // Here as well as after the last window: one that fails in every pass ends the pass before that.
        status_live_region(ui, &mut self.ui, false);
        if self.ui.mix_separate {
            mix_window::show_separate(self, &ctx);
        } else {
            input::forget_mix_press(&ctx);
        }
        let over_notice = self.dialogs.open.is_some() || self.ui.show_preferences || self.ui.show_search;
        let window_open = self.dialogs.open.is_some() || self.ui.show_preferences || plugin_crash::asking(self);
        panels::floating(self, &ctx);
        windows::show(self, &ctx);
        preferences::show(self, &ctx);
        video_window::show(self, &ctx);
        ops_windows::show(self, &ctx);
        extra_windows::show(self, &ctx);
        plugin_crash::show(self, &ctx, over_notice);
        recovery::show(self, &ctx);
        score_editor::show(self, &ctx);
        palette::show(self, ui);
        dialogs::show(self, ui);
        aaf_import::show(self, &ctx);
        opening::show(self, &ctx, window_open);
        updates_ui::show(self, &ctx);
        crate::scan_overlay::show(&ctx);
        self.run_framework_dialogs(ui);
        crate::panels::midi_editor::patterns::keep_hidden_name(self);
        mix_window::announce_send_pre_fader_changes(self, &ctx);
        // Last of the windows: a text field focused anywhere in this pass keeps the next Escape.
        panels::floating_end(&ctx);
        // The sampler's drop rects are current now, so route any captured drop in this pass.
        // Command/Ctrl held at the release reverses grid snapping, as for other drags.
        self.route_dropped_files(&ctx, ctx.input(|i| i.modifiers.command));
        // After the drop was routed: a file still hovering shows where it would land.
        edit_window::file_drop::show(self, &ctx);
        // After every release of this pass: they were aimed at what the pass before drew.
        if draws_take {
            self.before_unshown_take = None;
        }
        shortcuts::run_after_panels(self, &ctx);
        // After everything that can say something, dropped files too: the next message can't take its place unheard.
        status_live_region(ui, &mut self.ui, false);
        // Every panel is drawn: a note the MIDI Editor sounds and nothing holds any more ends.
        crate::midi_editor::settle_audition(self, &ctx);
        // Scripted keys never become clipboard events (`shortcuts::clipboard_keys`), but a key the window host
        // injects (`ui.key`) can still change a field's selection, which egui reports for the system PRIMARY
        // selection. What automation selects or copies stays in the app.
        if craft_ui::runtime::windows::WindowHost::of(&ctx).injected_pass() {
            ctx.output_mut(|o| {
                o.commands.retain(|c| {
                    !matches!(c, egui::OutputCommand::CopyText(_) | egui::OutputCommand::CopyImage(_) | egui::OutputCommand::TextSelectionSettled(_))
                });
            });
        }
        // A scripted key (`ui.key`) is acknowledged by the framework's idle signal, not by egui's event list.
        crate::control::injected_settled(self, &ctx);
        // The pass that actually received the injected events has already dispatched their widget
        // side effects, even when it then asks for another layout pass. `received_synthetic` was
        // captured before menus and widgets, so a widget that consumed the event from InputState
        // still counts as received. Acknowledge the batch here, before the discard check: leaving
        // it pending would make the next host frame inject the same click/key again and run the
        // command twice. A font-gated pass returns above, and a pass without the events never
        // acknowledges, so those batches stay pending.
        if self.synthetic_batch.is_some() && received_synthetic {
            let delivered = self.synthetic_batch.as_ref().map_or(0, Vec::len);
            if self.synthetic_batch.as_ref().is_some_and(|batch| batch.iter().any(|e| matches!(e, egui::Event::PointerButton { pressed: false, .. })))
            {
                self.synthetic_pointer_active = false;
            }
            self.synthetic_batch = None;
            // The pass consumed this copy; nothing is left for a later host tick to strip.
            self.injected_events.clear();
            // A scripted gesture is not a user clipboard action. Do not let a synthetic copy or
            // PRIMARY selection reach the OS clipboard through the host's platform output.
            ctx.output_mut(|o| {
                o.commands.retain(|c| {
                    !matches!(c, egui::OutputCommand::CopyText(_) | egui::OutputCommand::CopyImage(_) | egui::OutputCommand::TextSelectionSettled(_))
                });
            });
            crate::control::synthetic_delivered(self, delivered);
            self.gesture_frame = Some(ctx.cumulative_frame_nr());
            // The next control request queued behind this gesture (inspect, engine command or
            // screenshot) needs a logic tick to be drained now that the barrier is gone.
            ctx.request_repaint();
            #[cfg(test)]
            {
                self.synthetic_applied_batches += 1;
            }
        }
        if !ctx.will_discard() {
            // Frame statistics describe rendered frames: one sample per settled host frame, not one
            // per layout pass and never on a hidden logic-only tick.
            let now = self.clock_now();
            let dt = self.last_rendered_tick.replace(now).map_or(1.0 / 60.0, |prev| now.duration_since(prev).as_secs_f64()) as f32;
            self.frame_ms = self.frame_ms.mul_add(0.9, dt.clamp(0.0, 0.25) * 1000.0 * 0.1);
            crate::control::issue_screenshots(self, &ctx);
        }
        // Here, not in logic(): a covered or minimized window runs only logic(), with no vsync to pace it.
        if self.meters_live() {
            let smooth_scroll = self.is_playing() && self.engine.session().edit.scrolling == "continuous";
            let hz = if self.ui.window == MainWindow::Mix || smooth_scroll { 60 } else { 30 };
            ctx.request_repaint_after(std::time::Duration::from_millis(1000 / hz));
        } else if self.main_meter.is_moving() || self.listen_meter.is_moving() || self.meters.values().any(MeterDisplay::is_moving) {
            ctx.request_repaint_after(std::time::Duration::from_millis(80));
        } else if !self.pending_shots.is_empty() || !self.synthetic.is_empty() {
            ctx.request_repaint();
        }
    }
}

impl SoundApp {
    /// Start an audition for a control held down; it stops at [`SoundApp::release_held_auditions`].
    pub(crate) fn hold_audition(&mut self, track: TrackId, slot: usize, band: usize) -> Result<(), String> {
        let r = self.engine.execute("mix.insert_audition", &serde_json::json!({"track": track.0, "insert": slot, "band": band}));
        let id = r.map_err(|e| e.to_string())?.get("id").and_then(serde_json::Value::as_u64);
        self.held_auditions.extend(id);
        Ok(())
    }

    /// Stop exactly the auditions [`SoundApp::hold_audition`] started, wherever their inserts
    /// moved; any other audition goes on.
    pub(crate) fn release_held_auditions(&mut self) {
        for id in std::mem::take(&mut self.held_auditions) {
            if let Some((t, slot)) = self.engine.audition_slot(id) {
                let _ = self.engine.execute("mix.insert_audition", &serde_json::json!({"track": t.0, "insert": slot}));
            }
        }
    }

    /// The auditions if they changed since playback was last given them, taken as given: they go in
    /// the same message as a session, so playback never pairs a session with the old slots.
    pub(crate) fn audition_changes(&mut self) -> Option<soundcraft_mix::Auditions> {
        (self.engine.auditions_rev() != self.last_audition_rev).then(|| {
            self.last_audition_rev = self.engine.auditions_rev();
            self.engine.auditions()
        })
    }

    /// A plugin window that closed, by any path, stops its insert's audition (a band held soloed
    /// whose window can no longer see the button come up), as does the first frame with no button
    /// down after an editor started one; playback gets the auditions in force.
    fn follow_auditions(&mut self, button_down: bool) {
        if !button_down {
            self.release_held_auditions();
        }
        if self.ui.plugin_windows != self.shown_plugin_windows {
            let closed: Vec<(TrackId, usize)> = self.shown_plugin_windows.iter().filter(|w| !self.ui.plugin_windows.contains(w)).copied().collect();
            for (t, slot) in closed {
                if self.engine.auditions().iter().flatten().any(|a| a.track == t && a.slot == slot) {
                    let _ = self.engine.execute("mix.insert_audition", &serde_json::json!({"track": t.0, "insert": slot}));
                }
            }
            if let Some(p) = &self.player {
                watch_inserts(p, &self.shown_plugin_windows, &self.ui.plugin_windows);
            }
            self.shown_plugin_windows.clone_from(&self.ui.plugin_windows);
        }
        if self.engine.auditions_rev() != self.last_audition_rev {
            self.last_audition_rev = self.engine.auditions_rev();
            if let Some(p) = &self.player {
                p.set_auditions(self.engine.auditions());
            }
        }
    }

    /// Whether a text field has the keyboard in a window other than the main one, which the macOS menu bar leaves the
    /// editing keys to.
    pub fn types_in_other_window(&self) -> bool {
        self.ui.mix_separate && self.text_focused_in_other_window || self.native_plugins.text_focused()
    }

    /// Ends the open undo step when this pass of a window (the main window, Mix or a tool, each with its own
    /// pointer) starts another one, before its widgets run. Returns whether a drag ended in this pass and nothing was
    /// typed after it.
    pub(crate) fn end_step_at_new_gesture(&mut self, ctx: &egui::Context) -> bool {
        // What is typed in a field is one undo step until the field is left, also when text in it is selected with a
        // drag. A drag of anything else leaves the field open, but is a step of its own, from the press on.
        let typed_in = ctx.memory(|m| m.focused()).filter(|_| ctx.text_edit_focused());
        let over_it = typed_in.and_then(|id| ctx.read_response(id)).is_some_and(|field| field.contains_pointer());
        let drag_over = ctx.drag_stopped_id().is_some_and(|id| Some(id) != typed_in);
        // Keys and text that follow the release in the pass a drag ends in are applied by this pass's widgets: the drag's
        // step ends before them, and theirs stays open for what is typed next.
        let typed_after = drag_over && ctx.input(typed_after_release);
        let volume_release_first = std::mem::take(&mut self.edit_volume_press) && ctx.input(release_then_press);
        // A drag that ended in this pass is over, also when the press after it is in the field. A bypass gesture ends
        // its own step at its release, after writing what the pointer crossed before it.
        if (typed_after || (drag_over || !over_it) && ctx.input(starts_gesture))
            && !volume_release_first
            && !crate::mix_window::gesture_holds_merge(&self.engine)
        {
            self.end_idle_merge();
        }
        drag_over && !typed_after
    }
}

/// Whether this pass presses a mouse button with no other one down, which starts a new gesture, also when the last one
/// was let go in this same pass. The framework lets one press into a pass, as its last pointer event, so the buttons
/// down now are those down at the press.
pub(crate) fn starts_gesture(input: &egui::InputState) -> bool {
    use egui::PointerButton as Button;
    let alone = |pressed: Button| {
        let all = [Button::Primary, Button::Secondary, Button::Middle, Button::Extra1, Button::Extra2];
        all.into_iter().all(|other| other == pressed || !input.pointer.button_down(other))
    };
    input.events.iter().any(|e| matches!(*e, egui::Event::PointerButton { button, pressed: true, .. } if alone(button)))
}

/// Whether this pass lets go of the primary button and presses a button again after it.
fn release_then_press(input: &egui::InputState) -> bool {
    let mut after =
        input.events.iter().skip_while(|e| !matches!(e, egui::Event::PointerButton { button: egui::PointerButton::Primary, pressed: false, .. }));
    after.any(|e| matches!(e, egui::Event::PointerButton { pressed: true, .. }))
}

/// Whether this pass has input for a focused control after a mouse button is let go. Escape is not counted: it cancels a
/// drag, which needs the drag's step still open.
fn typed_after_release(input: &egui::InputState) -> bool {
    use egui::{Event, Key};
    let mut after = input.events.iter().skip_while(|e| !matches!(e, Event::PointerButton { pressed: false, .. }));
    after.any(|e| match e {
        Event::Key { key, pressed, .. } => *pressed && *key != Key::Escape,
        Event::Text(_) | Event::Paste(_) | Event::Cut | Event::Ime(_) | Event::AccessKitActionRequest(_) => true,
        _ => false,
    })
}

/// Have `player` measure the level before and after the inserts whose windows are open, now that the open windows went
/// from `before` to `now`: closed windows cost playback nothing.
fn watch_inserts(player: &Player, before: &[(TrackId, usize)], now: &[(TrackId, usize)]) {
    for (track, slots) in watch_changes(before, now) {
        player.watch_inserts(track, slots);
    }
}

/// The tracks whose open plugin windows differ between `before` and `now`, with the slots open now, one bit each.
/// Tracks with none left come first: playback watches only so many, and their places are free for the others then.
pub(crate) fn watch_changes(before: &[(TrackId, usize)], now: &[(TrackId, usize)]) -> Vec<(TrackId, u32)> {
    let slots_of = |windows: &[(TrackId, usize)], track| {
        let bits = windows.iter().filter(|(t, _)| *t == track).filter_map(|(_, slot)| 1u32.checked_shl(u32::try_from(*slot).ok()?));
        bits.fold(0, |slots, bit| slots | bit)
    };
    let tracks: std::collections::BTreeSet<TrackId> = before.iter().chain(now).map(|(track, _)| *track).collect();
    let changed = tracks.into_iter().filter(|t| slots_of(now, *t) != slots_of(before, *t));
    let mut changes: Vec<_> = changed.map(|t| (t, slots_of(now, t))).collect();
    changes.sort_by_key(|(_, slots)| *slots != 0);
    changes
}

/// The status line's message as a polite live region while it is one a feature asked screen
/// readers to hear (`UiState::announcement`), in either window: the Mix window's status line
/// (`edit_window::status_line`) isn't one. Shown again every pass it applies. Each announcement is a new node, which
/// screen readers announce on arrival, so the same message made twice is heard twice. With Mix in
/// its own window, only one window publishes it, the Mix window while it has focus and the main
/// window otherwise, so it isn't heard once per window. `in_separate_mix` says which is asking.
/// An announcement of `UiState::say_for_sure` is published the same way, for a while after the status line moved on.
pub(crate) fn status_live_region(ui: &egui::Ui, state: &mut crate::UiState, in_separate_mix: bool) {
    if state.mix_separate {
        let mix_focused = ui.ctx().input_for(crate::mix_window::separate_viewport(), |i| i.viewport().focused) == Some(true);
        if in_separate_mix != mix_focused {
            return;
        }
    }
    let ctx = ui.ctx();
    let publish = |number: u64, message: &str| {
        let id = ui.unique_id().with(("status_live_region", number));
        ctx.register_accesskit_parent(id, ui.unique_id());
        let _ = ctx.accesskit_node_builder(id, |node| {
            node.set_role(egui::accesskit::Role::Status);
            node.set_live(egui::accesskit::Live::Polite);
            node.set_label(message.to_string());
        });
    };
    let now = ctx.input(|i| i.time);
    state.kept_announcements.retain(|kept| kept.until.is_none_or(|until| now < until));
    for kept in &mut state.kept_announcements {
        kept.until.get_or_insert(now + crate::plugin_windows::ANNOUNCEMENT_SECS);
        publish(kept.number, &kept.message);
    }
    let shown = !state.announcement.is_empty() && state.status == state.announcement;
    if shown && !state.kept_announcements.iter().any(|kept| kept.number == state.announcements) {
        publish(state.announcements, &state.announcement);
    }
}
