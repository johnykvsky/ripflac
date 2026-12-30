//! Disc images: a CUE sheet with its BIN or WAV files.

use super::device::{Device, Error, Position, clean_catalog, clean_isrc};
use super::{RATE, SECTOR, Toc, Track};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

/// Sectors in a row that lie in one file, or in none.
struct Extent {
    lba: i32,
    sectors: i32,
    /// File, place in it, and the bytes of a sector there. `None` is silence.
    source: Option<(usize, u64, u64)>,
}

struct Audio {
    file: File,
    /// Where the audio starts and how long it is.
    start: u64,
    bytes: u64,
    /// Motorola byte order.
    swapped: bool,
}

#[derive(Default)]
struct Sheet {
    files: Vec<(PathBuf, String)>,
    tracks: Vec<SheetTrack>,
    catalog: Option<String>,
}

struct SheetTrack {
    number: u8,
    mode: String,
    pre_emphasis: bool,
    isrc: Option<String>,
    /// Silence that is not in the file.
    pregap: i32,
    /// Index number, file, and sectors from the start of that file.
    indexes: Vec<(u8, usize, i32)>,
}

pub struct Image {
    name: String,
    toc: Toc,
    gaps: Vec<Option<i32>>,
    isrcs: Vec<Option<String>>,
    catalog: Option<String>,
    files: Vec<Audio>,
    extents: Vec<Extent>,
}

/// Sector size in the file, and whether the track holds data.
fn mode(name: &str) -> Result<(u64, bool), String> {
    match name.to_ascii_uppercase().as_str() {
        "AUDIO" => Ok((SECTOR as u64, false)),
        "MODE1/2048" => Ok((2048, true)),
        "MODE2/2336" | "CDI/2336" => Ok((2336, true)),
        "MODE1/2352" | "MODE2/2352" | "CDI/2352" => Ok((SECTOR as u64, true)),
        _ => Err(format!("The track type {name} is not supported.")),
    }
}

/// The words of a line; quotes keep spaces.
fn words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut rest = line.trim();
    while !rest.is_empty() {
        let (word, after) = match rest.strip_prefix('"') {
            Some(quoted) => quoted.split_once('"').unwrap_or((quoted, "")),
            None => rest.split_once(char::is_whitespace).unwrap_or((rest, "")),
        };
        words.push(word.to_owned());
        rest = after.trim_start();
    }
    words
}

fn time(text: &str) -> Option<i32> {
    let mut parts = text.split(':').map(|part| part.parse::<i32>().ok());
    let (minutes, seconds, frames) = (parts.next()??, parts.next()??, parts.next()??);
    let valid = parts.next().is_none()
        && (0..=200).contains(&minutes)
        && (0..60).contains(&seconds)
        && (0..RATE).contains(&frames);
    valid.then_some((minutes * 60 + seconds) * RATE + frames)
}

fn parse(text: &str) -> Result<Sheet, String> {
    let mut sheet = Sheet::default();
    for (number, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let words = words(line);
        let Some(command) = words.first() else {
            continue;
        };
        let broken = || {
            format!(
                "Line {} of the CUE sheet is broken: {}",
                number + 1,
                line.trim()
            )
        };
        let word = |i: usize| words.get(i).map(String::as_str).ok_or_else(broken);
        match command.to_ascii_uppercase().as_str() {
            "FILE" => {
                let kind = word(words.len().max(3) - 1)?.to_ascii_uppercase();
                sheet.files.push((PathBuf::from(word(1)?), kind));
            }
            "CATALOG" => sheet.catalog = clean_catalog(word(1)?),
            "TRACK" => sheet.tracks.push(SheetTrack {
                number: word(1)?.parse().map_err(|_| broken())?,
                mode: word(2)?.to_owned(),
                pre_emphasis: false,
                isrc: None,
                pregap: 0,
                indexes: Vec::new(),
            }),
            command @ ("FLAGS" | "ISRC" | "PREGAP" | "INDEX") => {
                let track = sheet.tracks.last_mut().ok_or_else(broken)?;
                match command {
                    "FLAGS" => {
                        track.pre_emphasis =
                            words[1..].iter().any(|w| w.eq_ignore_ascii_case("PRE"));
                    }
                    "ISRC" => track.isrc = clean_isrc(word(1)?),
                    "PREGAP" => track.pregap = time(word(1)?).ok_or_else(broken)?,
                    _ => {
                        let file = sheet.files.len().checked_sub(1).ok_or_else(broken)?;
                        let index = word(1)?.parse().map_err(|_| broken())?;
                        let at = time(word(2)?).ok_or_else(broken)?;
                        track.indexes.push((index, file, at));
                    }
                }
            }
            // Titles are looked up; POSTGAP is silence nobody misses.
            _ => {}
        }
    }
    if sheet.tracks.is_empty() {
        return Err("The CUE sheet has no tracks.".into());
    }
    Ok(sheet)
}

