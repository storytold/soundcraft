//! The macOS menu bar of a window that was opened again still answers.
#[cfg(target_os = "macos")]
#[allow(dead_code)]
#[path = "../src/native_menu.rs"]
mod native_menu;

#[cfg(target_os = "macos")]
fn main() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;
    use soundcraft_ui_egui::{Services, SoundApp};
    let mtm = MainThreadMarker::new().unwrap();
    let click_quit = || {
        let bar = NSApplication::sharedApplication(mtm).mainMenu().unwrap();
        let menu = bar.itemAtIndex(0).unwrap().submenu().unwrap();
        let quit = (0..menu.numberOfItems()).find(|&i| menu.itemAtIndex(i).unwrap().title().to_string() == "Quit SoundCraft").unwrap();
        menu.performActionForItemAtIndex(quit);
    };
    let mut answered = Vec::new();
    for _window in 0..3 {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let others = std::sync::Arc::new(native_menu::OtherViewports::default());
        let mut menu = native_menu::NativeMenu::new(&app, &egui::Context::default(), others).unwrap();
        click_quit();
        menu.process(&mut app);
        answered.push(app.quit_requested);
    }
    println!("answered: {answered:?}");
    assert_eq!(answered, [true, true, true]);
}

#[cfg(not(target_os = "macos"))]
fn main() {}
