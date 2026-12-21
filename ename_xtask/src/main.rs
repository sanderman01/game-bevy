//! `ename_xtask` -- the command line tool for this workspace's content pipeline and helpers.
//! Run through the `xtask` cargo alias: `cargo xtask <subcommand>` (see `.cargo/config.toml`).

use ename_xtask::{
    check, cli, content_build, dep_src,
    export::{self, Export},
    fix,
    gltf_info::{GltfOptions, gltf_info},
    image_info, list, mv, policy,
    read_asset::{ScanPolicy, is_alias, read_asset},
    web::{self, WebBuild},
};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    let command = match cli::parse(std::env::args().skip(1)) {
        Ok(command) => command,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
    };

    match command {
        cli::Command::Check => {
            let asset_root = Path::new(policy::ASSET_ROOT);
            let search_paths = policy::search_paths();
            let Some(load_order_path) = load_order_path() else {
                return ExitCode::FAILURE;
            };
            let kinds = match workspace_content_kinds() {
                Ok(kinds) => kinds,
                Err(err) => {
                    eprintln!("ename_check: {err}");
                    return ExitCode::FAILURE;
                }
            };
            if check::check(
                asset_root,
                &search_paths,
                load_order_path.as_deref(),
                &kinds,
            ) {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        cli::Command::List => {
            let asset_root = Path::new(policy::ASSET_ROOT);
            let search_paths = policy::search_paths();
            let Some(load_order_path) = load_order_path() else {
                return ExitCode::FAILURE;
            };
            list::list(asset_root, &search_paths, load_order_path.as_deref());
            ExitCode::SUCCESS
        }
        cli::Command::ContentBuild => {
            content_build::content_build();
            ExitCode::SUCCESS
        }
        cli::Command::Fix => {
            let asset_root = Path::new(policy::ASSET_ROOT);
            let search_paths = policy::search_paths();
            let Some(load_order_path) = load_order_path() else {
                return ExitCode::FAILURE;
            };
            let summary = fix::fix(asset_root, &search_paths, load_order_path.as_deref());
            println!(
                "wrote {} new .alias files, assigned {} guids, {} failed, {} skipped inside archives",
                summary.created, summary.guids_assigned, summary.failed, summary.archived
            );
            if summary.failed > 0 {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
        cli::Command::Mv { from, to } => match mv::mv(Path::new(policy::ASSET_ROOT), &from, &to) {
            Ok(moved) => {
                for m in &moved {
                    println!(
                        "{} {} -> {}",
                        if m.via_git { "git mv" } else { "mv" },
                        m.from.display(),
                        m.to.display()
                    );
                }
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("ename_mv: {err}");
                ExitCode::FAILURE
            }
        },
        cli::Command::DepSrc { name } => dep_src(&name),
        cli::Command::WebBuild {
            package,
            release,
            webgl2,
            out,
        } => {
            let options = WebBuild {
                package,
                release,
                webgl2,
                out: out.unwrap_or_else(|| web::DEFAULT_OUT.into()),
            };
            match web::web_build(
                &options,
                Path::new(policy::ASSET_ROOT),
                &policy::search_paths(),
            ) {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    eprintln!("ename_web_build: {err}");
                    ExitCode::FAILURE
                }
            }
        }
        cli::Command::WebServe { dir, port } => {
            let dir = dir.unwrap_or_else(|| web::DEFAULT_OUT.into());
            match web::serve(&dir, port) {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    eprintln!("ename_web_serve: {err}");
                    ExitCode::FAILURE
                }
            }
        }
        cli::Command::Export {
            platform,
            package,
            release,
            loose,
            out,
        } => {
            let options = Export {
                platform,
                package,
                release,
                out,
                loose,
            };
            match export::export(&options, Path::new(policy::ASSET_ROOT)) {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    eprintln!("ename_export: {err}");
                    ExitCode::FAILURE
                }
            }
        }
        cli::Command::ExportClean {
            platform,
            dist_only,
        } => {
            let options = export::Clean {
                platform,
                dist_only,
            };
            match export::clean(options) {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    eprintln!("ename_export clean: {err}");
                    ExitCode::FAILURE
                }
            }
        }
        cli::Command::ImageInfo { assets } => {
            let Some(load_order_path) = load_order_path_for(&assets) else {
                return ExitCode::FAILURE;
            };
            let search_paths = policy::search_paths();
            let scan = ScanPolicy::new(
                Path::new(policy::ASSET_ROOT),
                &search_paths,
                load_order_path.as_deref(),
            );
            let mut ok = true;
            for asset in &assets {
                match read_asset(asset, &scan).and_then(|file| image_info::image_info(&file)) {
                    Ok(block) => print!("{block}"),
                    Err(err) => {
                        eprintln!("ename_image_info: {err}");
                        ok = false;
                    }
                }
            }
            if ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        cli::Command::GltfInfo {
            asset,
            mesh,
            images,
        } => {
            let Some(load_order_path) = load_order_path_for(std::slice::from_ref(&asset)) else {
                return ExitCode::FAILURE;
            };
            let search_paths = policy::search_paths();
            let scan = ScanPolicy::new(
                Path::new(policy::ASSET_ROOT),
                &search_paths,
                load_order_path.as_deref(),
            );
            match read_asset(&asset, &scan) {
                Ok(file) => {
                    let report = gltf_info(&file, &GltfOptions { mesh, images }, &scan);
                    print!("{}", report.text);
                    // A file only summarized from its raw JSON is a malformed one.
                    if report.read_fully {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::FAILURE
                    }
                }
                Err(err) => {
                    eprintln!("ename_gltf_info: {err}");
                    ExitCode::FAILURE
                }
            }
        }
    }
}

