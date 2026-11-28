//! The headers of the frames `startmovie … tga` writes: uncompressed true-color TGA (type 2), 24
//! bits a pixel from TF2 (checked at 4K), with an 18-byte header, no ID, no color map and no
//! footer

/// The length of a TGA header
pub const HEADER_LEN: usize = 18;

/// What a frame's header says about its pixels
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub width: u32,
    pub height: u32,
    /// 3 for BGR, 4 for BGRA
    pub bytes_per_pixel: u32,
    /// Whether the first row is the top one (TF2's), else the bottom one
    pub top_down: bool,
    /// Where the pixels start
    pub data_offset: usize,
}

impl Header {
    /// Reads the header at the start of `data`, if it's a kind of TGA the encoder can take
    #[must_use]
    pub fn parse(data: &[u8]) -> Option<Self> {
        let header: &[u8; HEADER_LEN] = data.get(..HEADER_LEN)?.try_into().ok()?;
        let [id_len, color_map, kind, ..] = *header;
        // Uncompressed true color without a color map
        if kind != 2 || color_map != 0 {
            return None;
        }
        let width = u32::from(u16::from_le_bytes([header[12], header[13]]));
        let height = u32::from(u16::from_le_bytes([header[14], header[15]]));
        let bytes_per_pixel = match header[16] {
            24 => 3,
            32 => 4,
            _ => return None,
        };
        let descriptor = header[17];
        // Right-to-left rows: nothing writes them
        if width == 0 || height == 0 || descriptor & 0x10 != 0 {
            return None;
        }
        Some(Self {
            width,
            height,
            bytes_per_pixel,
            top_down: descriptor & 0x20 != 0,
            data_offset: HEADER_LEN + usize::from(id_len),
        })
    }

    /// The length of the pixels
    #[must_use]
    pub fn pixels_len(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height) * u64::from(self.bytes_per_pixel)
    }

    /// The length of a whole frame with this header
    #[must_use]
    pub fn file_len(&self) -> u64 {
        self.data_offset as u64 + self.pixels_len()
    }
}

#[cfg(test)]
pub(crate) fn header(width: u16, height: u16, bits: u8, descriptor: u8) -> [u8; HEADER_LEN] {
    let mut header = [0; HEADER_LEN];
    header[2] = 2;
    header[12..14].copy_from_slice(&width.to_le_bytes());
    header[14..16].copy_from_slice(&height.to_le_bytes());
    header[16] = bits;
    header[17] = descriptor;
    header
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TF2's frames at 4K: 24,883,218 bytes each
    #[test]
    fn test_tf2s_frames() {
        let parsed = Header::parse(&header(3840, 2160, 24, 0x20)).unwrap();
        assert_eq!(
            parsed,
            Header {
                width: 3840,
                height: 2160,
                bytes_per_pixel: 3,
                top_down: true,
                data_offset: 18,
            }
        );
        assert_eq!(parsed.file_len(), 24_883_218);
    }

    #[test]
    fn test_other_kinds() {
        let bottom_up = Header::parse(&header(4, 2, 32, 0x08)).unwrap();
        assert_eq!((bottom_up.bytes_per_pixel, bottom_up.top_down), (4, false));
        assert_eq!(bottom_up.file_len(), 18 + 32);

        let mut with_id = header(4, 2, 24, 0x20);
        with_id[0] = 5;
        assert_eq!(Header::parse(&with_id).unwrap().data_offset, 23);
    }

    #[test]
    fn test_refused() {
        // Short
        assert_eq!(Header::parse(&header(4, 2, 24, 0x20)[..17]), None);
        // Run-length encoded
        let mut rle = header(4, 2, 24, 0x20);
        rle[2] = 10;
        assert_eq!(Header::parse(&rle), None);
        // 16 bits a pixel, no pixels, right to left
        assert_eq!(Header::parse(&header(4, 2, 16, 0x20)), None);
        assert_eq!(Header::parse(&header(0, 2, 24, 0x20)), None);
        assert_eq!(Header::parse(&header(4, 2, 24, 0x30)), None);
    }
}
