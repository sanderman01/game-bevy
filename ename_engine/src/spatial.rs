//! Where things are, independent of how the world stores positions.
//!
//! Code that needs an absolute position calls the free functions here ([`position`], [`set_pose`]
//! and so on). They go through [`SpatialBackend`], a resource of function pointers. The default,
//! [`SpatialBackend::FLAT`], reads and writes plain [`Transform`]s. An add-on crate that stores
//! positions another way, such as a floating-origin grid, replaces the resource.
//!
//! [`CurrentRenderFrame`] converts absolute positions into the f32 space the world is drawn and
//! simulated in, for code that queries `GlobalTransform`s or physics positions at an absolute
//! point.

use std::any::TypeId;

use bevy::{
    math::{Affine3A, DAffine3, DQuat, DVec3},
    prelude::*,
    transform::TransformSystems,
};

/// Installs the flat [`SpatialBackend`] and the identity [`CurrentRenderFrame`], unless an add-on
/// has already put its own in place.
pub struct SpatialPlugin;

impl Plugin for SpatialPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<SpatialBackend>()
            .init_resource::<CurrentRenderFrame>()
            .configure_sets(
                PostUpdate,
                (
                    SpatialSystems::Attach.before(TransformSystems::Propagate),
                    SpatialSystems::Settled.after(TransformSystems::Propagate),
                ),
            );
    }
}

/// Ordering points around a backend's own work, in `PostUpdate`. Empty in a flat world.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub enum SpatialSystems {
    /// A backend parents entities to the frame they now belong to. A system that moves such an
    /// entity in `PostUpdate` runs after this and before `TransformSystems::Propagate`.
    Attach,
    /// Transforms have propagated and a backend has moved entities between frames, so this
    /// frame's positions are final. A system correcting a value that went stale across such a
    /// move belongs here: the corrected value is read next frame.
    Settled,
}

/// An absolute position in metres, and the frame it is measured in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FramePosition {
    /// The entity whose frame `position` is in. `None` in a flat world.
    pub frame: Option<Entity>,
    pub position: DVec3,
}

/// Why an entity has no absolute position.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PositionError {
    #[error("entity {0} does not exist")]
    NoEntity(Entity),
    #[error("entity {0} has no `Transform`, so it has no world position")]
    NoTransform(Entity),
    #[error("entity {0} is under no spatial frame, so it has no world position")]
    NoFrame(Entity),
}

/// How the world stores positions. Function pointers rather than a trait object: a backend has no
/// state, and a `Copy` value can be read out of the world before a call that takes `&mut World`.
#[derive(Resource, Clone, Copy)]
pub struct SpatialBackend {
    pub position: fn(&World, Entity) -> Result<FramePosition, PositionError>,
    pub set_position: fn(&mut World, Entity, DVec3) -> Result<FramePosition, PositionError>,
    #[expect(
        clippy::type_complexity,
        reason = "spelled out like the rest of the table"
    )]
    pub pose: fn(&World, Entity) -> Result<(DVec3, DQuat), PositionError>,
    pub set_pose: fn(&mut World, Entity, DVec3, DQuat) -> Result<(), PositionError>,
    pub root_frame_pose: fn(&mut World, Entity) -> (Option<Entity>, DVec3, DQuat),
    pub placement_root: fn(&mut World) -> Result<Option<Entity>, String>,
    pub place_in_frame: fn(&mut World, Entity, Option<Entity>, DVec3),
    pub is_position_half: fn(TypeId, &str) -> bool,
}

impl SpatialBackend {
    /// Plain `Transform`s, composed up the parent chain.
    pub const FLAT: Self = Self {
        position: flat_position,
        set_position: flat_set_position,
        pose: flat_pose,
        set_pose: flat_set_pose,
        root_frame_pose: flat_root_frame_pose,
        placement_root: flat_placement_root,
        place_in_frame: flat_place_in_frame,
        is_position_half: flat_is_position_half,
    };
}

impl Default for SpatialBackend {
    fn default() -> Self {
        Self::FLAT
    }
}

/// The backend in use, [`SpatialBackend::FLAT`] in a world without one.
fn backend(world: &World) -> SpatialBackend {
    world
        .get_resource::<SpatialBackend>()
        .copied()
        .unwrap_or_default()
}

/// The entity's absolute position in metres.
pub fn position(world: &World, entity: Entity) -> Result<FramePosition, PositionError> {
    (backend(world).position)(world, entity)
}

