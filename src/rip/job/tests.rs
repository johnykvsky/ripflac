//! Whole rips. Many of these are mistakes that other rippers make.

use super::*;
use crate::disc::image::Image;
use crate::disc::scan::scan;
use crate::disc::sim::{Fault, Sim};
use crate::net::accuraterip::{Database, Entry, Match};
use crate::rip::read::Mode;
use std::process::Command;

fn options() -> read::Options {
    read::Options {
        mode: Mode::Secure,
        offset: 0,
        overread: false,
        use_c2: true,
        agree: 3,
        retries: 10,
        cache: 0,
        speed: 0,
    }
}

fn plan(device: &mut dyn Device, folder: &Path) -> Plan {
    let disc = scan(device, &AtomicBool::new(false)).unwrap();
    let count = disc.toc.tracks.len();
    Plan {
        album: Album {
            title: "Album".into(),
            artist: "Artist".into(),
            ..Album::default()
        },
        names: (0..count)
            .map(|i| Names {
                title: format!("Title {}", i + 1),
                isrc: disc.isrcs[i].clone(),
                ..Names::default()
            })
            .collect(),
        selected: vec![true; count],
        gaps: vec![Gap::Auto; count],
        cover: None,
        back: None,
        read: options(),
        output: Output {
            folder: folder.to_owned(),
            ..Output::default()
        },
        accuraterip: Found::NotAsked,
        ctdb: Found::NotAsked,
        replace: false,
        notes: Vec::new(),
        disc,
    }
}

fn rip(plan: &Plan, device: &mut dyn Device) -> Report {
    run(plan, device, &AtomicBool::new(false), &mut |_| {})
}

/// Three short tracks; the second has a gap of 20 sectors, the first one of 30.
fn disc() -> Sim {
    let mut sim = Sim::new(&[30, 130, 250], 400);
    sim.gaps = vec![Some(0), Some(110), None];
    sim
}

fn decode(path: &Path) -> Vec<u8> {
    let output = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-f", "s16le", "-"])
        .output()
        .unwrap();
    output.stdout
}

