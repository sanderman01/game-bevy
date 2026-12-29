//! `GridPhysicsPlugin` inside one big_space grid: bodies keep every tick of motion on frames
//! with several fixed ticks, follow origin shifts and `Transform` edits on the next tick, and new
//! bodies and colliders start at their cell rather than cells away.

use std::time::Duration;

use avian3d::prelude::{
    AngularVelocity, Collider, ColliderAabb, ColliderTransform, Gravity, LinearVelocity,
    PhysicsSystems, Position, RigidBody, Rotation, Sleeping,
};
use bevy::{
    asset::AssetPlugin,
    ecs::change_detection::Tick,
    math::{DQuat, DVec3},
    mesh::MeshPlugin,
    prelude::*,
    time::TimeUpdateStrategy,
};
use big_space::prelude::{BigSpace, BigSpaceDefaultPlugins, CellCoord, FloatingOrigin, Grid};
use ename_big_space::GridPhysicsPlugin;
use ename_engine::physics::PhysicsIntegrationPlugin;

const EDGE: f32 = 100.0;

/// Frame steps at the default 64 Hz fixed rate: 2 or 3, 1, and 0 or 1 ticks per frame.
const FRAME_STEPS: [f64; 3] = [1.0 / 30.0, 1.0 / 64.0, 1.0 / 144.0];

/// Floating-origin placements: cell and in-cell offset.
const ORIGINS: [([i64; 3], [f32; 3]); 3] = [
    ([0, 0, 0], [0.0, 0.0, 0.0]),
    ([3, 0, -2], [12.0, 4.0, -7.0]),
    ([-6, 2, 9], [-31.0, 8.0, 44.0]),
];

const TOLERANCE: f64 = 1e-4;
/// Fixed time each tracking test runs for: long enough for the crossing body to change cell.
const RUN_SECONDS: f64 = 1.2;

/// The absolute position of the floating origin at the last fixed tick: the frame `Position` is
/// in.
#[derive(Resource, Default)]
struct TickOrigin(DVec3);

fn record_tick_origin(grid: Single<&Grid, With<BigSpace>>, mut tick_origin: ResMut<TickOrigin>) {
    tick_origin.0 = origin_of(&grid);
}

fn origin_of(grid: &Grid) -> DVec3 {
    let origin = grid.local_floating_origin();
    grid.cell_to_float(&origin.cell()) + origin.translation().as_dvec3()
}

struct Scene {
    app: App,
    root: Entity,
    origin: Entity,
}

impl Scene {
    /// The engine's physics integration on a headless app with zero gravity, stepping
    /// `frame_step` seconds per update.
    fn new(frame_step: f64, origin: ([i64; 3], [f32; 3])) -> Self {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::input::InputPlugin,
            BigSpaceDefaultPlugins,
            AssetPlugin::default(),
            MeshPlugin,
            PhysicsIntegrationPlugin,
            GridPhysicsPlugin,
        ))
        .insert_resource(Gravity(Vec3::ZERO))
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(
            frame_step,
        )))
        .init_resource::<TickOrigin>()
        .add_systems(FixedLast, record_tick_origin);
        app.finish();
        app.cleanup();
        let world = app.world_mut();
        // No `Transform`, like big_space's root bundle and a stage's root grid: avian's own
        // collider propagation never reaches below such a root.
        let root = world
            .spawn((BigSpace::default(), Grid::new(EDGE, 0.0)))
            .id();
        let ([x, y, z], offset) = origin;
        let origin = world
            .spawn((
                ChildOf(root),
                FloatingOrigin,
                CellCoord::new(x, y, z),
                Transform::from_translation(Vec3::from(offset)),
            ))
            .id();
        Self { app, root, origin }
    }

    fn grid(&self) -> &Grid {
        self.app.world().get::<Grid>(self.root).unwrap()
    }

    /// Absolute position from `CellCoord` and `Transform`.
    fn absolute(&self, entity: Entity) -> DVec3 {
        let world = self.app.world();
        let cell = world.get::<CellCoord>(entity).unwrap();
        let transform = world.get::<Transform>(entity).unwrap();
        self.grid().cell_to_float(cell) + transform.translation.as_dvec3()
    }

    /// Absolute position from avian's `Position`, in the frame of the last fixed tick.
    fn physics_absolute(&self, entity: Entity) -> DVec3 {
        let world = self.app.world();
        world.resource::<TickOrigin>().0 + world.get::<Position>(entity).unwrap().0.as_dvec3()
    }

    fn origin_cell(&self) -> CellCoord {
        *self.app.world().get::<CellCoord>(self.origin).unwrap()
    }

    /// Moves the floating origin by `cells`; big_space applies it in the next `PostUpdate`.
    fn shift_origin(&mut self, cells: CellCoord) {
        let origin = self.origin;
        *self.app.world_mut().get_mut::<CellCoord>(origin).unwrap() += cells;
    }

    fn fixed_elapsed(&self) -> f64 {
        self.app
            .world()
            .resource::<Time<Fixed>>()
            .elapsed_secs_f64()
    }

    /// A body with a small sphere collider in `cell` at `translation`, moving at `velocity`.
    fn body(
        &mut self,
        rigid_body: RigidBody,
        cell: CellCoord,
        translation: Vec3,
        velocity: Vec3,
    ) -> Entity {
        let root = self.root;
        self.app
            .world_mut()
            .spawn((
                ChildOf(root),
                cell,
                Transform::from_translation(translation),
                rigid_body,
                Collider::sphere(0.5),
                LinearVelocity(velocity),
            ))
            .id()
    }

    /// A body at `offset` from the floating origin, moving at `velocity`.
    fn body_near_origin(&mut self, rigid_body: RigidBody, offset: Vec3, velocity: Vec3) -> Entity {
        let origin = self.absolute(self.origin);
        let (cell, translation) = self.grid().translation_to_grid(origin + offset.as_dvec3());
        self.body(rigid_body, cell, translation, velocity)
    }

    /// Runs at least 5 frames and 5 fixed ticks, so new entities are initialised and have a
    /// tick history.
    fn settle(&mut self) {
        for _ in 0..5 {
            self.app.update();
        }
        while self.fixed_elapsed() < 5.0 / 64.0 {
            self.app.update();
        }
    }

    /// Updates until at least one fixed tick has run.
    fn tick(&mut self) {
        let before = self.fixed_elapsed();
        for _ in 0..10 {
            self.app.update();
            if self.fixed_elapsed() > before {
                return;
            }
        }
        panic!("no fixed tick in 10 frames");
    }
}

/// Runs `check` on a fresh scene for every frame step and floating-origin placement.
fn each_setup(check: impl Fn(&mut Scene, &str)) {
    for frame_step in FRAME_STEPS {
        for origin in ORIGINS {
            let mut scene = Scene::new(frame_step, origin);
            check(
                &mut scene,
                &format!("frame step {frame_step}, origin {origin:?}"),
            );
        }
    }
}

/// Distance between two rotations, about half the angle between them in radians.
fn rotation_error(a: Quat, b: Quat) -> f64 {
    f64::from((a - b).length().min((a + b).length()))
}

/// A body expected to move at constant linear and angular velocity from its pose at fixed time
/// `since`.
struct Track {
    entity: Entity,
    start: DVec3,
    start_rotation: DQuat,
    velocity: DVec3,
    angular_velocity: DVec3,
    since: f64,
}

impl Track {
    fn new(scene: &Scene, entity: Entity) -> Self {
        let world = scene.app.world();
        Self {
            entity,
            start: scene.absolute(entity),
            start_rotation: world.get::<Transform>(entity).unwrap().rotation.as_dquat(),
            velocity: world.get::<LinearVelocity>(entity).unwrap().0.as_dvec3(),
            angular_velocity: world.get::<AngularVelocity>(entity).unwrap().0.as_dvec3(),
            since: scene.fixed_elapsed(),
        }
    }