/// Moves the entity to an absolute position under its current parent, and returns where it ended
/// up.
pub fn set_position(
    world: &mut World,
    entity: Entity,
    position: DVec3,
) -> Result<FramePosition, PositionError> {
    (backend(world).set_position)(world, entity, position)
}

/// The entity's absolute position and rotation, in the frame [`position`] uses.
pub fn pose(world: &World, entity: Entity) -> Result<(DVec3, DQuat), PositionError> {
    (backend(world).pose)(world, entity)
}

/// Moves and turns the entity to an absolute pose under its current parent.
pub fn set_pose(
    world: &mut World,
    entity: Entity,
    position: DVec3,
    rotation: DQuat,
) -> Result<(), PositionError> {
    (backend(world).set_pose)(world, entity, position, rotation)
}

/// The entity's pose in the outermost frame, and that frame. For placing something at another
/// entity's pose with [`place_in_frame`].
pub fn root_frame_pose(world: &mut World, entity: Entity) -> (Option<Entity>, DVec3, DQuat) {
    (backend(world).root_frame_pose)(world, entity)
}

/// The parent a newly placed entity hangs under. `Ok(None)` means parentless.
pub fn placement_root(world: &mut World) -> Result<Option<Entity>, String> {
    (backend(world).placement_root)(world)
}

/// Parents the entity to `frame`, or unparents it, and writes `position` in that frame. Keeps
/// its rotation and scale. Writes only what differs, so calling it every frame is cheap.
pub fn place_in_frame(world: &mut World, entity: Entity, frame: Option<Entity>, position: DVec3) {
    (backend(world).place_in_frame)(world, entity, frame, position);
}

/// Whether the field `path` of a component of type `type_id` is only half of a position, so
/// reading, writing or comparing it alone is wrong.
pub fn is_position_half(world: &World, type_id: TypeId, path: &str) -> bool {
    (backend(world).is_position_half)(type_id, path)
}

/// The smallest step a vertical ray moves off its point, in metres.
const MIN_STEP: f64 = 1e-4;

/// The transform from absolute metres to render space: absolute minus `origin`, through
/// `to_render`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderFrame {
    origin: DVec3,
    to_render: DAffine3,
}

impl RenderFrame {
    /// Render space is absolute space, as in a flat world.
    pub const IDENTITY: Self = Self {
        origin: DVec3::ZERO,
        to_render: DAffine3::IDENTITY,
    };

    pub fn new(origin: DVec3, to_render: DAffine3) -> Self {
        Self { origin, to_render }
    }

    pub fn render_point(&self, absolute: DVec3) -> Vec3 {
        self.to_render
            .transform_point3(absolute - self.origin)
            .as_vec3()
    }

    pub fn direction_to_render(&self, direction: DVec3) -> Option<Dir3> {
        Dir3::new(self.to_render.transform_vector3(direction).as_vec3()).ok()
    }

    /// A few f32 steps of the render-space Y of `point`, never less than 0.1 mm: the least a
    /// vertical ray must move to leave a surface the point lies on.
    pub fn y_step(&self, point: DVec3) -> f64 {
        let render = self.render_point(point);
        (f64::from(render.y.abs()) * f64::from(f32::EPSILON) * 4.0).max(MIN_STEP)
    }
}

/// The frame the world was last drawn in. `None` when there is no single one, such as in a world
/// whose backend needs a grid while none is loaded.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct CurrentRenderFrame(pub Option<RenderFrame>);

impl Default for CurrentRenderFrame {
    fn default() -> Self {
        Self(Some(RenderFrame::IDENTITY))
    }
}

/// Local `Transform`s composed up the parent chain. An ancestor without one is the identity.
fn flat_affine(world: &World, entity: Entity) -> Affine3A {
    let mut affine = Affine3A::IDENTITY;
    let mut current = Some(entity);
    while let Some(entity) = current {
        if let Some(local) = world.get::<Transform>(entity) {
            affine = local.compute_affine() * affine;
        }
        current = world.get::<ChildOf>(entity).map(ChildOf::parent);
    }
    affine
}

fn flat_parent_affine(world: &World, entity: Entity) -> Affine3A {
    world
        .get::<ChildOf>(entity)
        .map_or(Affine3A::IDENTITY, |child_of| {
            flat_affine(world, child_of.parent())
        })
}

