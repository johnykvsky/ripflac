//! Reads audio until it can be trusted, or says exactly where it cannot.

use crate::disc::device::{C2, Device, Error};
use crate::disc::{FRAME, SAMPLES, SECTOR};
use serde::{Deserialize, Serialize};
use sha1::{Digest as _, Sha1};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Sectors per read. With C2 data this stays below the 64 KiB that every
/// USB adapter can pass on.
const CHUNK: usize = 24;
/// For damaged spots. Slow enough to help, fast enough to finish.
const SLOW: u16 = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Every sector once. Only read errors and C2 errors are read again.
    Fast,
    /// Twice, unless a database confirms the first read.
    #[default]
    Secure,
    /// Always twice, whatever the databases say.
    Paranoid,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub mode: Mode,
    /// Samples the drive is off, as in the `AccurateRip` list.
    pub offset: i32,
    /// Read beyond the ends of the disc instead of filling with silence.
    pub overread: bool,
    pub use_c2: bool,
    /// How many equal reads a doubtful sector needs.
    pub agree: u32,
    /// How often a doubtful sector is read at most.
    pub retries: u32,
    /// Sectors the drive remembers. Reading them again proves nothing.
    pub cache: usize,
    pub speed: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Doubt {
    /// Read, but not often enough with the same result.
    Unsure,
    /// Never read at all, silence was put in.
    Unreadable,
}

/// The outcome for a range of samples.
#[derive(Debug, Default)]
pub struct Audio {
    pub data: Vec<u8>,
    /// Sectors of the disc that are not certain, lowest first.
    pub doubts: Vec<(i32, Doubt)>,
    /// Sectors that were doubtful, but could be read right.
    pub repaired: usize,
    /// How often the whole range was read.
    pub passes: u32,
    /// Samples of silence put in at the ends of the disc because of the offset.
    pub filled: i64,
}

#[derive(Debug)]
pub enum Stop {
    Cancelled,
    /// The disc or the drive is gone.
    Failed(String),
}

/// What is known about one sector.
#[derive(Clone, Copy, PartialEq)]
enum State {
    Good,
    /// Read, but the drive reported errors.
    Flagged,
    Missing,
}

/// The reads of a doubtful sector so far.
#[derive(Default)]
struct Votes {
    /// By checksum: how many clean and flagged reads, and the audio.
    seen: BTreeMap<[u8; 20], (u32, u32, Vec<u8>)>,
}

impl Votes {
    fn add(&mut self, sector: &[u8], state: State) {
        if state == State::Missing {
            return;
        }
        let entry = self.seen.entry(Sha1::digest(sector).into());
        let (clean, flagged, _) = entry.or_insert_with(|| (0, 0, sector.to_vec()));
        *(if state == State::Good { clean } else { flagged }) += 1;
    }

    /// The most likely audio, and how many clean reads speak for it.
    fn best(&self) -> Option<(u32, &[u8])> {
        let best = self
            .seen
            .values()
            .max_by_key(|(clean, flagged, _)| (*clean, *flagged));
        best.map(|(clean, _, data)| (*clean, data.as_slice()))
    }

    /// Agreed only if no other result is nearly as frequent.
    fn is_settled(&self, agree: u32) -> bool {
        let Some((best, _)) = self.best() else {
            return false;
        };
        let clean: u32 = self.seen.values().map(|(clean, ..)| clean).sum();
        best >= agree && best > 2 * (clean - best)
    }
}

pub struct Reader<'a> {
    pub device: &'a mut dyn Device,
    pub options: &'a Options,
    pub cancel: &'a AtomicBool,
    /// First sector with audio, and the one after the last.
    pub bounds: (i32, i32),
}

/// `margin`: sectors at both ends that are only nice to have. `confirm` gets the audio
/// after the first pass; if it says yes, the second one is skipped.
pub struct Request<'a> {
    /// First sample on the disc, before the offset.
    pub start: i64,
    pub samples: i64,
    pub margin: i64,
    pub confirm: &'a dyn Fn(&[u8]) -> bool,
    /// Sectors at the start and the end that `confirm` knows nothing about.
    pub blind: (i64, i64),
}

