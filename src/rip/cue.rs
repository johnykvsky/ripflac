//! The CUE sheet: with it, the files can become the same disc again.

use super::{Album, Names};
use crate::disc::msf;

/// Where the gap in front of a track went.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Placed {
    /// There is none.
    No,
    /// In the file of the track before, which starts so many sectors earlier.
    InPrevious(i32),
    /// Left out; this long.
    Dropped(i32),
    /// At the start of the track's own file; this long.
    InTrack(i32),
    /// In a file of its own.
    Own,
}

pub struct CueTrack<'a> {
    pub number: u8,
    pub names: &'a Names,
    /// Still emphasised in the files.
    pub pre_emphasis: bool,
    pub gap: Placed,
    pub gap_file: Option<String>,
    pub file: String,
}

/// CUE sheets cannot have quotes or line breaks in a text.
fn text(text: &str) -> String {
    let text: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    text.replace('"', "'")
}

/// `kind` is `MP3` or `WAVE`, which stands for everything else.
pub fn sheet(album: &Album, catalog: Option<&str>, kind: &str, tracks: &[CueTrack]) -> String {
    let mut out = String::new();
    let mut line = |indent: usize, line: String| {
        out += &" ".repeat(indent);
        out += &line;
        // The format comes from DOS, and some programs insist.
        out += "\r\n";
    };
    for (key, value) in [
        ("GENRE", &album.genre),
        ("DATE", &album.date),
        ("DISCID", &album.disc_id),
    ] {
        if !value.is_empty() {
            line(0, format!("REM {key} \"{}\"", text(value)));
        }
    }
    line(
        0,
        format!("REM COMMENT \"ripflac {}\"", env!("CARGO_PKG_VERSION")),
    );
    if let Some(catalog) = catalog {
        line(0, format!("CATALOG {catalog}"));
    }
    line(0, format!("PERFORMER \"{}\"", text(&album.artist)));
    line(0, format!("TITLE \"{}\"", text(&album.title)));
    for track in tracks {
        let head = |line: &mut dyn FnMut(usize, String)| {
            line(2, format!("TRACK {:02} AUDIO", track.number));
            line(4, format!("TITLE \"{}\"", text(&track.names.title)));
            line(4, format!("PERFORMER \"{}\"", text(&track.names.artist)));
            if let Some(isrc) = &track.names.isrc {
                line(4, format!("ISRC {isrc}"));
            }
            if track.pre_emphasis {
                line(4, "FLAGS PRE".into());
            }
        };
        let file = |name: &str| format!("FILE \"{}\" {kind}", text(name));
        match track.gap {
            Placed::InPrevious(start) => {
                head(&mut line);
                line(4, format!("INDEX 00 {}", msf(start)));
                line(0, file(&track.file));
                line(4, "INDEX 01 00:00:00".into());
            }
            Placed::Own => {
                line(0, file(track.gap_file.as_deref().unwrap_or_default()));
                head(&mut line);
                line(4, "INDEX 00 00:00:00".into());
                line(0, file(&track.file));
                line(4, "INDEX 01 00:00:00".into());
            }
            Placed::No | Placed::Dropped(_) | Placed::InTrack(_) => {
                line(0, file(&track.file));
                head(&mut line);
                if let Placed::Dropped(length) = track.gap {
                    line(4, format!("PREGAP {}", msf(length)));
                }
                let mut start = 0;
                if let Placed::InTrack(length) = track.gap {
                    line(4, "INDEX 00 00:00:00".into());
                    start = length;
                }
                line(4, format!("INDEX 01 {}", msf(start)));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_track_keeps_its_codes_wherever_the_gap_is() {
        let names = Names {
            title: "Say \"hi\"\nnow".into(),
            isrc: Some("USABC1200001".into()),
            ..Names::default()
        };
        let gaps = [
            Placed::Own,
            Placed::InPrevious(300),
            Placed::Dropped(75),
            Placed::InTrack(76),
            Placed::No,
        ];
        let tracks: Vec<CueTrack> = (1..)
            .zip(gaps)
            .map(|(number, gap)| CueTrack {
                number,
                names: &names,
                pre_emphasis: number == 2,
                gap,
                gap_file: (gap == Placed::Own).then(|| "00.flac".into()),
                file: format!("{number}.flac"),
            })
            .collect();
        let sheet = sheet(&Album::default(), Some("0727701831527"), "WAVE", &tracks);
        assert_eq!(sheet.matches("ISRC USABC1200001").count(), 5);
        assert_eq!(sheet.matches("TITLE \"Say 'hi' now\"").count(), 5);
        let lines: Vec<&str> = sheet
            .lines()
            .map(str::trim)
            .filter(|l| {
                ["FILE", "TRACK", "INDEX", "PREGAP", "FLAGS"]
                    .iter()
                    .any(|k| l.starts_with(k))
            })
            .collect();
        let expected = [
            "FILE \"00.flac\" WAVE",
            "TRACK 01 AUDIO",
            "INDEX 00 00:00:00",
            "FILE \"1.flac\" WAVE",
            "INDEX 01 00:00:00",
            "TRACK 02 AUDIO",
            "FLAGS PRE",
            "INDEX 00 00:04:00",
            "FILE \"2.flac\" WAVE",
            "INDEX 01 00:00:00",
            "FILE \"3.flac\" WAVE",
            "TRACK 03 AUDIO",
            "PREGAP 00:01:00",
            "INDEX 01 00:00:00",
            "FILE \"4.flac\" WAVE",
            "TRACK 04 AUDIO",
            "INDEX 00 00:00:00",
            "INDEX 01 00:01:01",
            "FILE \"5.flac\" WAVE",
            "TRACK 05 AUDIO",
            "INDEX 01 00:00:00",
        ];
        assert_eq!(lines, expected);
    }
}
