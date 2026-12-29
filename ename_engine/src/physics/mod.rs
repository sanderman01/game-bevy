//! Physics integration: avian3d, and colliders from glTF files.

mod gltf_colliders;

use avian3d::PhysicsPlugins;
use bevy::prelude::*;

pub use gltf_colliders::{COLLIDER_NODE_PREFIX, GltfColliderShape};

/// Adds avian3d, and turns glTF `COL_` nodes into colliders as their scenes spawn. A world with
/// big_space grids also needs `ename_big_space::physics::GridPhysicsPlugin`.
///
/// Needs no rendering or gizmos, so headless tests can use it as is. avian's
/// `PhysicsDebugPlugin` is a separate member of [`EnginePlugins`](crate::EnginePlugins).
pub struct PhysicsIntegrationPlugin;

impl Plugin for PhysicsIntegrationPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(PhysicsPlugins::default())
            .register_type::<GltfColliderShape>()
            .add_observer(gltf_colliders::build_gltf_colliders);
    }
}
