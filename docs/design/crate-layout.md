# Crate layout

Part of the [design record](../design.md).

The long-form analysis behind this is in `scratch/crate-structure-review.md`.

## Naming

Project codename is `ename`. Every engine-side crate is prefixed with it: `ename_engine`,
`ename_application`, `ename_filesystem_cache`, `ename_asset_vfs`, `ename_asset_alias`,
`ename_asset_package`, `ename_asset_content`, `ename_storage`, `ename_big_space`, `ename_editor`,
`ename_editor_big_space`, `ename_remote`, `ename_mcp`, `ename_xtask`. Bare names like `engine` and
`editor` collide with anything and resolve independently once there is more than one workspace.

`example_` crates are the exception: these are demo crates showing how a game project consumes
the engine crates, not part of the engine itself, so they take the `example_` prefix instead.
`example_game_lib` is the demo gameplay code. Two binaries compose it with the engine:
`example_game_bin` is the minimal case, engine plus game and nothing else; `example_game_editor_bin`
is the same composition with the editor and agent tooling linked in. The workspace's `members` glob
lists both prefixes.

## Layer graph

```
example_game_bin (bin)        -> ename_engine, ename_big_space, example_game_lib
example_game_editor_bin (bin) -> ename_engine, ename_big_space, example_game_lib, ename_editor,
                                 ename_editor_big_space, ename_remote
ename_remote                  -> ename_engine
example_game_lib              -> ename_engine
ename_editor_big_space        -> ename_editor, ename_big_space, ename_engine
ename_editor                  -> ename_engine
ename_big_space               -> ename_engine, avian3d, big_space
ename_engine                  -> ename_application, ename_asset_alias, ename_asset_content,
                                 ename_filesystem_cache, ename_storage, bevy, avian3d, serde,
                                 schemars, texpresso
ename_application             -> dirs, thiserror   (no first-party deps, no bevy)
ename_filesystem_cache        -> ename_application, blake3, bytemuck, tracing   (no bevy)
ename_storage                 -> futures-lite, thiserror, tracing   (no first-party deps)
                                 + async-channel, async-lock, blocking, off wasm
                                 + bevy, behind the default `bevy` feature
ename_asset_content           -> ename_asset_alias, ename_asset_package, ename_asset_vfs, async-lock, bevy,
                                 ron, serde, serde_ignored, thiserror
ename_asset_package           -> ename_asset_alias, ename_asset_vfs, semver, serde, toml, thiserror, tracing
                                 + bevy, behind the default `bevy` feature
ename_asset_alias             -> ename_asset_vfs, async-lock, serde, toml, glob, uuid, thiserror
                                 + bevy, behind the default `bevy` feature
ename_asset_vfs               -> thiserror, tracing   (no first-party deps)
                                 + bevy, and crc32fast + flate2 for zip, behind features;
                                 both archive formats are parsed in the crate

ename_mcp (bin)               -> rmcp, reqwest, tokio, serde_json, sysinfo, process-wrap,
                                 windows (Windows only)
                                 (no first-party deps, no bevy)
ename_xtask (bin)             -> ename_application, ename_asset_alias, ename_asset_package,
                                 ename_asset_vfs (zip, tar), futures-lite, serde, serde_json,
                                 toml, uuid
                                 (no bevy; no other first-party crate)
```

`ename_application` resolves the project's per-user directories (persistent data and cache) from
an organisation and project name. It is its own crate, re-exported as `ename_engine::application`,
because `ename_xtask` computes the same load order path and must not link the engine.

`ename_filesystem_cache` is the disk cache for derived data (baked textures, captures): content-addressed
entries under the cache directory, safe to lose. It is a crate, not an engine module, so games,
tools and crates below the engine can use it, and it stays apart from `ename_storage`: user storage
is precious and journaled, a cache entry is disposable and written with a plain rename. It takes
`ename_application::Paths`, which `ApplicationPaths::paths` hands out.

`ename_storage` is user storage: saves, custom presets, anything a player creates
([user-storage.md](../user-storage.md)). It is a crate rather than an engine module because
backends live in other crates (a cloud or console backend implements its trait), and because the
load order file is to move onto it, which `ename_asset_content` reads below the engine. So it
names no first-party crate and takes the persistent data path as a plain path; `EnginePlugins`
adds its plugin with that path and re-exports it as `ename_engine::storage`.

