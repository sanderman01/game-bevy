//! avian3d configured to work inside big_space grids.

mod collider_grid_transform;
mod grid_propagate;
mod grid_writeback;

use avian3d::{
    physics_transform::{PhysicsTransformConfig, PhysicsTransformSystems},
    prelude::{Collider, PhysicsSystems, RigidBody},
};
use bevy::prelude::*;

/// Replaces avian3d's transform propagation before the step and its `position_to_transform`
/// writeback after it with grid-aware versions: bodies keep every tick of motion on frames with
/// several fixed ticks, and survive being recentered into another cell.
///
/// Add after [`PhysicsIntegrationPlugin`](ename_engine::physics::PhysicsIntegrationPlugin), whose
/// avian settings it replaces.
pub struct GridPhysicsPlugin;

impl Plugin for GridPhysicsPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(PhysicsTransformConfig {
            // Replaced by grid_propagate::propagate_grid_bodies.
            propagate_before_physics: false,
            transform_to_position: true,
            // Replaced by grid_writeback::physics_position_to_transform.
            position_to_transform: false,
            ..default()
        })
        .add_systems(
            FixedPostUpdate,
            (
                // After avian's own collider propagation, so this one's result stands; before
                // `TransformToPosition`, ahead of collider scale and mass properties.
                (
                    grid_propagate::propagate_grid_bodies,
                    collider_grid_transform::propagate_collider_transforms,
                )
                    .in_set(PhysicsSystems::Prepare)
                    .after(PhysicsTransformSystems::Propagate)
                    .before(PhysicsTransformSystems::TransformToPosition),
                grid_writeback::physics_position_to_transform.after(PhysicsSystems::Writeback),
            ),
        )
        .add_observer(grid_propagate::reseed_nested_global_transform::<Collider>)
        .add_observer(grid_propagate::reseed_nested_global_transform::<RigidBody>)
        .add_observer(collider_grid_transform::mark_ancestors_of_new_collider)
        .add_observer(collider_grid_transform::mark_ancestors_of_reparented)
        .add_observer(collider_grid_transform::restart_detached);
    }
}

#[cfg(test)]
mod tests;
