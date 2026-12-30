//! Real drives, by sending them MMC commands through the kernel's `SG_IO`.
//!
//! The only module with `unsafe` code.
#![expect(unsafe_code, reason = "ioctl has no safe interface")]

use super::device::{C2, Device, Error, Position, clean_catalog, clean_isrc};
use super::{SECTOR, SESSION_GAP, Toc, Track, gaps};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

const SG_IO: libc::Ioctl = 0x2285;
const CDROM_EJECT: libc::Ioctl = 0x5309;
const CDROM_SELECT_SPEED: libc::Ioctl = 0x5322;
const CDROM_DRIVE_STATUS: libc::Ioctl = 0x5326;
const CDROM_LOCKDOOR: libc::Ioctl = 0x5329;
const CDSL_CURRENT: libc::c_int = i32::MAX;
const DISC_OK: libc::c_int = 4;

const FROM_DEVICE: i32 = -3;
/// A drive that fights with a scratch may take long, but not forever.
const TIMEOUT_MS: u32 = 60_000;

/// `struct sg_io_hdr` of `<scsi/sg.h>`.
#[repr(C)]
struct SgIo {
    interface_id: i32,
    direction: i32,
    command_len: u8,
    max_sense_len: u8,
    iovec_count: u16,
    data_len: u32,
    data: *mut u8,
    command: *const u8,
    sense: *mut u8,
    timeout: u32,
    flags: u32,
    pack_id: i32,
    user: *mut libc::c_void,
    status: u8,
    masked_status: u8,
    message_status: u8,
    sense_written: u8,
    host_status: u16,
    driver_status: u16,
    /// Bytes that were asked for but did not arrive.
    missing: i32,
    duration: u32,
    info: u32,
}

/// A drive the system knows.
#[derive(Clone, Debug, PartialEq)]
pub struct Drive {
    pub path: PathBuf,
    pub name: String,
}

/// All CD drives, by asking the kernel. Does not touch the drives.
pub fn drives() -> Vec<Drive> {
    let folder = Path::new("/sys/class/block");
    let mut drives: Vec<Drive> = fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("sr"))
        .map(|entry| {
            let text = |file: &str| {
                let text = fs::read_to_string(entry.path().join("device").join(file));
                text.unwrap_or_default().trim().to_owned()
            };
            Drive {
                path: Path::new("/dev").join(entry.file_name()),
                name: format!("{} {}", text("vendor"), text("model"))
                    .trim()
                    .to_owned(),
            }
        })
        .collect();
    drives.sort_by(|a, b| a.path.cmp(&b.path));
    drives
}

pub struct SgDrive {
    file: File,
    name: String,
    c2: bool,
}

/// What went wrong, from the sense data of the drive.
fn sense_error(sense: &[u8]) -> Error {
    // Fixed format, or descriptor format.
    let (key, code, detail) = match sense[0] & 0x7f {
        0x70 | 0x71 => (sense[2] & 15, sense[12], sense[13]),
        0x72 | 0x73 => (sense[1] & 15, sense[2], sense[3]),
        _ => return Error::Read("the drive failed without a reason".into()),
    };
    match (key, code) {
        (_, 0x3a) => Error::Gone("There is no disc in the drive.".into()),
        (6, 0x28) => Error::Gone("The disc was changed.".into()),
        (5, _) => Error::Unsupported,
        _ => Error::Read(format!("drive error {key:X}/{code:02X}/{detail:02X}")),
    }
}