`ename_mcp` and `ename_xtask` hang off the bottom with no arrow to anything because they are not
layers. `ename_mcp` is a separate process that talks to the game over a socket. See
[agent tooling](agent-tooling.md). `ename_xtask` sits beside it as a second standalone tool, not a
layer: it reads the bottom asset crates with `ArchiveVfs` the same way the running game's scan
does, and `scripts/check-layers.sh` enforces that it names nothing above them.

Dependencies point down only. Nothing points sideways between the asset crates and `ename_editor`,
and nothing points up. There is no `core`, `common`, or `shared` crate on the release path. If a
cycle appears, the fix is to move the shared type down a layer or invert the call into an event.

The asset layer is four crates, not one. `ename_asset_vfs` is the leaf: it owns reading the asset
tree as a filesystem, the `Vfs` trait, `StdVfs`, `AssetReaderVfs`, and the `.zip`/`.tar` mounts
described in [asset archives](../assets-archives.md). It is its own crate because several asset
crates name `Vfs` directly and archives must be usable without aliases. Each archive format is a
feature, so a build that wants aliases and no archives never compiles `zip` or `tar`.

`ename_asset_alias` sits on it and names nothing else first-party. It owns the alias
end to end: what one is, the `.alias` sidecars and `_alias_rules.toml` folder rules that name one, the
walk that finds them, the validation that rejects one `AssetPath` would misread, and the `alias://`
source that serves it. Adding `AliasPlugins` is the whole setup, which is what lets the crate be
published and used on its own.

`ename_asset_package` sits on top and adds the one thing the walk has no opinion about: an order.
It finds packages on disk, parses their manifests, calls `scan_aliases` once per package root, and
puts the results in load order. It also folds that ordered scan into one index, because the index,
the contested aliases and the `removes` are three views of one walk over the ordered packages and
splitting them would be two implementations of load order that drift. `ename_xtask` needs all
three with no Bevy in its graph, which is the other reason the fold sits here. It is the only
first-party crate the alias leaf's consumers gain, and the arrow points down, so the two never grow
a second walk between them. `ename_asset_content` is above both and owns the `App` wiring, because
deciding what goes in an `App` is composition rather than asset logic.

Scanning is `AliasScanPlugin`, separate from `AliasSourcePlugin`, rather than a flag on one plugin.
`ename_asset_content` needs the source but supplies its own package-ordered index, and with two
plugins it composes -- it adds the source and never adds the scan -- instead of switching a default
off. A negative flag ages into a second code path; an unadded plugin does not.

Both crates' Bevy dependency is optional and on by default. `ename_xtask` in phase 4 links them
with `default-features = false` and scans the same tree through `StdVfs`, so the command line tool
and the running game share one implementation of the walk rather than growing two that drift. CI
proves each bevy-free build stays buildable; nothing else in the workspace would, because every
other consumer turns the feature on. The workspace dependency entry for `ename_asset_alias` sets
`default-features = false` for the same reason, so every consumer that wants the Bevy half asks for
it by name.

`ename_engine` depends on `ename_asset_content`. That is new, and it is the one place a lower
crate's constraint reaches upward. `App::register_asset_source` fills a resource that `AssetPlugin`
turns into live sources exactly once, when it builds, so the alias source has to be registered
before then. `EnginePlugins` already owns `DefaultPlugins`, so it owns this too, and
`add_before::<AssetPlugin>` makes the ordering structural rather than a rule in `main.rs` that
every future target has to remember.

`scripts/check-layers.sh` enforces this in CI. It is a build failure, not a habit. It reads
`cargo tree` with default features on, so a dependency added behind a default feature fails the
check too. It also proves that the editor crate and `ename_remote` are absent from
`example_game_bin`, the binary that stands in for a shipping build.

Video recording is always built into `ename_engine`, like screenshots. It adds no dependency (it
runs the system `ffmpeg`, and `libc` is already in the tree through Bevy), and `video.record` is
only reachable from outside through `ename_remote`, which shipping builds do not link. An earlier
`video` cargo feature was dropped because it gated code, not dependencies.

An earlier `EditorCamera` was a historical example of the cost of getting a layer wrong. It lived
in the engine because `engine` depended on `editor` and the editor could not name
`engine::camera::MainCamera`. That one was deleted. `ename_editor::camera::EditorCamera` now
exists again, but as a different thing living in the right crate: the editor's own
always-present scene-view camera, distinct from `ename_engine::camera::MainCamera` (whatever
camera a loaded stage defines for the Game View, which may not exist at all). The gizmo keys off
this `EditorCamera` and attaches `TransformGizmoCamera` itself, which keeps the gizmo requirement
in the crate that has the gizmo.

