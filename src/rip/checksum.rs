//! Checksums of tracks, as the databases define them.

use crate::disc::{FRAME, SAMPLES};

/// Audio kept on both sides of a track, to compare with pressings that start a little
/// earlier or later: 5 sectors.
pub const MARGIN: usize = 5 * SAMPLES as usize;
/// `AccurateRip` leaves this much out at both ends of the disc, minus one sample.
const SKIP: usize = 5 * SAMPLES as usize;
/// The CUETools database leaves out twice as much.
const CTDB_SKIP: usize = 10 * SAMPLES as usize;
/// The sector used to find drive offsets.
const PROBE: usize = 450 * SAMPLES as usize;

/// Where a track is on the disc.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Place {
    pub is_first: bool,
    pub is_last: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AccurateRip {
    pub v1: u32,
    pub v2: u32,
    /// Only one sector in the middle of the track.
    pub probe: u32,
}

fn sample(data: &[u8], index: usize) -> u32 {
    let i = index * FRAME;
    u32::from_le_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]])
}

/// CRC32 of the audio, the same as EAC's.
pub fn crc(audio: &[u8]) -> u32 {
    crc32fast::hash(audio)
}

/// The numbers of the first and last sample that count, starting from 1.
fn counted(samples: usize, place: Place) -> (usize, usize) {
    let from = if place.is_first { SKIP } else { 1 };
    let to = if place.is_last {
        samples.saturating_sub(SKIP)
    } else {
        samples
    };
    (from, to)
}

pub fn accuraterip(track: &[u8], place: Place) -> AccurateRip {
    let samples = track.len() / FRAME;
    let (from, to) = counted(samples, place);
    let mut sums = AccurateRip::default();
    for n in from..=to {
        let product = u64::from(sample(track, n - 1)) * n as u64;
        sums.v1 = sums.v1.wrapping_add(product as u32);
        sums.v2 = sums
            .v2
            .wrapping_add(product as u32)
            .wrapping_add((product >> 32) as u32);
    }
    if samples >= PROBE + SAMPLES as usize {
        sums.probe = probe(&track[PROBE * FRAME..]);
    }
    sums
}

/// Version 1 of a single sector.
pub fn probe(audio: &[u8]) -> u32 {
    (0..SAMPLES as usize).fold(0, |sum: u32, i| {
        sum.wrapping_add(sample(audio, i).wrapping_mul(i as u32 + 1))
    })
}

/// Version 1 for every start from `MARGIN` samples earlier to `MARGIN` later. `wide` is
/// the track with its margins.
///
/// Calls `found` with the shift and the checksum.
pub fn accuraterip_shifted(wide: &[u8], place: Place, mut found: impl FnMut(i32, u32)) {
    let samples = (wide.len() / FRAME).saturating_sub(2 * MARGIN);
    let (from, to) = counted(samples, place);
    if to <= from {
        return;
    }
    // Sample number `n` of the track that starts at `shift`.
    let at = |shift: usize, n: usize| sample(wide, shift + n - 1);
    let (mut sum, mut plain) = (0u32, 0u32);
    for n in from..=to {
        sum = sum.wrapping_add(at(0, n).wrapping_mul(n as u32));
        plain = plain.wrapping_add(at(0, n));
    }
    for shift in 0..=2 * MARGIN {
        found(shift as i32 - MARGIN as i32, sum);
        if shift == 2 * MARGIN {
            break;
        }
        // One sample leaves in front, one comes in behind, and all others count one less.
        let (leaves, comes) = (at(shift, from), at(shift, to + 1));
        plain = plain.wrapping_sub(leaves);
        sum = sum
            .wrapping_sub(leaves.wrapping_mul(from as u32))
            .wrapping_sub(plain)
            .wrapping_add(comes.wrapping_mul(to as u32));
        plain = plain.wrapping_add(comes);
    }
}

/// CRC32 without the inversions at both ends, which makes it linear.
fn raw_crc(state: u32, data: &[u8]) -> u32 {
    let mut hasher = crc32fast::Hasher::new_with_initial(!state);
    hasher.update(data);
    !hasher.finalize()
}

/// Product of two polynomials modulo that of CRC32, lowest power in the highest bit.
fn multiply(mut a: u32, b: u32) -> u32 {
    let mut product = 0;
    let mut power = b;
    while a != 0 {
        if a & 0x8000_0000 != 0 {
            product ^= power;
        }
        a <<= 1;
        power = if power & 1 != 0 {
            power >> 1 ^ 0xedb8_8320
        } else {
            power >> 1
        };
    }
    product
}

