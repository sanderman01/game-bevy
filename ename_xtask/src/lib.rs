//! `ename_xtask` -- the command line tool for this workspace's content pipeline, asset inspection
//! (`ename_gltf_info`, `ename_image_info`), and workspace helpers such as `ename_dep_src`.
//!
//! Depends on `ename_asset_alias` and `ename_asset_package` with `default-features = false`, so it
//! never links Bevy, and reads the same tree the running game does through `StdVfs` instead of an
//! `AssetReader`. See `scratch/content-addressing-design.md`'s Tooling section and
//! `docs/design/crate-layout.md`.
//!
//! Every subcommand is a function that takes its inputs and returns a value, callable from a test
//! with no `env::args()` or process spawn involved. `main.rs` is the only place that reads argv,
//! decides the project's real asset root and search paths, and turns a result into an `ExitCode`.
//!
//! [`web`] and [`export`] still link no Bevy: each runs a second cargo to build the game, for the
//! browser or for a desktop platform.

pub mod check;
pub mod cli;
pub mod content_build;
pub mod dep_src;
pub mod export;
pub mod fix;
pub mod gltf_info;
pub mod image_info;
pub mod list;
pub mod mv;
pub mod policy;
pub mod read_asset;
mod scan;
pub mod web;
