use super::*;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpStream};

fn app() -> (SoundApp, egui::Context) {
    let mut app = SoundApp::new(orion_engine::demo::demo_engine(), None, crate::Services::default());
    app.allow_phones();
    app.ui.phones = Settings { on: true, port: 0, phones: Vec::new() };
    app.phone.open = true;
    let ctx = egui::Context::default();
    frame(&mut app, &ctx);
    assert_eq!(app.phone.trouble, None);
    (app, ctx)
}

fn frame(app: &mut SoundApp, ctx: &egui::Context) {
    app.uptime += 0.1;
    step(app, ctx);
    surface::step(app, ctx);
    show(app, ctx);
}

fn port(app: &SoundApp) -> u16 {
    app.phone.server.as_ref().unwrap().port
}

fn code(app: &SoundApp) -> String {
    lock(&app.phone.server.as_ref().unwrap().shared.pairing).code.clone().unwrap()
}

/// The whole answer to one request.
fn say(port: u16, method: &str, path: &str, head: &str, body: &str) -> String {
    let host = format!("Host: 127.0.0.1:{port}\r\n");
    raw(port, &format!("{method} {path} HTTP/1.1\r\n{host}{head}Content-Length: {}\r\n\r\n{body}", body.len()))
}

fn raw(port: u16, request: &str) -> String {
    let mut to = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    to.write_all(request.as_bytes()).unwrap();
    to.shutdown(std::net::Shutdown::Write).unwrap();
    let mut out = Vec::new();
    let _ = to.read_to_end(&mut out);
    String::from_utf8_lossy(&out).into_owned()
}

fn pair(port: u16, code: &str) -> Option<String> {
    let answer = say(port, "POST", "/pair", "X-Orion: 1\r\n", &json!({"code": code, "name": "iPhone"}).to_string());
    answer.lines().find_map(|l| l.strip_prefix("Set-Cookie: ")).map(|c| c.split(';').next().unwrap().to_owned())
}

fn ask(app: &mut SoundApp, ctx: &egui::Context, cookie: &str, asked: &Value) {
    let answer = say(port(app), "POST", "/do", &format!("X-Orion: 1\r\nCookie: {cookie}\r\n"), &asked.to_string());
    assert!(answer.starts_with("HTTP/1.1 200"), "{asked}: {answer}");
    frame(app, ctx);
}

fn first(app: &SoundApp) -> orion_model::Track {
    app.engine.session().tracks[0].clone()
}

#[test]
fn it_stays_shut_until_it_is_turned_on() {
    let mut app = SoundApp::new(orion_engine::demo::demo_engine(), None, crate::Services::default());
    app.allow_phones();
    let ctx = egui::Context::default();
    frame(&mut app, &ctx);
    assert!(app.phone.server.is_none() && !Settings::default().on);
    app.ui.phones = Settings { on: true, port: 0, phones: Vec::new() };
    frame(&mut app, &ctx);
    let port = port(&app);
    assert!(say(port, "GET", "/", "", "").contains("page.js"));
    // The code counts only while the window that shows it is open.
    assert_eq!(lock(&app.phone.server.as_ref().unwrap().shared.pairing).code, None);
    app.ui.phones.on = false;
    frame(&mut app, &ctx);
    std::thread::sleep(std::time::Duration::from_millis(150));
    assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err(), "off is off");
}

