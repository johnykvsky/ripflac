//! Uses the window like a person would. No display is needed.
//! Set `RIPFLAC_SCREENSHOTS` to a folder to get pictures.

use super::*;
use crate::disc::SECTOR;
use crate::disc::sim::noise;
use crate::disc::tests::toc;
use crate::net::accuraterip::Match;
use crate::net::musicbrainz::Title;
use crate::rip::checksum;
use crate::rip::job::Kind;
use crate::rip::offset::Candidate;
use crate::rip::read::Doubt;
use eframe::App as _;
use eframe::egui::{self, Key, Modifiers, accesskit::Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use std::cell::RefCell;
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

/// The app in a test window. It is there from the first frame on.
///
/// `build_eframe` of `egui_kittest` would do the same, but it turns accesskit on, and
/// that brings in zbus 5.
struct TestApp(Option<App>);

impl std::ops::Deref for TestApp {
    type Target = App;
    fn deref(&self) -> &App {
        self.0.as_ref().unwrap()
    }
}

impl std::ops::DerefMut for TestApp {
    fn deref_mut(&mut self) -> &mut App {
        self.0.as_mut().unwrap()
    }
}

type Window = Harness<'static, TestApp>;

/// Nothing in the tests goes to the internet.
const CONFIG: &str = "look = \"dark\"\n[network]\nmusicbrainz = false\ncover_art = false\naccuraterip = false\nctdb = false\n";

fn start_with(dir: &Path, open: Option<Source>, drives: Vec<Drive>, size: [f32; 2]) -> Window {
    let config = dir.join("config.toml");
    if !config.exists() {
        let folder = format!("[output]\nfolder = \"{}\"\n", dir.join("music").display());
        fs::write(&config, format!("{CONFIG}{folder}")).unwrap();
    }
    let setup = Setup {
        config,
        state: dir.join("state.toml"),
        drives,
        open,
        follow_theme: false,
    };
    let made = Rc::new(RefCell::new(None));
    let new = made.clone();
    let mut frame = eframe::Frame::_new_kittest();
    let mut window = Harness::builder()
        .with_size(size)
        .with_context_setup(move |ctx| *new.borrow_mut() = Some(App::new(ctx, setup)))
        .build_ui_state(
            move |ui, app: &mut TestApp| {
                let app = app.0.get_or_insert_with(|| made.take().unwrap());
                app.logic(ui, &mut frame);
                // The whole window, as in the real one: `ui` has a margin.
                let window = egui::UiBuilder::new().max_rect(ui.ctx().viewport_rect());
                let mut root = egui::Ui::new(ui.ctx().clone(), egui::Id::unique("window"), window);
                app.ui(&mut root, &mut frame);
            },
            TestApp(None),
        );
    window.run_steps(3);
    window
}

fn start(dir: &Path, open: Option<Source>) -> Window {
    start_with(dir, open, Vec::new(), [1100.0, 760.0])
}

/// Two tracks, 4 seconds.
fn image(dir: &Path) -> (Source, Vec<u8>) {
    let audio = noise(300 * SECTOR, 5);
    fs::write(dir.join("a.bin"), &audio).unwrap();
    let sheet = "FILE \"a.bin\" BINARY\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n\
        TRACK 02 AUDIO\nINDEX 00 00:01:20\nINDEX 01 00:02:00\n";
    let cue = dir.join("a.cue");
    fs::write(&cue, sheet).unwrap();
    (Source::Image(cue), audio)
}

/// Waits for background work, however slow the machine is.
fn wait_until(window: &mut Window, what: &str, ready: impl Fn(&App) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ready(window.state()) {
        assert!(Instant::now() < deadline, "never {what}");
        std::thread::sleep(Duration::from_millis(5));
        window.step();
    }
    // Let the layout settle, so that clicks land where things are.
    window.run_steps(3);
}

fn click(window: &mut Window, label: &str) {
    window.get_by_label(label).click();
    window.run_steps(3);
}

fn type_into(window: &mut Window, label: &str, text: &str) {
    // A column can have the same name.
    let field = |window: &Window| window.get_by_role_and_label(Role::TextInput, label).focus();
    field(window);
    window.run_steps(2);
    window
        .get_by_role_and_label(Role::TextInput, label)
        .type_text(text);
    window.run_steps(2);
}

fn screenshot(window: &mut Window, name: &str) {
    if let Some(folder) = std::env::var_os("RIPFLAC_SCREENSHOTS") {
        let image = window.render().unwrap();
        image.save(Path::new(&folder).join(name)).unwrap();
    }
}

#[test]
fn the_version_is_on_the_screen() {
    let dir = tempfile::tempdir().unwrap();
    let mut window = start(dir.path(), None);
    assert_eq!(VERSION, "ripflac 0.0.2");
    assert!(window.query_by_label(VERSION).is_some());
    assert!(window.query_by_label("No disc").is_some());
    screenshot(&mut window, "empty.png");
    click(&mut window, "About");
    screenshot(&mut window, "about.png");
    window.key_press(Key::Escape);
    window.run_steps(3);
    assert!(window.state().dialog.is_none());
}

/// From the image to the finished files, with nothing but the window.
#[test]
fn rips_an_image() {
    let dir = tempfile::tempdir().unwrap();
    let (source, audio) = image(dir.path());
    let mut window = start(dir.path(), Some(source));
    wait_until(&mut window, "loaded", |app| app.loaded.is_some());
    type_into(&mut window, "Album", "Żółć");
    type_into(&mut window, "Artist", "Somebody");
    type_into(&mut window, "Title of track 2", "Second");
    click(&mut window, "Rip");
    wait_until(&mut window, "ripped", |app| app.task.is_none());
    let notice = window.state().notice.as_ref().unwrap();
    assert!(notice.mood == Mood::Good, "{}", notice.text);
    let folder = dir.path().join("music/Somebody/Żółć");
    assert_eq!(notice.folder.as_ref(), Some(&folder));
    for name in [
        "01 - Track 01.flac",
        "02 - Second.flac",
        "Żółć.cue",
        "Żółć.log",
    ] {
        assert!(folder.join(name).exists(), "{name}");
    }
    let reports = &window.state().loaded.as_ref().unwrap().reports;
    assert_eq!(reports[1][0].crc, checksum::crc(&audio[150 * SECTOR..]));
    assert_eq!(window.query_all_by_label_contains("Copied").count(), 2);

    // The same again: asks first, and Enter keeps the files.
    let old = fs::metadata(folder.join("02 - Second.flac"))
        .unwrap()
        .modified()
        .unwrap();
    window.key_press_modifiers(Modifiers::COMMAND, Key::R);
    window.step();
    wait_until(&mut window, "asked", |app| app.dialog.is_some());
    assert!(window.query_by_label("Replace the files?").is_some());
    window.key_press(Key::Enter);
    window.run_steps(3);
    assert!(window.state().is_idle());
    assert_eq!(
        fs::metadata(folder.join("02 - Second.flac"))
            .unwrap()
            .modified()
            .unwrap(),
        old
    );

    click(&mut window, "Rip");
    wait_until(&mut window, "asked", |app| app.dialog.is_some());
    click(&mut window, "Replace files");
    wait_until(&mut window, "ripped", |app| app.task.is_none());
    assert!(window.state().notice.as_ref().unwrap().mood == Mood::Good);
    assert!(
        fs::metadata(folder.join("02 - Second.flac"))
            .unwrap()
            .modified()
            .unwrap()
            > old
    );
}

#[test]
fn tells_why_an_image_cannot_be_opened() {
    let dir = tempfile::tempdir().unwrap();
    let mut window = start(dir.path(), Some(Source::Image("/nowhere/x.cue".into())));
    wait_until(&mut window, "failed", |app| app.notice.is_some());
    assert!(
        window
            .query_by_label_contains("Cannot open /nowhere/x.cue")
            .is_some()
    );
    click(&mut window, "Hide the message");
    assert!(window.state().notice.is_none());
}

fn drive() -> Drive {
    Drive {
        path: "/dev/sr9".into(),
        name: "PIONEER BD-RW BDR-209D".into(),
    }
}

/// A picture that belongs to nobody: rings of light, like a disc.
fn cover() -> Covers {
    let size = 300;
    let image = image::RgbImage::from_fn(size, size, |x, y| {
        let (x, y) = (x as f32 / size as f32 - 0.5, y as f32 / size as f32 - 0.62);
        let far = (x * x + y * y).sqrt();
        let ring = (far * 46.0).sin() * 0.5 + 0.5;
        let glow = (1.0 - far * 1.3).max(0.0);
        image::Rgb([
            (40.0 + 200.0 * glow * ring) as u8,
            (30.0 + 95.0 * glow * ring) as u8,
            (75.0 + 90.0 * (1.0 - glow)) as u8,
        ])
    });
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.png");
    image.save(&path).unwrap();
    Covers::from_file(&path)
}

/// An invented album from an invented drive.
fn album(window: &mut Window) {
    let titles = [
        "Harbour Lights",
        "Slow Tide",
        "Copper Wire",
        "The Long Way Down",
        "Paper Boats",
        "Northern Line",
        "Static",
        "Glasshouse",
        "Low Sun",
        "Undertow",
        "Last Ferry Home",
    ];
    let starts: Vec<i32> = (0..11)
        .map(|i| 33 + i * 17_890 + (i * i) % 7 * 700)
        .collect();
    let toc = toc(1, &starts, 200_100);
    let release = |id: &str, date: &str, country: &str| Release {
        id: id.into(),
        title: "Night Ferry".into(),
        artist: "The Example Quartet".into(),
        date: date.into(),
        country: country.into(),
        label: "Sample Records".into(),
        catalog_number: "SR 1042".into(),
        disc: 1,
        discs: 1,
        tracks: titles
            .iter()
            .map(|title| Title {
                title: (*title).into(),
                artist: "The Example Quartet".into(),
                ..Title::default()
            })
            .collect(),
        is_exact: true,
        ..Release::default()
    };
    let gaps = starts.iter().enumerate().map(|(i, s)| match i {
        0 => Some(0),
        i if i % 4 == 3 => None,
        i => Some(s - 100 - i as i32 * 13),
    });
    let disc = Disc {
        name: "PIONEER - BD-RW BDR-209D 1.30".into(),
        is_drive: true,
        gaps: gaps.collect(),
        catalog: None,
        isrcs: vec![None; 11],
        toc,
    };
    let app = window.state_mut();
    app.change_config(|c| {
        c.drives.insert(
            drive().name,
            DriveConfig {
                offset: Some(667),
                ..DriveConfig::default()
            },
        );
    });
    let mut loaded = Loaded::new(Source::Drive(drive()), disc, Gap::Auto);
    loaded.releases = Found::Yes(vec![
        release("a", "1998-04-20", "GB"),
        release("b", "2011", "US"),
    ]);
    loaded.accuraterip = Found::Yes(accuraterip::Database(vec![Vec::new(); 11]));
    loaded.ctdb = Found::Yes(ctdb::Database::default());
    loaded.album.genre = "Jazz".into();
    app.loaded = Some(loaded);
    app.choose_release(0);
    app.set_covers(cover());
    window.run_steps(3);
}

fn report(index: usize) -> TrackReport {
    TrackReport {
        index,
        kind: Kind::Track,
        doubts: Vec::new(),
        repaired: 0,
        passes: 1,
        filled: 0,
        crc: 0x1234_abcd,
        sums: checksum::AccurateRip::default(),
        accuraterip: Some(Match::Exact {
            confidence: 87 - index as u32 * 3,
            version: 2,
        }),
        ctdb: Some(ctdb::Match {
            confidence: 214,
            total: 220,
        }),
        hdcd: Some(false),
        gain: None,
        files: Vec::new(),
    }
}

/// A rip that goes on until the sender says otherwise.
fn pretend_to_rip(window: &mut Window) -> Sender<Message> {
    let (sender, receiver) = channel();
    window.state_mut().task = Some(Task {
        receiver,
        cancel: Arc::default(),
        is_rip: true,
        what: "Preparing",
        progress: None,
        started: Instant::now(),
    });
    sender
        .send(Message::Rip(Event::Step(0, "Reading")))
        .unwrap();
    for index in 0..4 {
        let mut report = report(index);
        match index {
            1 => {
                report.accuraterip = Some(Match::Different { known: 87 });
                report.ctdb = None;
                report.doubts = vec![(4711, Doubt::Unsure), (4712, Doubt::Unreadable)];
            }
            2 => (report.accuraterip, report.ctdb, report.passes) = (Some(Match::Unknown), None, 2),
            _ => {}
        }
        sender.send(Message::Rip(Event::Track(report))).unwrap();
    }
    sender
        .send(Message::Rip(Event::Step(4, "Reading")))
        .unwrap();
    sender.send(Message::Rip(Event::Progress(0.41))).unwrap();
    window.run_steps(4);
    sender
}

#[test]
fn shows_how_sure_every_track_is() {
    let dir = tempfile::tempdir().unwrap();
    let mut window = start_with(dir.path(), None, vec![drive()], [1100.0, 760.0]);
    album(&mut window);
    screenshot(&mut window, "loaded.png");
    let _sender = pretend_to_rip(&mut window);
    for text in [
        "AccurateRip 87 · CTDB 214",
        "2 doubtful sectors",
        "Read twice, same result",
    ] {
        assert!(window.query_by_label_contains(text).is_some(), "{text}");
    }
    assert!(window.query_by_label("Track 5: Reading").is_some());
    assert!(window.query_by_label("Offset +667").is_some());
    screenshot(&mut window, "dark.png");
    window.state_mut().change_config(|c| c.look = Look::Light);
    window.run_steps(3);
    screenshot(&mut window, "light.png");
}

#[test]
fn fits_into_a_small_window() {
    let dir = tempfile::tempdir().unwrap();
    let mut window = start_with(dir.path(), None, vec![drive()], [900.0, 600.0]);
    album(&mut window);
    let sender = pretend_to_rip(&mut window);
    let failed = Report {
        started: std::time::SystemTime::now(),
        outcome: Outcome::Failed(String::new()),
        tracks: Vec::new(),
        album_gain: None,
        notes: Vec::new(),
        folders: vec![dir.path().into()],
    };
    let text = "FAILED after 4 of 11 tracks: There is no disc in the drive; 2 confirmed by other rips; 1 WITH DOUBTFUL SECTORS.";
    sender
        .send(Message::Ripped(Box::new(failed), text.into()))
        .unwrap();
    window.run_steps(4);
    screenshot(&mut window, "small.png");
    let edge = |label: &str| window.get_by_label(label).rect();
    for label in [VERSION, "Open folder", "About", "Result"] {
        assert!(
            edge(label).right() <= 900.0 && edge(label).bottom() <= 600.0,
            "{label} {:?}",
            edge(label)
        );
    }
}

#[test]
fn asks_before_it_quits_a_rip() {
    let dir = tempfile::tempdir().unwrap();
    let mut window = start_with(dir.path(), None, vec![drive()], [1100.0, 760.0]);
    album(&mut window);
    let sender = pretend_to_rip(&mut window);
    window.state_mut().dialog = Some(Dialog::Quit);
    window.run_steps(3);
    // Enter is the safe answer.
    window.key_press(Key::Enter);
    window.run_steps(3);
    assert!(
        window.state().dialog.is_none()
            && !window.state().task.as_ref().unwrap().cancel.load(Relaxed)
    );

    window.state_mut().dialog = Some(Dialog::Quit);
    window.run_steps(3);
    click(&mut window, "Stop and quit");
    assert!(window.state().task.as_ref().unwrap().cancel.load(Relaxed));
    // The log has to be written first.
    assert!(!window.state().closing);
    let stopped = Report {
        started: std::time::SystemTime::now(),
        outcome: Outcome::Cancelled,
        tracks: Vec::new(),
        album_gain: None,
        notes: Vec::new(),
        folders: Vec::new(),
    };
    sender
        .send(Message::Ripped(Box::new(stopped), "Stopped".into()))
        .unwrap();
    window.run_steps(3);
    assert!(window.state().closing);
}

#[test]
fn a_crashed_thread_does_not_block_the_window() {
    let dir = tempfile::tempdir().unwrap();
    let mut window = start_with(dir.path(), None, vec![drive()], [1100.0, 760.0]);
    album(&mut window);
    drop(pretend_to_rip(&mut window));
    window.run_steps(3);
    assert!(window.state().is_idle());
    assert!(
        window
            .query_by_label_contains("Something went wrong")
            .is_some()
    );
}

#[test]
fn settings_are_saved_and_explained() {
    let dir = tempfile::tempdir().unwrap();
    let mut window = start(dir.path(), None);
    click(&mut window, "Settings");
    screenshot(&mut window, "settings.png");
    let example = dir
        .path()
        .join("music/Artist/Album (1999) - CD 1/01 - One.flac");
    assert!(window.query_by_label(example.to_str().unwrap()).is_some());
    type_into(&mut window, "File name", "{oops}");
    assert!(
        window
            .query_by_label_contains("There is no field {oops}")
            .is_some()
    );
    window.key_press(Key::Escape);
    window.run_steps(3);
    // The first Escape may only leave the field.
    if window.state().dialog.is_some() {
        click(&mut window, "Cancel");
    }
    assert_eq!(
        window.state().config.value.output.file_name,
        "{track} - {title}"
    );

    click(&mut window, "Settings");
    click(&mut window, "MP3");
    click(&mut window, "Save settings");
    let text = fs::read_to_string(dir.path().join("config.toml")).unwrap();
    assert!(
        text.contains("\"mp3\"") && text.contains("musicbrainz = false"),
        "{text}"
    );
}

#[test]
fn finds_the_offset_of_a_drive() {
    let dir = tempfile::tempdir().unwrap();
    let mut window = start_with(dir.path(), None, vec![drive()], [1100.0, 760.0]);
    album(&mut window);
    click(&mut window, "Drive");
    let candidate = |offset, confidence| Candidate {
        offset,
        tracks: 6,
        confidence,
    };
    if let Some(Dialog::Drive(draft)) = &mut window.state_mut().dialog {
        draft.found = Some(Ok(vec![candidate(6, 300), candidate(18, 12)]));
    }
    window.run_steps(3);
    screenshot(&mut window, "drive.png");
    click(&mut window, "Use +6");
    click(&mut window, "Save");
    assert_eq!(
        window.state().config.value.drives[&drive().name].offset,
        Some(6)
    );
    assert!(window.query_by_label("Offset +6").is_some());
}

#[test]
fn names_that_were_typed_in_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    let mut window = start_with(dir.path(), None, vec![drive()], [1100.0, 760.0]);
    album(&mut window);
    let app = window.state_mut();
    app.loaded.as_mut().unwrap().album.title = "Mine".into();
    let ctx = app.ctx.clone();
    app.lookups.names.ask(&ctx, || {
        Found::Yes(vec![Release {
            title: "Theirs".into(),
            ..Release::default()
        }])
    });
    wait_until(&mut window, "answered", |app| {
        !app.lookups.names.is_waiting()
    });
    assert_eq!(window.state().loaded.as_ref().unwrap().album.title, "Mine");
}