/// [`flat_affine`] of an entity that is somewhere: windows, resources and UI have no `Transform`.
fn flat_placed_affine(world: &World, entity: Entity) -> Result<Affine3A, PositionError> {
    let entity_ref = world
        .get_entity(entity)
        .map_err(|_| PositionError::NoEntity(entity))?;
    if !entity_ref.contains::<Transform>() {
        return Err(PositionError::NoTransform(entity));
    }
    Ok(flat_affine(world, entity))
}

fn flat_position(world: &World, entity: Entity) -> Result<FramePosition, PositionError> {
    let affine = flat_placed_affine(world, entity)?;
    Ok(FramePosition {
        frame: None,
        position: affine.translation.as_dvec3(),
    })
}

fn flat_set_position(
    world: &mut World,
    entity: Entity,
    position: DVec3,
) -> Result<FramePosition, PositionError> {
    if world.get_entity(entity).is_err() {
        return Err(PositionError::NoEntity(entity));
    }
    let local = flat_parent_affine(world, entity)
        .inverse()
        .transform_point3(position.as_vec3());
    write_translation(world, entity, local);
    flat_position(world, entity)
}

fn flat_pose(world: &World, entity: Entity) -> Result<(DVec3, DQuat), PositionError> {
    let (_, rotation, translation) =
        flat_placed_affine(world, entity)?.to_scale_rotation_translation();
    Ok((translation.as_dvec3(), rotation.as_dquat().normalize()))
}

fn flat_set_pose(
    world: &mut World,
    entity: Entity,
    position: DVec3,
    rotation: DQuat,
) -> Result<(), PositionError> {
    flat_set_position(world, entity, position)?;
    let (_, parent_rotation, _) = flat_parent_affine(world, entity).to_scale_rotation_translation();
    if let Some(mut transform) = world.get_mut::<Transform>(entity) {
        transform.rotation = (parent_rotation.inverse() * rotation.as_quat()).normalize();
    }
    Ok(())
}

fn flat_root_frame_pose(world: &mut World, entity: Entity) -> (Option<Entity>, DVec3, DQuat) {
    let (position, rotation) = flat_pose(world, entity).unwrap_or((DVec3::ZERO, DQuat::IDENTITY));
    (None, position, rotation)
}

fn flat_placement_root(_: &mut World) -> Result<Option<Entity>, String> {
    Ok(None)
}

/// With `Some(frame)` the position is local to that parent. No flat function returns a frame, so
/// callers that pass one on pass `None`.
fn flat_place_in_frame(world: &mut World, entity: Entity, frame: Option<Entity>, position: DVec3) {
    set_parent(world, entity, frame);
    write_translation(world, entity, position.as_vec3());
}

fn flat_is_position_half(_: TypeId, _: &str) -> bool {
    false
}

/// Parents or unparents an existing entity, touching `ChildOf` only when it changes. For
/// backends.
pub fn set_parent(world: &mut World, entity: Entity, parent: Option<Entity>) {
    if world.get::<ChildOf>(entity).map(ChildOf::parent) == parent {
        return;
    }
    let mut entity_mut = world.entity_mut(entity);
    match parent {
        Some(parent) => entity_mut.insert(ChildOf(parent)),
        None => entity_mut.remove::<ChildOf>(),
    };
}