    /// Distances of the body's `Transform` and avian pose from the track: translations in metres,
    /// rotations as [`rotation_error`].
    fn errors(&self, scene: &Scene) -> [f64; 4] {
        let world = scene.app.world();
        let elapsed = scene.fixed_elapsed() - self.since;
        let expected = self.start + self.velocity * elapsed;
        let expected_rotation = (DQuat::from_scaled_axis(self.angular_velocity * elapsed)
            * self.start_rotation)
            .as_quat();
        [
            scene.absolute(self.entity).distance(expected),
            scene.physics_absolute(self.entity).distance(expected),
            rotation_error(
                world.get::<Transform>(self.entity).unwrap().rotation,
                expected_rotation,
            ),
            rotation_error(
                world.get::<Rotation>(self.entity).unwrap().0,
                expected_rotation,
            ),
        ]
    }

    fn assert_followed(&self, scene: &Scene, context: &str) {
        let errors = self.errors(scene);
        assert!(
            errors.iter().all(|&error| error < TOLERANCE),
            "{context}: off by [transform, position, transform rotation, rotation] {errors:?}",
        );
    }
}

/// Moving and spinning dynamic and kinematic bodies, and a kinematic body that crosses a cell
/// boundary (returned last).
fn moving_bodies(scene: &mut Scene) -> Vec<Entity> {
    let origin_cell = scene.origin_cell();
    let bodies = vec![
        scene.body_near_origin(
            RigidBody::Dynamic,
            Vec3::new(0.0, 0.0, 5.0),
            Vec3::new(3.0, 0.5, -1.0),
        ),
        scene.body_near_origin(
            RigidBody::Kinematic,
            Vec3::new(0.0, 0.0, -5.0),
            Vec3::new(-2.0, 0.0, 4.0),
        ),
        // Recentered into the next cell after about 0.7 s.
        scene.body(
            RigidBody::Kinematic,
            origin_cell,
            Vec3::new(48.0, 2.0, 10.0),
            Vec3::new(3.0, 0.0, 0.0),
        ),
    ];
    let world = scene.app.world_mut();
    world
        .entity_mut(bodies[0])
        .insert(AngularVelocity(Vec3::new(0.0, 1.0, 0.3)));
    world
        .entity_mut(bodies[1])
        .insert(AngularVelocity(Vec3::new(-0.8, 0.0, 0.6)));
    bodies
}

/// Runs frames for [`RUN_SECONDS`] of fixed time, checking `tracks` after each, and calls
/// `midway` once halfway.
fn follow(scene: &mut Scene, tracks: &[Track], context: &str, mut midway: impl FnMut(&mut Scene)) {
    let start = scene.fixed_elapsed();
    let mut midway_done = false;
    let mut frame = 0;
    while scene.fixed_elapsed() - start < RUN_SECONDS {
        scene.app.update();
        frame += 1;
        for track in tracks {
            track.assert_followed(scene, &format!("{context}, frame {frame}"));
        }
        if !midway_done && scene.fixed_elapsed() - start > RUN_SECONDS / 2.0 {
            midway_done = true;
            midway(scene);
        }
    }
}

fn assert_crossed(scene: &Scene, body: Entity, cell: CellCoord, context: &str) {
    let now = *scene.app.world().get::<CellCoord>(body).unwrap();
    assert_ne!(now, cell, "{context}: the crossing body stayed in its cell");
}

#[test]
fn moving_bodies_keep_every_tick_of_motion() {
    each_setup(|scene, context| {
        let bodies = moving_bodies(scene);
        let crossing = *bodies.last().unwrap();
        scene.settle();
        let cell = *scene.app.world().get::<CellCoord>(crossing).unwrap();
        let tracks: Vec<_> = bodies.iter().map(|&body| Track::new(scene, body)).collect();
        follow(scene, &tracks, context, |_| {});
        assert_crossed(scene, crossing, cell, context);
    });
}

#[test]
fn an_origin_shift_moves_every_position_by_the_shift() {
    each_setup(|scene, context| {
        let mut bodies = moving_bodies(scene);
        let crossing = *bodies.last().unwrap();
        let resting =
            scene.body_near_origin(RigidBody::Dynamic, Vec3::new(5.0, 0.0, 0.0), Vec3::ZERO);
        bodies.push(resting);
        scene.settle();
        let cell = *scene.app.world().get::<CellCoord>(crossing).unwrap();
        let tracks: Vec<_> = bodies.iter().map(|&body| Track::new(scene, body)).collect();
        follow(scene, &tracks, context, |scene| {
            let before = scene.app.world().get::<Position>(resting).unwrap().0;
            scene.shift_origin(CellCoord::new(1, -1, 0));
            // This frame's ticks still run in the old frame; the shift lands in PostUpdate.
            scene.app.update();
            scene.tick();
            let after = scene.app.world().get::<Position>(resting).unwrap().0;
            let shift = Vec3::new(-EDGE, EDGE, 0.0);
            assert!(
                (after - before - shift).length() < TOLERANCE as f32,
                "{context}: resting body moved by {} instead of {shift}",
                after - before,
            );
        });
        assert_crossed(scene, crossing, cell, context);
    });
}

#[test]
fn a_transform_teleport_reaches_the_physics_pose_on_the_next_tick() {
    each_setup(|scene, context| {
        let bodies = [
            scene.body_near_origin(RigidBody::Dynamic, Vec3::new(3.0, 0.0, 0.0), Vec3::ZERO),
            scene.body_near_origin(RigidBody::Kinematic, Vec3::new(-3.0, 0.0, 0.0), Vec3::ZERO),
            scene.body_near_origin(RigidBody::Static, Vec3::new(0.0, 0.0, 3.0), Vec3::ZERO),
        ];
        scene.settle();
        let origin_cell = scene.origin_cell();
        let targets = [
            (
                origin_cell + CellCoord::new(0, 0, 1),
                Transform::from_xyz(-20.0, 1.0, -45.0).with_rotation(Quat::from_rotation_y(2.0)),
            ),
            (
                origin_cell,
                Transform::from_xyz(30.0, -2.0, 7.0).with_rotation(Quat::from_euler(
                    EulerRot::YXZ,
                    -1.0,
                    0.4,
                    0.2,
                )),
            ),
            (
                origin_cell + CellCoord::new(-1, 0, 0),
                Transform::from_xyz(10.0, 5.0, -3.0).with_rotation(Quat::from_rotation_x(0.7)),
            ),
        ];
        for (&body, (cell, transform)) in bodies.iter().zip(targets) {
            let world = scene.app.world_mut();
            *world.get_mut::<CellCoord>(body).unwrap() = cell;
            *world.get_mut::<Transform>(body).unwrap() = transform;
        }
        scene.tick();
        for (&body, (cell, transform)) in bodies.iter().zip(targets) {
            let target = scene.grid().cell_to_float(&cell) + transform.translation.as_dvec3();
            let error = scene.physics_absolute(body).distance(target);
            assert!(error < TOLERANCE, "{context}: position off by {error} m");
            let rotation = scene.app.world().get::<Rotation>(body).unwrap().0;
            let error = rotation_error(rotation, transform.rotation);
            assert!(error < TOLERANCE, "{context}: rotation off by {error}");
        }
    });
}

/// The probed entity's `Transform` and `GlobalTransform` change ticks, as seen at the end of the
/// last fixed tick.
#[derive(Resource)]
struct ChangeProbe {
    entity: Entity,
    changed: [Tick; 2],
}

