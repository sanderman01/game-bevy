//! Where the editor camera goes when a stage with a grid is opened: to the new stage's Main Camera, in its
//! root grid's frame, or the default start pose without one; nowhere on a hot reload or an
//! additive open. The same for a game's own content announced with `WorldLoaded`.

mod common;

use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use bevy::{
    asset::{AssetPlugin, uuid::Uuid},
    input::InputPlugin,
    log::tracing_subscriber::{
        Layer,
        layer::{Context, SubscriberExt as _},
        registry::Registry,
    },
    math::{DQuat, DVec3},
    prelude::*,
    reflect::GetPath,
    time::TimeUpdateStrategy,
    world_serialization::{DynamicWorld, DynamicWorldRoot, WorldSerializationPlugin},
};
use ename_big_space::{BigSpace, BigSpaceDefaultPlugins, BigSpacePlugin, CellCoord, Grid};
use ename_editor::EditorCameraPlugin;
use ename_editor_big_space::EditorBigSpacePlugin;
use ename_engine::{
    camera::MainCamera,
    spatial,
    stage::{
        AssetRoot, DynamicWorldFormat, StageFormat, StageId, StageOpened, StagePlugin, WorldLoaded,
        WorldUnloading, new_stage, open_stage, open_stage_additive, unload_world,
    },
};

use common::{component, editor_camera, orbit_distance, pivot};

const EDGE: f32 = 40.0;

/// A Main Camera's place: cell in the stage's root grid, local translation, yaw.
#[derive(Clone, Copy)]
struct Shot {
    cell: CellCoord,
    translation: Vec3,
    yaw: f32,
}

impl Shot {
    fn position(self) -> DVec3 {
        Grid::new(EDGE, 0.0)
            .grid_position_double(&self.cell, &Transform::from_translation(self.translation))
    }

    fn rotation(self) -> DQuat {
        DQuat::from_rotation_y(f64::from(self.yaw))
    }

    fn transform(self) -> Transform {
        Transform::from_translation(self.translation).with_rotation(Quat::from_rotation_y(self.yaw))
    }
}

/// A Main Camera, as a stage file holds one.
fn main_camera(transform: Transform) -> impl Bundle {
    (MainCamera, Camera::default(), transform)
}

/// Writes a stage file: a root, a grid with `EDGE` metre cells when `grid` is set, with whatever
/// `content` spawns under it.
fn write_stage(
    app: &App,
    dir: &Path,
    name: &str,
    grid: bool,
    content: impl FnOnce(&mut World, Entity),
) {
    let mut source = World::new();
    let root = source.spawn(StageId(Uuid::new_v4())).id();
    if grid {
        source
            .entity_mut(root)
            .insert((BigSpace::default(), Grid::new(EDGE, 0.0)));
    }
    content(&mut source, root);
    // Saved as a stage save would, which leaves out what a camera recreates on load.
    source.insert_resource(app.world().resource::<AppTypeRegistry>().clone());
    let entities: Vec<Entity> = source.iter_entities().map(|entity| entity.id()).collect();
    let bytes = DynamicWorldFormat.serialize(&source, &entities).unwrap();
    std::fs::write(dir.join(name), bytes).unwrap();
}

/// A stage file with a grid and, with `shot`, a Main Camera directly in it.
fn write_shot_stage(app: &App, dir: &Path, name: &str, shot: Option<Shot>) {
    write_stage(app, dir, name, true, |world, root| {
        if let Some(shot) = shot {
            world.spawn((main_camera(shot.transform()), shot.cell, ChildOf(root)));
        }
    });
}

fn app(dir: &Path) -> App {
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        InputPlugin,
        AssetPlugin {
            file_path: dir.to_string_lossy().into_owned(),
            ..default()
        },
        WorldSerializationPlugin,
        StagePlugin,
        BigSpaceDefaultPlugins,
        BigSpacePlugin,
        EditorCameraPlugin {
            settings: default(),
        },
        EditorBigSpacePlugin,
    ))
    .init_resource::<Opened>()
    .add_observer(count_opened)
    .register_type::<MainCamera>()
    .register_type::<Camera>()
    .insert_resource(AssetRoot(dir.to_owned()))
    .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(
        1.0 / 60.0,
    )));
    app.update();
    app
}

