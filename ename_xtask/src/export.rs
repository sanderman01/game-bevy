//! `ename_export`: a complete build of a game binary for one desktop platform, as one directory
//! that can be zipped and handed out. See `docs/export.md`.
//!
//! The output holds the executable and `assets/`. Nothing else is needed beside them: the Windows
//! build links the C runtime statically, so it asks for no redistributable.

use crate::web::{mirror_assets, read_toml, remove_dir_if_present};
use serde::Deserialize;
use std::{
    path::{Path, PathBuf},
    process::Command,
};

/// The target dir the build uses, so it never waits on `target/`'s lock.
pub const TARGET_DIR: &str = "target/export";
/// Where the output goes by default, relative to the workspace root, under the platform's name.
pub const DEFAULT_OUT: &str = "target/export/dist";

/// Statically linked C runtime: the player needs no Visual C++ redistributable. LNK4099 is the
/// static CRT's missing debug info, a hundred lines of it from a cross build. Given through a `cfg`
/// table because `cargo xwin` sets the triple's own `rustflags`, and cargo joins the two.
const WINDOWS_RUSTFLAGS: &str = "target.'cfg(all(windows, target_env = \"msvc\"))'.rustflags=[\"-Ctarget-feature=+crt-static\", \"-Clink-arg=/ignore:4099\"]";

/// A desktop platform a game can be exported for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Windows,
    Linux,
    Macos,
}

impl Platform {
    pub const ALL: [Self; 3] = [Self::Windows, Self::Linux, Self::Macos];

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|platform| platform.name() == name)
    }

    /// Also `std::env::consts::OS` on that platform.
    pub fn name(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::Linux => "linux",
            Self::Macos => "macos",
        }
    }

    fn triple(self) -> &'static str {
        match self {
            Self::Windows => "x86_64-pc-windows-msvc",
            Self::Linux => "x86_64-unknown-linux-gnu",
            Self::Macos => "aarch64-apple-darwin",
        }
    }

    fn exe_suffix(self) -> &'static str {
        match self {
            Self::Windows => ".exe",
            Self::Linux | Self::Macos => "",
        }
    }
}

/// What `ename_export` builds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Export {
    pub platform: Platform,
    /// `None` reads `[workspace.metadata.ename.export] package` from the workspace `Cargo.toml`.
    pub package: Option<String>,
    pub release: bool,
    /// `None` is [`DEFAULT_OUT`] and the platform's name.
    pub out: Option<PathBuf>,
}

/// `[workspace.metadata.ename.export]` in the workspace `Cargo.toml`.
#[derive(Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    package: Option<String>,
    /// The executable's name in the output, without a suffix. The package's name when left out.
    name: Option<String>,
    /// Features of the package to build with. Its default features are always off, since those
    /// are the development ones.
    features: Vec<String>,
    /// The directories under the asset root to ship. The whole root when left out.
    assets: Option<Vec<String>>,
}

impl Settings {
    fn read(manifest: &toml::Table) -> Result<Self, String> {
        let table = manifest
            .get("workspace")
            .and_then(|v| v.get("metadata"))
            .and_then(|v| v.get("ename"))
            .and_then(|v| v.get("export"));
        match table {
            Some(table) => table
                .clone()
                .try_into()
                .map_err(|err| format!("[workspace.metadata.ename.export]: {err}")),
            None => Ok(Self::default()),
        }
    }
}

/// Exports the game in the workspace at the current directory.
pub fn export(options: &Export, asset_root: &Path) -> Result<(), String> {
    let settings = Settings::read(&read_toml(Path::new("Cargo.toml"))?)?;
    let package = options.package.clone().or(settings.package).ok_or(
        "no package: pass -p <package>, or set `[workspace.metadata.ename.export] package`",
    )?;
    let platform = options.platform;
    let out = options
        .out
        .clone()
        .unwrap_or_else(|| Path::new(DEFAULT_OUT).join(platform.name()));

    let built = cargo_build(&package, &settings.features, options)?;

    remove_dir_if_present(&out)?;
    std::fs::create_dir_all(&out).map_err(|err| format!("{}: {err}", out.display()))?;
    let name = settings.name.as_deref().unwrap_or(&package);
    let executable = out.join(format!("{name}{}", platform.exe_suffix()));
    std::fs::copy(&built, &executable)
        .map_err(|err| format!("{} -> {}: {err}", built.display(), executable.display()))?;

    // The game looks for `assets/` beside its executable.
    let assets_out = out.join("assets");
    let mut files = 0;
    match &settings.assets {
        Some(dirs) => {
            for dir in dirs {
                files += mirror_assets(&asset_root.join(dir), &assets_out.join(dir), true)?.files;
            }
        }
        None => files += mirror_assets(asset_root, &assets_out, true)?.files,
    }
    println!("linked {files} asset files");
    println!("done: {}", out.display());
    Ok(())
}