fn record_probe(
    mut probe: ResMut<ChangeProbe>,
    transforms: Query<(Ref<Transform>, Ref<GlobalTransform>)>,
) {
    let (transform, global_transform) = transforms.get(probe.entity).unwrap();
    probe.changed = [transform.last_changed(), global_transform.last_changed()];
}

#[test]
fn a_resting_static_body_is_not_written() {
    let mut scene = Scene::new(1.0 / 30.0, ORIGINS[1]);
    let body = scene.body_near_origin(RigidBody::Static, Vec3::ZERO, Vec3::ZERO);
    scene.settle();
    let entity = scene.app.world().entity(body);
    let changed = [
        entity.get_ref::<Transform>().unwrap().last_changed(),
        entity.get_ref::<GlobalTransform>().unwrap().last_changed(),
    ];
    scene
        .app
        .insert_resource(ChangeProbe {
            entity: body,
            changed,
        })
        .add_systems(FixedLast, record_probe);

    for _ in 0..5 {
        scene.tick();
    }
    let probed = scene.app.world().resource::<ChangeProbe>().changed;
    assert_eq!(
        probed, changed,
        "the static body's [Transform, GlobalTransform] was written in a tick"
    );
}

/// Spawns a collider in the cell next to the floating origin's, in the fixed schedule, once; with
/// a static body if the second field is set.
#[derive(Resource)]
struct SpawnCollider {
    spawned: Option<Entity>,
    with_static_body: bool,
}

fn spawn_collider_mid_frame(
    mut commands: Commands,
    mut spawn: ResMut<SpawnCollider>,
    origins: Query<&CellCoord, With<FloatingOrigin>>,
    roots: Query<Entity, With<Grid>>,
) {
    if spawn.spawned.is_some() {
        return;
    }
    let cell = *origins.single().unwrap() + CellCoord::new(1, 0, 0);
    let root = roots.iter().next().unwrap();
    let mut entity = commands.spawn((
        ChildOf(root),
        cell,
        Transform::from_xyz(3.0, 1.0, -2.0),
        Collider::sphere(0.5),
    ));
    if spawn.with_static_body {
        entity.insert(RigidBody::Static);
    }
    spawn.spawned = Some(entity.id());
}

/// The farthest the spawned collider's `Position` was from its grid pose, checked after each
/// `Prepare`.
#[derive(Resource, Default)]
struct PlacementError {
    checks: usize,
    worst: f32,
}

fn check_placement(
    spawn: Res<SpawnCollider>,
    mut error: ResMut<PlacementError>,
    grids: Query<&Grid>,
    colliders: Query<(&Position, &ChildOf, &CellCoord, &Transform)>,
) {
    let Some(collider) = spawn.spawned else {
        return;
    };
    let Ok((position, child_of, cell, transform)) = colliders.get(collider) else {
        return;
    };
    let grid = grids.get(child_of.parent()).unwrap();
    let expected = grid.global_transform(cell, transform).translation();
    error.checks += 1;
    error.worst = error.worst.max(position.0.distance(expected));
}

/// A scene with [`spawn_collider_mid_frame`] and [`check_placement`] installed. Two ticks a frame:
/// the second runs before any propagation has seen the new collider.
fn placement_scene(with_static_body: bool) -> Scene {
    let mut scene = Scene::new(1.0 / 30.0, ORIGINS[1]);
    scene.settle();
    scene
        .app
        .insert_resource(SpawnCollider {
            spawned: None,
            with_static_body,
        })
        .init_resource::<PlacementError>()
        .add_systems(FixedUpdate, spawn_collider_mid_frame)
        .add_systems(
            FixedPostUpdate,
            check_placement
                .after(PhysicsSystems::Prepare)
                .before(PhysicsSystems::StepSimulation),
        );
    scene
}

fn assert_placed(scene: &Scene, what: &str) {
    let error = scene.app.world().resource::<PlacementError>();
    assert!(error.checks > 2);
    assert!(
        error.worst < 1e-3,
        "{what} was {} m from its grid pose",
        error.worst
    );
}

#[test]
fn a_static_body_spawned_mid_frame_is_placed_at_its_cell_on_its_first_tick() {
    let mut scene = placement_scene(true);
    for _ in 0..4 {
        scene.app.update();
    }
    assert_placed(&scene, "the new body");
}

#[test]
fn a_collider_without_a_body_spawned_mid_frame_is_placed_at_its_cell() {
    let mut scene = placement_scene(false);
    for _ in 0..4 {
        scene.app.update();
    }
    assert_placed(&scene, "the collider");
}

/// Gives the spawned collider a body, in the fixed schedule, after it has been through a few
/// physics steps.
#[derive(Resource)]
struct AddBody {
    body: RigidBody,
    added: bool,
    ticks: u32,
}

fn add_body_mid_frame(
    mut commands: Commands,
    spawn: Res<SpawnCollider>,
    mut add: ResMut<AddBody>,
    colliders: Query<(), With<Position>>,
) {
    let Some(collider) = spawn
        .spawned
        .filter(|&collider| colliders.contains(collider))
    else {
        return;
    };
    if add.added {
        return;
    }
    add.ticks += 1;
    if add.ticks < 3 {
        return;
    }
    add.added = true;
    commands.entity(collider).insert(add.body);
}

#[test]
fn a_body_added_to_a_placed_collider_stays_at_its_cell() {
    for body in [RigidBody::Static, RigidBody::Dynamic, RigidBody::Kinematic] {
        let mut scene = placement_scene(false);
        scene
            .app
            .insert_resource(AddBody {
                body,
                added: false,
                ticks: 0,
            })
            .add_systems(
                FixedUpdate,
                add_body_mid_frame.after(spawn_collider_mid_frame),
            );
        for _ in 0..6 {
            scene.app.update();
        }
        assert!(
            scene.app.world().resource::<AddBody>().added,
            "{body:?}: never added"
        );
        assert_placed(&scene, &format!("{body:?}: the body"));
    }
}

type WorldEdit = Box<dyn FnOnce(&mut World) + Send + Sync>;

/// A world edit run once, in `FixedUpdate`, on the `tick`th fixed tick after it was scheduled.
#[derive(Resource)]
struct AtTick {
    tick: u32,
    seen: u32,
    action: Option<WorldEdit>,
}

fn run_at_tick(world: &mut World) {
    let mut at = world.resource_mut::<AtTick>();
    at.seen += 1;
    if at.seen < at.tick {
        return;
    }
    if let Some(action) = at.action.take() {
        action(world);
    }
}

impl Scene {
    /// Runs `action` in `FixedUpdate` on the `tick`th fixed tick from now, mid-frame when the
    /// frame step holds two ticks.
    fn at_tick(&mut self, tick: u32, action: impl FnOnce(&mut World) + Send + Sync + 'static) {
        self.app
            .insert_resource(AtTick {
                tick,
                seen: 0,
                action: Some(Box::new(action)),
            })
            .add_systems(FixedUpdate, run_at_tick);
    }

    fn ran_at_tick(&self) -> bool {
        self.app.world().resource::<AtTick>().action.is_none()
    }

    /// Updates until the scheduled action has run, then for `frames` more frames.
    fn run_past_action(&mut self, frames: usize) {
        for _ in 0..20 {
            if self.ran_at_tick() {
                break;
            }
            self.app.update();
        }
        assert!(self.ran_at_tick(), "the scheduled action never ran");
        for _ in 0..frames {
            self.app.update();
        }
    }

    fn assert_pose_agrees(&self, entity: Entity, context: &str) {
        let error = self
            .physics_absolute(entity)
            .distance(self.absolute(entity));
        assert!(
            error < TOLERANCE,
            "{context}: Position and CellCoord/Transform disagree by {error} m"
        );
    }
}

