//! big_space integration: the grid [`SpatialBackend`](crate::spatial::SpatialBackend), grid
//! helpers, and entities that stay attached to the nearest grid.

pub mod camera;
pub mod grid;
#[cfg(feature = "big_space_debug")]
pub mod overlay;
pub(crate) mod render_frame;

use bevy::{prelude::*, transform::TransformSystems};
use big_space::prelude::{BigSpaceSystems, FloatingOrigin};

use crate::{
    spatial::{CurrentRenderFrame, SpatialSystems},
    stage::DenyStageComponentAppExt,
};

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
        app.insert_resource(grid::GRID_BACKEND)
            // Which entity *holds* the origin is runtime policy, decided per binary by
            // `elect_floating_origins`: a stage carrying one would arrive as a second origin in
            // any binary that elects its own, which clears `BigSpace::floating_origin` outright
            // and stops propagation. `FloatingOriginCandidate` is deliberately not denied: which
            // entities are *eligible* is content. See `docs/design/floating-origin.md`.
            .deny_stage_component::<FloatingOrigin>();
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
        #[cfg(feature = "big_space_debug")]
        app.add_plugins(overlay::GridOverlayPlugin);
    }
}