/// The root of the stage opened from `name`.
fn stage_root(app: &mut App, name: &str) -> Option<Entity> {
    let stem = name.trim_end_matches(".scn.ron");
    app.world_mut()
        .query_filtered::<(Entity, &Name), With<StageId>>()
        .iter(app.world())
        .find(|(_, found)| found.as_str() == stem)
        .map(|(entity, _)| entity)
}

/// How many `StageOpened` events have fired.
#[derive(Resource, Default)]
struct Opened(usize);

fn count_opened(_: On<StageOpened>, mut opened: ResMut<Opened>) {
    opened.0 += 1;
}

/// Opens `name` with `open`, updates until its `StageOpened` has fired (nested content included),
/// within ten seconds, then lets the camera settle.
fn open(app: &mut App, name: &str, open: fn(&mut World, &str) -> Entity) -> Entity {
    let before = app.world().resource::<Opened>().0;
    open(app.world_mut(), name);
    let start = std::time::Instant::now();
    while app.world().resource::<Opened>().0 == before {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{name} was never announced"
        );
        app.update();
        std::thread::sleep(Duration::from_millis(1));
    }
    for _ in 0..3 {
        app.update();
    }
    stage_root(app, name).expect("an announced stage has a root")
}

/// The camera's parent grid, if any, and pose: in that grid's frame, or absolute.
fn pose(app: &mut App) -> (Option<Entity>, DVec3, DQuat) {
    let camera = editor_camera(app);
    let world = app.world();
    match spatial::pose(world, camera) {
        Ok((position, rotation)) => (
            spatial::position(world, camera).unwrap().frame,
            position,
            rotation,
        ),
        Err(_) => {
            let transform = world.get::<Transform>(camera).unwrap();
            (
                None,
                transform.translation.as_dvec3(),
                transform.rotation.as_dquat(),
            )
        }
    }
}

fn assert_pose(
    app: &mut App,
    grid: Option<Entity>,
    position: DVec3,
    rotation: DQuat,
    context: &str,
) {
    let (found_grid, found_position, found_rotation) = pose(app);
    assert_eq!(found_grid, grid, "{context}: in the wrong grid");
    assert!(
        found_position.distance(position) < 1e-3,
        "{context}: at {found_position}, expected {position}"
    );
    assert!(
        found_rotation.dot(rotation).abs() > 1.0 - 1e-6,
        "{context}: rotation {found_rotation:?}, expected {rotation:?}"
    );
}

fn assert_default_pose(app: &mut App, grid: Option<Entity>, context: &str) {
    let default = Transform::from_xyz(0.0, 10.0, 60.0).looking_at(Vec3::ZERO, Vec3::Y);
    assert_pose(
        app,
        grid,
        default.translation.as_dvec3(),
        default.rotation.as_dquat(),
        context,
    );
}

/// The orbit pivot sits in the camera's grid, the default distance ahead of it.
fn assert_fresh_pivot(app: &mut App, context: &str) {
    let camera = editor_camera(app);
    let world = app.world();
    let distance = orbit_distance(world, camera);
    assert!(
        (distance - 10.0).abs() < 1e-3,
        "{context}: orbit distance {distance}"
    );
    assert_eq!(
        world
            .get::<ChildOf>(pivot(world, camera))
            .map(ChildOf::parent),
        world.get::<ChildOf>(camera).map(ChildOf::parent),
        "{context}: the pivot is not in the camera's grid"
    );
}

fn set_orbit_distance(world: &mut World, camera: Entity, to: f32) {
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let mut value = component(&registry, "OrbitFocus")
        .reflect_mut(world.entity_mut(camera))
        .unwrap();
    *value.path_mut::<f32>("distance").unwrap() = to;
}

/// Moves the camera far from wherever it is, in its grid, and spreads the orbit.
fn fly_away(app: &mut App) {
    let camera = editor_camera(app);
    let world = app.world_mut();
    *world.get_mut::<CellCoord>(camera).unwrap() = CellCoord::new(80, 12, 300);
    set_orbit_distance(world, camera, 80.0);
    app.update();
}