#[test]
fn a_scaled_collider_spawned_mid_frame_keeps_its_scale() {
    let mut scene = Scene::new(1.0 / 30.0, ORIGINS[1]);
    scene.settle();
    let root = scene.root;
    let cell = scene.origin_cell() + CellCoord::new(1, 0, -1);
    scene.at_tick(2, move |world| {
        world.spawn((
            Name::new("scaled static"),
            ChildOf(root),
            cell,
            Transform::from_xyz(3.0, 1.0, -2.0).with_scale(Vec3::splat(2.0)),
            RigidBody::Static,
            Collider::sphere(0.5),
        ));
        let body = world
            .spawn((
                Name::new("scaled body"),
                ChildOf(root),
                cell,
                Transform::from_xyz(-3.0, 1.0, 2.0)
                    .with_scale(Vec3::splat(2.0))
                    .with_rotation(Quat::from_rotation_y(1.0)),
                RigidBody::Kinematic,
            ))
            .id();
        world.spawn((
            Name::new("child collider"),
            ChildOf(body),
            Transform::from_xyz(1.0, 0.0, 0.0),
            Collider::sphere(0.5),
        ));
    });
    scene.run_past_action(4);

    let world = scene.app.world_mut();
    let mut colliders = world.query::<(&Name, &ColliderTransform, &ColliderAabb, &Position)>();
    let mut checked = 0;
    for (name, collider_transform, aabb, position) in colliders.iter(world) {
        let half_extent = (aabb.max - aabb.min) / 2.0;
        assert!(
            (collider_transform.scale - Vec3::splat(2.0)).length() < 1e-4
                && (half_extent - Vec3::splat(1.0)).length() < 0.05
                && ((aabb.max + aabb.min) / 2.0 - position.0).length() < 1e-3,
            "{name}: {collider_transform:?}, AABB half extent {half_extent}"
        );
        if name.as_str() == "child collider" {
            assert!(
                (collider_transform.translation - Vec3::new(2.0, 0.0, 0.0)).length() < 1e-4,
                "{name}: offset from its body {}",
                collider_transform.translation
            );
        }
        checked += 1;
    }
    assert_eq!(checked, 2);
}

#[test]
fn a_position_set_when_a_body_joins_a_collider_is_kept() {
    let mut scene = Scene::new(1.0 / 30.0, ORIGINS[1]);
    let collider = scene.body_near_origin(RigidBody::Static, Vec3::new(4.0, 0.0, 0.0), Vec3::ZERO);
    scene
        .app
        .world_mut()
        .entity_mut(collider)
        .remove::<RigidBody>();
    scene.settle();
    let target = scene.app.world().get::<Position>(collider).unwrap().0 + Vec3::new(10.0, 0.0, 0.0);
    scene.at_tick(2, move |world| {
        world
            .entity_mut(collider)
            .insert((RigidBody::Kinematic, Position(target)));
    });
    scene.run_past_action(0);
    let position = scene.app.world().get::<Position>(collider).unwrap().0;
    assert!(
        position.distance(target) < 1e-3,
        "the explicit Position was replaced by {position}"
    );
    scene.app.update();
    scene.assert_pose_agrees(collider, "a frame later");
}

#[test]
fn a_position_written_directly_moves_the_body() {
    each_setup(|scene, context| {
        let body = scene.body_near_origin(RigidBody::Dynamic, Vec3::new(2.0, 0.0, 0.0), Vec3::ZERO);
        scene.settle();
        let start = scene.absolute(body);
        scene.at_tick(2, move |world| {
            world.get_mut::<Position>(body).unwrap().0 += Vec3::new(60.0, 0.0, 0.0);
        });
        scene.run_past_action(2);
        let moved = scene.absolute(body) - start;
        assert!(
            (moved - DVec3::new(60.0, 0.0, 0.0)).length() < TOLERANCE,
            "{context}: the body moved by {moved}"
        );
        scene.assert_pose_agrees(body, context);
    });
}

#[test]
fn a_sleeping_body_follows_an_origin_shift_and_a_teleport() {
    let mut scene = Scene::new(1.0 / 30.0, ORIGINS[1]);
    let body = scene.body_near_origin(RigidBody::Dynamic, Vec3::new(2.0, 0.0, 0.0), Vec3::ZERO);
    for _ in 0..200 {
        if scene.app.world().entity(body).contains::<Sleeping>() {
            break;
        }
        scene.app.update();
    }
    assert!(scene.app.world().entity(body).contains::<Sleeping>());

    scene.shift_origin(CellCoord::new(-1, 0, 2));
    scene.app.update();
    scene.tick();
    scene.assert_pose_agrees(body, "after the origin shift");

    *scene.app.world_mut().get_mut::<Transform>(body).unwrap() =
        Transform::from_xyz(7.0, -3.0, 9.0);
    scene.tick();
    scene.assert_pose_agrees(body, "after the teleport");
}

#[test]
fn a_static_body_reparented_to_another_grid_moves_with_it() {
    let mut scene = Scene::new(1.0 / 30.0, ORIGINS[1]);
    let root = scene.root;
    let sub_cell = scene.origin_cell() + CellCoord::new(1, 0, 0);
    let sub_offset = Vec3::new(30.0, 5.0, -10.0);
    let sub_grid = scene
        .app
        .world_mut()
        .spawn((
            Grid::new(EDGE, 0.0),
            sub_cell,
            Transform::from_translation(sub_offset),
            ChildOf(root),
        ))
        .id();
    let body = scene.body_near_origin(RigidBody::Static, Vec3::new(2.0, 0.0, 0.0), Vec3::ZERO);
    scene.settle();
    let cell = *scene.app.world().get::<CellCoord>(body).unwrap();
    let translation = scene
        .app
        .world()
        .get::<Transform>(body)
        .unwrap()
        .translation;

    scene.at_tick(1, move |world| {
        world.entity_mut(body).insert(ChildOf(sub_grid));
    });
    scene.run_past_action(0);

    let expected = scene.grid().cell_to_float(&sub_cell)
        + sub_offset.as_dvec3()
        + scene.grid().cell_to_float(&cell)
        + translation.as_dvec3();
    let error = scene.physics_absolute(body).distance(expected);
    assert!(error < TOLERANCE, "the body's Position is {error} m off");
}

#[test]
fn a_body_switched_to_static_mid_frame_stops_where_it_is() {
    each_setup(|scene, context| {
        let body = scene.body_near_origin(
            RigidBody::Dynamic,
            Vec3::new(0.0, 0.0, 5.0),
            Vec3::new(3.0, 0.0, 1.0),
        );
        scene.settle();
        scene.at_tick(2, move |world| {
            world.entity_mut(body).insert(RigidBody::Static);
        });
        scene.run_past_action(1);
        let stopped = scene.absolute(body);
        scene.assert_pose_agrees(body, context);
        for _ in 0..10 {
            scene.app.update();
        }
        let drift = scene.absolute(body).distance(stopped);
        assert!(
            drift < TOLERANCE,
            "{context}: the static body drifted {drift} m"
        );
        scene.assert_pose_agrees(body, context);
    });
}

