//! Everything slow. It runs on threads of its own and sends messages to the window.

use crate::config::{DriveConfig, Network};
use crate::disc::Toc;
use crate::disc::device::{Device, Error};
use crate::disc::image::Image;
use crate::disc::scan::{Disc, scan};
use crate::disc::sg::{Drive, SgDrive};
use crate::net::coverart::Picture;
use crate::net::musicbrainz::Release;
use crate::net::{Found, accuraterip, coverart, ctdb, musicbrainz, offsets};
use crate::rip::job::{self, Event, Outcome, Plan, Report};
use crate::rip::log;
use crate::rip::offset::{self, Candidate};
use crate::rip::read::{self, Stop};
use eframe::egui::{ColorImage, Context};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};

/// Between two messages about progress.
const PAUSE: Duration = Duration::from_millis(70);
const THUMBNAIL: u32 = 400;

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Drive(Drive),
    /// The CUE sheet.
    Image(PathBuf),
}

impl Source {
    fn open(&self) -> Result<Box<dyn Device>, String> {
        Ok(match self {
            Self::Drive(drive) => Box::new(SgDrive::open(&drive.path)?),
            Self::Image(cue) => Box::new(Image::open(cue)?),
        })
    }
}

/// Where messages of a thread go.
#[derive(Clone)]
pub struct Reply<T> {
    sender: Sender<T>,
    ctx: Context,
}

impl<T> Reply<T> {
    pub fn send(&self, message: T) {
        // Nobody listens any more if the window was closed.
        let _ = self.sender.send(message);
        self.ctx.request_repaint();
    }
}

pub fn start<T: Send + 'static>(
    ctx: &Context,
    work: impl FnOnce(&Reply<T>) + Send + 'static,
) -> Receiver<T> {
    let (sender, receiver) = channel();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let reply = Reply { sender, ctx };
        work(&reply);
        // Also when nothing was sent, the window has to notice the end.
        let ctx = reply.ctx.clone();
        drop(reply);
        ctx.request_repaint();
    });
    receiver
}

/// A question with one answer.
pub struct Pending<T>(Option<Receiver<T>>);

impl<T> Default for Pending<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<T: Send + 'static> Pending<T> {
    pub fn ask(&mut self, ctx: &Context, work: impl FnOnce() -> T + Send + 'static) {
        self.0 = Some(start(ctx, move |reply| reply.send(work())));
    }

    pub fn is_waiting(&self) -> bool {
        self.0.is_some()
    }

    /// `None` as long as there is no answer. `lost` stands in for a crashed thread.
    pub fn answer(&mut self, lost: impl FnOnce() -> T) -> Option<T> {
        let answer = match self.0.as_ref()?.try_recv() {
            Ok(answer) => answer,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => lost(),
        };
        self.0 = None;
        Some(answer)
    }
}

