//! The window apart from its dialogs.

use super::dialogs::Dialog;
use super::{App, Mood, VERSION};
use crate::disc::{length, scan::Disc};
use crate::net::Found;
use crate::net::accuraterip::Match;
use crate::rip::job::{TrackReport, Verdict};
use crate::rip::{Gap, log};
use eframe::egui::style::ScrollStyle;
use eframe::egui::{
    Align, Align2, Button, Checkbox, Color32, ComboBox, CornerRadius, FontId, Frame, Grid, Image,
    Key, KeyboardShortcut, Label, Layout, Modifiers, OpenUrl, Panel, ProgressBar, RichText,
    ScrollArea, Sense, Sides, StrokeKind, TextEdit, Ui, WidgetInfo, accesskit::Role, pos2, vec2,
};
use egui_phosphor::regular as icon;
use std::path::PathBuf;

const COVER: f32 = 176.0;

const READ: KeyboardShortcut = KeyboardShortcut::new(Modifiers::NONE, Key::F5);
const OPEN: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::O);
const LOOK_UP: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::L);
const RIP: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::R);
const EJECT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::E);
const SETTINGS: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Comma);
const ABOUT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::NONE, Key::F1);

pub fn color(ui: &Ui, mood: Mood) -> Color32 {
    let rgb = Color32::from_rgb;
    match (mood, ui.visuals().dark_mode) {
        (Mood::Good, true) => rgb(110, 205, 130),
        (Mood::Good, false) => rgb(20, 115, 45),
        (Mood::Warning, true) => rgb(245, 180, 75),
        (Mood::Warning, false) => rgb(150, 85, 0),
        (Mood::Bad, true) => rgb(255, 125, 115),
        (Mood::Bad, false) => rgb(180, 30, 25),
    }
}

fn symbol(mood: Mood) -> &'static str {
    match mood {
        Mood::Good => icon::CHECK_CIRCLE,
        Mood::Warning => icon::WARNING,
        Mood::Bad => icon::X_CIRCLE,
    }
}

/// A large icon with its name below. True if it was clicked, or its keys were pressed.
fn tool(
    ui: &mut Ui,
    symbol: &str,
    name: &str,
    tip: &str,
    keys: Option<KeyboardShortcut>,
    enabled: bool,
) -> bool {
    let small = FontId::proportional(12.5);
    let width = ui.fonts_mut(|f| {
        f.layout_no_wrap(name.into(), small.clone(), Color32::WHITE)
            .size()
            .x
    });
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(width.max(36.0) + 16.0, 52.0), sense);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, name));
    let visuals = ui.style().interact(&response);
    let text = if enabled {
        visuals.text_color()
    } else {
        ui.visuals().weak_text_color().gamma_multiply(0.55)
    };
    if enabled && (response.hovered() || response.has_focus()) {
        let back = ui.visuals().text_color().gamma_multiply(0.14);
        ui.painter().rect_filled(rect, CornerRadius::same(6), back);
    }
    if response.has_focus() {
        let stroke = ui.visuals().selection.stroke;
        ui.painter().rect_stroke(
            rect.shrink(1.0),
            CornerRadius::same(6),
            stroke,
            StrokeKind::Inside,
        );
    }
    let (x, y) = (rect.center().x, rect.top());
    let painter = ui.painter();
    painter.text(
        pos2(x, y + 19.0),
        Align2::CENTER_CENTER,
        symbol,
        FontId::proportional(24.0),
        text,
    );
    painter.text(pos2(x, y + 42.0), Align2::CENTER_CENTER, name, small, text);
    let keys_text = keys
        .map(|keys| format!(" ({})", ui.ctx().format_shortcut(&keys)))
        .unwrap_or_default();
    let clicked = response
        .on_hover_text(format!("{tip}{keys_text}"))
        .clicked();
    enabled && (clicked || keys.is_some_and(|keys| ui.input_mut(|i| i.consume_shortcut(&keys))))
}

fn field(ui: &mut Ui, label: &str, text: &mut String, width: f32, enabled: bool) {
    let label = ui.label(label);
    let edit = TextEdit::singleline(text).desired_width(width);
    ui.add_enabled(enabled, edit).labelled_by(label.id);
}

fn found<T>(found: &Found<T>, is_waiting: bool) -> (&'static str, Option<&str>) {
    match found {
        _ if is_waiting => ("asking…", None),
        Found::NotAsked => ("not asked", None),
        Found::Yes(_) => ("found", None),
        Found::No => ("not found", None),
        Found::Failed(problem) => ("no answer", Some(problem)),
    }
}

