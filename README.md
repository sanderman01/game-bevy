# ename

Bevy and the kitchen sink.

`ename` is an opinionated game engine distribution: a set of Rust crates on top of
[Bevy](https://bevy.org). It relates to Bevy the way Ubuntu relates to Linux, or LazyVim
to Neovim.

Bevy is the framework. It owns the main loop, the ECS and the plugin model, and it stays minimal
on purpose. `ename` does not change that model. It adds pre-wired plugins, tools and a content
pipeline inside it, picking the integrations for you:

- An editor (`egui` for now, while we wait for the bevy editor)
- In-game log event buffer, and an editor console with filtering
- Asset naming, referencing, and packaging
- Stage loading (scenes/worlds)
- A BRP socket and an MCP sidecar, so a coding agent can inspect and drive the running game
- `avian3d` physics integration
- Optional `big_space` grids for worlds larger than `f32` holds, in crates of their own

A game project depends on the crates it wants and starts writing gameplay.

This project **does not intend** to replace or supplant the Bevy project or Bevy crates.
As Bevy adds the same functionality, the parts here give way to the standard Bevy equivalents.

This project also serves as a testbed for some of my ideas e.g. asset alias over path or uuid.

## AI Disclaimer

I use agentic coding tools like Claude and Codex in developing this project,
partially in an effort to gain personal experience with those tools and that tech, and partially for productivity reasons.
I tend to be hands-on, giving agents small tasks and frequent human judgment.

I try to review most changes with a careful human eye, but code quality may still
vary as a result of using these tools, as not every piece of code gets the same level of human review attention.
This is a work in progress, and some areas are more polished than others.

## Status

Work in progress. Every crate is at version `0.0.0`, nothing is published, and there is no
stability promise of any kind. Names, APIs and on-disk file formats change without notice.

Codenamed `ename` until I decide the actual name.

Requires bevy = "0.20".

## The crates

| Crate | What it does |
| --- | --- |
| `example_game_bin` | Minimal example binary: engine plus game, no editor or agent tooling. |
| `example_game_editor_bin` | Example binary with the editor and agent tooling linked in. |
| `example_game_lib` | Where game-specific gameplay code goes. |
| `ename_engine` | Core runtime layer: camera rig, Avian physics glue, input, time control, log capture, stage loading, save sections, screenshots and video, performance sampling, command registry. |
| `ename_editor` | egui editor: dock layout, `Window` menu windows (hierarchy, inspector, resources, assets, console), selection, viewport, gizmos. Game-agnostic. |
| `ename_big_space` | Optional. The engine in a `big_space` world: nested grids, floating origin, grid-aware physics. |
| `ename_editor_big_space` | Optional. The editor in a `big_space` world. |
| `ename_application` | Where a game keeps its per-user files: persistent data and cache directories per OS. |
| `ename_asset_vfs` | Reading the asset tree as a filesystem, with `.zip` and `.tar` archives mounted as directories. |
| `ename_asset_alias` | Addressing an asset by name. `asset_server.load("alias://core::airship")` instead of a path. |
| `ename_asset_package` | Content packages: manifests, versions, load order, overrides. |
| `ename_asset_content` | Where the previous two meet, plus the plugin that installs both. |
| `ename_storage` | User storage for saves and presets: transactions over pluggable backends, a journaled filesystem backend. |
| `ename_filesystem_cache` | Disk cache for derived data such as baked textures: content-hashed keys, checksummed entries, pruning. |
| `ename_remote` | BRP server and custom methods for agent access. (Development only, never ship it.) |
| `ename_mcp` | MCP sidecar process. Lets a coding agent read and change the running game's world. Also the editor launcher behind `cargo game`. |
| `ename_xtask` | Command line tooling: content pipeline, asset inspection, browser build, desktop export. |

Dependencies point down only. The editor never links into a shipping build.

## Docs

- [docs/design.md](docs/design.md) -- decisions and why.
- [docs/code-style.md](docs/code-style.md) -- how the Rust is written.
- [docs/conventions.md](docs/conventions.md) -- axes, units, socket names, import settings.
- [docs/assets-aliases.md](docs/assets-aliases.md) -- how an asset gets a name.
- [docs/assets-packages.md](docs/assets-packages.md) -- search paths, manifests, load order.
- [docs/assets-catalog.md](docs/assets-catalog.md) -- content kinds and their descriptors.
- [docs/assets-archives.md](docs/assets-archives.md) -- reading `.zip` and `.tar` files as directories.
- [docs/user-storage.md](docs/user-storage.md) -- files and transactions for saves and other player data.
- [docs/save-sections.md](docs/save-sections.md) -- versioned sections of saved state, and migrations.
- [docs/web.md](docs/web.md) -- the browser build.
- [docs/export.md](docs/export.md) -- the desktop export.
- [docs/agent-tools.md](docs/agent-tools.md) -- driving the running game from a coding agent.
- [docs/agent-environment.md](docs/agent-environment.md) -- machine and repo facts for coding agents.
- [docs/known-crashes.md](docs/known-crashes.md) -- crashes the engine is known to have.

## Contributing

This project is not accepting issues or pull requests at this time. It is one person's project and
its shape changes faster than a review cycle could keep up with, so an open queue would waste your
time and mine. That may change once the APIs stop moving.

Reading the code, forking it and taking pieces for your own project are all fine. Both licenses
below allow it.

## License

MIT or Apache-2.0, at your option. See [LICENSE-MIT.txt](LICENSE-MIT.txt) and
[LICENSE-APACHE.txt](LICENSE-APACHE.txt).
