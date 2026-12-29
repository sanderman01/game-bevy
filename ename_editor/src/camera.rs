//! The editor's own scene camera: an always-present `EditorCamera` with Unreal-style flight
//! controls. Unlike the game's own cameras (engine-driven, bound by whatever layer loads them),
//! this one is entirely the editor's: it owns both the input bindings and how they're applied.

use bevy::{
    camera::primitives::Aabb,
    input::mouse::{MouseMotion, MouseScrollUnit, MouseWheel},
    math::DVec3,
    prelude::*,
    transform::TransformSystems,
};
use ename_engine::big_space::grid;
use ename_engine::big_space::{
    BigSpace, BigSpaceCameraController, BigSpaceCameraInput, CellCoord, FloatingOriginCandidate,
    FrozenOrigin, Grid, GridCameraSystems, GridFollowCamera, Grids, root_frame_pose,
    set_origin_frozen,
};
use ename_engine::camera::MainCameraFilter;
use ename_engine::debug_overlay::DebugOverlayHost;
use ename_engine::debug_switch::{DebugSwitchAppExt, DebugSwitchSpec};
use ename_engine::spatial::SpatialSystems;
use ename_engine::stage::{StageId, StageMember, StageOpened, WorldLoaded};

use crate::panels::{ActiveViewport, UiState};

/// Tags the editor's own scene-view camera. Distinct from `ename_engine::camera::MainCamera`,
/// which tags whatever camera a loaded stage defines for the Game View -- that one may not exist
/// at all; this one always does.
#[derive(Component, Debug, Default, Clone, Copy)]
pub(crate) struct EditorCamera;

/// Free-flight-only velocity state, carried between frames while `EditorCamera` has no
/// `CellCoord` (no Grid to fly relative to, so big_space's own `camera_controller` won't touch
/// it). `BigSpaceCameraController`'s own velocity fields are private to big_space; this is
/// `EditorCamera`'s equivalent, used only by [`apply_free_flight`]. Speed/smoothness/bounds
/// configuration is deliberately *not* duplicated here -- both flight paths read that from the
/// `BigSpaceCameraController` that [`GridFollowCamera`] keeps present on the same entity at all
/// times.
#[derive(Component, Reflect, Debug, Default, Clone, Copy)]
#[reflect(Component, Default)]
pub(crate) struct FreeFlightState {
    vel_translation: Vec3,
    vel_rotation: Quat,
}

/// Marker for the small standalone entity [`OrbitFocus`] points at: the actual anchor orbiting
/// pivots around and F-focus dollies to. A real entity, not a raw point, so
/// [`apply_focus_on_f_key`] can re-parent it as a *sibling of the focused target* -- same `Grid`,
/// same `CellCoord` -- and every later frame reads its position back out through *that* grid (see
/// [`grid_local_position`]), rather than through whichever `Grid` the editor camera itself happens
/// to be attached to. The latter is what a raw `DVec3` computed once and reinterpreted later
/// against the camera's current attachment amounts to, and it breaks whenever the two disagree:
/// the camera hasn't auto-attached to a grid yet, or (in a scene with more than one root `Grid`)
/// attaches to a different one than the target sits in.
#[derive(Component, Reflect, Debug, Default, Clone, Copy)]
#[reflect(Component, Default)]
pub(crate) struct EditorCameraFocus;

/// The camera's current orbit pivot: which [`EditorCameraFocus`] entity orbiting rotates around,
/// and how far the camera sits from it. Re-pointed at a fresh position by F-focus; `distance` is
/// also read (and adjusted) while orbiting. Set at spawn to a focus entity placed some distance
/// ahead of the camera, so orbiting works even before anything has ever been focused.
#[derive(Component, Reflect, Debug, Clone, Copy)]
#[reflect(Component)]
pub(crate) struct OrbitFocus {
    entity: Entity,
    distance: f32,
}

/// Frame-local flight input, in the same aircraft axes as `BigSpaceCameraInput`. Captured by
/// [`write_editor_camera_intent`], consumed by whichever of [`apply_grid_flight`] /
/// [`apply_free_flight`] matches `EditorCamera`'s current attachment state, and cleared by
/// whichever one runs.
#[derive(Resource, Debug, Default, Clone)]
struct EditorCameraIntent {
    forward: f64,
    up: f64,
    right: f64,
    pitch: f64,
    yaw: f64,
    boost: bool,
}

impl EditorCameraIntent {
    fn clear(&mut self) {
        *self = Self::default();
    }
}

const EDITOR_CAMERA_INIT_POS: Vec3 = vec3(0.0, 10.0, 60.0);

/// Outranks the candidate a stage nominates (priority `0` by convention), so while the Scene View
/// is shown, the world recenters around this camera rather than around whatever the stage picked.
///
/// These constants live here, not in the engine, because the editor owns the mode that decides
/// them: while the Game View is shown, [`follow_shown_view`] drops the editor camera to
/// [`HIDDEN_EDITOR_CAMERA_ORIGIN_PRIORITY`], below the stage's candidate, so the origin -- and
/// everything that details the world around it, such as terrain LOD -- follows the camera being
/// looked through. The engine still knows only "highest priority wins". See
/// `docs/design/floating-origin.md`.
const EDITOR_CAMERA_ORIGIN_PRIORITY: i32 = 100;
const HIDDEN_EDITOR_CAMERA_ORIGIN_PRIORITY: i32 = -100;

/// How the editor camera is set up. Seeded by `EditorPlugins::with_camera_far`; reflected, so
/// the Resources tab can change it while the editor runs.
#[derive(Resource, Reflect, Debug, Clone, Copy)]
#[reflect(Resource)]
pub struct EditorCameraSettings {
    /// Frustum-culling distance in meters. Bevy's perspective projection is infinite reverse-Z, so
    /// `far` only culls; it does not cost depth precision.
    pub far: f32,
}

impl Default for EditorCameraSettings {
    fn default() -> Self {
        Self {
            far: PerspectiveProjection::default().far,
        }
    }
}

/// The button that puts the fly camera in control. The only place this binding is written down;
/// [`fly_camera_active`], [`write_editor_camera_intent`], and [`adjust_fly_speed`] all read it
/// from here.
const FLY_CAMERA_BUTTON: MouseButton = MouseButton::Right;

/// Factor applied per plain scroll tick to whichever quantity the wheel is currently adjusting --
/// `BigSpaceCameraController::speed` while flying, `OrbitFocus::distance` while orbiting.
///
/// Proportional rather than an additive step, because neither quantity has a fixed scale: fly speed
/// spans several orders of magnitude between inspecting a prop and crossing a system, and orbit
/// distance is whatever the last F-focus computed from the target's bounds. An additive step sized
/// for one end of that range saturates instantly at the other -- a step of `5.0` took `speed` from
/// its default `1.0` to the clamp floor in a single tick down, freezing the camera outright, and
/// put a `2.0` orbit distance on [`MIN_ORBIT_DISTANCE`] just as fast. A factor cannot: every tick
/// is the same proportional nudge wherever it starts from, and no number of them reaches either
/// bound.
const SCROLL_FINE_FACTOR: f64 = 1.1;
/// Coarser [`SCROLL_FINE_FACTOR`] used instead while Shift is held, for crossing that range quickly.
const SCROLL_COARSE_FACTOR: f64 = 1.5;
/// Pixels one notch of a `MouseScrollUnit::Pixel` wheel is worth. Touchpads and smooth-scroll mice
/// report scroll in pixels rather than lines, tens of units per notch; counting those raw would
/// apply tens of ticks where a line-scrolling mouse applies one.
const SCROLL_PIXELS_PER_TICK: f64 = 50.0;

/// Bounds on `BigSpaceCameraController::speed`, the knob [`adjust_fly_speed`] turns.
///
/// Deliberately *not* `BigSpaceCameraController::speed_bounds`, which big_space applies to the
/// metres-per-second it finally derives, after its own `speed * (speed + boost)`. Clamping the knob
/// to those is a unit confusion, and with big_space's `1e-17` default floor it is what let a single
/// scroll tick down pin `speed` to `1e-17` -- a camera that no longer moves at all.
const FLY_SPEED_BOUNDS: [f64; 2] = [0.1, 300.0];

/// `BigSpaceCameraController::speed` the editor camera starts at.
///
/// Not metres per second: both flight paths compute `speed * (speed + boost)`, so this is nearer
/// its square root -- `4.0` is about 16 m/s unboosted.
const INITIAL_FLY_SPEED: f64 = 4.0;

/// `EditorCamera`'s spawn-time `OrbitFocus` sits this far in front of it, so orbiting has
/// something to pivot around before anything has ever been F-focused.
const DEFAULT_FOCUS_DISTANCE: f32 = 10.0;
/// Fallback radius used to size an F-focus dolly when the target has no `Aabb`.
const DEFAULT_FOCUS_RADIUS: f32 = 2.0;
/// Fallback FOV (radians) used to size an F-focus dolly when `EditorCamera` has no `Projection`,
/// or a non-perspective one. Matches `PerspectiveProjection::default()`'s own 45 degrees.
const DEFAULT_FOCUS_FOV: f32 = core::f32::consts::FRAC_PI_4;
/// Headroom multiplier applied to an F-focus target's radius, so the dolly doesn't frame it
/// edge-to-edge.
const FOCUS_PADDING: f32 = 0.8;
/// Floor on F-focus distance, so a tiny/zero-size target doesn't put the camera on top of it.
const MIN_FOCUS_DISTANCE: f32 = 0.5;

/// Orbit's own per-pixel mouse sensitivity, in degrees. Unlike the fly paths' `-0.1` (a
/// velocity-like accumulator that only becomes an angle once multiplied by `dt * speed_{pitch,
/// yaw}` downstream, so its bare magnitude carries no unit on its own), orbit's `(yaw, pitch)` is
/// an absolute angle updated directly frame to frame with no further scaling -- so the conversion
/// to radians has to happen where this is used, and the sign is independently derived there (see
/// [`apply_orbit`]) rather than copied from the fly paths' constant.
const ORBIT_MOUSE_SENSITIVITY_DEG_PER_PIXEL: f32 = 0.1;
/// Shared pitch clamp, within this many radians of level: in [`apply_orbit`], so orbit can't flip
/// over the top or bottom; in [`correct_camera_roll`], so it never rebuilds a `look_to` direction
/// parallel to world-up (degenerate). Clamping the pitch *scalar* -- not a cartesian component of
/// the forward vector, which `Dir3::new`'s renormalization would silently undo -- is what makes
/// this an actual bound on the resulting angle.
const MAX_CAMERA_PITCH: f32 = 89.0 * core::f32::consts::PI / 180.0;
/// Floor on `OrbitFocus::distance`, so scrolling in can't pull the camera through the pivot.
const MIN_ORBIT_DISTANCE: f32 = 0.1;