## Composition happens in the binary

Each crate exports a `Plugin` or a `PluginGroup`. The binary adds them. Which modules link into a
target is a property of the target. A shipping build does not contain the editor at all, rather
than containing it behind a runtime check.

The two big_space crates are add-ons beside the crates they extend, for the same reason: whether a
game's world is made of grids is a property of the target. `ename_engine`, `ename_editor` and
`ename_remote` never name them, and the layer check keeps big_space out of their trees. See
[spatial backend](spatial-backend.md).

`EnginePlugins` owns `DefaultPlugins` and exposes the window through `with_window`. It has to own
it: which of Bevy's plugins run, and how, is the engine's decision, and a `PluginGroup` cannot
change a plugin belonging to a different group. If the binary owned `DefaultPlugins`, every target
would have to repeat those choices. `with_big_space` wraps the group for the same reason: big_space
supplies transform propagation, so it has to disable Bevy's `TransformPlugin` in the group that
holds it.

## Crossing crate boundaries

An ordering constraint that crosses a crate boundary is a public `SystemSet` exported by the lower
crate. `ename_engine::spatial::SpatialSystems::Attach` means "a backend parents entities to their
frame here", and `Settled` that transforms have propagated and entities have moved between frames.
The editor flies its camera after the first and never names the system in the grid crate that
attaches it.

A third-party type that crosses a boundary is re-exported by the crate that owns the dependency.
`ename_big_space` re-exports the `big_space` types a game needs (`Grid`, `CellCoord`, `BigSpace`),
so neither a game nor `ename_editor_big_space` depends on `big_space` itself. The cost this does
not avoid is that `ename_big_space::grid` exposes `big_space::Grid` in its signatures, so every grid
game is pinned to that crate's `big_space` version. That is accepted deliberately for now.

Functionality crosses to the side channel as commands, not as BRP methods. `editor.get_view` /
`editor.set_view` read the dock, which is private to `ename_editor`, so the editor registers them
in `ename_engine::command`, which sits below both. `ename_remote` lists and calls whatever is
registered and never names the editor; the editor never names `ename_remote` or `bevy_remote`.
`scripts/check-layers.sh` rejects `ename_editor -> ename_remote` as well as the reverse, and keeps
network crates (`bevy_remote`, `reqwest`, `hyper`, `tokio`, `rmcp`) out of `ename_engine` and
`ename_editor`.

The captured log is a shared type that moved down. `ename_engine::log` owns the ring buffer and
the `tracing` layer that fills it, and `EnginePlugins` installs both. Two crates above it read
that buffer: the editor's Console panel and `ename_remote`'s `game.logs.get`. Neither can reach
the other, because `ename_editor -> ename_remote` is a sideways edge the layer check rejects, and
`LogPlugin::custom_layer` is a single `fn` slot that two readers cannot each claim. So capture is
always on, shipping build included, sized by `EnginePlugins::with_log_capacity` and 3000 entries
by default. `EnginePlugins::with_log_layer` and `ename_remote::capture_layer` are gone.

Owning the buffer means `EnginePlugins` also owns the subscriber's verbosity. An `EnvFilter` added
to a subscriber gates every layer on it, so the buffer can only be more verbose than stderr if the
subscriber-wide filter is the more permissive one and each consumer narrows itself back down. So
`EnginePlugins` opens it to `log::MAX_LEVEL` (trace) and sets both `fmt_layer` and `custom_layer`:
stderr gets a fixed `log::DEFAULT_LEVEL` (info) filter, and the buffer gets a reloadable one behind
the `log::CaptureLevel` resource. `RUST_LOG` still overrides both, as it did before.

`CaptureLevel` is what the editor's level checkboxes drive, which puts an editor concern in the
bottom crate. The alternative is capturing at trace always, and that is worse than the coupling:
per-layer filters take part in callsite interest, so a level nobody has ticked costs a filter check
instead of a formatted message, a `String` and a push. Measured on this game, always-on trace was a
few hundred allocations a second from the physics solver alone and filled the 3000-entry ring in
about fifteen seconds. The resource is a plain level, not a UI type, so the coupling stays one way.
