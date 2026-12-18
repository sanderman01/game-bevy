//! The engine's debug overlays: the debug overlay of panes (`overlay.debug`, `F3`, see
//! [`panes`]), and runtime switches for the debug gizmo overlays the engine's third-party plugins
//! draw: avian3d's physics wireframes and big_space's grid gizmos. Every overlay starts off;
//! [`DebugOverlays`] is what turns them on. The physics plugin is always installed; big_space's
//! gizmos and their `overlay.grids` switch only with the `big_space_debug` feature.

pub(crate) mod panes;

#[cfg(test)]
mod tests;

use avian3d::debug_render::PhysicsGizmos;
use bevy::{gizmos::config::GizmoConfigStore, prelude::*};

pub use panes::{
    DebugCells, DebugOverlayContent, DebugOverlayHost, DebugOverlayOf, DebugOverlayRoots,
    DebugOverlaySystems, DebugPane, DebugPaneSide, DebugRow, DebugRowSource, DebugRowSystem,
    DebugSection,
};

pub(crate) use panes::content::content_root;

use crate::debug_switch::{DebugSwitchAppExt, DebugSwitchKeys, DebugSwitchSpec, KeyChord};

/// Which debug overlays are drawn. All off by default -- these are authoring aids, and a
/// shipping build that never flips them should look like the plugins were not there.
#[derive(Resource, Debug, Clone, Copy, Default, Reflect)]
#[reflect(Resource, Default)]
pub struct DebugOverlays {
    /// The debug overlay's panes on every host camera, the Statistics pane among them.
    pub debug: bool,
    /// avian3d: collider wireframes, body axes, joints, and the rest of `PhysicsGizmos`.
    pub physics: bool,
    /// big_space: per-grid axes and the bounds of the cell partitions near the floating origin.
    /// Draws nothing without the `big_space_debug` feature.
    pub grids: bool,
}

/// Owns [`DebugOverlays`]: draws the debug overlay's panes, with feathers when
/// `FeathersCorePlugin` is added, and writes the gizmo switches into the configs the two plugins
/// read.
pub struct DebugOverlayPlugin;

impl Plugin for DebugOverlayPlugin {
    fn build(&self, app: &mut App) {
        panes::build(app);
        app.init_resource::<DebugOverlays>()
            .register_type::<DebugOverlays>()
            // `PreUpdate`, so the `false` defaults land before the first frame's gizmos are
            // drawn in `PostUpdate`. `resource_changed` is also true the first time a just-added
            // resource is seen, which is what makes that first pass happen at all.
            // After `DebugSwitchKeys`, so an overlay key takes effect in the frame it is pressed.
            .add_systems(
                PreUpdate,
                apply_debug_overlays
                    .after(DebugSwitchKeys)
                    .run_if(resource_exists::<GizmoConfigStore>)
                    .run_if(resource_changed::<DebugOverlays>),
            )
            .add_field_debug_switch::<DebugOverlays>(
                DebugSwitchSpec::new(
                    "overlay",
                    "overlay.debug",
                    "Draw the debug overlay: panes down the sides of each view, such as \
                     Statistics (FPS, frame, CPU and GPU time, entities, view size).",
                )
                .key(KeyChord::new(KeyCode::F3)),
                "debug",
            )
            .add_field_debug_switch::<DebugOverlays>(
                DebugSwitchSpec::new(
                    "overlay",
                    "overlay.physics",
                    "Draw avian3d's collider wireframes, body axes and joints.",
                ),
                "physics",
            );
        #[cfg(feature = "big_space_debug")]
        app.add_field_debug_switch::<DebugOverlays>(
            DebugSwitchSpec::new(
                "overlay",
                "overlay.grids",
                "Draw big_space's grid axes and the cell bounds around the origin.",
            ),
            "grids",
        );
    }

    fn finish(&self, app: &mut App) {
        panes::finish(app);
    }
}

/// Prefix of the gizmo config group big_space draws its grid axes through. The type itself is
/// private to that crate, so it can only be reached by reflected type path; matching the crate
/// rather than the struct name keeps this working if the struct is renamed.
#[cfg(feature = "big_space_debug")]
const BIG_SPACE_GIZMO_GROUP_PREFIX: &str = "big_space::";

fn apply_debug_overlays(overlays: Res<DebugOverlays>, mut store: ResMut<GizmoConfigStore>) {
    store.config_mut::<PhysicsGizmos>().0.enabled = overlays.physics;
    #[cfg(feature = "big_space_debug")]
    apply_grids_overlay(overlays.grids, &mut store);
}

#[cfg(feature = "big_space_debug")]
fn apply_grids_overlay(grids: bool, store: &mut GizmoConfigStore) {
    // big_space splits its gizmos over two config groups: the grid axes go through a private
    // group of its own, and the cell partition bounds through the default group. Nothing else
    // draws through the default group -- the editor has `EditorGizmos` -- so taking it here is
    // what makes the bounds switchable at all.
    store.config_mut::<DefaultGizmoConfigGroup>().0.enabled = grids;
    let mut found_axes_group = false;
    for (_, config, ext) in store.iter_mut() {
        if ext
            .reflect_type_path()
            .starts_with(BIG_SPACE_GIZMO_GROUP_PREFIX)
        {
            config.enabled = grids;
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