/// Spawns `EditorCamera` and drives it from Unreal-style bindings.
pub(crate) struct EditorCameraPlugin {
    pub settings: EditorCameraSettings,
}

impl Plugin for EditorCameraPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<EditorCameraIntent>()
            .register_type::<EditorCameraSettings>()
            .register_type::<FreeFlightState>()
            .register_type::<EditorCameraFocus>()
            .register_type::<OrbitFocus>()
            .insert_resource(self.settings)
            .add_systems(
                Update,
                (
                    apply_camera_settings.run_if(resource_changed::<EditorCameraSettings>),
                    follow_shown_view,
                    replace_lost_orbit_focus,
                ),
            )
            .add_systems(
                Startup,
                (spawn_editor_camera, disable_default_camera_inputs),
            )
            .add_systems(
                PostUpdate,
                (
                    write_editor_camera_intent,
                    adjust_fly_speed,
                    apply_orbit,
                    apply_grid_flight.in_set(GridCameraSystems::Apply),
                    apply_free_flight,
                    correct_camera_roll,
                )
                    .chain()
                    .after(SpatialSystems::Attach)
                    .before(TransformSystems::Propagate),
            )
            .add_systems(
                PostUpdate,
                // No `.before(TransformSystems::Propagate)` here: `ApplySelection` is already
                // transitively ordered relative to propagation (it follows `Select`, which
                // follows `TransformGizmoSystems`, itself ordered after propagation by the real
                // `TransformGizmoPlugin`), so adding that constraint here is unsolvable -- a
                // system cannot be both in a set and ordered before/after that same set. F-focus
                // is a discrete keypress action, not a continuous per-frame integrator; a
                // one-frame propagation lag before its snap is visually complete is the same
                // trade-off `SpatialSystems::Settled` and grid attachment already accept
                // elsewhere in this codebase.
                apply_focus_on_f_key.in_set(crate::EditorSystems::ApplySelection),
            )
            .add_observer(place_camera_in_opened_stage)
            .add_observer(place_camera_in_loaded_world)
            .add_bool_debug_switch(
                DebugSwitchSpec::new(
                    "camera",
                    "camera.freeze_origin",
                    "Keep the floating origin where it is while the editor camera flies; needs a \
                     grid.",
                ),
                origin_frozen,
                set_editor_origin_frozen,
            );
    }
}

/// `None` with no editor camera, or one not on a grid: there is nothing to freeze.
fn origin_frozen(world: &World) -> Option<bool> {
    let camera = editor_camera(world)?;
    world.get::<CellCoord>(camera)?;
    Some(world.get::<FrozenOrigin>(camera).is_some())
}

fn set_editor_origin_frozen(world: &mut World, frozen: bool) {
    if let Some(camera) = editor_camera(world) {
        set_origin_frozen(world, camera, frozen);
    }
}

fn editor_camera(world: &World) -> Option<Entity> {
    world
        .try_query_filtered::<Entity, With<EditorCamera>>()?
        .single(world)
        .ok()
}

/// True while the fly camera is claiming the keyboard. The camera and the gizmo shortcuts both
/// want W and E; the camera wins while this is held, and this is the single place that rule is
/// written down.
pub(crate) fn fly_camera_active(mouse: Res<ButtonInput<MouseButton>>) -> bool {
    mouse.pressed(FLY_CAMERA_BUTTON)
}

/// True while orbit is claiming the fly button: RMB *and* [`alt_held`]. Orbit and plain fly are
/// mutually exclusive -- see [`write_editor_camera_intent`]'s guard and [`apply_orbit`].
fn orbit_active(mouse: &ButtonInput<MouseButton>, keyboard: &ButtonInput<KeyCode>) -> bool {
    mouse.pressed(FLY_CAMERA_BUTTON) && alt_held(keyboard)
}

/// Shift, from either key. Bevy reports the two as distinct `KeyCode`s, so a binding that names
/// only one silently does nothing on the other -- which is what the flight boost used to do.
/// Every modifier in this module goes through this or [`alt_held`] so no site can drift again.
fn shift_held(keyboard: &ButtonInput<KeyCode>) -> bool {
    keyboard.pressed(KeyCode::ShiftLeft) || keyboard.pressed(KeyCode::ShiftRight)
}

/// Alt, from either key. See [`shift_held`].
fn alt_held(keyboard: &ButtonInput<KeyCode>) -> bool {
    keyboard.pressed(KeyCode::AltLeft) || keyboard.pressed(KeyCode::AltRight)
}

/// Where the editor camera starts when nothing says otherwise: at startup, and in an opened stage
/// with no Main Camera.
fn default_camera_transform() -> Transform {
    Transform::from_translation(EDITOR_CAMERA_INIT_POS).looking_at(Vec3::ZERO, Vec3::Y)
}

/// Moves the editor camera into a stage that replaced every other: to the stage's Main Camera, or
/// to [`default_camera_transform`] in the stage's root grid if it has none. Stages do not share a
/// frame, so the pose the camera had in the previous stage means nothing in this one. An additive
/// open keeps the camera where it is, as a hot reload does (which is no open at all).
fn place_camera_in_opened_stage(opened: On<StageOpened>, mut commands: Commands) {
    if !opened.replaced_others {
        return;
    }
    let (root, id) = (opened.root, opened.id);
    commands.queue(move |world: &mut World| {
        let main = stage_main_camera(world, id);
        place_camera_at_start(world, root, main);
    });
}

/// Moves the editor camera into non-stage content a game put in place, as a stage that replaced
/// every other: to the Main Camera under the content's root, or the default pose.
fn place_camera_in_loaded_world(loaded: On<WorldLoaded>, mut commands: Commands) {
    let root = loaded.root;
    commands.queue(move |world: &mut World| {
        if world.get::<BigSpace>(root).is_none() || world.get::<ChildOf>(root).is_some() {
            warn!(
                "WorldLoaded's root {root} is not a top-level BigSpace; the editor camera may \
                 land in the wrong frame"
            );
        }
        let main = main_camera_under(world, root);
        place_camera_at_start(world, root, main);
    });
}

/// Puts the editor camera at `main`'s pose, or at [`default_camera_transform`] in `root`'s grid.
fn place_camera_at_start(world: &mut World, root: Entity, main: Option<Entity>) {
    let Some(camera) = editor_camera(world) else {
        return;
    };
    // An anchor on a grid the camera leaves would keep that grid's origin.
    set_origin_frozen(world, camera, false);

    let (grid_entity, position, rotation) = match main {
        // In the root grid's frame, as `sync_grid_attachment` would place it; the pivot then
        // lands in the same grid. Absolute when the Main Camera is under no grid.
        Some(main) => root_frame_pose(world, main),
        None => {
            let transform = default_camera_transform();
            let grid_entity = world.get::<Grid>(root).is_some().then_some(root);
            (
                grid_entity,
                transform.translation.as_dvec3(),
                transform.rotation.as_dquat(),
            )
        }
    };
    match grid_entity {
        // The floating-origin election picks the camera up from there as any attached candidate.
        Some(grid_entity) => {
            world.entity_mut(camera).insert(ChildOf(grid_entity));
            if let Err(err) = grid::set_absolute_pose(world, camera, position, rotation) {
                warn!("could not place the editor camera in the opened stage: {err}");
            }
        }
        None => {
            world
                .entity_mut(camera)
                .remove::<(CellCoord, ChildOf)>()
                .insert(
                    Transform::from_translation(position.as_vec3())
                        .with_rotation(rotation.as_quat()),
                );
        }
    }
    // The previous stage's orbit distance means nothing here.
    if let Some(mut orbit) = world.get_mut::<OrbitFocus>(camera) {
        orbit.distance = DEFAULT_FOCUS_DISTANCE;
    }
    reset_editor_camera_motion(world, camera, None);
}

/// The opened stage's Main Camera, by the rule the Game View uses (`MainCameraFilter`). With
/// several, the one with the lowest entity id (a stable choice, not necessarily the first spawned),
/// and a warning.
fn stage_main_camera(world: &mut World, id: StageId) -> Option<Entity> {
    let cameras = world
        .query_filtered::<(Entity, &StageMember), MainCameraFilter>()
        .iter(world)
        .filter(|(_, member)| member.0 == id)
        .map(|(entity, _)| entity)
        .collect();
    lowest_main_camera(cameras)
}

/// The Main Camera at or below `root` in the hierarchy, chosen as [`stage_main_camera`] does.
fn main_camera_under(world: &mut World, root: Entity) -> Option<Entity> {
    let cameras: Vec<Entity> = world
        .query_filtered::<Entity, MainCameraFilter>()
        .iter(world)
        .collect();
    let under_root = |mut entity: Entity| loop {
        if entity == root {
            return true;
        }
        match world.get::<ChildOf>(entity) {
            Some(child_of) => entity = child_of.parent(),
            None => return false,
        }
    };
    lowest_main_camera(
        cameras
            .into_iter()
            .filter(|&camera| under_root(camera))
            .collect(),
    )
}

fn lowest_main_camera(mut cameras: Vec<Entity>) -> Option<Entity> {
    cameras.sort();
    if cameras.len() > 1 {
        warn!(
            "the opened content has {} Main Cameras; the editor camera starts at the one with \
             the lowest entity id",
            cameras.len()
        );
    }
    cameras.first().copied()
}

fn spawn_editor_camera(mut commands: Commands, settings: Res<EditorCameraSettings>) {
    let spawn_transform = default_camera_transform();
    let focus_position =
        spawn_transform.translation + spawn_transform.forward() * DEFAULT_FOCUS_DISTANCE;
    // Not grid-attached at spawn (no target has ever been focused yet): a plain root entity,
    // matching `EditorCamera`'s own state before it first attaches.
    let focus = commands
        .spawn((
            EditorCameraFocus,
            Transform::from_translation(focus_position),
            Name::new("Editor Camera Focus"),
        ))
        .id();
    commands.spawn((
        EditorCamera,
        GridFollowCamera,
        editor_camera_controller(),
        FloatingOriginCandidate(EDITOR_CAMERA_ORIGIN_PRIORITY),
        FreeFlightState::default(),
        OrbitFocus {
            entity: focus,
            distance: DEFAULT_FOCUS_DISTANCE,
        },
        Camera3d::default(),
        // An editor view, not the game's look; the Game View camera keeps what its stage sets.
        Msaa::Off,
        Projection::Perspective(PerspectiveProjection {
            far: settings.far,
            ..default()
        }),
        spawn_transform,
        DebugOverlayHost,
        Name::new("Editor Camera"),
    ));
}