/// What multiplying by means "followed by so many bytes".
fn shift_by(bytes: usize) -> u32 {
    let (mut result, mut square) = (0x8000_0000, 0x0080_0000);
    let mut n = bytes;
    while n > 0 {
        if n & 1 != 0 {
            result = multiply(result, square);
        }
        square = multiply(square, square);
        n >>= 1;
    }
    result
}

/// The track checksum of the CUETools database, for every start in the margins.
/// `disc_samples` is the length of all audio on the disc.
pub fn ctdb_shifted(
    wide: &[u8],
    place: Place,
    disc_samples: usize,
    mut found: impl FnMut(i32, u32),
) {
    let samples = (wide.len() / FRAME).saturating_sub(2 * MARGIN);
    let front = if place.is_first { CTDB_SKIP } else { 0 };
    let back = if place.is_last {
        CTDB_SKIP + disc_samples % CTDB_SKIP
    } else {
        0
    };
    let Some(length) = samples.checked_sub(front + back).filter(|&l| l > 0) else {
        return;
    };
    // The state after everything up to each possible start and end.
    let states = |first: usize| {
        let mut states = Vec::with_capacity(2 * MARGIN + 1);
        states.push(raw_crc(0, &wide[..first * FRAME]));
        for i in first..first + 2 * MARGIN {
            let last = states[states.len() - 1];
            states.push(raw_crc(last, &wide[i * FRAME..(i + 1) * FRAME]));
        }
        states
    };
    let (starts, ends) = (states(front), states(front + length));
    let shift = shift_by(length * FRAME);
    for (i, (start, end)) in starts.iter().zip(&ends).enumerate() {
        // Take away what came before, and start with all ones as CRC32 does.
        let crc = !(end ^ multiply(shift, start ^ u32::MAX));
        found(i as i32 - MARGIN as i32, crc);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disc::SECTOR;
    use crate::disc::sim::noise;

    const PLACES: [Place; 4] = [
        Place {
            is_first: false,
            is_last: false,
        },
        Place {
            is_first: true,
            is_last: false,
        },
        Place {
            is_first: false,
            is_last: true,
        },
        Place {
            is_first: true,
            is_last: true,
        },
    ];

    /// The definition, written down in the most boring way.
    #[test]
    fn accuraterip_follows_the_definition() {
        let track = noise(500 * SECTOR, 1);
        let samples = 500 * 588;
        let (mut v1, mut v2) = (0u32, 0u32);
        for (i, s) in track.as_chunks::<4>().0.iter().enumerate() {
            let n = i as u64 + 1;
            if n >= 2940 && n <= samples - 2940 {
                let product = n * u64::from(u32::from_le_bytes(*s));
                v1 = v1.wrapping_add((product & 0xffff_ffff) as u32);
                v2 = v2.wrapping_add((product & 0xffff_ffff) as u32);
                v2 = v2.wrapping_add((product >> 32) as u32);
            }
        }
        let sums = accuraterip(&track, PLACES[3]);
        assert_eq!((sums.v1, sums.v2), (v1, v2));
        assert_eq!(sums.probe, probe(&track[450 * SECTOR..451 * SECTOR]));
        // Not even one second: nothing to count, but no crash either.
        assert_eq!(accuraterip(&track[..SECTOR], PLACES[3]).v1, 0);
    }

    #[test]
    fn shifted_checksums_match_those_of_the_shifted_track() {
        let sectors = 60;
        let wide = noise((sectors + 10) * SECTOR, 3);
        for place in PLACES {
            let track = |shift: i32| {
                let start = (MARGIN as i32 + shift) as usize * FRAME;
                &wide[start..start + sectors * SECTOR]
            };
            let mut seen = 0;
            accuraterip_shifted(&wide, place, |shift, sum| {
                if shift % 735 == 0 || shift == 1 {
                    assert_eq!(
                        sum,
                        accuraterip(track(shift), place).v1,
                        "{place:?} {shift}"
                    );
                    seen += 1;
                }
            });
            let disc = 100_000;
            ctdb_shifted(&wide, place, disc, |shift, sum| {
                if shift % 735 == 0 || shift == 1 {
                    let front = if place.is_first { 5880 } else { 0 };
                    let back = if place.is_last { 5880 + disc % 5880 } else { 0 };
                    let track = track(shift);
                    let part = &track[front * 4..track.len() - back * 4];
                    assert_eq!(sum, crc(part), "{place:?} {shift}");
                    seen += 1;
                }
            });
            assert_eq!(seen, 20);
        }
    }

    #[test]
    fn short_tracks_have_no_shifted_checksums() {
        let wide = noise(20 * SECTOR, 3);
        accuraterip_shifted(&wide, PLACES[3], |_, _| panic!("too short"));
        ctdb_shifted(&wide, PLACES[3], 6000, |_, _| panic!("too short"));
    }
}
