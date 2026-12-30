//! What the user chooses, and what the app remembers.

use crate::rip::Gap;
use crate::rip::job::Output;
use crate::rip::read::Mode;
use crate::settings::WindowSize;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Look {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Reading {
    pub mode: Mode,
    /// Equal reads that a doubtful sector needs.
    pub agree: u32,
    /// Reads of a doubtful sector at most.
    pub retries: u32,
    /// Times audio speed, 0 for the fastest.
    pub speed: u16,
}

impl Default for Reading {
    fn default() -> Self {
        Self {
            mode: Mode::Secure,
            agree: 3,
            retries: 20,
            speed: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Network {
    pub musicbrainz: bool,
    pub cover_art: bool,
    /// In pixels, 0 for the original.
    pub cover_size: u32,
    pub accuraterip: bool,
    pub ctdb: bool,
}

impl Default for Network {
    fn default() -> Self {
        Self {
            musicbrainz: true,
            cover_art: true,
            cover_size: 1200,
            accuraterip: true,
            ctdb: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DriveConfig {
    /// Samples, `None` until it is known.
    pub offset: Option<i32>,
    /// Sectors the drive remembers, `None` until measured.
    pub cache: Option<usize>,
    pub use_c2: bool,
    pub overread: bool,
}

impl Default for DriveConfig {
    fn default() -> Self {
        Self {
            offset: None,
            cache: None,
            use_c2: true,
            overread: false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub look: Look,
    /// What to do with gaps when a disc is opened.
    pub gap: Gap,
    pub eject: bool,
    pub output: Output,
    pub reading: Reading,
    pub network: Network,
    /// By maker and model.
    pub drives: BTreeMap<String, DriveConfig>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub image_folder: Option<PathBuf>,
    pub window: WindowSize,
}