fn apply_camera_settings(
    settings: Res<EditorCameraSettings>,
    mut cameras: Query<&mut Projection, With<EditorCamera>>,
) {
    for mut projection in &mut cameras {
        if let Projection::Perspective(perspective) = projection.as_mut()
            && perspective.far != settings.far
        {
            perspective.far = settings.far;
        }
    }
}

/// The editor camera's own controller settings, supplied at spawn in place of the default
/// `GridFollowCamera` would otherwise `#[require]` in.
///
/// `slow_near_objects` is off. big_space leaves it on, which makes its `camera_controller` compute
/// `nearest_object_distance * controller.speed` rather than using `controller.speed` as the speed --
/// so on the grid-attached path (the one the editor is on whenever a stage is loaded) flight speed
/// swings with whatever geometry happens to be near the camera, with nobody having touched the
/// wheel, and the speed the wheel sets is only a multiplier on it. Off, `controller.speed` means one
/// thing on both paths, which is also what makes [`apply_free_flight`]'s claim to reproduce
/// `camera_controller`'s `nearest_object: None` branch true in practice rather than only in tests.
fn editor_camera_controller() -> BigSpaceCameraController {
    BigSpaceCameraController::default()
        .with_speed(INITIAL_FLY_SPEED)
        .with_slowing(false)
}

/// The scroll ticks accumulated in `wheel`, with pixel-unit wheels folded onto the same scale as
/// line-unit ones (see [`SCROLL_PIXELS_PER_TICK`]).
fn scroll_ticks(wheel: &mut MessageReader<MouseWheel>) -> f64 {
    wheel
        .read()
        .map(|event| match event.unit {
            MouseScrollUnit::Line => f64::from(event.y),
            MouseScrollUnit::Pixel => f64::from(event.y) / SCROLL_PIXELS_PER_TICK,
        })
        .sum()
}

/// The proportional factor `ticks` of scrolling should multiply the adjusted quantity by: a fine
/// nudge per tick, or a coarse one while either Shift is held. Both Shift keys count, matching
/// [`orbit_active`]'s treatment of Alt.
fn scroll_factor(keyboard: &ButtonInput<KeyCode>, ticks: f64) -> f64 {
    let base = if shift_held(keyboard) {
        SCROLL_COARSE_FACTOR
    } else {
        SCROLL_FINE_FACTOR
    };
    base.powf(ticks)
}

/// big_space's own WASD/Space/Ctrl/Q-E-roll bindings (`default_camera_inputs`) are never wanted
/// here -- this crate supplies its own Unreal-style ones instead. `BigSpaceCameraInput::reset`
/// preserves `defaults_disabled` across every reset, so setting this once at startup is enough;
/// it must not be left to [`apply_grid_flight`] alone, which only touches the resource while a
/// grid is attached and would otherwise leave big_space's defaults live the rest of the time.
fn disable_default_camera_inputs(mut input: ResMut<BigSpaceCameraInput>) {
    input.defaults_disabled = true;
}

/// WASD move, Q/E down/up, mouse look -- Unreal's viewport camera bindings. No roll.
fn write_editor_camera_intent(
    keyboard: Res<ButtonInput<KeyCode>>,
    mouse_button: Res<ButtonInput<MouseButton>>,
    mut mouse_move: MessageReader<MouseMotion>,
    mut intent: ResMut<EditorCameraIntent>,
) {
    if !mouse_button.pressed(FLY_CAMERA_BUTTON) || orbit_active(&mouse_button, &keyboard) {
        // Drop the motion accumulated while not flying (or while orbiting has claimed the mouse
        // instead -- see `apply_orbit`), or the first frame of the next drag gets all of it at
        // once.
        mouse_move.clear();
        return;
    }

    keyboard
        .pressed(KeyCode::KeyW)
        .then(|| intent.forward -= 1.0);
    keyboard
        .pressed(KeyCode::KeyS)
        .then(|| intent.forward += 1.0);
    keyboard.pressed(KeyCode::KeyA).then(|| intent.right -= 1.0);
    keyboard.pressed(KeyCode::KeyD).then(|| intent.right += 1.0);
    keyboard.pressed(KeyCode::KeyE).then(|| intent.up += 1.0);
    keyboard.pressed(KeyCode::KeyQ).then(|| intent.up -= 1.0);
    shift_held(&keyboard).then(|| intent.boost = true);

    if let Some(total) = mouse_move.read().map(|e| e.delta).reduce(|sum, i| sum + i) {
        intent.pitch += total.y as f64 * -0.1;
        intent.yaw += total.x as f64 * -0.1;
    }
}

/// Scroll wheel while flying scales `BigSpaceCameraController::speed`: a fine factor per plain
/// tick, a coarse one per Shift+tick (see [`SCROLL_FINE_FACTOR`]). Stands down while orbiting --
/// scrolling then adjusts `OrbitFocus::distance` instead (see [`apply_orbit`]), and must not also
/// drift the persistent fly speed.
fn adjust_fly_speed(
    mouse_button: Res<ButtonInput<MouseButton>>,
    keyboard: Res<ButtonInput<KeyCode>>,
    mut wheel: MessageReader<MouseWheel>,
    mut cams: Query<&mut BigSpaceCameraController, With<EditorCamera>>,
) {
    if !mouse_button.pressed(FLY_CAMERA_BUTTON) || orbit_active(&mouse_button, &keyboard) {
        wheel.clear();
        return;
    }
    let ticks = scroll_ticks(&mut wheel);
    if ticks == 0.0 {
        return;
    }
    let Ok(mut controller) = cams.single_mut() else {
        return;
    };
    let [min, max] = FLY_SPEED_BOUNDS;
    controller.speed = (controller.speed * scroll_factor(&keyboard, ticks)).clamp(min, max);
}

/// Orbits `EditorCamera` around its `OrbitFocus` while RMB+Alt are held: drag to rotate around the
/// pivot, scroll to change distance from it. Mutually exclusive with the fly paths --
/// `write_editor_camera_intent` bails out and produces no intent whenever [`orbit_active`] is
/// true, so WASD is a no-op during orbit (the fly paths just apply a no-op intent that frame) and
/// this owns mouse-look input entirely while active, via its own `MessageReader`s so clearing the
/// fly path's readers doesn't consume events this system would otherwise see.
///
/// `orbiting` holds `(yaw, pitch)` in radians while an orbit drag is in progress, `None` when it
/// isn't. The first frame RMB+Alt are both held, it initializes from the camera's *current* facing
/// (the inverse of the spherical mapping below), so orbit continues smoothly from wherever the
/// camera already points instead of snapping; it resets to `None` the frame orbit stops, so the
/// next orbit-start re-initializes cleanly.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn apply_orbit(
    mouse_button: Res<ButtonInput<MouseButton>>,
    keyboard: Res<ButtonInput<KeyCode>>,
    mut mouse_move: MessageReader<MouseMotion>,
    mut wheel: MessageReader<MouseWheel>,
    mut orbiting: Local<Option<(f32, f32)>>,
    grids: Grids,
    // `Without<EditorCamera>`: `cams` below mutably borrows `Transform`/`CellCoord` on
    // `EditorCamera` entities, and this query reads `Transform`/`CellCoord` immutably --
    // without this filter, Bevy can't statically prove the two queries never alias the same
    // entity and panics at schedule build time.
    focuses: Query<
        (&Transform, Option<&CellCoord>),
        (With<EditorCameraFocus>, Without<EditorCamera>),
    >,
    mut cams: Query<
        (
            Entity,
            &mut Transform,
            &mut OrbitFocus,
            Option<&mut CellCoord>,
        ),
        With<EditorCamera>,
    >,
) {
    if !orbit_active(&mouse_button, &keyboard) {
        *orbiting = None;
        mouse_move.clear();
        wheel.clear();
        return;
    }

    let Ok((camera, mut transform, mut focus, cell)) = cams.single_mut() else {
        mouse_move.clear();
        wheel.clear();
        return;
    };
    // Read through the focus entity's *own* grid attachment, not the camera's -- see
    // `EditorCameraFocus`'s doc comment for why that distinction is the whole point.
    let Ok((focus_transform, focus_cell)) = focuses.get(focus.entity) else {
        mouse_move.clear();
        wheel.clear();
        return;
    };
    let focus_point = grid_local_position(&grids, focus_transform, focus_cell, focus.entity);

    let (yaw, pitch) = orbiting.get_or_insert_with(|| {
        let forward = transform.forward();
        (
            forward.x.atan2(-forward.z),
            forward.y.clamp(-1.0, 1.0).asin(),
        )
    });

    if let Some(total) = mouse_move.read().map(|e| e.delta).reduce(|sum, i| sum + i) {
        // Opposite sign from `write_editor_camera_intent`'s `-0.1`: a fly-yaw rotation of angle
        // `theta` about world-Y leaves `forward.x == -sin(theta)`, but the spherical convention
        // below has `forward.x == sin(yaw)`, i.e. `yaw == -theta` -- so a *positive* per-pixel
        // factor here reproduces the same on-screen turning direction fly-look's negative one
        // does. Pitch keeps the fly paths' sign: both this convention's `forward.y == sin(pitch)`
        // and a fly-pitch rotation's `forward.y == sin(theta)` agree without a flip.
        *yaw += total.x * ORBIT_MOUSE_SENSITIVITY_DEG_PER_PIXEL.to_radians();
        *pitch += total.y * -ORBIT_MOUSE_SENSITIVITY_DEG_PER_PIXEL.to_radians();
    }
    *pitch = pitch.clamp(-MAX_CAMERA_PITCH, MAX_CAMERA_PITCH);

    let ticks = scroll_ticks(&mut wheel);
    if ticks != 0.0 {
        // Negated: scrolling up (positive ticks) zooms *in*, so it has to shrink the distance to
        // the pivot. That is the convention Blender, Maya and Unreal all share, and the opposite of
        // [`adjust_fly_speed`], where scrolling up raising the number is itself the convention.
        let distance = f64::from(focus.distance) * scroll_factor(&keyboard, -ticks);
        focus.distance = distance.max(f64::from(MIN_ORBIT_DISTANCE)) as f32;
    }

    let forward = Vec3::new(
        yaw.sin() * pitch.cos(),
        pitch.sin(),
        -(yaw.cos() * pitch.cos()),
    );
    let absolute = focus_point - forward.as_dvec3() * focus.distance as f64;
    place_camera(&mut transform, cell, grids.parent_grid(camera), absolute);
    transform.look_to(forward, Vec3::Y);
}

