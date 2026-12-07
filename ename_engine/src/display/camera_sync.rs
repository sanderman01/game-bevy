//! Works around a Bevy 0.20 bug that quits the app when the window changes size.
//!
//! `camera_system` recomputes a camera's target size on `WindowResized`, which arrives only once
//! winit confirms the size, or when that camera itself changes. A camera that changes for its own
//! reason in between, such as the editor's Scene View camera getting a new viewport, reads the
//! newly requested `Window` size while the other cameras on the window keep the old one. Cameras
//! on one window share a main texture, sized by whichever camera comes first, so the depth and
//! colour attachments then differ and wgpu validation stops the app. Seen when switching between
//! fullscreen and windowed, or resizing, a frame or two apart.
//!
//! The fix: whenever a window's size or scale factor changes, mark every camera on it changed
//! before `camera_system` runs, so they all read the same size in the same frame.

use bevy::{
    camera::{CameraUpdateSystems, NormalizedRenderTarget, RenderTarget},
    ecs::entity::{EntityHashMap, EntityHashSet},
    prelude::*,
    window::PrimaryWindow,
};

pub(super) fn build(app: &mut App) {
    app.add_systems(
        PostUpdate,
        mark_cameras_on_resized_windows.before(CameraUpdateSystems),
    );
}

/// A window's physical size and scale factor, the two inputs of a camera's target size.
type WindowSize = (UVec2, f32);

fn mark_cameras_on_resized_windows(
    windows: Query<(Entity, &Window), Changed<Window>>,
    primary_window: Query<Entity, With<PrimaryWindow>>,
    mut last_sizes: Local<EntityHashMap<WindowSize>>,
    mut cameras: Query<(&RenderTarget, &mut Projection), With<Camera>>,
) {
    let mut resized = EntityHashSet::default();
    for (entity, window) in &windows {
        let size = (
            window.resolution.physical_size(),
            window.resolution.scale_factor(),
        );
        if last_sizes.insert(entity, size) != Some(size) {
            resized.insert(entity);
        }
    }
    if resized.is_empty() {
        return;
    }
    let primary_window = primary_window.iter().next();
    for (target, mut projection) in &mut cameras {
        if let Some(NormalizedRenderTarget::Window(window)) = target.normalize(primary_window)
            && resized.contains(&window.entity())
        {
            // `camera_system` recomputes the target size of a camera whose projection changed.
            projection.set_changed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs a first frame, then `change` on the window and a second frame, and says whether the
    /// camera's projection was marked in the second. `App::update` clears change trackers at the
    /// end of a frame, so this compares ticks.
    fn projection_marked_after(change: impl FnOnce(&mut Window)) -> bool {
        let mut app = App::new();
        build(&mut app);
        let window = app
            .world_mut()
            .spawn((Window::default(), PrimaryWindow))
            .id();
        let camera = app
            .world_mut()
            .spawn((
                Camera::default(),
                RenderTarget::default(),
                Projection::default(),
            ))
            .id();
        app.update();

        change(&mut app.world_mut().get_mut::<Window>(window).unwrap());
        let before = app.world_mut().change_tick();
        app.update();
        let world = app.world();
        world
            .entity(camera)
            .get_change_ticks::<Projection>()
            .unwrap()
            .is_changed(before, world.read_change_tick())
    }

    #[test]
    fn a_resize_marks_the_cameras_on_the_window() {
        assert!(projection_marked_after(|window| {
            window.resolution.set_physical_resolution(1024, 600);
        }));
    }

    #[test]
    fn another_window_change_leaves_the_cameras_alone() {
        assert!(!projection_marked_after(|window| {
            window.title = "renamed".into();
        }));
    }
}
