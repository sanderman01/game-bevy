@~/AGENTS.md

# Bevy Game — Project Guide

Supplements [~/AGENTS.md]. This file covers only what is specific to this project.
Where the two overlap, this file wins.

## Where things are written down

| Document | Covers |
| --- | --- |
| [README.md](README.md) | Overview: what this project is. |
| [docs/design.md](docs/design.md) | Design record: every decision, its reasoning, and which questions are still open. Indexes the per-topic files in `docs/design/`. Read it before doing design work. |
| [docs/conventions.md](docs/conventions.md) | Things like coordinate system axes handedness, units, socket names, exact import/export settings. |
| [docs/agent-tools.md](docs/agent-tools.md) | How to drive the running game from a coding agent: the MCP tools, what they can see, and how to run them. |
| [docs/code-style.md](docs/code-style.md) | How the Rust code is written: modern Rust, lifetime rules, crates, dependencies, and API hygiene. Read it before writing or reviewing code. |
| [docs/agent-environment.md](docs/agent-environment.md) | This machine and repo for agents: shell quoting, processes, disk, git commands that lose work, tests, logs, dependency source, review sandboxes, subagent reports. |
| [docs/web.md](docs/web.md) | The browser build: building, serving and publishing it, and what it leaves out. |
| [docs/export.md](docs/export.md) | The desktop export: one directory with the game and its assets, per platform, and cross-compiling Windows from Linux. |

## What this project is

## Architecture rules

- New or changed functionality must work on Linux, macOS and Windows. Avoid Linux-only
  mechanisms (`/proc`, signals as the only stop path, bash-only scripts); prefer Rust and
  cross-platform crates, with per-OS arms behind one abstraction where needed. Existing shell
  scripts may stay as they are.
- Write new scripts in Rust or modern Python 3 rather than shell, since both run on every
  platform. In Python, use `pathlib`, `subprocess.run` and f-strings; no Python 2 idioms.
- Experiment and debug toggles are debug switches (`ename_engine::debug_switch`), never env vars;
  set them at runtime with `debug_set`. See [docs/code-style.md](docs/code-style.md#debug-toggles).

## Version Control

- At the start of a task, switch to a new branch.
- For each logical self-contained independent set of changes, do a commit after veryifying correctness and build success.
- Only commit those files that you have been working on during that task or session.
- If a task is long or complex, then split work over multiple commits.
- If you have not commited at the end of a task. Then do so before prompting the user.
- Follow the Conventional Commits specification for commit messages. Scope should be a specific topic. 
- **Keep commit messages short, one or two sentences max.**

## Building and testing

Use the cargo aliases from `.cargo/config.toml`: `cargo dev-clippy`, `cargo dev-build` and
`cargo dev-test` (add `-p <crate>` to narrow tests). They all pass the `dev` feature, so every
command shares one Bevy build in `target/`.

- Always build with `dev`. Never run plain `cargo build`, `cargo clippy` or `cargo test -p <crate>`
  without it: each other feature set rebuilds Bevy and fills `target/` with copies. `dev` is good
  enough for tests, profiling and benchmarking; build release only when asked.
- Keep to one feature set. Don't add `--release`, `--no-default-features` or extra `--features`
  unless the task needs that build.
- `airshipgame` depends on this workspace. Don't work on both in parallel: finish the `game`
  side first (built, tested, reviewed), then start on `airshipgame`. Never edit `game` while an
  `airshipgame` build runs.

To test at runtime, start the editor with `game_start` (MCP) or `cargo game start`, and rebuild
it with `game_restart` / `cargo game restart`; never `pkill`. They run `example_game_editor_bin`,
the only target that links `ename_remote`, so the only one the MCP tools in
[docs/agent-tools.md](docs/agent-tools.md) can reach. On the CLI, pass `--owner` (from
`cargo game owner --new`). Stop or restart only games you or your parent agent started; stop
others only when the user asks. Stop yours before you finish, unless you leave one running for
the user to inspect; then say so. When `ename_mcp` changed, build the sidecar with
`cargo mcp-build`, then ask the user for `/mcp reconnect` (you cannot).
Read [docs/agent-environment.md](docs/agent-environment.md) before running processes, tests or
git commands that discard changes. Find a dependency's source with
`cargo xtask ename_dep_src <crate>`, never by globbing `~/.cargo` or `find /`.

## Code style

See [docs/code-style.md](docs/code-style.md). Read it before writing Rust code. Prefer Bevy code standard over generic Rust code standards unless enforced by cargo fmt. `cargo fmt` always wins.

## Assets and config

- **Never edit or commit binary assets, unless specifically requested.**  When a change requires one, give the user precise in-editor steps and values to set.
- Read a `.glb` or image with `cargo xtask ename_gltf_info` / `ename_image_info`, not by hand
  ([assets-packages.md](docs/assets-packages.md#tooling)). Ask the running game what loaded or
  failed with `asset_list` and `asset_inspect`
  ([agent-tools.md](docs/agent-tools.md#assets-and-content)).
