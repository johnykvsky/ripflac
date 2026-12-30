//! What is on a disc, and the numbers databases know it by.

pub mod device;
pub mod gaps;
pub mod image;
pub mod scan;
pub mod sg;
#[cfg(test)]
pub mod sim;

use base64::Engine as _;
use sha1::{Digest as _, Sha1};

/// Bytes in one audio sector.
pub const SECTOR: usize = 2352;
/// Stereo samples in one sector.
pub const SAMPLES: i64 = 588;
/// Bytes of one stereo sample.
pub const FRAME: usize = 4;
/// Sectors in a second.
pub const RATE: i32 = 75;
/// Between the audio and a data session: lead-out, lead-in and pregap.
pub const SESSION_GAP: i32 = (60 + 90 + 2) * RATE;
/// Longest disc that can exist, with a lot of room (a 99-minute CD-R).
const MAX_SECTORS: i32 = 100 * 60 * RATE;

#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub number: u8,
    /// First sector, at INDEX 01.
    pub start: i32,
    pub is_data: bool,
    pub pre_emphasis: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Toc {
    pub tracks: Vec<Track>,
    pub leadout: i32,
    /// Where the audio session ends, on discs that have a data session after it.
    pub audio_leadout: Option<i32>,
}

/// The disc in the AccurateRip database.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AccurateRipId {
    pub tracks: u8,
    pub id1: u32,
    pub id2: u32,
    pub cddb: u32,
}

impl Toc {
    /// Drives do report nonsense, for example on copy-protected or damaged discs.
    pub fn check(self) -> Result<Self, String> {
        if self.tracks.is_empty() || self.tracks.len() > 99 {
            return Err("The disc has no valid track list.".into());
        }
        let ordered = self.tracks.windows(2).all(|pair| {
            pair[0].start < pair[1].start && pair[0].number.checked_add(1) == Some(pair[1].number)
        });
        let first = &self.tracks[0];
        let last = &self.tracks[self.tracks.len() - 1];
        if !ordered || first.number == 0 || first.start < 0 || last.number > 99 {
            return Err("The track list of the disc makes no sense.".into());
        }
        if last.start >= self.leadout || self.leadout > MAX_SECTORS {
            return Err("The disc reports an impossible length.".into());
        }
        if !self.tracks.iter().any(|t| !t.is_data) {
            return Err("This disc holds only data, no audio.".into());
        }
        Ok(self)
    }

    /// The sector after the last one of the track.
    pub fn end(&self, index: usize) -> i32 {
        let Some(next) = self.tracks.get(index + 1) else {
            return self.leadout;
        };
        match self.audio_leadout {
            // Between the sessions there is nothing to read.
            Some(leadout) if next.is_data && !self.tracks[index].is_data => {
                leadout.clamp(self.tracks[index].start + 1, next.start)
            }
            _ => next.start,
        }
    }

    pub fn sectors(&self, index: usize) -> i32 {
        self.end(index) - self.tracks[index].start
    }