pub enum Message {
    Loaded(Source, Result<Disc, String>),
    /// These files are in the way.
    Exist(Vec<PathBuf>),
    Rip(Event),
    Cache(usize),
    Status(&'static str),
    Ripped(Box<Report>, String),
    Offsets(Result<Vec<Candidate>, String>),
    Ejected(Result<(), String>),
}

fn text(e: &Error) -> String {
    let text = e.to_string();
    // Starts with a small letter when it is only a part of a sentence.
    if text.ends_with('.') {
        text
    } else {
        format!("Cannot read the disc: {text}.")
    }
}

pub fn load(source: Source, cancel: &AtomicBool, reply: &Reply<Message>) {
    let result = source
        .open()
        .and_then(|mut device| scan(device.as_mut(), cancel).map_err(|e| text(&e)));
    reply.send(Message::Loaded(source, result));
}

/// Opens the disc again, and refuses if it is another one now.
fn reopen(source: &Source, toc: &Toc) -> Result<Box<dyn Device>, String> {
    let mut device = source.open()?;
    let now = device.toc().map_err(|e| text(&e))?;
    let starts = |toc: &Toc| toc.tracks.iter().map(|t| t.start).collect::<Vec<_>>();
    if starts(&now) != starts(toc) || now.leadout != toc.leadout {
        return Err("This is another disc now. Read it first.".into());
    }
    Ok(device)
}

pub fn rip(
    source: &Source,
    mut plan: Plan,
    config: &DriveConfig,
    eject: bool,
    cancel: &AtomicBool,
    reply: &Reply<Message>,
) {
    let failed = |plan: &Plan, problem: String| {
        let report = Report {
            started: std::time::SystemTime::now(),
            outcome: Outcome::Failed(problem),
            tracks: Vec::new(),
            album_gain: None,
            notes: Vec::new(),
            folders: Vec::new(),
        };
        let summary = log::summary(plan, &report);
        reply.send(Message::Ripped(Box::new(report), summary));
    };
    match plan.check() {
        Ok(existing) if !existing.is_empty() && !plan.replace => {
            return reply.send(Message::Exist(existing));
        }
        Ok(_) => {}
        Err(problem) => return failed(&plan, problem),
    }
    let mut device = match reopen(source, &plan.disc.toc) {
        Ok(device) => device,
        Err(problem) => return failed(&plan, problem),
    };
    if device.is_drive() {
        plan.read.cache = match config.cache {
            Some(cache) => cache,
            None => {
                reply.send(Message::Status("Measuring the cache of the drive"));
                let index = plan.disc.toc.audio().next().unwrap_or(0);
                match read::measure_cache(device.as_mut(), plan.disc.toc.audio_run(index)) {
                    Ok(cache) => {
                        reply.send(Message::Cache(cache));
                        cache
                    }
                    // Better too large than too small.
                    Err(_) => 2400,
                }
            }
        };
    }
    let mut last = Instant::now();
    let report = job::run(&plan, device.as_mut(), cancel, &mut |event| {
        if matches!(event, Event::Progress(_)) {
            if last.elapsed() < PAUSE {
                return;
            }
            last = Instant::now();
        }
        reply.send(Message::Rip(event));
    });
    if eject && report.outcome == Outcome::Finished {
        // The files are done; a stuck tray changes nothing about that.
        let _ = device.eject();
    }
    let summary = log::summary(&plan, &report);
    reply.send(Message::Ripped(Box::new(report), summary));
}

pub fn find_offset(
    source: &Source,
    toc: &Toc,
    database: &accuraterip::Database,
    cancel: &AtomicBool,
    reply: &Reply<Message>,
) {
    let result = reopen(source, toc).and_then(|mut device| {
        let progress = &mut |share| reply.send(Message::Rip(Event::Progress(share)));
        offset::find(device.as_mut(), toc, database, cancel, progress).map_err(|stop| match stop {
            Stop::Cancelled => "Stopped.".into(),
            Stop::Failed(problem) => problem,
        })
    });
    reply.send(Message::Offsets(result));
}

pub fn eject(source: &Source, reply: &Reply<Message>) {
    let result = source.open().and_then(|mut device| {
        device
            .eject()
            .map_err(|e| format!("The disc cannot be ejected: {e}"))
    });
    reply.send(Message::Ejected(result));
}

/// Answers of the databases about the disc.
#[derive(Default)]
pub struct Lookups {
    pub names: Pending<Found<Vec<Release>>>,
    pub accuraterip: Pending<Found<accuraterip::Database>>,
    pub ctdb: Pending<Found<ctdb::Database>>,
    pub covers: Pending<Covers>,
    /// With the name of the drive.
    pub offset: Pending<(String, Found<i32>)>,
}

impl Lookups {
    pub fn ask(&mut self, ctx: &Context, toc: &Toc, network: &Network) {
        let shared = Arc::new(toc.clone());
        if network.musicbrainz {
            let toc = shared.clone();
            self.names.ask(ctx, move || musicbrainz::look_up(&toc));
        }
        if network.accuraterip {
            let toc = shared.clone();
            self.accuraterip
                .ask(ctx, move || accuraterip::look_up(&toc));
        }
        if network.ctdb {
            self.ctdb.ask(ctx, move || ctdb::look_up(&shared));
        }
    }

    pub fn ask_offset(&mut self, ctx: &Context, drive: String) {
        self.offset.ask(ctx, move || {
            let found = offsets::look_up(&drive);
            (drive, found)
        });
    }

    pub fn ask_covers(&mut self, ctx: &Context, release: String, size: u32) {
        self.covers.ask(ctx, move || {
            let front = coverart::look_up(&release, "front", size);
            let back = match &front {
                Found::Yes(_) => coverart::look_up(&release, "back", size),
                _ => Found::NotAsked,
            };
            Covers::new(front, back)
        });
    }

    /// Ripping waits for these.
    pub fn is_comparing(&self) -> bool {
        self.accuraterip.is_waiting() || self.ctdb.is_waiting()
    }
}

pub struct Covers {
    pub front: Found<Picture>,
    pub back: Found<Picture>,
    pub thumbnail: Option<ColorImage>,
}

impl Covers {
    fn new(front: Found<Picture>, back: Found<Picture>) -> Self {
        match front.get().map(thumbnail) {
            Some(Err(problem)) => Self {
                front: Found::Failed(problem),
                back,
                thumbnail: None,
            },
            thumbnail => Self {
                front,
                back,
                thumbnail: thumbnail.and_then(Result::ok),
            },
        }
    }

    pub fn lost() -> Self {
        Self {
            front: Found::Failed("The picture cannot be shown.".into()),
            back: Found::NotAsked,
            thumbnail: None,
        }
    }

    pub fn from_file(path: &Path) -> Self {
        let too_large = || format!("{} is larger than 15 MB.", path.display());
        let picture = std::fs::metadata(path)
            .map_err(|e| format!("Cannot open {}: {e}", path.display()))
            .and_then(|m| {
                if m.len() > coverart::LARGEST {
                    Err(too_large())
                } else {
                    Ok(())
                }
            })
            .and_then(|()| {
                std::fs::read(path).map_err(|e| format!("Cannot open {}: {e}", path.display()))
            })
            .and_then(Picture::new);
        Self::new(
            picture.map_or_else(Found::Failed, Found::Yes),
            Found::NotAsked,
        )
    }
}

/// Small, for the window. Also proves that the picture is whole.
fn thumbnail(picture: &Picture) -> Result<ColorImage, String> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(&picture.data));
    reader.set_format(if picture.is_png {
        image::ImageFormat::Png
    } else {
        image::ImageFormat::Jpeg
    });
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(1 << 30);
    reader.limits(limits);
    let image = reader
        .decode()
        .map_err(|e| format!("The picture is broken: {e}"))?;
    let small = image.thumbnail(THUMBNAIL, THUMBNAIL).to_rgba8();
    let size = [small.width() as usize, small.height() as usize];
    Ok(ColorImage::from_rgba_unmultiplied(size, &small))
}