#[test]
fn opening_a_stage_moves_the_camera_to_its_main_camera_or_the_default_pose() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(dir.path());
    let first = Shot {
        cell: CellCoord::new(2, 0, -1),
        translation: Vec3::new(5.0, 3.0, 1.0),
        yaw: 0.7,
    };
    let second = Shot {
        cell: CellCoord::new(-3, 1, 4),
        translation: Vec3::new(-7.0, 2.0, 9.0),
        yaw: -1.2,
    };
    write_shot_stage(&app, dir.path(), "first.scn.ron", Some(first));
    write_shot_stage(&app, dir.path(), "second.scn.ron", Some(second));
    write_shot_stage(&app, dir.path(), "empty.scn.ron", None);

    // The startup open: the camera comes from its spawn pose, on no grid.
    let root = open(&mut app, "first.scn.ron", open_stage);
    assert_pose(
        &mut app,
        Some(root),
        first.position(),
        first.rotation(),
        "first",
    );
    assert_fresh_pivot(&mut app, "first");

    fly_away(&mut app);
    let root = open(&mut app, "second.scn.ron", open_stage);
    assert_pose(
        &mut app,
        Some(root),
        second.position(),
        second.rotation(),
        "second",
    );
    assert_fresh_pivot(&mut app, "second");

    fly_away(&mut app);
    let root = open(&mut app, "empty.scn.ron", open_stage);
    assert_default_pose(&mut app, Some(root), "empty");
    assert_fresh_pivot(&mut app, "empty");
}

#[test]
fn a_new_stage_puts_the_camera_at_the_default_pose_on_no_grid() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(dir.path());
    let shot = Shot {
        cell: CellCoord::new(4, 0, 4),
        translation: Vec3::new(1.0, 2.0, 3.0),
        yaw: 0.2,
    };
    write_shot_stage(&app, dir.path(), "first.scn.ron", Some(shot));
    open(&mut app, "first.scn.ron", open_stage);
    fly_away(&mut app);

    new_stage(app.world_mut());
    for _ in 0..3 {
        app.update();
    }

    assert_default_pose(&mut app, None, "new stage");
}

#[test]
fn a_main_camera_in_a_sub_grid_places_the_camera_and_pivot_in_the_root_grid() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(dir.path());
    write_stage(&app, dir.path(), "decks.scn.ron", true, |world, root| {
        let deck = world
            .spawn((
                Grid::new(10.0, 0.0),
                CellCoord::new(1, 0, 0),
                Transform::from_xyz(2.0, 0.0, 0.0),
                ChildOf(root),
            ))
            .id();
        world.spawn((
            main_camera(Transform::from_xyz(3.0, 1.0, 0.0)),
            CellCoord::new(1, 0, 0),
            ChildOf(deck),
        ));
    });

    let root = open(&mut app, "decks.scn.ron", open_stage);

    // Deck at 40 + 2 m, camera 10 + 3 m into it.
    assert_pose(
        &mut app,
        Some(root),
        DVec3::new(55.0, 1.0, 0.0),
        DQuat::IDENTITY,
        "in a sub-grid",
    );
    assert_fresh_pivot(&mut app, "in a sub-grid");
}

#[test]
fn a_main_camera_under_an_ordinary_parent_in_a_gridless_stage_is_followed() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(dir.path());
    write_stage(&app, dir.path(), "plain.scn.ron", false, |world, root| {
        let rig = world
            .spawn((
                Transform::from_xyz(100.0, 0.0, 0.0)
                    .with_rotation(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2)),
                ChildOf(root),
            ))
            .id();
        world.spawn((
            main_camera(Transform::from_xyz(5.0, 0.0, 0.0)),
            ChildOf(rig),
        ));
    });

    open(&mut app, "plain.scn.ron", open_stage);

    assert_pose(
        &mut app,
        None,
        DVec3::new(100.0, 0.0, -5.0),
        DQuat::from_rotation_y(std::f64::consts::FRAC_PI_2),
        "under an ordinary parent",
    );
}

