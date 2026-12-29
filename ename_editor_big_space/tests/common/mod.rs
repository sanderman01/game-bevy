//! What the tests share. The editor camera's own components are private to `ename_editor`, so they
//! are reached as the Inspector reaches them: by reflection.

use bevy::{
    ecs::reflect::ReflectComponent,
    prelude::*,
    reflect::{GetPath, Reflect, TypeRegistry},
};
use ename_editor::EditorCamera;

pub fn editor_camera(app: &mut App) -> Entity {
    app.world_mut()
        .query_filtered::<Entity, With<EditorCamera>>()
        .single(app.world())
        .unwrap()
}

pub fn component<'r>(registry: &'r TypeRegistry, name: &str) -> &'r ReflectComponent {
    registry
        .get_with_short_type_path(name)
        .unwrap_or_else(|| panic!("`{name}` is not registered"))
        .data::<ReflectComponent>()
        .unwrap()
}

/// One field of the component with the short name `name`.
pub fn field<T: Reflect + Copy>(world: &World, entity: Entity, name: &str, path: &str) -> T {
    let registry = world.resource::<AppTypeRegistry>().read();
    let value = component(&registry, name)
        .reflect(world.entity(entity))
        .unwrap();
    *value.path::<T>(path).unwrap()
}

/// The entity the editor camera orbits.
pub fn pivot(world: &World, camera: Entity) -> Entity {
    field(world, camera, "OrbitFocus", "entity")
}

pub fn orbit_distance(world: &World, camera: Entity) -> f32 {
    field(world, camera, "OrbitFocus", "distance")
}