/// Ripping waits for the checksums to compare with, and Stop ends the waiting.
#[test]
fn waits_for_the_databases() {
    let dir = tempfile::tempdir().unwrap();
    let (source, _) = image(dir.path());
    let mut window = start(dir.path(), Some(source));
    wait_until(&mut window, "loaded", |app| app.loaded.is_some());
    let (go, wait) = channel::<()>();
    let app = window.state_mut();
    let ctx = app.ctx.clone();
    app.lookups.accuraterip.ask(&ctx, move || {
        let _ = wait.recv();
        Found::No
    });
    click(&mut window, "Rip");
    assert!(window.query_by_label("Waiting for the databases").is_some());
    click(&mut window, "Stop");
    assert!(window.state().is_idle());
    click(&mut window, "Rip");
    go.send(()).unwrap();
    wait_until(&mut window, "ripped", |app| app.notice.is_some());
    assert!(window.state().notice.as_ref().unwrap().mood == Mood::Good);
    assert_eq!(
        window.state().loaded.as_ref().unwrap().accuraterip,
        Found::No
    );
}

#[test]
fn every_tool_shows_when_it_is_under_the_mouse() {
    let dir = tempfile::tempdir().unwrap();
    let mut window = start_with(dir.path(), None, vec![drive()], [1100.0, 760.0]);
    album(&mut window);
    for name in [
        "Read disc",
        "Open image",
        "Look up",
        "Rip",
        "Eject",
        "Drive",
        "Check log",
        "Settings",
        "About",
    ] {
        let node = window.get_by_label(name);
        assert!(!node.accesskit_node().is_disabled(), "{name}");
        node.hover();
        window.run_steps(3);
        assert!(window.get_by_label(name).rect().height() >= 50.0);
    }
}

#[test]
fn judges_logs() {
    let dir = tempfile::tempdir().unwrap();
    let (source, _) = image(dir.path());
    let mut window = start(dir.path(), Some(source));
    wait_until(&mut window, "loaded", |app| app.loaded.is_some());
    click(&mut window, "Rip");
    wait_until(&mut window, "ripped", |app| app.notice.is_some());
    let log = dir
        .path()
        .join("music/Unknown artist/Unknown album/Unknown album.log");
    assert_eq!(dialogs::judge_log(&log).0, "The log is unchanged");
    let text = fs::read_to_string(&log).unwrap();
    fs::write(&log, text.replace("no doubtful", "n0 doubtful")).unwrap();
    assert_eq!(dialogs::judge_log(&log).0, "The log was changed");
    assert_eq!(
        dialogs::judge_log(Path::new("/nowhere")).0,
        "The log cannot be read"
    );
}
