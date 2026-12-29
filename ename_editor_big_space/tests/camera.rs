//! The editor camera in a big_space grid: flying, orbiting and being placed there, and holding the
//! floating origin.

mod common;

use std::time::Duration;

use bevy::{
    input::{InputPlugin, mouse::MouseMotion},
    math::DVec3,
    prelude::*,
    time::TimeUpdateStrategy,
};
use ename_big_space::{
    BigSpace, BigSpaceCameraController, BigSpaceDefaultPlugins, BigSpacePlugin, CellCoord,
    FrozenOrigin, Grid,
};
use ename_editor::{CameraCommandsPlugin, EditorCameraPlugin};
use ename_editor_big_space::EditorBigSpacePlugin;
use ename_engine::{
    command::{Caller, CommandPlugin, CommandScope, CommandWorldExt, Reply},
    debug_switch::{DebugSwitchPlugin, DebugSwitchValue, DebugSwitchWorldExt},
    spatial,
    stage::WorldLoaded,
    wait::WaitPlugin,
};
use serde_json::json;

use common::{editor_camera, orbit_distance, pivot};

const EDGE: f32 = 100.0;

fn app() -> App {
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        InputPlugin,
        BigSpaceDefaultPlugins,
        BigSpacePlugin,
        EditorCameraPlugin {
            settings: default(),
        },
        EditorBigSpacePlugin,
        CommandPlugin,
        WaitPlugin,
        CameraCommandsPlugin,
        DebugSwitchPlugin,
    ))
    .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(
        1.0 / 60.0,
    )));
    app.finish();
    app.cleanup();
    app.update();
    app
}

/// Spawns a root grid and lets the camera attach to it, as opening a stage does.
fn open_grid(app: &mut App) -> Entity {
    let grid = app
        .world_mut()
        .spawn((BigSpace::default(), Grid::new(EDGE, 0.0)))
        .id();
    app.update();
    app.update();
    let camera = editor_camera(app);
    assert_eq!(
        spatial::position(app.world(), camera).unwrap().frame,
        Some(grid),
        "the camera is not attached"
    );
    grid
}

fn position(app: &App, entity: Entity) -> DVec3 {
    spatial::position(app.world(), entity).unwrap().position
}

fn look_at(app: &mut App, position: [f64; 3], target: [f64; 3]) {
    let reply = app.world_mut().call_command(
        "camera.look_at",
        json!({ "position": position, "look_at": target }),
        Caller {
            scope: CommandScope::Development,
            cwd: None,
        },
    );
    assert!(matches!(reply, Ok(Reply::Job(_))), "not a job");
    for _ in 0..3 {
        app.update();
    }
}

fn hold(app: &mut App, key: KeyCode) {
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Right);
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(key);
}

fn orbit(app: &mut App) {
    hold(app, KeyCode::AltLeft);
    for _ in 0..10 {
        app.world_mut().write_message(MouseMotion {
            delta: Vec2::new(3.0, 1.0),
        });
        app.update();
    }
}

#[test]
fn the_camera_flies_smoothly_from_cell_to_cell() {
    let mut app = app();
    open_grid(&mut app);
    let camera = editor_camera(&mut app);
    assert!(
        !app.world()
            .entity(camera)
            .contains::<BigSpaceCameraController>(),
        "the editor camera must not carry big_space's controller"
    );
    // Level, just short of the edge of a cell far out.
    look_at(
        &mut app,
        [250_000.0, 10.0, 90_056.0],
        [250_000.0, 10.0, 0.0],
    );
    let cell = *app.world().get::<CellCoord>(camera).unwrap();

    hold(&mut app, KeyCode::KeyW);
    let mut steps = Vec::new();
    for _ in 0..60 {
        let before = position(&app, camera);
        app.update();
        let step = position(&app, camera) - before;
        assert!(step.x.abs() < 1e-4 && step.y.abs() < 1e-4, "swerved {step}");
        steps.push(-step.z);
    }

    assert_ne!(*app.world().get::<CellCoord>(camera).unwrap(), cell);
    // It speeds up and never jumps, whichever cell it is in. The initial speed is 16 m/s.
    let top = 16.0 / 60.0;
    for pair in steps.windows(2) {
        assert!(pair[1] > pair[0] - 1e-4, "slowed down: {steps:?}");
    }
    assert!((steps[59] - top).abs() < 1e-3, "{steps:?}");
}

