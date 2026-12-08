//! The read-back: what the window is, as opposed to what was asked.

use bevy::{
    prelude::*,
    window::{Monitor, OnMonitor, PrimaryWindow, RawHandleWrapper, WindowMode, WindowPosition},
};
use schemars::JsonSchema;
use serde::Serialize;

use super::{Backend, DisplayMode, DisplayRequest, Unhonoured, options::monitor_name};

/// The primary window as it is now, refreshed every frame, plus the outcome of the last
/// [`DisplayRequest`].
#[derive(Resource, Clone, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct DisplayState {
    pub backend: Backend,
    pub mode: DisplayMode,
    /// Inner size, physical pixels.
    #[schemars(with = "[u32; 2]")]
    pub size: UVec2,
    pub scale_factor: f32,
    /// The monitor the window is on, by connector name.
    pub monitor: Option<String>,
    /// Top-left on the desktop, physical pixels. `None` where the platform does not say
    /// (Wayland) or before the window has moved.
    #[schemars(with = "Option<[i32; 2]>")]
    pub position: Option<IVec2>,
    pub focused: bool,
    /// A request is still being applied.
    pub applying: bool,
    /// The last request picked up.
    pub request: Option<DisplayRequest>,
    /// What the last finished request could not do.
    pub unhonoured: Vec<Unhonoured>,
}

type WindowQuery<'a> = (
    &'a Window,
    Option<&'a OnMonitor>,
    Option<&'a RawHandleWrapper>,
);

pub(super) fn update_state(
    window: Single<WindowQuery, With<PrimaryWindow>>,
    monitors: Query<&Monitor>,
    mut state: ResMut<DisplayState>,
) {
    let (window, on_monitor, handle) = *window;
    let backend = handle.map_or(Backend::Unknown, Backend::from_handle);
    let mode = match window.mode {
        WindowMode::Windowed => DisplayMode::Windowed,
        WindowMode::BorderlessFullscreen(_) => DisplayMode::Borderless,
        WindowMode::Fullscreen(..) => DisplayMode::Fullscreen,
    };
    let position = match window.position {
        WindowPosition::At(position) if backend.can_position() => Some(position),
        _ => None,
    };
    let monitor = on_monitor
        .and_then(|on| monitors.get(on.0).ok())
        .map(monitor_name);
    let next = DisplayState {
        backend,
        mode,
        size: window.resolution.physical_size(),
        scale_factor: window.resolution.scale_factor(),
        monitor,
        position,
        focused: window.focused,
        applying: state.applying,
        request: state.request.clone(),
        unhonoured: state.unhonoured.clone(),
    };
    state.set_if_neq(next);
}
