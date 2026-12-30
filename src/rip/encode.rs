//! Writes audio files with ffmpeg, and proves that they hold what was read.

use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{self, BufWriter, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Flac,
    WavPack,
    Alac,
    Wav,
    Mp3,
    Opus,
}

impl Format {
    pub const ALL: [Self; 6] = [
        Self::Flac,
        Self::WavPack,
        Self::Alac,
        Self::Wav,
        Self::Mp3,
        Self::Opus,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Flac => "FLAC",
            Self::WavPack => "WavPack",
            Self::Alac => "ALAC",
            Self::Wav => "WAV",
            Self::Mp3 => "MP3",
            Self::Opus => "Opus",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Flac => "flac",
            Self::WavPack => "wv",
            Self::Alac => "m4a",
            Self::Wav => "wav",
            Self::Mp3 => "mp3",
            Self::Opus => "opus",
        }
    }

    pub fn is_lossless(self) -> bool {
        !matches!(self, Self::Mp3 | Self::Opus)
    }

    /// The file format and codec for ffmpeg.
    fn ffmpeg(self) -> (&'static str, &'static str) {
        match self {
            Self::Flac => ("flac", "flac"),
            Self::WavPack => ("wv", "wavpack"),
            Self::Alac => ("ipod", "alac"),
            Self::Wav => ("wav", "pcm_s16le"),
            Self::Mp3 => ("mp3", "libmp3lame"),
            Self::Opus => ("opus", "libopus"),
        }
    }
}

/// Stereo audio at 44.1 kHz.
#[derive(Clone, Copy)]
pub struct Pcm<'a> {
    pub data: &'a [u8],
    /// 16 or 24.
    pub bits: u16,
}

/// Enough to tell whether two pieces of audio are the same.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fingerprint {
    crc: u32,
    bytes: u64,
}

impl Pcm<'_> {
    pub fn fingerprint(&self) -> Fingerprint {
        Fingerprint {
            crc: crc32fast::hash(self.data),
            bytes: self.data.len() as u64,
        }
    }

    fn sample_format(bits: u16) -> &'static str {
        if bits == 24 { "s24le" } else { "s16le" }
    }
}

/// Kilobits per second of the lossy formats.
#[derive(Clone, Copy, Debug)]
pub struct Bitrates {
    /// 0 is the best variable bitrate (V0).
    pub mp3: u32,
    pub opus: u32,
}

fn ffmpeg() -> Command {
    let mut command = Command::new("ffmpeg");
    command.args(["-hide_banner", "-nostdin", "-xerror"]);
    command
}

fn describe(e: &io::Error) -> String {
    if e.kind() == io::ErrorKind::NotFound {
        return "ffmpeg is not installed.".into();
    }
    format!("ffmpeg cannot be started: {e}")
}

/// Which of the formats this computer cannot write.
pub fn missing() -> Result<Vec<Format>, String> {
    let output = ffmpeg()
        .args(["-v", "error", "-encoders"])
        .output()
        .map_err(|e| describe(&e))?;
    let list = String::from_utf8_lossy(&output.stdout);
    let has = |codec: &str| {
        list.lines()
            .any(|l| l.split_whitespace().nth(1) == Some(codec))
    };
    Ok(Format::ALL
        .into_iter()
        .filter(|f| !has(f.ffmpeg().1))
        .collect())
}