#[test]
fn only_a_paired_phone_moves_anything() {
    let (mut app, ctx) = app();
    let port = port(&app);
    let id = first(&app).id.0;
    let mute = json!([{"do": "mute", "track": id, "value": true}]).to_string();
    for cookie in ["", "Cookie: orion_phone=\r\n", "Cookie: orion_phone=abc\r\n"] {
        let head = format!("X-Orion: 1\r\n{cookie}");
        assert!(say(port, "POST", "/do", &head, &mute).starts_with("HTTP/1.1 401"));
        assert!(say(port, "GET", "/events", &head, "").starts_with("HTTP/1.1 401"));
    }
    let old = code(&app);
    let cookie = pair(port, &old).unwrap();
    assert_eq!(pair(port, &old), None, "each code pairs one phone");
    frame(&mut app, &ctx);
    assert_eq!(app.ui.phones.phones.len(), 1);
    assert!(!cookie.contains(&app.ui.phones.phones[0].token), "the settings hold a hash only");
    // Another site's page can neither send the header nor use another name for this computer.
    let head = format!("Cookie: {cookie}\r\n");
    assert!(say(port, "POST", "/do", &head, &mute).starts_with("HTTP/1.1 404"));
    let rebound = format!("GET / HTTP/1.1\r\nHost: evil.example:{port}\r\n\r\n");
    assert!(raw(port, &rebound).starts_with("HTTP/1.1 421"));
    frame(&mut app, &ctx);
    assert!(!first(&app).mixer.mute);
    ask(&mut app, &ctx, &cookie, &serde_json::from_str(&mute).unwrap());
    assert!(first(&app).mixer.mute);
    // Taken off the list, it is out.
    forget(&mut app, |_| true);
    assert!(say(port, "POST", "/do", &format!("X-Orion: 1\r\n{head}"), &mute).starts_with("HTTP/1.1 401"));
}

#[test]
fn the_code_changes_after_wrong_tries() {
    let (app, _) = app();
    let right = code(&app);
    let wrong = if right == "000000" { "000001" } else { "000000" };
    for _ in 0..5 {
        assert_eq!(pair(port(&app), wrong), None);
    }
    assert_ne!(code(&app), right);
}

#[test]
fn nothing_but_the_mixer_can_be_asked_for() {
    let (mut app, ctx) = app();
    let port = port(&app);
    let cookie = pair(port, &code(&app)).unwrap();
    let head = format!("X-Orion: 1\r\nCookie: {cookie}\r\n");
    for asked in [json!([{"do": "file.open", "path": "x"}]), json!([{"do": "run", "id": "file.quit"}]), json!({"do": "play"}), json!("x")] {
        assert!(say(port, "POST", "/do", &head, &asked.to_string()).starts_with("HTTP/1.1 400"), "{asked}");
    }
    let long = format!("POST /do HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{head}Content-Length: 99999999\r\n\r\n");
    assert_eq!(raw(port, &long), "", "hung up on");
    assert_eq!(raw(port, &"x".repeat(40_000)), "");
    // Tracks and slots that aren't there change nothing.
    let before = app.engine.revision;
    let on = json!({"is": "send", "track": 999_999, "slot": 88});
    ask(
        &mut app,
        &ctx,
        &cookie,
        &json!([{"do": "hold", "finger": 0, "on": on}, {"do": "move", "finger": 0, "way": 0.5}, {"do": "reset", "on": on},
        {"do": "insert", "track": 1, "slot": 77, "value": true}, {"do": "mute", "track": 999_999, "value": true}]),
    );
    assert_eq!(app.engine.revision, before);
}

#[test]
fn fingers_ride_faders_in_one_undo_step() {
    let (mut app, ctx) = app();
    let cookie = pair(port(&app), &code(&app)).unwrap();
    let (a, b) = (app.engine.session().tracks[0].id, app.engine.session().tracks[1].id);
    let was = first(&app).mixer.volume_db;
    let hold = |finger: u8, id: TrackId| json!({"do": "hold", "finger": finger, "on": {"is": "volume", "track": id.0}});
    ask(&mut app, &ctx, &cookie, &json!([hold(0, a), hold(1, b)]));
    assert!(app.surface.holds() && app.surface.holds_volume(a) && app.surface.holds_volume(b));
    for db in [-6.0f32, -12.0, -18.0] {
        ask(&mut app, &ctx, &cookie, &json!([{"do": "move", "finger": 0, "way": mcu::way(db)}, {"do": "move", "finger": 1, "way": 0.0}]));
    }
    assert!((first(&app).mixer.volume_db + 18.0).abs() < 0.1);
    assert!(app.engine.session().tracks[1].mixer.volume_db < -100.0);
    ask(&mut app, &ctx, &cookie, &json!([{"do": "drop", "finger": 0}]));
    assert!(!app.surface.holds_volume(a) && app.surface.holds_volume(b));
    // A phone that went out of reach lets go.
    app.uptime += 5.0;
    frame(&mut app, &ctx);
    assert!(!app.surface.holds());
    ask(&mut app, &ctx, &cookie, &json!([{"do": "reset", "on": {"is": "volume", "track": a.0}}]));
    assert_eq!(first(&app).mixer.volume_db, 0.0);
    let steps = (0..10).take_while(|_| app.run("edit.undo", json!({})).is_ok()).count();
    assert!((1..=3).contains(&steps), "one step for each fader and the reset, not {steps}");
    assert!((first(&app).mixer.volume_db - was).abs() < 0.01);
}

