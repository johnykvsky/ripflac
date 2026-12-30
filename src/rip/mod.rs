//! From the disc to finished files.

pub mod checksum;
pub mod cue;
pub mod emphasis;
pub mod encode;
pub mod job;
pub mod log;
pub mod naming;
pub mod offset;
pub mod read;
pub mod tags;

use serde::{Deserialize, Serialize};

/// What is known about the album. Empty texts are unknown.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Album {
    pub title: String,
    pub artist: String,
    pub date: String,
    pub genre: String,
    pub comment: String,
    pub country: String,
    pub label: String,
    pub catalog_number: String,
    pub barcode: String,
    /// 0 if unknown.
    pub disc: u32,
    pub discs: u32,
    pub disc_title: String,
    pub release_id: String,
    pub group_id: String,
    pub disc_id: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Names {
    pub title: String,
    pub artist: String,
    pub recording_id: String,
    pub track_id: String,
    pub isrc: Option<String>,
}

/// What to do with the gap in front of a track.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Gap {
    /// At the end of the track before, as on every player. In front of track 1: a file of
    /// its own if there is sound in it.
    #[default]
    Auto,
    Drop,
    /// At the start of its own track.
    Prepend,
    /// A file of its own.
    Separate,
}

impl Gap {
    pub const ALL: [Self; 4] = [Self::Auto, Self::Drop, Self::Prepend, Self::Separate];

    pub fn label(self, is_first: bool) -> &'static str {
        match self {
            Self::Auto if is_first => "Keep if not silent",
            Self::Auto => "In track before",
            Self::Drop => "Leave out",
            Self::Prepend => "In this track",
            Self::Separate => "Own file",
        }
    }
}
