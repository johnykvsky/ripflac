//! The CUETools database: a second opinion that does not depend on `AccurateRip`.

use super::Found;
use crate::disc::Toc;
use crate::rip::checksum::{self, Place};

#[derive(Clone, Debug, PartialEq)]
struct Entry {
    confidence: u32,
    /// One for each audio track.
    crcs: Vec<u32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Database(Vec<Entry>);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Match {
    /// Rips with the same audio, perhaps shifted by a pressing.
    pub confidence: u32,
    /// All rips of this track.
    pub total: u32,
}

fn parse(data: &[u8], tracks: usize) -> Result<Option<Database>, String> {
    let problem =
        |e: &dyn std::fmt::Display| format!("the CUETools database sent something unexpected: {e}");
    let text = std::str::from_utf8(data).map_err(|e| problem(&e))?;
    let document = roxmltree::Document::parse(text).map_err(|e| problem(&e))?;
    let entries: Vec<Entry> = document
        .descendants()
        .filter(|node| node.has_tag_name(("http://db.cuetools.net/ns/mmd-1.0#", "entry")))
        .filter_map(|node| {
            let crcs = node.attribute("trackcrcs")?.split_whitespace();
            let crcs: Vec<u32> = crcs
                .map(|c| u32::from_str_radix(c, 16))
                .collect::<Result<_, _>>()
                .ok()?;
            let confidence = node.attribute("confidence")?.parse().ok()?;
            // Similar discs with other tracks are in the answer too.
            (crcs.len() == tracks).then_some(Entry { confidence, crcs })
        })
        .collect();
    Ok((!entries.is_empty()).then_some(Database(entries)))
}

pub fn look_up(toc: &Toc) -> Found<Database> {
    let url = format!(
        "http://db.cuetools.net/lookup2.php?version=3&ctdb=1&fuzzy=0&metadata=none&toc={}",
        toc.ctdb_query()
    );
    Found::from_answer(super::get(&url, 8 << 20), |data| {
        parse(data, toc.audio().count())
    })
}

impl Database {
    /// `track` counts audio tracks only, `wide` is the audio with margins, and
    /// `disc_samples` the length of all audio.
    pub fn compare(&self, track: usize, wide: &[u8], place: Place, disc_samples: usize) -> Match {
        let mut matching = vec![false; self.0.len()];
        checksum::ctdb_shifted(wide, place, disc_samples, |_, crc| {
            for (entry, matching) in self.0.iter().zip(&mut matching) {
                *matching |= entry.crcs.get(track) == Some(&crc);
            }
        });
        let sum = |only_matching: bool| {
            let entries = self.0.iter().zip(&matching);
            let counted = entries.filter(|(_, m)| !only_matching || **m);
            counted
                .map(|(e, _)| e.confidence)
                .fold(0u32, u32::saturating_add)
        };
        Match {
            confidence: sum(true),
            total: sum(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disc::SECTOR;
    use crate::disc::sim::noise;
    use crate::rip::checksum::MARGIN;

    #[test]
    fn adds_up_all_pressings_that_match() {
        let wide = noise(70 * SECTOR, 9);
        let crc = |shift: usize| checksum::crc(&wide[(MARGIN + shift) * 4..][..60 * SECTOR]);
        let entry = |confidence, crc| {
            format!(r#"<entry confidence="{confidence}" trackcrcs="00000001 {crc:08x}" npar="8"/>"#)
        };
        let xml = format!(
            r#"<ctdb xmlns="http://db.cuetools.net/ns/mmd-1.0#">{}{}{}<entry confidence="7" trackcrcs="1"/><entry confidence="8"/></ctdb>"#,
            entry(100, crc(0)),
            entry(20, crc(12)),
            entry(3, 5)
        );
        let database = parse(xml.as_bytes(), 2).unwrap().unwrap();
        let found = database.compare(1, &wide, Place::default(), 1_000_000);
        assert_eq!(
            found,
            Match {
                confidence: 120,
                total: 123
            }
        );
    }

    #[test]
    fn tells_empty_answers_from_broken_ones() {
        let empty = br#"<ctdb xmlns="http://db.cuetools.net/ns/mmd-1.0#"></ctdb>"#;
        assert_eq!(parse(empty, 2), Ok(None));
        assert!(parse(b"<ctdb", 2).is_err());
        assert!(parse(&[0xff, 0xfe], 2).is_err());
    }
}