#[test]
fn a_phone_is_told_what_the_mixer_shows() {
    let (mut app, ctx) = app();
    let port = port(&app);
    let cookie = pair(port, &code(&app)).unwrap();
    let mut to = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    to.set_read_timeout(Some(std::time::Duration::from_millis(400))).unwrap();
    write!(to, "GET /events HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\n\r\n").unwrap();
    let mut heard = |app: &mut SoundApp| {
        std::thread::sleep(std::time::Duration::from_millis(100));
        frame(app, &ctx);
        let (mut all, mut part) = (Vec::new(), [0; 65_536]);
        while let Ok(n @ 1..) = to.read(&mut part) {
            all.extend_from_slice(&part[..n]);
        }
        String::from_utf8(all).unwrap()
    };
    let name = first(&app).name;
    let start = heard(&mut app);
    assert!(start.contains("event: s\ndata: ") && start.contains(&name) && start.contains("event: m\ndata: "), "{start}");
    assert!(!heard(&mut app).contains("event: s"), "only what changed");
    let id = first(&app).id;
    app.run("track.rename", json!({"track": id.0, "name": "Voix\n\"é\""})).unwrap();
    let after = heard(&mut app);
    let state = after.lines().find_map(|l| l.strip_prefix("data: ").filter(|d| d.contains("tracks"))).unwrap();
    let state: Value = serde_json::from_str(state).unwrap();
    assert_eq!(state["tracks"][0]["name"], json!(first(&app).name));
}

/// Marie's headphones, and her phone's cookie.
fn marie(app: &mut SoundApp, ctx: &egui::Context) -> (u64, String) {
    let mix = app.run("mix.headphones_new", json!({"name": "Marie"})).unwrap()["track"].as_u64().unwrap();
    run(app, &json!({"whose": "Marie"})).unwrap();
    frame(app, ctx);
    let cookie = pair(port(app), &code(app)).unwrap();
    frame(app, ctx);
    assert_eq!(app.ui.phones.phones.last().unwrap().headphones.as_deref(), Some("Marie"));
    (mix, cookie)
}

fn in_mix(app: &SoundApp, track: TrackId, mix: u64) -> Option<orion_model::SendSlot> {
    let s = app.engine.session();
    let t = s.track(track)?;
    t.mixer.sends.get(orion_engine::headphones::send_slot(t, s.track(TrackId(mix))?)?)?.clone()
}

#[test]
fn a_musicians_phone_sets_their_own_headphones_and_nothing_else() {
    let (mut app, ctx) = app();
    let (mix, cookie) = marie(&mut app, &ctx);
    let id = first(&app).id;
    let before = app.engine.session_arc();
    let steps = app.engine.undo_history().len();
    let console = json!([{"do": "solo", "track": id.0, "value": true}, {"do": "arm", "track": id.0, "value": true}, {"do": "play"}, {"do": "record"},
        {"do": "insert", "track": id.0, "slot": 0, "value": false}, {"do": "hold", "finger": 3, "on": {"is": "send", "track": id.0, "slot": 0}},
        {"do": "move", "finger": 3, "way": 0.0}, {"do": "clear_solos"}]);
    ask(&mut app, &ctx, &cookie, &console);
    assert_eq!(app.engine.session().tracks, before.tracks);
    assert!(!app.is_playing() && !app.engine.transport.recording);
    let hold = |on: Value, db: f32| json!([{"do": "hold", "finger": 0, "on": on}, {"do": "move", "finger": 0, "way": mcu::way(db)}, {"do": "drop", "finger": 0}]);
    ask(&mut app, &ctx, &cookie, &hold(json!({"is": "volume", "track": id.0}), -12.0));
    ask(&mut app, &ctx, &cookie, &hold(json!({"is": "volume", "track": mix}), -20.0));
    ask(&mut app, &ctx, &cookie, &hold(json!({"is": "volume", "track": 0}), -5.0));
    ask(&mut app, &ctx, &cookie, &json!([{"do": "mute", "track": id.0, "value": true}]));
    let send = in_mix(&app, id, mix).unwrap();
    assert!((send.level_db + 12.0).abs() < 0.1 && send.mute);
    let own = app.engine.session().track(TrackId(mix)).unwrap().mixer.clone();
    assert!((own.volume_db + 20.0).abs() < 0.1 && (own.headphones.unwrap().click_db + 5.0).abs() < 0.1);
    let main = |s: &orion_model::Session| (s.track(id).unwrap().mixer.volume_db, s.track(id).unwrap().mixer.mute);
    assert_eq!(main(app.engine.session()), main(&before), "the main mix is the engineer's");
    assert_eq!(app.engine.undo_history().len(), steps);
}