/// The absolute double-precision position of `entity`'s own `(cell, transform)`, expressed in
/// whichever `Grid` `entity` itself is parented to -- or plain `transform.translation` when it
/// isn't grid-attached at all. Deliberately keyed off `entity`'s *own* attachment, never the
/// editor camera's: see [`EditorCameraFocus`] for why that distinction matters.
fn grid_local_position(
    grids: &Grids,
    transform: &Transform,
    cell: Option<&CellCoord>,
    entity: Entity,
) -> DVec3 {
    match (cell, grids.parent_grid(entity)) {
        (Some(cell), Some(grid)) => grid.grid_position_double(cell, transform),
        _ => transform.translation.as_dvec3(),
    }
}

/// Sets `transform` (and, while grid-attached, `cell`) so together they represent the absolute
/// position `absolute` -- expressed in `grid`'s own coordinate frame when `cell`/`grid` are both
/// present, or as a plain world position otherwise. Shared by [`apply_orbit`] and
/// [`apply_focus_on_f_key`], the two places that place `EditorCamera` at a computed double
/// precision position rather than integrating a per-frame delta: [`Grid::translation_to_grid`]
/// (the same conversion big_space's own `camera_controller` uses to fold a large translation back
/// into a small one) is what keeps the leftover single-precision `Transform::translation` small
/// -- and so numerically stable -- relative to the grid, rather than to a floating origin that may
/// be many cells away by the time an orbit around a multi-cell target finishes crossing them.
fn place_camera(
    transform: &mut Transform,
    cell: Option<Mut<CellCoord>>,
    grid: Option<&Grid>,
    absolute: DVec3,
) {
    match (cell, grid) {
        (Some(mut cell), Some(grid)) => {
            let (new_cell, new_translation) = grid.translation_to_grid(absolute);
            cell.set_if_neq(new_cell);
            transform.translation = new_translation;
        }
        _ => transform.translation = absolute.as_vec3(),
    }
}

/// Grid-attached path: hands the intent to big_space's own `camera_controller`, the same way the
/// deleted `ename_engine::input::FlyCameraPlugin` did.
fn apply_grid_flight(
    mut intent: ResMut<EditorCameraIntent>,
    mut input: ResMut<BigSpaceCameraInput>,
    cams: Query<(), (With<EditorCamera>, With<CellCoord>)>,
) {
    if cams.is_empty() {
        return;
    }
    input.forward = intent.forward;
    input.up = intent.up;
    input.right = intent.right;
    input.pitch = intent.pitch;
    input.yaw = intent.yaw;
    input.boost = intent.boost;
    intent.clear();
}

/// Free path: there is no Grid to fly relative to, so big_space's `camera_controller` (which
/// hard-requires `CellCoord`) never touches this entity. This integrates `Transform` directly
/// instead, mirroring `camera_controller`'s own smoothing and speed formulas in plain `f32`, with
/// no cell bookkeeping. There is deliberately no nearest-object slowdown: `nearest_object` is
/// private to big_space and only ever set by its `nearest_objects_in_grid` system, which
/// hard-requires `CellCoord` and so never runs on a `CellCoord`-less entity -- meaning free mode
/// can only ever be in `camera_controller`'s `nearest_object: None` branch, where its speed
/// formula reduces to `controller.speed * (controller.speed + boost)`. The formula below
/// reproduces exactly that branch, not merely an approximation of it: at any `controller.speed`
/// other than `1.0`, a formula merely linear in `controller.speed` (as an earlier draft had) gives
/// a real speed discontinuity crossing in and out of a Grid. Runs unconditionally after
/// [`apply_grid_flight`] in the same `.chain()`, and is itself responsible for clearing
/// `EditorCameraIntent` whenever the grid path didn't (its query is empty exactly when the grid
/// path's was not, since a camera is never both attached and unattached in the same frame).
#[allow(clippy::type_complexity)]
fn apply_free_flight(
    time: Res<Time>,
    mut intent: ResMut<EditorCameraIntent>,
    mut cams: Query<
        (
            &mut Transform,
            &BigSpaceCameraController,
            &mut FreeFlightState,
        ),
        (With<EditorCamera>, Without<CellCoord>),
    >,
) {
    let Ok((mut transform, controller, mut state)) = cams.single_mut() else {
        return;
    };

    let speed = (controller.speed * (controller.speed + intent.boost as u32 as f64))
        .clamp(controller.speed_bounds[0], controller.speed_bounds[1]);
    let dt = time.delta_secs_f64().min(0.1);
    let lerp_translation = 1.0 - controller.smoothness.clamp(0.0, 0.999).powf(dt * 60.0);
    let lerp_rotation = 1.0
        - controller
            .rotational_smoothness
            .clamp(0.0, 0.999)
            .powf(dt * 60.0);

    let target_translation = transform.rotation
        * (Vec3::new(intent.right as f32, intent.up as f32, intent.forward as f32)
            * speed as f32
            * dt as f32);
    state.vel_translation = state
        .vel_translation
        .lerp(target_translation, lerp_translation as f32);

    let target_rotation = Quat::from_euler(
        EulerRot::XYZ,
        (intent.pitch * dt * controller.speed_pitch) as f32,
        (intent.yaw * dt * controller.speed_yaw) as f32,
        0.0,
    );
    state.vel_rotation = state
        .vel_rotation
        .slerp(target_rotation, lerp_rotation as f32);

    transform.translation += state.vel_translation;
    transform.rotation *= state.vel_rotation;
    intent.clear();
}

/// Neutralizes roll drift. Both flight paths accumulate rotation incrementally
/// (`transform.rotation *= step`, or big_space's equivalent inside `camera_controller` for the
/// grid-attached path, which this crate doesn't own and can't fix directly) -- the classic
/// FPS-camera bug where mixed pitch+yaw drifts roll over time, because each frame's yaw is applied
/// in the camera's *current*, possibly already-pitched, local frame rather than around true
/// world-Y. Rebuilding the rotation from the resulting forward vector each frame, with world-Y as
/// up, is roll-free by construction and needs no bookkeeping across frames. Runs last in the
/// chain, after both flight paths and after orbit (whose `look_to` output this is a harmless
/// no-op for, since orbit is already roll-free) -- the single place roll gets neutralized,
/// regardless of source.
fn correct_camera_roll(mut cams: Query<&mut Transform, With<EditorCamera>>) {
    let Ok(mut transform) = cams.single_mut() else {
        return;
    };
    let forward = transform.forward().as_vec3();
    // Decompose into the same yaw/pitch spherical convention `apply_orbit` uses, clamp the pitch
    // *scalar*, then rebuild the forward vector from the clamped angles. Clamping a cartesian
    // component of an already-unit vector and renormalizing (an earlier version of this function
    // did exactly that) doesn't work: renormalization rescales the whole vector back up, undoing
    // the clamp and leaving the angle to world-up virtually unchanged. Clamping the angle itself
    // is the only way to guarantee a real minimum horizontal magnitude, so `look_to` never
    // receives a direction parallel to world-up (which would be degenerate).
    let yaw = forward.x.atan2(-forward.z);
    let pitch = forward
        .y
        .clamp(-1.0, 1.0)
        .asin()
        .clamp(-MAX_CAMERA_PITCH, MAX_CAMERA_PITCH);
    let corrected_forward = Vec3::new(
        yaw.sin() * pitch.cos(),
        pitch.sin(),
        -(yaw.cos() * pitch.cos()),
    );
    let Ok(forward) = Dir3::new(corrected_forward) else {
        return;
    };
    transform.look_to(forward, Vec3::Y);
}

/// Radius used to size an F-focus dolly: the farthest an `Aabb` corner in `aabbs` sits from
/// `target_position` once carried through that `Aabb`'s own `GlobalTransform` -- so a child mesh
/// offset or rotated relative to the focused entity is still framed correctly, not just the
/// target's own bounds. [`DEFAULT_FOCUS_RADIUS`] when `aabbs` is empty (the target and every
/// descendant of it have no `Aabb` at all).
fn combined_focus_radius<'a>(
    target_position: Vec3,
    aabbs: impl IntoIterator<Item = (&'a GlobalTransform, &'a Aabb)>,
) -> f32 {
    let mut max_distance_sq: Option<f32> = None;
    for (global, aabb) in aabbs {
        let affine = global.affine();
        for corner in aabb_corners(aabb) {
            let distance_sq =
                (Vec3::from(affine.transform_point3a(corner)) - target_position).length_squared();
            max_distance_sq = Some(max_distance_sq.map_or(distance_sq, |max| max.max(distance_sq)));
        }
    }
    max_distance_sq.map_or(DEFAULT_FOCUS_RADIUS, f32::sqrt)
}

/// The 8 corners of `aabb`, in the local space it's expressed in.
fn aabb_corners(aabb: &Aabb) -> [Vec3A; 8] {
    let min = aabb.min();
    let max = aabb.max();
    [
        Vec3A::new(min.x, min.y, min.z),
        Vec3A::new(max.x, min.y, min.z),
        Vec3A::new(min.x, max.y, min.z),
        Vec3A::new(max.x, max.y, min.z),
        Vec3A::new(min.x, min.y, max.z),
        Vec3A::new(max.x, min.y, max.z),
        Vec3A::new(min.x, max.y, max.z),
        Vec3A::new(max.x, max.y, max.z),
    ]
}

/// Distance at which a `fov`-radians perspective camera frames a sphere of `radius`, with
/// [`FOCUS_PADDING`] headroom, floored at [`MIN_FOCUS_DISTANCE`].
fn focus_distance(radius: f32, fov: f32) -> f32 {
    (radius / (fov / 2.0).tan() * FOCUS_PADDING).max(MIN_FOCUS_DISTANCE)
}

/// The pure geometry behind F-focus, split out from [`apply_focus_on_f_key`] so it can be unit
/// tested without a `UiState`: dollies `transform` (and, while grid-attached, `cell` -- see
/// [`place_camera`]) to frame a target at `target_position` with the given `radius`/`fov`, keeping
/// the camera's current facing (Unreal's F-key reframes without reorienting), and records the
/// resulting distance on `focus` so a following orbit drag matches the dolly. `focus.entity`
/// itself is *not* touched here -- `apply_focus_on_f_key` re-parents and repositions it as a
/// sibling of the focused target separately, before calling this. `target_position` is double
/// precision and in the same coordinate frame [`place_camera`] expects `absolute` in -- grid-local
/// when `cell`/`grid` are given, plain world otherwise.
fn apply_focus(
    transform: &mut Transform,
    focus: &mut OrbitFocus,
    cell: Option<Mut<CellCoord>>,
    grid: Option<&Grid>,
    target_position: DVec3,
    radius: f32,
    fov: f32,
) {
    let distance = focus_distance(radius, fov);
    focus.distance = distance;
    let current_forward = transform.forward().as_vec3();
    let absolute = target_position - current_forward.as_dvec3() * distance as f64;
    place_camera(transform, cell, grid, absolute);
}