/// What `ename_export clean` removes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clean {
    /// `None` is every platform, and the build scripts and proc macros they share.
    pub platform: Option<Platform>,
    /// Only the exported directories; the build cache stays, so the next export is quick.
    pub dist_only: bool,
}

impl Clean {
    /// The directories to remove, relative to the workspace root.
    fn dirs(self) -> Vec<PathBuf> {
        let dist = Path::new(DEFAULT_OUT);
        match (self.platform, self.dist_only) {
            (None, false) => vec![TARGET_DIR.into()],
            (None, true) => vec![dist.into()],
            (Some(platform), false) => vec![
                dist.join(platform.name()),
                Path::new(TARGET_DIR).join(platform.triple()),
            ],
            (Some(platform), true) => vec![dist.join(platform.name())],
        }
    }
}

/// Removes what exports left in the workspace at the current directory. A directory given with
/// `--out` is not known here and stays.
pub fn clean(options: Clean) -> Result<(), String> {
    for dir in options.dirs() {
        if dir.exists() {
            remove_dir_if_present(&dir)?;
            println!("removed {}", dir.display());
        } else {
            println!("nothing at {}", dir.display());
        }
    }
    Ok(())
}

/// Runs the build and returns the executable it wrote.
fn cargo_build(package: &str, features: &[String], options: &Export) -> Result<PathBuf, String> {
    let platform = options.platform;
    let host = std::env::consts::OS;
    // `cargo run` sets `CARGO` to the cargo that launched us.
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut command = Command::new(cargo);
    if platform.name() == host {
        command.arg("build");
    } else if platform == Platform::Windows {
        // `cargo-xwin` downloads the Windows SDK and CRT and links with `lld-link`.
        command.args(["xwin", "build"]);
    } else {
        return Err(format!(
            "cannot build for {} on {host}: run the export on {}",
            platform.name(),
            platform.name()
        ));
    }
    command.args([
        "-p",
        package,
        "--target",
        platform.triple(),
        "--target-dir",
        TARGET_DIR,
        // The default features are the development ones (`dev`: dynamic linking, file watcher).
        "--no-default-features",
    ]);
    if !features.is_empty() {
        command.args(["--features", &features.join(",")]);
    }
    if options.release {
        command.arg("--release");
    }
    if platform == Platform::Windows {
        command.args(["--config", WINDOWS_RUSTFLAGS]);
    }
    println!("building {package} for {}", platform.triple());
    let status = command
        .status()
        .map_err(|err| format!("could not run cargo: {err}"))?;
    if !status.success() {
        let hint = if platform.name() == host {
            ""
        } else {
            " (cross-compiling needs `cargo install cargo-xwin` and clang with lld)"
        };
        return Err(format!("cargo build failed: {status}{hint}"));
    }

    let profile = if options.release { "release" } else { "debug" };
    let built = Path::new(TARGET_DIR)
        .join(platform.triple())
        .join(profile)
        .join(format!("{package}{}", platform.exe_suffix()));
    if built.is_file() {
        Ok(built)
    } else {
        Err(format!("no executable at {}", built.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_come_from_workspace_metadata() {
        let manifest: toml::Table = "[workspace.metadata.ename.export]\npackage = \"game_bin\"\n\
             name = \"game\"\nfeatures = [\"audio\"]\nassets = [\"game\"]"
            .parse()
            .unwrap();
        assert_eq!(
            Settings::read(&manifest).unwrap(),
            Settings {
                package: Some("game_bin".into()),
                name: Some("game".into()),
                features: vec!["audio".into()],
                assets: Some(vec!["game".into()]),
            }
        );
        assert_eq!(
            Settings::read(&toml::Table::new()).unwrap(),
            Settings::default()
        );
    }

    #[test]
    fn clean_stays_inside_the_export_target_dir() {
        let dirs = |platform, dist_only| {
            Clean {
                platform,
                dist_only,
            }
            .dirs()
        };
        assert_eq!(dirs(None, false), [PathBuf::from("target/export")]);
        assert_eq!(dirs(None, true), [PathBuf::from("target/export/dist")]);
        assert_eq!(
            dirs(Some(Platform::Windows), false),
            [
                PathBuf::from("target/export/dist/windows"),
                PathBuf::from("target/export/x86_64-pc-windows-msvc"),
            ]
        );
        assert_eq!(
            dirs(Some(Platform::Windows), true),
            [PathBuf::from("target/export/dist/windows")]
        );
    }

    #[test]
    fn a_misspelled_setting_is_refused() {
        let manifest: toml::Table = "[workspace.metadata.ename.export]\nfeature = []"
            .parse()
            .unwrap();
        assert!(Settings::read(&manifest).is_err());
    }
}