/// Finds the samples in a WAV file.
fn wav(file: &mut File) -> io::Result<(u64, u64)> {
    let bad = |text: &str| io::Error::new(io::ErrorKind::InvalidData, text);
    let mut head = [0; 12];
    file.read_exact(&mut head)?;
    if &head[..4] != b"RIFF" || &head[8..] != b"WAVE" {
        return Err(bad("not a WAV file"));
    }
    let size = file.metadata()?.len();
    let mut is_cd = false;
    loop {
        let mut chunk = [0; 8];
        file.read_exact(&mut chunk)
            .map_err(|_| bad("the WAV file has no audio"))?;
        let length = u64::from(u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]));
        let here = file.stream_position()?;
        match &chunk[..4] {
            b"fmt " if length >= 16 => {
                let mut format = [0; 16];
                file.read_exact(&mut format)?;
                let rate = u32::from_le_bytes([format[4], format[5], format[6], format[7]]);
                is_cd = format[2] == 2 && rate == 44_100 && format[14] == 16;
            }
            b"data" if is_cd => return Ok((here, length.min(size.saturating_sub(here)))),
            b"data" => {
                return Err(bad(
                    "only 16-bit stereo WAV files at 44.1 kHz are supported",
                ));
            }
            _ => {}
        }
        file.seek(SeekFrom::Start(here + length + length % 2))?;
    }
}

fn open(path: &Path, kind: &str) -> Result<Audio, String> {
    let problem = |e: io::Error| format!("Cannot open {}: {e}", path.display());
    let mut file = File::open(path).map_err(problem)?;
    let (start, bytes, swapped) = match kind {
        "WAVE" => {
            let (start, bytes) = wav(&mut file).map_err(problem)?;
            (start, bytes, false)
        }
        "BINARY" | "MOTOROLA" => {
            let bytes = file.metadata().map_err(problem)?.len();
            (0, bytes, kind == "MOTOROLA")
        }
        _ => {
            return Err(format!(
                "The CUE sheet uses a file of type {kind}. Only BINARY and WAVE are supported."
            ));
        }
    };
    Ok(Audio {
        file,
        start,
        bytes,
        swapped,
    })
}

impl Image {
    pub fn open(cue: &Path) -> Result<Self, String> {
        let problem = |e: io::Error| format!("Cannot open {}: {e}", cue.display());
        let size = fs::metadata(cue).map_err(problem)?.len();
        if cue
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("iso"))
        {
            return Err(format!(
                "{} cannot be ripped: ISO files hold data, not CD audio. Open a CUE sheet with BIN or WAV files instead.",
                cue.display()
            ));
        }
        if size > 1 << 20 {
            return Err(format!("{} is not a CUE sheet.", cue.display()));
        }
        // Old sheets are not always UTF-8. Titles are not used, file names rarely suffer.
        let sheet = parse(&String::from_utf8_lossy(&fs::read(cue).map_err(problem)?))?;
        let folder = cue.parent().unwrap_or(Path::new(""));
        let files: Vec<Audio> = sheet
            .files
            .iter()
            .map(|(name, kind)| open(&folder.join(name), kind))
            .collect::<Result<_, _>>()?;
        let name = cue.file_name().unwrap_or(cue.as_os_str());
        Self::lay_out(name.to_string_lossy().into_owned(), sheet, files)
    }

    /// Puts the pieces of all files one after the other, as on the disc.
    fn lay_out(name: String, sheet: Sheet, files: Vec<Audio>) -> Result<Self, String> {
        let mut extents = Vec::new();
        let (mut tracks, mut gaps) = (Vec::new(), Vec::new());
        let mut lba = 0;
        // Bytes of the current file that are used up. They differ from sectors
        // times 2352 behind a data track with short sectors.
        let (mut file, mut used, mut file_sectors) = (usize::MAX, 0u64, 0);
        // Every index is where a piece starts that ends at the next one.
        let marks: Vec<(usize, u8, usize, i32)> = sheet
            .tracks
            .iter()
            .enumerate()
            .flat_map(|(t, track)| track.indexes.iter().map(move |&(i, f, at)| (t, i, f, at)))
            .collect();
        for (n, &(t, index, in_file, at)) in marks.iter().enumerate() {
            let track = &sheet.tracks[t];
            let (size, is_data) = mode(&track.mode)?;
            let broken = || format!("The times of track {} are wrong.", track.number);
            if in_file != file {
                (file, used, file_sectors) = (in_file, 0, 0);
                if at > 0 {
                    // Audio in front of the first index still belongs to the disc.
                    extents.push(Extent {
                        lba,
                        sectors: at,
                        source: Some((file, 0, size)),
                    });
                    (lba, used, file_sectors) = (lba + at, at as u64 * size, at);
                }
            }
            if at != file_sectors {
                return Err(broken());
            }
            if index <= 1 && !gaps_started(&gaps, t) {
                gaps.push((index == 0 || track.pregap > 0).then_some(lba));
            }
            if index == 1 {
                if track.pregap > 0 {
                    extents.push(Extent {
                        lba,
                        sectors: track.pregap,
                        source: None,
                    });
                    lba += track.pregap;
                }
                tracks.push(Track {
                    number: track.number,
                    start: lba,
                    is_data,
                    pre_emphasis: track.pre_emphasis,
                });
            }
            let next = marks.get(n + 1).filter(|next| next.2 == file);
            let sectors = match next {
                Some(next) => next.3 - at,
                // The rest of the file. A started last sector is filled with silence.
                None => {
                    let rest = files[file].bytes.saturating_sub(used).div_ceil(size);
                    i32::try_from(rest).map_err(|_| broken())?
                }
            };
            if sectors < 0 || lba.checked_add(sectors).is_none() {
                return Err(broken());
            }
            extents.push(Extent {
                lba,
                sectors,
                source: Some((file, used, size)),
            });
            lba += sectors;
            file_sectors += sectors;
            used += sectors as u64 * size;
            if used > files[file].bytes + size {
                return Err(format!(
                    "The image is incomplete: the file for track {} is too short.",
                    track.number
                ));
            }
        }
        if tracks.len() != sheet.tracks.len() {
            return Err("A track in the CUE sheet has no INDEX 01.".into());
        }
        // What lies before track 1 is its gap, marked or not.
        gaps[0] = (tracks[0].start > 0).then_some(0);
        let toc = Toc {
            tracks,
            leadout: lba,
            audio_leadout: None,
        };
        Ok(Self {
            name,
            toc: toc.check()?,
            gaps,
            isrcs: sheet.tracks.into_iter().map(|t| t.isrc).collect(),
            catalog: sheet.catalog,
            files,
            extents,
        })
    }
}

