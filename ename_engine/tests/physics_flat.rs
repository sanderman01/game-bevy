//! Physics in a world of plain `Transform`s. `ename_big_space` tests it on grids.

use std::time::Duration;

use avian3d::prelude::*;
use bevy::{
    asset::AssetPlugin, prelude::*, time::TimeUpdateStrategy, transform::TransformPlugin,
    world_serialization::WorldSerializationPlugin,
};
use ename_engine::physics::PhysicsIntegrationPlugin;

#[test]
fn a_body_falls_onto_the_ground_and_its_children_follow() {
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        TransformPlugin,
        AssetPlugin::default(),
        WorldSerializationPlugin,
        PhysicsIntegrationPlugin,
    ))
    .init_asset::<Mesh>()
    .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(
        1.0 / 60.0,
    )));
    app.finish();
    app.cleanup();
    app.world_mut().spawn((
        RigidBody::Static,
        Collider::cuboid(20.0, 2.0, 20.0),
        Transform::from_xyz(100.0, 0.0, 0.0),
    ));
    let body = app
        .world_mut()
        .spawn((
            RigidBody::Dynamic,
            Collider::cuboid(1.0, 1.0, 1.0),
            Transform::from_xyz(100.0, 4.0, 0.0),
        ))
        .id();
    let child = app
        .world_mut()
        .spawn((Transform::from_xyz(0.0, 0.5, 0.0), ChildOf(body)))
        .id();

    for _ in 0..180 {
        app.update();
    }

    // The ground's top is at 1 m, and the body is 1 m high.
    let at = app.world().get::<Transform>(body).unwrap().translation;
    assert!(at.distance(Vec3::new(100.0, 1.5, 0.0)) < 0.05, "at {at}");
    let top = app.world().get::<GlobalTransform>(child).unwrap();
    assert!(top.translation().distance(at + Vec3::Y * 0.5) < 0.05);
}