    /// Positions of the audio tracks in `tracks`.
    pub fn audio(&self) -> impl DoubleEndedIterator<Item = usize> + '_ {
        (0..self.tracks.len()).filter(|&i| !self.tracks[i].is_data)
    }

    /// The stretch of sectors with audio around a track. Reading beyond it gives
    /// silence, or needs a drive that can overread.
    pub fn audio_run(&self, index: usize) -> (i32, i32) {
        let mut first = index;
        while first > 0 && !self.tracks[first - 1].is_data {
            first -= 1;
        }
        let mut last = index;
        while last + 1 < self.tracks.len() && !self.tracks[last + 1].is_data {
            last += 1;
        }
        // The hidden track in front of track 1 belongs to the audio too.
        let start = if first == 0 {
            0
        } else {
            self.tracks[first].start
        };
        (start, self.end(last))
    }

    /// First and last track number, lead-out and starts, as `MusicBrainz` counts them.
    fn musicbrainz_toc(&self) -> Option<(u8, u8, i32, Vec<i32>)> {
        let last = self.audio().next_back()?;
        // MusicBrainz ignores data tracks after the audio: for it, the disc ends one
        // session gap before the first of them.
        let leadout = match self.tracks.get(last + 1) {
            Some(next) => next.start - SESSION_GAP,
            None => self.leadout,
        };
        let starts: Vec<i32> = self.tracks[..=last].iter().map(|t| t.start + 150).collect();
        let valid = leadout > self.tracks[last].start;
        valid.then(|| {
            let (first, last) = (self.tracks[0].number, self.tracks[last].number);
            (first, last, leadout + 150, starts)
        })
    }

    pub fn disc_id(&self) -> Option<String> {
        let (first, last, leadout, starts) = self.musicbrainz_toc()?;
        let mut offsets = [0; 100];
        offsets[0] = leadout;
        for (track, start) in self.tracks.iter().zip(&starts) {
            offsets[usize::from(track.number)] = *start;
        }
        let mut text = format!("{first:02X}{last:02X}");
        for offset in offsets {
            text += &format!("{offset:08X}");
        }
        let hash = Sha1::digest(text.as_bytes());
        let id = base64::engine::general_purpose::STANDARD.encode(hash);
        Some(id.replace('+', ".").replace('/', "_").replace('=', "-"))
    }

    /// The table of contents as `MusicBrainz` takes it in web addresses.
    pub fn musicbrainz_query(&self) -> Option<String> {
        let (first, last, leadout, starts) = self.musicbrainz_toc()?;
        let starts: Vec<String> = starts.iter().map(i32::to_string).collect();
        Some(format!("{first}+{last}+{leadout}+{}", starts.join("+")))
    }

    /// Where a person can tell `MusicBrainz` which album this disc is.
    pub fn submission_url(&self) -> Option<String> {
        let (toc, id) = (self.musicbrainz_query()?, self.disc_id()?);
        let tracks = self.audio().next_back().map(|i| self.tracks[i].number)?;
        Some(format!(
            "https://musicbrainz.org/cdtoc/attach?toc={toc}&tracks={tracks}&id={id}"
        ))
    }

    /// The old CDDB number over all tracks, data included.
    pub fn cddb_id(&self) -> u32 {
        let seconds = |lba: i32| (lba + 150) / RATE;
        let digits = |mut n: i32| {
            let mut sum = 0;
            while n > 0 {
                sum += n % 10;
                n /= 10;
            }
            sum
        };
        let sum: i32 = self.tracks.iter().map(|t| digits(seconds(t.start))).sum();
        let length = seconds(self.leadout) - seconds(self.tracks[0].start);
        ((sum % 255) << 24 | length << 8 | self.tracks.len() as i32) as u32
    }

    /// `AccurateRip` counts only the audio tracks, but keeps the real lead-out.
    pub fn accuraterip_id(&self) -> AccurateRipId {
        let (mut id1, mut id2, mut count) = (0u32, 0u32, 0u32);
        for index in self.audio() {
            count += 1;
            let start = self.tracks[index].start as u32;
            id1 = id1.wrapping_add(start);
            id2 = id2.wrapping_add(start.max(1).wrapping_mul(count));
        }
        let leadout = self.leadout as u32;
        AccurateRipId {
            tracks: count as u8,
            id1: id1.wrapping_add(leadout),
            id2: id2.wrapping_add(leadout.wrapping_mul(count + 1)),
            cddb: self.cddb_id(),
        }
    }

    /// The table of contents as the CUETools database takes it: data tracks have a minus.
    pub fn ctdb_query(&self) -> String {
        let mut text = String::new();
        for track in &self.tracks {
            text += &format!("{}{}:", if track.is_data { "-" } else { "" }, track.start);
        }
        text + &self.leadout.to_string()
    }
}