/// Writes an existing entity's local translation, inserting a `Transform` when it has none and
/// touching the one it has only when it changes. For backends.
pub fn write_translation(world: &mut World, entity: Entity, translation: Vec3) {
    let mut entity_mut = world.entity_mut(entity);
    match entity_mut.get_mut::<Transform>() {
        Some(mut transform) => {
            if transform.translation != translation {
                transform.translation = translation;
            }
        }
        None => {
            entity_mut.insert(Transform::from_translation(translation));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_position_composes_the_parent_chain() {
        let mut world = World::new();
        let parent = world
            .spawn(Transform::from_xyz(10.0, 0.0, 0.0).with_scale(Vec3::splat(2.0)))
            .id();
        let child = world
            .spawn((Transform::from_xyz(1.0, 2.0, 3.0), ChildOf(parent)))
            .id();
        let found = position(&world, child).unwrap();
        assert_eq!(found.frame, None);
        assert!(found.position.abs_diff_eq(DVec3::new(12.0, 4.0, 6.0), 1e-6));
    }

    #[test]
    fn flat_position_takes_an_ancestor_without_a_transform_as_the_identity() {
        let mut world = World::new();
        let folder = world.spawn(Name::new("folder")).id();
        let child = world
            .spawn((Transform::from_xyz(1.0, 2.0, 3.0), ChildOf(folder)))
            .id();
        assert_eq!(
            position(&world, child).unwrap().position,
            DVec3::new(1.0, 2.0, 3.0)
        );
        assert_eq!(
            position(&world, folder),
            Err(PositionError::NoTransform(folder))
        );
    }

    #[test]
    fn flat_set_position_writes_the_local_translation() {
        let mut world = World::new();
        let parent = world
            .spawn(Transform::from_xyz(10.0, 0.0, 0.0).with_rotation(Quat::from_rotation_y(1.0)))
            .id();
        let child = world.spawn((Transform::default(), ChildOf(parent))).id();
        let target = DVec3::new(-4.0, 5.0, 6.0);
        set_position(&mut world, child, target).unwrap();
        assert!(
            position(&world, child)
                .unwrap()
                .position
                .abs_diff_eq(target, 1e-5)
        );
    }

    #[test]
    fn flat_set_pose_round_trips_under_a_rotated_parent() {
        let mut world = World::new();
        let parent = world
            .spawn(Transform::from_rotation(Quat::from_rotation_x(0.7)))
            .id();
        let child = world.spawn((Transform::default(), ChildOf(parent))).id();
        let rotation = DQuat::from_rotation_y(0.3);
        set_pose(&mut world, child, DVec3::new(1.0, 2.0, 3.0), rotation).unwrap();
        let (position, found) = pose(&world, child).unwrap();
        assert!(position.abs_diff_eq(DVec3::new(1.0, 2.0, 3.0), 1e-5));
        assert!(
            found.abs_diff_eq(rotation, 1e-5),
            "{found} is not {rotation}"
        );
    }

    #[test]
    fn a_missing_entity_is_an_error() {
        let mut world = World::new();
        let gone = world.spawn_empty().id();
        world.despawn(gone);
        let missing = PositionError::NoEntity(gone);
        assert_eq!(position(&world, gone), Err(missing));
        assert_eq!(set_position(&mut world, gone, DVec3::ZERO), Err(missing));
        assert_eq!(
            set_pose(&mut world, gone, DVec3::ZERO, DQuat::IDENTITY),
            Err(missing)
        );
    }

    #[test]
    fn flat_place_in_frame_unparents_and_places() {
        let mut world = World::new();
        let parent = world.spawn(Transform::from_xyz(5.0, 0.0, 0.0)).id();
        let turned = Transform::from_rotation(Quat::from_rotation_y(1.0));
        let entity = world.spawn((turned, ChildOf(parent))).id();
        place_in_frame(&mut world, entity, None, DVec3::new(1.0, 2.0, 3.0));
        assert!(world.get::<ChildOf>(entity).is_none());
        assert_eq!(
            *world.get::<Transform>(entity).unwrap(),
            turned.with_translation(Vec3::new(1.0, 2.0, 3.0))
        );
    }

    #[test]
    fn placing_where_it_already_is_changes_nothing() {
        let mut world = World::new();
        let entity = world.spawn(Transform::from_xyz(1.0, 2.0, 3.0)).id();
        let changes = |world: &mut World, position| {
            world.clear_trackers();
            place_in_frame(world, entity, None, position);
            world
                .entity(entity)
                .get_ref::<Transform>()
                .unwrap()
                .is_changed()
        };
        assert!(!changes(&mut world, DVec3::new(1.0, 2.0, 3.0)));
        assert!(changes(&mut world, DVec3::new(1.0, 2.0, 4.0)));
    }

    #[test]
    fn the_identity_render_frame_changes_nothing() {
        let frame = RenderFrame::IDENTITY;
        assert_eq!(
            frame.render_point(DVec3::new(1.0, 2.0, 3.0)),
            Vec3::new(1.0, 2.0, 3.0)
        );
        assert_eq!(frame.direction_to_render(DVec3::Y), Some(Dir3::Y));
        assert_eq!(CurrentRenderFrame::default().0, Some(RenderFrame::IDENTITY));
    }

    #[test]
    fn flat_has_no_placement_root_and_no_position_halves() {
        let mut world = World::new();
        assert_eq!(placement_root(&mut world), Ok(None));
        assert!(!is_position_half(
            &world,
            TypeId::of::<Transform>(),
            "translation"
        ));
    }
}