#[test]
fn a_child_collider_under_a_non_uniformly_scaled_body_matches_avians_propagation() {
    let mut scene = Scene::new(1.0 / 30.0, ORIGINS[1]);
    scene.settle();
    let root = scene.root;
    let cell = scene.origin_cell() + CellCoord::new(1, 0, -1);
    let tilt = Quat::from_rotation_z(std::f32::consts::FRAC_PI_4);
    scene.at_tick(2, move |world| {
        let body = world
            .spawn((
                ChildOf(root),
                cell,
                Transform::from_xyz(3.0, 1.0, -2.0).with_scale(Vec3::new(2.0, 1.0, 1.0)),
                RigidBody::Static,
            ))
            .id();
        world.spawn((
            Name::new("tilted collider"),
            ChildOf(body),
            Transform::from_xyz(1.0, 0.0, 0.0).with_rotation(tilt),
            Collider::cuboid(1.0, 1.0, 1.0),
        ));
    });
    scene.run_past_action(4);

    let world = scene.app.world_mut();
    let (collider, collider_transform, collider_of) = world
        .query::<(Entity, &ColliderTransform, &avian3d::prelude::ColliderOf)>()
        .single(world)
        .unwrap();
    let (collider_transform, body) = (*collider_transform, collider_of.body);
    assert!(
        (collider_transform.scale - Vec3::new(2.0, 1.0, 1.0)).length() < 1e-5
            && (collider_transform.translation - Vec3::new(2.0, 0.0, 0.0)).length() < 1e-5
            && collider_transform.rotation.dot(tilt).abs() > 1.0 - 1e-6,
        "{collider_transform:?}"
    );

    // A body edit makes avian propagate again; it must agree with the value already there.
    world.get_mut::<Transform>(body).unwrap().set_changed();
    scene.tick();
    let after = *scene
        .app
        .world()
        .get::<ColliderTransform>(collider)
        .unwrap();
    assert_eq!(after, collider_transform);
}

/// The body's and the named collider's `ColliderTransform` and `Position`.
fn collider_state(scene: &mut Scene, name: &str) -> (ColliderTransform, Vec3, Entity) {
    let world = scene.app.world_mut();
    let (transform, position, collider_of) = world
        .query::<(
            &Name,
            &ColliderTransform,
            &Position,
            &avian3d::prelude::ColliderOf,
        )>()
        .iter(world)
        .find(|(found, ..)| found.as_str() == name)
        .map(|(_, transform, position, collider_of)| (*transform, position.0, collider_of.body))
        .unwrap_or_else(|| panic!("no collider named {name}"));
    (transform, position, collider_of)
}

fn assert_collider_transform(
    actual: ColliderTransform,
    translation: Vec3,
    scale: Vec3,
    what: &str,
) {
    assert!(
        (actual.translation - translation).length() < 1e-4
            && (actual.scale - scale).length() < 1e-5,
        "{what}: {actual:?}, expected translation {translation} and scale {scale}"
    );
}

#[test]
fn a_child_collider_spawned_under_a_settled_far_body_sits_on_its_body() {
    let mut scene = Scene::new(1.0 / 30.0, ORIGINS[1]);
    let body = scene.body_near_origin(
        RigidBody::Kinematic,
        Vec3::new(2000.0, 0.0, 0.0),
        Vec3::ZERO,
    );
    scene.app.world_mut().entity_mut(body).remove::<Collider>();
    scene.settle();
    scene.at_tick(2, move |world| {
        world.spawn((
            Name::new("child"),
            ChildOf(body),
            Transform::from_xyz(1.0, 0.0, 0.0),
            Collider::sphere(0.5),
        ));
    });
    scene.run_past_action(2);

    let (collider_transform, position, _) = collider_state(&mut scene, "child");
    assert_collider_transform(collider_transform, Vec3::X, Vec3::ONE, "child");
    let body_position = scene.app.world().get::<Position>(body).unwrap().0;
    assert!(
        (position - body_position - Vec3::X).length() < 1e-3,
        "the collider is {} from its body",
        position - body_position
    );
}

/// avian seeds a new collider's `GlobalTransform` from the `Transform` chain without the cell,
/// and big_space recomputes a settled entity only when its `Transform` changes. Like a glTF
/// mesh that gets its collider once its scene is ready.
#[test]
fn a_collider_added_to_a_settled_nested_entity_keeps_its_global_transform() {
    let mut scene = Scene::new(1.0 / 30.0, ORIGINS[1]);
    let body = scene.body_near_origin(RigidBody::Static, Vec3::new(2000.0, 0.0, 0.0), Vec3::ZERO);
    let world = scene.app.world_mut();
    world.entity_mut(body).remove::<Collider>();
    let holder = world
        .spawn((ChildOf(body), Transform::from_xyz(1.0, 0.0, 0.0)))
        .id();
    let mesh = world
        .spawn((ChildOf(holder), Transform::from_xyz(0.0, 1.0, 0.0)))
        .id();
    scene.settle();

    let world = scene.app.world_mut();
    world.entity_mut(mesh).insert(Collider::sphere(0.5));
    scene.app.update();

    let world = scene.app.world();
    let body_translation = world.get::<GlobalTransform>(body).unwrap().translation();
    let mesh_translation = world.get::<GlobalTransform>(mesh).unwrap().translation();
    assert!(
        (mesh_translation - body_translation - Vec3::new(1.0, 1.0, 0.0)).length() < 1e-3,
        "the mesh renders {} from its body",
        mesh_translation - body_translation
    );
}

#[test]
fn a_child_colliders_transform_edit_reaches_its_collider_transform() {
    let mut scene = Scene::new(1.0 / 30.0, ORIGINS[1]);
    let body = scene.body_near_origin(RigidBody::Static, Vec3::new(5.0, 0.0, 0.0), Vec3::ZERO);
    scene.app.world_mut().entity_mut(body).remove::<Collider>();
    let child = scene
        .app
        .world_mut()
        .spawn((
            Name::new("child"),
            ChildOf(body),
            Transform::from_xyz(1.0, 0.0, 0.0),
            Collider::sphere(0.5),
        ))
        .id();
    scene.settle();

    scene
        .app
        .world_mut()
        .get_mut::<Transform>(child)
        .unwrap()
        .translation = Vec3::new(0.0, 3.0, 0.0);
    scene.tick();

    let (collider_transform, ..) = collider_state(&mut scene, "child");
    assert_collider_transform(
        collider_transform,
        Vec3::new(0.0, 3.0, 0.0),
        Vec3::ONE,
        "child",
    );
}

#[test]
fn replacing_a_scaled_bodys_rigid_body_keeps_its_collider_scale() {
    let mut scene = Scene::new(1.0 / 30.0, ORIGINS[1]);
    let body = scene.body_near_origin(RigidBody::Kinematic, Vec3::new(5.0, 0.0, 0.0), Vec3::ZERO);
    let world = scene.app.world_mut();
    world.entity_mut(body).insert(Name::new("scaled"));
    world.get_mut::<Transform>(body).unwrap().scale = Vec3::splat(2.0);
    scene.settle();
    scene.at_tick(2, move |world| {
        world.entity_mut(body).insert(RigidBody::Static);
    });
    scene.run_past_action(3);

    let (collider_transform, ..) = collider_state(&mut scene, "scaled");
    assert_collider_transform(collider_transform, Vec3::ZERO, Vec3::splat(2.0), "scaled");
    let aabb = scene.app.world().get::<ColliderAabb>(body).unwrap();
    let half_extent = (aabb.max - aabb.min) / 2.0;
    assert!(
        (half_extent - Vec3::ONE).length() < 0.05,
        "AABB half extent {half_extent}"
    );
}

