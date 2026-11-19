//! Generates the tables of the images the crate embeds: the map thumbnails by name, and the kill
//! icons, cut out of their sprite sheets as one PNG per icon and theme, so that the UIs don't
//! crop sprites
//!
//! The images are the Tauri app's, in `src/assets`, until it's deleted.

use std::{
    env,
    error::Error,
    fmt::Write as _,
    fs::{self, File},
    io::{BufReader, BufWriter},
    path::{Path, PathBuf},
};

/// The Tauri app's assets, relative to this crate
const ASSETS: &str = "../../src/assets";

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn main() -> Result<()> {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let assets = manifest_dir.join(ASSETS);
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);

    let table = manifest_dir.join("kill_icons.tsv");
    for path in [
        &assets.join("map_thumbnails"),
        &assets.join("kill_icons"),
        &table,
    ] {
        println!("cargo::rerun-if-changed={}", path.display());
    }

    fs::write(
        out_dir.join("thumbnails.rs"),
        thumbnails(&assets.join("map_thumbnails"))?,
    )?;
    fs::write(
        out_dir.join("kill_icons.rs"),
        kill_icons(
            &table,
            &assets.join("kill_icons"),
            &out_dir.join("kill_icons"),
        )?,
    )?;

    Ok(())
}

/// A Rust string literal of `path`, made absolute
///
/// Not canonical: on Windows that's a verbatim `\\?\` path.
fn literal(path: &Path) -> Result<String> {
    let path = std::path::absolute(path)?
        .into_os_string()
        .into_string()
        .map_err(|path| format!("{} isn't valid UTF-8", path.display()))?;

    Ok(format!("{path:?}"))
}

/// The table of thumbnails, by the file stems of the PNGs in `dir`, sorted
fn thumbnails(dir: &Path) -> Result<String> {
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().is_some_and(|extension| extension == "png")
            && let Some(stem) = path.file_stem().and_then(|stem| stem.to_str())
        {
            files.push((stem.to_owned(), path.clone()));
        }
    }
    files.sort();

    let mut code = format!(
        "pub(crate) static THUMBNAILS: [(&str, &[u8]); {}] = [\n",
        files.len()
    );
    for (stem, path) in &files {
        writeln!(code, "    ({stem:?}, include_bytes!({})),", literal(path)?)?;
    }
    code.push_str("];\n");

    Ok(code)
}

/// An RGBA image
struct Image {
    width: usize,
    pixels: Vec<u8>,
}

impl Image {
    fn read(path: &Path) -> Result<Self> {
        let mut decoder = png::Decoder::new(BufReader::new(File::open(path)?));
        // Whatever the sheet is stored as, 8-bit RGBA
        decoder.set_transformations(
            png::Transformations::normalize_to_color8() | png::Transformations::ALPHA,
        );
        let mut reader = decoder.read_info()?;
        let mut pixels = vec![0; reader.output_buffer_size().ok_or("image too large")?];
        let info = reader.next_frame(&mut pixels)?;
        if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
            return Err(format!("{} isn't 8-bit RGBA", path.display()).into());
        }
        pixels.truncate(info.buffer_size());

        Ok(Self {
            width: usize::try_from(info.width)?,
            pixels,
        })
    }

    /// Writes the part at `x`, `y` of `width` by `height` pixels to `path`, as a PNG
    fn write_part(&self, [x, y, width, height]: [usize; 4], path: &Path) -> Result<()> {
        // A row past the right edge would run on into the next one
        if x + width > self.width {
            return Err(format!("{} is outside its sheet", path.display()).into());
        }
        let mut part = Vec::with_capacity(width * height * 4);
        for row in y..y + height {
            let start = (row * self.width + x) * 4;
            part.extend_from_slice(
                self.pixels
                    .get(start..start + width * 4)
                    .ok_or_else(|| format!("{} is outside its sheet", path.display()))?,
            );
        }

        let mut encoder = png::Encoder::new(
            BufWriter::new(File::create(path)?),
            u32::try_from(width)?,
            u32::try_from(height)?,
        );
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&part)?;
        writer.finish()?;

        Ok(())
    }
}

/// Cuts the icons that `table` lists out of the sheets in `sheets` into `out_dir`, and returns
/// their table, sorted by name
fn kill_icons(table: &Path, sheets: &Path, out_dir: &Path) -> Result<String> {
    fs::create_dir_all(out_dir)?;

    let mut decoded: Vec<(String, Image, Image)> = Vec::new();
    let mut icons: Vec<(String, [usize; 4], PathBuf, PathBuf)> = Vec::new();

    for line in fs::read_to_string(table)?.lines() {
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        let [name, suffix, x, y, width, height] = fields[..] else {
            return Err(format!("bad line in {}: {line:?}", table.display()).into());
        };
        let suffix = if suffix == "-" { "" } else { suffix };
        let rect = [x.parse()?, y.parse()?, width.parse()?, height.parse()?];

        if !decoded.iter().any(|(decoded, ..)| decoded == suffix) {
            decoded.push((
                suffix.to_owned(),
                Image::read(&sheets.join(format!("d_images{suffix}.png")))?,
                Image::read(&sheets.join(format!("dneg_images{suffix}.png")))?,
            ));
        }
        let (_suffix, dark, light) = decoded
            .iter()
            .find(|(decoded, ..)| decoded == suffix)
            .ok_or("the sheet was just decoded")?;

        let dark_path = out_dir.join(format!("{name}.dark.png"));
        let light_path = out_dir.join(format!("{name}.light.png"));
        dark.write_part(rect, &dark_path)?;
        light.write_part(rect, &light_path)?;
        icons.push((name.to_owned(), rect, dark_path, light_path));
    }
    icons.sort_by(|(name, ..), (other, ..)| name.cmp(other));

    let mut code = format!(
        "pub(crate) static KILL_ICONS: [(&str, KillIcon); {}] = [\n",
        icons.len()
    );
    for (name, [_x, _y, width, height], dark, light) in &icons {
        writeln!(
            code,
            "    ({name:?}, KillIcon {{ width: {width}, height: {height}, dark: include_bytes!({}), \
             light: include_bytes!({}) }}),",
            literal(dark)?,
            literal(light)?,
        )?;
    }
    code.push_str("];\n");

    Ok(code)
}