/// The result of a track in a few words.
fn result(reports: &[TrackReport], disc: &Disc) -> Option<(Mood, String)> {
    let track = reports
        .iter()
        .find(|r| r.kind == crate::rip::job::Kind::Track)?;
    let doubts: usize = reports.iter().map(|r| r.doubts.len()).sum();
    if doubts > 0 {
        let s = if doubts == 1 { "" } else { "s" };
        return Some((Mood::Warning, format!("{doubts} doubtful sector{s}")));
    }
    let mut parts = Vec::new();
    if let Some(Match::Exact { confidence, .. } | Match::Shifted { confidence, .. }) =
        track.accuraterip
    {
        parts.push(format!("AccurateRip {confidence}"));
    }
    if let Some(found) = track.ctdb.filter(|m| m.confidence > 0) {
        parts.push(format!("CTDB {}", found.confidence));
    }
    if parts.is_empty() {
        parts.push(
            match track.verdict(disc.is_drive) {
                Verdict::Copied => "Copied",
                Verdict::Consistent => "Read twice, same result",
                _ => "Read once",
            }
            .into(),
        );
    }
    Some((Mood::Good, parts.join(" · ")))
}

fn details(reports: &[TrackReport], disc: &Disc) -> String {
    let mut lines = Vec::new();
    for report in reports {
        lines.push(log::verdict(report.verdict(disc.is_drive)).to_owned());
        lines.push(format!("CRC32 {:08X}", report.crc));
        if let Some(found) = report.accuraterip {
            lines.push(format!("AccurateRip: {}", log::accuraterip(found)));
        }
        if let Some(found) = report.ctdb {
            lines.push(format!(
                "CUETools DB: matches {} of {}",
                found.confidence, found.total
            ));
        }
        if report.repaired > 0 {
            lines.push(format!("{} sectors repaired", report.repaired));
        }
        if report.hdcd == Some(true) {
            lines.push("Has HDCD codes".into());
        }
        lines.extend(report.files.iter().map(|f| f.display().to_string()));
    }
    lines.join("\n")
}

