//! Bevy recomputes a camera's target size when its projection changes or its window or image
//! resizes, not when it gets a new `RenderTarget`. A camera moved to a target of another size
//! keeps the old size: its view is shaped for it, and since views of one target share a depth
//! texture sized from one of them, a stale size on either breaks the other's depth prepass.
//! The editor moves the Main Camera between the Game View's image and the window.

use bevy::{
    camera::{CameraUpdateSystems, RenderTarget},
    prelude::*,
};

/// Recomputes the size of every camera whose `RenderTarget` changed.
pub struct CameraRetargetPlugin;

impl Plugin for CameraRetargetPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(PostUpdate, resize_retargeted.before(CameraUpdateSystems));
    }
}

/// A changed projection is what makes Bevy's camera system read the target's size again.
fn resize_retargeted(mut cameras: Query<&mut Projection, Changed<RenderTarget>>) {
    for mut projection in &mut cameras {
        projection.set_changed();
    }
}

#[cfg(test)]
mod tests {
    use bevy::window::WindowRef;

    use super::*;

    /// How many projections changed since the last frame, counted after [`resize_retargeted`].
    #[derive(Resource, Default)]
    struct Changes(usize);

    fn count(cameras: Query<(), Changed<Projection>>, mut changes: ResMut<Changes>) {
        changes.0 = cameras.iter().count();
    }

    /// A new target marks the projection changed; an untouched camera stays as it was.
    #[test]
    fn a_new_target_marks_the_projection_changed() {
        let mut app = App::new();
        app.init_resource::<Changes>()
            .add_systems(Update, (resize_retargeted, count).chain());
        let moved = app
            .world_mut()
            .spawn((Projection::default(), RenderTarget::default()))
            .id();
        app.world_mut()
            .spawn((Projection::default(), RenderTarget::default()));
        app.update();
        assert_eq!(app.world().resource::<Changes>().0, 2, "both were added");

        app.update();
        assert_eq!(app.world().resource::<Changes>().0, 0);

        *app.world_mut().get_mut::<RenderTarget>(moved).unwrap() =
            RenderTarget::Window(WindowRef::Entity(Entity::PLACEHOLDER));
        app.update();
        assert_eq!(app.world().resource::<Changes>().0, 1);
    }
}
