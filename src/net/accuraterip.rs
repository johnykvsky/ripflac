//! The `AccurateRip` database: checksums of the same disc from other people.

use super::Found;
use crate::disc::{AccurateRipId, FRAME, Toc};
use crate::rip::checksum::{self, MARGIN, Place};

/// What others got for one track. The number does not say whether it is version 1 or 2.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Entry {
    pub confidence: u8,
    pub crc: u32,
    pub probe: u32,
}

/// For each audio track, the entries of all pressings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Database(pub Vec<Vec<Entry>>);

/// How a track compares.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Match {
    /// The same audio as this many others.
    Exact { confidence: u32, version: u8 },
    /// The same as another pressing, whose audio is shifted by some samples.
    Shifted { confidence: u32, samples: i32 },
    /// The database knows the track, but with other audio.
    Different { known: u32 },
    /// Nobody has sent this track.
    Unknown,
}

fn url(id: &AccurateRipId) -> String {
    let AccurateRipId {
        tracks,
        id1,
        id2,
        cddb,
    } = id;
    format!(
        "http://www.accuraterip.com/accuraterip/{:x}/{:x}/{:x}/dBAR-{tracks:03}-{id1:08x}-{id2:08x}-{cddb:08x}.bin",
        id1 & 15,
        id1 >> 4 & 15,
        id1 >> 8 & 15,
    )
}

fn parse(data: &[u8], id: &AccurateRipId) -> Result<Option<Database>, String> {
    let tracks = usize::from(id.tracks);
    let mut result = vec![Vec::new(); tracks];
    let number = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let blocks = data.chunks_exact(13 + 9 * tracks);
    if data.is_empty() || !blocks.remainder().is_empty() {
        return Err("AccurateRip sent something unexpected".into());
    }
    for block in blocks {
        let ids = (
            block[0],
            number(&block[1..]),
            number(&block[5..]),
            number(&block[9..]),
        );
        if ids != (id.tracks, id.id1, id.id2, id.cddb) {
            continue;
        }
        for (entries, entry) in result.iter_mut().zip(block[13..].as_chunks::<9>().0) {
            entries.push(Entry {
                confidence: entry[0],
                crc: number(&entry[1..]),
                probe: number(&entry[5..]),
            });
        }
    }
    let is_known = result.iter().any(|entries| !entries.is_empty());
    Ok(is_known.then_some(Database(result)))
}

pub fn look_up(toc: &Toc) -> Found<Database> {
    let id = toc.accuraterip_id();
    Found::from_answer(super::get(&url(&id), 1 << 20), |data| parse(data, &id))
}

impl Database {
    /// The highest confidence of an entry with one of these checksums. Zero is no
    /// checksum: it is what silence gives.
    fn confidence(&self, track: usize, crc: u32) -> u32 {
        let entries = self.0.get(track).map(Vec::as_slice).unwrap_or_default();
        let equal = entries.iter().filter(|e| e.crc == crc && crc != 0);
        equal.map(|e| u32::from(e.confidence)).max().unwrap_or(0)
    }

    pub fn known(&self, track: usize) -> u32 {
        let entries = self.0.get(track).map(Vec::as_slice).unwrap_or_default();
        entries
            .iter()
            .map(|e| u32::from(e.confidence))
            .max()
            .unwrap_or(0)
    }

    pub fn exact(&self, track: usize, sums: &checksum::AccurateRip) -> Option<Match> {
        let (one, two) = (
            self.confidence(track, sums.v1),
            self.confidence(track, sums.v2),
        );
        let (confidence, version) = if two >= one { (two, 2) } else { (one, 1) };
        (confidence > 0).then_some(Match::Exact {
            confidence,
            version,
        })
    }

