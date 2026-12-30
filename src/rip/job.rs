//! Rips a disc: reads, compares, encodes, checks and names the files.

use super::checksum::{self, MARGIN, Place};
use super::cue::{self, CueTrack, Placed};
use super::encode::{self, Bitrates, Fingerprint, Format, Pcm};
use super::naming::{self, Characters};
use super::read::{self, Doubt, Reader, Request, Stop};
use super::tags::{self, Gain, Tags};
use super::{Album, Gap, Names, emphasis, log};
use crate::atomic_file;
use crate::disc::device::Device;
use crate::disc::scan::Disc;
use crate::disc::{FRAME, SAMPLES, SECTOR, length};
use crate::net::coverart::Picture;
use crate::net::{Found, accuraterip, ctdb};
use ebur128::{EbuR128, Mode};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::SystemTime;

/// Louder than this is sound. Some gaps have a sample or two of dither.
const SILENCE: u16 = 2;

/// What the files should be like.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Output {
    pub folder: PathBuf,
    pub folder_name: String,
    pub file_name: String,
    pub characters: Characters,
    pub formats: Vec<Format>,
    /// Kilobits per second, 0 for the best variable bitrate.
    pub mp3_bitrate: u32,
    pub opus_bitrate: u32,
    /// Correct pre-emphasis in lossless files too, which makes them 24-bit.
    pub correct_emphasis: bool,
    pub replay_gain: bool,
    pub embed_cover: bool,
    pub save_cover: bool,
    pub cue: bool,
    pub find_hdcd: bool,
}

impl Default for Output {
    fn default() -> Self {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
        Self {
            folder: home.join("Music"),
            folder_name: "{albumartist}/{album}[ ({year})][ - CD {disc}]".into(),
            file_name: "{track} - {title}".into(),
            characters: Characters::default(),
            formats: vec![Format::Flac],
            mp3_bitrate: 0,
            opus_bitrate: 160,
            correct_emphasis: false,
            replay_gain: true,
            embed_cover: true,
            save_cover: true,
            cue: true,
            find_hdcd: true,
        }
    }
}

#[derive(Clone)]
pub struct Plan {
    pub disc: Disc,
    pub album: Album,
    /// These three have an entry for every track of the disc, also for data.
    pub names: Vec<Names>,
    pub selected: Vec<bool>,
    pub gaps: Vec<Gap>,
    pub cover: Option<Picture>,
    pub back: Option<Picture>,
    pub read: read::Options,
    pub output: Output,
    pub accuraterip: Found<accuraterip::Database>,
    pub ctdb: Found<ctdb::Database>,
    /// The user has agreed to lose files that are already there.
    pub replace: bool,
    /// For the log.
    pub notes: Vec<String>,
}

#[derive(Debug)]
pub enum Event {
    /// Which track is worked on, and what is being done.
    Step(usize, &'static str),
    /// Of everything, from 0 to 1.
    Progress(f32),
    Track(TrackReport),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Track,
    /// The gap in front of the track, as a file of its own.
    Gap,
}

#[derive(Clone, Debug)]
pub struct TrackReport {
    /// Position in the track list.
    pub index: usize,
    pub kind: Kind,
    /// Sectors from the start of the track.
    pub doubts: Vec<(i32, Doubt)>,
    pub repaired: usize,
    pub passes: u32,
    pub filled: i64,
    /// CRC32 of the audio between the track marks.
    pub crc: u32,
    pub sums: checksum::AccurateRip,
    pub accuraterip: Option<accuraterip::Match>,
    pub ctdb: Option<ctdb::Match>,
    pub hdcd: Option<bool>,
    pub gain: Option<Gain>,
    pub files: Vec<PathBuf>,
}

/// How sure it is that a track is right, best first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Others got the same.
    Confirmed,
    /// Every sector gave the same result at least twice.
    Consistent,
    /// Read once, without errors.
    Once,
    /// Copied from an image.
    Copied,
    Doubtful,
}

