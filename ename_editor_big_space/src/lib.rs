//! `ename_editor` in a big_space world: its camera attaches to grids and competes for the floating
//! origin, gizmo drags survive a change of cell, and the View menu gets the switches for both. An
//! add-on beside the editor, as `ename_big_space` is beside the engine. See
//! `docs/design/spatial-backend.md`.

mod camera;
mod grid_anchor;

use bevy::prelude::*;
use ename_engine::spatial::SpatialSystems;

/// Adds grid support to the editor. Needs [`EditorPlugins`](ename_editor::EditorPlugins) and an
/// engine built with [`with_big_space`](ename_big_space::with_big_space).
pub struct EditorBigSpacePlugin;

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
        ename_editor::ViewMenuAppExt::add_view_menu_switch(
            app,
            "overlay.grids",
            "Big Space Grid Gizmos",
            "big_space's grid axes and the bounds of the cells around the origin.",
        );
    }
}
