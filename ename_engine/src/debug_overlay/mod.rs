//! The engine's debug overlays: the debug overlay of panes (`overlay.debug`, `F3`, see
//! [`panes`]), and a runtime switch for avian3d's physics wireframes, whose plugin is always
//! installed. Every overlay starts off; [`DebugOverlays`] is what turns them on. Another crate's
//! overlay keeps its own state and registers a debug switch in the `overlay` category, which
//! capture sequences turn off.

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
}

/// Owns [`DebugOverlays`]: draws the debug overlay's panes, with feathers when
/// `FeathersCorePlugin` is added, and writes the gizmo switch into the config avian reads.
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
    }

    fn finish(&self, app: &mut App) {
        panes::finish(app);
    }
}

fn apply_debug_overlays(overlays: Res<DebugOverlays>, mut store: ResMut<GizmoConfigStore>) {
    store.config_mut::<PhysicsGizmos>().0.enabled = overlays.physics;
}