fn gaps_started(gaps: &[Option<i32>], track: usize) -> bool {
    gaps.len() > track
}

impl Device for Image {
    fn name(&self) -> &str {
        &self.name
    }

    fn is_drive(&self) -> bool {
        false
    }

    fn toc(&mut self) -> Result<Toc, Error> {
        Ok(self.toc.clone())
    }

    fn read(&mut self, lba: i32, audio: &mut [u8], c2: Option<&mut [u8]>) -> Result<(), Error> {
        if let Some(c2) = c2 {
            c2.fill(0);
        }
        for (i, sector) in audio.chunks_mut(SECTOR).enumerate() {
            let lba = lba + i as i32;
            let extent = self
                .extents
                .iter()
                .find(|e| (e.lba..e.lba + e.sectors).contains(&lba))
                .ok_or_else(|| Error::Read(format!("sector {lba} is not on the disc")))?;
            sector.fill(0);
            let Some((file, offset, size)) = extent.source else {
                continue;
            };
            if size != SECTOR as u64 {
                return Err(Error::Read(format!("sector {lba} holds data")));
            }
            let file = &self.files[file];
            let offset = offset + (lba - extent.lba) as u64 * size;
            // Only the very last sector may be cut off, see `lay_out`.
            let length = file.bytes.saturating_sub(offset).min(size) as usize;
            file.file
                .read_exact_at(&mut sector[..length], file.start + offset)
                .map_err(|e| Error::Read(e.to_string()))?;
            if file.swapped {
                sector
                    .as_chunks_mut::<2>()
                    .0
                    .iter_mut()
                    .for_each(|pair| pair.swap(0, 1));
            }
        }
        Ok(())
    }

    fn position(&mut self, lba: i32) -> Result<Option<Position>, Error> {
        if !(0..self.toc.leadout).contains(&lba) {
            return Err(Error::Read("not on the disc".into()));
        }
        let start = |i: usize| self.gaps[i].unwrap_or(self.toc.tracks[i].start);
        let index = (0..self.toc.tracks.len()).rfind(|&i| start(i) <= lba);
        let track = &self.toc.tracks[index.unwrap_or(0)];
        Ok(Some(Position {
            track: track.number,
            index: u8::from(lba >= track.start),
            lba,
            pre_emphasis: track.pre_emphasis,
        }))
    }

    fn catalog(&mut self) -> Option<String> {
        self.catalog.clone()
    }

