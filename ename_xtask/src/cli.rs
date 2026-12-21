//! Argument parsing for the `ename_xtask` binary.
//!
//! No argument-parsing crate: a few flat subcommands with positional arguments and a flag or two
//! do not need one, and a hand-rolled parser takes a plain iterator of `String`, which a test can build
//! without touching `std::env`.

use crate::export::Platform;
use std::fmt::Display;
use std::path::PathBuf;

/// One invocation of `cargo xtask <name> ...`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// `ename_check` -- non-zero exit if the content tree has a problem or a contested alias.
    Check,
    /// `ename_fix` -- writes missing `.alias` files and assigns missing guids.
    Fix,
    /// `ename_content_build` -- stub. Will bake `content-index.ron` for a shipping build.
    ContentBuild,
    /// `ename_content_list` -- dumps the resolved alias index.
    List,
    /// `ename_mv <from> <to>` -- moves an asset and its `.meta`, `.alias` and `.license` sidecars.
    Mv { from: PathBuf, to: PathBuf },
    /// `ename_dep_src <crate>` -- prints the source directory of each locked version of a crate.
    DepSrc { name: String },
    /// `ename_image_info <asset>...` -- size, format, channel ranges and alpha of each image.
    ImageInfo { assets: Vec<String> },
    /// `ename_gltf_info <asset> [--mesh <substring>] [--images]` -- what is inside a glTF file.
    GltfInfo {
        asset: String,
        mesh: Option<String>,
        images: bool,
    },
    /// `ename_web_build [-p <package>] [--release] [--webgl2] [--out <dir>]` -- the browser build.
    WebBuild {
        package: Option<String>,
        release: bool,
        webgl2: bool,
        out: Option<PathBuf>,
    },
    /// `ename_web_serve [--dir <dir>] [--port <port>]` -- serves the browser build locally.
    WebServe { dir: Option<PathBuf>, port: u16 },
    /// `ename_export <windows|linux|macos> [-p <package>] [--release] [--loose] [--out <dir>]` -- a
    /// complete build for one desktop platform.
    Export {
        platform: Platform,
        package: Option<String>,
        release: bool,
        loose: bool,
        out: Option<PathBuf>,
    },
    /// `ename_export clean [<windows|linux|macos>] [--dist]` -- removes exports and their build
    /// cache.
    ExportClean {
        platform: Option<Platform>,
        dist_only: bool,
    },
}

/// Why the command line could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliError {
    NoCommand,
    Unknown(String),
    MvNeedsTwoPaths,
    DepSrcNeedsName,
    ImageInfoNeedsAsset,
    GltfInfoNeedsOneAsset,
    MeshNeedsSubstring,
    UnknownFlag(String),
    /// A flag such as `--out` was given without its value.
    FlagNeedsValue(&'static str),
    BadPort(String),
    /// `ename_export` without a platform, or with one it does not know.
    ExportNeedsPlatform(Option<String>),
}

impl Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoCommand => write!(
                f,
                "usage: cargo xtask <ename_check|ename_fix|ename_content_build|ename_content_list|ename_mv <from> <to>|ename_dep_src <crate>|ename_image_info <asset>...|ename_gltf_info <asset> [--mesh <substring>] [--images]|ename_web_build [-p <package>] [--release] [--webgl2] [--out <dir>]|ename_web_serve [--dir <dir>] [--port <port>]|ename_export <windows|linux|macos> [-p <package>] [--release] [--loose] [--out <dir>]|ename_export clean [<windows|linux|macos>] [--dist]>"
            ),
            Self::Unknown(name) => write!(f, "unknown subcommand `{name}`"),
            Self::MvNeedsTwoPaths => write!(f, "ename_mv needs a <from> and a <to> path"),
            Self::DepSrcNeedsName => write!(f, "ename_dep_src needs a <crate> name"),
            Self::ImageInfoNeedsAsset => write!(
                f,
                "ename_image_info needs at least one <asset>: a path, an asset path or an alias"
            ),
            Self::GltfInfoNeedsOneAsset => write!(
                f,
                "ename_gltf_info needs exactly one <asset>: a path, an asset path or an alias"
            ),
            Self::MeshNeedsSubstring => write!(f, "--mesh needs a <substring>"),
            Self::UnknownFlag(flag) => write!(f, "unknown flag `{flag}`"),
            Self::FlagNeedsValue(flag) => write!(f, "{flag} needs a value"),
            Self::BadPort(port) => write!(f, "`{port}` is not a port number"),
            Self::ExportNeedsPlatform(None) => {
                write!(f, "ename_export needs a platform: windows, linux or macos")
            }
            Self::ExportNeedsPlatform(Some(name)) => {
                write!(f, "`{name}` is not a platform: windows, linux or macos")
            }
        }
    }
}

