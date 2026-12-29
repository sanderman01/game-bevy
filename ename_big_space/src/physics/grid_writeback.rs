//! Physics transform compatibility for big_space grids.
//!
//! Replaces avian3d's built-in `position_to_transform` functionality to allow
//! Rigidbody entities as children inside a big_space grid, and gracefully
//! dealing with grid cell transitions and shifts in global transform.
//!
//! Same class of problem as the editor's gizmo grid anchor, and the same shape of fix: read
//! the offset big_space applied and put it through to the value that is out of date.
//!
//! For a body directly under a grid, the offset is against the `GlobalTransform`
//! [`super::grid_propagate`] set before the step, so it is exactly this tick's motion; it is
//! turned into the grid's axes, and the rotation made relative to the grid's. A body under any
//! other parent is placed in that parent's frame, as avian does: from the parent's `Position` and
//! `Rotation` if it is a body, else from its `GlobalTransform`, with its scale.
//!
//! Static bodies are never written. Physics does not move them, so their `Transform` is the source
//! of truth: avian's `transform_to_position` copies each `GlobalTransform` change (at spawn, a
//! `Transform` edit, an origin shift) into `Position` and `Rotation`. Writing that back would be a
//! round trip at best, and under a turned parent it applied the parent's rotation again every
//! tick. A `Position` set directly on a static body is therefore not written back either: move a
//! static body by its `Transform`.

use avian3d::prelude::{Position, RigidBody, Rotation};
use bevy::prelude::*;
use big_space::prelude::Grid;

/// avian's own `position_to_transform` filter.
type StepMoved = Or<(Changed<Position>, Changed<Rotation>)>;

type Body = (
    &'static RigidBody,
    &'static mut Transform,
    &'static Position,
    &'static Rotation,
    &'static GlobalTransform,
    Option<&'static ChildOf>,
);

/// A body's parent. Its `GlobalTransform` is optional: a root grid has none.
type Parent = (
    Option<&'static Grid>,
    Option<&'static GlobalTransform>,
    Option<&'static Position>,
    Option<&'static Rotation>,
);

pub(crate) fn physics_position_to_transform(
    mut bodies: Query<Body, StepMoved>,
    parents: Query<Parent>,
) {
    for (body, mut transform, position, rotation, global_transform, child_of) in &mut bodies {
        if body.is_static() {
            continue;
        }
        let parent = child_of.and_then(|child_of| parents.get(child_of.parent()).ok());
        let (translation, local_rotation) = match parent {
            Some((Some(grid), ..)) => {
                let frame = grid.local_floating_origin().grid_transform();
                let (_, frame_rotation, _) = frame.to_scale_rotation_translation();
                let offset = (position.0 - global_transform.translation()).as_dvec3();
                (
                    transform.translation + (frame.matrix3.inverse() * offset).as_vec3(),
                    (frame_rotation.inverse() * rotation.0.as_dquat()).as_quat(),
                )
            }
            Some((None, Some(parent_global), parent_position, parent_rotation)) => {
                let (scale, global_rotation, global_translation) =
                    parent_global.to_scale_rotation_translation();
                let parent_frame = Transform {
                    translation: parent_position.map_or(global_translation, |position| position.0),
                    rotation: parent_rotation.map_or(global_rotation, |rotation| rotation.0),
                    scale,
                };
                let local = GlobalTransform::from(
                    Transform::from_translation(position.0).with_rotation(rotation.0),
                )
                .reparented_to(&GlobalTransform::from(parent_frame));
                (local.translation, local.rotation)
            }
            // A parent without a pose to place the body in.
            Some((None, None, ..)) => (
                transform.translation + position.0 - global_transform.translation(),
                rotation.0,
            ),
            None => (position.0, rotation.0),
        };
        // Compared first: a needless write would make `grid_propagate` recompute the body.
        transform.set_if_neq(Transform {
            translation,
            rotation: local_rotation,
            ..*transform
        });
    }
}