impl SgDrive {
    pub fn open(path: &Path) -> Result<Self, String> {
        let problem = |e: io::Error| match e.kind() {
            io::ErrorKind::PermissionDenied => format!(
                "No permission to use {}. Add your user to the group that owns it, usually \"optical\" or \"cdrom\", and log in again.",
                path.display()
            ),
            _ => format!("Cannot open {}: {e}", path.display()),
        };
        // Without O_NONBLOCK, an empty drive cannot be opened. Some commands need
        // write access, but reading works without.
        let open = |write| {
            OpenOptions::new()
                .read(true)
                .write(write)
                .custom_flags(libc::O_NONBLOCK)
                .open(path)
        };
        let file = open(true).or_else(|_| open(false)).map_err(problem)?;
        let mut drive = Self {
            file,
            name: String::new(),
            c2: false,
        };
        let mut inquiry = [0; 36];
        drive
            .command(&[0x12, 0, 0, 0, 36, 0], &mut inquiry)
            .map_err(|_| format!("{} is not a CD drive.", path.display()))?;
        if inquiry[0] & 0x1f != 5 {
            return Err(format!("{} is not a CD drive.", path.display()));
        }
        let text = |range| String::from_utf8_lossy(&inquiry[range]).trim().to_owned();
        drive.name = format!("{} - {} {}", text(8..16), text(16..32), text(32..36));
        // The "CD Read" feature says whether C2 works.
        let mut feature = [0; 16];
        let asked = drive.command(&[0x46, 2, 0, 0x1e, 0, 0, 0, 0, 16, 0], &mut feature);
        drive.c2 = asked.is_ok() && feature[8..10] == [0, 0x1e] && feature[12] & 2 != 0;
        Ok(drive)
    }

    /// Sends a command that returns data. A short answer is an error for audio, see `read`.
    fn command(&mut self, command: &[u8], data: &mut [u8]) -> Result<usize, Error> {
        let mut sense = [0u8; 32];
        let mut request = SgIo {
            interface_id: i32::from(b'S'),
            direction: FROM_DEVICE,
            command_len: command.len() as u8,
            max_sense_len: sense.len() as u8,
            iovec_count: 0,
            data_len: data.len() as u32,
            data: data.as_mut_ptr(),
            command: command.as_ptr(),
            sense: sense.as_mut_ptr(),
            timeout: TIMEOUT_MS,
            flags: 0,
            pack_id: 0,
            user: std::ptr::null_mut(),
            status: 0,
            masked_status: 0,
            message_status: 0,
            sense_written: 0,
            host_status: 0,
            driver_status: 0,
            missing: 0,
            duration: 0,
            info: 0,
        };
        // SAFETY: `request` has the layout of the kernel's struct, and its pointers and
        // lengths describe `command`, `data` and `sense`, which outlive this blocking call.
        let result = unsafe { libc::ioctl(self.file.as_raw_fd(), SG_IO, &raw mut request) };
        if result < 0 {
            let error = io::Error::last_os_error();
            return Err(match error.raw_os_error() {
                Some(libc::ENODEV | libc::ENXIO | libc::ENOMEDIUM) => {
                    Error::Gone(format!("The drive is gone: {error}"))
                }
                Some(libc::EPERM | libc::EINVAL | libc::ENOTTY) => Error::Unsupported,
                _ => Error::Read(error.to_string()),
            });
        }
        if request.status != 0 || request.sense_written > 0 && sense[2] & 15 > 1 {
            return Err(sense_error(&sense));
        }
        if request.host_status != 0 {
            return Err(Error::Read(format!(
                "the drive did not answer in time ({:#x})",
                request.host_status
            )));
        }
        let missing = usize::try_from(request.missing).unwrap_or(0);
        Ok(data.len().saturating_sub(missing))
    }

    /// The drive commands of the kernel need no write access.
    fn simple(&self, request: libc::Ioctl, argument: libc::c_int) -> io::Result<libc::c_int> {
        // SAFETY: these CDROM requests take a plain number, not a pointer.
        let result = unsafe { libc::ioctl(self.file.as_raw_fd(), request, argument) };
        if result < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(result)
    }

    /// `READ CD`. `parts` selects what to return, `sub` the subchannel.
    fn read_cd(
        &mut self,
        lba: i32,
        count: usize,
        parts: u8,
        sub: u8,
        data: &mut [u8],
    ) -> Result<(), Error> {
        let l = lba.to_be_bytes();
        let c = (count as u32).to_be_bytes();
        // Only audio: the drive refuses sectors of data tracks.
        let command = [
            0xbe,
            1 << 2,
            l[0],
            l[1],
            l[2],
            l[3],
            c[1],
            c[2],
            c[3],
            parts,
            sub,
            0,
        ];
        let wanted = data.len();
        if self.command(&command, data)? < wanted {
            return Err(Error::Read("the drive returned too little".into()));
        }
        Ok(())
    }

