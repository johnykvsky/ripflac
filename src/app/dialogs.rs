//! All dialogs. There is never more than one.

use super::view::color;
use super::{App, Mood, VERSION};
use crate::config::{Config, DriveConfig, Look};
use crate::disc::scan::Disc;
use crate::disc::{Toc, Track};
use crate::rip::encode::Format;
use crate::rip::job::Output;
use crate::rip::log::{self, Seal};
use crate::rip::naming::{Characters, FIELDS};
use crate::rip::offset::Candidate;
use crate::rip::read::Mode;
use crate::rip::{Album, Gap, Names};
use eframe::egui::Frame;
use eframe::egui::style::ScrollStyle;
use eframe::egui::{
    Button, Checkbox, ComboBox, Context, DragValue, Grid, Id, Key, Modal, Modifiers, RichText,
    ScrollArea, Sides, TextEdit, Ui,
};
use egui_phosphor::regular as icon;
use std::path::{Path, PathBuf};

pub struct DriveDraft {
    pub name: String,
    pub offset: Option<i32>,
    pub cache: Option<usize>,
    pub use_c2: bool,
    pub overread: bool,
    pub found: Option<Result<Vec<Candidate>, String>>,
}

pub enum Dialog {
    Settings(Box<Config>),
    Drive(DriveDraft),
    About,
    /// These files would be lost.
    Replace(Vec<PathBuf>),
    Quit,
    Message(String, String),
}

#[derive(Clone, Copy)]
enum Answer {
    /// Does nothing. Escape always means this.
    Close,
    SaveSettings,
    SaveDrive,
    Replace,
    StopAndQuit,
}

impl Dialog {
    pub fn drive(app: &App) -> Option<Self> {
        let (drive, config) = app.drive_config().or_else(|| {
            let drive = app.drives.get(app.drive)?;
            Some((
                drive,
                app.config
                    .value
                    .drives
                    .get(&drive.name)
                    .cloned()
                    .unwrap_or_default(),
            ))
        })?;
        Some(Self::Drive(DriveDraft {
            name: drive.name.clone(),
            offset: config.offset,
            cache: config.cache,
            use_c2: config.use_c2,
            overread: config.overread,
            found: None,
        }))
    }

    /// From the left. The last one is for Enter.
    fn answers(&self) -> &'static [(&'static str, Answer)] {
        match self {
            Self::Settings(_) => &[
                ("Cancel", Answer::Close),
                ("Save settings", Answer::SaveSettings),
            ],
            Self::Drive(_) => &[("Cancel", Answer::Close), ("Save", Answer::SaveDrive)],
            Self::About | Self::Message(..) => &[("Close", Answer::Close)],
            Self::Replace(_) => &[
                ("Replace files", Answer::Replace),
                ("Keep files", Answer::Close),
            ],
            Self::Quit => &[
                ("Stop and quit", Answer::StopAndQuit),
                ("Go on ripping", Answer::Close),
            ],
        }
    }
}

/// Title and text for a log file.
pub fn judge_log(path: &Path) -> (String, String) {
    let name = path.display();
    let text = match std::fs::read(path) {
        Ok(data) => String::from_utf8_lossy(&data).into_owned(),
        Err(e) => return ("The log cannot be read".into(), format!("{name}: {e}")),
    };
    let (title, detail) = match log::verify(&text) {
        Seal::Intact => (
            "The log is unchanged",
            "Its checksum is right. Anyone can make a new checksum, so this shows accidents, not forgery.",
        ),
        Seal::Changed => ("The log was changed", "Its checksum does not fit the text."),
        Seal::Missing => (
            "No checksum",
            "This is not a log of riprust, or its end is missing.",
        ),
    };
    (title.into(), format!("{name}\n\n{detail}"))
}

fn choice<T: PartialEq + Copy>(ui: &mut Ui, name: &str, value: &mut T, options: &[(T, &str)]) {
    let label = ui.label(name);
    let current = options
        .iter()
        .find(|(option, _)| option == value)
        .map_or("Other", |(_, text)| *text);
    let list = ComboBox::from_id_salt(name)
        .width(250.0)
        .selected_text(current)
        .show_ui(ui, |ui| {
            for (option, text) in options {
                ui.selectable_value(value, *option, *text);
            }
        });
    list.response.labelled_by(label.id);
    ui.end_row();
}

fn section(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui)) {
    ui.add_space(8.0);
    ui.label(RichText::new(title).strong().size(16.5));
    add(ui);
}

