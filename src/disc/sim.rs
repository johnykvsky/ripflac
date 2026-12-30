//! A drive for the tests that does everything wrong that real ones do.

use super::device::{C2, Device, Error, Position};
use super::tests::toc;
use super::{SECTOR, Toc};
use std::collections::{HashMap, HashSet};

/// How a damaged sector behaves.
#[derive(Clone, Copy)]
pub enum Fault {
    /// Wrong data for the first so many physical reads.
    Wrong(u32),
    /// Read errors for the first so many physical reads.
    Error(u32),
    /// Never twice the same.
    Random,
    /// Always the same wrong data. Only C2 tells.
    Stuck,
    /// The disc is taken out here.
    Gone,
}

pub struct Sim {
    toc: Toc,
    pub audio: Vec<u8>,
    /// The drive returns audio that is this many samples late.
    pub offset: i64,
    pub faults: HashMap<i32, Fault>,
    pub gaps: Vec<Option<i32>>,
    pub marks_every: i32,
    pub unreadable_q: HashSet<i32>,
    pub c2: bool,
    /// The last sectors read come from memory, wrong or not.
    pub cache: usize,
    cached: Vec<(i32, Vec<u8>, bool)>,
    pub physical_reads: HashMap<i32, u32>,
    noise: u64,
}

/// Audio that never repeats, so that every mistake shows.
pub fn noise(bytes: usize, mut state: u64) -> Vec<u8> {
    let mut data = Vec::with_capacity(bytes + 8);
    while data.len() < bytes {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        data.extend_from_slice(&state.to_le_bytes());
    }
    data.truncate(bytes);
    data
}

impl Sim {
    pub fn new(starts: &[i32], leadout: i32) -> Self {
        Self {
            toc: toc(1, starts, leadout),
            audio: noise(leadout as usize * SECTOR, 42),
            offset: 0,
            faults: HashMap::new(),
            gaps: vec![None; starts.len()],
            marks_every: i32::MAX,
            unreadable_q: HashSet::new(),
            c2: false,
            cache: 0,
            cached: Vec::new(),
            physical_reads: HashMap::new(),
            noise: 7,
        }
    }

    /// The right audio of a sector, as this drive returns it.
    fn sector(&self, lba: i32) -> Vec<u8> {
        let start = i64::from(lba) * SECTOR as i64 - self.offset * 4;
        let at = |i: i64| usize::try_from(i).ok().and_then(|i| self.audio.get(i));
        (0..SECTOR as i64)
            .map(|i| at(start + i).copied().unwrap_or(0))
            .collect()
    }

    /// Data, and whether C2 complains.
    fn physical(&mut self, lba: i32) -> Result<(Vec<u8>, bool), Error> {
        let count = self.physical_reads.entry(lba).or_default();
        *count += 1;
        let count = *count;
        let mut data = self.sector(lba);
        self.noise += 1;
        let bad = match self.faults.get(&lba) {
            Some(Fault::Gone) => return Err(Error::Gone("no disc".into())),
            Some(Fault::Error(n)) if count <= *n => return Err(Error::Read("scratch".into())),
            Some(Fault::Wrong(n)) if count <= *n => true,
            Some(Fault::Random) => true,
            Some(Fault::Stuck) => {
                data[100] ^= 0x55;
                return Ok((data, true));
            }
            _ => false,
        };
        if bad {
            data[..64].copy_from_slice(&noise(64, self.noise * 7919));
        }
        Ok((data, bad))
    }
}

impl Device for Sim {
    fn name(&self) -> &str {
        "SIM - FAULTY DRIVE 1.0"
    }

    fn is_drive(&self) -> bool {
        true
    }

    fn toc(&mut self) -> Result<Toc, Error> {
        Ok(self.toc.clone())
    }

    fn has_c2(&self) -> bool {
        self.c2
    }

    fn read(&mut self, lba: i32, audio: &mut [u8], mut c2: Option<&mut [u8]>) -> Result<(), Error> {
        for (i, out) in audio.chunks_mut(SECTOR).enumerate() {
            let lba = lba + i as i32;
            if !(0..self.toc.leadout).contains(&lba) {
                return Err(Error::Read("out of range".into()));
            }
            let hit = self.cached.iter().find(|(cached, ..)| *cached == lba);
            let (data, bad) = match hit {
                Some((_, data, bad)) => (data.clone(), *bad),
                None => {
                    let (data, bad) = self.physical(lba)?;
                    if self.cache > 0 {
                        self.cached.push((lba, data.clone(), bad));
                        let extra = self.cached.len().saturating_sub(self.cache);
                        self.cached.drain(..extra);
                    }
                    (data, bad)
                }
            };
            out.copy_from_slice(&data);
            if let Some(c2) = c2.as_deref_mut() {
                c2[i * C2..(i + 1) * C2].fill(if bad { 0xff } else { 0 });
            }
        }
        Ok(())
    }

    fn position(&mut self, lba: i32) -> Result<Option<Position>, Error> {
        if self.unreadable_q.contains(&lba) {
            return Err(Error::Read("scratch".into()));
        }
        if lba % self.marks_every == 0 {
            return Ok(None);
        }
        let start = |i: usize| self.gaps[i].unwrap_or(self.toc.tracks[i].start);
        let index = (0..self.toc.tracks.len()).rfind(|&i| start(i) <= lba);
        let track = &self.toc.tracks[index.unwrap_or(0)];
        Ok(Some(Position {
            track: track.number,
            index: u8::from(lba >= track.start),
            lba,
            pre_emphasis: false,
        }))
    }
}