impl Reader<'_> {
    fn check_cancel(&self) -> Result<(), Stop> {
        if self.cancel.load(Relaxed) {
            return Err(Stop::Cancelled);
        }
        Ok(())
    }

    /// Reads sectors that lie next to each other. Never fails for a scratch.
    fn read(&mut self, lba: i32, out: &mut [u8], states: &mut [State]) -> Result<(), Stop> {
        let mut c2 = vec![0; states.len() * C2];
        let use_c2 = self.options.use_c2 && self.device.has_c2();
        let result = self.device.read(lba, out, use_c2.then_some(&mut c2));
        match result {
            Ok(()) => {
                for (state, bits) in states.iter_mut().zip(c2.chunks(C2)) {
                    let is_clean = bits.iter().all(|&b| b == 0);
                    *state = if is_clean {
                        State::Good
                    } else {
                        State::Flagged
                    };
                }
                Ok(())
            }
            Err(Error::Gone(problem)) => Err(Stop::Failed(problem)),
            Err(_) if states.len() == 1 => {
                out.fill(0);
                states[0] = State::Missing;
                Ok(())
            }
            // One bad sector fails all of them: find out which.
            Err(_) => {
                for (i, state) in states.iter_mut().enumerate() {
                    self.check_cancel()?;
                    let sector = &mut out[i * SECTOR..(i + 1) * SECTOR];
                    self.read(lba + i as i32, sector, std::slice::from_mut(state))?;
                }
                Ok(())
            }
        }
    }

    /// Makes the drive forget the sectors from `near` to `far`, by reading as much as it
    /// remembers somewhere else.
    fn flush(&mut self, near: i32, far: i32) -> Result<(), Stop> {
        let (first, end) = self.bounds;
        let wanted = self.options.cache as i32;
        if wanted == 0 || !self.device.is_drive() {
            return Ok(());
        }
        // Behind them, as drives read ahead; in front of them near the end of the disc.
        let mut from = far + CHUNK as i32 + wanted;
        if from + wanted > end {
            from = first.max(near - 2 * wanted - CHUNK as i32);
        }
        let mut data = vec![0; CHUNK * SECTOR];
        let mut at = from;
        while at < (from + wanted).min(end) {
            self.check_cancel()?;
            let count = ((end - at) as usize).min(CHUNK);
            if let Err(Error::Gone(problem)) =
                self.device.read(at, &mut data[..count * SECTOR], None)
            {
                return Err(Stop::Failed(problem));
            }
            at += count as i32;
        }
        Ok(())
    }

    /// Reads a range of samples, corrected by the offset of the drive.
    /// `progress` gets the share that is done, from 0 to 1.
    pub fn range(
        &mut self,
        request: &Request,
        progress: &mut dyn FnMut(f32),
    ) -> Result<Audio, Stop> {
        let start = request.start + i64::from(self.options.offset);
        let first = start.div_euclid(SAMPLES);
        let last = (start + request.samples).div_euclid(SAMPLES)
            + i64::from((start + request.samples).rem_euclid(SAMPLES) != 0);
        // Everything that is read, with the margins.
        let (from, to) = (first - request.margin, last + request.margin);
        let count = (to - from) as usize;
        let mut data = vec![0; count * SECTOR];
        let mut states = vec![State::Good; count];
        let sector_at = |i: usize| (from + i as i64) as i32;
        let is_wanted = |i: usize| (first..last).contains(&(from + i as i64));
        let (disc_start, disc_end) = self.bounds;
        let is_on_disc = |i: usize| (disc_start..disc_end).contains(&sector_at(i));

        // Beyond the ends of the disc: silence, or whatever the drive can still get.
        let mut filled = 0;
        for i in (0..count).filter(|&i| !is_on_disc(i)) {
            let sector = &mut data[i * SECTOR..(i + 1) * SECTOR];
            let was_read = self.options.overread
                && is_wanted(i)
                && matches!(self.device.read(sector_at(i), sector, None), Ok(()));
            if !was_read {
                sector.fill(0);
                if is_wanted(i) {
                    // Only the part that ends up in the range.
                    let begin = i64::from(sector_at(i)) * SAMPLES;
                    let end = (begin + SAMPLES).min(start + request.samples);
                    filled += end - begin.max(start);
                }
            }
        }

        let share = if self.options.mode == Mode::Fast {
            1.0
        } else {
            0.5
        };
        let chunks = self.chunks(count, &is_on_disc);
        for &(i, n) in &chunks {
            self.check_cancel()?;
            let range = i * SECTOR..(i + n) * SECTOR;
            self.read(sector_at(i), &mut data[range], &mut states[i..i + n])?;
            progress((i + n) as f32 / count as f32 * share);
        }
        // From the first sample wanted, margins included.
        let skip = (start - first * SAMPLES) as usize * FRAME;
        let length = (request.samples + 2 * request.margin * SAMPLES) as usize * FRAME;
        let mut passes = 1;
        let mut doubtful: BTreeMap<usize, Votes> = BTreeMap::new();
        let flagged = |states: &[State]| {
            (0..count)
                .filter(|&i| is_wanted(i) && is_on_disc(i) && states[i] != State::Good)
                .collect::<Vec<_>>()
        };
        for i in flagged(&states) {
            let votes = doubtful.entry(i).or_default();
            votes.add(&data[i * SECTOR..(i + 1) * SECTOR], states[i]);
        }
        let confirmed = || (request.confirm)(&data[skip..skip + length]);
        let second_pass = match self.options.mode {
            _ if !self.device.is_drive() => false,
            Mode::Fast => false,
            Mode::Paranoid => true,
            // A database match also clears sectors with C2 errors.
            Mode::Secure => !confirmed(),
        };
        if self.options.mode == Mode::Secure && self.device.is_drive() && !second_pass {
            // One more sector, because the offset moves them.
            let (front, back) = (first + request.blind.0, last - request.blind.1 - 1);
            let is_blind = |i: usize| {
                let at = from + i as i64;
                (request.blind.0 > 0 && at <= front) || (request.blind.1 > 0 && at >= back)
            };
            doubtful.retain(|&i, _| is_blind(i));
            for i in (0..count).filter(|&i| is_wanted(i) && is_on_disc(i) && is_blind(i)) {
                doubtful.entry(i).or_insert_with(|| {
                    let mut votes = Votes::default();
                    votes.add(&data[i * SECTOR..(i + 1) * SECTOR], states[i]);
                    votes
                });
            }
        }
        if second_pass {
            passes = 2;
            // A short range may still be in the memory of the drive.
            if count < self.options.cache {
                self.flush(sector_at(0), sector_at(count))?;
            }
            let mut again = vec![0; CHUNK * SECTOR];
            for &(i, n) in &chunks {
                self.check_cancel()?;
                let mut new = vec![State::Good; n];
                self.read(sector_at(i), &mut again[..n * SECTOR], &mut new)?;
                for (k, &state) in new.iter().enumerate().filter(|(k, _)| is_wanted(i + k)) {
                    let old_sector = &data[(i + k) * SECTOR..(i + k + 1) * SECTOR];
                    let sector = &again[k * SECTOR..(k + 1) * SECTOR];
                    let is_known = doubtful.contains_key(&(i + k));
                    if !is_known && state == State::Good && sector == old_sector {
                        continue;
                    }
                    let votes = doubtful.entry(i + k).or_default();
                    if !is_known {
                        votes.add(old_sector, states[i + k]);
                    }
                    votes.add(sector, state);
                }
                progress(0.5 + (i + n) as f32 / count as f32 * 0.5);
            }
        }

        let was_doubtful = doubtful.len();
        self.resolve(&mut doubtful, &sector_at, progress)?;
        let mut doubts = Vec::new();
        for (i, votes) in &doubtful {
            let sector = &mut data[i * SECTOR..(i + 1) * SECTOR];
            match votes.best() {
                Some((_, best)) => {
                    sector.copy_from_slice(best);
                    if !votes.is_settled(self.options.agree) {
                        doubts.push((sector_at(*i), Doubt::Unsure));
                    }
                }
                None => {
                    sector.fill(0);
                    doubts.push((sector_at(*i), Doubt::Unreadable));
                }
            }
        }
        progress(1.0);
        data.truncate(skip + length);
        data.drain(..skip);
        Ok(Audio {
            data,
            repaired: was_doubtful - doubts.len(),
            doubts,
            passes,
            filled,
        })
    }

    /// Pieces of at most `CHUNK` sectors that are on the disc.
    fn chunks(&self, count: usize, is_on_disc: &dyn Fn(usize) -> bool) -> Vec<(usize, usize)> {
        let first = (0..count).find(|&i| is_on_disc(i)).unwrap_or(count);
        let end = (first..count).find(|&i| !is_on_disc(i)).unwrap_or(count);
        (first..end)
            .step_by(CHUNK)
            .map(|i| (i, CHUNK.min(end - i)))
            .collect()
    }

    /// Reads the doubtful sectors again and again, until enough reads agree.
    fn resolve(
        &mut self,
        doubtful: &mut BTreeMap<usize, Votes>,
        sector_at: &dyn Fn(usize) -> i32,
        progress: &mut dyn FnMut(f32),
    ) -> Result<(), Stop> {
        if doubtful.is_empty() {
            return Ok(());
        }
        self.device.set_speed(SLOW);
        let result = self.vote(doubtful, sector_at, progress);
        self.device.set_speed(self.options.speed);
        result
    }

    fn vote(
        &mut self,
        doubtful: &mut BTreeMap<usize, Votes>,
        sector_at: &dyn Fn(usize) -> i32,
        progress: &mut dyn FnMut(f32),
    ) -> Result<(), Stop> {
        for attempt in 0..self.options.retries {
            let open: Vec<usize> = doubtful
                .iter()
                .filter(|(_, votes)| !votes.is_settled(self.options.agree))
                .map(|(&i, _)| i)
                .collect();
            if open.is_empty() {
                break;
            }
            // Once for all of them: each is read only once until the next time.
            self.flush(sector_at(open[0]), sector_at(open[open.len() - 1]))?;
            let mut rest = open.as_slice();
            while !rest.is_empty() {
                self.check_cancel()?;
                // Neighbours are read together.
                let run = rest
                    .iter()
                    .zip(rest[0]..)
                    .take(CHUNK)
                    .take_while(|(have, want)| *have == want)
                    .count();
                let (now, later) = rest.split_at(run);
                rest = later;
                let lba = sector_at(now[0]);
                let mut data = vec![0; run * SECTOR];
                let mut states = vec![State::Good; run];
                self.read(lba, &mut data, &mut states)?;
                for ((i, sector), &state) in now.iter().zip(data.chunks(SECTOR)).zip(&states) {
                    if let Some(votes) = doubtful.get_mut(i) {
                        votes.add(sector, state);
                    }
                }
            }
            progress(attempt as f32 / self.options.retries as f32);
        }
        Ok(())
    }
}