/// A made-up disc, to show what names would look like without a real one.
fn sample() -> (Disc, Album, Vec<Names>) {
    let track = |number: u8| Track {
        number,
        start: i32::from(number - 1) * 20_000,
        is_data: false,
        pre_emphasis: false,
    };
    let tracks: Vec<Track> = (1..=3).map(track).collect();
    let disc = Disc {
        name: String::new(),
        is_drive: false,
        gaps: vec![None; 3],
        isrcs: vec![None; 3],
        catalog: None,
        toc: Toc {
            tracks,
            leadout: 60_000,
            audio_leadout: None,
        },
    };
    let album = Album {
        title: "Album".into(),
        artist: "Artist".into(),
        date: "1999-05-01".into(),
        disc: 1,
        discs: 2,
        ..Album::default()
    };
    let names = ["One", "Two", "Three"].map(|title| Names {
        title: title.into(),
        ..Names::default()
    });
    (disc, album, names.into())
}

impl App {
    /// Where the first track would go.
    fn example(&self, output: &Output) -> Result<String, String> {
        let plan = match &self.loaded {
            Some(loaded) => self.plan(loaded, output.clone(), false),
            None => {
                let (disc, album, names) = sample();
                let gap = Gap::Auto;
                let mut loaded =
                    super::Loaded::new(super::Source::Image(PathBuf::new()), disc, gap);
                (loaded.album, loaded.names) = (album, names);
                self.plan(&loaded, output.clone(), false)
            }
        };
        plan.example().map(|path| path.display().to_string())
    }

    fn settings(&mut self, ui: &mut Ui, draft: &mut Config) {
        let height = (ui.ctx().viewport_rect().height() - 190.0).max(160.0);
        ui.spacing_mut().scroll = ScrollStyle::solid();
        ScrollArea::vertical().max_height(height).auto_shrink([false, true]).show(ui, |ui| {
            let output = &mut draft.output;
            section(ui, "Files", |ui| {
                Grid::new("files").num_columns(2).show(ui, |ui| {
                    ui.label("Music folder");
                    ui.horizontal(|ui| {
                        if ui.button("Choose…").clicked() && !self.picked_folder.is_waiting() {
                            let folder = output.folder.clone();
                            self.picked_folder
                                .ask(ui.ctx(), move || rfd::FileDialog::new().set_directory(folder).pick_folder());
                        }
                        ui.add(eframe::egui::Label::new(output.folder.display().to_string()).truncate());
                    });
                    ui.end_row();
                    for (name, text) in [("Folder name", &mut output.folder_name), ("File name", &mut output.file_name)] {
                        let label = ui.label(name);
                        let fields = FIELDS.map(|f| format!("{{{f}}}")).join(" ");
                        ui.add(TextEdit::singleline(text).desired_width(430.0))
                            .labelled_by(label.id)
                            .on_hover_text(format!("{fields}\n\n[…] disappears if a field in it is empty."));
                        ui.end_row();
                    }
                    let characters = [
                        (Characters::Portable, "Look-alikes for : ? * and others"),
                        (Characters::Plain, "Underscores for : ? * and others"),
                        (Characters::Linux, "All that Linux allows"),
                    ];
                    choice(ui, "Characters", &mut output.characters, &characters);
                    ui.label("Example");
                    match self.example(output) {
                        Ok(path) => ui.add(eframe::egui::Label::new(RichText::new(path).monospace().size(13.0)).wrap()),
                        Err(problem) => {
                            let color = color(ui, Mood::Bad);
                            ui.label(RichText::new(problem).color(color))
                        }
                    };
                    ui.end_row();
                });
                ui.checkbox(&mut output.cue, "CUE sheet");
                ui.checkbox(&mut output.save_cover, "Cover as a file");
                ui.checkbox(&mut output.embed_cover, "Cover in every audio file");
            });
            section(ui, "Formats", |ui| {
                ui.horizontal_wrapped(|ui| {
                    for format in Format::ALL {
                        let mut is_on = output.formats.contains(&format);
                        if ui.checkbox(&mut is_on, format.name()).changed() {
                            output.formats.retain(|f| *f != format);
                            if is_on {
                                output.formats.push(format);
                            }
                            output.formats.sort_by_key(|f| Format::ALL.iter().position(|a| a == f));
                        }
                    }
                });
                Grid::new("formats").num_columns(2).show(ui, |ui| {
                    let mp3 = [(0, "Variable, best (V0)"), (320, "320 kbit/s"), (256, "256 kbit/s"), (192, "192 kbit/s")];
                    choice(ui, "MP3 quality", &mut output.mp3_bitrate, &mp3);
                    let opus = [(96, "96 kbit/s"), (128, "128 kbit/s"), (160, "160 kbit/s"), (192, "192 kbit/s"), (256, "256 kbit/s")];
                    choice(ui, "Opus quality", &mut output.opus_bitrate, &opus);
                });
                ui.checkbox(&mut output.replay_gain, "Measure loudness (ReplayGain 2.0)");
                ui.checkbox(&mut output.correct_emphasis, "Correct pre-emphasis in lossless files too")
                    .on_hover_text("The files are 24-bit then, and differ from the disc. Lossy files are always corrected.");
                ui.checkbox(&mut output.find_hdcd, "Look for HDCD codes");
            });
            section(ui, "Reading", |ui| {
                let reading = &mut draft.reading;
                Grid::new("reading").num_columns(2).show(ui, |ui| {
                    let modes = [
                        (Mode::Fast, "Fast: everything once"),
                        (Mode::Secure, "Secure: twice, or confirmed"),
                        (Mode::Paranoid, "Paranoid: always twice"),
                    ];
                    choice(ui, "Mode", &mut reading.mode, &modes);
                    let label = ui.label("Equal reads for a doubtful sector");
                    ui.add(DragValue::new(&mut reading.agree).range(2..=10)).labelled_by(label.id);
                    ui.end_row();
                    let label = ui.label("Reads of a doubtful sector at most");
                    ui.add(DragValue::new(&mut reading.retries).range(3..=500)).labelled_by(label.id);
                    ui.end_row();
                    let speeds = [(0, "Fastest"), (4, "4×"), (8, "8×"), (16, "16×"), (24, "24×"), (32, "32×")];
                    choice(ui, "Speed", &mut reading.speed, &speeds);
                    choice(ui, "Gaps between tracks", &mut draft.gap, &Gap::ALL.map(|g| (g, g.label(false))));
                });
                ui.checkbox(&mut draft.eject, "Eject the disc when done");
            });
            section(ui, "Internet", |ui| {
                let network = &mut draft.network;
                ui.checkbox(&mut network.musicbrainz, "Names from MusicBrainz");
                ui.checkbox(&mut network.cover_art, "Covers from the Cover Art Archive");
                ui.checkbox(&mut network.accuraterip, "Compare with AccurateRip");
                ui.checkbox(&mut network.ctdb, "Compare with the CUETools database");
                Grid::new("network").num_columns(2).show(ui, |ui| {
                    let sizes = [(500, "500 pixels"), (1200, "1200 pixels"), (0, "Original")];
                    choice(ui, "Cover size", &mut network.cover_size, &sizes);
                });
            });
            section(ui, "Window", |ui| {
                Grid::new("window").num_columns(2).show(ui, |ui| {
                    let looks = [(Look::System, "As the desktop"), (Look::Light, "Light"), (Look::Dark, "Dark")];
                    choice(ui, "Colours", &mut draft.look, &looks);
                });
            });
        });
    }