fn listing(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn sectors(sim: &Sim, from: usize, to: usize) -> &[u8] {
    &sim.audio[from * SECTOR..to * SECTOR]
}

#[test]
fn rips_everything_bit_by_bit() {
    let dir = tempfile::tempdir().unwrap();
    let mut sim = disc();
    sim.offset = 6;
    let mut plan = plan(&mut sim, dir.path());
    plan.read.offset = 6;
    let report = rip(&plan, &mut sim);
    assert_eq!(report.outcome, Outcome::Finished);
    let folder = dir.path().join("Artist/Album");
    let expected = [
        "00 - Hidden track.flac",
        "01 - Title 1.flac",
        "02 - Title 2.flac",
        "03 - Title 3.flac",
        "Album.cue",
        "Album.log",
    ];
    assert_eq!(listing(&folder), expected);
    let audio = |name: &str| decode(&folder.join(name));
    assert!(audio(expected[0]) == sectors(&sim, 0, 30));
    assert!(audio(expected[1]) == sectors(&sim, 30, 130));
    assert!(audio(expected[2]) == sectors(&sim, 130, 250));
    // Six samples lie behind the end of the disc.
    let last = audio(expected[3]);
    let end = last.len() - 24;
    assert!(last[..end] == sectors(&sim, 250, 400)[..end] && last[end..] == [0; 24]);
    assert_eq!(report.tracks[3].filled, 6);
    assert!(report.album_gain.is_some());
    let log = fs::read_to_string(folder.join("Album.log")).unwrap();
    assert_eq!(log::verify(&log), log::Seal::Intact);
    assert!(
        log.contains("3 of 3 tracks ripped; 0 confirmed by other rips; no doubtful sectors."),
        "{log}"
    );
    // Others may enter the folder.
    use std::os::unix::fs::PermissionsExt as _;
    let probe = dir.path().join("probe");
    fs::create_dir(&probe).unwrap();
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode();
    assert_eq!(mode(&folder), mode(&probe));
}

#[test]
fn gaps_go_where_they_should() {
    let dir = tempfile::tempdir().unwrap();
    let mut sim = disc();
    let base = plan(&mut sim, dir.path());
    // First and second gap; which sectors the files have then.
    let cases = [
        (
            Gap::Drop,
            Gap::Drop,
            vec![(30, 110), (130, 250), (250, 400)],
        ),
        (
            Gap::Prepend,
            Gap::Prepend,
            vec![(0, 110), (110, 250), (250, 400)],
        ),
        (
            Gap::Separate,
            Gap::Separate,
            vec![(0, 30), (30, 110), (110, 130), (130, 250), (250, 400)],
        ),
        (
            Gap::Auto,
            Gap::Auto,
            vec![(0, 30), (30, 130), (130, 250), (250, 400)],
        ),
    ];
    for (n, (first, second, expected)) in cases.into_iter().enumerate() {
        let mut plan = base.clone();
        plan.album.title = format!("Album {n}");
        plan.gaps = vec![first, second, Gap::Auto];
        let report = rip(&plan, &mut sim);
        assert_eq!(report.outcome, Outcome::Finished);
        let files: Vec<&PathBuf> = report.tracks.iter().flat_map(|t| &t.files).collect();
        assert_eq!(files.len(), expected.len());
        for (file, (from, to)) in files.into_iter().zip(expected) {
            assert!(
                decode(file) == sectors(&sim, from, to),
                "{first:?} {}",
                file.display()
            );
        }
        // Checksums are those of the track, wherever the gap went.
        let crc = |t: &TrackReport| (t.kind == Kind::Track).then_some(t.crc);
        let crcs: Vec<u32> = report.tracks.iter().filter_map(crc).collect();
        assert_eq!(crcs[0], checksum::crc(sectors(&sim, 30, 130)));
        let cue = fs::read_to_string(report.folders[0].join(format!("Album {n}.cue"))).unwrap();
        let indexes: Vec<&str> = cue
            .lines()
            .map(str::trim)
            .filter(|l| l.contains("INDEX 00") || l.starts_with("PREGAP"))
            .collect();
        let expected = match second {
            Gap::Drop => ["PREGAP 00:00:30", "PREGAP 00:00:20"],
            Gap::Auto => ["INDEX 00 00:00:00", "INDEX 00 00:01:05"],
            _ => ["INDEX 00 00:00:00"; 2],
        };
        assert_eq!(indexes, expected, "{cue}");
    }
}

/// The gap of a track whose neighbour is left out.
#[test]
fn single_tracks_can_have_their_gap() {
    let dir = tempfile::tempdir().unwrap();
    let mut sim = disc();
    let mut plan = plan(&mut sim, dir.path());
    plan.selected = vec![false, true, false];
    plan.gaps[1] = Gap::Prepend;
    let report = rip(&plan, &mut sim);
    assert_eq!(report.outcome, Outcome::Finished);
    assert_eq!(
        listing(&report.folders[0]),
        ["02 - Title 2.flac", "Album.log"]
    );
    assert!(decode(&report.tracks[0].files[0]) == sectors(&sim, 110, 250));
    assert_eq!(report.album_gain, None, "not the whole album");
}

#[test]
fn silent_gaps_are_no_hidden_tracks() {
    let dir = tempfile::tempdir().unwrap();
    let mut sim = disc();
    sim.audio[..30 * SECTOR].fill(0);
    let plan = plan(&mut sim, dir.path());
    let report = rip(&plan, &mut sim);
    assert_eq!(report.tracks.len(), 3);
    assert!(report.notes[0].contains("silent"));
    let cue = fs::read_to_string(report.folders[0].join("Album.cue")).unwrap();
    assert!(cue.contains("PREGAP 00:00:30"));
}

/// Damage must show in the result, in the log and in the summary.
#[test]
fn never_hides_damage() {
    let dir = tempfile::tempdir().unwrap();
    let mut sim = disc();
    sim.offset = 6;
    sim.faults = [(150, Fault::Error(999)), (160, Fault::Wrong(1))].into();
    let mut plan = plan(&mut sim, dir.path());
    plan.read.offset = 6;
    let report = rip(&plan, &mut sim);
    assert_eq!(report.outcome, Outcome::Finished);
    let track = &report.tracks[2];
    // Six samples of the drive's sector 150 belong to sector 149 of the disc.
    assert_eq!(
        (track.doubts.as_slice(), track.repaired),
        ([(19, Doubt::Unreadable)].as_slice(), 1)
    );
    assert_eq!(track.verdict(true), Verdict::Doubtful);
    let log = fs::read_to_string(report.folders[0].join("Album.log")).unwrap();
    assert!(log.contains("00:00:19 UNREADABLE"), "{log}");
    assert!(log.contains("1 WITH DOUBTFUL SECTORS"), "{log}");
}

#[test]
fn keeps_finished_tracks_when_the_disc_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let mut sim = disc();
    sim.faults = [(300, Fault::Gone)].into();
    let plan = plan(&mut sim, dir.path());
    let report = rip(&plan, &mut sim);
    assert_eq!(report.outcome, Outcome::Failed("no disc".into()));
    let folder = &report.folders[0];
    // No CUE sheet for half a disc, and no unfinished files.
    let expected = [
        "00 - Hidden track.flac",
        "01 - Title 1.flac",
        "02 - Title 2.flac",
        "Album.log",
    ];
    assert_eq!(listing(folder), expected);
    assert!(decode(&folder.join(expected[2])) == sectors(&sim, 130, 250));
    let log = fs::read_to_string(folder.join("Album.log")).unwrap();
    assert!(log.contains("FAILED after 2 of 3 tracks: no disc"), "{log}");
}

