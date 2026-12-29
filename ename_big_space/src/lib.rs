//! big_space for `ename_engine`: worlds of nested grids whose positions stay exact far from the
//! origin. [`with_big_space`] turns the engine's flat world into one.
//!
//! It holds the grid [`SpatialBackend`](ename_engine::spatial::SpatialBackend), grid helpers,
//! entities that stay attached to the nearest grid, and grid-aware physics. An add-on: the engine,
//! the editor and the remote never name big_space. See `docs/design/spatial-backend.md`.

pub mod camera;
pub mod grid;
#[cfg(feature = "debug")]
pub mod overlay;
pub mod physics;
mod render_frame;

use bevy::{
    app::PluginGroupBuilder,
    prelude::*,
    transform::{TransformPlugin, TransformSystems},
};
use big_space::prelude::{BigSpaceSystems, FloatingOrigin};
use ename_engine::{
    EnginePlugins,
    spatial::{CurrentRenderFrame, SpatialSystems},
    stage::{DenyStageComponentAppExt, StageId},
};

pub use big_space::camera::BigSpaceCameraInput;
pub use big_space::plugin::BigSpaceDefaultPlugins;
pub use big_space::prelude::{BigSpace, BigSpaceCameraController, CellCoord, Grid, Grids};
pub use camera::{
    FloatingOriginCandidate, FrozenOrigin, GridFollowCamera, root_frame_pose, set_origin_frozen,
};
pub use grid::GRID_BACKEND;
pub use physics::GridPhysicsPlugin;

/// The engine in a big_space world: Bevy's own transform propagation off, and big_space, the grid
/// backend and grid-aware physics on.
///
/// ```ignore
/// App::new().add_plugins(ename_big_space::with_big_space(engine));
/// ```
pub fn with_big_space(engine: EnginePlugins) -> PluginGroupBuilder {
    engine
        .build()
        .disable::<TransformPlugin>()
        .add_group(big_space_plugins())
        .add(BigSpacePlugin)
        .add(GridPhysicsPlugin)
}

// big_space's plugins. Hierarchy validation and the grid gizmos' spatial hashing cost
// main-thread time every frame, so they come only with the `debug` feature.
#[cfg(feature = "debug")]
fn big_space_plugins() -> PluginGroupBuilder {
    BigSpaceDefaultPlugins
        .build()
        .add_group(big_space::plugin::BigSpaceDebugPlugins::default())
}

#[cfg(not(feature = "debug"))]
fn big_space_plugins() -> PluginGroupBuilder {
    use big_space::plugin::BigSpaceValidationPlugin;

    let group = BigSpaceDefaultPlugins.build();
    // big_space adds validation in every build with debug assertions.
    if group.contains::<BigSpaceValidationPlugin>() {
        group.disable::<BigSpaceValidationPlugin>()
    } else {
        group
    }
}

/// Makes [`GRID_BACKEND`] the spatial backend, publishes the render frame, keeps followers
/// attached to their grid and orders [`SpatialSystems`] around big_space. big_space's own plugins
/// are added by [`with_big_space`].
pub struct BigSpacePlugin;

impl Plugin for BigSpacePlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(GRID_BACKEND)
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
        .add_plugins(camera::GridFollowPlugin)
        .add_observer(strip_stage_root_transform);
        #[cfg(feature = "debug")]
        app.add_plugins(overlay::GridOverlayPlugin);
    }
}

/// A stage root the engine made has a `Transform`, for a world without grids. A grid root must have
/// none: big_space starts Bevy's own propagation from every root with one, and that ignores cells.
fn strip_stage_root_transform(
    added: On<Add<BigSpace>>,
    roots: Query<(), (With<StageId>, With<Transform>)>,
    mut commands: Commands,
) {
    if roots.contains(added.entity) {
        commands.entity(added.entity).remove::<Transform>();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ename_engine::application::{OrganisationName, Paths, ProjectName};

    #[test]
    fn debug_plugins_come_only_with_the_feature() {
        let root = std::env::temp_dir();
        let engine = EnginePlugins::new(
            OrganisationName::from_static("ename"),
            ProjectName::from_static("big-space-plugins-test"),
        )
        .with_application_paths(Paths::from_paths(root.join("data"), root.join("cache")));
        let group = with_big_space(engine);
        let debug = cfg!(feature = "debug");
        assert_eq!(
            group.enabled::<big_space::plugin::BigSpaceValidationPlugin>(),
            debug
        );
        assert_eq!(
            group.contains::<big_space::prelude::CellHashingPlugin<()>>(),
            debug
        );
        assert!(!group.enabled::<TransformPlugin>());
    }
}
