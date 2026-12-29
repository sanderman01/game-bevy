//! Stages in a big_space world: what an unload does to a camera attached to the stage's grid, and
//! what a save leaves out.

use bevy::{
    app::{App, TaskPoolPlugin},
    asset::AssetPlugin,
    prelude::*,
    world_serialization::WorldSerializationPlugin,
};
use ename_big_space::{
    BigSpaceDefaultPlugins, BigSpacePlugin, CellCoord, FloatingOriginCandidate, Grid,
    GridFollowCamera,
};
use ename_engine::stage::{DynamicWorldFormat, StageFormat, StagePlugin, new_stage};

fn test_app() -> App {
    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        AssetPlugin::default(),
        WorldSerializationPlugin,
        StagePlugin,
        BigSpacePlugin,
    ));
    app
}

#[test]
fn new_stage_rescues_a_grid_follow_camera_instead_of_despawning_it_with_the_old_stage() {
    let mut app = test_app();
    // big_space's camera controller reads `Time` and keyboard input.
    app.add_plugins((
        bevy::time::TimePlugin,
        bevy::input::InputPlugin,
        BigSpaceDefaultPlugins,
    ));

    // The old stage's own root doubles as a `Grid`, the way the editor's future always-present
    // `GridFollowCamera` attaches to whichever stage happens to be loaded.
    let old_root = new_stage(app.world_mut());
    app.world_mut()
        .entity_mut(old_root)
        .insert(big_space::bundles::BigSpaceRootBundle::default());

    let camera = app
        .world_mut()
        .spawn((GridFollowCamera, Transform::from_xyz(1.0, 2.0, 3.0)))
        .id();
    app.update();
    app.update();
    assert!(
        app.world().entity(camera).contains::<CellCoord>(),
        "camera must be attached to the old stage's grid before the unload this test exercises"
    );

    new_stage(app.world_mut());

    assert!(
        app.world().get_entity(camera).is_ok(),
        "camera should not have been despawned along with the stage it was attached to"
    );
    let entity = app.world().entity(camera);
    assert!(
        !entity.contains::<CellCoord>(),
        "camera must end up detached, not left dangling with a now-despawned parent"
    );
    let transform = entity.get::<Transform>().unwrap();
    assert!(
        transform.translation.distance(Vec3::new(1.0, 2.0, 3.0)) < 0.01,
        "camera must be restored to its true position, got {}",
        transform.translation
    );
}

/// big_space starts Bevy's own propagation from every root that has a `Transform`, and that ignores
/// cells.
#[test]
fn a_new_stages_root_made_a_grid_places_its_contents_by_their_cells() {
    let mut app = test_app();
    app.add_plugins((
        bevy::time::TimePlugin,
        bevy::input::InputPlugin,
        BigSpaceDefaultPlugins,
    ));
    let root = new_stage(app.world_mut());
    app.world_mut()
        .entity_mut(root)
        .insert(big_space::bundles::BigSpaceRootBundle::default());
    app.world_mut().spawn((
        FloatingOriginCandidate(0),
        CellCoord::default(),
        Transform::default(),
        ChildOf(root),
    ));
    let edge = app.world().get::<Grid>(root).unwrap().cell_edge_length();
    let far = app
        .world_mut()
        .spawn((CellCoord::new(3, 0, 0), Transform::default(), ChildOf(root)))
        .id();
    app.update();

    assert!(!app.world().entity(root).contains::<Transform>());
    for step in 1..=5 {
        let mut transform = app.world_mut().get_mut::<Transform>(far).unwrap();
        transform.translation.y = step as f32;
        app.update();
        let global = app.world().get::<GlobalTransform>(far).unwrap();
        assert_eq!(
            global.translation(),
            Vec3::new(3.0 * edge, step as f32, 0.0)
        );
    }
}

#[test]
fn serialize_denies_the_floating_origin_but_keeps_the_candidate_that_earned_it() {
    let mut app = test_app();

    // The state a stage is in while the editor has it open: the stage nominated this camera, and
    // (in a binary with no higher-priority candidate) the election gave it the origin.
    let camera = app
        .world_mut()
        .spawn((
            FloatingOriginCandidate(0),
            big_space::prelude::FloatingOrigin,
        ))
        .id();

    let bytes = DynamicWorldFormat
        .serialize(app.world(), &[camera])
        .expect("serialize succeeds");
    let text = String::from_utf8(bytes).expect("ron is valid utf8");

    assert!(
        !text.contains("FloatingOrigin\""),
        "FloatingOrigin must be denied: it is runtime policy, and a stage carrying one arrives as \
         a second origin in any binary that elects its own, which clears \
         BigSpace::floating_origin outright: {text}"
    );
    assert!(
        text.contains("ename_big_space::camera::FloatingOriginCandidate"),
        "candidacy is content and must survive the round trip: {text}"
    );
}