#[test]
fn a_main_camera_in_nested_content_is_waited_for() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(dir.path());
    let shot = Shot {
        cell: CellCoord::default(),
        translation: Vec3::new(6.0, 4.0, -2.0),
        yaw: 0.9,
    };
    write_stage(&app, dir.path(), "inner.scn.ron", false, |world, root| {
        world.entity_mut(root).insert(main_camera(shot.transform()));
    });
    let inner = app
        .world()
        .resource::<AssetServer>()
        .load::<DynamicWorld>("inner.scn.ron");
    write_stage(&app, dir.path(), "outer.scn.ron", true, |world, root| {
        world.spawn((DynamicWorldRoot(inner), ChildOf(root)));
    });

    let root = open(&mut app, "outer.scn.ron", open_stage);

    assert_pose(
        &mut app,
        Some(root),
        shot.position(),
        shot.rotation(),
        "nested",
    );
}

#[test]
fn a_hot_reload_or_an_additive_open_keeps_the_camera_where_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(dir.path());
    let shot = Shot {
        cell: CellCoord::new(1, 0, 1),
        translation: Vec3::new(2.0, 2.0, 2.0),
        yaw: 0.3,
    };
    write_shot_stage(&app, dir.path(), "first.scn.ron", Some(shot));
    write_shot_stage(&app, dir.path(), "other.scn.ron", Some(shot));
    open(&mut app, "first.scn.ron", open_stage);
    fly_away(&mut app);
    let (_, kept_position, kept_rotation) = pose(&mut app);

    // A file watcher's reload: the asset changes and Bevy respawns the stage.
    let container = app
        .world_mut()
        .query_filtered::<Entity, With<DynamicWorldRoot>>()
        .single(app.world())
        .unwrap();
    let handle = app
        .world()
        .get::<DynamicWorldRoot>(container)
        .unwrap()
        .0
        .clone();
    for _ in 0..4 {
        app.update();
    }
    let before = stage_root(&mut app, "first.scn.ron");
    app.world_mut()
        .resource_mut::<Assets<DynamicWorld>>()
        .get_mut(&handle)
        .unwrap()
        .into_inner();
    for _ in 0..10 {
        app.update();
    }
    let root = stage_root(&mut app, "first.scn.ron").unwrap();
    assert_ne!(Some(root), before, "the stage was not respawned");
    assert_pose(
        &mut app,
        Some(root),
        kept_position,
        kept_rotation,
        "hot reload",
    );

    open(&mut app, "other.scn.ron", open_stage_additive);
    let (_, position, rotation) = pose(&mut app);
    assert!(
        position.distance(kept_position) < 1e-3 && rotation.dot(kept_rotation).abs() > 1.0 - 1e-6,
        "an additive open moved the camera to {position}"
    );
}

/// A world a game spawns itself, outside any stage.
#[derive(Component)]
struct GameContent;

fn unload_game_content(
    _: On<WorldUnloading>,
    content: Query<Entity, With<GameContent>>,
    mut commands: Commands,
) {
    for entity in &content {
        commands.entity(entity).despawn();
    }
}

/// Replaces the world with a game's own grid root and, with `shot`, a Main Camera in it, as game
/// code would, and announces it. Returns the root.
fn load_game_world(app: &mut App, shot: Option<Shot>) -> Entity {
    let world = app.world_mut();
    unload_world(world);
    let root = world
        .spawn((GameContent, BigSpace::default(), Grid::new(EDGE, 0.0)))
        .id();
    if let Some(shot) = shot {
        world.spawn((main_camera(shot.transform()), shot.cell, ChildOf(root)));
    }
    announce_game_world(app, root);
    root
}

/// Counts warnings logged by the editor's camera modules.
struct CameraWarnings(Arc<AtomicUsize>);