/// `3:07` or `1:02:03`.
pub fn length(sectors: i32) -> String {
    let seconds = (sectors + RATE / 2) / RATE;
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// `mm:ss:ff`, as in CUE sheets.
pub fn msf(sectors: i32) -> String {
    let sectors = sectors.max(0);
    format!(
        "{:02}:{:02}:{:02}",
        sectors / RATE / 60,
        sectors / RATE % 60,
        sectors % RATE
    )
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A track list from starts; a negative number is a data track.
    pub fn toc(first: u8, starts: &[i32], leadout: i32) -> Toc {
        let track = |(i, &start): (usize, &i32)| Track {
            number: first + i as u8,
            start: start.abs(),
            is_data: start < 0,
            pre_emphasis: false,
        };
        Toc {
            tracks: starts.iter().enumerate().map(track).collect(),
            leadout,
            audio_leadout: None,
        }
    }

    /// A disc that is in all three databases.
    #[test]
    fn knows_a_real_disc() {
        let starts = [
            0, 22965, 42015, 59865, 79362, 101410, 118607, 136455, 159342, 175917, 198725,
        ];
        let toc = toc(1, &starts, 221_642);
        assert_eq!(toc.disc_id().unwrap(), "F.fgxu2RXRxg2i2ZAr8qgObMAlY-");
        let id = AccurateRipId {
            tracks: 11,
            id1: 0x0014_15d1,
            id2: 0x00ad_9b72,
            cddb: 0x7c0b_8b0b,
        };
        assert_eq!(toc.accuraterip_id(), id);
        assert!(toc.ctdb_query().ends_with(":175917:198725:221642"));
    }

    /// The expected values were computed apart from this code, from the published
    /// definitions of the IDs.
    #[test]
    fn data_tracks_count_as_the_databases_expect() {
        let mut data_first = toc(1, &[32, 9120, 23_475], 40_210);
        data_first.tracks[0].is_data = true;
        assert_eq!(
            data_first.disc_id().unwrap(),
            "YHTHOd2_oFRwqko2YY.mD8c7qZE-"
        );
        assert_eq!(
            data_first.musicbrainz_query().unwrap(),
            "1+3+40360+182+9270+23625"
        );
        let id = data_first.accuraterip_id();
        assert_eq!(
            (id.id1, id.id2, id.cddb),
            (0x0001_1c65, 0x0002_b23c, 0x1102_1803)
        );

        let data_last = toc(1, &[0, 17_342, -41_067, -52_310], 60_125);
        assert_eq!(data_last.disc_id().unwrap(), "WRkDYq4NAPTVufK7FCoajg2Fiz4-");
        assert_eq!(
            data_last.musicbrainz_query().unwrap(),
            "1+2+29817+150+17492"
        );
        let id = data_last.accuraterip_id();
        assert_eq!(
            (id.id1, id.id2, id.cddb),
            (0x0001_2e9b, 0x0003_4814, 0x3403_2104)
        );

        let starts_at_five = toc(5, &[0, 12_688, 30_951], 47_003);
        assert_eq!(
            starts_at_five.disc_id().unwrap(),
            "X4FXNgIU.RIDd2ftGzlS_8EDLrI-"
        );
    }

    #[test]
    fn audio_ends_where_its_session_ends() {
        let mut disc = toc(1, &[0, 6200, -31_750], 38_900);
        assert_eq!(disc.end(1), 31_750);
        disc.audio_leadout = Some(20_350);
        assert_eq!(disc.end(1), 20_350);
        assert_eq!(disc.audio_run(0), (0, 20_350));
        assert_eq!(disc.end(2), 38_900);
    }

    #[test]
    fn refuses_impossible_track_lists() {
        assert!(toc(1, &[0, 100], 200).check().is_ok());
        for (starts, leadout) in [
            (&[][..], 100),
            (&[100, 50], 200),
            (&[0, 100], 100),
            (&[0], i32::MAX),
            (&[-1], 100),
        ] {
            assert!(toc(1, starts, leadout).check().is_err(), "{starts:?}");
        }
    }

    #[test]
    fn writes_times() {
        assert_eq!(length(14_000), "3:07");
        assert_eq!(length(75 * 3723), "1:02:03");
        assert_eq!(msf(75 * 61 + 5), "01:01:05");
    }
}
