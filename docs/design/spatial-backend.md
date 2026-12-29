# Spatial backend

How the engine, the editor and the remote know where things are without knowing how the world
stores positions, and why big_space is an add-on.

## The problem

big_space splits a position over a `CellCoord` and a `Transform` that is relative to a moving
origin. Code that wants "where is this, in metres" has to know that, and so did the engine, the
editor and the remote. A game that fits in `f32` range paid for all of it: a dependency, its own
transform propagation instead of Bevy's, and grid stand-ins for avian's.

## Two crates, not a feature

The grid code lives in two crates above the ones it extends:

- `ename_big_space`, on `ename_engine`: the grid backend, grid helpers, entities that stay attached
  to the nearest grid, the [floating origin](floating-origin.md) election, grid physics.
- `ename_editor_big_space`, on `ename_editor`: the scene camera attaches to grids and competes for
  the origin, gizmo drags survive a change of cell, and the View menu gets the switches for both.

`ename_engine`, `ename_editor` and `ename_remote` never name them or big_space.
`scripts/check-layers.sh` enforces it.

A `big_space` cargo feature on the three core crates was rejected. It would put `#[cfg]` in about
25 files, make every later change compile in two configurations, and leave big_space in a flat
game's `Cargo.lock`, which ignores features. Keeping big_space compiled in and only making every
path work without a grid was rejected too: it does not remove the dependency.

## Opting in

A flat game adds `EnginePlugins`, and `EditorPlugins` in its editor binary. A grid game wraps the
first and adds one plugin beside the second:

```rust
app.add_plugins(ename_big_space::with_big_space(engine))   // engine: EnginePlugins
    .add_plugins(ename_editor::EditorPlugins::default())
    .add_plugins(ename_editor_big_space::EditorBigSpacePlugin);
```

`with_big_space` takes the plugin group instead of being a plugin of its own, because big_space
panics beside Bevy's `TransformPlugin`, and only the group that holds a plugin can disable it.

Without the editor plugin the scene camera is parented to a grid and nothing rescues it when the
stage closes. The editor then spawns a new one and logs an error that says so.

A stage belongs to one kind of world. A stage file with `CellCoord`s does not load in a flat game:
the asset server reports the unregistered type.

## The backend

`ename_engine::spatial` holds free functions: `position`, `set_position`, `pose`, `set_pose`,
`root_frame_pose`, `placement_root`, `place_in_frame`, `is_position_half`. They go through
`SpatialBackend`, a resource. `SpatialBackend::FLAT` is the default and composes plain `Transform`s
up the parent chain; `ename_big_space` replaces it with `GRID_BACKEND`.

- **Function pointers, not a trait object.** A backend has no state. A `Copy` table can be read out
  of the world before a call that takes `&mut World`; a boxed trait object would have to be taken
  out and put back.
- **A world without the resource is flat**, so a unit test on a bare `World` needs no plugin.
- **Positions come with their frame.** `FramePosition::frame` is the grid the position is measured
  in, and `None` in a flat world. The remote passes it on as `grid`.
- **"No position" is an answer.** The grid backend returns `PositionError::NoFrame` for an entity
  under no grid, because its `Transform` is relative to the moving origin and would mislead whoever
  reads it. The flat backend returns `NoTransform` for an entity without one, never the origin.
- **`place_in_frame` writes only what differs**, so a caller that places something every frame does
  not trigger change detection.

## Ordering and the render frame

`SpatialSystems` has two sets in `PostUpdate`, both empty in a flat world. In `Attach`, before
transform propagation, a backend parents entities to the frame they now belong to. By `Settled`,
after propagation, it has moved entities between frames, and the frame's positions are final.

Ray casts and physics queries work in the `f32` space the world is drawn in. `CurrentRenderFrame`
converts an absolute point into it: the identity in a flat world, rewritten every frame with the
grid's offset in a grid world, and `None` when there is not exactly one root grid. The camera's
ground probes go through it.

## Extension points an add-on uses

Each is general. None of them mentions grids.

| Item | What the grid crates use it for |
| --- | --- |
| `App::deny_stage_component` | `FloatingOrigin` is never saved in a stage. |
| `EditorCamera` | Observing its insertion, to make it a grid follower. |
| `EditorCameraRelocating` | Letting go of a frozen origin before the camera moves to another world. |
| `UiState::active_viewport` | Ranking the camera for the origin by which view is shown. |
| `ViewMenuAppExt::add_view_menu_switch` | "Freeze Camera Origin" and "Big Space Grid Gizmos". |
| Debug switches in category `overlay` | Capture sequences hide `overlay.grids` with the rest. |

## Roots need a `Transform`

Bevy propagates a transform only down from a root that has one, so a stage root without it freezes
everything below where it was loaded. So the roots the engine makes itself, for a new stage and for
saving several top-level entities, carry a `Transform`. A grid root must not have one: big_space
starts Bevy's own propagation from every root that does, and that ignores cells. `ename_big_space`
removes it when such a stage root becomes a `BigSpace`.

## Testing

The core crates test on flat worlds, and the grid crates test the grid behaviour through public
API. A core unit test cannot use a grid crate as a dev-dependency: that links two copies of the
core crate, whose types do not match.