/// Stopping a second rip must not damage the first one.
#[test]
fn leaves_old_files_alone() {
    let dir = tempfile::tempdir().unwrap();
    let mut sim = disc();
    let mut plan = plan(&mut sim, dir.path());
    let first = rip(&plan, &mut sim);
    let folder = &first.folders[0];
    let content = |name: &str| fs::read(folder.join(name)).unwrap();
    let old = content("01 - Title 1.flac");

    let refused = rip(&plan, &mut sim);
    assert!(
        matches!(refused.outcome, Outcome::Failed(problem) if problem.contains("already exists"))
    );
    assert_eq!(plan.check().unwrap().len(), 5);

    plan.replace = true;
    let cancel = AtomicBool::new(false);
    let report = run(&plan, &mut sim, &cancel, &mut |event| {
        if matches!(event, Event::Step(0, "Encoding")) {
            cancel.store(true, Relaxed);
        }
    });
    assert_eq!(report.outcome, Outcome::Cancelled);
    assert!(content("01 - Title 1.flac") == old);
    assert!(!listing(folder).iter().any(|name| name.ends_with(".part")));
    // The log of the first rip is still there too.
    assert!(content("Album.log") != content("Album (2).log"));
    assert_eq!(rip(&plan, &mut sim).outcome, Outcome::Finished);
}

#[test]
fn finds_problems_before_reading() {
    let dir = tempfile::tempdir().unwrap();
    let mut sim = disc();
    let base = plan(&mut sim, dir.path());
    let failure = |change: &dyn Fn(&mut Plan)| {
        let mut plan = base.clone();
        change(&mut plan);
        plan.check().unwrap_err()
    };
    let same = failure(&|p| p.output.file_name = "{artist}".into());
    assert!(same.contains("Two files"), "{same}");
    assert!(failure(&|p| p.output.formats.clear()).contains("format"));
    assert!(failure(&|p| p.selected.fill(false)).contains("track"));
    assert!(failure(&|p| p.output.folder = "Music".into()).contains("full path"));
    assert!(failure(&|p| p.output.folder_name = "{alb}".into()).contains("{alb}"));
    let full = failure(&|p| {
        p.disc.toc.leadout = i32::MAX;
        p.output.folder = "/dev/shm".into();
        p.output.formats = vec![Format::Flac; 3000];
    });
    assert!(full.contains("not enough space"), "{full}");
    // Nothing was created.
    assert!(listing(dir.path()).is_empty());
    let mut plan = base.clone();
    plan.output.folder = "/proc/ripflac".into();
    assert!(matches!(rip(&plan, &mut sim).outcome, Outcome::Failed(_)));
}

