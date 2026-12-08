//! The game's window and display: mode, monitor, size and position of the primary window,
//! applied over the frames the platform needs, with a read-back of what took effect.
//!
//! A settings menu writes [`DisplayRequest`] and reads [`DisplayState`] and [`DisplayOptions`].
//! Agent tools do the same through the `window.get` and `window.set` commands. What each
//! platform honours is in `WINDOW_CONTROL_PLAN.md`; anything a request could not do is listed in
//! [`DisplayState::unhonoured`].
//!
//! Also keeps every camera on a window sized to that window; see `camera_sync`.

mod apply;
mod backend;
mod camera_sync;
mod command;
mod options;
mod placer;
mod request;
mod state;

use bevy::prelude::*;

pub use backend::Backend;
pub use options::{DisplayOptions, MonitorOption};
pub use placer::{Placement, WindowPlacer};
pub use request::{DisplayMode, DisplayRequest, Unhonoured};
pub use state::DisplayState;

/// Where the display core applies requests and refreshes [`DisplayState`], in `Update`.
#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub struct DisplaySystems;

/// The display core and the camera size workaround. Part of `EnginePlugins`.
pub struct DisplayPlugin;

impl Plugin for DisplayPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<apply::Applying>()
            .init_resource::<DisplayState>()
            .init_resource::<DisplayOptions>()
            .add_systems(
                Update,
                (
                    options::update_options,
                    apply::apply_request,
                    state::update_state,
                )
                    .chain()
                    .in_set(DisplaySystems),
            );
        camera_sync::build(app);
        command::register(app);
    }
}
