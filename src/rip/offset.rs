//! Finds the offset of a drive by comparing a known disc with `AccurateRip`.

use super::checksum::{self, MARGIN};
use super::read::{Mode, Options, Reader, Request, Stop};
use crate::disc::device::Device;
use crate::disc::{FRAME, SAMPLES, SECTOR, Toc};
use crate::net::accuraterip::Database;
use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Candidate {
    pub offset: i32,
    /// How many tracks agree.
    pub tracks: usize,
    /// How many other rips agree, over all these tracks.
    pub confidence: u32,
}

/// Two tracks are the least: with thousands of offsets to try, one is a chance hit.
const AGREEING: usize = 2;
/// More tracks take time and add nothing.
const TRACKS: usize = 6;

/// Best first. Several candidates mean several pressings of the disc: only another disc
/// can tell which is right.
pub fn find(
    device: &mut dyn Device,
    toc: &Toc,
    database: &Database,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32),
) -> Result<Vec<Candidate>, Stop> {
    let options = Options {
        mode: Mode::Paranoid,
        offset: 0,
        overread: false,
        use_c2: false,
        agree: 2,
        retries: 6,
        cache: 1200,
        speed: 0,
    };
    let mut votes: BTreeMap<i32, Candidate> = BTreeMap::new();
    let usable: Vec<(usize, usize)> = toc
        .audio()
        .enumerate()
        .filter(|&(rank, index)| {
            let has_probe = database
                .0
                .get(rank)
                .is_some_and(|e| e.iter().any(|e| e.probe != 0));
            has_probe && toc.sectors(index) > 460
        })
        .take(TRACKS)
        .collect();
    for (n, &(rank, index)) in usable.iter().enumerate() {
        progress(n as f32 / usable.len() as f32);
        let start = i64::from(toc.tracks[index].start) + 450;
        let request = Request {
            start: start * SAMPLES - MARGIN as i64,
            samples: SAMPLES + 2 * MARGIN as i64,
            margin: 0,
            confirm: &|_| false,
            blind: (0, 0),
        };
        let mut reader = Reader {
            device,
            options: &options,
            cancel,
            bounds: toc.audio_run(index),
        };
        let audio = reader.range(&request, &mut |_| {})?;
        if !audio.doubts.is_empty() {
            continue;
        }
        let entries = &database.0[rank];
        for shift in 0..=2 * MARGIN {
            let crc = checksum::probe(&audio.data[shift * FRAME..shift * FRAME + SECTOR]);
            let equal = entries.iter().filter(|e| e.probe == crc && crc != 0);
            let confidence: u32 = equal.map(|e| u32::from(e.confidence)).sum();
            if confidence > 0 {
                let offset = shift as i32 - MARGIN as i32;
                let new = Candidate {
                    offset,
                    tracks: 0,
                    confidence: 0,
                };
                let vote = votes.entry(offset).or_insert(new);
                vote.tracks += 1;
                vote.confidence += confidence;
            }
        }
    }
    let mut found: Vec<Candidate> = votes
        .into_values()
        .filter(|v| v.tracks >= AGREEING)
        .collect();
    found.sort_by_key(|v| std::cmp::Reverse((v.tracks, v.confidence)));
    progress(1.0);
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disc::sim::Sim;
    use crate::net::accuraterip::Entry;

    #[test]
    fn needs_two_tracks_that_agree() {
        let starts = [0, 700, 1400];
        for drive in [-1164, 0, 6, 667, 2939] {
            let mut sim = Sim::new(&starts, 2100);
            sim.offset = drive;
            let toc = sim.toc().unwrap();
            // What others got: this pressing, and one that is 12 samples later.
            let entry = |track: usize, later: i32, confidence| {
                let at = (starts[track] + 450) as usize * SECTOR + (later * 4) as usize;
                let probe = checksum::probe(&sim.audio[at..at + SECTOR]);
                Entry {
                    confidence,
                    crc: 1,
                    probe,
                }
            };
            let mut database =
                Database(vec![vec![entry(0, 0, 50), entry(0, 12, 9)], vec![], vec![]]);
            let mut find = |database: &Database| {
                find(
                    &mut sim,
                    &toc,
                    database,
                    &AtomicBool::new(false),
                    &mut |_| {},
                )
                .unwrap()
            };
            assert_eq!(find(&database), [], "one track is not enough");
            database.0[2] = vec![Entry {
                confidence: 9,
                crc: 1,
                probe: 0,
            }];
            assert_eq!(find(&database), [], "silence proves nothing");
            let _ = &mut find;
            database.0[2] = {
                let sim = Sim::new(&starts, 2100);
                let probe = |later: usize| {
                    checksum::probe(&sim.audio[1850 * SECTOR + later * 4..][..SECTOR])
                };
                vec![
                    Entry {
                        confidence: 50,
                        crc: 1,
                        probe: probe(0),
                    },
                    Entry {
                        confidence: 9,
                        crc: 1,
                        probe: probe(12),
                    },
                ]
            };
            let found = find(&database);
            let best = Candidate {
                offset: drive as i32,
                tracks: 2,
                confidence: 100,
            };
            assert_eq!(found[0], best);
            // At the edge, the other pressing is out of reach.
            assert_eq!(found.len(), if drive == 2939 { 1 } else { 2 });
        }
    }
}