#[test]
fn a_body_inserted_between_a_body_and_its_collider_takes_the_collider_at_its_offset() {
    let mut scene = Scene::new(1.0 / 30.0, ORIGINS[1]);
    let outer = scene.body_near_origin(
        RigidBody::Kinematic,
        Vec3::new(150.0, 0.0, -120.0),
        Vec3::ZERO,
    );
    let world = scene.app.world_mut();
    world.entity_mut(outer).remove::<Collider>();
    let middle = world
        .spawn((ChildOf(outer), Transform::from_xyz(0.0, 2.0, 0.0)))
        .id();
    world.spawn((
        Name::new("inner"),
        ChildOf(middle),
        Transform::from_xyz(1.0, 0.0, 0.0),
        Collider::sphere(0.5),
    ));
    scene.settle();
    let (before, ..) = collider_state(&mut scene, "inner");
    assert_collider_transform(
        before,
        Vec3::new(1.0, 2.0, 0.0),
        Vec3::ONE,
        "inner on outer",
    );

    scene.at_tick(2, move |world| {
        world.entity_mut(middle).insert(RigidBody::Kinematic);
    });
    scene.run_past_action(3);

    let (after, _, body) = collider_state(&mut scene, "inner");
    assert_eq!(body, middle);
    assert_collider_transform(after, Vec3::X, Vec3::ONE, "inner on middle");
}

#[test]
fn a_sub_grids_scale_does_not_scale_its_colliders() {
    let mut scene = Scene::new(1.0 / 30.0, ORIGINS[1]);
    let root = scene.root;
    let origin_cell = scene.origin_cell();
    let world = scene.app.world_mut();
    let sub_grid = world
        .spawn((
            Grid::new(EDGE, 0.0),
            origin_cell,
            Transform::from_xyz(10.0, 0.0, 0.0).with_scale(Vec3::splat(2.0)),
            ChildOf(root),
        ))
        .id();
    let body = world
        .spawn((
            Name::new("in sub-grid"),
            ChildOf(sub_grid),
            CellCoord::default(),
            Transform::from_xyz(3.0, 0.0, 0.0),
            RigidBody::Static,
            Collider::sphere(0.5),
        ))
        .id();
    scene.settle();

    let (collider_transform, ..) = collider_state(&mut scene, "in sub-grid");
    assert_collider_transform(collider_transform, Vec3::ZERO, Vec3::ONE, "in sub-grid");
    let aabb = scene.app.world().get::<ColliderAabb>(body).unwrap();
    let half_extent = (aabb.max - aabb.min) / 2.0;
    assert!(
        (half_extent - Vec3::splat(0.5)).length() < 0.05,
        "AABB half extent {half_extent}"
    );
}

/// The probed collider's `ColliderTransform` change tick, as seen at the end of the last fixed
/// tick.
#[derive(Resource)]
struct ColliderTransformProbe {
    entity: Entity,
    changes: u32,
    last: Option<Tick>,
}

fn count_collider_transform_changes(
    mut probe: ResMut<ColliderTransformProbe>,
    colliders: Query<Ref<ColliderTransform>>,
) {
    let changed = colliders.get(probe.entity).unwrap().last_changed();
    if probe.last.is_some_and(|last| last != changed) {
        probe.changes += 1;
    }
    probe.last = Some(changed);
}

#[test]
fn collider_scale_agrees_with_avians_bit_for_bit_where_both_propagate() {
    let scales = [
        Vec3::new(1.1, 1.3, 0.7),
        Vec3::new(1.7, 0.3, 1.9),
        Vec3::new(0.9, 1.1, 1.3),
    ];
    // The order matters only if it changes the float result; make sure it does here.
    assert_ne!(
        (scales[0] * scales[1]) * scales[2],
        scales[0] * (scales[1] * scales[2])
    );

    let mut scene = Scene::new(1.0 / 30.0, ORIGINS[1]);
    // With a `Transform` on the root, avian's own collider propagation runs too.
    let root = scene.root;
    let cell = scene.origin_cell();
    let world = scene.app.world_mut();
    world.entity_mut(root).insert(Transform::default());
    let outer = world
        .spawn((ChildOf(root), cell, Transform::from_scale(scales[0])))
        .id();
    let inner = world
        .spawn((ChildOf(outer), Transform::from_scale(scales[1])))
        .id();
    let body = world
        .spawn((
            ChildOf(inner),
            Transform::from_scale(scales[2]),
            RigidBody::Kinematic,
            LinearVelocity(Vec3::new(1.0, 0.0, 0.0)),
        ))
        .id();
    let collider = world
        .spawn((
            Name::new("deep"),
            ChildOf(body),
            Transform::from_xyz(1.0, 0.0, 0.0),
            Collider::sphere(0.5),
        ))
        .id();
    scene.settle();

    let (collider_transform, ..) = collider_state(&mut scene, "deep");
    assert_eq!(
        collider_transform.scale,
        (scales[0] * scales[1]) * scales[2],
        "not accumulated top-down"
    );
    scene
        .app
        .insert_resource(ColliderTransformProbe {
            entity: collider,
            changes: 0,
            last: None,
        })
        .add_systems(FixedLast, count_collider_transform_changes);
    for _ in 0..10 {
        scene.app.update();
    }
    assert_eq!(
        scene
            .app
            .world()
            .resource::<ColliderTransformProbe>()
            .changes,
        0,
        "the two propagations kept rewriting the moving body's collider"
    );
}

#[test]
fn scaling_a_new_parent_of_a_reparented_body_scales_its_collider() {
    let mut scene = Scene::new(1.0 / 30.0, ORIGINS[1]);
    let root = scene.root;
    let cell = scene.origin_cell();
    let world = scene.app.world_mut();
    let holder = world
        .spawn((ChildOf(root), cell, Transform::from_xyz(4.0, 0.0, 0.0)))
        .id();
    world.spawn((
        Name::new("held"),
        ChildOf(holder),
        Transform::default(),
        RigidBody::Static,
        Collider::sphere(0.5),
    ));
    let new_parent = world
        .spawn((ChildOf(root), cell, Transform::from_xyz(-4.0, 0.0, 0.0)))
        .id();
    scene.settle();

    // No body above `holder`, so avian reinserts no `ColliderOf` for this.
    scene.at_tick(2, move |world| {
        world
            .entity_mut(holder)
            .remove::<CellCoord>()
            .insert(ChildOf(new_parent));
    });
    scene.run_past_action(2);
    scene.at_tick(2, move |world| {
        world.get_mut::<Transform>(new_parent).unwrap().scale = Vec3::splat(2.0);
    });
    scene.run_past_action(2);

    let (collider_transform, ..) = collider_state(&mut scene, "held");
    assert_collider_transform(collider_transform, Vec3::ZERO, Vec3::splat(2.0), "held");
}

#[test]
fn scaling_a_root_grid_with_a_transform_does_not_scale_its_colliders() {
    let mut scene = Scene::new(1.0 / 30.0, ORIGINS[1]);
    let root = scene.root;
    scene
        .app
        .world_mut()
        .entity_mut(root)
        .insert(Transform::default());
    let body = scene.body_near_origin(RigidBody::Static, Vec3::new(3.0, 0.0, 0.0), Vec3::ZERO);
    scene
        .app
        .world_mut()
        .entity_mut(body)
        .insert(Name::new("on root"));
    scene.settle();

    // avian's own propagation runs from this root and takes the grid's scale.
    scene.at_tick(2, move |world| {
        world.get_mut::<Transform>(root).unwrap().scale = Vec3::splat(2.0);
    });
    scene.run_past_action(2);

    let (collider_transform, ..) = collider_state(&mut scene, "on root");
    assert_collider_transform(collider_transform, Vec3::ZERO, Vec3::ONE, "on root");
}