/// Finds out how many sectors the drive remembers: the largest distance after which
/// going back is still much faster than reading from the disc.
pub fn measure_cache(device: &mut dyn Device, bounds: (i32, i32)) -> Result<usize, Error> {
    use std::time::Instant;
    /// 16 MiB, more than any CD drive has.
    const LARGEST: usize = 7200;
    if !device.is_drive() {
        return Ok(0);
    }
    let start = bounds.0 + (bounds.1 - bounds.0) / 3;
    let mut data = vec![0; CHUNK * SECTOR];
    let mut cache = 0;
    for size in [
        CHUNK, 75, 150, 300, 600, 900, 1200, 1800, 2400, 3600, 4800, LARGEST,
    ] {
        if start + (size + CHUNK) as i32 >= bounds.1 {
            break;
        }
        let begin = Instant::now();
        for i in 0..size.div_ceil(CHUNK) {
            device.read(start + (i * CHUNK) as i32, &mut data, None)?;
        }
        let normal = begin.elapsed() / size.div_ceil(CHUNK) as u32;
        let begin = Instant::now();
        device.read(start, &mut data, None)?;
        // From the disc it takes a seek and a turn, at least 10 ms.
        let limit = (normal / 2).max(std::time::Duration::from_millis(4));
        if begin.elapsed() > limit {
            break;
        }
        cache = size;
    }
    // Reading ahead fills more than was asked for.
    Ok(if cache == 0 {
        0
    } else {
        (cache * 2).max(CHUNK * 4)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disc::sim::{Fault, Sim, noise};

    const SECTORS: i32 = 400;

    fn options(mode: Mode) -> Options {
        Options {
            mode,
            offset: 0,
            overread: false,
            use_c2: true,
            agree: 3,
            retries: 20,
            cache: 0,
            speed: 0,
        }
    }

    fn read_range(
        sim: &mut Sim,
        options: &Options,
        start: i64,
        samples: i64,
        confirm: &dyn Fn(&[u8]) -> bool,
    ) -> Result<Audio, Stop> {
        let request = Request {
            start,
            samples,
            margin: 0,
            confirm,
            blind: (0, 0),
        };
        Reader {
            device: sim,
            options,
            cancel: &AtomicBool::new(false),
            bounds: (0, SECTORS),
        }
        .range(&request, &mut |share| assert!((0.0..=1.0).contains(&share)))
    }

    fn read_all(sim: &mut Sim, options: &Options) -> Audio {
        read_range(sim, options, 0, i64::from(SECTORS) * SAMPLES, &|_| false).unwrap()
    }

    fn disc(faults: &[(i32, Fault)]) -> Sim {
        let mut sim = Sim::new(&[0], SECTORS);
        sim.faults = faults.iter().copied().collect();
        sim
    }

    #[test]
    fn repairs_what_can_be_repaired() {
        let faults = [
            (10, Fault::Wrong(1)),
            (11, Fault::Wrong(3)),
            (100, Fault::Error(4)),
            (399, Fault::Wrong(2)),
        ];
        for mode in [Mode::Secure, Mode::Paranoid] {
            let mut sim = disc(&faults);
            let audio = read_all(&mut sim, &options(mode));
            assert!(audio.data == sim.audio, "{mode:?}");
            assert_eq!((audio.repaired, audio.passes), (4, 2));
            assert!(audio.doubts.is_empty());
        }
    }

    #[test]
    fn never_calls_a_doubtful_sector_good() {
        let faults = [
            (7, Fault::Random),
            (8, Fault::Error(999)),
            (50, Fault::Wrong(1)),
        ];
        let mut sim = disc(&faults);
        let audio = read_all(&mut sim, &options(Mode::Secure));
        assert_eq!(audio.doubts, [(7, Doubt::Unsure), (8, Doubt::Unreadable)]);
        assert_eq!(audio.repaired, 1);
        // Silence in the unreadable one, and everything else is right.
        assert!(audio.data[8 * SECTOR..9 * SECTOR].iter().all(|&b| b == 0));
        assert!(audio.data[9 * SECTOR..] == sim.audio[9 * SECTOR..]);
    }

    #[test]
    fn c2_finds_errors_that_repeat() {
        let mut sim = disc(&[(33, Fault::Stuck)]);
        assert!(
            read_all(&mut sim, &options(Mode::Secure)).doubts.is_empty(),
            "invisible"
        );
        for mode in [Mode::Fast, Mode::Secure] {
            sim.c2 = true;
            let audio = read_all(&mut sim, &options(mode));
            assert_eq!(audio.doubts, [(33, Doubt::Unsure)]);
        }
    }

    /// The memory of the drive must not vote.
    #[test]
    fn reads_past_the_cache_of_the_drive() {
        let mut sim = disc(&[(200, Fault::Wrong(6))]);
        sim.cache = 60;
        let mut options = options(Mode::Secure);
        options.cache = 60;
        let audio = read_all(&mut sim, &options);
        assert!(audio.data == sim.audio && audio.doubts.is_empty());
        assert!(
            sim.physical_reads[&200] >= 9,
            "six wrong ones and three right ones"
        );
    }

    /// Emptying the memory once for every scratch would take hours.
    #[test]
    fn many_scratches_do_not_take_forever() {
        let faults: Vec<(i32, Fault)> = (0..60).map(|i| (100 + i * 3, Fault::Wrong(2))).collect();
        let mut sim = disc(&faults);
        sim.cache = 40;
        let mut options = options(Mode::Secure);
        options.cache = 40;
        let audio = read_all(&mut sim, &options);
        assert!(audio.data == sim.audio && audio.doubts.is_empty());
        let reads: u32 = sim.physical_reads.values().sum();
        // Two passes, and up to ten rounds of 60 scratches and 40 sectors elsewhere.
        assert!(reads < 2 * 400 + 10 * 100, "{reads}");
    }

    #[test]
    fn a_confirmed_first_read_is_enough() {
        let mut sim = disc(&[]);
        let right = sim.audio.clone();
        let samples = i64::from(SECTORS) * SAMPLES;
        let audio = read_range(&mut sim, &options(Mode::Secure), 0, samples, &|a| {
            a == right
        })
        .unwrap();
        assert_eq!(audio.passes, 1);
        let audio = read_range(&mut sim, &options(Mode::Paranoid), 0, samples, &|_| true).unwrap();
        assert_eq!(audio.passes, 2);
    }

    #[test]
    fn corrects_the_offset_and_fills_the_ends() {
        for offset in [-1500, -588, -6, 0, 1, 588, 667] {
            let mut sim = disc(&[]);
            sim.offset = offset;
            let mut options = options(Mode::Secure);
            options.offset = offset as i32;
            let audio = read_all(&mut sim, &options);
            assert_eq!(audio.filled, offset.abs());
            let edge = offset.unsigned_abs() as usize * FRAME;
            let total = sim.audio.len();
            assert_eq!(audio.data.len(), total);
            let (inside, silent) = if offset >= 0 {
                (0..total - edge, total - edge..total)
            } else {
                (edge..total, 0..edge)
            };
            assert!(audio.data[inside.clone()] == sim.audio[inside], "{offset}");
            assert!(audio.data[silent].iter().all(|&b| b == 0), "{offset}");
        }
    }

    #[test]
    fn stops_when_the_disc_is_gone_or_on_request() {
        let mut sim = disc(&[(300, Fault::Gone)]);
        let samples = i64::from(SECTORS) * SAMPLES;
        let result = read_range(&mut sim, &options(Mode::Fast), 0, samples, &|_| false);
        assert!(matches!(result, Err(Stop::Failed(_))));
        let mut sim = disc(&[]);
        let mut reader = Reader {
            device: &mut sim,
            options: &options(Mode::Fast),
            cancel: &AtomicBool::new(true),
            bounds: (0, SECTORS),
        };
        let request = Request {
            start: 0,
            samples,
            margin: 0,
            confirm: &|_| false,
            blind: (0, 0),
        };
        assert!(matches!(
            reader.range(&request, &mut |_| {}),
            Err(Stop::Cancelled)
        ));
    }

    #[test]
    fn margins_surround_the_range() {
        let mut sim = disc(&[(99, Fault::Random)]);
        sim.offset = 6;
        let mut options = options(Mode::Secure);
        options.offset = 6;
        let request = Request {
            start: 100 * SAMPLES,
            samples: 50 * SAMPLES,
            margin: 5,
            confirm: &|_| false,
            blind: (0, 0),
        };
        let mut reader = Reader {
            device: &mut sim,
            options: &options,
            cancel: &AtomicBool::new(false),
            bounds: (0, SECTORS),
        };
        let audio = reader.range(&request, &mut |_| {}).unwrap();
        assert!(audio.doubts.is_empty(), "the margin does not matter");
        assert_eq!(audio.data.len(), 60 * SECTOR);
        assert!(audio.data[5 * SECTOR..55 * SECTOR] == sim.audio[100 * SECTOR..150 * SECTOR]);
    }

    #[test]
    fn close_votes_settle_nothing() {
        let (a, b) = (noise(SECTOR, 1), noise(SECTOR, 2));
        let mut votes = Votes::default();
        for _ in 0..3 {
            votes.add(&a, State::Good);
        }
        assert!(votes.is_settled(3));
        votes.add(&b, State::Good);
        votes.add(&b, State::Good);
        assert!(!votes.is_settled(3));
    }
}
