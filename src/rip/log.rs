//! The log: what was done, and how sure the result is. It ends with a SHA-256 of
//! everything above, which any tool can check.

use super::job::{Kind, Outcome, Plan, Report, TrackReport, Verdict};
use super::read::{Doubt, Mode};
use crate::disc::{length, msf};
use crate::net::{Found, accuraterip::Match};
use sha2::{Digest as _, Sha256};
use std::fmt::Write as _;
use std::time::{SystemTime, UNIX_EPOCH};

const SEAL: &str = "SHA-256 of the text above: ";
/// More positions than this do not help anyone.
const POSITIONS: usize = 50;

/// `2026-01-31 12:00:00 UTC`
fn date(time: SystemTime) -> String {
    let seconds = time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (days, time) = (seconds / 86_400, seconds % 86_400);
    // Counted in years that start in March, so that leap days come last.
    let z = days + 719_468;
    let (era, day) = (z / 146_097, z % 146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let day = day - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    let year = year + era * 400 + u64::from(month <= 2);
    let (h, m, s) = (time / 3600, time / 60 % 60, time % 60);
    format!("{year}-{month:02}-{day:02} {h:02}:{m:02}:{s:02} UTC")
}

fn yes(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

pub fn verdict(verdict: Verdict) -> &'static str {
    match verdict {
        Verdict::Confirmed => "Confirmed by other rips",
        Verdict::Consistent => "Read twice with the same result",
        Verdict::Once => "Read once without errors",
        Verdict::Copied => "Copied from the image",
        Verdict::Doubtful => "NOT CERTAIN",
    }
}

fn database<T>(found: &Found<T>) -> String {
    match found {
        Found::NotAsked => "not asked".into(),
        Found::Yes(_) => "disc found".into(),
        Found::No => "disc not in the database".into(),
        Found::Failed(problem) => format!("NO ANSWER, {problem}"),
    }
}

pub fn accuraterip(found: Match) -> String {
    match found {
        Match::Exact {
            confidence,
            version,
        } => format!("matches {confidence} others (version {version})"),
        Match::Shifted {
            confidence,
            samples,
        } => {
            format!("matches {confidence} others of another pressing ({samples:+} samples)")
        }
        Match::Different { known } => format!("NO MATCH with {known} others"),
        Match::Unknown => "track not in the database".into(),
    }
}

fn track(out: &mut String, plan: &Plan, report: &TrackReport) -> std::fmt::Result {
    let track = &plan.disc.toc.tracks[report.index];
    match report.kind {
        Kind::Track => writeln!(out, "Track {:02}", track.number)?,
        Kind::Gap => writeln!(out, "Gap in front of track {:02}", track.number)?,
    }
    for file in &report.files {
        writeln!(out, "  File:         {}", file.display())?;
    }
    writeln!(
        out,
        "  Result:       {}",
        verdict(report.verdict(plan.disc.is_drive))
    )?;
    writeln!(out, "  CRC32:        {:08X}", report.crc)?;
    if report.kind == Kind::Track {
        writeln!(
            out,
            "  AccurateRip:  v1 {:08X}, v2 {:08X}",
            report.sums.v1, report.sums.v2
        )?;
        if let Some(found) = report.accuraterip {
            writeln!(out, "                {}", accuraterip(found))?;
        }
        if let Some(found) = report.ctdb {
            writeln!(
                out,
                "  CUETools DB:  matches {} of {} others",
                found.confidence, found.total
            )?;
        }
    }
    if plan.disc.is_drive {
        writeln!(
            out,
            "  Reads:        {} of everything, {} sectors repaired",
            report.passes, report.repaired
        )?;
    }
    if !report.doubts.is_empty() {
        writeln!(out, "  Doubtful:     {} sectors", report.doubts.len())?;
        for (sector, doubt) in report.doubts.iter().take(POSITIONS) {
            let what = match doubt {
                Doubt::Unsure => "different results",
                Doubt::Unreadable => "UNREADABLE, silence was put in",
            };
            writeln!(out, "                {} {what}", msf(*sector))?;
        }
        if report.doubts.len() > POSITIONS {
            writeln!(
                out,
                "                and {} more",
                report.doubts.len() - POSITIONS
            )?;
        }
    }
    if report.filled > 0 {
        writeln!(
            out,
            "  Filled up:    {} samples beyond the end of the disc, with silence",
            report.filled
        )?;
    }
    if track.pre_emphasis {
        let how = if plan.output.correct_emphasis {
            "corrected in all files"
        } else {
            "corrected only in lossy files"
        };
        writeln!(out, "  Pre-emphasis: yes, {how}")?;
    }
    if report.hdcd == Some(true) {
        writeln!(out, "  HDCD:         found, not decoded")?;
    }
    if let Some(gain) = report.gain {
        writeln!(
            out,
            "  Loudness:     {:.2} LUFS, gain {:+.2} dB, true peak {:.6}",
            gain.lufs,
            gain.decibels(),
            gain.peak
        )?;
    }
    writeln!(out)
}

/// A summary in one line, without a claim that is not true.
pub fn summary(plan: &Plan, report: &Report) -> String {
    let wanted = plan.disc.toc.audio().filter(|&i| plan.selected[i]).count();
    let tracks = || report.tracks.iter().filter(|t| t.kind == Kind::Track);
    let count = |wanted: Verdict| {
        tracks()
            .filter(|t| t.verdict(plan.disc.is_drive) == wanted)
            .count()
    };
    let doubtful = report
        .tracks
        .iter()
        .filter(|t| !t.doubts.is_empty())
        .count();
    let done = tracks().count();
    let state = match &report.outcome {
        Outcome::Running => format!("Not finished: {done} of {wanted} tracks so far"),
        Outcome::Cancelled => format!("Stopped by the user after {done} of {wanted} tracks"),
        Outcome::Failed(problem) => format!("FAILED after {done} of {wanted} tracks: {problem}"),
        Outcome::Finished => format!("{done} of {wanted} tracks ripped"),
    };
    let confirmed = count(Verdict::Confirmed);
    let mut text = format!(
        "{}; {confirmed} confirmed by other rips",
        state.trim_end_matches('.')
    );
    if doubtful > 0 {
        let _ = write!(text, "; {doubtful} WITH DOUBTFUL SECTORS");
    } else if done > 0 {
        text += "; no doubtful sectors";
    }
    text + "."
}

fn body(plan: &Plan, report: &Report) -> Result<String, std::fmt::Error> {
    let mut out = String::new();
    let (disc, read, album) = (&plan.disc, &plan.read, &plan.album);
    writeln!(out, "ripflac {}", env!("CARGO_PKG_VERSION"))?;
    writeln!(out, "Started {}\n", date(report.started))?;
    writeln!(out, "Artist:         {}", album.artist)?;
    writeln!(out, "Album:          {}", album.title)?;
    if let Some(id) = disc.toc.disc_id() {
        writeln!(out, "Disc ID:        {id}")?;
    }
    if !album.release_id.is_empty() {
        writeln!(
            out,
            "Release:        https://musicbrainz.org/release/{}",
            album.release_id
        )?;
    }
    if let Some(catalog) = &disc.catalog {
        writeln!(out, "Barcode:        {catalog}")?;
    }
    writeln!(out)?;
    if disc.is_drive {
        let mode = match read.mode {
            Mode::Fast => "fast, everything once",
            Mode::Secure => "secure, twice unless confirmed by AccurateRip",
            Mode::Paranoid => "paranoid, always twice",
        };
        writeln!(out, "Drive:          {}", disc.name)?;
        writeln!(out, "Offset:         {:+} samples", read.offset)?;
        writeln!(out, "Overread:       {}", yes(read.overread))?;
        writeln!(out, "Mode:           {mode}")?;
        writeln!(
            out,
            "Doubtful ones:  read up to {} times, until {} agree",
            read.retries, read.agree
        )?;
        writeln!(out, "C2 errors used: {}", yes(read.use_c2))?;
        writeln!(out, "Cache avoided:  {} sectors", read.cache)?;
    } else {
        writeln!(out, "Image:          {}", disc.name)?;
    }
    let formats: Vec<&str> = plan.output.formats.iter().map(|f| f.name()).collect();
    writeln!(out, "Formats:        {}", formats.join(", "))?;
    writeln!(out, "AccurateRip:    {}", database(&plan.accuraterip))?;
    writeln!(out, "CUETools DB:    {}\n", database(&plan.ctdb))?;

    writeln!(out, "Track     Start   Length      Gap  ISRC")?;
    for (i, track) in disc.toc.tracks.iter().enumerate() {
        let gap = disc.gaps[i].map_or_else(|| "-".into(), |gap| msf(track.start - gap));
        let isrc = if track.is_data {
            "data"
        } else {
            plan.names[i].isrc.as_deref().unwrap_or("-")
        };
        writeln!(
            out,
            "   {:02}  {} {} {gap:>8}  {isrc}",
            track.number,
            msf(track.start),
            msf(disc.toc.sectors(i))
        )?;
    }
    writeln!(out)?;
    for report in &report.tracks {
        track(&mut out, plan, report)?;
    }
    if let Some(gain) = report.album_gain {
        writeln!(
            out,
            "Album loudness: {:.2} LUFS, gain {:+.2} dB\n",
            gain.lufs,
            gain.decibels()
        )?;
    }
    for note in &report.notes {
        writeln!(out, "Note: {note}")?;
    }
    if !report.notes.is_empty() {
        writeln!(out)?;
    }
    writeln!(out, "{}", summary(plan, report))?;
    // Length of the audio, for a quick look.
    let sectors = disc.toc.audio().map(|i| disc.toc.sectors(i)).sum();
    writeln!(out, "Audio on the disc: {}\n", length(sectors))?;
    Ok(out)
}

pub fn write(plan: &Plan, report: &Report) -> String {
    // Writing to a string cannot fail.
    seal(body(plan, report).unwrap_or_default())
}

fn hash(text: &str) -> String {
    Sha256::digest(text)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn seal(text: String) -> String {
    let hash = hash(&text);
    format!("{text}{SEAL}{hash}\n")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seal {
    Intact,
    Changed,
    /// Not a log of this program.
    Missing,
}

pub fn verify(text: &str) -> Seal {
    match text.rsplit_once(SEAL) {
        None => Seal::Missing,
        Some((body, end)) if end.strip_suffix('\n') == Some(&hash(body)) => Seal::Intact,
        Some(_) => Seal::Changed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn dates_are_right() {
        for (seconds, expected) in [
            (0, "1970-01-01 00:00:00 UTC"),
            (951_782_399, "2000-02-28 23:59:59 UTC"),
            (951_782_400, "2000-02-29 00:00:00 UTC"),
            (1_798_675_200, "2026-12-31 00:00:00 UTC"),
            (4_107_542_400, "2100-03-01 00:00:00 UTC"),
        ] {
            assert_eq!(date(UNIX_EPOCH + Duration::from_secs(seconds)), expected);
        }
    }

    #[test]
    fn every_change_breaks_the_seal() {
        let log = seal("Track 01\nż\n".into());
        assert_eq!(verify(&log), Seal::Intact);
        assert_eq!(verify(&log.replace("01", "02")), Seal::Changed);
        assert_eq!(verify(&format!("{log}more")), Seal::Changed);
        assert_eq!(verify(&format!("more{log}")), Seal::Changed);
        assert_eq!(verify("Exact Audio Copy"), Seal::Missing);
        // As promised, `sha256sum` agrees.
        let hash = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(seal("abc".into()), format!("abc{SEAL}{hash}\n"));
    }
}
