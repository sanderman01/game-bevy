//! The `overlay.grids` debug switch: big_space's per-grid axes and the bounds of the cell
//! partitions near the floating origin. big_space's gizmo plugin draws them; this turns them on
//! and off.

use bevy::{gizmos::config::GizmoConfigStore, prelude::*};

use ename_engine::debug_switch::{DebugSwitchAppExt, DebugSwitchKeys, DebugSwitchSpec};

/// Whether the grid gizmos are drawn. Off by default.
#[derive(Resource, Debug, Clone, Copy, Default, Reflect)]
#[reflect(Resource, Default)]
pub struct GridOverlay {
    pub shown: bool,
}

/// Registers [`GridOverlay`] and writes it into the gizmo configs big_space reads.
pub(super) struct GridOverlayPlugin;

impl Plugin for GridOverlayPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<GridOverlay>()
            .register_type::<GridOverlay>()
            // As the engine's own overlays: the `false` default lands before the first frame's
            // gizmos, and a key takes effect in the frame it is pressed.
            .add_systems(
                PreUpdate,
                apply_grid_overlay
                    .after(DebugSwitchKeys)
                    .run_if(resource_exists::<GizmoConfigStore>)
                    .run_if(resource_changed::<GridOverlay>),
            )
            .add_field_debug_switch::<GridOverlay>(
                DebugSwitchSpec::new(
                    "overlay",
                    "overlay.grids",
                    "Draw big_space's grid axes and the cell bounds around the origin.",
                ),
                "shown",
            );
    }
}

/// Prefix of the gizmo config group big_space draws its grid axes through. The type itself is
/// private to that crate, so it can only be reached by reflected type path; matching the crate
/// rather than the struct name keeps this working if the struct is renamed.
const BIG_SPACE_GIZMO_GROUP_PREFIX: &str = "big_space::";

fn apply_grid_overlay(overlay: Res<GridOverlay>, mut store: ResMut<GizmoConfigStore>) {
    // big_space splits its gizmos over two config groups: the grid axes go through a private
    // group of its own, and the cell partition bounds through the default group. Nothing else
    // draws through the default group -- the editor has `EditorGizmos` -- so taking it here is
    // what makes the bounds switchable at all.
    store.config_mut::<DefaultGizmoConfigGroup>().0.enabled = overlay.shown;
    let mut found_axes_group = false;
    for (_, config, ext) in store.iter_mut() {
        if ext
            .reflect_type_path()
            .starts_with(BIG_SPACE_GIZMO_GROUP_PREFIX)
        {
            config.enabled = overlay.shown;
            found_axes_group = true;
        }
    }
    if !found_axes_group {
        warn_once!(
            "no `{BIG_SPACE_GIZMO_GROUP_PREFIX}*` gizmo config group is registered; big_space's \
             grid axes cannot be switched off"
        );
    }
}