impl TrackReport {
    pub fn verdict(&self, is_drive: bool) -> Verdict {
        use accuraterip::Match::{Exact, Shifted};
        let is_known = matches!(self.accuraterip, Some(Exact { .. } | Shifted { .. }))
            || self.ctdb.is_some_and(|m| m.confidence > 0);
        if !self.doubts.is_empty() {
            Verdict::Doubtful
        } else if is_known {
            Verdict::Confirmed
        } else if !is_drive {
            Verdict::Copied
        } else if self.passes >= 2 {
            Verdict::Consistent
        } else {
            Verdict::Once
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Running,
    Finished,
    Cancelled,
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct Report {
    pub started: SystemTime,
    pub outcome: Outcome,
    pub tracks: Vec<TrackReport>,
    pub album_gain: Option<Gain>,
    /// Everything else the user should know.
    pub notes: Vec<String>,
    /// One for each format.
    pub folders: Vec<PathBuf>,
}

struct File {
    index: usize,
    kind: Kind,
    /// In the folder, without extension.
    name: String,
}

struct Layout {
    folders: Vec<(Format, PathBuf)>,
    files: Vec<File>,
    /// Name of the log and the CUE sheet.
    album: String,
}

fn target(folder: &Path, name: &str, format: Format) -> PathBuf {
    folder.join(format!("{name}.{}", format.extension()))
}

impl Plan {
    /// The gap in front of a track that will be ripped, and what happens to it.
    /// Tracks that are not ripped leave their gap where players have it.
    fn gap(&self, index: usize) -> Option<(i32, Gap)> {
        let start = *self.disc.gaps.get(index)?.as_ref()?;
        let is_used = !self.disc.toc.tracks[index].is_data && (self.selected[index] || index > 0);
        let choice = if self.selected[index] {
            self.gaps[index]
        } else {
            Gap::Auto
        };
        (is_used && start < self.disc.toc.tracks[index].start).then_some((start, choice))
    }

    /// The end of the file of a track: without the next gap, if that goes elsewhere.
    fn file_end(&self, index: usize) -> i32 {
        let end = self.disc.toc.end(index);
        match self.gap(index + 1) {
            Some((start, choice)) if choice != Gap::Auto => start.min(end),
            _ => end,
        }
    }

    fn chosen(&self) -> impl Iterator<Item = usize> + '_ {
        self.disc.toc.audio().filter(|&i| self.selected[i])
    }

    /// All audio of the disc, so that album gain and CUE sheet make sense.
    fn is_whole(&self) -> bool {
        self.disc.toc.audio().all(|i| self.selected[i])
    }

    fn names_for(&self, index: usize, kind: Kind) -> Names {
        let mut names = self.names[index].clone();
        let number = self.disc.toc.tracks[index].number;
        if names.title.trim().is_empty() {
            names.title = format!("Track {number:02}");
        }
        if names.artist.trim().is_empty() {
            names.artist.clone_from(&self.album.artist);
        }
        if kind == Kind::Gap {
            // The codes belong to the track, not to its gap.
            let title = if index == 0 {
                "Hidden track".into()
            } else {
                names.title + " (gap)"
            };
            names = Names {
                title,
                artist: names.artist,
                ..Names::default()
            };
        }
        names
    }

    fn value(&self, field: &str, format: Format, file: Option<(usize, Kind)>) -> String {
        let album = &self.album;
        let or = |text: &str, other: &str| {
            let text = if text.trim().is_empty() { other } else { text };
            text.to_owned()
        };
        let number = |n: u32| {
            if album.discs > 1 && n > 0 {
                n.to_string()
            } else {
                String::new()
            }
        };
        match field {
            "albumartist" => or(&album.artist, "Unknown artist"),
            "album" => or(&album.title, "Unknown album"),
            "year" => album.date.chars().take(4).collect(),
            "date" => album.date.clone(),
            "genre" => album.genre.clone(),
            "edition" => album.comment.clone(),
            "label" => album.label.clone(),
            "catalognumber" => album.catalog_number.clone(),
            "disc" => number(album.disc),
            "discs" => number(album.discs),
            "disctitle" => album.disc_title.clone(),
            "format" => format.name().into(),
            _ => {
                let Some((index, kind)) = file else {
                    return String::new();
                };
                let names = self.names_for(index, kind);
                match field {
                    "track" if kind == Kind::Gap && index == 0 => "00".into(),
                    "track" => format!("{:02}", self.disc.toc.tracks[index].number),
                    "title" => names.title,
                    "artist" => or(&names.artist, "Unknown artist"),
                    _ => String::new(),
                }
            }
        }
    }

    fn layout(&self) -> Result<Layout, String> {
        let output = &self.output;
        if output.formats.is_empty() {
            return Err("No file format is chosen.".into());
        }
        if self.chosen().next().is_none() {
            return Err("No track is chosen.".into());
        }
        if !output.folder.is_absolute() {
            return Err("The music folder needs a full path.".into());
        }
        let render = |template: &str, format, file| {
            naming::render(template, output.characters, &|field| {
                self.value(field, format, file)
            })
        };
        let mut folders = Vec::new();
        for &format in &output.formats {
            let name = render(&output.folder_name, format, None)
                .map_err(|e| format!("Folder name: {e}"))?;
            let mut folder = output.folder.join(name);
            if output.formats.len() > 1 && !output.folder_name.contains("{format}") {
                folder.push(format.name());
            }
            folders.push((format, folder));
        }
        let mut files = Vec::new();
        for index in self.chosen() {
            let own_gap = match self.gap(index) {
                Some((_, Gap::Separate)) => true,
                Some((_, Gap::Auto)) => index == 0,
                _ => false,
            };
            for kind in [Kind::Gap, Kind::Track] {
                if kind == Kind::Track || own_gap {
                    let name = render(&output.file_name, output.formats[0], Some((index, kind)))
                        .map_err(|e| format!("File name: {e}"))?;
                    files.push(File { index, kind, name });
                }
            }
        }
        // Also for file systems that do not tell upper from lower case.
        let mut seen = HashSet::new();
        for file in &files {
            if !seen.insert(file.name.to_lowercase()) {
                return Err(format!(
                    "Two files would get the name \"{}\". Put {{track}} into the file name.",
                    file.name
                ));
            }
        }
        let album = render("{album}[ - CD {disc}]", output.formats[0], None)?;
        Ok(Layout {
            folders,
            files,
            album,
        })
    }

    /// Writes the tags, and then checks that the file has the right audio.
    fn complete(&self, saved: &Saved, path: &Path, album_gain: Option<Gain>) -> Result<(), String> {
        let number = self.disc.toc.tracks[saved.index].number;
        let tags = Tags {
            album: &self.album,
            names: &self.names_for(saved.index, saved.kind),
            number: (saved.kind == Kind::Track).then_some(number),
            total: self.disc.toc.audio().count(),
            cover: self.cover.as_ref().filter(|_| self.output.embed_cover),
            track_gain: saved.gain,
            album_gain,
        };
        tags::write(path, saved.format, &tags)?;
        encode::verify(path, saved.format, saved.bits, saved.fingerprint)
    }

    /// Where the first file goes, to show it.
    pub fn example(&self) -> Result<PathBuf, String> {
        let layout = self.layout()?;
        let (format, folder) = &layout.folders[0];
        let file = layout.files.iter().find(|f| f.kind == Kind::Track);
        Ok(target(folder, file.map_or("", |f| &f.name), *format))
    }

    /// Finds what would go wrong, before anything is read. Returns the files that are
    /// already there.
    pub fn check(&self) -> Result<Vec<PathBuf>, String> {
        let layout = self.layout()?;
        let missing = encode::missing()?;
        if let Some(format) = self.output.formats.iter().find(|f| missing.contains(f)) {
            return Err(format!("This ffmpeg cannot write {}.", format.name()));
        }
        let sectors: i64 = self
            .chosen()
            .map(|i| i64::from(self.disc.toc.sectors(i)))
            .sum();
        // Enough for the worst case: audio that does not get smaller at all.
        let needed: u64 = self
            .output
            .formats
            .iter()
            .map(|f| sectors as u64 * SECTOR as u64 / if f.is_lossless() { 1 } else { 4 })
            .sum();
        let folder = &self.output.folder;
        let existing = folder
            .ancestors()
            .find(|p| p.exists())
            .unwrap_or(Path::new("/"));
        let space =
            rustix::fs::statvfs(existing).map_err(|e| format!("{}: {e}", existing.display()))?;
        let free = space.f_bavail.saturating_mul(space.f_frsize);
        if free < needed {
            return Err(format!(
                "There is not enough space in {}: {} MB may be needed, {} MB are free.",
                folder.display(),
                needed >> 20,
                free >> 20
            ));
        }
        let mut found = Vec::new();
        for (format, folder) in &layout.folders {
            let audio = layout
                .files
                .iter()
                .map(|f| target(folder, &f.name, *format));
            let cue = (self.output.cue && self.is_whole())
                .then(|| folder.join(format!("{}.cue", layout.album)));
            found.extend(audio.chain(cue).filter(|p| fs::symlink_metadata(p).is_ok()));
        }
        Ok(found)
    }
}

/// A file that is not finished. Goes away unless it gets its real name.
struct Unfinished {
    path: PathBuf,
    target: PathBuf,
}

impl Unfinished {
    fn new(target: PathBuf) -> Self {
        let name = target
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        Self {
            path: target.with_file_name(format!(".{name}.part")),
            target,
        }
    }

    fn finish(self, replace: bool) -> Result<PathBuf, String> {
        let problem = |e: std::io::Error| format!("Cannot save {}: {e}", self.target.display());
        if !replace && fs::symlink_metadata(&self.target).is_ok() {
            return Err(format!("{} already exists.", self.target.display()));
        }
        fs::rename(&self.path, &self.target).map_err(problem)?;
        Ok(self.target.clone())
    }
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        // Not there any more if it was finished.
        let _ = fs::remove_file(&self.path);
    }
}

/// A finished file, to add the album gain later.
struct Saved {
    path: PathBuf,
    format: Format,
    bits: u16,
    fingerprint: Fingerprint,
    index: usize,
    kind: Kind,
    gain: Option<Gain>,
}

/// Loudness of the audio as it is, and with corrected pre-emphasis.
struct Meters {
    plain: EbuR128,
    corrected: Option<EbuR128>,
}

fn meter(pcm: Pcm) -> Result<EbuR128, String> {
    let problem = |e| format!("Cannot measure the loudness: {e}");
    let mut meter = EbuR128::new(2, 44_100, Mode::I | Mode::TRUE_PEAK).map_err(problem)?;
    let width = usize::from(pcm.bits / 8);
    for block in pcm.data.chunks(width * 2 * 4410) {
        // To the upper end of 32 bits, whatever the width.
        let samples: Vec<i32> = block
            .chunks_exact(width)
            .map(|s| {
                let mut bytes = [0; 4];
                bytes[4 - width..].copy_from_slice(s);
                i32::from_le_bytes(bytes)
            })
            .collect();
        meter.add_frames_i32(&samples).map_err(problem)?;
    }
    Ok(meter)
}

/// `None` for silence, which has no loudness.
fn gain<'a>(meters: impl Iterator<Item = &'a EbuR128> + Clone) -> Option<Gain> {
    let lufs = EbuR128::loudness_global_multiple(meters.clone()).ok()?;
    let peaks = meters.flat_map(|m| [m.true_peak(0), m.true_peak(1)]);
    let peak = peaks.filter_map(Result::ok).fold(0.0, f64::max);
    lufs.is_finite().then_some(Gain { lufs, peak })
}