#[test]
fn orbit_moves_the_camera_into_the_grid_its_pivot_is_in() {
    // This `Grid` carries no `BigSpace` marker, so the camera is never attached to it: at the start
    // the pivot is in a grid and the camera is in none.
    let mut app = app();
    let camera = editor_camera(&mut app);
    let pivot = pivot(app.world(), camera);
    let grid = app.world_mut().spawn(Grid::new(EDGE, 0.0)).id();
    app.world_mut().entity_mut(pivot).insert((
        CellCoord::new(2, 0, 0),
        Transform::from_xyz(1.0, 0.0, 0.0),
        ChildOf(grid),
    ));
    assert!(!app.world().entity(camera).contains::<CellCoord>());

    orbit(&mut app);

    let placed = spatial::position(app.world(), camera).unwrap();
    assert_eq!(placed.frame, Some(grid));
    assert_eq!(position(&app, pivot), DVec3::new(201.0, 0.0, 0.0));
    let distance = placed.position.distance(position(&app, pivot));
    let expected = f64::from(orbit_distance(app.world(), camera));
    assert!(
        (distance - expected).abs() < 1e-2,
        "orbits at {distance}, not at {expected}"
    );
}

/// Attachment moves only the camera, so in a world nobody announced the pivot is in no grid yet.
#[test]
fn orbiting_a_pivot_in_no_grid_keeps_the_camera_in_its_own() {
    let mut app = app();
    let grid = open_grid(&mut app);
    let camera = editor_camera(&mut app);
    let focus = pivot(app.world(), camera);
    assert!(!app.world().entity(focus).contains::<ChildOf>());

    orbit(&mut app);

    let placed = spatial::position(app.world(), camera).unwrap();
    assert_eq!(placed.frame, Some(grid));
    let pivot_at = app.world().get::<Transform>(focus).unwrap().translation;
    let distance = placed.position.distance(pivot_at.as_dvec3());
    assert!((distance - 10.0).abs() < 1e-2, "orbits at {distance}");
}

/// Closing a stage despawns its grid and everything in it, the orbit pivot included; the camera is
/// rescued.
#[test]
fn placing_after_the_grid_was_replaced_moves_a_live_pivot() {
    let mut app = app();
    let grid = open_grid(&mut app);
    look_at(&mut app, [10.0, 10.0, 10.0], [10.0, 0.0, 0.0]);
    app.world_mut().despawn(grid);
    app.update();
    let grid = open_grid(&mut app);

    look_at(&mut app, [250_020.0, 10.0, 10.0], [250_020.0, 0.0, 0.0]);

    let camera = editor_camera(&mut app);
    let pivot = pivot(app.world(), camera);
    let found = spatial::position(app.world(), pivot).unwrap();
    assert_eq!(found.frame, Some(grid));
    assert!(found.position.distance(DVec3::new(250_020.0, 0.0, 0.0)) < 1e-3);
    let distance = orbit_distance(app.world(), camera);
    assert!((distance - 200f32.sqrt()).abs() < 1e-3, "{distance}");
}

#[test]
fn a_frozen_origin_is_let_go_before_the_camera_moves_to_another_world() {
    let mut app = app();
    let camera = editor_camera(&mut app);
    let switch = "camera.freeze_origin";
    assert_eq!(app.world().debug_switch(switch), Ok(None), "no grid yet");
    open_grid(&mut app);
    app.world_mut()
        .set_debug_switch(switch, DebugSwitchValue::Bool(true), "test")
        .unwrap();
    app.update();
    let anchor = app.world().get::<FrozenOrigin>(camera).unwrap().0;

    let root = app
        .world_mut()
        .spawn((BigSpace::default(), Grid::new(EDGE, 0.0)))
        .id();
    app.world_mut().trigger(WorldLoaded { root });
    app.update();

    assert!(!app.world().entity(camera).contains::<FrozenOrigin>());
    assert!(app.world().get_entity(anchor).is_err(), "the anchor stayed");
    let placed = spatial::position(app.world(), camera).unwrap();
    assert_eq!(placed.frame, Some(root));
}
