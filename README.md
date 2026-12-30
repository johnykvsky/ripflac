# riprust

Rips audio CDs, and proves that the files are right. For people who want every bit of the disc, and
want to know when they did not get it.

[![CI](https://github.com/johnykvsky/riprust/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/johnykvsky/riprust/actions/workflows/ci.yml)
![Version](https://img.shields.io/badge/dynamic/toml?url=https%3A%2F%2Fraw.githubusercontent.com%2Fjohnykvsky%2Friprust%2Fmain%2FCargo.toml&query=%24.package.version&prefix=v&label=version&color=brightgreen)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
![Rust 1.95+](https://img.shields.io/badge/rust-1.95%2B-orange)
![Platform: Linux](https://img.shields.io/badge/platform-Linux-lightgrey)
![GUI: egui](https://img.shields.io/badge/GUI-egui-blue)

![The window while a disc is ripped](screenshot.png)

riprust is inspired by [cyanrip](https://github.com/cyanreg/cyanrip), a command line ripper. It is
written from scratch in Rust, has a window, and
[does some things differently](#what-is-different-from-cyanrip).

## Features

**Reading**

- Its own drive reader, without cdparanoia or libcdio. It corrects the offset of the drive.
- *Secure* mode reads everything twice, unless AccurateRip confirms the first read. Sectors that differ
  are read again, slowly, until enough reads agree. *Fast* and *Paranoid* are there too.
- Uses the C2 errors that drives report, and gets around the drive's cache, which would otherwise
  repeat its own mistakes.
- Every sector that is not certain is listed with its position. Nothing is hidden, and silence is never
  passed off as music.
- Finds the offset of the drive in the AccurateRip list, or measures it with a disc.
- Finds gaps, ISRC, barcode and pre-emphasis on the disc itself.

**Checking**

- Compares with AccurateRip (version 1 and 2) and with the CUETools database, also with other pressings.
- Decodes every finished file and compares it with what was read. Only then does it get its real name.
- Writes a log with a SHA-256 checksum at its end, and can tell if a log was changed.

**Files**

- FLAC, WavPack, ALAC and WAV; MP3 and Opus as extra copies. Several at once, if you like.
- Names from MusicBrainz, with a choice between releases. Covers from the Cover Art Archive, or your own.
- Loudness tags (ReplayGain 2.0, and R128 for Opus) for tracks and album.
- For each gap: keep it in the track before, leave it out, put it in front of its own track, or into a file
  of its own. A hidden track in front of track 1 is found and kept.
- CUE sheet. With WAV files, riprust can open its own CUE sheet and gets the same disc again.
- Pre-emphasis is kept in lossless files and noted in the CUE sheet, or corrected if you want that. Lossy
  files are always corrected. HDCD codes are found and reported, never decoded.
- File and folder names from templates, with an example that changes while you type.

## What is different from cyanrip

- **Errors are never silent.** Missing or doubtful sectors, a full disk and a server that does not answer
  are all shown in the window and in the log.
- **Your files are safe.** New files have a temporary name until they are checked, and old ones are only
  replaced after a question.
- **It does not hang.** Every retry and every request has a limit, and Stop works after the current read.
- **It gets more out of the drive.** Gaps are read from the disc itself, and C2 errors are used if the
  drive has them.
- **Tags and CUE sheets are complete.** Gaps and ISRC codes belong to the right track, and loudness is
  measured on exactly what is saved.
- **The sound is left alone.** Pre-emphasis is only corrected in lossless files if you ask for it.

## Requirements

- Linux with X11 or Wayland
- `ffmpeg` in the `PATH`. It encodes and decodes the files. For MP3 and Opus it needs `libmp3lame` and
  `libopus`, which the packages of most distributions have.
- Permission to use the drive. Usually this means being in the group `optical` or `cdrom`:
  `sudo usermod -aG optical "$USER"`, then log in again.
- OpenGL for the window

## Download

[Releases](https://github.com/johnykvsky/riprust/releases) have a build for x86-64, made on Ubuntu 24.04:
it needs glibc 2.39 or newer. To install it for the current user, with `~/.local/bin` in your `PATH`:

```sh
tar -xzf riprust-*-linux-x86_64.tar.gz -C ~/.local --strip-components=1
update-desktop-database ~/.local/share/applications
```

## Build and install

Needs Rust 1.95 or newer and `make`, and no other libraries.

```sh
make build
make install     # for you, in ~/.local
```

For all users: `make build && sudo make install PREFIX=/usr/local`. `make uninstall` removes it again
and keeps your settings. To try it without installing: `make run`, or `make run FILE=album.cue`.

## Usage

Put in a CD and press **Read disc**, choose the release, press **Rip**. A CUE sheet can be opened with
**Open image**, dropped onto the window, or given on the command line:

```sh
riprust               # the disc in the first drive
riprust /dev/sr1      # another drive
riprust album.cue     # a disc image
```

| Key | |
|---|---|
| F5 | Read the disc |
| Ctrl+O | Open an image |
| Ctrl+L | Look up names and checksums again |
| Ctrl+R | Rip |
| Ctrl+E | Eject |
| Ctrl+, | Settings |
| F1 | About |

### The offset of your drive

Every drive model reads a little too early or too late. riprust looks up the right number when it sees a
drive for the first time, and shows it in the status bar. If it says "not known", put in a popular CD and use
**Drive → Find with this disc**. If a disc gives several answers, take the one that a second disc gives too.

### What the results mean

| Result | |
|---|---|
| AccurateRip 87 · CTDB 214 | So many others got the same audio. This is the best proof there is |
| Read twice, same result | Nobody to compare with, but the disc was read the same way twice |
| Read once | *Fast* mode, without errors. Nothing more is known |
| Copied | From a disc image |
| 2 doubtful sectors | These may be wrong. The log says where they are: listen there, or clean the disc |

Point at a result to see checksums and files.

## Settings

Everything is in the window. The file is `~/.config/riprust/config.toml`; comments and your own order are
kept. The size of the window is remembered in `~/.local/state/riprust/state.toml`.

Names are made from these fields: `{albumartist}` `{album}` `{year}` `{date}` `{genre}` `{edition}` `{label}`
`{catalognumber}` `{disc}` `{discs}` `{disctitle}` `{track}` `{title}` `{artist}` `{format}`. What is in `[square
brackets]` disappears if a field in it is empty. A `/` starts a new folder.

With several formats, each gets a folder of its own, unless the folder name contains `{format}`.

## Privacy

riprust asks MusicBrainz, the Cover Art Archive, AccurateRip and the CUETools database about the track
list of your disc, and gets the list of drive offsets from AccurateRip. Each can be turned off. It never
sends results or anything about you.

## Limits

- Audio CDs only. Data tracks are shown, but not copied.
- Disc images: CUE sheets with BIN or WAV files. No NRG, no cdrdao TOC files.
  ISO files cannot hold CD audio.
- One track is held in memory while it is read: about 10 MB per minute.
- Results are not submitted to AccurateRip or the CUETools database, and damaged discs are not repaired
  with CUETools parity data.
- The CUE sheet is written when all audio tracks were ripped. Album gain needs all of them too.
- Not included, on purpose: AAC, Vorbis, TTA, AcoustID, QR codes, Windows and macOS.
- The checksum of the log shows accidental changes. It cannot stop someone who wants to forge one.

## Development

`make` lists all commands:

| Command | |
|---|---|
| `make run` | Build and start, with a disc image: `make run FILE=album.cue` |
| `make build` | Build the optimised app |
| `make test`, `make lint` | Run the tests; check formatting and common mistakes |
| `make check` | Both. This is what CI runs: do it before a push |
| `make fmt` | Format the code |
| `make icon` | Make the window icon from the SVG |
| `make licenses` | Collect the licenses of all libraries, for a release (needs `cargo-about` and `python3`) |
| `make install`, `make uninstall` | Add the app to your menu, or remove it |
| `make clean` | Delete the build files |

GitHub runs the checks for every push and pull request, tries the oldest supported Rust, and looks for known
security problems in the dependencies. A release is started by hand: raise the version in `Cargo.toml`,
then **Actions → Release → Run workflow**.

The tests need `ffmpeg`, `ffprobe` and `dbus-daemon`. They rip disc images and a simulated drive that has
scratches, a cache, an offset and wrong C2 answers. None of them needs a drive, a display or the internet.
These run by hand:

```sh
cargo test -- --ignored real_servers                       # asks the real databases
cargo test --release -- --ignored full_disc --nocapture    # how long 70 minutes take
RIPRUST_SCREENSHOTS=/some/folder cargo test app::          # pictures of the window
```

| Folder | |
|---|---|
| `src/disc` | Drives, images, track lists, gaps |
| `src/rip` | Reading, checksums, encoding, tags, names, log and CUE sheet |
| `src/net` | The databases |
| `src/app` | The window |

## License

[MIT](LICENSE). Thanks to cyanrip, CUETools and AccurateRip for showing how it is done.
The licenses of the libraries and fonts in the program are in the release archive, in
`share/licenses/riprust/THIRD-PARTY-LICENSES.txt`.
