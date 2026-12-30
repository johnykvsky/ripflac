//! Tags and pictures, the same in all formats.

use super::encode::Format;
use super::{Album, Names};
use crate::net::coverart::Picture;
use lofty::config::{ParseOptions, WriteOptions};
use lofty::file::{AudioFile as _, FileType, TaggedFileExt as _};
use lofty::ogg::OpusFile;
use lofty::ogg::tag::VorbisComments;
use lofty::picture::{MimeType, Picture as TagPicture, PictureType};
use lofty::probe::Probe;
use lofty::tag::{ItemKey, Tag, TagExt as _};
use std::fs::OpenOptions;
use std::io::{BufReader, Seek as _};
use std::path::Path;

/// Loudness and highest true peak.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gain {
    pub lufs: f64,
    /// 1.0 is full scale.
    pub peak: f64,
}

impl Gain {
    /// Decibels to reach the reference of `ReplayGain` 2.0.
    pub fn decibels(&self) -> f64 {
        -18.0 - self.lufs
    }

    /// Opus counts from a lower reference, in 1/256 dB (RFC 7845).
    fn r128(&self) -> i16 {
        ((-23.0 - self.lufs) * 256.0)
            .round()
            .clamp(-32768.0, 32767.0) as i16
    }
}

pub struct Tags<'a> {
    pub album: &'a Album,
    pub names: &'a Names,
    /// `None` for gaps, which are no tracks.
    pub number: Option<u8>,
    pub total: usize,
    pub cover: Option<&'a Picture>,
    pub track_gain: Option<Gain>,
    pub album_gain: Option<Gain>,
}

fn file_type(format: Format) -> FileType {
    match format {
        Format::Flac => FileType::Flac,
        Format::WavPack => FileType::WavPack,
        Format::Alac => FileType::Mp4,
        Format::Wav => FileType::Wav,
        Format::Mp3 => FileType::Mpeg,
        Format::Opus => FileType::Opus,
    }
}

fn picture(cover: &Picture) -> TagPicture {
    TagPicture::unchecked(cover.data.clone())
        .pic_type(PictureType::CoverFront)
        .mime_type(if cover.is_png {
            MimeType::Png
        } else {
            MimeType::Jpeg
        })
        .build()
}

