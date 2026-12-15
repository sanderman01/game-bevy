# ename

Bevy and the kitchen sink.

`ename` is an opinionated game engine distribution: a set of Rust crates on top of
[Bevy](https://bevyengine.org). It relates to Bevy the way Ubuntu relates to Linux, or LazyVim
to Neovim.

Bevy is the framework. It owns the main loop, the ECS and the plugin model, and it stays minimal
on purpose. `ename` does not change that model. It adds pre-wired plugins, tools and a content
pipeline inside it, picking the integrations for you:

- An editor (`egui` for now, while we wait for the bevy editor)
- In-game log event buffer and console with filtering
- Asset naming, referencing, and packaging
- Stage loading (scenes/worlds)
- A BRP socket and an MCP sidecar, so a coding agent can inspect and drive the running game
- `big_space` floating origin and `avian3d` physics integration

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
Some area of the code and docs I consider good quality, while others are best considered as AI slop to be cleaned up later.

## Status

Work in progress. Every crate is at version `0.0.0`, nothing is published, and there is no
stability promise of any kind. Names, APIs and on-disk file formats change without notice.

Codenamed `ename` until I decide the actual name.

Requires bevy = "0.19".

## The crates

| Crate | What it does |
| --- | --- |
| `example_game_bin` | Minimal example binary: engine plus game, no editor or agent tooling. |
| `example_game_editor_bin` | Example binary with the editor and agent tooling linked in. |
| `example_game_lib` | Where game-specific gameplay code goes. |
| `ename_engine` | Core runtime layer: camera rig, `big_space` floating origin, Avian physics glue, input, time control, log capture. |
| `ename_editor` | egui editor: dock layout, `Window` menu windows (hierarchy, inspector, console), selection, viewport, gizmos. Game-agnostic. |
| `ename_asset_alias` | Addressing an asset by name. `asset_server.load("alias://core::airship")` instead of a path. |
| `ename_asset_package` | Content packages: manifests, versions, load order, overrides. |
| `ename_asset_content` | Where the previous two meet, plus the plugin that installs both. |
| `ename_storage` | User storage for saves and presets: transactions over pluggable backends, a journaled filesystem backend. |
| `ename_filesystem_cache` | Disk cache for derived data such as baked textures: content-hashed keys, checksummed entries, pruning. |
| `ename_remote` | BRP server and custom methods for agent access. (Development only, never ship it.) |
| `ename_mcp` | MCP sidecar process. Lets a coding agent read and change the running game's world. |
| `ename_xtask` | Command line content pipeline tooling. |

Dependencies point down only. The editor never links into a shipping build.

## Docs

- [docs/design.md](docs/design.md) -- decisions and why.
- [docs/code-style.md](docs/code-style.md) -- how the Rust is written.
- [docs/conventions.md](docs/conventions.md) -- axes, units, socket names, import settings.
- [docs/agent-tools.md](docs/agent-tools.md) -- driving the running game from a coding agent.

## Contributing

This project is not accepting issues or pull requests at this time. It is one person's project and
its shape changes faster than a review cycle could keep up with, so an open queue would waste your
time and mine. That may change once the APIs stop moving.

Reading the code, forking it and taking pieces for your own project are all fine. Both licenses
below allow it.

## License

MIT or Apache-2.0, at your option. See [LICENSE-MIT.txt](LICENSE-MIT.txt) and
[LICENSE-APACHE.txt](LICENSE-APACHE.txt).