impl<S: bevy::log::tracing::Subscriber> Layer<S> for CameraWarnings {
    fn on_event(&self, event: &bevy::log::tracing::Event<'_>, _: Context<'_, S>) {
        let metadata = event.metadata();
        if *metadata.level() == bevy::log::Level::WARN
            && ["ename_editor::camera", "ename_editor_big_space::camera"]
                .contains(&metadata.target())
        {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Triggers `WorldLoaded` for `root` and lets the camera settle. Returns how many warnings the
/// camera placement logged.
fn announce_game_world(app: &mut App, root: Entity) -> usize {
    let warnings = Arc::new(AtomicUsize::new(0));
    let subscriber = Registry::default().with(CameraWarnings(warnings.clone()));
    // The placement is a queued command, which this flush applies on this thread.
    bevy::log::tracing::subscriber::with_default(subscriber, || {
        let world = app.world_mut();
        world.trigger(WorldLoaded { root });
        world.flush();
    });
    for _ in 0..3 {
        app.update();
    }
    warnings.load(Ordering::Relaxed)
}

fn big_space_count(app: &mut App) -> usize {
    app.world_mut()
        .query_filtered::<(), With<BigSpace>>()
        .iter(app.world())
        .count()
}

#[test]
fn a_game_world_moves_the_camera_and_a_stage_open_replaces_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(dir.path());
    app.add_observer(unload_game_content);
    let stage_shot = Shot {
        cell: CellCoord::new(2, 0, -1),
        translation: Vec3::new(5.0, 3.0, 1.0),
        yaw: 0.7,
    };
    let game_shot = Shot {
        cell: CellCoord::new(-3, 1, 4),
        translation: Vec3::new(-7.0, 2.0, 9.0),
        yaw: -1.2,
    };
    write_shot_stage(&app, dir.path(), "first.scn.ron", Some(stage_shot));
    open(&mut app, "first.scn.ron", open_stage);
    fly_away(&mut app);

    let root = load_game_world(&mut app, Some(game_shot));
    assert_eq!(big_space_count(&mut app), 1, "the stage was not unloaded");
    assert_pose(
        &mut app,
        Some(root),
        game_shot.position(),
        game_shot.rotation(),
        "game world",
    );
    assert_fresh_pivot(&mut app, "game world");

    fly_away(&mut app);
    let root = load_game_world(&mut app, None);
    assert_eq!(
        big_space_count(&mut app),
        1,
        "the previous game world survived"
    );
    assert_default_pose(&mut app, Some(root), "game world without a camera");

    let root = open(&mut app, "first.scn.ron", open_stage);
    assert_eq!(
        big_space_count(&mut app),
        1,
        "the game world survived the open"
    );
    assert_pose(
        &mut app,
        Some(root),
        stage_shot.position(),
        stage_shot.rotation(),
        "stage after game world",
    );
}

#[test]
fn a_main_camera_outside_the_announced_root_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(dir.path());
    let shot = Shot {
        cell: CellCoord::new(1, 0, 1),
        translation: Vec3::new(2.0, 2.0, 2.0),
        yaw: 0.3,
    };
    write_shot_stage(&app, dir.path(), "other.scn.ron", Some(shot));
    let root = load_game_world(&mut app, None);
    open(&mut app, "other.scn.ron", open_stage_additive);
    fly_away(&mut app);

    let warnings = announce_game_world(&mut app, root);

    assert_default_pose(&mut app, Some(root), "camera in an additive stage");
    assert_eq!(warnings, 0);
}

#[test]
fn with_two_main_cameras_under_the_root_the_lowest_id_wins_with_a_warning() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(dir.path());
    let shots = [
        Shot {
            cell: CellCoord::new(2, 0, -1),
            translation: Vec3::new(5.0, 3.0, 1.0),
            yaw: 0.7,
        },
        Shot {
            cell: CellCoord::new(-3, 1, 4),
            translation: Vec3::new(-7.0, 2.0, 9.0),
            yaw: -1.2,
        },
    ];
    let world = app.world_mut();
    unload_world(world);
    let root = world
        .spawn((BigSpace::default(), Grid::new(EDGE, 0.0)))
        .id();
    let cameras = shots.map(|shot| {
        world
            .spawn((main_camera(shot.transform()), shot.cell, ChildOf(root)))
            .id()
    });
    let lowest = if cameras[0] < cameras[1] { 0 } else { 1 };

    let warnings = announce_game_world(&mut app, root);

    let shot = shots[lowest];
    assert_pose(
        &mut app,
        Some(root),
        shot.position(),
        shot.rotation(),
        "two Main Cameras",
    );
    assert_eq!(warnings, 1);
}
