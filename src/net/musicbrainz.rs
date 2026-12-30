//! Names of albums and tracks from `MusicBrainz`.

use super::Found;
use crate::disc::Toc;
use serde::Deserialize;

/// One edition of an album that fits the disc.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Release {
    pub id: String,
    pub group_id: String,
    pub title: String,
    pub artist: String,
    pub date: String,
    pub country: String,
    pub label: String,
    pub catalog_number: String,
    pub barcode: String,
    /// Tells editions apart, for example "remastered".
    pub comment: String,
    pub disc: u32,
    pub discs: u32,
    pub disc_title: String,
    pub tracks: Vec<Title>,
    /// This very disc is known, not only one of similar length.
    pub is_exact: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Title {
    pub title: String,
    pub artist: String,
    pub recording_id: String,
    pub track_id: String,
}

mod json {
    use super::Deserialize;

    // Nearly everything can be missing or null.
    #[derive(Default, Deserialize)]
    #[serde(rename_all = "kebab-case", default)]
    pub struct Answer {
        pub releases: Vec<Release>,
    }

    #[derive(Default, Deserialize)]
    #[serde(rename_all = "kebab-case", default)]
    pub struct Release {
        pub id: String,
        pub title: String,
        pub date: Option<String>,
        pub country: Option<String>,
        pub barcode: Option<String>,
        pub disambiguation: Option<String>,
        pub artist_credit: Option<Vec<Credit>>,
        pub label_info: Option<Vec<LabelInfo>>,
        pub release_group: Option<Id>,
        pub media: Vec<Medium>,
    }

    #[derive(Default, Deserialize)]
    #[serde(default)]
    pub struct Id {
        pub id: String,
    }

    #[derive(Default, Deserialize)]
    #[serde(default)]
    pub struct Credit {
        pub name: String,
        pub joinphrase: Option<String>,
    }

    #[derive(Default, Deserialize)]
    #[serde(rename_all = "kebab-case", default)]
    pub struct LabelInfo {
        pub catalog_number: Option<String>,
        pub label: Option<Name>,
    }

    #[derive(Default, Deserialize)]
    #[serde(default)]
    pub struct Name {
        pub name: String,
    }

    #[derive(Default, Deserialize)]
    #[serde(rename_all = "kebab-case", default)]
    pub struct Medium {
        pub position: u32,
        pub title: Option<String>,
        pub discs: Option<Vec<Id>>,
        pub tracks: Option<Vec<Track>>,
    }

    #[derive(Default, Deserialize)]
    #[serde(rename_all = "kebab-case", default)]
    pub struct Track {
        pub id: String,
        pub title: String,
        pub artist_credit: Option<Vec<Credit>>,
        pub recording: Option<Id>,
    }
}

fn names(credits: Option<Vec<json::Credit>>) -> String {
    let credits = credits.unwrap_or_default();
    credits
        .into_iter()
        .map(|c| c.name + c.joinphrase.as_deref().unwrap_or(""))
        .collect()
}

/// The disc of the release that is in the drive, or none.
fn pick(release: json::Release, disc_id: &str, tracks: &[usize]) -> Option<Release> {
    let count = |medium: &json::Medium| medium.tracks.as_ref().map_or(0, Vec::len);
    let has_id =
        |medium: &json::Medium| medium.discs.iter().flatten().any(|disc| disc.id == disc_id);
    let discs = release.media.len() as u32;
    let exact = release.media.iter().position(has_id);
    // Without the disc's own number, only one disc may have this many tracks.
    let index = exact.or_else(|| {
        let mut fitting =
            (0..release.media.len()).filter(|&i| tracks.contains(&count(&release.media[i])));
        fitting.next().filter(|_| fitting.next().is_none())
    })?;
    let medium = release.media.into_iter().nth(index)?;
    let label = release
        .label_info
        .unwrap_or_default()
        .into_iter()
        .next()
        .unwrap_or_default();
    let artist = names(release.artist_credit);
    let title = |track: json::Track| Title {
        title: track.title,
        artist: Some(names(track.artist_credit))
            .filter(|a| !a.is_empty())
            .unwrap_or_else(|| artist.clone()),
        recording_id: track.recording.unwrap_or_default().id,
        track_id: track.id,
    };
    Some(Release {
        id: release.id,
        group_id: release.release_group.unwrap_or_default().id,
        title: release.title,
        date: release.date.unwrap_or_default(),
        country: release.country.unwrap_or_default(),
        label: label.label.unwrap_or_default().name,
        catalog_number: label.catalog_number.unwrap_or_default(),
        barcode: release.barcode.unwrap_or_default(),
        comment: release.disambiguation.unwrap_or_default(),
        disc: medium.position,
        discs,
        disc_title: medium.title.unwrap_or_default(),
        tracks: medium
            .tracks
            .unwrap_or_default()
            .into_iter()
            .map(title)
            .collect(),
        is_exact: exact.is_some(),
        artist,
    })
}

