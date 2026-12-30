//! Everything a disc says about itself.

use super::device::{Device, Error};
use super::{RATE, Toc, gaps};
use std::sync::atomic::AtomicBool;

#[derive(Clone, Debug, PartialEq)]
pub struct Disc {
    /// The drive, or the image.
    pub name: String,
    pub is_drive: bool,
    pub toc: Toc,
    /// Where the gap in front of each track starts.
    pub gaps: Vec<Option<i32>>,
    pub catalog: Option<String>,
    pub isrcs: Vec<Option<String>>,
}

pub fn scan(device: &mut dyn Device, cancel: &AtomicBool) -> Result<Disc, Error> {
    let mut toc = device.toc()?;
    let gaps = gaps::find(device, &toc, cancel)?;
    for track in toc.tracks.iter_mut().filter(|t| !t.is_data) {
        // Some discs mark pre-emphasis only next to the music, not in the track list.
        if let Ok(Some(position)) = device.position(track.start + RATE) {
            track.pre_emphasis |= position.track == track.number && position.pre_emphasis;
        }
    }
    let mut isrcs: Vec<Option<String>> = toc
        .tracks
        .iter()
        .map(|t| {
            if t.is_data {
                None
            } else {
                device.isrc(t.number)
            }
        })
        .collect();
    // Some drives answer with the code of a neighbour. No two tracks share one.
    let all = isrcs.clone();
    for isrc in &mut isrcs {
        if isrc.is_some() && all.iter().filter(|other| *other == isrc).count() > 1 {
            *isrc = None;
        }
    }
    Ok(Disc {
        name: device.name().to_owned(),
        is_drive: device.is_drive(),
        toc,
        gaps,
        catalog: device.catalog(),
        isrcs,
    })
}
