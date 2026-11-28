//! The movie's sound: `frame.wav`, which TF2 appends to as the recording goes, with its RIFF and
//! data sizes at 0 until the movie ends, when it fills them in

/// Whether a WAV of `len` bytes, starting with `head`, has been finished: its RIFF size is set,
/// and is the file's length less the 8 bytes before it
#[must_use]
pub fn finished(head: &[u8], len: u64) -> bool {
    let Some([b'R', b'I', b'F', b'F', a, b, c, d]) = head.get(..8) else {
        return false;
    };
    let riff = u32::from_le_bytes([*a, *b, *c, *d]);
    riff != 0 && u64::from(riff) + 8 == len
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(riff: u32) -> Vec<u8> {
        let mut head = b"RIFF".to_vec();
        head.extend(riff.to_le_bytes());
        head.extend(b"WAVE");
        head
    }

    #[test]
    fn test_finished() {
        // The spike's: 1,411,108 = its length less 8
        assert!(finished(&head(1_411_108), 1_411_116));
        // Still being written
        assert!(!finished(&head(0), 1_411_116));
        // Grown since
        assert!(!finished(&head(1_411_108), 1_413_164));
        assert!(!finished(b"RIF", 3));
        assert!(!finished(b"RIFX\x08\0\0\0", 16));
    }
}