#[test]
fn asks_the_databases_before_reading_twice() {
    let dir = tempfile::tempdir().unwrap();
    let mut sim = disc();
    let mut plan = plan(&mut sim, dir.path());
    let entry = |from: usize, to: usize, place: Place, confidence| {
        let sums = checksum::accuraterip(sectors(&sim, from, to), place);
        Entry {
            confidence,
            crc: sums.v2,
            probe: 0,
        }
    };
    let first = Place {
        is_first: true,
        is_last: false,
    };
    let last = Place {
        is_first: false,
        is_last: true,
    };
    plan.accuraterip = Found::Yes(Database(vec![
        vec![entry(30, 130, first, 20)],
        vec![entry(130, 250, Place::default(), 1)],
        vec![entry(250, 399, last, 7)],
    ]));
    let report = rip(&plan, &mut sim);
    let tracks: Vec<_> = report.tracks[1..]
        .iter()
        .map(|t| (t.passes, t.accuraterip.unwrap()))
        .collect();
    let expected = [
        (
            1,
            Match::Exact {
                confidence: 20,
                version: 2,
            },
        ),
        // One other could be our own earlier mistake.
        (
            2,
            Match::Exact {
                confidence: 1,
                version: 2,
            },
        ),
        (2, Match::Different { known: 7 }),
    ];
    assert_eq!(tracks, expected);
    // The database does not know the first five sectors: read them more than once.
    assert!(
        sim.physical_reads[&30] >= 3 && sim.physical_reads[&60] == 1,
        "{:?}",
        sim.physical_reads[&60]
    );
}

#[test]
fn a_wrong_offset_is_explained() {
    let dir = tempfile::tempdir().unwrap();
    let mut sim = disc();
    sim.offset = 48;
    let mut plan = plan(&mut sim, dir.path());
    let entry = |from: usize, to: usize, place| {
        let sums = checksum::accuraterip(sectors(&sim, from, to), place);
        vec![Entry {
            confidence: 9,
            crc: sums.v1,
            probe: 0,
        }]
    };
    plan.accuraterip = Found::Yes(Database(vec![
        entry(
            30,
            130,
            Place {
                is_first: true,
                is_last: false,
            },
        ),
        entry(130, 250, Place::default()),
        entry(
            250,
            400,
            Place {
                is_first: false,
                is_last: true,
            },
        ),
    ]));
    let report = rip(&plan, &mut sim);
    let note = report.notes.last().unwrap();
    assert!(
        note.contains("+48 samples") && note.contains("should be +48"),
        "{note}"
    );
}

/// Emphasised audio stays as it is where the CUE sheet can say so, and is corrected
/// where nothing would tell the player.
#[test]
fn corrects_emphasis_only_where_it_must() {
    let dir = tempfile::tempdir().unwrap();
    let mut sim = disc();
    let mut plan = plan(&mut sim, dir.path());
    plan.disc.toc.tracks[1].pre_emphasis = true;
    plan.output.formats = vec![Format::Flac, Format::Mp3, Format::Opus];
    let report = rip(&plan, &mut sim);
    assert_eq!(report.outcome, Outcome::Finished);
    let folder = dir.path().join("Artist/Album");
    assert_eq!(listing(&folder), ["FLAC", "MP3", "Opus"]);
    assert!(decode(&folder.join("FLAC/02 - Title 2.flac")) == sectors(&sim, 130, 250));
    let cue = |format: &str| fs::read_to_string(folder.join(format).join("Album.cue")).unwrap();
    assert_eq!(cue("FLAC").matches("FLAGS PRE").count(), 1);
    assert_eq!(cue("MP3").matches("FLAGS PRE").count(), 0);

    plan.album.title = "Corrected".into();
    plan.output.formats = vec![Format::Flac];
    plan.output.correct_emphasis = true;
    let report = rip(&plan, &mut sim);
    assert_eq!(report.outcome, Outcome::Finished);
    let corrected = decode(&report.tracks[2].files[0]);
    assert!(corrected.len() == 120 * SECTOR && corrected != sectors(&sim, 130, 250));
    assert!(decode(&report.tracks[1].files[0]) == sectors(&sim, 30, 130));
}