fn is_silent(audio: &[u8]) -> bool {
    audio
        .as_chunks::<2>()
        .0
        .iter()
        .all(|s| i16::from_le_bytes([s[0], s[1]]).unsigned_abs() <= SILENCE)
}

fn panicked<T>() -> Result<T, String> {
    Err("The encoder failed.".into())
}

struct Job<'a> {
    plan: &'a Plan,
    options: read::Options,
    layout: Layout,
    logs: Vec<PathBuf>,
    report: Report,
    saved: Vec<Saved>,
    meters: Vec<Meters>,
    /// Sectors read so far, and in total.
    done: i64,
    total: i64,
    /// The gap in front of this track was left out because it is silent.
    is_hidden_silent: bool,
    cancel: &'a AtomicBool,
    send: &'a mut dyn FnMut(Event),
}

/// A piece of the disc: `start` and `end` in sectors.
struct Piece {
    start: i32,
    data: Vec<u8>,
    doubts: Vec<(i32, Doubt)>,
    repaired: usize,
    passes: u32,
    filled: i64,
}

/// Rips the disc. Everything that goes wrong is in the report, and in the log.
pub fn run(
    plan: &Plan,
    device: &mut dyn Device,
    cancel: &AtomicBool,
    send: &mut dyn FnMut(Event),
) -> Report {
    let mut report = Report {
        started: SystemTime::now(),
        outcome: Outcome::Running,
        tracks: Vec::new(),
        album_gain: None,
        notes: plan.notes.clone(),
        folders: Vec::new(),
    };
    let layout = match plan.check() {
        Ok(existing) if !plan.replace && !existing.is_empty() => {
            Err(format!("{} already exists.", existing[0].display()))
        }
        Ok(_) => plan.layout(),
        Err(problem) => Err(problem),
    };
    let layout = match layout {
        Ok(layout) => layout,
        Err(problem) => {
            report.outcome = Outcome::Failed(problem);
            return report;
        }
    };
    report.folders = layout
        .folders
        .iter()
        .map(|(_, folder)| folder.clone())
        .collect();
    let mut options = plan.read.clone();
    if !device.is_drive() {
        options.offset = 0;
    }
    let mut job = Job {
        plan,
        options,
        layout,
        logs: Vec::new(),
        report,
        saved: Vec::new(),
        meters: Vec::new(),
        done: 0,
        total: plan
            .chosen()
            .map(|i| i64::from(plan.disc.toc.sectors(i)))
            .sum(),
        is_hidden_silent: false,
        cancel,
        send,
    };
    device.lock(true);
    device.set_speed(plan.read.speed);
    let result = job.rip(device);
    device.set_speed(0);
    device.lock(false);
    let result = result.and_then(|()| job.finish().map_err(Stop::Failed));
    job.report.outcome = match result {
        Ok(()) => Outcome::Finished,
        Err(Stop::Cancelled) => Outcome::Cancelled,
        Err(Stop::Failed(problem)) => Outcome::Failed(problem),
    };
    if let Err(problem) = job.write_logs()
        && !matches!(job.report.outcome, Outcome::Failed(_))
    {
        job.report.outcome = Outcome::Failed(problem);
    }
    job.report
}