    /// Lead-out of the first session, if there are more.
    fn first_leadout(&mut self) -> Option<i32> {
        let mut data = vec![0; 4 + 11 * 110];
        let size = (data.len() as u16).to_be_bytes();
        // The full table of contents.
        self.command(&[0x43, 2, 2, 0, 0, 0, 1, size[0], size[1], 0], &mut data)
            .ok()?;
        parse_full_toc(&data)
    }

    fn subchannel(&mut self, format: u8, track: u8) -> Option<Vec<u8>> {
        let mut data = vec![0; 24];
        self.command(&[0x42, 0, 0x40, format, 0, 0, track, 0, 24, 0], &mut data)
            .ok()?;
        // The highest bit says whether a code was found.
        (data[4] == format && data[8] & 0x80 != 0).then_some(data)
    }
}

fn parse_toc(data: &[u8]) -> Option<Toc> {
    let length = usize::from(u16::from_be_bytes([*data.first()?, *data.get(1)?])) + 2;
    let mut toc = Toc {
        tracks: Vec::new(),
        leadout: 0,
        audio_leadout: None,
    };
    for entry in data.get(4..length.min(data.len()))?.as_chunks::<8>().0 {
        let start = i32::from_be_bytes([entry[4], entry[5], entry[6], entry[7]]);
        let control = entry[1] & 15;
        if entry[2] == 0xaa {
            toc.leadout = start;
        } else {
            toc.tracks.push(Track {
                number: entry[2],
                start,
                is_data: control & 4 != 0,
                pre_emphasis: control & 5 == 1,
            });
        }
    }
    Some(toc)
}

fn parse_full_toc(data: &[u8]) -> Option<i32> {
    let length = usize::from(u16::from_be_bytes([*data.first()?, *data.get(1)?])) + 2;
    if *data.get(3)? < 2 {
        return None;
    }
    // Entry 0xA2 of a session is its lead-out.
    let (entries, _) = data.get(4..length.min(data.len()))?.as_chunks::<11>();
    let entry = entries.iter().find(|e| e[0] == 1 && e[3] == 0xa2)?;
    let (minute, second, frame) = (entry[8], entry[9], entry[10]);
    Some((i32::from(minute) * 60 + i32::from(second)) * 75 + i32::from(frame) - 150)
}

impl Drop for SgDrive {
    /// Whatever happens, the disc can be taken out again.
    fn drop(&mut self) {
        self.lock(false);
    }
}

impl Device for SgDrive {
    fn name(&self) -> &str {
        &self.name
    }

    fn is_drive(&self) -> bool {
        true
    }

    fn toc(&mut self) -> Result<Toc, Error> {
        if self
            .simple(CDROM_DRIVE_STATUS, CDSL_CURRENT)
            .is_ok_and(|status| status != DISC_OK)
        {
            return Err(Error::Gone("There is no disc in the drive.".into()));
        }
        let mut data = vec![0; 4 + 8 * 101];
        let size = (data.len() as u16).to_be_bytes();
        let command = [0x43, 0, 0, 0, 0, 0, 0, size[0], size[1], 0];
        // The first command after a disc was put in reports just that.
        if let Err(Error::Gone(_)) = self.command(&command, &mut data) {
            self.command(&command, &mut data)?;
        }
        let toc = parse_toc(&data).ok_or_else(|| Error::Read("the track list is empty".into()))?;
        let mut toc = toc.check().map_err(Error::Read)?;
        let last_audio = toc.audio().next_back().unwrap_or(0);
        if let Some(data) = toc.tracks.get(last_audio + 1) {
            let (start, guess) = (data.start, data.start - SESSION_GAP);
            // On a disc with one session, the audio goes on up to the data.
            let leadout = self.first_leadout();
            toc.audio_leadout = leadout.map(|l| {
                let is_possible = l > toc.tracks[last_audio].start && l <= start;
                if is_possible { l } else { guess }
            });
        }
        Ok(toc)
    }

