//! Finds the gaps in front of tracks. The track list does not mention them, only
//! the Q channel of the disc does.

use super::device::{Device, Error, Position};
use super::{RATE, Toc};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Some sectors carry the barcode or ISRC instead of a position, at most one of ten
/// in a row. A few more to get past scratches.
const NEIGHBOURS: i32 = 12;

/// Parses 16 bytes of formatted Q channel.
pub fn parse(q: &[u8], wanted: i32) -> Option<Position> {
    // Other modes hold the barcode or ISRC.
    if q.len() < 10 || q[0] & 0x0f != 1 {
        return None;
    }
    let bcd =
        |b: u8| (b >> 4 <= 9 && b & 15 <= 9).then(|| i32::from(b >> 4) * 10 + i32::from(b & 15));
    let binary = |b: u8| (b <= 99).then_some(i32::from(b));
    // The standard says BCD, but some drives convert to plain numbers. Only one of
    // the two leads to the place that was asked for.
    let decode = |number: &dyn Fn(u8) -> Option<i32>| {
        let (minute, second, frame) = (number(q[7])?, number(q[8])?, number(q[9])?);
        let lba = (minute * 60 + second) * RATE + frame - 150;
        ((lba - wanted).abs() <= NEIGHBOURS).then_some(())?;
        Some(Position {
            track: number(q[1])? as u8,
            index: number(q[2])? as u8,
            lba,
            pre_emphasis: q[0] & 0x10 != 0 && q[0] & 0x40 == 0,
        })
    };
    decode(&bcd).or_else(|| decode(&binary))
}

/// The position of this sector, or of the nearest one before it that has one.
fn near(device: &mut dyn Device, lba: i32, lowest: i32) -> Result<Option<Position>, Error> {
    for lba in (lowest.max(lba - NEIGHBOURS)..=lba).rev() {
        match device.position(lba) {
            Ok(Some(position)) => return Ok(Some(position)),
            Ok(None) | Err(Error::Read(_)) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(None)
}

/// Where the gap in front of each track starts, `None` where there is none.
///
/// Unlike libcdio, which does this only for disc images, it asks real drives.
pub fn find(
    device: &mut dyn Device,
    toc: &Toc,
    cancel: &AtomicBool,
) -> Result<Vec<Option<i32>>, Error> {
    let mut gaps = vec![None; toc.tracks.len()];
    for index in 0..toc.tracks.len() {
        let track = &toc.tracks[index];
        if index == 0 {
            // Whatever comes before the first track is its gap, also without a mark.
            gaps[0] = (track.start > 0).then_some(0);
            continue;
        }
        // A session starts anew at data tracks: nothing to look for.
        if track.is_data || toc.tracks[index - 1].is_data {
            continue;
        }
        if cancel.load(Relaxed) {
            break;
        }
        let previous = toc.tracks[index - 1].start;
        let in_gap = |p: Position| p.track == track.number;
        // Known to be in the gap.
        let mut inside = match near(device, track.start - 1, previous)? {
            Some(position) if in_gap(position) && position.lba < track.start => position.lba,
            _ => continue,
        };
        // Known to be in the track before: go back in growing steps, then halve.
        let mut outside = previous;
        let mut step = 2 * RATE;
        while inside - step > previous {
            let Some(position) = near(device, inside - step, previous)? else {
                break;
            };
            if !in_gap(position) {
                outside = position.lba;
                break;
            }
            // A neighbour's answer must not send this in circles.
            inside = position.lba.min(inside - 1);
            step *= 2;
        }
        while inside - outside > 1 {
            let middle = outside + (inside - outside) / 2;
            match near(device, middle, outside + 1)? {
                Some(position) if in_gap(position) => inside = position.lba.min(middle),
                Some(position) => outside = position.lba.max(middle),
                // Only marks without a position between here and `outside`.
                None => outside = middle,
            }
        }
        gaps[index] = Some(inside);
    }
    Ok(gaps)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disc::sim::Sim;

    #[test]
    fn reads_both_number_styles() {
        // Track 12, index 0, 10:25:40.
        let bcd = [
            0x11, 0x12, 0, 0, 0, 0, 0, 0x10, 0x25, 0x40, 0, 0, 0, 0, 0, 0,
        ];
        let plain = [0x11, 12, 0, 0, 0, 0, 0, 10, 25, 40, 0, 0, 0, 0, 0, 0];
        let lba = (10 * 60 + 25) * 75 + 40 - 150;
        for q in [bcd, plain] {
            let position = parse(&q, lba + 1).unwrap();
            assert_eq!((position.track, position.index), (12, 0));
            assert_eq!((position.lba, position.pre_emphasis), (lba, true));
        }
        assert_eq!(parse(&bcd, 0), None, "from somewhere else");
        assert_eq!(parse(&[0x02; 16], lba), None, "a barcode");
        assert_eq!(parse(&[], 0), None);
    }

    #[test]
    fn finds_gaps_of_all_lengths() {
        let starts = [32, 5000, 9000, 14_000, 20_000];
        let mut sim = Sim::new(&starts, 30_000);
        sim.gaps = vec![None, Some(4999), None, Some(13_850), Some(15_000)];
        // Every tenth sector holds something else, and there is a scratch.
        sim.marks_every = 10;
        sim.unreadable_q = (13_900..13_905).collect();
        let toc = sim.toc().unwrap();
        let gaps = find(&mut sim, &toc, &AtomicBool::new(false)).unwrap();
        // One more or less if the sector at the edge holds no position.
        let expected = [Some(0), Some(4999), None, Some(13_850), Some(15_000)];
        for (found, expected) in gaps.iter().zip(expected) {
            match (found, expected) {
                (Some(found), Some(expected)) => assert!((found - expected).abs() <= 1),
                (found, expected) => assert_eq!(*found, expected),
            }
        }
    }
}
