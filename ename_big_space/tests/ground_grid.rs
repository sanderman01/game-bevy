//! The camera's ground probes in a big_space grid, far from its origin: they convert absolute
//! points with the frame the grid publishes.

use std::time::Duration;

use avian3d::prelude::{Collider, RigidBody};
use bevy::{
    asset::AssetPlugin, camera::primitives::MeshAabb, math::DVec3, mesh::MeshPlugin, prelude::*,
    time::TimeUpdateStrategy,
};
use ename_big_space::{
    BigSpace, BigSpaceDefaultPlugins, BigSpacePlugin, CellCoord, Grid, GridPhysicsPlugin,
};
use ename_engine::{
    camera::ground::{CameraGroundPlugin, GroundGuardMode, GroundSurface, ground_below},
    physics::PhysicsIntegrationPlugin,
};

const EDGE: f32 = 2_000.0;
/// In cell `(40, 0, -25)`, in absolute metres.
const SURFACE: DVec3 = DVec3::new(80_010.0, 12.5, -50_020.0);

struct Scene {
    app: App,
    grid: Entity,
    origin: Entity,
}

impl Scene {
    fn new() -> Self {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::input::InputPlugin,
            BigSpaceDefaultPlugins,
            BigSpacePlugin,
            AssetPlugin::default(),
            MeshPlugin,
            PhysicsIntegrationPlugin,
            GridPhysicsPlugin,
            CameraGroundPlugin,
        ))
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(
            1.0 / 30.0,
        )));
        app.finish();
        app.cleanup();
        let world = app.world_mut();
        let grid = world
            .spawn((BigSpace::default(), Grid::new(EDGE, 0.0)))
            .id();
        let origin = world
            .spawn((
                ChildOf(grid),
                CellCoord::new(40, 0, -25),
                Transform::from_xyz(3.0, 40.0, -7.0),
                ename_big_space::FloatingOriginCandidate(0),
            ))
            .id();
        Self { app, grid, origin }
    }

    /// Where `absolute` is under the grid.
    fn at(&self, absolute: DVec3) -> impl Bundle + use<> {
        let grid = self.app.world().get::<Grid>(self.grid).unwrap();
        let (cell, translation) = grid.translation_to_grid(absolute);
        (
            ChildOf(self.grid),
            cell,
            Transform::from_translation(translation),
        )
    }

    fn update(&mut self, frames: usize) {
        for _ in 0..frames {
            self.app.update();
        }
    }

    fn assert_ground(&mut self, mode: GroundGuardMode, context: &str) {
        let point = SURFACE + DVec3::new(1.0, 5.0, -1.0);
        let ground = ground_below(self.app.world_mut(), point, mode).surface;
        assert!(
            ground.is_some_and(|height| (height - SURFACE.y).abs() < 1e-3),
            "{context}: {ground:?} is not {}",
            SURFACE.y
        );
    }
}

#[test]
fn the_mesh_probe_finds_marked_ground_in_a_far_cell() {
    let mut scene = Scene::new();
    let mesh = Plane3d::default().mesh().size(20.0, 20.0).build();
    let bounds = mesh.get_aabb().unwrap();
    let mesh = scene
        .app
        .world_mut()
        .resource_mut::<Assets<Mesh>>()
        .add(mesh);
    let at = scene.at(SURFACE);
    scene
        .app
        .world_mut()
        .spawn((at, Mesh3d(mesh), bounds, GroundSurface));
    scene.update(3);
    scene.assert_ground(GroundGuardMode::Meshes, "far cell");
}

#[test]
fn the_colliders_probe_keeps_its_answer_across_a_paused_origin_jump() {
    let mut scene = Scene::new();
    let at = scene.at(SURFACE - DVec3::Y);
    scene
        .app
        .world_mut()
        .spawn((at, RigidBody::Static, Collider::cuboid(20.0, 2.0, 20.0)));
    scene.update(5);
    scene.assert_ground(GroundGuardMode::Colliders, "far cell");

    // Physics stays in the old render frame while paused; the probe must use that frame.
    let set_paused = |scene: &mut Scene, paused: bool| {
        let mut time = scene.app.world_mut().resource_mut::<Time<Virtual>>();
        if paused { time.pause() } else { time.unpause() }
    };
    set_paused(&mut scene, true);
    let origin = scene.origin;
    scene
        .app
        .world_mut()
        .entity_mut(origin)
        .insert(CellCoord::new(38, 1, -25));
    scene.update(3);
    scene.assert_ground(GroundGuardMode::Colliders, "paused after the jump");
    set_paused(&mut scene, false);
    scene.update(5);
    scene.assert_ground(GroundGuardMode::Colliders, "running after the jump");
}

#[test]
fn without_a_grid_there_is_no_ground() {
    let mut scene = Scene::new();
    let mesh = scene
        .app
        .world_mut()
        .resource_mut::<Assets<Mesh>>()
        .add(Plane3d::default().mesh().size(20.0, 20.0).build());
    let grid = scene.grid;
    scene.app.world_mut().despawn(grid);
    scene
        .app
        .world_mut()
        .spawn((Transform::default(), Mesh3d(mesh), GroundSurface));
    scene.update(3);
    let ground = ground_below(scene.app.world_mut(), DVec3::Y, GroundGuardMode::Both);
    assert_eq!(ground.surface, None);
}
