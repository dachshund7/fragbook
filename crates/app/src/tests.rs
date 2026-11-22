//! Helpers for the tests of several modules

/// `count` random strings for property tests, from a fixed seed so that failures repeat
///
/// They're made of the characters the string code treats specially (space, quotes, backslash,
/// colon, `!`), a filter key's letters, and characters of 2, 3 and 4 bytes in UTF-8, one a
/// combining accent.
pub fn random_text(count: usize) -> Vec<String> {
    const ALPHABET: [char; 14] = [
        ' ', '"', '\\', ':', '!', 't', 'a', 'g', 'é', '\u{301}', '€', '😀', '\t', '_',
    ];
    let mut rng = fastrand::Rng::with_seed(0x00f1_a6b0);

    (0..count)
        .map(|_| {
            let len = rng.usize(0..16);
            (0..len)
                .map(|_| rng.choice(ALPHABET).unwrap_or(' '))
                .collect()
        })
        .collect()
}

/// The Unix path `path` (as `/tf/demos`) as an absolute path of this platform: on Windows, on
/// drive C: with backslashes
pub fn absolute(path: &str) -> String {
    if cfg!(windows) {
        format!("C:{}", path.replace('/', "\\"))
    } else {
        path.to_owned()
    }
}
