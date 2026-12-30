//! The window. Slow work happens on other threads, see `work`.

use crate::config::{Config, DriveConfig, Look, State};
use crate::disc::scan::Disc;
use crate::disc::sg::{self, Drive};
use crate::net::Found;
use crate::net::coverart::Picture;
use crate::net::musicbrainz::Release;
use crate::net::{accuraterip, ctdb};
use crate::rip::job::{Event, Outcome, Output, Plan, Report, TrackReport};
use crate::rip::{Album, Gap, Names, read};
use crate::settings::Stored;
use crate::theme;
use dialogs::Dialog;
use eframe::egui::{
    CentralPanel, Color32, Context, FontDefinitions, TextStyle, TextureHandle, TextureOptions,
    ThemePreference, Ui, ViewportCommand, vec2,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Instant;
use work::{Covers, Lookups, Message, Pending, Source};

mod dialogs;
#[cfg(test)]
mod tests;
mod view;
mod work;

pub const VERSION: &str = concat!("ripflac ", env!("CARGO_PKG_VERSION"));

/// A disc, and what the user made of it.
struct Loaded {
    source: Source,
    disc: Disc,
    album: Album,
    names: Vec<Names>,
    selected: Vec<bool>,
    gaps: Vec<Gap>,
    releases: Found<Vec<Release>>,
    /// Position in `releases`.
    release: usize,
    accuraterip: Found<accuraterip::Database>,
    ctdb: Found<ctdb::Database>,
    cover: Option<Picture>,
    back: Option<Picture>,
    texture: Option<TextureHandle>,
    /// For every track: its file, and perhaps its gap.
    reports: Vec<Vec<TrackReport>>,
    /// What is being done right now, and with which track.
    step: Option<(usize, &'static str)>,
}

impl Loaded {
    fn new(source: Source, disc: Disc, gap: Gap) -> Self {
        let tracks = &disc.toc.tracks;
        let count = tracks.len();
        let mut loaded = Self {
            source,
            album: Album {
                barcode: disc.catalog.clone().unwrap_or_default(),
                disc_id: disc.toc.disc_id().unwrap_or_default(),
                ..Album::default()
            },
            names: vec![Names::default(); count],
            selected: tracks.iter().map(|t| !t.is_data).collect(),
            gaps: vec![gap; count],
            releases: Found::NotAsked,
            release: 0,
            accuraterip: Found::NotAsked,
            ctdb: Found::NotAsked,
            cover: None,
            back: None,
            texture: None,
            reports: vec![Vec::new(); count],
            step: None,
            disc,
        };
        for (names, isrc) in loaded.names.iter_mut().zip(&loaded.disc.isrcs) {
            names.isrc.clone_from(isrc);
        }
        loaded
    }

    /// Takes the names of a release.
    fn choose(&mut self, index: usize) {
        let Some(release) = self.releases.get().and_then(|r| r.get(index)) else {
            return;
        };
        let or = |text: &String, other: &Option<String>| {
            if text.is_empty() {
                other.clone().unwrap_or_default()
            } else {
                text.clone()
            }
        };
        self.album = Album {
            title: release.title.clone(),
            artist: release.artist.clone(),
            date: release.date.clone(),
            genre: std::mem::take(&mut self.album.genre),
            comment: release.comment.clone(),
            country: release.country.clone(),
            label: release.label.clone(),
            catalog_number: release.catalog_number.clone(),
            barcode: or(&release.barcode, &self.disc.catalog),
            disc: release.disc,
            discs: release.discs,
            disc_title: release.disc_title.clone(),
            release_id: release.id.clone(),
            group_id: release.group_id.clone(),
            disc_id: self.disc.toc.disc_id().unwrap_or_default(),
        };
        // The database may or may not count data tracks.
        let is_complete = release.tracks.len() == self.disc.toc.tracks.len();
        let audio: Vec<usize> = self.disc.toc.audio().collect();
        for (rank, &index) in audio.iter().enumerate() {
            let title = release.tracks.get(if is_complete { index } else { rank });
            let title = title.cloned().unwrap_or_default();
            self.names[index] = Names {
                title: title.title,
                artist: title.artist,
                recording_id: title.recording_id,
                track_id: title.track_id,
                isrc: self.disc.isrcs[index].clone(),
            };
        }
        self.release = index;
        (self.cover, self.back, self.texture) = (None, None, None);
    }
}

/// Work that needs the disc. There is never more than one.
struct Task {
    receiver: Receiver<Message>,
    cancel: Arc<AtomicBool>,
    is_rip: bool,
    what: &'static str,
    progress: Option<f32>,
    started: Instant,
}

#[derive(Clone, Copy, PartialEq)]
enum Mood {
    Good,
    Warning,
    Bad,
}

/// Something to tell, above the status bar.
struct Notice {
    mood: Mood,
    text: String,
    folder: Option<PathBuf>,
}

pub struct Setup {
    pub config: PathBuf,
    pub state: PathBuf,
    pub drives: Vec<Drive>,
    pub open: Option<Source>,
    /// Ask the desktop for light or dark.
    pub follow_theme: bool,
}

pub use work::Source as OpenSource;

pub struct App {
    ctx: Context,
    config: Stored<Config>,
    state: Stored<State>,
    theme: Option<theme::System>,
    drives: Vec<Drive>,
    /// The chosen one.
    drive: usize,
    loaded: Option<Loaded>,
    task: Option<Task>,
    lookups: Lookups,
    /// Ripping starts when the databases have answered. True to replace files.
    waiting: Option<bool>,
    picked_image: Pending<Option<PathBuf>>,
    picked_folder: Pending<Option<PathBuf>>,
    picked_cover: Pending<Option<Covers>>,
    /// Title and text.
    checked_log: Pending<Option<(String, String)>>,
    dialog: Option<Dialog>,
    notice: Option<Notice>,
    quit_after_rip: bool,
    closing: bool,
}

impl App {
    pub fn new(ctx: &Context, setup: Setup) -> Self {
        let mut fonts = FontDefinitions::default();
        egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
        ctx.set_fonts(fonts);
        ctx.all_styles_mut(|style| {
            for (kind, font) in &mut style.text_styles {
                font.size = match kind {
                    TextStyle::Heading => 20.0,
                    TextStyle::Small => 12.5,
                    _ => 15.0,
                };
            }
            style.spacing.item_spacing = vec2(8.0, 6.0);
            style.spacing.button_padding = vec2(10.0, 5.0);
            // egui's own is hard to read.
            let grey = if style.visuals.dark_mode { 165 } else { 90 };
            style.visuals.weak_text_color = Some(Color32::from_gray(grey));
        });
        let (config, problem) = Stored::<Config>::load(setup.config);
        let (state, broken) = Stored::<State>::load(setup.state);
        if broken.is_some() {
            state.set_aside();
        }
        let mut app = Self {
            ctx: ctx.clone(),
            config,
            state,
            theme: setup.follow_theme.then(|| theme::System::follow(ctx)),
            drives: setup.drives,
            drive: 0,
            loaded: None,
            task: None,
            lookups: Lookups::default(),
            waiting: None,
            picked_image: Pending::default(),
            picked_folder: Pending::default(),
            picked_cover: Pending::default(),
            checked_log: Pending::default(),
            dialog: None,
            notice: None,
            quit_after_rip: false,
            closing: false,
        };
        if let Some(problem) = problem {
            app.tell(
                Mood::Bad,
                format!("The settings cannot be read, so the defaults are used. {problem}"),
            );
        }
        if let Some(source) = setup.open {
            app.load(source);
        }
        app
    }

    fn tell(&mut self, mood: Mood, text: String) {
        self.notice = Some(Notice {
            mood,
            text,
            folder: None,
        });
    }

    fn is_idle(&self) -> bool {
        self.task.is_none() && self.waiting.is_none() && self.dialog.is_none()
    }

    fn is_ripping(&self) -> bool {
        self.waiting.is_some() || self.task.as_ref().is_some_and(|t| t.is_rip)
    }

    fn change_config(&mut self, change: impl FnOnce(&mut Config)) {
        if let Err(problem) = self.config.change(change) {
            self.tell(Mood::Bad, format!("The settings were not saved. {problem}"));
        }
    }

    fn start(
        &mut self,
        what: &'static str,
        is_rip: bool,
        work: impl FnOnce(&AtomicBool, &work::Reply<Message>) + Send + 'static,
    ) {
        let cancel = Arc::new(AtomicBool::new(false));
        let seen = cancel.clone();
        self.task = Some(Task {
            receiver: work::start(&self.ctx, move |reply| work(&seen, reply)),
            cancel,
            is_rip,
            what,
            progress: None,
            started: Instant::now(),
        });
    }

    fn load(&mut self, source: Source) {
        self.notice = None;
        self.start("Reading the disc", false, move |cancel, reply| {
            work::load(source, cancel, reply)
        });
    }

    fn load_drive(&mut self) {
        self.refresh_drives();
        match self.drives.get(self.drive).cloned() {
            Some(drive) => self.load(Source::Drive(drive)),
            None => self.tell(
                Mood::Warning,
                "There is no CD drive. A disc image can be opened instead.".into(),
            ),
        }
    }

    fn refresh_drives(&mut self) {
        let chosen = self.drives.get(self.drive).cloned();
        self.drives = sg::drives();
        self.drive = self
            .drives
            .iter()
            .position(|d| Some(d) == chosen.as_ref())
            .unwrap_or(0);
    }

    /// The settings of the drive with the disc.
    fn drive_config(&self) -> Option<(&Drive, DriveConfig)> {
        let drive = match self.loaded.as_ref().map(|l| &l.source) {
            Some(Source::Drive(drive)) => drive,
            Some(Source::Image(_)) => return None,
            None => self.drives.get(self.drive)?,
        };
        Some((
            drive,
            self.config
                .value
                .drives
                .get(&drive.name)
                .cloned()
                .unwrap_or_default(),
        ))
    }

    fn look_up(&mut self) {
        let Some(loaded) = &self.loaded else { return };
        let network = &self.config.value.network;
        self.lookups.ask(&self.ctx, &loaded.disc.toc, network);
        if network.accuraterip
            && let Some((drive, DriveConfig { offset: None, .. })) = self.drive_config()
        {
            let name = drive.name.clone();
            self.lookups.ask_offset(&self.ctx, name);
        }
    }

    fn choose_release(&mut self, index: usize) {
        let Some(loaded) = &mut self.loaded else {
            return;
        };
        loaded.choose(index);
        let network = &self.config.value.network;
        if network.cover_art && !loaded.album.release_id.is_empty() {
            let id = loaded.album.release_id.clone();
            self.lookups.ask_covers(&self.ctx, id, network.cover_size);
        }
    }

    fn plan(&self, loaded: &Loaded, output: Output, replace: bool) -> Plan {
        let reading = &self.config.value.reading;
        let drive = self
            .drive_config()
            .map(|(_, config)| config)
            .unwrap_or_default();
        let mut notes = Vec::new();
        if loaded.disc.is_drive && drive.offset.is_none() {
            notes.push("The offset of the drive is not known, so the audio may be shifted.".into());
        }
        Plan {
            disc: loaded.disc.clone(),
            album: loaded.album.clone(),
            names: loaded.names.clone(),
            selected: loaded.selected.clone(),
            gaps: loaded.gaps.clone(),
            cover: None,
            back: None,
            read: read::Options {
                mode: reading.mode,
                offset: drive.offset.unwrap_or(0),
                overread: drive.overread,
                use_c2: drive.use_c2,
                agree: reading.agree.max(2),
                retries: reading.retries.max(reading.agree),
                cache: 0,
                speed: reading.speed,
            },
            output,
            accuraterip: Found::NotAsked,
            ctdb: Found::NotAsked,
            replace,
            notes,
        }
    }

    fn rip(&mut self, replace: bool) {
        self.notice = None;
        if self.lookups.is_comparing() {
            self.waiting = Some(replace);
            return;
        }
        let Some(loaded) = &self.loaded else { return };
        let mut plan = self.plan(loaded, self.config.value.output.clone(), replace);
        plan.cover.clone_from(&loaded.cover);
        plan.back.clone_from(&loaded.back);
        plan.accuraterip.clone_from(&loaded.accuraterip);
        plan.ctdb.clone_from(&loaded.ctdb);
        let source = loaded.source.clone();
        let config = self
            .drive_config()
            .map(|(_, config)| config)
            .unwrap_or_default();
        let eject = self.config.value.eject;
        if let Some(loaded) = &mut self.loaded {
            loaded.step = None;
        }
        self.start("Preparing", true, move |cancel, reply| {
            work::rip(&source, plan, &config, eject, cancel, reply);
        });
    }

    /// Stops whatever is going on. The rest happens when the thread answers.
    fn stop(&mut self) {
        self.waiting = None;
        if let Some(task) = &mut self.task {
            task.cancel.store(true, Relaxed);
            task.what = "Stopping";
        }
    }

    fn find_offset(&mut self) {
        let Some(loaded) = &self.loaded else { return };
        let Some(database) = loaded.accuraterip.get().cloned() else {
            return;
        };
        let (source, toc) = (loaded.source.clone(), loaded.disc.toc.clone());
        self.start("Finding the offset", false, move |cancel, reply| {
            work::find_offset(&source, &toc, &database, cancel, reply);
        });
    }

    fn eject(&mut self) {
        let Some(drive) = self.drives.get(self.drive).cloned() else {
            return;
        };
        let source = Source::Drive(drive);
        self.start("Ejecting", false, move |_, reply| {
            work::eject(&source, reply)
        });
    }

    fn open_image(&mut self) {
        let folder = self.state.value.image_folder.clone();
        self.picked_image.ask(&self.ctx, move || {
            let mut dialog = rfd::FileDialog::new().add_filter("CUE sheets", &["cue", "CUE"]);
            if let Some(folder) = folder {
                dialog = dialog.set_directory(folder);
            }
            dialog.pick_file()
        });
    }

    fn choose_cover(&mut self) {
        self.picked_cover.ask(&self.ctx, || {
            let pictures = &["jpg", "jpeg", "png", "JPG", "JPEG", "PNG"];
            let path = rfd::FileDialog::new()
                .add_filter("Pictures", pictures)
                .pick_file()?;
            Some(Covers::from_file(&path))
        });
    }

    fn check_log(&mut self) {
        let folder = self.config.value.output.folder.clone();
        self.checked_log.ask(&self.ctx, move || {
            let dialog = rfd::FileDialog::new().add_filter("Logs", &["log"]);
            let path = dialog.set_directory(folder).pick_file()?;
            Some(dialogs::judge_log(&path))
        });
    }

    fn set_covers(&mut self, covers: Covers) {
        let Some(loaded) = &mut self.loaded else {
            return;
        };
        match covers.front {
            Found::Yes(picture) => {
                loaded.texture = covers.thumbnail.map(|image| {
                    self.ctx
                        .load_texture("cover", image, TextureOptions::LINEAR)
                });
                loaded.cover = Some(picture);
                loaded.back = covers.back.get().cloned();
            }
            Found::Failed(problem) => {
                self.tell(Mood::Warning, format!("There is no cover: {problem}"))
            }
            Found::No | Found::NotAsked => {}
        }
    }

    /// Takes all answers that have arrived.
    fn receive(&mut self) {
        let lost = || "Something went wrong inside ripflac.".to_owned();
        if let Some(found) = self.lookups.names.answer(|| Found::Failed(lost()))
            && let Some(loaded) = &mut self.loaded
        {
            loaded.releases = found;
            // Names that are being ripped, or were typed in, stay.
            let is_untouched =
                loaded.album.title.is_empty() && loaded.names.iter().all(|n| n.title.is_empty());
            if is_untouched && !self.is_ripping() {
                self.choose_release(0);
            }
        }
        if let Some(found) = self.lookups.accuraterip.answer(|| Found::Failed(lost()))
            && let Some(loaded) = &mut self.loaded
        {
            loaded.accuraterip = found;
        }
        if let Some(found) = self.lookups.ctdb.answer(|| Found::Failed(lost()))
            && let Some(loaded) = &mut self.loaded
        {
            loaded.ctdb = found;
        }
        if let Some(covers) = self.lookups.covers.answer(Covers::lost) {
            self.set_covers(covers);
        }
        if let Some((drive, found)) = self
            .lookups
            .offset
            .answer(|| (String::new(), Found::Failed(lost())))
        {
            self.take_offset(&drive, &found);
        }
        if let Some(Some(path)) = self.picked_image.answer(|| None) {
            let folder = path.parent().map(PathBuf::from);
            // Only a convenience.
            let _ = self.state.change(|state| state.image_folder = folder);
            self.load(Source::Image(path));
        }
        if let Some(Some(covers)) = self.picked_cover.answer(|| None) {
            self.set_covers(covers);
        }
        if let Some(Some((title, text))) = self.checked_log.answer(|| None) {
            self.dialog = Some(Dialog::Message(title, text));
        }
        if let Some(Some(folder)) = self.picked_folder.answer(|| None)
            && let Some(Dialog::Settings(draft)) = &mut self.dialog
        {
            draft.output.folder = folder;
        }
        self.receive_task();
        if let Some(replace) = self.waiting
            && !self.lookups.is_comparing()
        {
            self.waiting = None;
            self.rip(replace);
        }
    }

    fn take_offset(&mut self, drive: &str, found: &Found<i32>) {
        let text = match found {
            Found::Yes(offset) => {
                let offset = *offset;
                self.change_config(|c| {
                    c.drives.entry(drive.to_owned()).or_default().offset = Some(offset)
                });
                if let Some(Dialog::Drive(draft)) = &mut self.dialog {
                    draft.offset = Some(offset);
                }
                (
                    Mood::Good,
                    format!("Offset of this drive, from the AccurateRip list: {offset:+} samples."),
                )
            }
            Found::Failed(problem) => (
                Mood::Warning,
                format!("The offset of the drive is not known: {problem}"),
            ),
            Found::No | Found::NotAsked => (
                Mood::Warning,
                "The offset of this drive is not known. Put in a popular CD and open Drive.".into(),
            ),
        };
        self.tell(text.0, text.1);
    }

    fn receive_task(&mut self) {
        while let Some(task) = &mut self.task {
            let message = match task.receiver.try_recv() {
                Ok(message) => message,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    self.task = None;
                    self.quit_after_rip = false;
                    self.tell(Mood::Bad, "Something went wrong inside ripflac.".into());
                    return;
                }
            };
            match message {
                Message::Status(what) => task.what = what,
                Message::Rip(Event::Progress(share)) => task.progress = Some(share),
                Message::Rip(Event::Step(index, what)) => {
                    if let Some(loaded) = &mut self.loaded {
                        if loaded.step.is_none() {
                            // The results of the last time, until now.
                            loaded.reports.iter_mut().for_each(Vec::clear);
                        }
                        loaded.step = Some((index, what));
                    }
                }
                Message::Rip(Event::Track(report)) => {
                    if let Some(loaded) = &mut self.loaded {
                        loaded.reports[report.index].push(report);
                    }
                }
                Message::Cache(cache) => {
                    if let Some((drive, _)) = self.drive_config() {
                        let name = drive.name.clone();
                        self.change_config(|c| {
                            c.drives.entry(name).or_default().cache = Some(cache)
                        });
                    }
                }
                Message::Loaded(source, result) => {
                    self.task = None;
                    self.take_disc(source, result);
                }
                Message::Exist(files) => {
                    self.task = None;
                    self.dialog = Some(Dialog::Replace(files));
                }
                Message::Ripped(report, summary) => {
                    self.task = None;
                    self.take_report(&report, summary);
                }
                Message::Offsets(result) => {
                    self.task = None;
                    if let Some(Dialog::Drive(draft)) = &mut self.dialog {
                        draft.found = Some(result);
                    }
                }
                Message::Ejected(result) => {
                    self.task = None;
                    match result {
                        Ok(()) => self.loaded = self.loaded.take().filter(|l| !l.disc.is_drive),
                        Err(problem) => self.tell(Mood::Bad, problem),
                    }
                }
            }
        }
    }

    fn take_disc(&mut self, source: Source, result: Result<Disc, String>) {
        // Answers about the disc before do not matter any more.
        self.lookups = Lookups::default();
        match result {
            Ok(disc) => {
                self.loaded = Some(Loaded::new(source, disc, self.config.value.gap));
                self.look_up();
            }
            Err(problem) => {
                self.loaded = None;
                self.tell(Mood::Bad, problem);
            }
        }
    }

    fn take_report(&mut self, report: &Report, summary: String) {
        let mut mood = match report.outcome {
            Outcome::Finished => Mood::Good,
            Outcome::Running | Outcome::Cancelled => Mood::Warning,
            Outcome::Failed(_) => Mood::Bad,
        };
        if report.tracks.iter().any(|t| !t.doubts.is_empty()) && mood == Mood::Good {
            mood = Mood::Warning;
        }
        let folder = report.folders.first().cloned();
        self.notice = Some(Notice {
            mood,
            text: summary,
            folder,
        });
        if let Some(loaded) = &mut self.loaded {
            loaded.step = None;
        }
        if self.quit_after_rip {
            self.quit();
        }
    }

    fn quit(&mut self) {
        self.closing = true;
        self.ctx.send_viewport_cmd(ViewportCommand::Close);
    }

    fn apply_theme(&self, ctx: &Context) {
        let system = || self.theme.as_ref().and_then(theme::System::theme);
        let wanted = match self.config.value.look {
            Look::Light => ThemePreference::Light,
            Look::Dark => ThemePreference::Dark,
            Look::System => system().map_or(ThemePreference::Dark, Into::into),
        };
        if ctx.options(|o| o.theme_preference) != wanted {
            ctx.set_theme(wanted);
        }
    }
}

impl eframe::App for App {
    /// Also called while the window is hidden. Nothing may be drawn here.
    fn logic(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        self.receive();
        self.apply_theme(ctx);
        if ctx.input(|i| i.viewport().close_requested()) && !self.closing {
            if self.is_ripping() {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.dialog = Some(Dialog::Quit);
            } else {
                // Only a convenience.
                let _ = self.state.change(|state| state.window.remember(ctx));
            }
        }
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        self.toolbar(ui);
        self.status_bar(ui);
        self.notice(ui);
        CentralPanel::default().show(ui, |ui| self.disc(ui));
        let ctx = ui.ctx().clone();
        self.show_dialog(&ctx);
    }
}
