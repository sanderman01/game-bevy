# Design record

Decisions, their reasoning, and the questions still open. `docs/code-style.md` says how code is
written; this file says why the project is shaped the way it is. Record a decision here before
acting on it.

## Contents

- [Crate layout](design/crate-layout.md). Naming, the layer graph, where composition happens, and
  how a constraint or a third-party type crosses a crate boundary.
- [Agent tooling](design/agent-tooling.md). Why the MCP server is a second process, how entities
  and positions cross the boundary, and what the agent can see.
- [Asset aliases](assets-aliases.md). How an asset gets a name, and how the alias source resolves
  it.
- [Asset packages](assets-packages.md). Search paths, manifests, and load order.
- [Content catalog](assets-catalog.md). Content kinds by file extension, the catalog of their
  descriptors, readiness, and unknown-field warnings.
- [Asset archives](assets-archives.md). Reading `.zip` and `.tar` files as directories of the
  asset tree.
- [User storage](user-storage.md). Files, keys and transactions for saves and other player
  data, pluggable backends, the filesystem backend's journal, and the backend conformance suite.
- [Save sections](save-sections.md). Named, versioned sections of saved state, each owned by one
  system: capture, check before applying, migrations, and sections kept for a later write.
- [Commands and jobs](design/commands.md). How a crate registers functionality once for the
  agent tools and a future console, and how slow work is tracked.
- [Waiting](design/waiting.md). How an agent waits for the game to settle or for a condition,
  without sleeps, and what settle probes are.
- [Video capture](design/video-capture.md). Why recording pipes raw frames to an `ffmpeg`
  process, how a duration is written, and when a recording ends early.
- [Performance sampling](design/perf-sampling.md). How frame, CPU and GPU time per camera are
  measured and attributed, how noise and machine load are reported, and the debug overlay with its Statistics pane.
- [Floating origin](design/floating-origin.md). Who holds big_space's `FloatingOrigin`, and why the
  engine elects it rather than the stage file naming it.