/// Parses argv, without the program name, into a [`Command`].
pub fn parse(mut args: impl Iterator<Item = String>) -> Result<Command, CliError> {
    let name = args.next().ok_or(CliError::NoCommand)?;
    match name.as_str() {
        "ename_check" => Ok(Command::Check),
        "ename_fix" => Ok(Command::Fix),
        "ename_content_build" => Ok(Command::ContentBuild),
        "ename_content_list" => Ok(Command::List),
        "ename_mv" => {
            let from = args.next().ok_or(CliError::MvNeedsTwoPaths)?;
            let to = args.next().ok_or(CliError::MvNeedsTwoPaths)?;
            Ok(Command::Mv {
                from: from.into(),
                to: to.into(),
            })
        }
        "ename_dep_src" => {
            let name = args
                .next()
                .filter(|name| !name.is_empty())
                .ok_or(CliError::DepSrcNeedsName)?;
            Ok(Command::DepSrc { name })
        }
        "ename_image_info" => {
            let assets: Vec<String> = args.filter(|asset| !asset.is_empty()).collect();
            if assets.is_empty() {
                return Err(CliError::ImageInfoNeedsAsset);
            }
            Ok(Command::ImageInfo { assets })
        }
        "ename_gltf_info" => {
            let mut assets = Vec::new();
            let mut mesh = None;
            let mut images = false;
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "--mesh" => {
                        let substring = args
                            .next()
                            .filter(|s| !s.is_empty())
                            .ok_or(CliError::MeshNeedsSubstring)?;
                        mesh = Some(substring);
                    }
                    "--images" => images = true,
                    flag if flag.starts_with("--") => {
                        return Err(CliError::UnknownFlag(flag.to_owned()));
                    }
                    _ => assets.push(arg),
                }
            }
            let [asset] =
                <[String; 1]>::try_from(assets).map_err(|_| CliError::GltfInfoNeedsOneAsset)?;
            Ok(Command::GltfInfo {
                asset,
                mesh,
                images,
            })
        }
        "ename_web_build" => {
            let (mut package, mut release, mut webgl2, mut out) = (None, false, false, None);
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "-p" | "--package" => package = Some(value(&mut args, "-p")?),
                    "--release" => release = true,
                    "--webgl2" => webgl2 = true,
                    "--out" => out = Some(value(&mut args, "--out")?.into()),
                    flag => return Err(CliError::UnknownFlag(flag.to_owned())),
                }
            }
            Ok(Command::WebBuild {
                package,
                release,
                webgl2,
                out,
            })
        }
        "ename_web_serve" => {
            let (mut dir, mut port) = (None, 8080);
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "--dir" => dir = Some(value(&mut args, "--dir")?.into()),
                    "--port" => {
                        let text = value(&mut args, "--port")?;
                        port = text.parse().map_err(|_| CliError::BadPort(text))?;
                    }
                    flag => return Err(CliError::UnknownFlag(flag.to_owned())),
                }
            }
            Ok(Command::WebServe { dir, port })
        }
        "ename_export" => {
            let name = args.next().ok_or(CliError::ExportNeedsPlatform(None))?;
            if name == "clean" {
                let (mut platform, mut dist_only) = (None, false);
                for arg in args {
                    match arg.as_str() {
                        "--dist" => dist_only = true,
                        flag if flag.starts_with('-') => {
                            return Err(CliError::UnknownFlag(flag.to_owned()));
                        }
                        name => {
                            platform = Some(
                                Platform::parse(name)
                                    .ok_or(CliError::ExportNeedsPlatform(Some(name.to_owned())))?,
                            );
                        }
                    }
                }
                return Ok(Command::ExportClean {
                    platform,
                    dist_only,
                });
            }
            let platform =
                Platform::parse(&name).ok_or(CliError::ExportNeedsPlatform(Some(name)))?;
            let (mut package, mut release, mut loose, mut out) = (None, false, false, None);
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "-p" | "--package" => package = Some(value(&mut args, "-p")?),
                    "--release" => release = true,
                    "--loose" => loose = true,
                    "--out" => out = Some(value(&mut args, "--out")?.into()),
                    flag => return Err(CliError::UnknownFlag(flag.to_owned())),
                }
            }
            Ok(Command::Export {
                platform,
                package,
                release,
                loose,
                out,
            })
        }
        other => Err(CliError::Unknown(other.to_owned())),
    }
}

fn value(args: &mut impl Iterator<Item = String>, flag: &'static str) -> Result<String, CliError> {
    args.next()
        .filter(|value| !value.is_empty())
        .ok_or(CliError::FlagNeedsValue(flag))
}

#[cfg(test)]
mod tests {
    use super::{CliError, Command, parse};

    fn args(words: &[&str]) -> impl Iterator<Item = String> {
        words
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
            .into_iter()
    }

    #[test]
    fn each_flat_subcommand_parses() {
        assert_eq!(parse(args(&["ename_check"])), Ok(Command::Check));
        assert_eq!(parse(args(&["ename_fix"])), Ok(Command::Fix));
        assert_eq!(
            parse(args(&["ename_content_build"])),
            Ok(Command::ContentBuild)
        );
        assert_eq!(parse(args(&["ename_content_list"])), Ok(Command::List));
    }

