//! The macOS menu bar end to end, on the main thread (`harness = false`): install it through the
//! real muda menu (`src/native_menu.rs`), read AppKit's items back, then choose items the two ways
//! AppKit can. Every item shows its command's shortcut as a key equivalent where it has ⌘ or ⌃;
//! a key equivalent (a real key-down through `-[NSMenu performKeyEquivalent:]`) must reach egui
//! as the input its key-down would have been, and a click (`-[NSMenu
//! performActionForItemAtIndex:]`) must run as a click, also when the click is Return inside the
//! open menu. In a focused text field, ⌘C, ⌘X, ⌘V and ⌘Z edit the text, and the session's own
//! Undo doesn't run. A language switch relabels the menu bar in place.

// The app's own module, built into this test. Its unit tests are in `native_menu_tests.rs`, which
// this test doesn't build.
#[cfg(target_os = "macos")]
#[path = "../src/native_menu.rs"]
mod native_menu;

/// The menu bar is macOS's: elsewhere there is nothing to check.
#[cfg(not(target_os = "macos"))]
fn main() {}

/// AppKit needs the main thread, so this test runs without libtest's harness (`harness = false`):
/// it installs the menu bar on a `SoundApp` and checks its items and their key equivalents.
#[cfg(target_os = "macos")]
fn main() {
    use native_menu::NativeMenu;
    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2_app_kit::{NSApplication, NSEvent, NSEventMask, NSEventModifierFlags, NSEventSubtype, NSEventType, NSMenu, NSMenuItem};
    use objc2_foundation::{NSPoint, NSString};
    use serde_json::json;
    use soundcraft_ui_egui::{SoundApp, menus, shortcuts};

    // Without a harness nothing answers cargo-nextest's `--list`: list the one test as libtest's
    // terse format would, and nothing for `--ignored`.
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--list") {
        if !args.iter().any(|a| a == "--ignored") {
            println!("native_menu_appkit: test");
        }
        return;
    }

    let mtm = MainThreadMarker::new().expect("harness = false runs on the main thread");
    let nsapp = NSApplication::sharedApplication(mtm);
    nsapp.finishLaunching();

    let ctx = egui::Context::default();
    // The framework runtime a window without a native one of its own has; the app's frames read
    // their commands from it.
    soundcraft_ui_egui::framework::install_headless(&ctx);
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, soundcraft_ui_egui::Services::default());
    // No other window here: the main window has the keyboard, so no key waits for one.
    let mut menu = NativeMenu::new(&app, &ctx, std::sync::Arc::default()).expect("the menu bar installed");
    let bar = nsapp.mainMenu().expect("a main menu");

    // Every leaf shows the shortcut the in-window menus show, wherever it can be a key equivalent,
    // and nothing elsewhere. The tree is built in order, after the application menu.
    /// The AppKit modifier flags of a shortcut's modifiers.
    fn mask((m, _): (egui::Modifiers, egui::Key)) -> NSEventModifierFlags {
        let mut flags = NSEventModifierFlags::empty();
        for (on, flag) in [
            (m.command, NSEventModifierFlags::Command),
            (m.ctrl, NSEventModifierFlags::Control),
            (m.alt, NSEventModifierFlags::Option),
            (m.shift, NSEventModifierFlags::Shift),
        ] {
            if on {
                flags |= flag;
            }
        }
        flags
    }
    /// The character AppKit shows and matches for `key`: the key's own (lower case) for letters,
    /// digits and punctuation, AppKit's function-key characters for the others.
    fn equivalent(key: egui::Key) -> String {
        use egui::Key;
        let f = |c: u32| char::from_u32(c).map(String::from).unwrap_or_default();
        match key {
            Key::ArrowUp => f(0xF700),
            Key::ArrowDown => f(0xF701),
            Key::ArrowLeft => f(0xF702),
            Key::ArrowRight => f(0xF703),
            Key::Home => f(0xF729),
            Key::End => f(0xF72B),
            Key::PageUp => f(0xF72C),
            Key::PageDown => f(0xF72D),
            Key::Delete => f(0xF728),
            Key::Backspace => f(0x08),
            Key::Enter => "\r".into(),
            Key::Tab => "\t".into(),
            Key::Escape => f(0x1B),
            Key::Space => " ".into(),
            Key::Colon => ":".into(),
            Key::Comma => ",".into(),
            Key::Minus => "-".into(),
            Key::Period => ".".into(),
            Key::Plus => "+".into(),
            Key::Equals => "=".into(),
            Key::Semicolon => ";".into(),
            Key::Backslash => "\\".into(),
            Key::Slash => "/".into(),
            Key::OpenBracket => "[".into(),
            Key::CloseBracket => "]".into(),
            Key::Backtick => "`".into(),
            Key::Quote => "'".into(),
            k if k.name().chars().count() == 1 => k.name().to_lowercase(),
            k => match k.name().strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) {
                Some(n) => f(0xF704 + n - 1),
                None => panic!("no key equivalent character known for {k:?}"),
            },
        }
    }
    /// The key equivalent `item` was given. AppKit fits the one it shows to the keyboard: `'` is `¨` on
    /// a Norwegian one.
    fn given_key(item: &NSMenuItem) -> (String, NSEventModifierFlags) {
        let fitted = item.allowsAutomaticKeyEquivalentLocalization();
        item.setAllowsAutomaticKeyEquivalentLocalization(false);
        let given = (item.keyEquivalent().to_string(), item.keyEquivalentModifierMask());
        item.setAllowsAutomaticKeyEquivalentLocalization(fitted);
        given
    }
    /// Check `menu` against the in-window menu `node`, submenus included: each item's key
    /// equivalent is its command's shortcut, or none; `shown` counts the items that have one.
    fn check(menu: &NSMenu, node: &menus::MenuNode, aliases: &[(&str, &str)], shown: &mut usize) {
        // AppKit adds its own items to the end of the Edit menu (Start Dictation, Emoji & Symbols).
        assert!(menu.numberOfItems() >= node.children.len() as isize, "{}", node.label);
        // The menu's own items, after which a filled-in submenu (Open Recent, Instrument) may follow.
        let mut at = 0;
        for child in &node.children {
            let item = menu.itemAtIndex(at).expect("an item per menu node");
            at += 1;
            for _ in menus::dynamic::SUBMENUS.iter().filter(|d| d.after == child.path) {
                let filled = menu.itemAtIndex(at).expect("the filled-in submenu after its item");
                assert!(filled.keyEquivalent().to_string().is_empty(), "{} has a key equivalent", child.path);
                at += 1;
            }
            if !child.children.is_empty() {
                check(&item.submenu().expect("a submenu"), child, aliases, shown);
                continue;
            }
            // The Mac's keys: ⌘, is Preferences', so Identify Sync Point shows none.
            let shortcut = menus::command_for_path(&child.path, aliases).as_deref().and_then(|id| soundcraft_ui_egui::keymap::shortcut_on(id, true));
            let (key, modifiers) = given_key(&item);
            match shortcut.as_deref().and_then(shortcuts::menu_key_equivalent) {
                Some(want) => {
                    assert_eq!(key, equivalent(want.1), "{} {shortcut:?}", child.path);
                    assert_eq!(modifiers, mask(want), "{} {shortcut:?}", child.path);
                    *shown += 1;
                }
                None => assert!(key.is_empty(), "{} has key equivalent {key:?} for {shortcut:?}", child.path),
            }
        }
    }
    /// Every menu of the bar, checked as [`check`] does; how many items show a shortcut.
    fn check_bar(bar: &NSMenu) -> usize {
        let aliases = menus::ui_aliases();
        let mut shown = 0;
        for (i, root) in menus::menu_tree(true).iter().enumerate() {
            let item = bar.itemAtIndex(i as isize + 1).expect("a menu per root");
            check(&item.submenu().expect("a submenu"), root, &aliases, &mut shown);
        }
        shown
    }
    /// Make `event` AppKit's current event, as the run loop does before dispatching it.
    fn dequeue(nsapp: &NSApplication, event: &NSEvent) -> Retained<NSEvent> {
        nsapp.postEvent_atStart(event, true);
        let mode = NSString::from_str("kCFRunLoopDefaultMode");
        let got = nsapp.nextEventMatchingMask_untilDate_inMode_dequeue(NSEventMask::Any, None, &mode, true).expect("the posted event");
        assert_eq!(got.r#type(), event.r#type());
        got
    }
    /// A key-down of `chars` (virtual key `code`) with `flags`.
    fn key_down(chars: &str, code: u16, flags: NSEventModifierFlags, repeat: bool) -> Retained<NSEvent> {
        let s = NSString::from_str(chars);
        NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown,
            NSPoint::new(0.0, 0.0),
            flags,
            0.0,
            0,
            None,
            &s,
            &s,
            repeat,
            code,
        )
        .expect("a key event")
    }

    /// Runs `frame` until `done`, for at most five seconds; `what` says what never happened.
    fn frames_until(mut frame: impl FnMut(), done: impl Fn() -> bool, what: &str) {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        frame();
        while !done() {
            assert!(std::time::Instant::now() < until, "{what}");
            std::thread::sleep(std::time::Duration::from_millis(20));
            frame();
        }
    }

    /// The window was asked for the clipboard's text.
    fn asks_for_paste(commands: &[egui::ViewportCommand], what: &str) {
        assert!(commands.contains(&egui::ViewportCommand::RequestPaste), "{what}: {commands:?}");
    }

    /// A key the field moves with, which a session command has too (Track › Designate as Target
    /// Playlist is ⌘⇧→ and needs a selection, so it is disabled): AppKit would take it, so the
    /// item stays enabled and the key goes to the field, which selects to the end of the row.
    /// `frames` runs one frame, or as many as it takes for the item it is given to be enabled.
    fn select_to_row_end(
        nsapp: &NSApplication,
        ctx: &egui::Context,
        field: egui::Id,
        chars: usize,
        mut frames: impl FnMut(Option<&objc2_app_kit::NSMenuItem>),
    ) {
        let bar = nsapp.mainMenu().expect("a main menu");
        let arrow = char::from_u32(0xF703).map(String::from).unwrap_or_default();
        let flags = NSEventModifierFlags::Command | NSEventModifierFlags::Shift;
        let to_end = (0..bar.numberOfItems())
            .filter_map(|i| bar.itemAtIndex(i)?.submenu())
            .flat_map(|menu| (0..menu.numberOfItems()).filter_map(move |i| menu.itemAtIndex(i)))
            .find(|it| it.keyEquivalent().to_string() == arrow && it.keyEquivalentModifierMask() == flags)
            .expect("an item with ⌘⇧→");
        let mut state = egui::text_edit::TextEditState::load(ctx, field).expect("the field has been shown");
        state.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(0))));
        state.store(ctx, field);
        frames(Some(&to_end));
        assert!(ctx.memory(|m| m.has_focus(field)), "the field still has the keyboard");
        assert!(bar.performKeyEquivalent(&dequeue(nsapp, &key_down(&arrow, 124, flags, false))), "⌘⇧→ in the field");
        frames(None);
        let state = egui::text_edit::TextEditState::load(ctx, field).expect("the field has been shown");
        let selected = state.cursor.char_range().map(|r| r.sorted_cursors().map(|c| c.index.0));
        assert_eq!(selected, Some([0, chars]), "⌘⇧→ selected to the end of the field's row");
    }

    /// ⌘C given to a command that is disabled now (Designate as Target Playlist needs a selection)
    /// still copies in the field, and so does a click on Copy, which has another key. `frame` runs
    /// one with the field, which says "hello world".
    fn given_away_copy(
        nsapp: &NSApplication,
        ctx: &egui::Context,
        field: egui::Id,
        app: &mut SoundApp,
        edit: &NSMenu,
        mut frame: impl FnMut(&mut SoundApp) -> Vec<egui::OutputCommand>,
    ) {
        let bar = nsapp.mainMenu().expect("a main menu");
        let hello = egui::OutputCommand::CopyText("hello".into());
        app.run("ui.shortcut", json!({"command": "edit.copy", "shortcut": "Cmd+Alt+K"})).expect("another key for Copy");
        app.run("ui.shortcut", json!({"command": "track.designate_target_playlist", "shortcut": "Cmd+C"})).expect("its key given away");
        std::thread::sleep(std::time::Duration::from_millis(300));
        frame(app);
        let mut state = egui::text_edit::TextEditState::load(ctx, field).expect("the field has been shown");
        state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(5))));
        state.store(ctx, field);
        frame(app);
        assert!(bar.performKeyEquivalent(&dequeue(nsapp, &key_down("c", 8, NSEventModifierFlags::Command, false))), "⌘C in the field");
        let output = frame(app);
        assert!(output.contains(&hello), "⌘C copies in the field, whoever has it: {output:?}");
        let copy = (0..edit.numberOfItems()).find(|&i| edit.itemAtIndex(i).is_some_and(|it| it.title().to_string() == "Copy")).expect("Copy");
        dequeue(nsapp, &key_down("\r", 36, NSEventModifierFlags::empty(), false));
        edit.performActionForItemAtIndex(copy);
        let output = frame(app);
        assert!(output.contains(&hello), "a click on Copy copies in the field: {output:?}");
        app.run("ui.shortcut", json!({"reset": true})).expect("the defaults");
        std::thread::sleep(std::time::Duration::from_millis(300));
        frame(app);
    }

    /// In a focused text field the menu's keys edit the text, as they do without the menu bar:
    /// ⌘C copies the selection, ⌘X cuts it, ⌘V asks for the clipboard and ⌘Z undoes the cut in
    /// the field, while the session's own Undo stays where it was (shortcuts stand aside while a
    /// text field has the keyboard).
    fn text_field_keys(nsapp: &NSApplication, ctx: &egui::Context, app: &mut SoundApp, menu: &mut NativeMenu, edit: &NSMenu) {
        let items = || (0..edit.numberOfItems()).filter_map(|i| edit.itemAtIndex(i));
        let item = |title: &str| items().find(|it| it.title().to_string() == title).unwrap_or_else(|| panic!("no Edit › {title}"));
        let (copy, cut, paste) = (item("Copy"), item("Cut"), item("Paste"));
        let bar = nsapp.mainMenu().expect("a main menu");
        let press = |chars: &str, code: u16| bar.performKeyEquivalent(&dequeue(nsapp, &key_down(chars, code, NSEventModifierFlags::Command, false)));
        let field = egui::Id::unique("native_menu_appkit text field");
        // Whether a text field has the keyboard in the separate Mix window, as that window records
        // it when it draws.
        let other_window_field = std::cell::Cell::new(false);
        // One frame in `main.rs`'s order, with a focused text field over the app.
        let typing = |app: &mut SoundApp, menu: &mut NativeMenu, text: &mut String| {
            let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
            let mut raw = egui::RawInput { screen_rect: Some(rect), ..Default::default() };
            menu.raw_input(&mut raw);
            app.raw_input_hook(ctx, &mut raw);
            let mut out = ctx.run_ui(raw, |ui| {
                menu.process(app);
                app.logic(ui.ctx());
                menu.sync(app);
                app.ui(ui);
                app.text_focused_in_other_window |= other_window_field.get();
                egui::Area::new(egui::Id::unique("native_menu_appkit text field area")).show(ui.ctx(), |ui| {
                    ui.add(egui::TextEdit::singleline(text).id(field));
                });
                menu.after_ui(app);
            });
            out.textures_delta.clear();
            let commands = out.viewport_output.remove(&egui::ViewportId::ROOT).map(|v| v.commands).unwrap_or_default();
            (out.platform_output.commands, commands)
        };
        // Frames, each with the field (one without it would take its focus), until the menu has
        // refreshed `item` to `enabled`, for at most five seconds.
        let settle = |app: &mut SoundApp, menu: &mut NativeMenu, text: &mut String, item: &objc2_app_kit::NSMenuItem, enabled: bool| {
            let what = format!("{} never became {}", item.title(), ["disabled", "enabled"][usize::from(enabled)]);
            frames_until(
                || {
                    typing(app, menu, text);
                },
                || item.isEnabled() == enabled,
                &what,
            );
        };

        // Nothing selected in the session, so Edit › Copy and Cut are disabled for the session and
        // only the focused field enables them; an edit, so Edit › Undo would undo something. Undo's
        // title follows the last edit ("Undo …"), so find it by its key equivalent.
        app.engine.execute("track.new", &json!({"name": "Undo me", "format": "mono"})).expect("a new track");
        app.engine.execute("edit.select_none", &json!({})).expect("nothing selected");
        assert!(soundcraft_engine::cmd::has_range(&app.engine).is_err(), "no session selection to copy");
        let session_undo = Some(app.engine.undo_label().expect("the session has something to undo").to_owned());
        let undo = items()
            .filter(|it| it.keyEquivalent().to_string() == "z")
            .find(|it| it.keyEquivalentModifierMask() == NSEventModifierFlags::Command)
            .expect("Edit › Undo is ⌘Z");
        let tracks = app.engine.session().tracks.len();

        let mut text = String::from("hello world");
        typing(app, menu, &mut text);
        // AppKit takes a disabled item's key equivalent too, and the window never sees the key:
        // without the focused field's own Edit items, ⌘C would be lost.
        settle(app, menu, &mut text, &copy, false);
        assert!(press("c", 8), "AppKit takes a disabled item's key equivalent");
        ctx.memory_mut(|m| m.request_focus(field));
        typing(app, menu, &mut text);
        typing(app, menu, &mut text);
        let focused = || ctx.memory(|m| m.has_focus(field));
        assert!(focused(), "the field has the keyboard");
        assert!(copy.isEnabled(), "a focus change re-syncs the menu at once");
        assert_eq!(undo.title().to_string(), "Undo", "Undo is the field's, not the session's last edit");
        // The field's Undo is in the app's language, like the session's.
        let titled = |app: &mut SoundApp, menu: &mut NativeMenu, text: &mut String, title: &str| {
            frames_until(
                || {
                    typing(app, menu, text);
                },
                || undo.title().to_string() == title,
                &format!("Undo never became {title:?}"),
            );
        };
        app.ui.language = soundcraft_ui_egui::localization::Language::PortugueseBrazil;
        titled(app, menu, &mut text, "Desfazer");
        app.ui.language = soundcraft_ui_egui::localization::Language::English;
        titled(app, menu, &mut text, "Undo");
        settle(app, menu, &mut text, &copy, true);
        assert!(cut.isEnabled() && paste.isEnabled(), "the field enables Cut and Paste too");
        // Select "world", as a drag over it would.
        let mut state = egui::text_edit::TextEditState::load(ctx, field).expect("the field has been shown");
        state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(6), egui::text::CCursor::new(11))));
        state.store(ctx, field);

        settle(app, menu, &mut text, &copy, true);
        assert!(focused(), "the field still has the keyboard");
        assert!(press("c", 8), "⌘C in the field");
        let (output, _) = typing(app, menu, &mut text);
        assert!(output.contains(&egui::OutputCommand::CopyText("world".into())), "⌘C copies the field's selection: {output:?}");

        settle(app, menu, &mut text, &cut, true);
        assert!(focused(), "the field still has the keyboard");
        assert!(press("x", 7), "⌘X in the field");
        let (output, _) = typing(app, menu, &mut text);
        assert_eq!(text, "hello ", "⌘X cut the field's selection");
        assert!(output.contains(&egui::OutputCommand::CopyText("world".into())), "the cut text goes to the clipboard: {output:?}");

        settle(app, menu, &mut text, &paste, true);
        assert!(focused(), "the field still has the keyboard");
        assert!(press("v", 9), "⌘V in the field");
        let (_, commands) = typing(app, menu, &mut text);
        asks_for_paste(&commands, "⌘V asks the window for the clipboard");

        settle(app, menu, &mut text, &undo, true);
        assert!(focused(), "the field still has the keyboard");
        assert!(press("z", 6), "⌘Z is Edit › Undo's key equivalent");
        typing(app, menu, &mut text);
        assert_eq!(text, "hello world", "⌘Z undid the cut in the field");
        assert_eq!(app.engine.undo_label().map(str::to_owned), session_undo, "the session's Undo didn't run");
        assert_eq!(app.engine.session().tracks.len(), tracks, "the new track is still there");

        // A held key repeats in a field, as it does without the menu bar.
        assert!(bar.performKeyEquivalent(&dequeue(nsapp, &key_down("v", 9, NSEventModifierFlags::Command, true))));
        let (_, commands) = typing(app, menu, &mut text);
        asks_for_paste(&commands, "a held ⌘V pastes again");

        select_to_row_end(nsapp, ctx, field, text.chars().count(), |item| match item {
            Some(item) => settle(app, menu, &mut text, item, true),
            None => {
                typing(app, menu, &mut text);
            }
        });

        given_away_copy(nsapp, ctx, field, app, edit, |app| typing(app, menu, &mut text).0);

        // A click (Return in the open menu) on Cut and then Undo edits the field too.
        let select_world = || {
            let mut state = egui::text_edit::TextEditState::load(ctx, field).expect("the field has been shown");
            state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(6), egui::text::CCursor::new(11))));
            state.store(ctx, field);
        };
        let click = |title: &str| {
            let at = (0..edit.numberOfItems()).find(|&i| edit.itemAtIndex(i).is_some_and(|it| it.title().to_string() == title)).expect(title);
            dequeue(nsapp, &key_down("\r", 36, NSEventModifierFlags::empty(), false));
            edit.performActionForItemAtIndex(at);
        };
        select_world();
        typing(app, menu, &mut text);
        click("Cut");
        typing(app, menu, &mut text);
        assert_eq!(text, "hello ", "a click on Cut cut the field's selection");
        click("Undo");
        typing(app, menu, &mut text);
        assert_eq!(text, "hello world", "a click on Undo undid the cut in the field");
        assert_eq!(app.engine.session().tracks.len(), tracks, "the session's Undo didn't run");

        // With no field focused, the same ⌘Z is the session's Undo: the new track goes.
        ctx.memory_mut(|m| m.surrender_focus(field));
        typing(app, menu, &mut text);
        assert!(!focused(), "the field gave up the keyboard");
        settle(app, menu, &mut text, &copy, false);
        settle(app, menu, &mut text, &undo, true);
        assert!(press("z", 6), "⌘Z with no field focused");
        typing(app, menu, &mut text);
        assert_eq!(text, "hello world", "the field is untouched");
        assert_eq!(app.engine.session().tracks.len(), tracks - 1, "⌘Z undid the new track");

        // A field with the keyboard in another window counts too: egui keeps focus per window,
        // so the main window's own focus can't show it.
        app.ui.mix_separate = true;
        other_window_field.set(true);
        typing(app, menu, &mut text);
        app.engine.execute("edit.select_none", &json!({})).expect("nothing selected");
        settle(app, menu, &mut text, &copy, true);
        assert_eq!(undo.title().to_string(), "Undo", "Undo is the other window's field's");
        // With Mix back in the main window, what that window last recorded no longer counts.
        other_window_field.set(false);
        app.ui.mix_separate = false;
        app.engine.execute("edit.select_none", &json!({})).expect("nothing selected");
        settle(app, menu, &mut text, &copy, false);
    }

    /// One frame of the app with its menu bar: the input events it got from the menu, and the
    /// viewport commands it sent.
    type Frame<'a> = dyn Fn(&mut SoundApp, &mut NativeMenu) -> (Vec<egui::Event>, Vec<egui::ViewportCommand>) + 'a;

    /// With no text field, ⌘C, ⌘V and ⌘X are Edit › Copy, Paste and Cut on the session's clips, as
    /// they are without the menu bar (`shortcuts::clipboard_keys`), also right after the key that
    /// enabled them.
    fn clip_keys(nsapp: &NSApplication, app: &mut SoundApp, menu: &mut NativeMenu, edit: &NSMenu, frame: &Frame) {
        let bar = nsapp.mainMenu().expect("a main menu");
        let item =
            |title: &str| (0..edit.numberOfItems()).filter_map(|i| edit.itemAtIndex(i)).find(|it| it.title().to_string() == title).expect(title);
        let (copy, cut, paste) = (item("Copy"), item("Cut"), item("Paste"));
        // Of a clip, as a Copy, Paste or Cut of nothing is no edit.
        let clip = app.engine.session().tracks.iter().find_map(|t| t.clips().first().map(|c| (t.id.0, c.start, c.end())));
        let (track, start, end) = clip.expect("a demo track with a clip");
        // The menu refreshes its enabled items a few times a second (`SYNC_EVERY`): run frames until
        // `item` is enabled, for at most five seconds.
        let synced = |app: &mut SoundApp, menu: &mut NativeMenu, item: &objc2_app_kit::NSMenuItem| {
            let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
            frame(app, menu);
            while !item.isEnabled() {
                assert!(std::time::Instant::now() < until, "{} never became enabled", item.title());
                std::thread::sleep(std::time::Duration::from_millis(20));
                frame(app, menu);
            }
        };

        // A disabled item's key equivalent queues nothing: with nothing selected, Copy is disabled and
        // ⌘C doesn't run it.
        assert!(!copy.isEnabled(), "nothing selected yet");
        bar.performKeyEquivalent(&dequeue(nsapp, &key_down("c", 8, NSEventModifierFlags::Command, false)));
        let (events, _) = frame(app, menu);
        assert!(events.is_empty(), "a disabled item's key equivalent adds nothing: {events:?}");

        app.engine.execute("edit.select", &json!({"tracks": [track], "start": start, "end": end})).expect("a selection");
        synced(app, menu, &copy);
        assert!(!paste.isEnabled(), "no clips to paste yet");
        assert!(
            bar.performKeyEquivalent(&dequeue(nsapp, &key_down("c", 8, NSEventModifierFlags::Command, false))),
            "⌘C is Edit › Copy's key equivalent"
        );
        frame(app, menu);
        // Edit › Paste is enabled only with clips on the clipboard: ⌘C put them there, and the menu shows
        // it in the same frame. AppKit drops the key equivalent of an item still shown disabled, so a ⌘V
        // soon after would otherwise be lost.
        assert!(paste.isEnabled(), "Paste is enabled in the frame that copied");
        let last_edit = |app: &SoundApp| app.engine.undo_label().map(str::to_owned);
        assert_ne!(last_edit(app).as_deref(), Some("Paste"));
        assert!(
            bar.performKeyEquivalent(&dequeue(nsapp, &key_down("v", 9, NSEventModifierFlags::Command, false))),
            "⌘V is Edit › Paste's key equivalent"
        );
        frame(app, menu);
        assert_eq!(last_edit(app).as_deref(), Some("Paste"), "⌘V pasted the clips");

        app.engine.execute("edit.select", &json!({"tracks": [track], "start": start, "end": end})).expect("a selection");
        synced(app, menu, &cut);
        assert!(
            bar.performKeyEquivalent(&dequeue(nsapp, &key_down("x", 7, NSEventModifierFlags::Command, false))),
            "⌘X is Edit › Cut's key equivalent"
        );
        frame(app, menu);
        assert_eq!(last_edit(app).as_deref(), Some("Cut"), "⌘X cut the selected clips");

        // Keys in a hurry, a frame apart: AppKit drops the key equivalent of an item still shown
        // disabled, so each frame must leave the menu showing what that frame changed. ⌘A selects,
        // so ⌘C and ⌘X work at once.
        let cmd = |chars: &str, code: u16| key_down(chars, code, NSEventModifierFlags::Command, false);
        app.engine.execute("edit.undo", &json!({})).expect("the cut undone");
        assert_ne!(last_edit(app).as_deref(), Some("Cut"));
        app.engine.execute("edit.select_none", &json!({})).expect("nothing selected");
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while cut.isEnabled() || copy.isEnabled() {
            assert!(std::time::Instant::now() < until, "Cut and Copy never became disabled");
            std::thread::sleep(std::time::Duration::from_millis(20));
            frame(app, menu);
        }
        assert!(bar.performKeyEquivalent(&dequeue(nsapp, &cmd("a", 0))), "⌘A is Edit › Select All's key equivalent");
        frame(app, menu);
        assert!(copy.isEnabled() && cut.isEnabled(), "Copy and Cut are enabled in the frame that selected");
        bar.performKeyEquivalent(&dequeue(nsapp, &cmd("x", 7)));
        frame(app, menu);
        assert_eq!(last_edit(app).as_deref(), Some("Cut"), "⌘X right after ⌘A cut the selection");
    }

    /// Shortcuts the person changes (Setup › Keyboard Shortcuts) while the menu bar is up: every item
    /// shows what its command has now, a key taken from a command runs the new one only, and one
    /// given to none is nobody's.
    fn changed_shortcuts(nsapp: &NSApplication, app: &mut SoundApp, menu: &mut NativeMenu, frame: &Frame) {
        let bar = nsapp.mainMenu().expect("a main menu");
        let give = |app: &mut SoundApp, command: &str, shortcut: Option<&str>| {
            app.run("ui.shortcut", json!({"command": command, "shortcut": shortcut})).expect("a shortcut to change");
        };
        let settle = |app: &mut SoundApp, menu: &mut NativeMenu| {
            std::thread::sleep(std::time::Duration::from_millis(300));
            frame(app, menu);
            frame(app, menu);
        };
        let press = |chars: &str, code: u16, flags| bar.performKeyEquivalent(&dequeue(nsapp, &key_down(chars, code, flags, false)));
        let (cmd, alt) = (NSEventModifierFlags::Command, NSEventModifierFlags::Option);
        // Settings must lose its AppKit equivalent when cleared and regain it only on reset.
        let app_menu = bar.itemAtIndex(0).and_then(|item| item.submenu()).expect("the application menu");
        let settings = || {
            (0..app_menu.numberOfItems())
                .filter_map(|i| app_menu.itemAtIndex(i))
                .find(|item| item.title().to_string() == "Settings...")
                .expect("Settings in the application menu")
        };
        assert_eq!(settings().keyEquivalent().to_string(), ",");
        assert!(press(",", 43, cmd), "⌘, opens Settings");
        frame(app, menu);
        assert!(app.ui.show_preferences);
        app.ui.show_preferences = false;
        settle(app, menu);
        give(app, "setup.preferences", None);
        settle(app, menu);
        assert!(settings().keyEquivalent().to_string().is_empty());
        assert!(!press(",", 43, cmd), "AppKit no longer takes ⌘,");
        frame(app, menu);
        assert!(!app.ui.show_preferences);
        app.run("ui.shortcut", json!({"command": "setup.preferences", "reset": true})).expect("the default");
        settle(app, menu);
        assert_eq!(settings().keyEquivalent().to_string(), ",");
        assert!(press(",", 43, cmd), "⌘, is Settings' key equivalent again");
        frame(app, menu);
        assert!(app.ui.show_preferences);
        app.ui.show_preferences = false;
        settle(app, menu);

        let before = check_bar(&bar);

        // ⌘1 goes from Window › Transport to Setup › Keyboard Shortcuts, which has none by default.
        give(app, "window.shortcuts", Some("Cmd+1"));
        settle(app, menu);
        assert_eq!(check_bar(&bar), before, "one item lost its key and one got it");
        let transport = app.ui.show_transport;
        assert!(press("1", 18, cmd), "⌘1 is Keyboard Shortcuts' key equivalent now");
        frame(app, menu);
        assert!(app.ui.show_shortcuts, "⌘1 opened Keyboard Shortcuts");
        assert_eq!(app.ui.show_transport, transport, "and left Transport alone");
        app.ui.show_shortcuts = false;
        settle(app, menu);

        // Another key in its place: ⌘1 is free again, and AppKit takes it for no item.
        give(app, "window.shortcuts", Some("Cmd+Alt+K"));
        settle(app, menu);
        check_bar(&bar);
        assert!(!press("1", 18, cmd), "no item has ⌘1");
        assert!(press("k", 40, cmd | alt), "⌥⌘K is Keyboard Shortcuts' key equivalent");
        frame(app, menu);
        assert!(app.ui.show_shortcuts, "⌥⌘K opened Keyboard Shortcuts");

        // While that window is open every key can be one to give: also ⌘X, whose item is disabled.
        app.engine.execute("edit.select_none", &json!({})).expect("nothing selected");
        settle(app, menu);
        press("x", 7, cmd);
        let (events, _) = frame(app, menu);
        assert_eq!(events.len(), 2, "⌘X reaches the window that asks for a key: {events:?}");
        app.ui.show_shortcuts = false;
        settle(app, menu);

        // A key that types text, and none: neither is a key equivalent.
        for shortcut in [Some("Shift+K"), None] {
            give(app, "window.shortcuts", shortcut);
            settle(app, menu);
            check_bar(&bar);
            assert!(!press("k", 40, cmd | alt), "no item has ⌥⌘K");
        }

        app.run("ui.shortcut", json!({"reset": true})).expect("the defaults");
        settle(app, menu);
        assert_eq!(check_bar(&bar), before, "every item has its default key again");
        assert!(press("1", 18, cmd), "⌘1 is Transport's again");
        frame(app, menu);
        assert_eq!(app.ui.show_transport, !transport, "⌘1 toggled Transport");
        press("1", 18, cmd);
        frame(app, menu);
    }

    /// With label text selected and nothing selected in the session, Edit › Copy is enabled and
    /// copies that text, by ⌘C (once, however long it is held) and by a click.
    fn label_text_copy(nsapp: &NSApplication, ctx: &egui::Context, app: &mut SoundApp, menu: &mut NativeMenu, edit: &NSMenu) {
        let bar = nsapp.mainMenu().expect("a main menu");
        let at = (0..edit.numberOfItems()).find(|&i| edit.itemAtIndex(i).is_some_and(|it| it.title().to_string() == "Copy")).expect("Edit › Copy");
        let copy = edit.itemAtIndex(at).expect("Edit › Copy");
        let label = std::cell::Cell::new(egui::Rect::NOTHING);
        // One frame in `main.rs`'s order with a label over the app; gives what it copied.
        let frame = |app: &mut SoundApp, menu: &mut NativeMenu, events: Vec<egui::Event>| {
            let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
            let mut raw = egui::RawInput { screen_rect: Some(rect), events, ..Default::default() };
            menu.raw_input(&mut raw);
            app.raw_input_hook(ctx, &mut raw);
            let mut out = ctx.run_ui(raw, |ui| {
                menu.process(app);
                app.logic(ui.ctx());
                menu.sync(app);
                app.ui(ui);
                let area = egui::Area::new(egui::Id::unique("native_menu_appkit label area")).order(egui::Order::Foreground);
                area.fixed_pos(egui::pos2(600.0, 400.0)).show(ui.ctx(), |ui| {
                    label.set(ui.add(egui::Label::new("Take 7").selectable(true)).rect);
                });
                menu.after_ui(app);
            });
            out.textures_delta.clear();
            let copied = |c| if let egui::OutputCommand::CopyText(text) = c { Some(text) } else { None };
            out.platform_output.commands.into_iter().filter_map(copied).collect::<Vec<_>>()
        };
        for _ in 0..3 {
            frame(app, menu, vec![]);
        }
        app.engine.execute("edit.select_none", &json!({})).expect("nothing selected");
        frames_until(
            || {
                frame(app, menu, vec![]);
            },
            || !copy.isEnabled(),
            "Copy never became disabled",
        );
        // Drag over the label's text.
        let (from, to) = (label.get().left_center() + egui::vec2(1.0, 0.0), label.get().right_center() - egui::vec2(1.0, 0.0));
        let button =
            |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        frame(app, menu, vec![egui::Event::PointerMoved(from)]);
        frame(app, menu, vec![button(from, true)]);
        frame(app, menu, vec![egui::Event::PointerMoved(to)]);
        frame(app, menu, vec![button(to, false)]);
        assert!(soundcraft_engine::cmd::has_range(&app.engine).is_err(), "nothing selected in the session");
        assert!(copy.isEnabled(), "selected label text enables Copy");

        let press = |repeat| bar.performKeyEquivalent(&dequeue(nsapp, &key_down("c", 8, NSEventModifierFlags::Command, repeat)));
        assert!(press(false), "⌘C is Edit › Copy's key equivalent");
        assert_eq!(frame(app, menu, vec![]), ["Take 7"], "⌘C copies the label's text");
        press(true);
        assert!(frame(app, menu, vec![]).is_empty(), "a held ⌘C copies once");
        dequeue(nsapp, &key_down("\r", 36, NSEventModifierFlags::empty(), false));
        edit.performActionForItemAtIndex(at);
        assert_eq!(frame(app, menu, vec![]), ["Take 7"], "a click on Copy copies the label's text");
    }

    /// A language switch relabels the items the bar already has: menu titles, items and the
    /// application menu's rows, and back again. A row with a live label keeps it rather than
    /// taking the translation of its static one.
    fn language_switch(nsapp: &NSApplication, app: &mut SoundApp, menu: &mut NativeMenu, frame: &Frame) {
        use soundcraft_ui_egui::localization::Language;
        let bar = nsapp.mainMenu().expect("a main menu");
        let find =
            |menu: &NSMenu, title: &str| (0..menu.numberOfItems()).filter_map(|i| menu.itemAtIndex(i)).find(|it| it.title().to_string() == title);
        let item = |menu: &NSMenu, title: &str| find(menu, title).unwrap_or_else(|| panic!("no {title}"));
        let app_menu = bar.itemAtIndex(0).and_then(|it| it.submenu()).expect("the application menu");
        let edit_title = item(&bar, "Edit");
        let edit = edit_title.submenu().expect("the Edit menu");
        let track = item(&bar, "Track").submenu().expect("the Track menu");

        // With only inactive tracks targeted, the row offers to make them active.
        let id = app.engine.session().tracks.first().expect("a demo track").id.0;
        app.engine.execute("edit.select", &json!({"tracks": [id]})).expect("a selected track");
        app.engine.execute("track.make_inactive", &json!({"inactive": true})).expect("an inactive track");
        frames_until(
            || {
                frame(app, menu);
            },
            || find(&track, "Make Active").is_some(),
            "no Make Active row",
        );
        let activate = item(&track, "Make Active");

        let mut rows = vec![(item(&edit, "Copy"), "Copy")];
        for title in ["Settings...", "Services", "Hide SoundCraft", "Hide Others", "Show All", "Quit SoundCraft"] {
            rows.push((item(&app_menu, title), title));
        }
        rows.push((edit_title.clone(), "Edit"));
        for language in [Language::German, Language::English] {
            app.ui.language = language;
            frames_until(
                || {
                    frame(app, menu);
                },
                || edit_title.title().to_string() == language.text("Edit"),
                &format!("the bar was never relabelled in {language:?}"),
            );
            for (row, source) in &rows {
                assert_eq!(row.title().to_string(), language.text(source), "{source} in {language:?}");
            }
            // Read in the frame that relabelled: a later sync would repair a wrong label.
            let title = activate.title().to_string();
            assert_ne!(title, language.text("Make Inactive"), "the row still makes the track active in {language:?}");
        }
    }

    let shown = check_bar(&bar);
    assert!(shown > 50, "only {shown} items show a shortcut");

    let submenu = |menu: &NSMenu, title: &str| -> Retained<NSMenu> {
        (0..menu.numberOfItems())
            .filter_map(|i| menu.itemAtIndex(i))
            .find(|it| it.title().to_string() == title)
            .and_then(|it| it.submenu())
            .unwrap_or_else(|| panic!("no {title} submenu"))
    };
    let index = |menu: &NSMenu, title: &str| -> isize {
        (0..menu.numberOfItems())
            .find(|&i| menu.itemAtIndex(i).is_some_and(|it| it.title().to_string() == title))
            .unwrap_or_else(|| panic!("no {title}"))
    };
    let edit = submenu(&bar, "Edit");
    let copy = edit.itemAtIndex(index(&edit, "Copy")).expect("Edit › Copy");
    assert_eq!((copy.keyEquivalent().to_string().as_str(), copy.keyEquivalentModifierMask()), ("c", NSEventModifierFlags::Command), "⌘C");
    let app_menu = submenu(&bar, "SoundCraft");
    let quit = app_menu.itemAtIndex(index(&app_menu, "Quit SoundCraft")).expect("Quit");
    assert_eq!(quit.keyEquivalent().to_string(), "q", "⌘Q");
    let hide = app_menu.itemAtIndex(index(&app_menu, "Hide SoundCraft")).expect("Hide");
    assert!(hide.keyEquivalent().to_string().is_empty(), "⌘H stays Heal Separation");

    let dequeue = |event: &NSEvent| dequeue(&nsapp, event);
    let other = || {
        NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
            NSEventType::ApplicationDefined,
            NSPoint::new(0.0, 0.0),
            NSEventModifierFlags::empty(),
            0.0,
            0,
            None,
            NSEventSubtype::ApplicationActivated.0,
            0,
            0,
        )
        .expect("an application-defined event")
    };
    // One frame as the desktop app runs it (`main.rs`): the menu's input first, then the app's.
    let frame = |app: &mut SoundApp, menu: &mut NativeMenu| {
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
        let mut raw = egui::RawInput { screen_rect: Some(rect), ..Default::default() };
        menu.raw_input(&mut raw);
        let events = raw.events.clone();
        app.raw_input_hook(&ctx, &mut raw);
        let mut out = ctx.run_ui(raw, |ui| {
            menu.process(app);
            app.logic(ui.ctx());
            menu.sync(app);
            app.ui(ui);
            menu.after_ui(app);
        });
        out.textures_delta.clear();
        let commands = out.viewport_output.remove(&egui::ViewportId::ROOT).map(|v| v.commands).unwrap_or_default();
        (events, commands)
    };
    for _ in 0..4 {
        frame(&mut app, &mut menu);
    }

    // A key equivalent: ⌘1 (Window › Transport) reaches egui as the ⌘1 press and its release, and
    // the shortcut toggles the Transport window once (a click as well would toggle it back).
    let transport = app.ui.show_transport;
    let cmd_1 = |repeat| key_down("1", 18, NSEventModifierFlags::Command, repeat);
    assert!(bar.performKeyEquivalent(&dequeue(&cmd_1(false))), "⌘1 is Window › Transport's key equivalent");
    let (events, _) = frame(&mut app, &mut menu);
    let keys: Vec<_> = events
        .iter()
        .filter_map(|e| if let egui::Event::Key { key, pressed, modifiers, .. } = e { Some((*key, *pressed, modifiers.mac_cmd)) } else { None })
        .collect();
    assert_eq!(keys, [(egui::Key::Num1, true, true), (egui::Key::Num1, false, true)], "the key press and its release: {events:?}");
    assert_eq!(app.ui.show_transport, !transport, "⌘1 toggled Transport once");

    // Pressed again it runs again: egui saw the first press released.
    assert!(bar.performKeyEquivalent(&dequeue(&cmd_1(false))));
    frame(&mut app, &mut menu);
    assert_eq!(app.ui.show_transport, transport, "the second ⌘1 toggled Transport back");

    // An auto-repeat of a held key equivalent is dropped, as egui's own key repeats are.
    assert!(bar.performKeyEquivalent(&dequeue(&cmd_1(true))));
    let (events, _) = frame(&mut app, &mut menu);
    assert!(events.is_empty(), "a repeat adds nothing: {events:?}");
    assert_eq!(app.ui.show_transport, transport);

    // A click: Window › Transport chosen with the mouse runs the command.
    let window = submenu(&bar, "Window");
    let at = index(&window, "Transport");
    dequeue(&other());
    window.performActionForItemAtIndex(at);
    let (events, _) = frame(&mut app, &mut menu);
    assert!(events.is_empty(), "a click is no key press: {events:?}");
    assert_eq!(app.ui.show_transport, !transport, "the click toggled Transport");

    // Return inside the open menu is a key-down without ⌘: still a click.
    dequeue(&key_down("\r", 36, NSEventModifierFlags::empty(), false));
    window.performActionForItemAtIndex(at);
    let (events, _) = frame(&mut app, &mut menu);
    assert!(events.is_empty(), "Return in the menu is a click: {events:?}");
    assert_eq!(app.ui.show_transport, transport, "Return on Transport toggled it");

    // Return with ⌘ held chooses the item too, but it is not the item's key (⌘1): a click, not the
    // press and release of ⌘1 (or of ⌘S, were it another item's letter).
    dequeue(&key_down("\r", 36, NSEventModifierFlags::Command, false));
    window.performActionForItemAtIndex(at);
    let (events, _) = frame(&mut app, &mut menu);
    assert!(events.is_empty(), "⌘Return in the menu is a click: {events:?}");
    assert_eq!(app.ui.show_transport, !transport, "⌘Return on Transport toggled it once");
    dequeue(&key_down("\r", 36, NSEventModifierFlags::Control, false));
    window.performActionForItemAtIndex(at);
    let (events, _) = frame(&mut app, &mut menu);
    assert!(events.is_empty(), "⌃Return in the menu is a click: {events:?}");
    assert_eq!(app.ui.show_transport, transport, "⌃Return on Transport toggled it once");

    changed_shortcuts(&nsapp, &mut app, &mut menu, &frame);
    clip_keys(&nsapp, &mut app, &mut menu, &edit, &frame);
    text_field_keys(&nsapp, &ctx, &mut app, &mut menu, &edit);
    label_text_copy(&nsapp, &ctx, &mut app, &mut menu, &edit);
    language_switch(&nsapp, &mut app, &mut menu, &frame);

    println!("native_menu_appkit: ok");
}