/// The load order file for the project names in the environment, or `None` after printing why
/// the override could not be used.
fn load_order_path() -> Option<Option<PathBuf>> {
    // A value that is not Unicode is passed on lossily, so name validation rejects it by name.
    let var = |name| match std::env::var(name) {
        Ok(value) => Some(value),
        Err(std::env::VarError::NotPresent) => None,
        Err(std::env::VarError::NotUnicode(value)) => Some(value.to_string_lossy().into_owned()),
    };
    match policy::project_names(
        var(policy::ORGANISATION_NAME_ENV),
        var(policy::PROJECT_NAME_ENV),
    ) {
        Ok((organisation, project)) => Some(policy::load_order_path(&organisation, &project)),
        Err(err) => {
            eprintln!("{err}");
            None
        }
    }
}

/// The content kinds in the `Cargo.toml` of the directory this runs in, the workspace root: none
/// when there is no such file.
fn workspace_content_kinds() -> Result<ename_asset_package::ContentKinds, String> {
    let path = Path::new("Cargo.toml");
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ename_asset_package::ContentKinds::default());
        }
        Err(err) => return Err(format!("{}: {err}", path.display())),
    };
    ename_asset_package::ContentKinds::from_workspace_manifest(&text)
        .map_err(|err| format!("{}: {err}", path.display()))
}

/// [`load_order_path`], read only when one of `assets` is an alias: a plain path needs no scan,
/// so a broken name override must not stop it.
fn load_order_path_for(assets: &[String]) -> Option<Option<PathBuf>> {
    if assets.iter().any(|asset| is_alias(asset)) {
        load_order_path()
    } else {
        Some(None)
    }
}

/// Runs `cargo metadata` in the current directory, so it answers for the caller's workspace.
fn dep_src(name: &str) -> ExitCode {
    // `cargo run` sets `CARGO` to the cargo that launched us.
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let metadata = |all_features: bool| {
        let mut command = Command::new(&cargo);
        command.args(["metadata", "--format-version", "1", "--locked", "--offline"]);
        if all_features {
            command.arg("--all-features");
        }
        command.output()
    };
    // `--all-features` reaches lock entries only optional features pull in. Offline it fails if
    // such a crate was never downloaded, so fall back to the default features.
    let mut complete = true;
    let output = match metadata(true) {
        Ok(output) if output.status.success() => Ok(output),
        _ => {
            eprintln!(
                "ename_dep_src: --all-features metadata failed; listing default features only"
            );
            complete = false;
            metadata(false)
        }
    };
    let output = match output {
        Ok(output) => output,
        Err(err) => {
            eprintln!("ename_dep_src: could not run cargo metadata: {err}");
            return ExitCode::FAILURE;
        }
    };
    if !output.status.success() {
        let _ = std::io::stderr().write_all(&output.stderr);
        return ExitCode::FAILURE;
    }
    let metadata = match dep_src::Metadata::from_json(&output.stdout) {
        Ok(metadata) => metadata,
        Err(err) => {
            eprintln!("ename_dep_src: could not read cargo metadata output: {err}");
            return ExitCode::FAILURE;
        }
    };

    let found = dep_src::find(&metadata, name);
    if found.is_empty() {
        if complete {
            eprintln!("{name} is not in this workspace's Cargo.lock");
        } else {
            eprintln!(
                "{name} is not in this workspace's default-feature graph; the list may be incomplete"
            );
        }
        for near in dep_src::near_misses(&metadata, name, 10) {
            eprintln!("  {near}");
        }
        return ExitCode::FAILURE;
    }
    for source in &found {
        println!("{source}");
    }
    let mut versions: Vec<&str> = found.iter().map(|s| s.version.as_str()).collect();
    versions.dedup();
    if let [_, .., last] = versions.as_slice() {
        eprintln!(
            "{} versions; cargo tree --target all --all-features -i {}@{} shows who pulls each in",
            versions.len(),
            found[0].name,
            last
        );
    }
    ExitCode::SUCCESS
}