    fn drive_setup(&mut self, ui: &mut Ui, draft: &mut DriveDraft) {
        ui.label(&draft.name);
        ui.add_space(6.0);
        Grid::new("drive").num_columns(2).show(ui, |ui| {
            let label = ui.label("Offset in samples");
            ui.horizontal(|ui| {
                let mut value = draft.offset.unwrap_or(0);
                let edit = ui
                    .add(DragValue::new(&mut value).range(-3000..=3000))
                    .labelled_by(label.id);
                if edit.changed() {
                    draft.offset = Some(value);
                }
                if draft.offset.is_none() {
                    ui.label(RichText::new("not known").color(color(ui, Mood::Warning)));
                }
            });
            ui.end_row();
            ui.label("Cache");
            ui.horizontal(|ui| {
                ui.label(match draft.cache {
                    None => "is measured with the next rip".into(),
                    Some(0) => "none".into(),
                    Some(cache) => format!("{cache} sectors ({} KB)", cache * 2352 / 1024),
                });
                if draft.cache.is_some() && ui.button("Measure again").clicked() {
                    draft.cache = None;
                }
            });
            ui.end_row();
        });
        ui.add(Checkbox::new(
            &mut draft.use_c2,
            "Use the C2 errors the drive reports",
        ));
        ui.add(Checkbox::new(
            &mut draft.overread,
            "Read beyond the ends of the disc",
        ))
        .on_hover_text(
            "For the few samples that the offset pushes over the edge. Not all drives can do it.",
        );
        ui.add_space(6.0);
        ui.separator();
        ui.horizontal(|ui| {
            let is_busy = self.lookups.offset.is_waiting() || self.task.is_some();
            if ui
                .add_enabled(!is_busy, Button::new("Look up in the list"))
                .clicked()
            {
                self.lookups.ask_offset(ui.ctx(), draft.name.clone());
            }
            let is_known = self
                .loaded
                .as_ref()
                .is_some_and(|l| l.disc.is_drive && l.accuraterip.get().is_some());
            let find = ui.add_enabled(!is_busy && is_known, Button::new("Find with this disc"));
            if find
                .on_disabled_hover_text("Needs a disc that AccurateRip knows")
                .clicked()
            {
                draft.found = None;
                self.find_offset();
            }
            if is_busy {
                ui.spinner();
            }
        });
        match &draft.found {
            None => {}
            Some(Err(problem)) => {
                ui.label(RichText::new(problem).color(color(ui, Mood::Bad)));
            }
            Some(Ok(found)) if found.is_empty() => {
                ui.label("No offset fits two tracks of this disc. Try another disc.");
            }
            Some(Ok(found)) => {
                if found.len() > 1 {
                    ui.label("There are several pressings of this disc. Use the offset that another disc gives too.");
                }
                for candidate in found.iter().take(5) {
                    ui.horizontal(|ui| {
                        if ui.button(format!("Use {:+}", candidate.offset)).clicked() {
                            draft.offset = Some(candidate.offset);
                        }
                        ui.label(format!(
                            "{} tracks, {} other rips",
                            candidate.tracks, candidate.confidence
                        ));
                    });
                }
            }
        }
    }