impl Job<'_> {
    fn write_logs(&self) -> Result<(), String> {
        let text = log::write(self.plan, &self.report);
        for path in &self.logs {
            atomic_file::write(path, text.as_bytes())
                .map_err(|e| format!("Cannot write {}: {e}", path.display()))?;
        }
        Ok(())
    }

    fn prepare(&mut self) -> Result<(), String> {
        for (_, folder) in &self.layout.folders {
            let problem = |e| format!("Cannot create {}: {e}", folder.display());
            fs::create_dir_all(folder).map_err(problem)?;
            // Old logs stay: they belong to files that may still be there.
            let name = |n: u32| match n {
                1 => format!("{}.log", self.layout.album),
                n => format!("{} ({n}).log", self.layout.album),
            };
            let free = (1..)
                .map(|n| folder.join(name(n)))
                .find(|p| fs::symlink_metadata(p).is_err());
            self.logs.extend(free);
            if self.plan.output.save_cover {
                for (side, picture) in [("cover", &self.plan.cover), ("back", &self.plan.back)] {
                    let Some(picture) = picture else { continue };
                    let path = folder.join(format!("{side}.{}", picture.extension()));
                    if self.plan.replace || fs::symlink_metadata(&path).is_err() {
                        atomic_file::write(&path, &picture.data)
                            .map_err(|e| format!("Cannot write {}: {e}", path.display()))?;
                    }
                }
            }
        }
        self.write_logs()
    }

    fn rip(&mut self, device: &mut dyn Device) -> Result<(), Stop> {
        self.prepare().map_err(Stop::Failed)?;
        let plan = self.plan;
        let mut previous: Option<Piece> = None;
        for index in plan.chosen() {
            let start = plan.disc.toc.tracks[index].start;
            let mut lead = Vec::new();
            if let Some((from, choice)) = plan.gap(index)
                && (choice == Gap::Prepend
                    || choice == Gap::Separate
                    || (choice == Gap::Auto && index == 0))
            {
                // Mostly read already, with the track before.
                let part = previous
                    .take()
                    .filter(|p| p.start <= from && index > 0 && plan.selected[index - 1]);
                let gap = match part {
                    Some(mut piece) => {
                        piece.data.drain(..(from - piece.start) as usize * SECTOR);
                        piece.doubts.retain(|(lba, _)| *lba >= from);
                        Piece {
                            start: from,
                            ..piece
                        }
                    }
                    None => {
                        (self.send)(Event::Step(index, "Reading the gap"));
                        self.read(device, index, (from, start), &|_| false, 0)?
                    }
                };
                match choice {
                    Gap::Auto if is_silent(&gap.data) => {
                        self.is_hidden_silent = true;
                        let time = length(start - from);
                        self.report
                            .notes
                            .push(format!("The gap in front of track 1 ({time}) is silent."));
                    }
                    Gap::Prepend => lead = gap.data,
                    _ => self.save_gap(index, gap)?,
                }
            }
            previous = Some(self.track(device, index, lead)?);
        }
        Ok(())
    }

    /// Reads sectors of the disc, corrected by the offset, with a margin on both sides.
    fn read(
        &mut self,
        device: &mut dyn Device,
        index: usize,
        (start, end): (i32, i32),
        confirm: &dyn Fn(&[u8]) -> bool,
        margin: i64,
    ) -> Result<Piece, Stop> {
        let (rank, count) = self.rank(index);
        let sectors = i64::from(end - start);
        let mut reader = Reader {
            device,
            options: &self.options,
            cancel: self.cancel,
            bounds: self.plan.disc.toc.audio_run(index),
        };
        let request = Request {
            start: i64::from(start) * SAMPLES,
            samples: sectors * SAMPLES,
            margin,
            confirm,
            blind: (
                if rank == 0 { 5 } else { 0 },
                if rank + 1 == count { 5 } else { 0 },
            ),
        };
        let (done, total, send) = (self.done, self.total.max(1), &mut self.send);
        let audio = reader.range(&request, &mut |share| {
            if margin > 0 {
                send(Event::Progress(
                    (done as f32 + share * sectors as f32) / total as f32,
                ));
            }
        })?;
        let offset = i64::from(self.options.offset);
        let mut doubts = audio.doubts;
        for (lba, _) in &mut doubts {
            // From the sector of the drive to the one of the disc.
            let real = (i64::from(*lba) * SAMPLES - offset).div_euclid(SAMPLES);
            *lba = (real as i32).clamp(start, end - 1);
        }
        doubts.dedup();
        Ok(Piece {
            start,
            data: audio.data,
            doubts,
            repaired: audio.repaired,
            passes: audio.passes,
            filled: audio.filled,
        })
    }

    /// Position among the audio tracks, and their number.
    fn rank(&self, index: usize) -> (usize, usize) {
        let audio = self.plan.disc.toc.audio();
        audio.fold((0, 0), |(rank, count), i| {
            (rank + usize::from(i < index), count + 1)
        })
    }

    fn save_gap(&mut self, index: usize, gap: Piece) -> Result<(), Stop> {
        let mut report = TrackReport {
            index,
            kind: Kind::Gap,
            crc: checksum::crc(&gap.data),
            sums: checksum::AccurateRip::default(),
            doubts: gap
                .doubts
                .iter()
                .map(|(lba, doubt)| (lba - gap.start, *doubt))
                .collect(),
            repaired: gap.repaired,
            passes: gap.passes,
            filled: gap.filled,
            accuraterip: None,
            ctdb: None,
            hdcd: None,
            gain: None,
            files: Vec::new(),
        };
        self.save(&mut report, &gap.data)?;
        self.publish(report)
    }

    fn publish(&mut self, report: TrackReport) -> Result<(), Stop> {
        self.report.tracks.push(report.clone());
        (self.send)(Event::Track(report));
        self.write_logs().map_err(Stop::Failed)
    }

    /// Returns the audio between the track marks.
    fn track(
        &mut self,
        device: &mut dyn Device,
        index: usize,
        lead: Vec<u8>,
    ) -> Result<Piece, Stop> {
        let plan = self.plan;
        let toc = &plan.disc.toc;
        let (start, end) = (toc.tracks[index].start, toc.end(index));
        let (rank, count) = self.rank(index);
        let place = Place {
            is_first: rank == 0,
            is_last: rank + 1 == count,
        };
        let edge = MARGIN * FRAME;
        (self.send)(Event::Step(index, "Reading"));
        // Two others: one alone could be an earlier rip of the same scratch.
        let is_known = |wide: &[u8]| {
            let sums = || checksum::accuraterip(&wide[edge..wide.len() - edge], place);
            let database = plan.accuraterip.get();
            let found = database.and_then(|d| d.exact(rank, &sums()));
            matches!(
                found,
                Some(accuraterip::Match::Exact {
                    confidence: 2..,
                    ..
                })
            )
        };
        let mut piece = self.read(
            device,
            index,
            (start, end),
            &is_known,
            MARGIN as i64 / SAMPLES,
        )?;
        self.done += i64::from(end - start);
        (self.send)(Event::Step(index, "Comparing"));
        let wide = &piece.data;
        let audio = &wide[edge..wide.len() - edge];
        if !piece.doubts.is_empty() && is_known(wide) {
            // The votes chose right, except where the database does not look.
            let before = piece.doubts.len();
            piece.doubts.retain(|(lba, _)| {
                (place.is_first && *lba < start + 5) || (place.is_last && *lba >= end - 5)
            });
            piece.repaired += before - piece.doubts.len();
        }
        let first_start = toc.audio().next().map_or(0, |i| toc.tracks[i].start);
        let last_end = toc.audio().next_back().map_or(0, |i| toc.end(i));
        let disc_samples = i64::from(last_end - first_start) * SAMPLES;
        let (accuraterip, ctdb) = std::thread::scope(|scope| {
            let other = scope.spawn(|| {
                let database = plan.ctdb.get()?;
                Some(database.compare(rank, wide, place, disc_samples as usize))
            });
            let ours = plan.accuraterip.get().map(|d| d.compare(rank, wide, place));
            (ours, other.join().ok().flatten())
        });
        let mut report = TrackReport {
            index,
            kind: Kind::Track,
            doubts: piece
                .doubts
                .iter()
                .map(|(lba, doubt)| (lba - start, *doubt))
                .collect(),
            repaired: piece.repaired,
            passes: piece.passes,
            filled: piece.filled,
            crc: checksum::crc(audio),
            sums: checksum::accuraterip(audio, place),
            accuraterip,
            ctdb,
            hdcd: None,
            gain: None,
            files: Vec::new(),
        };
        let body = &audio[..(plan.file_end(index) - start) as usize * SECTOR];
        let content = if lead.is_empty() {
            Cow::Borrowed(body)
        } else {
            Cow::Owned([&lead, body].concat())
        };
        self.save(&mut report, &content)?;
        self.publish(report)?;
        let end = piece.data.len() - edge;
        piece.data.truncate(end);
        piece.data.drain(..edge);
        Ok(piece)
    }

    /// Writes the files of a track in all formats.
    fn save(&mut self, report: &mut TrackReport, content: &[u8]) -> Result<(), Stop> {
        if self.cancel.load(Relaxed) {
            return Err(Stop::Cancelled);
        }
        let (index, kind) = (report.index, report.kind);
        (self.send)(Event::Step(index, "Encoding"));
        let output = &self.plan.output;
        let is_emphasised = self.plan.disc.toc.tracks[index].pre_emphasis;
        let is_corrected =
            |format: Format| is_emphasised && (output.correct_emphasis || !format.is_lossless());
        let corrected = output
            .formats
            .iter()
            .any(|f| is_corrected(*f))
            .then(|| emphasis::remove(content));
        let plain = Pcm {
            data: content,
            bits: 16,
        };
        let corrected = corrected.as_deref().map(|data| Pcm { data, bits: 24 });
        let pcm = |format| {
            if is_corrected(format) {
                corrected.unwrap_or(plain)
            } else {
                plain
            }
        };
        let Some(name) = self
            .layout
            .files
            .iter()
            .find(|f| (f.index, f.kind) == (index, kind))
        else {
            return Ok(());
        };
        let bitrates = Bitrates {
            mp3: output.mp3_bitrate,
            opus: output.opus_bitrate,
        };
        let mut unfinished = Vec::new();
        for (format, folder) in &self.layout.folders {
            let path = target(folder, &name.name, *format);
            if let Some(folder) = path.parent() {
                fs::create_dir_all(folder).map_err(|e| {
                    Stop::Failed(format!("Cannot create {}: {e}", folder.display()))
                })?;
            }
            unfinished.push((*format, Unfinished::new(path)));
        }

        let (encoded, meters, hdcd) = std::thread::scope(|scope| {
            let encoders: Vec<_> = unfinished
                .iter()
                .map(|(format, file)| {
                    scope.spawn(move || encode::encode(&file.path, *format, pcm(*format), bitrates))
                })
                .collect();
            let find_hdcd = output.find_hdcd && kind == Kind::Track;
            let hdcd = find_hdcd.then(|| scope.spawn(|| encode::has_hdcd(content)));
            let corrected = corrected.map(|pcm| scope.spawn(move || meter(pcm)));
            let plain = output.replay_gain.then(|| meter(plain));
            let corrected = corrected.map(|thread| thread.join().unwrap_or_else(|_| panicked()));
            let encoded: Result<(), String> = encoders
                .into_iter()
                .try_for_each(|thread| thread.join().unwrap_or_else(|_| panicked()));
            let hdcd = hdcd.map(|thread| thread.join().unwrap_or_else(|_| panicked()));
            let meters = plain.map(|plain| {
                Ok(Meters {
                    plain: plain?,
                    corrected: corrected.transpose()?,
                })
            });
            (encoded, meters.transpose(), hdcd)
        });
        encoded.map_err(Stop::Failed)?;
        let meters = meters.map_err(Stop::Failed)?;
        match hdcd {
            Some(Ok(found)) => report.hdcd = Some(found),
            Some(Err(problem)) => {
                let number = self.plan.disc.toc.tracks[index].number;
                self.report.notes.push(format!(
                    "Track {number} could not be checked for HDCD: {problem}"
                ));
            }
            None => {}
        }
        report.gain = meters
            .as_ref()
            .and_then(|m| gain(std::iter::once(&m.plain)));
        (self.send)(Event::Step(index, "Checking the files"));
        let mut saved = Vec::new();
        for (format, file) in &unfinished {
            let pcm = pcm(*format);
            let gain = meters.as_ref().and_then(|m| {
                let meter = m
                    .corrected
                    .as_ref()
                    .filter(|_| is_corrected(*format))
                    .unwrap_or(&m.plain);
                gain(std::iter::once(meter))
            });
            saved.push(Saved {
                path: file.target.clone(),
                format: *format,
                bits: pcm.bits,
                fingerprint: pcm.fingerprint(),
                index,
                kind,
                gain,
            });
        }
        let plan = self.plan;
        std::thread::scope(|scope| {
            let threads: Vec<_> = saved
                .iter()
                .zip(&unfinished)
                .map(|(saved, (_, file))| {
                    scope.spawn(move || plan.complete(saved, &file.path, None))
                })
                .collect();
            threads
                .into_iter()
                .try_for_each(|thread| thread.join().unwrap_or_else(|_| panicked()))
        })
        .map_err(Stop::Failed)?;
        for (_, file) in unfinished {
            report
                .files
                .push(file.finish(self.plan.replace).map_err(Stop::Failed)?);
        }
        self.saved.extend(saved);
        self.meters.extend(meters);
        Ok(())
    }

    /// What can only be done when all tracks are there.
    fn finish(&mut self) -> Result<(), String> {
        self.note_wrong_offset();
        if !self.plan.is_whole() {
            return Ok(());
        }
        if self.plan.output.cue {
            for (format, folder) in &self.layout.folders {
                let path = folder.join(format!("{}.cue", self.layout.album));
                atomic_file::write(&path, self.cue(*format).as_bytes())
                    .map_err(|e| format!("Cannot write {}: {e}", path.display()))?;
            }
        }
        let meters = std::mem::take(&mut self.meters);
        let plain = gain(meters.iter().map(|m| &m.plain));
        // Tracks without pre-emphasis count as they are.
        let corrected = gain(
            meters
                .iter()
                .map(|m| m.corrected.as_ref().unwrap_or(&m.plain)),
        );
        self.report.album_gain = plain;
        if plain.is_none() {
            return Ok(());
        }
        if let Some(saved) = self.saved.first() {
            (self.send)(Event::Step(saved.index, "Adding album gain"));
        }
        for saved in &self.saved {
            let is_corrected = !saved.format.is_lossless() || self.plan.output.correct_emphasis;
            let album_gain = if is_corrected { corrected } else { plain };
            let file = Unfinished::new(saved.path.clone());
            fs::copy(&saved.path, &file.path)
                .map_err(|e| format!("Cannot copy {}: {e}", saved.path.display()))?;
            self.plan.complete(saved, &file.path, album_gain)?;
            file.finish(true)?;
        }
        Ok(())
    }

    fn note_wrong_offset(&mut self) {
        let shifts: Vec<i32> = self
            .report
            .tracks
            .iter()
            .filter_map(|t| match t.accuraterip {
                Some(accuraterip::Match::Shifted { samples, .. }) => Some(samples),
                _ => None,
            })
            .collect();
        let tracks = self
            .report
            .tracks
            .iter()
            .filter(|t| t.kind == Kind::Track)
            .count();
        if self.plan.disc.is_drive
            && shifts.len() >= 2
            && shifts.len() == tracks
            && shifts.iter().all(|s| *s == shifts[0])
        {
            self.report.notes.push(format!(
                "All tracks match AccurateRip when shifted by {:+} samples. This is another \
                 pressing, or the offset of the drive should be {:+}.",
                shifts[0],
                self.options.offset + shifts[0]
            ));
        }
    }

    fn cue(&self, format: Format) -> String {
        let plan = self.plan;
        let toc = &plan.disc.toc;
        let is_corrected = plan.output.correct_emphasis || !format.is_lossless();
        let file = |index: usize, kind: Kind| {
            let file = self
                .layout
                .files
                .iter()
                .find(|f| (f.index, f.kind) == (index, kind));
            file.map(|f| format!("{}.{}", f.name, format.extension()))
        };
        let names: Vec<Names> = (0..toc.tracks.len())
            .map(|i| plan.names_for(i, Kind::Track))
            .collect();
        let lead = |index: usize| match plan.gap(index) {
            Some((start, Gap::Prepend)) => toc.tracks[index].start - start,
            _ => 0,
        };
        let tracks: Vec<CueTrack> = toc
            .audio()
            .map(|index| {
                let track = &toc.tracks[index];
                let gap = match plan.gap(index) {
                    None => Placed::No,
                    Some((start, Gap::Drop)) => Placed::Dropped(track.start - start),
                    Some((start, Gap::Prepend)) => Placed::InTrack(track.start - start),
                    Some((start, Gap::Auto)) if index == 0 && self.is_hidden_silent => {
                        Placed::Dropped(track.start - start)
                    }
                    Some((start, Gap::Auto)) if index > 0 => {
                        Placed::InPrevious(start - toc.tracks[index - 1].start + lead(index - 1))
                    }
                    Some((_, Gap::Separate | Gap::Auto)) => Placed::Own,
                };
                CueTrack {
                    number: track.number,
                    names: &names[index],
                    pre_emphasis: track.pre_emphasis && !is_corrected,
                    gap,
                    gap_file: file(index, Kind::Gap),
                    file: file(index, Kind::Track).unwrap_or_default(),
                }
            })
            .collect();
        let kind = if format == Format::Mp3 { "MP3" } else { "WAVE" };
        cue::sheet(&plan.album, plan.disc.catalog.as_deref(), kind, &tracks)
    }
}

#[cfg(test)]
mod tests;