/// Runs ffmpeg with `input`, gives its output to `read`, and returns its messages.
fn run(
    command: &mut Command,
    input: &[u8],
    read: impl FnOnce(&mut dyn Read) -> io::Result<()>,
) -> Result<String, String> {
    let mut child = command
        .stdin(if input.is_empty() {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| describe(&e))?;
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    // All three at once, or ffmpeg waits for one while this waits for another.
    let (messages, result) = std::thread::scope(|scope| {
        scope.spawn(move || {
            if let Some(mut stdin) = stdin {
                // If ffmpeg stops reading, its messages say why.
                let _ = stdin.write_all(input);
            }
        });
        let messages = scope.spawn(move || {
            let mut text = Vec::new();
            if let Some(mut stderr) = stderr {
                let _ = stderr.read_to_end(&mut text);
            }
            String::from_utf8_lossy(&text).into_owned()
        });
        let result = stdout.map_or(Ok(()), |mut stdout| read(&mut stdout));
        (messages.join().unwrap_or_default(), result)
    });
    let status = child.wait().map_err(|e| e.to_string())?;
    if !status.success() {
        let last = messages.trim().lines().last().unwrap_or("no reason given");
        return Err(format!("ffmpeg failed: {last}"));
    }
    result.map_err(|e| format!("the output of ffmpeg broke off: {e}"))?;
    Ok(messages)
}

fn nothing(output: &mut dyn Read) -> io::Result<()> {
    io::copy(output, &mut io::sink()).map(drop)
}

fn write_wav(path: &Path, pcm: Pcm) -> io::Result<()> {
    let too_long = || io::Error::new(io::ErrorKind::InvalidInput, "too long for a WAV file");
    let bytes = u32::try_from(pcm.data.len()).map_err(|_| too_long())?;
    let size = bytes.checked_add(36 + 1).ok_or_else(too_long)?;
    let frame = pcm.bits / 8 * 2;
    let mut file = BufWriter::new(File::create(path)?);
    file.write_all(b"RIFF")?;
    file.write_all(&(size - 1 + bytes % 2).to_le_bytes())?;
    file.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x02\0")?;
    file.write_all(&44_100u32.to_le_bytes())?;
    file.write_all(&(44_100 * u32::from(frame)).to_le_bytes())?;
    file.write_all(&frame.to_le_bytes())?;
    file.write_all(&pcm.bits.to_le_bytes())?;
    file.write_all(b"data")?;
    file.write_all(&bytes.to_le_bytes())?;
    file.write_all(pcm.data)?;
    if bytes % 2 == 1 {
        file.write_all(&[0])?;
    }
    file.flush()
}

/// Writes a new file without tags.
pub fn encode(path: &Path, format: Format, pcm: Pcm, bitrates: Bitrates) -> Result<(), String> {
    if format == Format::Wav {
        return write_wav(path, pcm).map_err(|e| format!("Cannot write {}: {e}", path.display()));
    }
    let (container, codec) = format.ffmpeg();
    let mut command = ffmpeg();
    command.args(["-v", "error", "-y", "-f", Pcm::sample_format(pcm.bits)]);
    command.args(["-ar", "44100", "-ac", "2", "-i", "pipe:0"]);
    // No tags of its own, so that the same audio always gives the same file.
    command.args([
        "-map_metadata",
        "-1",
        "-fflags",
        "+bitexact",
        "-flags:a",
        "+bitexact",
    ]);
    command.args(["-c:a", codec]);
    match format {
        Format::Flac => {
            command.args(["-compression_level", "8"]);
            if pcm.bits == 24 {
                command.args(["-sample_fmt", "s32", "-bits_per_raw_sample", "24"]);
            }
        }
        Format::WavPack => {
            command.args(["-compression_level", "2"]);
            if pcm.bits == 24 {
                command.args(["-sample_fmt", "s32p", "-bits_per_raw_sample", "24"]);
            }
        }
        Format::Alac if pcm.bits == 24 => {
            command.args(["-sample_fmt", "s32p", "-bits_per_raw_sample", "24"]);
        }
        Format::Mp3 if bitrates.mp3 == 0 => {
            command.args(["-q:a", "0"]);
        }
        Format::Mp3 => {
            command.arg("-b:a").arg(format!("{}k", bitrates.mp3));
        }
        Format::Opus => {
            command.arg("-b:a").arg(format!("{}k", bitrates.opus));
        }
        Format::Alac | Format::Wav => {}
    }
    // The prefix keeps names with a colon from being taken for a protocol.
    let mut target = std::ffi::OsString::from("file:");
    target.push(path);
    command.args(["-f", container]).arg(target);
    run(&mut command, pcm.data, nothing).map(drop)
}

/// Decodes a finished file and compares it with what was read from the disc.
pub fn verify(path: &Path, format: Format, bits: u16, expected: Fingerprint) -> Result<(), String> {
    let mut source = std::ffi::OsString::from("file:");
    source.push(path);
    let mut command = ffmpeg();
    command.args(["-v", "error", "-i"]).arg(source);
    command.args(["-map", "0:a:0", "-ar", "44100", "-ac", "2"]);
    command.args(["-f", Pcm::sample_format(bits), "pipe:1"]);
    let mut hasher = crc32fast::Hasher::new();
    let mut bytes = 0u64;
    run(&mut command, &[], |output| {
        let mut buffer = vec![0; 1 << 16];
        loop {
            match output.read(&mut buffer)? {
                0 => return Ok(()),
                n => {
                    hasher.update(&buffer[..n]);
                    bytes += n as u64;
                }
            }
        }
    })?;
    let crc = hasher.finalize();
    let is_right = if format.is_lossless() {
        (Fingerprint { crc, bytes }) == expected
    } else {
        // Lossy audio is never the same, but nothing may be missing.
        bytes.abs_diff(expected.bytes) <= 44_100 / 10 * u64::from(bits / 8 * 2)
    };
    if is_right {
        return Ok(());
    }
    Err(format!(
        "The finished {} file does not hold the audio of the disc.",
        format.name()
    ))
}

/// Whether the audio has the hidden HDCD codes.
pub fn has_hdcd(audio: &[u8]) -> Result<bool, String> {
    let mut command = ffmpeg();
    command.args([
        "-v", "info", "-nostats", "-f", "s16le", "-ar", "44100", "-ac", "2",
    ]);
    command.args(["-i", "pipe:0", "-af", "hdcd", "-c:a", "pcm_s24le"]);
    command.args(["-f", "null", "-"]);
    Ok(run(&mut command, audio, nothing)?.contains("HDCD detected: yes"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disc::sim::noise;

    const RATES: Bitrates = Bitrates { mp3: 0, opus: 128 };

    #[test]
    fn all_formats_hold_the_same_audio() {
        assert_eq!(missing(), Ok(Vec::new()), "install a full ffmpeg");
        let dir = tempfile::tempdir().unwrap();
        // Odd names, and an odd number of samples.
        let path = dir.path().join("10: 50% – \"zażółć\".part");
        for bits in [16, 24] {
            let data = noise(50_001 * usize::from(bits / 8 * 2), 4);
            let pcm = Pcm { data: &data, bits };
            for format in Format::ALL {
                encode(&path, format, pcm, RATES).unwrap();
                let result = verify(&path, format, bits, pcm.fingerprint());
                assert_eq!(result, Ok(()), "{format:?} {bits}");
            }
        }
    }

    #[test]
    fn notices_every_difference() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a");
        let mut data = noise(400_000, 4);
        encode(
            &path,
            Format::Flac,
            Pcm {
                data: &data,
                bits: 16,
            },
            RATES,
        )
        .unwrap();
        data[200_000] ^= 1;
        let changed = Pcm {
            data: &data,
            bits: 16,
        }
        .fingerprint();
        assert!(verify(&path, Format::Flac, 16, changed).is_err());
        // Half a file, as after a full disk.
        let right = std::fs::read(&path).unwrap();
        std::fs::write(&path, &right[..right.len() / 2]).unwrap();
        data[200_000] ^= 1;
        let expected = Pcm {
            data: &data,
            bits: 16,
        }
        .fingerprint();
        assert!(verify(&path, Format::Flac, 16, expected).is_err());
    }

    #[test]
    fn a_full_disk_is_an_error() {
        let data = noise(4_000_000, 4);
        let pcm = Pcm {
            data: &data,
            bits: 16,
        };
        for format in Format::ALL {
            assert!(
                encode(Path::new("/dev/full"), format, pcm, RATES).is_err(),
                "{format:?}"
            );
        }
    }

    #[test]
    fn noise_is_not_hdcd() {
        assert_eq!(has_hdcd(&noise(400_000, 4)), Ok(false));
    }
}