    fn read(&mut self, lba: i32, audio: &mut [u8], c2: Option<&mut [u8]>) -> Result<(), Error> {
        let count = audio.len() / SECTOR;
        let Some(c2) = c2.filter(|_| self.c2) else {
            return self.read_cd(lba, count, 0x10, 0, audio);
        };
        let mut both = vec![0; count * (SECTOR + C2)];
        self.read_cd(lba, count, 0x12, 0, &mut both)?;
        for (i, sector) in both.as_chunks::<{ SECTOR + C2 }>().0.iter().enumerate() {
            audio[i * SECTOR..(i + 1) * SECTOR].copy_from_slice(&sector[..SECTOR]);
            c2[i * C2..(i + 1) * C2].copy_from_slice(&sector[SECTOR..]);
        }
        Ok(())
    }

    fn has_c2(&self) -> bool {
        self.c2
    }

    fn position(&mut self, lba: i32) -> Result<Option<Position>, Error> {
        // With the audio, because some drives refuse the subchannel alone.
        let mut data = [0; SECTOR + 16];
        self.read_cd(lba, 1, 0x10, 2, &mut data)?;
        Ok(gaps::parse(&data[SECTOR..], lba))
    }

    fn catalog(&mut self) -> Option<String> {
        let data = self.subchannel(2, 0)?;
        clean_catalog(&String::from_utf8_lossy(&data[9..22]))
    }

    fn isrc(&mut self, track: u8) -> Option<String> {
        let data = self.subchannel(3, track)?;
        // Some drives answer for the track they were at.
        (data[6] == track).then_some(())?;
        clean_isrc(&String::from_utf8_lossy(&data[9..21]))
    }

    fn set_speed(&mut self, speed: u16) {
        // Not every drive can. It is a wish, not a need.
        let _ = self.simple(CDROM_SELECT_SPEED, speed.into());
    }

    fn lock(&mut self, locked: bool) {
        // A drive that cannot lock still rips.
        let _ = self.simple(CDROM_LOCKDOOR, locked.into());
    }

    fn eject(&mut self) -> Result<(), Error> {
        self.lock(false);
        self.simple(CDROM_EJECT, 0)
            .map(drop)
            .map_err(|e| Error::Read(format!("Cannot open the drive: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_request_has_the_size_the_kernel_expects() {
        #[cfg(target_pointer_width = "64")]
        assert_eq!(size_of::<SgIo>(), 88);
    }

    #[test]
    fn understands_track_lists() {
        let mut data = vec![0, 26, 1, 2];
        data.extend([0, 0x11, 1, 0, 0, 0, 0, 32]);
        data.extend([0, 0x14, 2, 0, 0, 0, 0x40, 0]);
        data.extend([0, 0x14, 0xaa, 0, 0, 0, 0x80, 0]);
        let toc = parse_toc(&data).unwrap();
        assert_eq!((toc.tracks.len(), toc.leadout), (2, 0x8000));
        assert!(toc.tracks[0].pre_emphasis && toc.tracks[1].is_data);
        assert_eq!(toc.tracks[0].start, 32);
        // Cut off, or lying about its length.
        assert!(parse_toc(&[]).is_none());
        assert!(parse_toc(&[255, 255, 1, 1]).unwrap().tracks.is_empty());
    }

    #[test]
    fn finds_the_end_of_the_first_session() {
        let mut data = vec![0, 24, 1, 2];
        data.extend([1, 0x10, 0, 0xa2, 0, 0, 0, 0, 40, 2, 5]);
        data.extend([2, 0x14, 0, 0xa2, 0, 0, 0, 0, 60, 2, 5]);
        assert_eq!(parse_full_toc(&data), Some(40 * 60 * 75 + 5));
        data[3] = 1;
        assert_eq!(parse_full_toc(&data), None, "one session");
        assert_eq!(parse_full_toc(&[0, 2]), None);
    }

    #[test]
    fn tells_a_missing_disc_from_a_scratch() {
        let sense = |key, code| {
            let mut sense = [0; 32];
            (sense[0], sense[2], sense[12]) = (0x70, key, code);
            sense_error(&sense)
        };
        assert!(matches!(sense(2, 0x3a), Error::Gone(_)));
        assert!(matches!(sense(6, 0x28), Error::Gone(_)));
        assert!(matches!(sense(3, 0x11), Error::Read(_)));
        assert!(matches!(sense(5, 0x20), Error::Unsupported));
    }
}