#[test]
fn a_body_with_its_own_grid_places_its_colliders_through_their_cells() {
    let mut scene = Scene::new(1.0 / 30.0, ORIGINS[1]);
    let root = scene.root;
    let cell = scene.origin_cell() + CellCoord::new(1, 0, -1);
    scene.settle();
    scene.at_tick(2, move |world| {
        let ship = world
            .spawn((
                ChildOf(root),
                cell,
                Transform::from_xyz(3.0, 1.0, -2.0).with_rotation(Quat::from_rotation_y(0.4)),
                Grid::new(10.0, 0.0),
                RigidBody::Kinematic,
            ))
            .id();
        world.spawn((
            Name::new("deck"),
            ChildOf(ship),
            CellCoord::new(1, 0, 0),
            Transform::from_xyz(2.0, 0.5, 0.0),
            Collider::sphere(0.5),
        ));
    });
    scene.run_past_action(3);

    let (collider_transform, ..) = collider_state(&mut scene, "deck");
    assert_collider_transform(
        collider_transform,
        Vec3::new(12.0, 0.5, 0.0),
        Vec3::ONE,
        "deck",
    );
}

/// A kinematic body with a 10 m grid of its own, outside cell zero of the root grid.
fn spawn_ship(scene: &mut Scene, scale: f32) -> Entity {
    let root = scene.root;
    let cell = scene.origin_cell() + CellCoord::new(1, 0, -1);
    scene
        .app
        .world_mut()
        .spawn((
            Name::new("ship"),
            ChildOf(root),
            cell,
            Transform::from_xyz(3.0, 1.0, -2.0)
                .with_rotation(Quat::from_rotation_y(0.4))
                .with_scale(Vec3::splat(scale)),
            Grid::new(10.0, 0.0),
            RigidBody::Kinematic,
        ))
        .id()
}

#[test]
fn moving_a_holder_to_another_cell_of_a_ship_grid_moves_its_collider() {
    let mut scene = Scene::new(1.0 / 30.0, ORIGINS[1]);
    let ship = spawn_ship(&mut scene, 1.0);
    let world = scene.app.world_mut();
    let holder = world
        .spawn((
            ChildOf(ship),
            CellCoord::new(1, 0, 0),
            Transform::from_xyz(2.0, 0.0, 0.0),
        ))
        .id();
    world.spawn((
        Name::new("held"),
        ChildOf(holder),
        Transform::from_xyz(3.0, 0.0, 0.0),
        Collider::sphere(0.5),
    ));
    scene.settle();
    let (before, ..) = collider_state(&mut scene, "held");
    assert_collider_transform(before, Vec3::new(15.0, 0.0, 0.0), Vec3::ONE, "before");

    scene.at_tick(2, move |world| {
        *world.get_mut::<CellCoord>(holder).unwrap() = CellCoord::new(2, 0, 0);
    });
    scene.run_past_action(2);

    let (after, ..) = collider_state(&mut scene, "held");
    assert_collider_transform(after, Vec3::new(25.0, 0.0, 0.0), Vec3::ONE, "after");
}

#[test]
fn a_collider_in_a_sub_grid_of_a_ship_is_placed_through_both_grids() {
    let mut scene = Scene::new(1.0 / 30.0, ORIGINS[1]);
    scene.settle();
    let root = scene.root;
    let cell = scene.origin_cell() + CellCoord::new(1, 0, -1);
    scene.at_tick(2, move |world| {
        let ship = world
            .spawn((
                ChildOf(root),
                cell,
                Transform::from_xyz(3.0, 1.0, -2.0),
                Grid::new(10.0, 0.0),
                RigidBody::Kinematic,
            ))
            .id();
        let deck = world
            .spawn((
                ChildOf(ship),
                CellCoord::new(1, 0, 0),
                Transform::from_xyz(2.0, 0.0, 0.0)
                    .with_rotation(Quat::from_rotation_z(std::f32::consts::FRAC_PI_2)),
                Grid::new(5.0, 0.0),
            ))
            .id();
        world.spawn((
            Name::new("on deck"),
            ChildOf(deck),
            CellCoord::new(1, 0, 0),
            Transform::from_xyz(1.0, 0.0, 0.0),
            Collider::sphere(0.5),
        ));
    });
    scene.run_past_action(3);

    // The deck turns its 6 m along X into 6 m along Y.
    let (collider_transform, ..) = collider_state(&mut scene, "on deck");
    assert_collider_transform(
        collider_transform,
        Vec3::new(12.0, 6.0, 0.0),
        Vec3::ONE,
        "on deck",
    );
}

#[test]
fn a_scaled_ship_grids_own_collider_takes_its_scale() {
    let mut scene = Scene::new(1.0 / 30.0, ORIGINS[1]);
    let ship = spawn_ship(&mut scene, 2.0);
    scene
        .app
        .world_mut()
        .entity_mut(ship)
        .insert(Collider::sphere(0.5));
    scene.settle();

    let (collider_transform, ..) = collider_state(&mut scene, "ship");
    assert_collider_transform(collider_transform, Vec3::ZERO, Vec3::splat(2.0), "ship");
    let aabb = scene.app.world().get::<ColliderAabb>(ship).unwrap();
    let half_extent = (aabb.max - aabb.min) / 2.0;
    assert!(
        (half_extent - Vec3::ONE).length() < 0.05,
        "AABB half extent {half_extent}"
    );
}

#[test]
fn detaching_a_holder_from_a_scaled_parent_unscales_its_collider() {
    let mut scene = Scene::new(1.0 / 30.0, ORIGINS[1]);
    let root = scene.root;
    let cell = scene.origin_cell();
    let world = scene.app.world_mut();
    let scaled = world
        .spawn((ChildOf(root), cell, Transform::from_scale(Vec3::splat(2.0))))
        .id();
    let holder = world.spawn((ChildOf(scaled), Transform::default())).id();
    world.spawn((
        Name::new("held"),
        ChildOf(holder),
        Transform::default(),
        RigidBody::Static,
        Collider::sphere(0.5),
    ));
    scene.settle();
    let (before, ..) = collider_state(&mut scene, "held");
    assert_collider_transform(before, Vec3::ZERO, Vec3::splat(2.0), "before");

    scene.at_tick(2, move |world| {
        world.entity_mut(holder).remove::<ChildOf>();
    });
    scene.run_past_action(2);

    let (after, ..) = collider_state(&mut scene, "held");
    assert_collider_transform(after, Vec3::ZERO, Vec3::ONE, "after");
}

/// A holder in the floating origin's cell, not a grid and not a body, posed by `pose`.
fn spawn_holder(scene: &mut Scene, pose: Transform) -> Entity {
    let root = scene.root;
    let cell = scene.origin_cell();
    scene
        .app
        .world_mut()
        .spawn((ChildOf(root), cell, pose))
        .id()
}

/// A yaw that, applied again every tick, turns a body visibly within one.
fn turned() -> Transform {
    Transform::from_xyz(6.0, 2.0, -9.0).with_rotation(Quat::from_rotation_y(2.6))
}

/// A body with a small sphere collider under `parent`, at `local`, moving at `velocity`.
fn spawn_child_body(
    scene: &mut Scene,
    parent: Entity,
    rigid_body: RigidBody,
    local: Transform,
    velocity: Vec3,
) -> Entity {
    scene
        .app
        .world_mut()
        .spawn((
            ChildOf(parent),
            local,
            rigid_body,
            Collider::sphere(0.5),
            LinearVelocity(velocity),
        ))
        .id()
}

/// How far the drawn pose (`GlobalTransform`) is from avian's (`Position`, `Rotation`): metres
/// and [`rotation_error`]. Both are in the floating origin's frame while it does not move.
fn drawn_versus_simulated(scene: &Scene, entity: Entity) -> [f64; 2] {
    let world = scene.app.world();
    let (_, drawn_rotation, drawn) = world
        .get::<GlobalTransform>(entity)
        .unwrap()
        .to_scale_rotation_translation();
    let position = world.get::<Position>(entity).unwrap().0;
    let rotation = world.get::<Rotation>(entity).unwrap().0;
    [
        f64::from(drawn.distance(position)),
        rotation_error(drawn_rotation, rotation),
    ]
}

