//! Compiles the Blueprint files in `ui/` to GTK's builder XML, and bundles them with `data/` into
//! the resource bundle that `main.rs` embeds
//!
//! The compiler is pinned: its output and the syntax it accepts change between releases, and
//! Ubuntu 24.04, where releases are built, packages a far older one than current distributions.
//! It's `blueprint-compiler` on the `PATH`, or the one `BLUEPRINT_COMPILER` names, and must be
//! [`BLUEPRINT_COMPILER_VERSION`]. It checks the files against the introspection data of the
//! system's GTK and libadwaita, so it needs Python's introspection bindings (`python3-gi` on
//! Ubuntu) and the typelibs of both.

use std::{
    env,
    ffi::OsString,
    fmt::Write as _,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

/// The release of blueprint-compiler that the files are written for. CI installs the same one.
const BLUEPRINT_COMPILER_VERSION: &str = "0.22.2";

/// Where the resources live, under the application ID, which libadwaita also looks in for
/// `style.css`
const RESOURCE_PREFIX: &str = "/io/github/dachshund7/Fragbook";

fn main() {
    println!("cargo::rerun-if-changed=ui");
    println!("cargo::rerun-if-changed=data");
    println!("cargo::rerun-if-env-changed=BLUEPRINT_COMPILER");

    // The app is Linux-only; elsewhere `main.rs` is a stub that needs no resources
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("linux") {
        return;
    }

    if let Err(error) = build() {
        // `cargo::error` would keep going and report a missing resource file instead
        panic!("{error}");
    }
}

fn build() -> Result<(), String> {
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").ok_or("OUT_DIR isn't set")?);
    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").ok_or("CARGO_MANIFEST_DIR isn't set")?);
    let resources = out_dir.join("resources");
    // Files of earlier builds would be bundled too
    match fs::remove_dir_all(&resources) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            return Err(format!("could not remove {}: {error}", resources.display()));
        }
        _ => {}
    }

    let blueprints = files_with_extension(&manifest_dir.join("ui"), "blp")?;
    compile_blueprints(&manifest_dir.join("ui"), &blueprints, &resources.join("ui"))?;

    let mut files: Vec<String> = blueprints
        .iter()
        .map(|blueprint| format!("ui/{}", file_name(&blueprint.with_extension("ui"))))
        .collect();
    let data = manifest_dir.join("data");
    for file in files_with_extension(&data, "css")? {
        let name = file_name(&file);
        copy(&file, &resources.join(&name))?;
        files.push(name);
    }
    // GTK looks for an application's own icons under its resource path's `icons/`
    for file in files_under(&data.join("icons"))? {
        let relative = file
            .strip_prefix(&data)
            .map_err(|error| format!("{}: {error}", file.display()))?;
        copy(&file, &resources.join(relative))?;
        files.push(relative.to_string_lossy().replace('\\', "/"));
    }

    compile_resources(&resources, &files, &out_dir.join("fragbook.gresource"))
}

/// The files in `dir` that end in `.extension`, sorted, so that the output doesn't depend on the
/// order the file system lists them in
fn files_with_extension(dir: &Path, extension: &str) -> Result<Vec<PathBuf>, String> {
    let entries =
        fs::read_dir(dir).map_err(|error| format!("could not list {}: {error}", dir.display()))?;
    let mut files = Vec::new();
    for entry in entries {
        let path = entry
            .map_err(|error| format!("could not list {}: {error}", dir.display()))?
            .path();
        if path.extension().is_some_and(|found| found == extension) {
            files.push(path);
        }
    }
    files.sort();

    Ok(files)
}

/// Every file under `dir`, sorted, or none if it doesn't exist
fn files_under(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    let mut dirs = vec![dir.to_owned()];
    while let Some(dir) = dirs.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("could not list {}: {error}", dir.display())),
        };
        for entry in entries {
            let path = entry
                .map_err(|error| format!("could not list {}: {error}", dir.display()))?
                .path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                files.push(path);
            }
        }
    }
    files.sort();

    Ok(files)
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map_or_default(|name| name.to_string_lossy().into_owned())
}

fn copy(from: &Path, to: &Path) -> Result<(), String> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("could not create {}: {error}", parent.display()))?;
    }
    fs::copy(from, to).map_err(|error| {
        format!(
            "could not copy {} to {}: {error}",
            from.display(),
            to.display()
        )
    })?;

    Ok(())
}

fn compile_blueprints(
    input_dir: &Path,
    blueprints: &[PathBuf],
    output: &Path,
) -> Result<(), String> {
    let compiler = env::var_os("BLUEPRINT_COMPILER").unwrap_or_else(|| "blueprint-compiler".into());
    check_version(&compiler)?;

    fs::create_dir_all(output)
        .map_err(|error| format!("could not create {}: {error}", output.display()))?;
    let status = Command::new(&compiler)
        .arg("batch-compile")
        .arg(output)
        .arg(input_dir)
        .args(blueprints)
        .status()
        .map_err(|error| format!("could not run {}: {error}", compiler.display()))?;

    if status.success() {
        Ok(())
    } else {
        Err(format!("blueprint-compiler failed ({status})"))
    }
}

/// Fails unless `compiler` is the pinned release
fn check_version(compiler: &OsString) -> Result<(), String> {
    let install_hint = format!(
        "Fragbook's GTK app needs blueprint-compiler {BLUEPRINT_COMPILER_VERSION}: install it, or \
         point BLUEPRINT_COMPILER at it. Its sources are at \
         https://gitlab.gnome.org/GNOME/blueprint-compiler/-/tags/v{BLUEPRINT_COMPILER_VERSION}."
    );
    let output = Command::new(compiler)
        .arg("--version")
        .output()
        .map_err(|error| {
            format!(
                "could not run {}: {error}. {install_hint}",
                compiler.display()
            )
        })?;
    let version = String::from_utf8_lossy(&output.stdout);
    let version = version.trim();

    if version == BLUEPRINT_COMPILER_VERSION {
        Ok(())
    } else {
        Err(format!(
            "{} is blueprint-compiler {version:?}. {install_hint}",
            compiler.display()
        ))
    }
}

/// Bundles `files`, relative to `dir`, under [`RESOURCE_PREFIX`]
fn compile_resources(dir: &Path, files: &[String], target: &Path) -> Result<(), String> {
    let mut manifest = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<gresources>\n  <gresource \
         prefix=\"{RESOURCE_PREFIX}\">\n"
    );
    // Without `preprocess="xml-stripblanks"`, which would need xmllint too
    for file in files {
        let _infallible = writeln!(manifest, "    <file compressed=\"true\">{file}</file>");
    }
    manifest.push_str("  </gresource>\n</gresources>\n");
    let manifest_path = dir.join("fragbook.gresource.xml");
    fs::write(&manifest_path, manifest)
        .map_err(|error| format!("could not write {}: {error}", manifest_path.display()))?;

    let status = Command::new("glib-compile-resources")
        .arg("--sourcedir")
        .arg(dir)
        .arg("--target")
        .arg(target)
        .arg(&manifest_path)
        .status()
        .map_err(|error| format!("could not run glib-compile-resources: {error}"))?;

    if status.success() {
        Ok(())
    } else {
        Err(format!("glib-compile-resources failed ({status})"))
    }
}