/// `tracks`: how many tracks the disc may have in the database.
fn parse(data: &[u8], disc_id: &str, tracks: &[usize]) -> Result<Option<Vec<Release>>, String> {
    let answer: json::Answer = serde_json::from_slice(data)
        .map_err(|e| format!("MusicBrainz sent something unexpected: {e}"))?;
    let releases = answer.releases.into_iter();
    let mut releases: Vec<Release> = releases.filter_map(|r| pick(r, disc_id, tracks)).collect();
    // The surest first, then the oldest; no date goes last.
    releases.sort_by_key(|r| (!r.is_exact, r.date.is_empty(), r.date.clone()));
    Ok((!releases.is_empty()).then_some(releases))
}

pub fn look_up(toc: &Toc) -> Found<Vec<Release>> {
    let (Some(id), Some(query)) = (toc.disc_id(), toc.musicbrainz_query()) else {
        return Found::No;
    };
    // With the track list, discs of nearly the same length are found too.
    let url = format!(
        "https://musicbrainz.org/ws/2/discid/{id}?fmt=json&cdstubs=no&toc={query}\
         &inc=recordings+artist-credits+labels+release-groups"
    );
    let tracks = [toc.audio().count(), toc.tracks.len()];
    Found::from_answer(super::get(&url, 32 << 20), |data| parse(data, &id, &tracks))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANSWER: &str = r#"{"id": "DISC-", "releases": [
      {"id": "similar", "title": "Other", "media": [{"position": 1, "tracks": [{"title": "x"}, {"title": "y"}]}]},
      {"id": "late", "title": "Album", "date": "2010-05", "disambiguation": "remastered",
       "artist-credit": [{"name": "A", "joinphrase": " & "}, {"name": "B"}],
       "label-info": [{"catalog-number": "CAT 1", "label": {"name": "Label"}}],
       "release-group": {"id": "group"}, "barcode": null,
       "media": [
         {"position": 1, "tracks": [{"title": "x"}, {"title": "y"}], "discs": []},
         {"position": 2, "title": "Bonus", "discs": [{"id": "DISC-"}], "tracks": [
           {"id": "t1", "title": "One", "recording": {"id": "r1"}, "artist-credit": [{"name": "C", "joinphrase": ""}]},
           {"id": "t2", "title": "Two"}]}]},
      {"id": "early", "title": "Album", "date": "1999", "media": [{"position": 1, "discs": [{"id": "DISC-"}], "tracks": []}]},
      {"id": "two that fit", "media": [{"tracks": [{}, {}]}, {"tracks": [{}, {}]}]},
      {"id": "wrong length", "media": [{"tracks": [{}]}]}]}"#;

    #[test]
    fn picks_the_disc_in_the_drive() {
        let releases = parse(ANSWER.as_bytes(), "DISC-", &[2, 3]).unwrap().unwrap();
        let ids: Vec<&str> = releases.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["early", "late", "similar"]);
        let late = &releases[1];
        assert_eq!(
            (late.disc, late.discs, late.disc_title.as_str()),
            (2, 2, "Bonus")
        );
        assert_eq!(
            (late.artist.as_str(), late.label.as_str()),
            ("A & B", "Label")
        );
        assert_eq!(
            (late.group_id.as_str(), late.barcode.as_str()),
            ("group", "")
        );
        assert_eq!(
            (
                late.tracks[0].artist.as_str(),
                late.tracks[1].artist.as_str()
            ),
            ("C", "A & B")
        );
        assert_eq!(late.tracks[0].recording_id, "r1");
        assert!(late.is_exact && !releases[2].is_exact);
    }

    #[test]
    fn nothing_fitting_is_not_an_error() {
        assert_eq!(parse(br#"{"releases": []}"#, "x", &[2]), Ok(None));
        assert_eq!(
            parse(br#"{"id": "stub", "title": "?"}"#, "x", &[2]),
            Ok(None)
        );
        assert!(parse(b"<html>", "x", &[2]).is_err());
    }
}
