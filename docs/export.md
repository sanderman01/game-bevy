# The desktop export

`cargo xtask ename_export <platform>` writes a complete build of the game for one desktop
platform: one directory that can be zipped and handed out.

```sh
cargo xtask ename_export windows            # dev profile, into target/export/dist/windows
cargo xtask ename_export windows --release  # what you distribute
cargo xtask ename_export linux --release
```

- `<platform>` is `windows` (`x86_64-pc-windows-msvc`), `linux` (`x86_64-unknown-linux-gnu`) or
  `macos` (`aarch64-apple-darwin`).
- `-p <package>` builds another binary than the workspace's default.
- `--out <dir>` writes somewhere other than `target/export/dist/<platform>`. The directory is
  replaced.
- The build uses its own target dir, `target/export`, so it never waits on `target/`'s lock. A
  first build compiles the whole graph again.

## Cleaning up

A release build cache is several gigabytes per platform. `ename_export clean` removes it:

```sh
cargo xtask ename_export clean                  # all of target/export
cargo xtask ename_export clean windows          # that platform's build cache and its output
cargo xtask ename_export clean --dist           # only the outputs, target/export/dist
cargo xtask ename_export clean windows --dist   # only target/export/dist/windows
```

- With a platform, the build scripts and proc macros the platforms share stay
  (`target/export/debug`, `target/export/release`); the next export of it still recompiles the
  rest.
- With `--dist` the build cache stays, so the next export only links and copies.
- A directory written with `--out` is not tracked and stays. The game's sources are untouched:
  removing the hard-linked `assets/` removes links, not the files.

## Settings

The workspace `Cargo.toml` says what to ship:

```toml
[workspace.metadata.ename.export]
package = "my_game_bin"     # the binary to build
name = "mygame"             # the executable's name; the package's when left out
features = ["audio_device"] # the package's features to build with
assets = ["game"]           # directories under assets/ to ship; all of it when left out
```

The package's default features are always off: by convention they are the development ones
(`dev`: dynamic linking and the file watcher). Name what a shipping build needs in `features`.

## What the output is

- The executable.
- `assets/`, the listed asset directories as loose files, without dot-files. They are hard links
  where the filesystem allows, so the directory costs no space; do not edit files in it.

The game finds `assets/` beside its executable. Nothing else has to ship:

- Windows links the C runtime statically, so the player needs no Visual C++ redistributable.
  The other DLLs it imports are part of Windows.
- A release build for Windows should carry
  `#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]` in its
  `main.rs`, or a console window opens beside the game.

## Building for another platform

- Windows from Linux or macOS goes through [`cargo-xwin`](https://github.com/rust-cross/cargo-xwin):
  `cargo install cargo-xwin`, with `clang` and `lld` installed and the target added
  (`rustup target add x86_64-pc-windows-msvc`). Its first run downloads the Windows SDK and CRT
  from Microsoft, which accepts their licence.
- Every other combination must run on the platform itself.

## Trying a Windows export on Linux

Proton runs it without a Windows machine. With Steam's Proton and `umu-launcher`:

```sh
cd target/export/dist/windows
WINEPREFIX=/some/empty/dir GAMEID=umu-default \
  PROTONPATH="$HOME/.local/share/Steam/steamapps/common/Proton - Experimental" \
  umu-run ./mygame.exe
```

Or add the `.exe` in Steam with Games > Add a Non-Steam Game, and force a Proton version in its
Properties > Compatibility.

- Proton does not show the game's log. To read it, run a batch file holding
  `mygame.exe > game.log 2>&1` with `umu-run cmd /c run.bat`.
- Listing files is slow under Wine: a package of several hundred thousand loose files takes
  minutes to scan at startup (428,000 tiles took over two minutes), far longer than natively.
- Under Wine the engine turns accessibility tree updates off (`ename_engine::wine`): Wine's UI
  Automation crashes on the events AccessKit raises.