impl App {
    pub(super) fn toolbar(&mut self, ui: &mut Ui) {
        let idle = self.is_idle();
        let has_disc = self.loaded.is_some();
        let has_drive = !self.drives.is_empty();
        let can_rip = idle
            && self
                .loaded
                .as_ref()
                .is_some_and(|l| l.selected.contains(&true));
        Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                if tool(
                    ui,
                    icon::DISC,
                    "Read disc",
                    "Read the disc in the drive",
                    Some(READ),
                    idle,
                ) {
                    self.load_drive();
                }
                if tool(
                    ui,
                    icon::FOLDER_OPEN,
                    "Open image",
                    "Open a CUE sheet",
                    Some(OPEN),
                    idle,
                ) {
                    self.open_image();
                }
                let tip = "Look for names, cover and checksums again";
                if tool(
                    ui,
                    icon::GLOBE,
                    "Look up",
                    tip,
                    Some(LOOK_UP),
                    idle && has_disc,
                ) {
                    self.look_up();
                }
                ui.separator();
                if self.task.is_some() || self.waiting.is_some() {
                    let can_stop = self.dialog.is_none();
                    if tool(
                        ui,
                        icon::STOP_CIRCLE,
                        "Stop",
                        "Stop. Finished tracks stay",
                        None,
                        can_stop,
                    ) {
                        self.stop();
                    }
                } else if tool(
                    ui,
                    icon::DOWNLOAD_SIMPLE,
                    "Rip",
                    "Rip the chosen tracks",
                    Some(RIP),
                    can_rip,
                ) {
                    self.rip(false);
                }
                if tool(
                    ui,
                    icon::EJECT,
                    "Eject",
                    "Open the drive",
                    Some(EJECT),
                    idle && has_drive,
                ) {
                    self.eject();
                }
                ui.separator();
                let tip = "Offset and abilities of the drive";
                if tool(ui, icon::GAUGE, "Drive", tip, None, idle && has_drive) {
                    self.dialog = Dialog::drive(self);
                }
                if tool(
                    ui,
                    icon::SEAL_CHECK,
                    "Check log",
                    "Find out if a log was changed",
                    None,
                    idle,
                ) {
                    self.check_log();
                }
                ui.separator();
                if tool(
                    ui,
                    icon::GEAR_SIX,
                    "Settings",
                    "Files, formats and reading",
                    Some(SETTINGS),
                    idle,
                ) {
                    self.dialog = Some(Dialog::Settings(Box::new(self.config.value.clone())));
                }
                if tool(ui, icon::INFO, "About", "About riprust", Some(ABOUT), idle) {
                    self.dialog = Some(Dialog::About);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    self.drive_list(ui, idle)
                });
            });
            ui.add_space(2.0);
        });
        let dropped = ui.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_owned())
                .find(|p| !p.as_os_str().is_empty())
        });
        if let Some(path) = dropped.filter(|_| idle) {
            self.load(super::Source::Image(path));
        }
    }

    fn drive_list(&mut self, ui: &mut Ui, idle: bool) {
        let name = self
            .drives
            .get(self.drive)
            .map_or("No CD drive", |d| d.name.as_str())
            .to_owned();
        ui.add_enabled_ui(idle, |ui| {
            let list = ComboBox::from_id_salt("drive")
                .width(ui.available_width().min(230.0))
                .truncate()
                .selected_text(name)
                .show_ui(ui, |ui| {
                    for (i, drive) in self.drives.iter().enumerate() {
                        let text = format!("{} ({})", drive.name, drive.path.display());
                        ui.selectable_value(&mut self.drive, i, text);
                    }
                    if self.drives.is_empty() {
                        ui.weak("Connect a drive, then press Read disc.");
                    }
                });
            list.response.accessible_name("Drive in use");
        });
    }

    pub(super) fn status_bar(&self, ui: &mut Ui) {
        Panel::bottom("status").show(ui, |ui| {
            ui.add_space(3.0);
            let right = |ui: &mut Ui| {
                ui.label(RichText::new(VERSION).strong());
                ui.separator();
                match self.drive_config() {
                    Some((drive, config)) => {
                        let offset = config
                            .offset
                            .map_or("not known".into(), |o| format!("{o:+}"));
                        ui.label(format!("Offset {offset}"))
                            .on_hover_text(&drive.name);
                    }
                    None if self.loaded.is_some() => {
                        ui.label("Disc image");
                    }
                    None => {
                        ui.label("No drive");
                    }
                }
            };
            Sides::new()
                .shrink_left()
                .truncate()
                .show(ui, |ui| self.activity(ui), right);
            ui.add_space(1.0);
        });
    }

    fn activity(&self, ui: &mut Ui) {
        let Some(task) = &self.task else {
            if self.waiting.is_some() {
                ui.spinner();
                ui.label("Waiting for the databases");
                return;
            }
            match &self.loaded {
                None => ui.label("No disc"),
                Some(loaded) => {
                    let toc = &loaded.disc.toc;
                    let count = toc.audio().count();
                    let total = toc.audio().map(|i| toc.sectors(i)).sum();
                    let s = if count == 1 { "" } else { "s" };
                    ui.label(format!("Ready · {count} track{s}, {}", length(total)))
                }
            };
            return;
        };
        let step = self
            .loaded
            .as_ref()
            .and_then(|l| Some((l, l.step?)))
            .filter(|_| task.is_rip);
        let text = match step {
            _ if task.cancel.load(std::sync::atomic::Ordering::Relaxed) => "Stopping".into(),
            Some((loaded, (index, what))) => {
                format!("Track {}: {what}", loaded.disc.toc.tracks[index].number)
            }
            None => task.what.to_owned(),
        };
        let Some(share) = task.progress else {
            ui.spinner();
            ui.label(text);
            return;
        };
        let bar = ProgressBar::new(share)
            .desired_width(180.0)
            .text(format!("{:.0} %", share * 100.0));
        ui.add(bar).accessible_name("Progress");
        let gone = task.started.elapsed().as_secs_f32();
        let left = gone / share.max(0.001) * (1.0 - share);
        if share > 0.03 && gone > 5.0 && share < 1.0 {
            ui.label(format!(
                "{text} · about {} left",
                length((left * 75.0) as i32)
            ));
        } else {
            ui.label(text);
        }
    }

    pub(super) fn notice(&mut self, ui: &mut Ui) {
        let Some(notice) = &self.notice else { return };
        let mut is_closed = false;
        Panel::bottom("notice").show(ui, |ui| {
            ui.add_space(3.0);
            let color = color(ui, notice.mood);
            Sides::new().shrink_left().show(
                ui,
                |ui| {
                    ui.label(RichText::new(symbol(notice.mood)).color(color).size(18.0));
                    ui.add(Label::new(RichText::new(&notice.text).color(color)).wrap());
                },
                |ui| {
                    let close = Button::new(icon::X).frame_when_inactive(false);
                    is_closed = ui
                        .add(close)
                        .accessible_name("Hide the message")
                        .on_hover_text("Hide")
                        .clicked();
                    if let Some(folder) = &notice.folder
                        && ui.button("Open folder").clicked()
                    {
                        open_folder(folder.clone());
                    }
                },
            );
            ui.add_space(3.0);
        });
        if is_closed {
            self.notice = None;
        }
    }

    pub(super) fn disc(&mut self, ui: &mut Ui) {
        if self.loaded.is_none() {
            ui.vertical_centered(|ui| {
                ui.add_space((ui.available_height() / 2.0 - 110.0).max(10.0));
                ui.label(RichText::new(icon::DISC).size(84.0).weak());
                if self.task.is_some() {
                    ui.heading("Reading the disc…");
                    return;
                }
                ui.heading("Put in a CD and press Read disc");
                ui.weak("Or open a disc image: a CUE sheet with BIN or WAV files. It can be dropped here too.");
            });
            return;
        }
        self.album(ui);
        ui.add_space(4.0);
        ui.separator();
        self.tracks(ui);
    }

    fn album(&mut self, ui: &mut Ui) {
        let idle = self.is_idle();
        let waits = (
            self.lookups.names.is_waiting(),
            self.lookups.accuraterip.is_waiting(),
            self.lookups.ctdb.is_waiting(),
        );
        let is_loading_cover = self.lookups.covers.is_waiting();
        let Some(loaded) = &mut self.loaded else {
            return;
        };
        let (mut chosen, mut wants_cover, mut drops_cover) = (None, false, false);
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(COVER);
                let (rect, _) = ui.allocate_exact_size(vec2(COVER, COVER), Sense::hover());
                if let Some(texture) = &loaded.texture {
                    let image = Image::new(texture)
                        .max_size(rect.size())
                        .corner_radius(4.0)
                        .alt_text("Cover");
                    ui.put(rect, image);
                } else {
                    let back = ui.visuals().faint_bg_color;
                    ui.painter().rect_filled(rect, CornerRadius::same(4), back);
                    let color = ui.visuals().weak_text_color();
                    let text = if is_loading_cover {
                        icon::HOURGLASS
                    } else {
                        icon::IMAGE
                    };
                    ui.painter().text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        text,
                        FontId::proportional(48.0),
                        color,
                    );
                }
                ui.horizontal(|ui| {
                    wants_cover = ui.add_enabled(idle, Button::new("Choose cover…")).clicked();
                    let trash =
                        ui.add_enabled(idle && loaded.cover.is_some(), Button::new(icon::TRASH));
                    drops_cover = trash
                        .accessible_name("Remove the cover")
                        .on_hover_text("Remove the cover")
                        .clicked();
                });
            });
            ui.add_space(6.0);
            ui.vertical(|ui| {
                let wide = (ui.available_width() - 110.0).clamp(200.0, 700.0);
                let half = (wide - 118.0) / 2.0;
                let album = &mut loaded.album;
                Grid::new("album")
                    .num_columns(2)
                    .min_row_height(28.0)
                    .show(ui, |ui| {
                        field(ui, "Album", &mut album.title, wide, idle);
                        ui.end_row();
                        field(ui, "Artist", &mut album.artist, wide, idle);
                        ui.end_row();
                        for ((a, first), (b, second)) in [
                            (("Date", &mut album.date), ("Genre", &mut album.genre)),
                            (
                                ("Label", &mut album.label),
                                ("Catalogue no.", &mut album.catalog_number),
                            ),
                        ] {
                            ui.label(a);
                            ui.horizontal(|ui| {
                                let edit = TextEdit::singleline(first).desired_width(half);
                                ui.add_enabled(idle, edit).accessible_name(a);
                                ui.allocate_ui_with_layout(
                                    vec2(96.0, 20.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        ui.set_min_width(96.0);
                                        ui.label(b);
                                    },
                                );
                                let edit = TextEdit::singleline(second).desired_width(half);
                                ui.add_enabled(idle, edit).accessible_name(b);
                            });
                            ui.end_row();
                        }
                        ui.label("Release");
                        ui.horizontal(|ui| {
                            if let Found::Yes(releases) = &loaded.releases {
                                let describe = |i: usize| {
                                    let r = &releases[i];
                                    let disc = if r.discs > 1 {
                                        format!("CD {} of {}", r.disc, r.discs)
                                    } else {
                                        String::new()
                                    };
                                    let sure = if r.is_exact {
                                        ""
                                    } else {
                                        "similar length only"
                                    };
                                    let parts = [
                                        &r.title,
                                        &r.date,
                                        &r.country,
                                        &r.label,
                                        &r.catalog_number,
                                        &r.comment,
                                        &disc,
                                        sure,
                                    ];
                                    parts
                                        .into_iter()
                                        .map(|p: &str| p)
                                        .filter(|p| !p.is_empty())
                                        .collect::<Vec<_>>()
                                        .join(" · ")
                                };
                                ui.add_enabled_ui(idle, |ui| {
                                    let list = ComboBox::from_id_salt("release")
                                        .width(wide + 8.0)
                                        .truncate()
                                        .selected_text(describe(loaded.release))
                                        .show_ui(ui, |ui| {
                                            for i in 0..releases.len() {
                                                if ui
                                                    .selectable_label(
                                                        i == loaded.release,
                                                        describe(i),
                                                    )
                                                    .clicked()
                                                {
                                                    chosen = Some(i);
                                                }
                                            }
                                        });
                                    list.response.accessible_name("Release");
                                });
                            } else {
                                ui.weak("Type in the names, or look them up.");
                                if matches!(loaded.releases, Found::No)
                                    && let Some(url) = loaded.disc.toc.submission_url()
                                    && ui.link("Add this disc to MusicBrainz").clicked()
                                {
                                    ui.ctx().open_url(OpenUrl::new_tab(url));
                                }
                            }
                        });
                        ui.end_row();
                        ui.label("Databases");
                        ui.horizontal(|ui| {
                            let releases = loaded.releases.get().map_or(0, Vec::len);
                            for (name, (state, problem)) in [
                                ("MusicBrainz", found(&loaded.releases, waits.0)),
                                ("AccurateRip", found(&loaded.accuraterip, waits.1)),
                                ("CUETools", found(&loaded.ctdb, waits.2)),
                            ] {
                                let mut text = format!("{name}: {state}");
                                if name == "MusicBrainz" && releases > 1 && !waits.0 {
                                    text = format!("{name}: {releases} releases");
                                }
                                match problem {
                                    Some(problem) => {
                                        let color = color(ui, Mood::Warning);
                                        ui.label(
                                            RichText::new(format!("{} {text}", icon::WARNING))
                                                .color(color),
                                        )
                                        .on_hover_text(problem)
                                    }
                                    None => ui.weak(text),
                                };
                            }
                        });
                        ui.end_row();
                    });
            });
        });
        if drops_cover {
            (loaded.cover, loaded.back, loaded.texture) = (None, None, None);
        }
        if wants_cover {
            self.choose_cover();
        }
        if let Some(index) = chosen {
            self.choose_release(index);
        }
    }

    fn tracks(&mut self, ui: &mut Ui) {
        let idle = self.is_idle();
        let is_ripping = self.is_ripping();
        let Some(loaded) = &mut self.loaded else {
            return;
        };
        let gap = ui.spacing().item_spacing.x;
        // The scroll bar must not cover the results.
        let rest = ui.available_width() - 14.0 - (24.0 + 26.0 + 56.0 + 200.0 + 226.0) - 7.0 * gap;
        let (title, artist) = ((rest * 0.58).max(90.0), (rest * 0.42).max(70.0));
        let widths = [24.0, 26.0, title, artist, 56.0, 200.0, 226.0];
        let cell = |ui: &mut Ui, width: f32, add: &mut dyn FnMut(&mut Ui)| {
            ui.allocate_ui_with_layout(
                vec2(width, 28.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_min_size(vec2(width, 28.0));
                    ui.set_max_width(width);
                    add(ui);
                },
            );
        };
        let audio: Vec<usize> = loaded.disc.toc.audio().collect();
        ui.horizontal(|ui| {
            let mut all = audio.iter().all(|&i| loaded.selected[i]);
            cell(ui, widths[0], &mut |ui| {
                let check = ui.add_enabled(idle, Checkbox::without_text(&mut all));
                if check
                    .accessible_name("All tracks")
                    .on_hover_text("All tracks")
                    .changed()
                {
                    audio.iter().for_each(|&i| loaded.selected[i] = all);
                }
            });
            for (width, text) in
                widths[1..]
                    .iter()
                    .zip(["#", "Title", "Artist", "Length", "Gap in front", "Result"])
            {
                cell(ui, *width, &mut |ui| {
                    ui.strong(text);
                });
            }
        });
        ui.spacing_mut().scroll = ScrollStyle::solid();
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for i in 0..loaded.disc.toc.tracks.len() {
                let track = &loaded.disc.toc.tracks[i];
                let is_current = is_ripping && loaded.step.is_some_and(|(index, _)| index == i);
                let back = if is_current {
                    ui.visuals().selection.bg_fill.gamma_multiply(0.35)
                } else if i % 2 == 0 {
                    ui.visuals().faint_bg_color
                } else {
                    Color32::TRANSPARENT
                };
                let number = track.number;
                Frame::NONE.fill(back).corner_radius(4.0).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        cell(ui, widths[0], &mut |ui| {
                            let check = Checkbox::without_text(&mut loaded.selected[i]);
                            ui.add_enabled(idle && !track.is_data, check)
                                .accessible_name(format!("Rip track {number}"));
                        });
                        cell(ui, widths[1], &mut |ui| {
                            ui.label(format!("{number}"));
                        });
                        if track.is_data {
                            cell(ui, widths[2] + widths[3] + gap, &mut |ui| {
                                ui.weak("Data, not audio");
                            });
                        } else {
                            let names = &mut loaded.names[i];
                            let hint = format!("Track {number:02}");
                            for (width, text, hint, name) in [
                                (widths[2], &mut names.title, hint.as_str(), "Title"),
                                (
                                    widths[3],
                                    &mut names.artist,
                                    loaded.album.artist.as_str(),
                                    "Artist",
                                ),
                            ] {
                                cell(ui, width, &mut |ui| {
                                    let edit = TextEdit::singleline(text)
                                        .hint_text(hint)
                                        .desired_width(width - 8.0);
                                    ui.add_enabled(idle, edit)
                                        .accessible_name(format!("{name} of track {number}"));
                                });
                            }
                        }
                        cell(ui, widths[4], &mut |ui| {
                            ui.label(length(loaded.disc.toc.sectors(i)));
                            if track.pre_emphasis {
                                ui.label(RichText::new("PRE").small())
                                    .on_hover_text("Recorded with pre-emphasis");
                            }
                        });
                        cell(ui, widths[5], &mut |ui| {
                            let Some(start) = loaded.disc.gaps[i].filter(|_| !track.is_data) else {
                                return;
                            };
                            let sectors = track.start - start;
                            let choice = &mut loaded.gaps[i];
                            ui.add_enabled_ui(idle && loaded.selected[i], |ui| {
                                let list = ComboBox::from_id_salt(("gap", number))
                                    .width(widths[5] - 8.0)
                                    .truncate()
                                    .selected_text(format!(
                                        "{:.1} s · {}",
                                        f64::from(sectors) / 75.0,
                                        choice.label(i == 0)
                                    ))
                                    .show_ui(ui, |ui| {
                                        for gap in Gap::ALL {
                                            ui.selectable_value(choice, gap, gap.label(i == 0));
                                        }
                                    });
                                list.response
                                    .accessible_name(format!("Gap in front of track {number}"));
                            });
                        });
                        cell(ui, widths[6], &mut |ui| {
                            let reports = &loaded.reports[i];
                            if let Some((mood, text)) = result(reports, &loaded.disc) {
                                let color = color(ui, mood);
                                let text =
                                    RichText::new(format!("{} {text}", symbol(mood))).color(color);
                                ui.add(Label::new(text).truncate().sense(Sense::hover()))
                                    .on_hover_text(details(reports, &loaded.disc));
                            } else if let Some((_, what)) = loaded.step.filter(|_| is_current) {
                                ui.spinner();
                                ui.label(what);
                            }
                        });
                    });
                });
            }
        });
    }
}

/// With the file manager of the desktop.
fn open_folder(folder: PathBuf) {
    std::thread::spawn(move || {
        // Waits, so that no dead process is left behind.
        let _ = std::process::Command::new("xdg-open").arg(folder).status();
    });
}