/// Unreal-style F-key focus. Gated the same way `gizmo::gizmo_keyboard_shortcuts` is -- only while
/// the pointer is over Scene View and it's the active tab -- and only while exactly one entity is
/// selected.
///
/// `UiState` is `Option`al here (unlike the gizmo's own `Res<UiState>`) purely so this system
/// doesn't panic in this module's tests, which build a minimal `App` without `PanelsPlugin`;
/// `PanelsPlugin` always inserts it in the real editor, so `None` never happens outside tests.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn apply_focus_on_f_key(
    mut commands: Commands,
    keyboard: Res<ButtonInput<KeyCode>>,
    ui_state: Option<Res<UiState>>,
    grids: Grids,
    // `Without<EditorCamera>`: `cams` below mutably borrows `CellCoord` on `EditorCamera`
    // entities, and this query reads it immutably -- without this filter, Bevy can't statically
    // prove the two queries never alias the same entity (a user could technically select the
    // camera itself and press F) and panics at schedule build time.
    targets: Query<
        (
            &GlobalTransform,
            &Transform,
            Option<&CellCoord>,
            Option<&ChildOf>,
            Option<&Aabb>,
        ),
        Without<EditorCamera>,
    >,
    // Walks the target's descendants to size the focus dolly off the whole hierarchy's bounds,
    // not just whatever `Aabb` (if any) sits directly on the selected entity itself.
    children_query: Query<&Children>,
    aabbs: Query<(&GlobalTransform, &Aabb)>,
    mut cams: Query<
        (
            Entity,
            &mut Transform,
            &mut OrbitFocus,
            Option<&Projection>,
            Option<&mut CellCoord>,
        ),
        With<EditorCamera>,
    >,
) {
    if !keyboard.just_pressed(KeyCode::KeyF) {
        return;
    }
    let Some(ui_state) = ui_state else {
        return;
    };
    if ui_state.active_viewport != ActiveViewport::Scene || !ui_state.pointer_in_viewport {
        return;
    }
    let &[target] = ui_state.selected_entities.as_slice() else {
        return;
    };
    let Ok((target_global, target_transform, target_cell, target_parent, aabb)) =
        targets.get(target)
    else {
        return;
    };
    let Ok((camera, mut transform, mut focus, projection, camera_cell)) = cams.single_mut() else {
        return;
    };

    let target_aabb = aabb.map(|aabb| (target_global, aabb));
    let descendant_aabbs = children_query
        .iter_descendants(target)
        .filter_map(|descendant| aabbs.get(descendant).ok());
    let radius = combined_focus_radius(
        target_global.translation(),
        target_aabb.into_iter().chain(descendant_aabbs),
    );
    let fov = match projection {
        Some(Projection::Perspective(perspective)) => perspective.fov,
        _ => DEFAULT_FOCUS_FOV,
    };
    // Computed directly from the target's own components (not by reading `focus.entity` back)
    // because the re-parent below goes through `Commands` and so hasn't landed yet -- reading the
    // focus entity this same frame would see its *old* position. These are the exact values the
    // focus entity is being set to, so this is what its `grid_local_position` will read as from
    // next frame on (see `apply_orbit`).
    let target_position = grid_local_position(&grids, target_transform, target_cell, target);
    apply_focus(
        &mut transform,
        &mut focus,
        camera_cell,
        grids.parent_grid(camera),
        target_position,
        radius,
        fov,
    );

    // Move the focus entity to sit where the target is: same `Grid` (as a sibling -- same
    // `ChildOf` parent as the target itself, not wherever the camera happens to be attached),
    // same `CellCoord`, same local `Transform`. From here on, `apply_orbit` reads the pivot back
    // out through this entity's own grid attachment instead of the camera's.
    let mut focus_entity = commands.entity(focus.entity);
    focus_entity.insert(*target_transform);
    match target_parent {
        Some(parent) => focus_entity.insert(ChildOf(parent.parent())),
        None => focus_entity.remove::<ChildOf>(),
    };
    match target_cell {
        Some(&cell) => focus_entity.insert(cell),
        None => focus_entity.remove::<CellCoord>(),
    };
}

/// Clears whatever would move `camera` after a pose was written from outside the input path:
/// free-flight and big_space velocity, and the orbit pivot. The pivot moves to `focus` (absolute
/// metres in the camera's grid), or `distance` ahead of the camera when `None`, and the orbit
/// distance becomes the camera's distance to it, so the next Alt+RMB orbit does not jump.
pub(crate) fn reset_editor_camera_motion(world: &mut World, camera: Entity, focus: Option<DVec3>) {
    if let Some(mut state) = world.get_mut::<FreeFlightState>(camera)
        && (state.vel_translation != Vec3::ZERO || state.vel_rotation != Quat::IDENTITY)
    {
        *state = FreeFlightState::default();
    }
    if let Some(mut controller) = world.get_mut::<BigSpaceCameraController>(camera) {
        ename_engine::camera::pose::reset_controller_motion(&mut controller);
    }
    move_orbit_focus(world, camera, focus);
}

/// Moves `camera`'s orbit pivot to `focus`, or `distance` ahead when `None`, and sets the orbit
/// distance to match. Spawns a new pivot when the old one is gone: it lives in a stage's grid,
/// so unloading the stage despawns it.
fn move_orbit_focus(world: &mut World, camera: Entity, focus: Option<DVec3>) {
    let Some(orbit) = world.get::<OrbitFocus>(camera).copied() else {
        return;
    };
    let Some(transform) = world.get::<Transform>(camera).copied() else {
        return;
    };
    let parent = world.get::<ChildOf>(camera).map(ChildOf::parent);
    let grid = parent.and_then(|parent| world.get::<Grid>(parent).map(|grid| (parent, grid)));
    let camera_position = match (grid, world.get::<CellCoord>(camera)) {
        (Some((_, grid)), Some(cell)) => grid.grid_position_double(cell, &transform),
        _ => transform.translation.as_dvec3(),
    };
    let focus = focus.unwrap_or_else(|| {
        camera_position + transform.forward().as_dvec3() * f64::from(orbit.distance)
    });
    let distance = (focus.distance(camera_position) as f32).max(MIN_ORBIT_DISTANCE);
    // The pivot lives in the camera's grid, as F-focus would leave it for a target there.
    let placed = match grid {
        Some((grid_entity, grid)) => {
            let (cell, translation) = grid.translation_to_grid(focus);
            (Some((grid_entity, cell)), translation)
        }
        None => (None, focus.as_vec3()),
    };
    let pivot = if world.get_entity(orbit.entity).is_ok() {
        orbit.entity
    } else {
        let pivot = world
            .spawn((EditorCameraFocus, Name::new("Editor Camera Focus")))
            .id();
        if let Some(mut orbit) = world.get_mut::<OrbitFocus>(camera) {
            orbit.entity = pivot;
        }
        pivot
    };
    let mut focus_entity = world.entity_mut(pivot);
    match placed {
        (Some((grid_entity, cell)), translation) => {
            focus_entity.insert((
                ChildOf(grid_entity),
                cell,
                Transform::from_translation(translation),
            ));
        }
        (None, translation) => {
            focus_entity.remove::<(ChildOf, CellCoord)>();
            focus_entity.insert(Transform::from_translation(translation));
        }
    }
    if let Some(mut orbit) = world.get_mut::<OrbitFocus>(camera)
        && orbit.distance != distance
    {
        orbit.distance = distance;
    }
}

/// Puts a new orbit pivot ahead of the editor camera when its pivot was despawned with the stage
/// grid it lived in, so orbiting and F-focus keep working after a stage is closed or reopened.
fn replace_lost_orbit_focus(world: &mut World) {
    let lost: Vec<Entity> = world
        .query_filtered::<(Entity, &OrbitFocus), With<EditorCamera>>()
        .iter(world)
        .filter(|(_, orbit)| world.get_entity(orbit.entity).is_err())
        .map(|(camera, _)| camera)
        .collect();
    for camera in lost {
        move_orbit_focus(world, camera, None);
    }
}

/// The orbit pivot entity and distance of `camera`, for tests outside this module.
#[cfg(test)]
pub(crate) fn orbit_focus(world: &World, camera: Entity) -> Option<(Entity, f32)> {
    world
        .get::<OrbitFocus>(camera)
        .map(|orbit| (orbit.entity, orbit.distance))
}

/// The pitch the editor camera can hold, in degrees: [`correct_camera_roll`] clamps to it.
pub(crate) const MAX_EDITOR_PITCH_DEGREES: f64 = 89.0;