/// Replaces all tags of a file.
pub fn write(path: &Path, format: Format, tags: &Tags) -> Result<(), String> {
    let problem =
        |e: &dyn std::fmt::Display| format!("Cannot write the tags of {}: {e}", path.display());
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| problem(&e))?;
    let kind = file_type(format);
    let mut tag = Tag::new(kind.primary_tag_type());
    let (album, names) = (tags.album, tags.names);
    let number = |n: u32| if n == 0 { String::new() } else { n.to_string() };
    let mut items = vec![
        (ItemKey::TrackTitle, names.title.clone()),
        (ItemKey::TrackArtist, names.artist.clone()),
        (ItemKey::AlbumTitle, album.title.clone()),
        (ItemKey::AlbumArtist, album.artist.clone()),
        (ItemKey::RecordingDate, album.date.clone()),
        (ItemKey::Genre, album.genre.clone()),
        (ItemKey::Label, album.label.clone()),
        (ItemKey::CatalogNumber, album.catalog_number.clone()),
        (ItemKey::Barcode, album.barcode.clone()),
        (ItemKey::DiscNumber, number(album.disc)),
        (ItemKey::DiscTotal, number(album.discs)),
        (ItemKey::SetSubtitle, album.disc_title.clone()),
        (ItemKey::OriginalMediaType, "CD".into()),
        (ItemKey::Isrc, names.isrc.clone().unwrap_or_default()),
        (ItemKey::MusicBrainzRecordingId, names.recording_id.clone()),
        (ItemKey::MusicBrainzTrackId, names.track_id.clone()),
        (ItemKey::MusicBrainzReleaseId, album.release_id.clone()),
        (ItemKey::MusicBrainzReleaseGroupId, album.group_id.clone()),
        (
            ItemKey::EncodedBy,
            concat!("riprust ", env!("CARGO_PKG_VERSION")).into(),
        ),
    ];
    if let Some(track) = tags.number {
        items.push((ItemKey::TrackNumber, track.to_string()));
        items.push((ItemKey::TrackTotal, tags.total.to_string()));
    }
    // Opus has its own way, see below.
    if format != Format::Opus {
        for (gain, is_album) in [(tags.track_gain, false), (tags.album_gain, true)] {
            let Some(gain) = gain else { continue };
            let (gain_key, peak_key) = if is_album {
                (ItemKey::ReplayGainAlbumGain, ItemKey::ReplayGainAlbumPeak)
            } else {
                (ItemKey::ReplayGainTrackGain, ItemKey::ReplayGainTrackPeak)
            };
            items.push((gain_key, format!("{:+.2} dB", gain.decibels())));
            items.push((peak_key, format!("{:.6}", gain.peak)));
        }
    }
    for (key, value) in items {
        if !value.is_empty() {
            // Formats without a place for a tag go without.
            tag.insert_text(key, value);
        }
    }
    if let Some(cover) = tags.cover {
        tag.push_picture(picture(cover));
    }
    let options = WriteOptions::default();
    if format == Format::Opus {
        let mut reader = BufReader::new(&mut file);
        let mut opus =
            OpusFile::read_from(&mut reader, ParseOptions::new()).map_err(|e| problem(&e))?;
        let mut comments = VorbisComments::from(tag);
        for (gain, key) in [
            (tags.track_gain, "R128_TRACK_GAIN"),
            (tags.album_gain, "R128_ALBUM_GAIN"),
        ] {
            if let Some(gain) = gain {
                comments.insert(key.into(), gain.r128().to_string());
            }
        }
        opus.set_vorbis_comments(comments);
        file.rewind().map_err(|e| problem(&e))?;
        opus.save_to(&mut file, options).map_err(|e| problem(&e))?;
    } else {
        let mut reader = BufReader::new(&mut file);
        let mut tagged = Probe::with_file_type(&mut reader, kind)
            .read()
            .map_err(|e| problem(&e))?;
        tagged.clear();
        file.rewind().map_err(|e| problem(&e))?;
        tag.save_to(&mut file, options).map_err(|e| problem(&e))?;
    }
    file.sync_all().map_err(|e| problem(&e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disc::sim::noise;
    use crate::rip::encode::{self, Bitrates, Pcm};
    use std::process::Command;

    fn probe(path: &Path) -> String {
        let output = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "format_tags:stream_tags:stream=codec_type",
            ])
            .arg(path)
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap()
    }

    /// Read back by another program, twice written, with the audio still right.
    #[test]
    fn other_programs_read_the_tags() {
        let dir = tempfile::tempdir().unwrap();
        let data = noise(400_000, 8);
        let pcm = Pcm {
            data: &data,
            bits: 16,
        };
        let mut png = Vec::new();
        let image = image::DynamicImage::new_rgb8(4, 4);
        image
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let cover = Picture::new(png).unwrap();
        let album = Album {
            title: "Zażółć".into(),
            artist: "Artist = one".into(),
            date: "1999-02-03".into(),
            disc: 1,
            discs: 2,
            release_id: "aaaaaaaa-0000-4000-8000-000000000000".into(),
            ..Album::default()
        };
        let names = Names {
            title: "Title".into(),
            isrc: Some("USABC1200001".into()),
            ..Names::default()
        };
        for format in encode::Format::ALL {
            let path = dir.path().join(format!("a.{}", format.extension()));
            encode::encode(
                &path,
                format,
                pcm,
                Bitrates {
                    mp3: 320,
                    opus: 128,
                },
            )
            .unwrap();
            let mut tags = Tags {
                album: &album,
                names: &names,
                number: Some(3),
                total: 12,
                cover: Some(&cover),
                track_gain: Some(Gain {
                    lufs: -10.5,
                    peak: 0.98,
                }),
                album_gain: None,
            };
            write(&path, format, &tags).unwrap();
            tags.album_gain = Some(Gain {
                lufs: -9.0,
                peak: 1.01,
            });
            write(&path, format, &tags).unwrap();
            encode::verify(&path, format, 16, pcm.fingerprint()).unwrap();
            let text = probe(&path);
            assert!(
                text.contains("Zażółć") && text.contains("Artist = one"),
                "{format:?} {text}"
            );
            if format == encode::Format::Opus {
                // 12.5 and 14 dB below, not 7.5 and 9.
                assert!(text.contains("R128_TRACK_GAIN=-3200"), "{text}");
                assert!(text.contains("R128_ALBUM_GAIN=-3584"), "{text}");
                assert!(!text.to_lowercase().contains("replaygain"), "{text}");
            } else if format != encode::Format::Wav {
                let text = text.to_lowercase();
                assert!(
                    text.contains("replaygain_track_gain=-7.50 db"),
                    "{format:?} {text}"
                );
                assert!(
                    text.contains("replaygain_album_gain=-9.00 db"),
                    "{format:?} {text}"
                );
                assert_eq!(
                    text.matches("replaygain_album_gain").count(),
                    1,
                    "{format:?}"
                );
            }
        }
    }
}