    #[test]
    fn web_build_reads_its_flags() {
        assert_eq!(
            parse(args(&[
                "ename_web_build",
                "-p",
                "bin",
                "--release",
                "--out",
                "dist"
            ])),
            Ok(Command::WebBuild {
                package: Some("bin".into()),
                release: true,
                webgl2: false,
                out: Some("dist".into()),
            })
        );
        assert_eq!(
            parse(args(&["ename_web_build", "--out"])),
            Err(CliError::FlagNeedsValue("--out"))
        );
        assert_eq!(
            parse(args(&["ename_web_serve", "--port", "x"])),
            Err(CliError::BadPort("x".into()))
        );
    }

    #[test]
    fn export_takes_a_platform_and_flags() {
        assert_eq!(
            parse(args(&["ename_export", "windows", "--release", "--loose"])),
            Ok(Command::Export {
                platform: crate::export::Platform::Windows,
                package: None,
                release: true,
                loose: true,
                out: None,
            })
        );
        assert_eq!(
            parse(args(&["ename_export"])),
            Err(CliError::ExportNeedsPlatform(None))
        );
        assert_eq!(
            parse(args(&["ename_export", "amiga"])),
            Err(CliError::ExportNeedsPlatform(Some("amiga".into())))
        );
    }

    #[test]
    fn export_clean_takes_an_optional_platform() {
        assert_eq!(
            parse(args(&["ename_export", "clean"])),
            Ok(Command::ExportClean {
                platform: None,
                dist_only: false,
            })
        );
        assert_eq!(
            parse(args(&["ename_export", "clean", "windows", "--dist"])),
            Ok(Command::ExportClean {
                platform: Some(crate::export::Platform::Windows),
                dist_only: true,
            })
        );
        assert_eq!(
            parse(args(&["ename_export", "clean", "--release"])),
            Err(CliError::UnknownFlag("--release".into()))
        );
    }

    #[test]
    fn mv_takes_two_positional_paths() {
        assert_eq!(
            parse(args(&["ename_mv", "a/b.png", "a/c.png"])),
            Ok(Command::Mv {
                from: "a/b.png".into(),
                to: "a/c.png".into()
            })
        );
    }

    #[test]
    fn mv_without_both_paths_is_an_error() {
        assert_eq!(
            parse(args(&["ename_mv", "a/b.png"])),
            Err(CliError::MvNeedsTwoPaths)
        );
        assert_eq!(parse(args(&["ename_mv"])), Err(CliError::MvNeedsTwoPaths));
    }

    #[test]
    fn dep_src_takes_one_crate_name() {
        assert_eq!(
            parse(args(&["ename_dep_src", "big_space"])),
            Ok(Command::DepSrc {
                name: "big_space".into()
            })
        );
        assert_eq!(
            parse(args(&["ename_dep_src"])),
            Err(CliError::DepSrcNeedsName)
        );
        assert_eq!(
            parse(args(&["ename_dep_src", ""])),
            Err(CliError::DepSrcNeedsName)
        );
    }

    #[test]
    fn image_info_takes_one_or_more_assets() {
        assert_eq!(
            parse(args(&["ename_image_info", "a.png", "core::b"])),
            Ok(Command::ImageInfo {
                assets: vec!["a.png".into(), "core::b".into()]
            })
        );
        assert_eq!(
            parse(args(&["ename_image_info"])),
            Err(CliError::ImageInfoNeedsAsset)
        );
    }

    #[test]
    fn gltf_info_takes_one_asset_and_flags_in_any_order() {
        assert_eq!(
            parse(args(&[
                "ename_gltf_info",
                "--images",
                "core::a",
                "--mesh",
                "Tree"
            ])),
            Ok(Command::GltfInfo {
                asset: "core::a".into(),
                mesh: Some("Tree".into()),
                images: true
            })
        );
        assert_eq!(
            parse(args(&["ename_gltf_info", "a.glb"])),
            Ok(Command::GltfInfo {
                asset: "a.glb".into(),
                mesh: None,
                images: false
            })
        );
        assert_eq!(
            parse(args(&["ename_gltf_info", "a.glb", "b.glb"])),
            Err(CliError::GltfInfoNeedsOneAsset)
        );
        assert_eq!(
            parse(args(&["ename_gltf_info", "a.glb", "--mesh"])),
            Err(CliError::MeshNeedsSubstring)
        );
        assert_eq!(
            parse(args(&["ename_gltf_info", "a.glb", "--json"])),
            Err(CliError::UnknownFlag("--json".into()))
        );
    }

    #[test]
    fn no_subcommand_is_an_error() {
        assert_eq!(parse(args(&[])), Err(CliError::NoCommand));
    }

    #[test]
    fn an_unrecognised_name_is_an_error() {
        assert_eq!(
            parse(args(&["content"])),
            Err(CliError::Unknown("content".into()))
        );
    }
}