/// An image is read once and copied exactly, codes and gaps included.
#[test]
fn rips_images() {
    let dir = tempfile::tempdir().unwrap();
    let audio = crate::disc::sim::noise(300 * SECTOR, 11);
    fs::write(dir.path().join("a.bin"), &audio).unwrap();
    let sheet = "CATALOG 0727701831527\nFILE \"a.bin\" BINARY\n\
        TRACK 01 AUDIO\nISRC USABC1200001\nINDEX 01 00:00:00\n\
        TRACK 02 AUDIO\nISRC USABC1200002\nINDEX 00 00:01:20\nINDEX 01 00:02:00\n";
    let cue = dir.path().join("a.cue");
    fs::write(&cue, sheet).unwrap();
    let mut image = Image::open(&cue).unwrap();
    let mut plan = plan(&mut image, &dir.path().join("out"));
    // Meant for a drive, and wrong for an image.
    plan.read.offset = 667;
    let report = rip(&plan, &mut image);
    assert_eq!(report.outcome, Outcome::Finished);
    let files: Vec<u8> = report
        .tracks
        .iter()
        .flat_map(|t| decode(&t.files[0]))
        .collect();
    assert!(files == audio);
    assert!(
        report
            .tracks
            .iter()
            .all(|t| t.verdict(false) == Verdict::Copied && t.passes == 1)
    );
    let cue = fs::read_to_string(report.folders[0].join("Album.cue")).unwrap();
    for line in [
        "CATALOG 0727701831527",
        "ISRC USABC1200001",
        "ISRC USABC1200002",
        "INDEX 00 00:01:20",
    ] {
        assert!(cue.contains(line), "{line}\n{cue}");
    }
    // The CUE sheet we wrote describes the same disc again.
    let wav = Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", "format_tags"])
        .arg(&report.tracks[1].files[0])
        .output()
        .unwrap();
    let tags = String::from_utf8_lossy(&wav.stdout).to_uppercase();
    assert!(
        tags.contains("ISRC=USABC1200002") && tags.contains("REPLAYGAIN_ALBUM_GAIN"),
        "{tags}"
    );
}

/// Ripping to WAV and opening the new CUE sheet gives the same disc.
#[test]
fn rips_become_the_same_disc_again() {
    let dir = tempfile::tempdir().unwrap();
    let mut sim = disc();
    let mut plan = plan(&mut sim, dir.path());
    plan.output.formats = vec![Format::Wav];
    for (n, gap) in [Gap::Auto, Gap::Separate, Gap::Prepend]
        .into_iter()
        .enumerate()
    {
        plan.album.title = format!("Album {n}");
        plan.gaps = vec![gap; 3];
        let report = rip(&plan, &mut sim);
        let cue = report.folders[0].join(format!("Album {n}.cue"));
        let mut image = Image::open(&cue).unwrap();
        let again = scan(&mut image, &AtomicBool::new(false)).unwrap();
        assert_eq!(
            (&again.toc, &again.gaps),
            (&plan.disc.toc, &plan.disc.gaps),
            "{gap:?}"
        );
        let mut audio = vec![0; 400 * SECTOR];
        image.read(0, &mut audio, None).unwrap();
        assert!(audio == sim.audio, "{gap:?}");
    }
}

/// Run by hand with `--release`: how long a full disc takes, apart from the drive.
#[test]
#[ignore = "takes long and writes much"]
fn a_full_disc_is_fast() {
    let dir = tempfile::tempdir().unwrap();
    let starts: Vec<i32> = (0..14).map(|i| i * 22_500).collect();
    let mut sim = Sim::new(&starts, 315_000);
    let mut plan = plan(&mut sim, dir.path());
    plan.accuraterip = Found::Yes(Database(vec![
        vec![Entry {
            confidence: 9,
            crc: 1,
            probe: 1
        }];
        14
    ]));
    let begin = std::time::Instant::now();
    let report = rip(&plan, &mut sim);
    assert_eq!(report.outcome, Outcome::Finished);
    println!("70 minutes of noise took {:?}", begin.elapsed());
}