- [Input is intent](#input-is-intent)
- [Debug overlays](#debug-overlays)
- [Bevy dependencies](#bevy-dependencies)
- [Assets](#assets)
- [Open questions](#open-questions)
- [Known gaps](#known-gaps)

## Input is intent

`ename_editor::camera` owns its own scene camera end to end: the Unreal-style key/mouse bindings
and how they are applied, both. `ename_engine::bigspace::camera` no longer owns any binding or
intent type; it owns only the generic mechanic of keeping an entity attached to the nearest
big_space `Grid` (`GridFollowCamera`, `GridFollowPlugin`) and the `GridCameraSystems::Apply`
ordering point that a layer above orders its own grid-attached input-writing system against, so it
runs before big_space's `camera_controller` consumes the same frame's input. Two crates each
half-knowing one key binding is what produced the W/E clash between the gizmo shortcuts and the
fly camera; owning both halves in one crate is what fixed it.

`EditorCamera` is a `GridFollowCamera`, so it rides whichever grid is nearest while one exists, and
flies free (a plain `Transform`, no `CellCoord`) when none does. `ename_editor::camera` picks
between big_space's own grid-relative `camera_controller` and its own free-flight integrator each
frame based on which is true, ordering the two apply systems in one `.chain()` so exactly one of
them ever observes and clears that frame's intent. `fly_camera_active` in `ename_editor::camera` is
the one place the W/E-claiming rule is written down. While the right mouse button is held the fly
camera claims the keyboard and the gizmo's W/E/R/X shortcuts stand down.

## Debug overlays

avian3d's `PhysicsDebugPlugin` and big_space's `BigSpaceDebugPlugins` are always installed, as
members of `EnginePlugins` of their own (not inside `PhysicsIntegrationPlugin`, which then runs in
headless tests without gizmos), and both overlays start off. `ename_engine::debug_overlay::DebugOverlays` holds both, registered as
the debug switches `overlay.physics` and `overlay.grids` (see
[agent-tooling.md](design/agent-tooling.md#debug-switches)); the editor's `View` menu, the
`debug.*` commands and any key a game binds all go through that registry. Installing them unconditionally and
switching them at runtime beats a cargo feature: the question "is the collider where I think it
is" comes up mid-session, and a feature answers it only after a rebuild.

big_space's side is the exception: `BigSpaceDebugPlugins` and `overlay.grids` come only with
`ename_engine`'s `big_space_debug` feature, together with big_space's hierarchy validation, which
`EnginePlugins` otherwise disables. Validation and the spatial hashing the grid gizmos need cost
several milliseconds of main-thread time every frame, gizmos off or not, and a switch cannot
remove a plugin's systems. Tests that build on `BigSpaceDefaultPlugins` directly still validate in
any build with debug assertions.

Switching them means writing `GizmoConfig::enabled` on the groups the two plugins draw through.
avian has one group of its own, `PhysicsGizmos`, and that is the whole story there. big_space
splits over two: the grid axes go through a group private to that crate, reachable only by
reflected type path, and the cell partition bounds through Bevy's *default* group. So the default
group is, in this project, big_space's -- which is why the editor's own pointer-hit gizmos moved
into `EditorGizmos`. Anything new that draws gizmos needs its own group too, or it disappears with
the grid overlay.

`overlay.debug` (`F3`) is the third overlay switch, the `debug` field of `DebugOverlays`. It is
not a gizmo: it spawns a bevy_ui debug overlay per view, columns of panes down both sides that
game code adds to, and despawns it when off. The Statistics pane is one of them. See
[perf-sampling.md](design/perf-sampling.md#debug-overlay-and-statistics-pane).

## Bevy dependencies

Depend on `bevy` and use its re-exports (`bevy::camera`, `bevy::window`, `bevy::reflect`,
`bevy::log`). A direct sub-crate pin puts two `bevy_reflect` versions in the graph the moment Bevy
bumps one, and the resulting type errors read as nonsense.

`dynamic_linking` and `dev` are features of the binary, never of a library. Only the `example_*_bin`
crates declare them, each behind its own `dev` feature, which its defaults turn on.
So any workspace-wide command resolves Bevy with `dynamic_linking` and `target/` holds one copy.
Build a subset that leaves both binaries out, `cargo check -p ename_engine` for
instance, and Bevy resolves without it: a second copy and a full rebuild each way. The
`cargo dev-build` / `dev-run` / `dev-clippy` / `dev-test` aliases in `.cargo/config.toml` are the
workspace-wide commands written out, so reaching for one avoids that.

`reflect_auto_register` is on workspace-wide already, through `bevy`'s defaults
(`default` -> `3d` -> `default_app`). Forbidding a library to turn it on is not enforceable without
`default-features = false`, which is not worth it today. Revisit if the engine crates are ever
consumed outside this workspace.

Compile-time log filtering (`log`'s `max_level_*` features) is not configured. Those features are
global and additive across the whole graph, so only the top-level binary may set them, and there is
no shipping build yet.

## Assets

Content assets should be referred to through aliases. An alias is a unique human readable identifier
and  pointer to an asset. Multiple packages can define the same alias. This allows content packages
to override and replace assets originally defined elsewhere.

See [asset aliases](assets-aliases.md), [asset packages](assets-packages.md) and the
[content catalog](assets-catalog.md).

Depending on local development environment, `assets/` may be a dir or symlink outside the repository.
This is where all content assets live. Only test fixtures assets live in crates.

`.cargo/config.toml` points `BEVY_ASSET_ROOT` at the workspace root containing `assets/`,
but Cargo only applies `[env]` to `cargo run` and `cargo test`.
A binary aunched straight from `target/` falls back to Bevy's executable-directory heuristic and gets
 a different asset root. That is not a bug. That is by-design on the side of Bevy.

## Open questions

- **Stage format.** `ename_engine::stage` loads/saves stage content via `bevy_world_serialization`
  (`.scn.ron`); the editor's File menu (`docs/superpowers/plans/2026-09-14-stage-file-menu.md`)
  wires it up. The `Template` trait landing in `bevy_ecs` says upstream is heading somewhere
  better long-term; revisit the format itself if that lands.
- **Undo.** Every feature mutates the `World` directly, so retrofitting undo means rewriting every
  feature. `ename_remote` mutates the same `World` over BRP, so the design has to cover that path
  too. Decide before the editor grows past its handful of mutation sites.
- **Hot reload.** Shapes the whole layout. Fyrox-style hot reload requires `prefer-dynamic` and a
  game-as-plugin structure, a different crate graph from [crate layout](design/crate-layout.md).
- **`docs/bevy-best-practices.md`.** 575 lines written against Bevy 0.11-0.14 with an outdated-API
  table at the top. Background reading or dead weight, undecided.
- **Publishing.** `big_space` is a git dependency pinned to a rev, and crates.io rejects any crate
  with one. Versioning the engine crates means git tags, not crates.io, unless big_space gets a
  release or is vendored.

## Known gaps

- The editor has no command layer, so every panel mutates the `World` directly. Undo later means
  touching every mutation site; there are five today, the four `bevy_inspector` calls in
  `panels.rs` and the transform gizmo drag.
  The [commands](design/commands.md) in `ename_engine::command` are not that layer: they expose
  functionality to the agent tools and a future console, and record nothing to undo.
- `ename_engine::bigspace::grid` exposes `big_space::Grid` in its signatures, so every consumer is
  pinned to that git revision. Accepted deliberately; newtype it if the engine is ever consumed
  outside this workspace.
- The asset crates and `example_game_lib` have integration tests that run a headless `App`
  (`ename_asset_alias/tests/alias_reader.rs` and `alias_scan.rs`,
  `ename_asset_content/tests/alias_source.rs`,
  `example_game_lib/tests/stage_addressing.rs`), using `TaskPoolPlugin` plus `AssetPlugin` over
  committed fixture trees in each crate's own `tests/fixtures`, never the `assets/` symlink, which
  is not present on a fresh clone. The walk itself needs none of that, because it runs through a
  `Vfs` trait: `ename_asset_alias/tests/asset_discovery.rs` drives it over an in-memory `FakeVfs`
  and `ename_asset_package/tests/package_scan.rs` over `StdVfs` against a fixture tree, with no
  `App` and no Bevy in the graph either way. A `.meta` names its loader by Rust type path, and that
  path is scoped to the test binary that defines the type, so the one fixture carrying a `.meta`
  sits outside the tree `alias_scan.rs` walks. Nothing that needs a renderer or a window is covered:
  `ename_editor` still has no tests, and `StagePlugin`'s own tests (`ename_engine/tests/stage_*.rs`)
  are headless, needing no window either. A harness for a windowed/rendering test needs
  `MinimalPlugins` plus `BigSpaceDefaultPlugins`, because transform propagation comes from
  big_space and this project disables Bevy's `TransformPlugin`.
- `GameState::{Loading, Stage, Play}` all live in one `App` with the editor resident. The moment
  `Play` mutates the world, entering and leaving play will destroy authored state.
- Frame pacing for input lag (`bevy_framepace`) was a commented-out plugin line before the refactor
  and did not survive it. Evaluated, not adopted.