fn assert_drawn_where_simulated(scene: &Scene, entity: Entity, context: &str) {
    let errors = drawn_versus_simulated(scene, entity);
    assert!(
        errors.iter().all(|&error| error < TOLERANCE),
        "{context}: drawn off the physics pose by [metres, rotation] {errors:?}"
    );
}

#[test]
fn a_static_body_under_a_turned_parent_keeps_its_pose() {
    let mut scene = Scene::new(1.0 / 30.0, ORIGINS[1]);
    let holder = spawn_holder(&mut scene, turned());
    let local = Transform::from_xyz(4.0, 1.0, -2.0).with_rotation(Quat::from_rotation_x(0.3));
    let body = spawn_child_body(&mut scene, holder, RigidBody::Static, local, Vec3::ZERO);
    scene.settle();
    let settled = *scene.app.world().get::<GlobalTransform>(body).unwrap();
    assert_drawn_where_simulated(&scene, body, "settled");

    for _ in 0..64 {
        scene.tick();
    }
    let world = scene.app.world();
    assert_eq!(*world.get::<Transform>(body).unwrap(), local);
    let global = world.get::<GlobalTransform>(body).unwrap();
    assert!(
        global.translation().distance(settled.translation()) < TOLERANCE as f32
            && rotation_error(global.rotation(), settled.rotation()) < TOLERANCE,
        "the body moved from {settled:?} to {global:?}"
    );
    assert_drawn_where_simulated(&scene, body, "after 64 ticks");
}

#[test]
fn bodies_under_a_turned_or_scaled_parent_are_drawn_where_physics_puts_them() {
    each_setup(|scene, context| {
        let turned_holder = spawn_holder(scene, turned());
        let scaled_holder = spawn_holder(
            scene,
            Transform::from_xyz(-8.0, 0.0, 4.0)
                .with_rotation(Quat::from_rotation_x(0.5))
                .with_scale(Vec3::splat(2.0)),
        );
        let root = scene.root;
        let origin_cell = scene.origin_cell();
        let turned_grid = scene
            .app
            .world_mut()
            .spawn((
                Grid::new(EDGE, 0.0),
                origin_cell,
                turned().with_translation(Vec3::new(-6.0, 3.0, 12.0)),
                ChildOf(root),
            ))
            .id();
        let local = Transform::from_xyz(3.0, 0.0, 1.0).with_rotation(Quat::from_rotation_z(0.2));
        let velocity = Vec3::new(2.0, 0.5, -1.0);
        let bodies = [
            spawn_child_body(scene, turned_holder, RigidBody::Dynamic, local, velocity),
            spawn_child_body(scene, scaled_holder, RigidBody::Kinematic, local, velocity),
            spawn_child_body(scene, turned_grid, RigidBody::Kinematic, local, velocity),
        ];
        let world = scene.app.world_mut();
        world.entity_mut(bodies[2]).insert(CellCoord::default());
        for body in bodies {
            world
                .entity_mut(body)
                .insert(AngularVelocity(Vec3::new(0.3, 1.0, 0.0)));
        }
        scene.settle();
        let start = scene.fixed_elapsed();
        let starts = bodies.map(|body| scene.physics_absolute(body));
        while scene.fixed_elapsed() - start < RUN_SECONDS {
            scene.app.update();
            let elapsed = scene.fixed_elapsed() - start;
            for (index, (body, from)) in bodies.into_iter().zip(starts).enumerate() {
                let context = format!("{context}, body {index}, after {elapsed} s");
                let error = scene
                    .physics_absolute(body)
                    .distance(from + velocity.as_dvec3() * elapsed);
                assert!(
                    error < TOLERANCE,
                    "{context}: physics off its track by {error} m"
                );
                assert_drawn_where_simulated(scene, body, &context);
            }
        }
    });
}

/// A static body straight in the grid, and one under a turned holder, near the floating origin.
fn static_bodies(scene: &mut Scene) -> (Entity, Entity, Entity) {
    let in_grid = scene.body_near_origin(RigidBody::Static, Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO);
    scene
        .app
        .world_mut()
        .get_mut::<Transform>(in_grid)
        .unwrap()
        .rotate_y(2.6);
    let holder = spawn_holder(scene, turned());
    let nested = spawn_child_body(
        scene,
        holder,
        RigidBody::Static,
        Transform::from_xyz(4.0, 1.0, -2.0),
        Vec3::ZERO,
    );
    (in_grid, holder, nested)
}

#[test]
fn static_bodies_follow_an_origin_shift() {
    each_setup(|scene, context| {
        let (in_grid, _, nested) = static_bodies(scene);
        scene.settle();
        let before = [in_grid, nested].map(|body| scene.physics_absolute(body));
        let transforms =
            [in_grid, nested].map(|body| *scene.app.world().get::<Transform>(body).unwrap());

        scene.shift_origin(CellCoord::new(1, -1, 0));
        scene.app.update();
        scene.tick();
        for ((body, before), transform) in [in_grid, nested].into_iter().zip(before).zip(transforms)
        {
            let error = scene.physics_absolute(body).distance(before);
            assert!(error < TOLERANCE, "{context}: Position moved {error} m");
            assert_eq!(
                *scene.app.world().get::<Transform>(body).unwrap(),
                transform
            );
            scene.app.update();
            assert_drawn_where_simulated(scene, body, context);
        }
    });
}

#[test]
fn static_bodies_moved_by_game_code_are_picked_up_across_cells() {
    each_setup(|scene, context| {
        let (in_grid, holder, nested) = static_bodies(scene);
        scene.settle();
        let cells =
            [in_grid, holder].map(|entity| *scene.app.world().get::<CellCoord>(entity).unwrap());
        // Past the cell edge, so big_space recenters both into the next cell.
        let world = scene.app.world_mut();
        world.get_mut::<Transform>(in_grid).unwrap().translation.x = 0.8 * EDGE;
        world.get_mut::<Transform>(holder).unwrap().translation.x = 0.8 * EDGE;
        world.get_mut::<Transform>(nested).unwrap().rotate_x(0.5);
        let expected = [in_grid, holder].map(|entity| scene.absolute(entity));
        scene.app.update();
        scene.tick();
        scene.app.update();

        for (entity, cell) in [in_grid, holder].into_iter().zip(cells) {
            assert_ne!(
                *scene.app.world().get::<CellCoord>(entity).unwrap(),
                cell,
                "{context}: not recentered"
            );
        }
        let error = scene.physics_absolute(in_grid).distance(expected[0]);
        assert!(
            error < TOLERANCE,
            "{context}: the body in the grid is {error} m off"
        );
        let world = scene.app.world();
        let holder_global = world.get::<GlobalTransform>(holder).unwrap();
        let nested_local = world.get::<Transform>(nested).unwrap();
        let wanted = holder_global.mul_transform(*nested_local);
        let position = world.get::<Position>(nested).unwrap().0;
        let rotation = world.get::<Rotation>(nested).unwrap().0;
        assert!(
            position.distance(wanted.translation()) < TOLERANCE as f32
                && rotation_error(rotation, wanted.rotation()) < TOLERANCE,
            "{context}: the nested body is at {position}, {rotation:?}, not {wanted:?}"
        );
        let error = scene.absolute(holder).distance(expected[1]);
        assert!(error < TOLERANCE, "{context}: the holder is {error} m off");
        for body in [in_grid, nested] {
            assert_drawn_where_simulated(scene, body, context);
        }
    });
}
