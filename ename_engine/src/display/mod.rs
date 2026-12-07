//! The game's window and display: keeps cameras in step with their window's size.
//!
//! See `WINDOW_CONTROL_PLAN.md` for what is still to come here.

mod camera_sync;

use bevy::prelude::*;

/// Keeps every camera on a window sized to that window. Part of `EnginePlugins`.
pub struct DisplayPlugin;

impl Plugin for DisplayPlugin {
    fn build(&self, app: &mut App) {
        camera_sync::build(app);
    }
}
