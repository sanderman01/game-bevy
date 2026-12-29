//! Where the editor camera goes when a stage opens in a flat world. `ename_editor_big_space` tests
//! the same on grids.

use std::path::Path;

use bevy::{
    asset::{AssetPlugin, uuid::Uuid},
    math::{DQuat, DVec3},
    world_serialization::WorldSerializationPlugin,
};
use ename_engine::{
    camera::MainCamera,
    spatial::SpatialPlugin,
    stage::{
        AssetRoot, DynamicWorldFormat, StageFormat, StagePlugin, open_stage, open_stage_additive,
    },
};

use super::*;

/// How many `StageOpened` events have fired.
#[derive(Resource, Default)]
struct Opened(usize);

fn app(dir: &Path) -> App {
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        bevy::input::InputPlugin,
        AssetPlugin {
            file_path: dir.to_string_lossy().into_owned(),
            ..default()
        },
        WorldSerializationPlugin,
        StagePlugin,
        TransformPlugin,
        SpatialPlugin,
        EditorCameraPlugin {
            settings: default(),
        },
    ))
    .init_resource::<Opened>()
    .add_observer(|_: On<StageOpened>, mut opened: ResMut<Opened>| opened.0 += 1)
    .register_type::<MainCamera>()
    .register_type::<Camera>()
    .insert_resource(AssetRoot(dir.to_owned()));
    app.update();
    app
}

/// Writes a stage with a Main Camera at `camera`, on a rig placed at `rig`.
fn write_stage(app: &App, dir: &Path, name: &str, rig: Transform, camera: Transform) {
    let mut source = World::new();
    let root = source.spawn(StageId(Uuid::new_v4())).id();
    let rig = source.spawn((rig, ChildOf(root))).id();
    source.spawn((MainCamera, Camera::default(), camera, ChildOf(rig)));
    // Saved as a stage save would, which leaves out what a camera recreates on load.
    source.insert_resource(app.world().resource::<AppTypeRegistry>().clone());
    let entities: Vec<Entity> = source.iter_entities().map(|entity| entity.id()).collect();
    let bytes = DynamicWorldFormat.serialize(&source, &entities).unwrap();
    std::fs::write(dir.join(name), bytes).unwrap();
}

fn open(app: &mut App, name: &str, open: fn(&mut World, &str) -> Entity) {
    let before = app.world().resource::<Opened>().0;
    open(app.world_mut(), name);
    let start = std::time::Instant::now();
    while app.world().resource::<Opened>().0 == before {
        assert!(start.elapsed().as_secs() < 10, "{name} was never announced");
        app.update();
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    app.update();
}

fn assert_camera_at(app: &App, position: DVec3, rotation: DQuat) {
    let camera = editor_camera(app.world()).unwrap();
    assert!(app.world().get::<ChildOf>(camera).is_none());
    assert_eq!(spatial::position(app.world(), camera).unwrap().frame, None);
    let (found, found_rotation) = spatial::pose(app.world(), camera).unwrap();
    assert!(
        found.distance(position) < 1e-3,
        "at {found}, not {position}"
    );
    assert!(
        found_rotation.dot(rotation).abs() > 1.0 - 1e-6,
        "turned {found_rotation:?}, not {rotation:?}"
    );
}

#[test]
fn the_camera_goes_to_the_main_camera_and_an_additive_open_leaves_it_there() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(dir.path());
    let at = Transform::from_xyz(3.0, 4.0, 5.0);
    write_stage(&app, dir.path(), "first.scn.ron", Transform::default(), at);
    let turned = Transform::from_xyz(100.0, 0.0, 0.0)
        .with_rotation(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2));
    let ahead = Transform::from_xyz(5.0, 0.0, 0.0);
    write_stage(&app, dir.path(), "second.scn.ron", turned, ahead);

    open(&mut app, "first.scn.ron", open_stage);
    assert_camera_at(&app, DVec3::new(3.0, 4.0, 5.0), DQuat::IDENTITY);

    open(&mut app, "second.scn.ron", open_stage_additive);
    assert_camera_at(&app, DVec3::new(3.0, 4.0, 5.0), DQuat::IDENTITY);

    // On a turned rig, so the parents count.
    open(&mut app, "second.scn.ron", open_stage);
    let turned = DQuat::from_rotation_y(std::f64::consts::FRAC_PI_2);
    assert_camera_at(&app, DVec3::new(100.0, 0.0, -5.0), turned);
}