    fn isrc(&mut self, track: u8) -> Option<String> {
        let index = self.toc.tracks.iter().position(|t| t.number == track)?;
        self.isrcs[index].clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disc::gaps;
    use std::sync::atomic::AtomicBool;

    /// Every sector is filled with its own number.
    fn sectors(from: usize, count: usize) -> Vec<u8> {
        (from..from + count)
            .flat_map(|n| vec![n as u8; SECTOR])
            .collect()
    }

    fn image(cue: &str, files: &[(&str, Vec<u8>)]) -> Result<Image, String> {
        let dir = tempfile::tempdir().unwrap();
        for (name, data) in files {
            fs::write(dir.path().join(name), data).unwrap();
        }
        fs::write(dir.path().join("disc.cue"), cue).unwrap();
        Image::open(&dir.path().join("disc.cue"))
    }

    #[test]
    fn reads_gaps_codes_and_audio() {
        let cue = "\u{feff}CATALOG 0727701831527\nFILE \"my disc.bin\" BINARY\n\
            TRACK 01 AUDIO\nFLAGS DCP PRE\nISRC USABC1200001\nINDEX 00 00:00:00\nINDEX 01 00:00:02\n\
            TRACK 02 AUDIO\nINDEX 00 00:00:10\nINDEX 01 00:00:12\nINDEX 02 00:00:14\n";
        let mut disc = image(cue, &[("my disc.bin", sectors(0, 20))]).unwrap();
        let toc = disc.toc().unwrap();
        assert_eq!((toc.tracks[0].start, toc.tracks[1].start), (2, 12));
        assert_eq!(toc.leadout, 20);
        assert!(toc.tracks[0].pre_emphasis && !toc.tracks[1].pre_emphasis);
        assert_eq!(disc.catalog().unwrap(), "0727701831527");
        assert_eq!(disc.isrc(1).unwrap(), "USABC1200001");
        let found = gaps::find(&mut disc, &toc, &AtomicBool::new(false)).unwrap();
        assert_eq!(found, [Some(0), Some(10)]);
        let mut audio = vec![0; 3 * SECTOR];
        disc.read(13, &mut audio, None).unwrap();
        assert_eq!((audio[0], audio[3 * SECTOR - 1]), (13, 15));
        assert!(disc.read(18, &mut audio, None).is_err());
    }

    #[test]
    fn joins_files_and_silent_gaps() {
        let cue = "FILE a.bin BINARY\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n\
            FILE b.bin MOTOROLA\nTRACK 02 AUDIO\nPREGAP 00:00:03\nINDEX 01 00:00:00\n";
        let mut second = sectors(50, 4);
        second[0] = 1;
        second.truncate(3 * SECTOR + 100);
        let mut disc = image(cue, &[("a.bin", sectors(0, 5)), ("b.bin", second)]).unwrap();
        let toc = disc.toc().unwrap();
        assert_eq!((toc.tracks[1].start, toc.leadout), (8, 12));
        let mut audio = vec![9; 2 * SECTOR];
        disc.read(7, &mut audio, None).unwrap();
        assert_eq!((audio[0], audio[SECTOR], audio[SECTOR + 1]), (0, 50, 1));
        disc.read(10, &mut audio, None).unwrap();
        assert_eq!((audio[SECTOR + 99], audio[SECTOR + 100]), (53, 0));
    }

    #[test]
    fn explains_why_an_iso_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["disc.iso", "DISC.ISO"] {
            let path = dir.path().join(name);
            let missing = Image::open(&path).err().unwrap();
            assert!(missing.contains("Cannot open"), "{missing}");
            fs::write(&path, [0; 2048]).unwrap();
            let problem = Image::open(&path).err().unwrap();
            assert!(problem.contains("not CD audio"), "{problem}");
        }
    }

    #[test]
    fn refuses_what_it_cannot_read_right() {
        let bin = || [("a.bin", sectors(0, 5))];
        for (cue, expected) in [
            ("", "no tracks"),
            ("FILE a.bin BINARY\nTRACK 01 AUDIO\n", "INDEX 01"),
            (
                "FILE a.bin BINARY\nTRACK 01 AUDIO\nINDEX 01 oops\n",
                "Line 3",
            ),
            (
                "FILE a.mp3 MP3\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n",
                "Cannot open",
            ),
            ("TRACK 01 AUDIO\nINDEX 01 00:00:00\n", "Line 2"),
            (
                "FILE a.bin BINARY\nTRACK 01 AUDIO\nINDEX 01 00:00:00\nTRACK 02 AUDIO\nINDEX 01 01:00:00\n",
                "too short",
            ),
            (
                "FILE a.bin BINARY\nTRACK 01 MODE1/2352\nINDEX 01 00:00:00\n",
                "only data",
            ),
        ] {
            let problem = image(cue, &bin()).err().unwrap_or_default();
            assert!(problem.contains(expected), "{cue:?} gave {problem:?}");
        }
    }
}