    /// `track` counts audio tracks only, `wide` is the audio with margins.
    pub fn compare(&self, track: usize, wide: &[u8], place: Place) -> Match {
        if self.known(track) == 0 {
            return Match::Unknown;
        }
        let inner = &wide[MARGIN * FRAME..wide.len() - MARGIN * FRAME];
        if let Some(exact) = self.exact(track, &checksum::accuraterip(inner, place)) {
            return exact;
        }
        let mut best = Match::Different {
            known: self.known(track),
        };
        checksum::accuraterip_shifted(wide, place, |samples, crc| {
            let confidence = self.confidence(track, crc);
            // A single other rip could be a chance hit among thousands of shifts.
            let old = if let Match::Shifted { confidence, .. } = best {
                confidence
            } else {
                1
            };
            if confidence > old {
                best = Match::Shifted {
                    confidence,
                    samples,
                };
            }
        });
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disc::SECTOR;
    use crate::disc::sim::noise;
    use crate::disc::tests::toc;

    fn block(id: &AccurateRipId, entries: &[(u8, u32, u32)]) -> Vec<u8> {
        let mut data = vec![id.tracks];
        for number in [id.id1, id.id2, id.cddb] {
            data.extend(number.to_le_bytes());
        }
        for (confidence, crc, probe) in entries {
            data.push(*confidence);
            data.extend(crc.to_le_bytes());
            data.extend(probe.to_le_bytes());
        }
        data
    }

    #[test]
    fn asks_for_the_right_file() {
        let starts = [
            0, 22965, 42015, 59865, 79362, 101410, 118607, 136455, 159342, 175917, 198725,
        ];
        // This file exists.
        assert_eq!(
            url(&toc(1, &starts, 221_642).accuraterip_id()),
            "http://www.accuraterip.com/accuraterip/1/d/5/dBAR-011-001415d1-00ad9b72-7c0b8b0b.bin"
        );
    }

    #[test]
    fn skips_foreign_blocks_and_refuses_garbage() {
        let id = toc(1, &[0, 1000], 3000).accuraterip_id();
        let other = AccurateRipId { cddb: 1, ..id };
        let mut data = block(&other, &[(9, 1, 2), (9, 3, 4)]);
        assert_eq!(parse(&data, &id), Ok(None), "only another disc");
        data.extend(block(&id, &[(200, 5, 6), (0, 7, 8)]));
        let database = parse(&data, &id).unwrap().unwrap();
        assert_eq!(
            database.0[0],
            [Entry {
                confidence: 200,
                crc: 5,
                probe: 6
            }]
        );
        assert!(parse(b"<html>404</html>", &id).is_err());
        assert!(parse(&data[..data.len() - 1], &id).is_err());
        assert!(parse(&[], &id).is_err());
    }

    #[test]
    fn recognises_other_pressings() {
        let wide = noise(110 * SECTOR, 5);
        let place = Place {
            is_first: true,
            is_last: false,
        };
        let part = |shift: usize| &wide[(MARGIN + shift) * FRAME..][..100 * SECTOR];
        let entry = |confidence, crc| Entry {
            confidence,
            crc,
            probe: 0,
        };
        let database = |entries: Vec<Entry>| Database(vec![entries]);
        let ours = checksum::accuraterip(part(0), place);
        let theirs = checksum::accuraterip(part(664), place);

        // The highest confidence counts, not the first one found.
        let both = database(vec![
            entry(2, ours.v2),
            entry(90, ours.v2),
            entry(5, ours.v1),
        ]);
        let expected = Match::Exact {
            confidence: 90,
            version: 2,
        };
        assert_eq!(both.compare(0, &wide, place), expected);
        let shifted = database(vec![entry(30, theirs.v1), entry(40, 1)]);
        let expected = Match::Shifted {
            confidence: 30,
            samples: 664,
        };
        assert_eq!(shifted.compare(0, &wide, place), expected);
        let different = database(vec![entry(40, 1), entry(9, 0)]);
        assert_eq!(
            different.compare(0, &wide, place),
            Match::Different { known: 40 }
        );
        assert_eq!(
            database(Vec::new()).compare(0, &wide, place),
            Match::Unknown
        );
    }
}
