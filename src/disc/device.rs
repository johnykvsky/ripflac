//! What the ripper needs from a drive. A disc image and the faulty drive of the
//! tests answer the same questions.

use super::{SECTOR, Toc};
use std::fmt;

/// C2 bytes per sector: one bit for every byte of audio.
pub const C2: usize = SECTOR / 8;

#[derive(Debug)]
pub enum Error {
    /// The sector cannot be read. Trying again may help.
    Read(String),
    /// Nothing more can be read: the disc was taken out, or the drive is gone.
    Gone(String),
    Unsupported,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Read(text) | Self::Gone(text) => f.write_str(text),
            Self::Unsupported => f.write_str("the drive cannot do this"),
        }
    }
}

/// What the Q channel says about a sector.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Position {
    pub track: u8,
    pub index: u8,
    /// The sector this really belongs to: some drives answer for a neighbour.
    pub lba: i32,
    pub pre_emphasis: bool,
}

pub trait Device: Send {
    /// Maker, model and firmware, or the name of the image.
    fn name(&self) -> &str;

    /// False for disc images: they need no offset, no cache tricks and no second read.
    fn is_drive(&self) -> bool;

    fn toc(&mut self) -> Result<Toc, Error>;

    /// Reads audio sectors into `audio`, which holds a whole number of them. With
    /// `c2`, also the error bits. Fails as a whole.
    fn read(&mut self, lba: i32, audio: &mut [u8], c2: Option<&mut [u8]>) -> Result<(), Error>;

    fn has_c2(&self) -> bool {
        false
    }

    /// `None` if this sector holds other data in its Q channel.
    fn position(&mut self, lba: i32) -> Result<Option<Position>, Error>;

    /// The barcode of the disc.
    fn catalog(&mut self) -> Option<String> {
        None
    }

    fn isrc(&mut self, _track: u8) -> Option<String> {
        None
    }

    /// Times audio speed, 0 for the fastest.
    fn set_speed(&mut self, _speed: u16) {}

    fn lock(&mut self, _locked: bool) {}

    fn eject(&mut self) -> Result<(), Error> {
        Err(Error::Unsupported)
    }
}

/// A usable barcode, or `None` for the zeros drives send instead of nothing.
pub fn clean_catalog(text: &str) -> Option<String> {
    let text = text.trim_matches(|c: char| c.is_whitespace() || c == '\0');
    let valid = text.len() == 13 && text.bytes().all(|b| b.is_ascii_digit());
    (valid && text.bytes().any(|b| b != b'0')).then(|| text.to_owned())
}

/// Two letters of the country, three of the owner, seven digits.
pub fn clean_isrc(text: &str) -> Option<String> {
    let text: String = text.chars().filter(char::is_ascii_alphanumeric).collect();
    let text = text.to_ascii_uppercase();
    let valid = text.len() == 12
        && text.as_bytes()[..2].iter().all(u8::is_ascii_alphabetic)
        && text.as_bytes()[5..].iter().all(u8::is_ascii_digit);
    valid.then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_of_nothing_but_zeros_are_none() {
        assert_eq!(clean_catalog("0000000000000"), None);
        assert_eq!(clean_catalog("0727701831527\0").unwrap(), "0727701831527");
        assert_eq!(clean_isrc("000000000000"), None);
        assert_eq!(clean_isrc("us-abc-12-00001").unwrap(), "USABC1200001");
    }
}