#[test]
fn a_musicians_page_shows_their_mix_and_follows_the_session() {
    let (mut app, ctx) = app();
    let (mix, cookie) = marie(&mut app, &ctx);
    let (state, meters) = musician::show(&app, "Marie");
    let strips = state["tracks"].as_array().unwrap().clone();
    assert_eq!(strips.len(), meters["loud"].as_array().unwrap().len());
    assert_eq!((strips.last().unwrap()["id"].as_u64(), strips.last().unwrap()["master"].as_bool()), (Some(mix), Some(true)));
    assert!(strips.iter().all(|s| s["solo"].is_null() && s["arm"].is_null() && s["inserts"] == json!([])));
    // A track made later is in the headphones at once; one that was taken out stays out.
    let gone = first(&app).id;
    let slot = orion_engine::headphones::send_slot(&first(&app), app.engine.session().track(TrackId(mix)).unwrap()).unwrap();
    app.run("mix.send_remove", json!({"track": gone.0, "slot": slot})).unwrap();
    frame(&mut app, &ctx);
    let late = TrackId(app.run("track.new", json!({"name": "Overdub"})).unwrap()["tracks"][0].as_u64().unwrap());
    frame(&mut app, &ctx);
    assert!(in_mix(&app, late, mix).is_some() && in_mix(&app, gone, mix).is_none());
    // The mix gets another name: the phone goes on with it.
    app.run("track.rename", json!({"track": mix, "name": "Marie-Lou"})).unwrap();
    frame(&mut app, &ctx);
    assert_eq!(app.ui.phones.phones[0].headphones.as_deref(), Some("Marie-Lou"));
    ask(&mut app, &ctx, &cookie, &json!([{"do": "mute", "track": mix, "value": true}]));
    assert!(app.engine.session().track(TrackId(mix)).unwrap().mixer.mute);
    // Without the mix the phone shows nothing, and above all not the console.
    app.run("mix.headphones_delete", json!({"track": mix})).unwrap();
    frame(&mut app, &ctx);
    let (state, _) = musician::show(&app, "Marie-Lou");
    assert_eq!((state["missing"].as_bool(), state["tracks"].as_array().unwrap().len()), (Some(true), 0));
    ask(&mut app, &ctx, &cookie, &json!([{"do": "mute", "track": late.0, "value": true}]));
    assert!(!app.engine.session().track(late).unwrap().mixer.mute);
}

#[test]
fn a_new_code_changes_what_a_phone_opens() {
    let (mut app, ctx) = app();
    let port = port(&app);
    let old = pair(port, &code(&app)).unwrap();
    app.run("mix.headphones_new", json!({"name": "Marie"})).unwrap();
    let before = code(&app);
    run(&mut app, &json!({"whose": "Marie"})).unwrap();
    frame(&mut app, &ctx);
    assert_ne!(code(&app), before, "a code opens one thing only");
    let body = json!({"code": code(&app), "name": "iPhone"}).to_string();
    let answer = say(port, "POST", "/pair", &format!("X-Orion: 1\r\nCookie: {old}\r\n"), &body);
    assert!(answer.contains("Set-Cookie"));
    frame(&mut app, &ctx);
    let phones = &app.ui.phones.phones;
    assert_eq!((phones.len(), phones[0].headphones.as_deref()), (1, Some("Marie")));
    assert!(run(&mut app, &json!({"whose": "Nobody"})).is_err());
}
