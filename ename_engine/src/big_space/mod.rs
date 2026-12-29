//! big_space integration: the grid [`SpatialBackend`](crate::spatial::SpatialBackend), grid
//! helpers, and entities that stay attached to the nearest grid.

pub mod camera;
pub mod grid;
pub(crate) mod render_frame;

use bevy::{prelude::*, transform::TransformSystems};
use big_space::prelude::BigSpaceSystems;

use crate::spatial::{CurrentRenderFrame, SpatialSystems};

pub use big_space::camera::BigSpaceCameraInput;
pub use big_space::plugin::BigSpaceDefaultPlugins;
pub use big_space::prelude::{BigSpace, BigSpaceCameraController, CellCoord, Grid, Grids};
pub use camera::{
    FloatingOriginCandidate, FrozenOrigin, GridCameraSystems, GridFollowCamera, root_frame_pose,
    set_origin_frozen,
};

/// Makes [`grid::GRID_BACKEND`] the spatial backend, publishes the render frame, keeps followers
/// attached to their grid and orders [`SpatialSystems`] around big_space. big_space's own plugins are added by
/// [`EnginePlugins`](crate::EnginePlugins).
pub struct BigSpacePlugin;

impl Plugin for BigSpacePlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(grid::GRID_BACKEND);
        app.configure_sets(
            PostUpdate,
            (
                SpatialSystems::Attach.before(TransformSystems::Propagate),
                SpatialSystems::Settled
                    .after(BigSpaceSystems::RecenterLargeTransforms)
                    .after(TransformSystems::Propagate),
            ),
        )
        .init_resource::<CurrentRenderFrame>()
        .add_systems(
            PostUpdate,
            render_frame::publish_render_frame.in_set(SpatialSystems::Settled),
        )
        .add_plugins(camera::GridFollowPlugin);
    }
}