    pub(super) fn show_dialog(&mut self, ctx: &Context) {
        // Taken out, so that its parts and the app can be changed together.
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let answers = dialog.answers();
        let frame = Frame::popup(&ctx.global_style()).inner_margin(16.0);
        let modal = Modal::new(Id::unique("dialog")).frame(frame).show(ctx, |ui| {
            let wide = matches!(dialog, Dialog::Settings(_));
            ui.set_width(if wide { 620.0 } else { 440.0 });
            match &mut dialog {
                Dialog::Settings(draft) => {
                    ui.heading("Settings");
                    self.settings(ui, draft);
                }
                Dialog::Drive(draft) => {
                    ui.heading("Drive");
                    self.drive_setup(ui, draft);
                }
                Dialog::About => {
                    ui.heading(VERSION);
                    ui.label("Rips audio CDs, and proves that the files are right.");
                    ui.add_space(6.0);
                    ui.label("Inspired by cyanrip. Compares with AccurateRip and the CUETools database, and takes names from MusicBrainz.");
                    ui.add_space(6.0);
                    ui.weak("Free software under the MIT license. No warranty.");
                }
                Dialog::Replace(files) => {
                    ui.heading("Replace the files?");
                    let count = files.len();
                    ui.label(format!("{count} of the files are already there. Each is replaced when the new one is finished and checked."));
                    for file in files.iter().take(4) {
                        ui.weak(file.display().to_string());
                    }
                    if count > 4 {
                        ui.weak(format!("and {} more", count - 4));
                    }
                }
                Dialog::Quit => {
                    ui.heading("Stop ripping?");
                    ui.label("Finished tracks stay. The track that is being read is lost.");
                }
                Dialog::Message(title, text) => {
                    ui.heading(title.as_str());
                    ui.label(text.as_str());
                }
            }
            ui.add_space(10.0);
            let (mut chosen, mut focused) = (None, false);
            Sides::new().show(
                ui,
                |ui| {
                    if matches!(dialog, Dialog::About) {
                        ui.hyperlink_to(format!("{} MusicBrainz", icon::GLOBE), "https://musicbrainz.org");
                    }
                },
                |ui| {
                    // Right to left: the default answer is outermost.
                    for (i, (label, answer)) in answers.iter().enumerate().rev() {
                        let button = ui.add(Button::new(*label).selected(i + 1 == answers.len()));
                        focused |= button.has_focus();
                        if button.clicked() {
                            chosen = Some(*answer);
                        }
                    }
                },
            );
            // Enter in a field, a list or on another button belongs to that one.
            let is_free = !focused && ui.memory(|m| m.focused().is_none());
            if is_free && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                chosen = answers.last().map(|(_, answer)| *answer);
            }
            chosen
        });
        let cancelled = modal.should_close().then_some(Answer::Close);
        match modal.inner.or(cancelled) {
            Some(answer) => self.answer(dialog, answer),
            None => self.dialog = Some(dialog),
        }
    }

    fn answer(&mut self, dialog: Dialog, answer: Answer) {
        match (answer, dialog) {
            (Answer::Close, Dialog::Drive(_)) => {
                // Do not go on measuring for nobody.
                self.stop();
            }
            (Answer::SaveSettings, Dialog::Settings(draft)) => self.change_config(|config| {
                // Those are changed elsewhere, perhaps in the meantime.
                let drives = std::mem::take(&mut config.drives);
                *config = Config { drives, ..*draft };
            }),
            (Answer::SaveDrive, Dialog::Drive(draft)) => {
                self.stop();
                let new = DriveConfig {
                    offset: draft.offset,
                    cache: draft.cache,
                    use_c2: draft.use_c2,
                    overread: draft.overread,
                };
                self.change_config(|config| {
                    config.drives.insert(draft.name, new);
                });
            }
            (Answer::Replace, _) => self.rip(true),
            (Answer::StopAndQuit, _) => {
                self.quit_after_rip = true;
                self.stop();
                // It may have ended while the question was open.
                if self.task.is_none() {
                    self.quit();
                }
            }
            _ => {}
        }
    }
}
