//! Pictures from the Cover Art Archive.

use super::Found;

/// A picture as it goes into the files, never encoded again.
#[derive(Clone, PartialEq)]
pub struct Picture {
    pub data: Vec<u8>,
    pub is_png: bool,
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Picture({} bytes)", self.data.len())
    }
}

impl Picture {
    /// Only what all players can show.
    pub fn new(data: Vec<u8>) -> Result<Self, String> {
        let is_png = data.starts_with(b"\x89PNG\r\n\x1a\n");
        if !is_png && !data.starts_with(&[0xff, 0xd8, 0xff]) {
            return Err("The picture is neither JPEG nor PNG.".into());
        }
        Ok(Self { data, is_png })
    }

    pub fn extension(&self) -> &'static str {
        if self.is_png { "png" } else { "jpg" }
    }
}

/// FLAC cannot hold larger ones.
pub const LARGEST: u64 = 15 << 20;

/// `size` in pixels, 0 for the original.
pub fn look_up(release: &str, side: &str, size: u32) -> Found<Picture> {
    let size = if size == 0 {
        String::new()
    } else {
        format!("-{size}")
    };
    let url = format!("https://coverartarchive.org/release/{release}/{side}{size}");
    Found::from_answer(super::get(&url, LARGEST), |data| {
        Picture::new(data.to_vec()).map(Some)
    })
}