/// Ranks the editor camera's floating-origin candidacy, and its frozen anchor's if it has one, by
/// whether its view is the one shown. The anchor copied the camera's priority when it was frozen,
/// so without this it would keep outranking the stage's camera. `UiState` is `Option`al, as for
/// [`apply_focus_on_f_key`], so the camera can be tested without the panels.
fn follow_shown_view(
    ui_state: Option<Res<UiState>>,
    cameras: Query<(Entity, Option<&FrozenOrigin>), With<EditorCamera>>,
    mut candidates: Query<&mut FloatingOriginCandidate>,
) {
    let Some(ui_state) = ui_state else {
        return;
    };
    let priority = match ui_state.active_viewport {
        ActiveViewport::Scene => EDITOR_CAMERA_ORIGIN_PRIORITY,
        ActiveViewport::Game => HIDDEN_EDITOR_CAMERA_ORIGIN_PRIORITY,
    };
    for (camera, frozen) in &cameras {
        let anchor = frozen.map(|FrozenOrigin(anchor)| *anchor);
        for entity in std::iter::once(camera).chain(anchor) {
            if let Ok(mut candidate) = candidates.get_mut(entity)
                && candidate.0 != priority
            {
                candidate.0 = priority;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::time::TimeUpdateStrategy;
    use ename_engine::big_space::{BigSpace, BigSpaceDefaultPlugins, BigSpacePlugin, CellCoord};
    use std::time::Duration;

    /// The app the real editor actually runs once a stage is loaded: a root `BigSpace` grid, so
    /// `sync_grid_attachment` attaches `EditorCamera` to it and big_space's own `camera_controller`
    /// -- not [`apply_free_flight`] -- is what moves the camera. Every test using the plain
    /// [`test_app`] runs `CellCoord`-less, a state the real editor is only ever in before a stage
    /// has loaded, so those tests exercise the path the editor almost never takes.
    fn grid_attached_test_app() -> App {
        let mut app = test_app();
        // `Transform` (and so `GlobalTransform`) is not optional here: `sync_grid_attachment`
        // picks the nearest root by `GlobalTransform`, so a root without one never matches its
        // query and the camera silently stays detached.
        app.world_mut()
            .spawn((BigSpace::default(), Grid::default(), Transform::default()));
        // Two updates: the first spawns the camera and queues its attachment, the second lets that
        // land so the camera has its `CellCoord` before the test body runs.
        app.update();
        app.update();
        let attached = app
            .world_mut()
            .query_filtered::<Entity, (With<EditorCamera>, With<CellCoord>)>()
            .single(app.world())
            .is_ok();
        assert!(
            attached,
            "grid_attached_test_app must leave the camera attached to the BigSpace grid"
        );
        app
    }

    fn editor_camera(app: &mut App) -> Entity {
        app.world_mut()
            .query_filtered::<Entity, With<EditorCamera>>()
            .single(app.world())
            .unwrap()
    }

    fn scroll(app: &mut App, ticks: f32) {
        app.world_mut()
            .write_message(bevy::input::mouse::MouseWheel {
                unit: bevy::input::mouse::MouseScrollUnit::Line,
                x: 0.0,
                y: ticks,
                window: Entity::PLACEHOLDER,
                phase: bevy::input::touch::TouchPhase::Moved,
            });
    }

    fn fly_speed(app: &App, camera: Entity) -> f64 {
        app.world()
            .get::<BigSpaceCameraController>(camera)
            .unwrap()
            .speed
    }

    /// One scroll tick is a nudge, not a mode switch: whichever way it goes, it must leave the
    /// adjusted quantity within this factor of where it started. Deliberately generous -- the bug
    /// this pins down moves the quantity by 17 orders of magnitude in one tick.
    const MAX_SINGLE_TICK_FACTOR: f64 = 4.0;

    #[test]
    fn one_scroll_tick_down_leaves_a_usable_fly_speed() {
        let mut app = grid_attached_test_app();
        let camera = editor_camera(&mut app);
        let before = fly_speed(&app, camera);

        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Right);
        scroll(&mut app, -1.0);
        app.update();

        let after = fly_speed(&app, camera);
        assert!(
            after >= before / MAX_SINGLE_TICK_FACTOR,
            "one scroll tick down must slow the camera, not stop it: speed went from {before} to \
             {after}"
        );
    }

    #[test]
    fn one_scroll_tick_up_does_not_multiply_the_fly_speed_several_fold() {
        let mut app = grid_attached_test_app();
        let camera = editor_camera(&mut app);
        let before = fly_speed(&app, camera);

        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Right);
        scroll(&mut app, 1.0);
        app.update();

        let after = fly_speed(&app, camera);
        assert!(
            after <= before * MAX_SINGLE_TICK_FACTOR,
            "one scroll tick up must speed the camera up gradually: speed went from {before} to \
             {after}"
        );
    }

    #[test]
    fn one_scroll_tick_in_while_orbiting_does_not_slam_into_the_pivot() {
        let mut app = grid_attached_test_app();
        let camera = editor_camera(&mut app);
        // A close focus distance, the state F-focus leaves behind after framing a small object --
        // exactly when a fixed-size zoom step is most destructive.
        let before = 2.0_f32;
        app.world_mut()
            .get_mut::<OrbitFocus>(camera)
            .unwrap()
            .distance = before;

        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Right);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::AltLeft);
        scroll(&mut app, 1.0);
        app.update();

        let after = app.world().get::<OrbitFocus>(camera).unwrap().distance;
        assert!(
            f64::from(after) >= f64::from(before) / MAX_SINGLE_TICK_FACTOR,
            "one scroll tick in must zoom towards the pivot, not onto it: distance went from \
             {before} to {after}"
        );
    }

    #[test]
    fn scrolling_up_zooms_the_orbit_camera_in_and_speeds_the_fly_camera_up() {
        // The two wheel bindings move their numbers opposite ways on purpose: scrolling up means
        // "more speed" but "less distance", both of which read as forward to the user.
        let mut app = grid_attached_test_app();
        let camera = editor_camera(&mut app);
        let distance_before = app.world().get::<OrbitFocus>(camera).unwrap().distance;
        let speed_before = fly_speed(&app, camera);

        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Right);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::AltLeft);
        scroll(&mut app, 1.0);
        app.update();

        let distance_after = app.world().get::<OrbitFocus>(camera).unwrap().distance;
        assert!(
            distance_after < distance_before,
            "scrolling up must zoom in, moving the camera closer than {distance_before}, got \
             {distance_after}"
        );

        // Now the fly binding, with Alt released so orbit stands down.
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .release(KeyCode::AltLeft);
        scroll(&mut app, 1.0);
        app.update();
        let speed_after = fly_speed(&app, camera);
        assert!(
            speed_after > speed_before,
            "scrolling up must speed the fly camera up from {speed_before}, got {speed_after}"
        );
    }

    #[test]
    fn either_shift_key_boosts_flight_and_coarsens_scrolling() {
        // Bevy reports the two Shift keys as distinct `KeyCode`s, so a binding naming only one is
        // silently dead on the other -- which the flight boost was.
        fn speed_after_one_tick_holding(shift: KeyCode) -> f64 {
            let mut app = test_app();
            app.update();
            let camera = editor_camera(&mut app);
            app.world_mut()
                .resource_mut::<ButtonInput<MouseButton>>()
                .press(MouseButton::Right);
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .press(shift);
            scroll(&mut app, 1.0);
            app.update();
            fly_speed(&app, camera)
        }

        let left = speed_after_one_tick_holding(KeyCode::ShiftLeft);
        let right = speed_after_one_tick_holding(KeyCode::ShiftRight);
        assert!(
            (left - right).abs() < 1e-9,
            "both Shift keys must coarsen scrolling alike: {left} vs {right}"
        );
        assert!(
            left > INITIAL_FLY_SPEED * SCROLL_FINE_FACTOR,
            "holding Shift should have taken the coarse step, got {left}"
        );

        // Measured as distance flown rather than read off `BigSpaceCameraInput`: nothing writes
        // that resource on the free-flight path, and `apply_free_flight` clears the intent it
        // consumes, so by the end of an update there is no boost flag left anywhere to inspect.
        fn distance_flown_holding(shift: Option<KeyCode>) -> f32 {
            let mut app = test_app();
            app.update();
            let camera = editor_camera(&mut app);
            let start = app.world().get::<Transform>(camera).unwrap().translation;
            app.world_mut()
                .resource_mut::<ButtonInput<MouseButton>>()
                .press(MouseButton::Right);
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .press(KeyCode::KeyW);
            if let Some(shift) = shift {
                app.world_mut()
                    .resource_mut::<ButtonInput<KeyCode>>()
                    .press(shift);
            }
            for _ in 0..30 {
                app.update();
            }
            app.world()
                .get::<Transform>(camera)
                .unwrap()
                .translation
                .distance(start)
        }

        let unboosted = distance_flown_holding(None);
        let boosted_left = distance_flown_holding(Some(KeyCode::ShiftLeft));
        let boosted_right = distance_flown_holding(Some(KeyCode::ShiftRight));
        assert!(
            boosted_left > unboosted * 1.05,
            "left Shift must boost: flew {boosted_left} against {unboosted} unboosted"
        );
        assert!(
            (boosted_left - boosted_right).abs() / boosted_left < 1e-6,
            "both Shift keys must boost alike: {boosted_left} vs {boosted_right}"
        );
    }

    #[test]
    fn the_editor_camera_does_not_scale_its_speed_by_proximity_to_geometry() {
        // While `slow_near_objects` is set, big_space's `camera_controller` computes
        // `nearest_object_distance * controller.speed` instead of using `controller.speed` as the
        // speed -- so on the grid-attached path (the editor's, whenever a stage is loaded) flight
        // speed swings with whatever is near the camera, untouched wheel and all.
        //
        // Asserted as configuration rather than as flown distance because the behaviour cannot be
        // reproduced headlessly: big_space's `nearest_objects_in_grid` takes its spatial lookups as
        // `Option<Res<..>>` and returns early when they are absent, which they are under
        // `MinimalPlugins`, so `nearest_object` stays `None` no matter what is spawned nearby. A
        // distance-based version of this test passed just as happily with the bug switched back on.
        // The bug was confirmed against the running editor instead, whose camera reported
        // `slow_near_objects: true` alongside a live `nearest_object` 48.9m away.
        let mut app = grid_attached_test_app();
        let camera = editor_camera(&mut app);
        let controller = app.world().get::<BigSpaceCameraController>(camera).unwrap();
        assert!(
            !controller.slow_near_objects,
            "EditorCamera must opt out of big_space's proximity slowdown, or the scrolled speed is \
             only a multiplier on the distance to the nearest object"
        );
        assert!(
            controller.nearest_object().is_none(),
            "with the slowdown off, nothing should be populating nearest_object"
        );
    }

    fn test_app() -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(bevy::input::InputPlugin)
            .add_plugins(BigSpaceDefaultPlugins)
            .add_plugins(BigSpacePlugin)
            .add_plugins(EditorCameraPlugin {
                settings: default(),
            })
            // Real-time headless `App::update()` calls run with a near-zero `Time::delta`,
            // which the flight integrator's smoothing formulas correctly read as "barely move
            // this frame" -- that's accurate integration, not a bug, but it makes a real-time
            // test assert on noise. Force a fixed 60fps step so the math in the plan's own
            // `apply_free_flight`/big_space's `camera_controller` sees the frame time actual
            // play would give it.
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(
                1.0 / 60.0,
            )));
        app
    }

    #[test]
    fn spawns_exactly_one_editor_camera_with_no_parent() {
        let mut app = test_app();
        app.update();

        let mut query = app.world_mut().query::<(&EditorCamera, Option<&ChildOf>)>();
        let (_, parent) = query.single(app.world()).unwrap();
        assert!(parent.is_none());
    }

    #[test]
    fn holding_w_with_right_mouse_moves_the_free_flight_camera_forward() {
        let mut app = test_app();
        app.update();
        let camera = app
            .world_mut()
            .query_filtered::<Entity, With<EditorCamera>>()
            .single(app.world())
            .unwrap();
        let start = app.world().get::<Transform>(camera).unwrap().translation;

        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Right);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::KeyW);
        for _ in 0..30 {
            app.update();
        }

        let moved = app.world().get::<Transform>(camera).unwrap().translation;
        assert!(
            moved.distance(start) > 0.01,
            "expected the camera to move forward, stayed at {moved:?}"
        );
        assert!(!app.world().entity(camera).contains::<CellCoord>());
    }

    #[test]
    fn free_flight_speed_matches_grid_paths_quadratic_speed_formula_after_scrolling() {
        // big_space's own `camera_controller` (the grid-attached path) computes
        // `speed = match (nearest_object, slow_near_objects) { (Some(n), true) => n.1.abs(), _ =>
        // controller.speed } * (controller.speed + boost)`. `nearest_object` is private to
        // big_space and only ever set by a system that hard-requires `CellCoord`, so a free-flight
        // (`CellCoord`-less) entity is always in the `_ => controller.speed` branch, which reduces
        // to `controller.speed * (controller.speed + boost)` -- quadratic in `controller.speed`,
        // not linear. At the default `speed == 1.0` a linear formula and this quadratic one agree
        // (1*1 == 1+0 == 1), which is why `holding_w_...` above doesn't catch a regression here;
        // this test scrolls to a non-default speed first so the two formulas disagree.
        let mut app = test_app();
        app.update();
        let camera = app
            .world_mut()
            .query_filtered::<Entity, With<EditorCamera>>()
            .single(app.world())
            .unwrap();
        let start = app.world().get::<Transform>(camera).unwrap().translation;

        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Right);
        // One plain (non-shift) scroll tick, to get off `INITIAL_FLY_SPEED` -- the exact value
        // doesn't matter, only that the two formulas disagree there, which they do at anything but
        // `1.0`.
        scroll(&mut app, 1.0);
        app.update();
        let controller_speed = fly_speed(&app, camera);
        assert!(
            (controller_speed - INITIAL_FLY_SPEED * SCROLL_FINE_FACTOR).abs() < 1e-9,
            "scroll tick didn't land on the expected speed, got {controller_speed}"
        );

        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::KeyW);
        const FRAMES: i32 = 60;
        for _ in 0..FRAMES {
            app.update();
        }
        let moved = app.world().get::<Transform>(camera).unwrap().translation;
        let actual_distance = moved.distance(start) as f64;

        // Closed-form distance for a constant target velocity fed through the same exponential
        // smoothing `apply_free_flight` itself uses (W and the right mouse button stay held for
        // every one of the `FRAMES` frames above, and no mouse motion is fed, so both the target
        // velocity and the smoothing factor are the same constant every frame): with `alpha` the
        // per-frame lerp factor and `decay = 1 - alpha`, velocity after `i` frames from rest is
        // `target * (1 - decay^i)`, and the summed displacement over `n` frames is
        // `target * (n - decay * (1 - decay^n) / alpha)`. `target` here plugs in `speed` computed
        // independently via `camera_controller`'s own quadratic formula -- exactly what the "Fix"
        // changed `apply_free_flight` to compute -- so this assertion fails under the old, merely
        // linear formula (which predicts roughly 1/6th the distance asserted here).
        let dt = 1.0 / 60.0_f64;
        let smoothness = 0.85_f64; // BigSpaceCameraController::default().smoothness
        let alpha = 1.0 - smoothness.powf(dt * 60.0);
        let decay = 1.0 - alpha;
        let speed = controller_speed * (controller_speed + 0.0); // no boost held
        let target_per_frame = speed * dt;
        let predicted_distance =
            target_per_frame * (f64::from(FRAMES) - decay * (1.0 - decay.powi(FRAMES)) / alpha);

        let relative_error = (actual_distance - predicted_distance).abs() / predicted_distance;
        assert!(
            relative_error < 0.01,
            "expected distance close to the quadratic-speed prediction {predicted_distance:.3}, \
             got {actual_distance:.3} ({relative_error:.4} relative error)"
        );
    }

    #[test]
    fn scroll_wheel_while_flying_scales_speed_and_shift_scroll_scales_it_harder() {
        let mut app = test_app();
        app.update();
        let camera = editor_camera(&mut app);

        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Right);
        let starting_speed = fly_speed(&app, camera);

        scroll(&mut app, 1.0);
        app.update();
        let after_fine = fly_speed(&app, camera);
        let fine_factor = after_fine / starting_speed;
        assert!(
            (fine_factor - SCROLL_FINE_FACTOR).abs() < 1e-9,
            "a plain tick should scale speed by {SCROLL_FINE_FACTOR}, scaled it by {fine_factor}"
        );

        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::ShiftLeft);
        scroll(&mut app, 1.0);
        app.update();
        let coarse_factor = fly_speed(&app, camera) / after_fine;
        assert!(
            (coarse_factor - SCROLL_COARSE_FACTOR).abs() < 1e-9,
            "a Shift tick should scale speed by {SCROLL_COARSE_FACTOR}, scaled it by \
             {coarse_factor}"
        );
        assert!(
            coarse_factor > fine_factor,
            "Shift must be the coarser step"
        );
    }

    #[test]
    fn scrolling_is_reversible_and_never_reaches_a_bound() {
        // The property the old additive step broke: a tick each way returns to where it started,
        // wherever that was, because each tick is a factor rather than a fixed quantity.
        let mut app = test_app();
        app.update();
        let camera = editor_camera(&mut app);
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Right);
        let starting_speed = fly_speed(&app, camera);

        for _ in 0..20 {
            scroll(&mut app, -1.0);
            app.update();
        }
        let slowest = fly_speed(&app, camera);
        assert!(
            slowest > FLY_SPEED_BOUNDS[0],
            "20 ticks down must not reach the floor {}, got {slowest}",
            FLY_SPEED_BOUNDS[0]
        );

        for _ in 0..20 {
            scroll(&mut app, 1.0);
            app.update();
        }
        let restored = fly_speed(&app, camera);
        assert!(
            (restored - starting_speed).abs() / starting_speed < 1e-9,
            "20 ticks down then 20 up must return to {starting_speed}, got {restored}"
        );
    }

    #[test]
    fn a_pixel_unit_wheel_scrolls_at_the_same_rate_as_a_line_unit_one() {
        // Touchpads report scroll in pixels, tens of units per notch. Counting those raw applied
        // tens of ticks where a mouse applies one.
        fn speed_after_one_notch(unit: MouseScrollUnit, y: f32) -> f64 {
            let mut app = test_app();
            app.update();
            let camera = editor_camera(&mut app);
            app.world_mut()
                .resource_mut::<ButtonInput<MouseButton>>()
                .press(MouseButton::Right);
            app.world_mut()
                .write_message(bevy::input::mouse::MouseWheel {
                    unit,
                    x: 0.0,
                    y,
                    window: Entity::PLACEHOLDER,
                    phase: bevy::input::touch::TouchPhase::Moved,
                });
            app.update();
            fly_speed(&app, camera)
        }

        let by_line = speed_after_one_notch(MouseScrollUnit::Line, 1.0);
        let by_pixel = speed_after_one_notch(MouseScrollUnit::Pixel, SCROLL_PIXELS_PER_TICK as f32);
        assert!(
            (by_line - by_pixel).abs() / by_line < 1e-6,
            "one notch should mean the same either way: {by_line} by line, {by_pixel} by pixel"
        );
    }

    #[test]
    fn correct_camera_roll_holds_roll_at_zero_through_mixed_pitch_and_yaw_drag() {
        let mut app = test_app();
        app.update();
        let camera = app
            .world_mut()
            .query_filtered::<Entity, With<EditorCamera>>()
            .single(app.world())
            .unwrap();

        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Right);
        for _ in 0..120 {
            app.world_mut().write_message(MouseMotion {
                delta: Vec2::new(3.0, 1.5),
            });
            app.update();
        }

        // A roll-free camera's `right()` is always horizontal (perpendicular to world-up), no
        // matter its pitch or yaw. Roll drift would tilt it out of the horizontal plane.
        let right = app.world().get::<Transform>(camera).unwrap().right();
        assert!(
            right.y.abs() < 1e-4,
            "expected a horizontal right vector (no roll), got right.y = {}",
            right.y
        );
    }

    #[test]
    fn correct_camera_roll_clamps_pitch_away_from_the_poles() {
        let mut app = test_app();
        app.update();
        let camera = app
            .world_mut()
            .query_filtered::<Entity, With<EditorCamera>>()
            .single(app.world())
            .unwrap();

        // Point the camera almost straight up -- forward.y very close to 1, the degenerate case
        // the pitch clamp exists to avoid. `Quat::from_rotation_arc` sets `forward()` directly,
        // with no "up" reference to go degenerate on, unlike `look_to` would here.
        let near_pole_forward = Vec3::new(0.001, 0.9999995, 0.0).normalize();
        {
            let mut transform = app.world_mut().get_mut::<Transform>(camera).unwrap();
            transform.rotation = Quat::from_rotation_arc(Vec3::NEG_Z, near_pole_forward);
        }
        assert!(
            app.world().get::<Transform>(camera).unwrap().forward().y > 0.999,
            "test setup didn't actually place the camera near the pole"
        );

        app.update();

        let forward_y = app.world().get::<Transform>(camera).unwrap().forward().y;
        let max_sin = MAX_CAMERA_PITCH.sin();
        assert!(
            forward_y <= max_sin + 1e-4,
            "expected pitch clamped to within {MAX_CAMERA_PITCH} rad of level (forward.y <= \
             {max_sin}), got forward.y = {forward_y}"
        );
    }

    #[test]
    fn orbit_keeps_constant_distance_from_focus_point_while_dragging() {
        let mut app = test_app();
        app.update();
        let camera = app
            .world_mut()
            .query_filtered::<Entity, With<EditorCamera>>()
            .single(app.world())
            .unwrap();
        let focus = *app.world().get::<OrbitFocus>(camera).unwrap();
        let focus_point = app
            .world()
            .get::<Transform>(focus.entity)
            .unwrap()
            .translation
            .as_dvec3();

        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Right);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::AltLeft);
        for _ in 0..30 {
            app.world_mut().write_message(MouseMotion {
                delta: Vec2::new(4.0, -2.0),
            });
            app.update();
        }

        let translation = app.world().get::<Transform>(camera).unwrap().translation;
        let distance = translation.as_dvec3().distance(focus_point);
        assert!(
            (distance - focus.distance as f64).abs() < 1e-3,
            "expected distance to stay {}, got {distance}",
            focus.distance
        );
        // No scroll happened, so `OrbitFocus::distance` itself must be unchanged too.
        let after = app.world().get::<OrbitFocus>(camera).unwrap();
        assert!((after.distance - focus.distance).abs() < 1e-5);
    }

    #[test]
    fn orbit_pivots_around_the_focus_entitys_own_grid_even_when_the_camera_never_attaches() {
        // Regression test for the actual bug this design fixes: the focus entity's position must
        // be read through *its own* grid attachment, not the camera's. This `Grid` deliberately
        // carries no `BigSpace` marker, so `sync_grid_attachment` (which only considers
        // `With<BigSpace>` roots) never auto-attaches the camera to it -- the camera stays
        // `CellCoord`-less for the whole test, exactly the "camera hasn't attached to the target's
        // grid" scenario `EditorCameraFocus` exists to handle.
        let mut app = test_app();
        app.update();
        let camera = app
            .world_mut()
            .query_filtered::<Entity, With<EditorCamera>>()
            .single(app.world())
            .unwrap();
        let focus_entity = app.world().get::<OrbitFocus>(camera).unwrap().entity;

        let grid_entity = app.world_mut().spawn(Grid::default()).id();
        let cell = CellCoord::new(2, 0, 0);
        let local = Transform::from_xyz(1.0, 0.0, 0.0);
        app.world_mut()
            .entity_mut(focus_entity)
            .insert((cell, local, ChildOf(grid_entity)));
        let expected_focus_position = app
            .world()
            .get::<Grid>(grid_entity)
            .unwrap()
            .grid_position_double(&cell, &local);

        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Right);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::AltLeft);
        for _ in 0..10 {
            app.world_mut().write_message(MouseMotion {
                delta: Vec2::new(3.0, 1.0),
            });
            app.update();
        }

        assert!(
            !app.world().entity(camera).contains::<CellCoord>(),
            "test setup assumption broken: the camera auto-attached to the grid, so this no \
             longer exercises the camera/focus grid mismatch"
        );
        let camera_translation = app
            .world()
            .get::<Transform>(camera)
            .unwrap()
            .translation
            .as_dvec3();
        let distance = camera_translation.distance(expected_focus_position);
        let focus_distance = app.world().get::<OrbitFocus>(camera).unwrap().distance as f64;
        let relative_error = (distance - focus_distance).abs() / focus_distance;
        assert!(
            relative_error < 1e-3,
            "expected the camera to orbit at distance {focus_distance} from the grid-attached \
             focus point {expected_focus_position:?}, got {distance} (camera at \
             {camera_translation:?})"
        );
    }

    #[test]
    fn scrolling_while_orbiting_changes_distance_but_not_fly_speed() {
        let mut app = test_app();
        app.update();
        let camera = app
            .world_mut()
            .query_filtered::<Entity, With<EditorCamera>>()
            .single(app.world())
            .unwrap();
        let starting_speed = app
            .world()
            .get::<BigSpaceCameraController>(camera)
            .unwrap()
            .speed;
        let starting_distance = app.world().get::<OrbitFocus>(camera).unwrap().distance;

        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Right);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::AltLeft);
        app.world_mut()
            .write_message(bevy::input::mouse::MouseWheel {
                unit: bevy::input::mouse::MouseScrollUnit::Line,
                x: 0.0,
                y: 1.0,
                window: Entity::PLACEHOLDER,
                phase: bevy::input::touch::TouchPhase::Moved,
            });
        app.update();

        let distance = app.world().get::<OrbitFocus>(camera).unwrap().distance;
        let speed = app
            .world()
            .get::<BigSpaceCameraController>(camera)
            .unwrap()
            .speed;

        assert!(
            (distance - starting_distance).abs() > 1e-3,
            "expected scrolling during orbit to change OrbitFocus::distance, stayed at {distance}"
        );
        assert_eq!(
            speed, starting_speed,
            "scrolling during orbit must not also drift BigSpaceCameraController::speed"
        );
    }

    #[test]
    fn orbit_and_fly_are_mutually_exclusive_holding_w_applies_no_thrust() {
        let mut app = test_app();
        app.update();
        let camera = app
            .world_mut()
            .query_filtered::<Entity, With<EditorCamera>>()
            .single(app.world())
            .unwrap();

        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Right);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::AltLeft);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::KeyW);
        app.update();
        let after_first_frame = app.world().get::<Transform>(camera).unwrap().translation;

        // No mouse motion from here, so orbit's own (yaw, pitch) is unchanged too -- if W's
        // "forward" thrust were leaking through, the camera would keep moving every frame despite
        // that.
        for _ in 0..30 {
            app.update();
        }
        let after_many_frames = app.world().get::<Transform>(camera).unwrap().translation;

        assert!(
            after_first_frame.distance(after_many_frames) < 1e-4,
            "expected W to be a no-op during orbit, camera moved from {after_first_frame:?} to \
             {after_many_frames:?}"
        );
    }

    #[test]
    fn focus_frames_target_using_its_aabb_and_camera_fov_while_preserving_facing() {
        let aabb = Aabb {
            center: Vec3A::ZERO,
            half_extents: Vec3A::new(1.0, 1.0, 1.0),
        };
        let global = GlobalTransform::IDENTITY;
        let radius = combined_focus_radius(Vec3::ZERO, [(&global, &aabb)]);
        assert!(
            (radius - 3.0_f32.sqrt()).abs() < 1e-5,
            "radius should be the distance from the origin to a (1,1,1) corner, got {radius}"
        );

        let fov = core::f32::consts::FRAC_PI_2; // 90 degrees: tan(fov/2) == 1
        let expected_distance = radius / (fov / 2.0).tan() * FOCUS_PADDING;
        let distance = focus_distance(radius, fov);
        assert!((distance - expected_distance).abs() < 1e-5);

        let mut transform = Transform::from_xyz(0.0, 0.0, 10.0).looking_at(Vec3::ZERO, Vec3::Y);
        let forward_before = transform.forward().as_vec3();
        // `Entity::PLACEHOLDER`: `apply_focus` never reads or writes `focus.entity`, only
        // `focus.distance` -- see its doc comment for why the entity itself is handled by the
        // caller instead.
        let mut focus = OrbitFocus {
            entity: Entity::PLACEHOLDER,
            distance: 999.0,
        };
        let target_position = DVec3::new(5.0, 0.0, 0.0);

        // `None, None`: this is the not-grid-attached path -- `place_camera` writes straight to
        // `transform.translation` with no `CellCoord`/`Grid` involved, same as before this
        // function grew grid-attached double precision support.
        apply_focus(
            &mut transform,
            &mut focus,
            None,
            None,
            target_position,
            radius,
            fov,
        );

        assert!((focus.distance - expected_distance).abs() < 1e-5);
        assert!(
            transform.forward().as_vec3().distance(forward_before) < 1e-5,
            "F-focus must preserve the camera's current facing"
        );
        let expected_translation =
            target_position - forward_before.as_dvec3() * expected_distance as f64;
        assert!(
            transform
                .translation
                .as_dvec3()
                .distance(expected_translation)
                < 1e-4,
            "expected translation {expected_translation:?}, got {:?}",
            transform.translation
        );
    }

    #[test]
    fn focus_falls_back_to_default_radius_without_an_aabb() {
        assert_eq!(combined_focus_radius(Vec3::ZERO, []), DEFAULT_FOCUS_RADIUS);
    }

    #[test]
    fn focus_radius_grows_to_cover_an_offset_childs_aabb() {
        let unit_aabb = Aabb {
            center: Vec3A::ZERO,
            half_extents: Vec3A::ONE,
        };
        let target_position = Vec3::ZERO;
        let target_global = GlobalTransform::IDENTITY;
        let radius_target_only =
            combined_focus_radius(target_position, [(&target_global, &unit_aabb)]);

        // A child sitting far outside the target's own bounds must widen the combined radius past
        // what the target's own `Aabb` alone would give.
        let child_global = GlobalTransform::from(Transform::from_xyz(10.0, 0.0, 0.0));
        let radius_with_child = combined_focus_radius(
            target_position,
            [(&target_global, &unit_aabb), (&child_global, &unit_aabb)],
        );

        assert!(
            radius_with_child > radius_target_only,
            "expected the child's Aabb (offset 10 units away) to grow the radius past \
             {radius_target_only}, got {radius_with_child}"
        );
        // The farthest corner of the child's box sits at (10 + 1, 1, 1) from the target's origin.
        let expected = Vec3::new(11.0, 1.0, 1.0).length();
        assert!(
            (radius_with_child - expected).abs() < 1e-5,
            "expected {expected}, got {radius_with_child}"
        );
    }

    #[test]
    fn orbit_turns_the_same_direction_plain_fly_look_does() {
        // `apply_orbit`'s spherical yaw sign is derived, not copied verbatim from
        // `write_editor_camera_intent`'s `-0.1` (see the comment in `apply_orbit`) -- this locks
        // in that a rightward drag rotates the view the same way whichever path is running.
        fn forward_x_after_rightward_drag(hold_alt: bool) -> f32 {
            let mut app = test_app();
            app.update();
            let camera = app
                .world_mut()
                .query_filtered::<Entity, With<EditorCamera>>()
                .single(app.world())
                .unwrap();

            app.world_mut()
                .resource_mut::<ButtonInput<MouseButton>>()
                .press(MouseButton::Right);
            if hold_alt {
                app.world_mut()
                    .resource_mut::<ButtonInput<KeyCode>>()
                    .press(KeyCode::AltLeft);
            }
            for _ in 0..10 {
                app.world_mut().write_message(MouseMotion {
                    delta: Vec2::new(10.0, 0.0),
                });
                app.update();
            }
            app.world().get::<Transform>(camera).unwrap().forward().x
        }

        let start_x = {
            let mut app = test_app();
            app.update();
            let camera = app
                .world_mut()
                .query_filtered::<Entity, With<EditorCamera>>()
                .single(app.world())
                .unwrap();
            app.world().get::<Transform>(camera).unwrap().forward().x
        };

        let fly_delta = forward_x_after_rightward_drag(false) - start_x;
        let orbit_delta = forward_x_after_rightward_drag(true) - start_x;

        assert!(
            fly_delta.abs() > 1e-3,
            "fly-look didn't turn at all: {fly_delta}"
        );
        assert!(
            orbit_delta.abs() > 1e-3,
            "orbit didn't turn at all: {orbit_delta}"
        );
        assert_eq!(
            fly_delta.signum(),
            orbit_delta.signum(),
            "fly-look and orbit turned opposite ways for the same rightward drag: fly {fly_delta}, \
             orbit {orbit_delta}"
        );
    }
}

#[cfg(test)]
mod stage_open_tests;
