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
- `--loose` ships every package as loose files instead of one `.zip` each.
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
archive = true              # each package as one .zip; on when left out
```

The package's default features are always off: by convention they are the development ones
(`dev`: dynamic linking and the file watcher). Name what a shipping build needs in `features`.

## What the output is

- The executable.
- `assets/`, the listed asset directories without dot-files. Each package in them is one
  archive, `assets/game/core.zip` for `assets/game/core`; see [Package archives](#package-archives).
  Everything else is loose files, hard links where the filesystem allows, so they cost no space;
  do not edit files in the output.

The game finds `assets/` beside its executable. Nothing else has to ship:

- Windows links the C runtime statically, so the player needs no Visual C++ redistributable.
  The other DLLs it imports are part of Windows.
- A release build for Windows should carry
  `#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]` in its
  `main.rs`, or a console window opens beside the game.

## Package archives

A directory holding a `package-info.toml` ships as `<directory>.zip`, which the game mounts as
that directory ([asset archives](assets-archives.md)). A package of several hundred thousand loose
files takes minutes to list at startup on a slow filesystem (Wine, a cold disk); its archive's
index is one contiguous read. Under Proton, the scan of 427,000 assets went from over two minutes to
four seconds.

- The game must read `.zip`: the engine's `zip` feature has to be on in the exported build. The
  export checks with `cargo tree` before building and stops when it is not, since such a game
  starts and finds no packages.
- `--loose`, or `archive = false` in the settings, ships loose files as before.
- The archives are copies, not hard links: the output takes the packages' size on disk.
- The asset root itself and a package nested in another package are not archived on their own.
  Two outputs with one name, a package `core/` beside a file `core.zip`, stop the export.

### The same files give the same bytes

Delivery systems that diff builds, SteamPipe among them, upload and download only the parts of a
file that changed. So an archive's bytes depend on nothing but its members' paths and contents:

- Members are sorted by path, byte order, whatever order the filesystem lists them in.
- Every member carries the same date (1980-01-01), mode (`rw-r--r--`) and "made by" system
  (Unix), on every host. There are no extra fields, comments or directory entries.
- Members are Stored, not compressed, so no compressor version is involved. Delivery systems
  compress on their own, and the game reads a member with one positioned read.
- The writer is the engine's own (`ename_xtask`'s `export/archive.rs`), not a crate whose
  defaults could move. A test pins the bytes of a small archive.

What still moves bytes:

- A file that grows or shrinks shifts every member behind it in path order, and a changed file
  rewrites its record in the directory at the end. The shifted bytes are unchanged, but a system
  that cuts files into fixed-position chunks sees them as new. A package is the unit: split a
  very large one into several packages to bound that.
- The source files themselves: a checkout that rewrites line endings, or a generated asset whose
  generator is not deterministic, gives different members.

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
WINEPREFIX="$HOME/.cache/mygame-wine" GAMEID=umu-default \
  PROTONPATH="$HOME/.local/share/Steam/steamapps/common/Proton - Experimental" \
  umu-run ./mygame.exe
```

Keep `WINEPREFIX` outside the project directory. A prefix holds `dosdevices/z:`, a link to `/`.
The dev build's asset watcher walks the whole project root, follows links and panics on the
first directory it cannot read, so a prefix inside the project stops the game from starting.

Or add the `.exe` in Steam with Games > Add a Non-Steam Game, and force a Proton version in its
Properties > Compatibility.

- Proton does not show the game's log. To read it, run a batch file holding
  `mygame.exe > game.log 2>&1` with `umu-run cmd /c run.bat`.
- Listing files is slow under Wine: with `--loose`, a package of several hundred thousand loose
  files takes minutes to scan at startup (428,000 tiles took over two minutes), far longer than
  natively.
- Under Wine the engine turns accessibility tree updates off (`ename_engine::wine`): Wine's UI
  Automation crashes on the events AccessKit raises.
