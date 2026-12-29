//! The editor camera on a grid: attached to the nearest one, and ranked for the floating origin by
//! which view is shown.

use bevy::prelude::*;
use ename_big_space::{
    BigSpace, BigSpaceCameraInput, CellCoord, FloatingOriginCandidate, FrozenOrigin,
    GridFollowCamera, set_origin_frozen,
};
use ename_editor::{ActiveViewport, EditorCamera, EditorCameraRelocating, UiState, ViewMenuAppExt};
use ename_engine::{
    debug_switch::{DebugSwitchAppExt, DebugSwitchSpec},
    stage::WorldLoaded,
};

/// Outranks the candidate a stage nominates (priority `0` by convention), so while the Scene View
/// is shown, the world recenters around this camera rather than around whatever the stage picked.
///
/// These constants live here, not in the engine, because the editor owns the mode that decides
/// them: while the Game View is shown, [`follow_shown_view`] drops the editor camera to
/// [`HIDDEN_EDITOR_CAMERA_ORIGIN_PRIORITY`], below the stage's candidate, so the origin -- and
/// everything that details the world around it, such as terrain LOD -- follows the camera being
/// looked through. The engine still knows only "highest priority wins". See
/// `docs/design/floating-origin.md`.
const EDITOR_CAMERA_ORIGIN_PRIORITY: i32 = 100;
const HIDDEN_EDITOR_CAMERA_ORIGIN_PRIORITY: i32 = -100;

pub(super) struct EditorGridCameraPlugin;

impl Plugin for EditorGridCameraPlugin {
    fn build(&self, app: &mut App) {
        app.add_observer(attach_editor_camera)
            .add_observer(unfreeze_before_relocating)
            .add_observer(warn_of_a_world_without_a_grid)
            .add_systems(Startup, disable_default_camera_inputs)
            .add_systems(Update, follow_shown_view)
            .add_bool_debug_switch(
                DebugSwitchSpec::new(
                    "camera",
                    "camera.freeze_origin",
                    "Keep the floating origin where it is while the editor camera flies; needs a \
                     grid.",
                ),
                origin_frozen,
                set_editor_origin_frozen,
            )
            .add_view_menu_switch(
                "camera.freeze_origin",
                "Freeze Camera Origin",
                "Keep flying without recentering the world around the camera. \
                 Disabled with no Grid loaded -- there is nothing to freeze.",
            );
    }
}

fn attach_editor_camera(added: On<Add<EditorCamera>>, mut commands: Commands) {
    commands.entity(added.entity).insert((
        GridFollowCamera,
        FloatingOriginCandidate(EDITOR_CAMERA_ORIGIN_PRIORITY),
    ));
}

/// An anchor on a grid the camera leaves would keep that grid's origin.
fn unfreeze_before_relocating(relocating: On<EditorCameraRelocating>, mut commands: Commands) {
    let camera = relocating.camera;
    commands.queue(move |world: &mut World| set_origin_frozen(world, camera, false));
}

fn warn_of_a_world_without_a_grid(
    loaded: On<WorldLoaded>,
    roots: Query<(), (With<BigSpace>, Without<ChildOf>)>,
) {
    let root = loaded.root;
    if !roots.contains(root) {
        warn!(
            "WorldLoaded's root {root} is not a top-level BigSpace; the editor camera may land in \
             the wrong frame"
        );
    }
}

/// big_space's own WASD/Space/Ctrl/Q-E-roll bindings (`default_camera_inputs`) are never wanted
/// here: the editor camera has its own, and a game camera with big_space's controller must not fly
/// along on the same keys. `BigSpaceCameraInput::reset` preserves `defaults_disabled`, so setting
/// this once at startup is enough.
fn disable_default_camera_inputs(mut input: ResMut<BigSpaceCameraInput>) {
    input.defaults_disabled = true;
}

/// Ranks the editor camera's floating-origin candidacy, and its frozen anchor's if it has one, by
/// whether its view is the one shown. The anchor copied the camera's priority when it was frozen,
/// so without this it would keep outranking the stage's camera. `UiState` is `Option`al so the
/// camera can be tested without the panels.
fn follow_shown_view(
    ui_state: Option<Res<UiState>>,
    cameras: Query<(Entity, Option<&FrozenOrigin>), With<EditorCamera>>,
    mut candidates: Query<&mut FloatingOriginCandidate>,
) {
    let Some(ui_state) = ui_state else {
        return;
    };
    let priority = match ui_state.active_viewport() {
        ActiveViewport::Scene => EDITOR_CAMERA_ORIGIN_PRIORITY,
        ActiveViewport::Game => HIDDEN_EDITOR_CAMERA_ORIGIN_PRIORITY,
    };
    for (camera, frozen) in &cameras {
        let anchor = frozen.map(|FrozenOrigin(anchor)| *anchor);
        for entity in std::iter::once(camera).chain(anchor) {
            if let Ok(mut candidate) = candidates.get_mut(entity)
                && candidate.0 != priority
            {
                candidate.0 = priority;
            }
        }
    }
}

/// `None` with no editor camera, or one not on a grid: there is nothing to freeze.
fn origin_frozen(world: &World) -> Option<bool> {
    let camera = editor_camera(world)?;
    world.get::<CellCoord>(camera)?;
    Some(world.get::<FrozenOrigin>(camera).is_some())
}

fn set_editor_origin_frozen(world: &mut World, frozen: bool) {
    if let Some(camera) = editor_camera(world) {
        set_origin_frozen(world, camera, frozen);
    }
}

fn editor_camera(world: &World) -> Option<Entity> {
    world
        .try_query_filtered::<Entity, With<EditorCamera>>()?
        .single(world)
        .ok()
}
