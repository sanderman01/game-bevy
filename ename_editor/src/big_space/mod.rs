//! The editor in a big_space world: its camera attaches to grids and competes for the floating
//! origin, and gizmo drags survive a change of cell. Everything here uses only what `ename_editor`
//! offers any add-on.

mod camera;
mod grid_anchor;

use bevy::prelude::*;
use ename_engine::spatial::SpatialSystems;

/// Adds grid support to the editor. Needs `EditorPlugins` and `BigSpacePlugin`.
pub(crate) struct EditorBigSpacePlugin;

impl Plugin for EditorBigSpacePlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(camera::EditorGridCameraPlugin).add_systems(
            PostUpdate,
            // big_space has moved the entity into its new cell and transforms have propagated, so
            // the correction lands before the gizmo reads its drag snapshot again next frame.
            grid_anchor::reanchor_gizmo_drag_across_cells
                .in_set(SpatialSystems::Settled)
                .run_if(resource_exists::<TransformGizmoState>),
        );
        #[cfg(feature = "big_space_debug")]
        crate::ViewMenuAppExt::add_view_menu_switch(
            app,
            "overlay.grids",
            "Big Space Grid Gizmos",
            "big_space's grid axes and the bounds of the cells around the origin.",
        );
    }
}
