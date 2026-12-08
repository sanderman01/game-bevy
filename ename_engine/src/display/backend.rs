//! Which windowing system the window runs on, which decides what can be asked of it.

use bevy::window::RawHandleWrapper;
use raw_window_handle::RawDisplayHandle;
use schemars::JsonSchema;
use serde::Serialize;

/// The windowing system behind the primary window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Backend {
    /// Not known yet: the window has no handle, or there is no window.
    #[default]
    Unknown,
    Wayland,
    /// X11, including XWayland.
    X11,
    Windows,
    MacOs,
    Web,
    Other,
}

impl Backend {
    pub fn from_handle(handle: &RawHandleWrapper) -> Self {
        match handle.get_display_handle() {
            RawDisplayHandle::Wayland(_) => Self::Wayland,
            RawDisplayHandle::Xlib(_) | RawDisplayHandle::Xcb(_) => Self::X11,
            RawDisplayHandle::Windows(_) => Self::Windows,
            RawDisplayHandle::AppKit(_) => Self::MacOs,
            RawDisplayHandle::Web(_) => Self::Web,
            _ => Self::Other,
        }
    }

    /// Whether the compositor lets a client place its window. Wayland never does.
    pub fn can_position(self) -> bool {
        !matches!(self, Self::Wayland | Self::Web)
    }

    /// Whether exclusive fullscreen exists. winit ignores it on Wayland.
    pub fn has_exclusive_fullscreen(self) -> bool {
        !matches!(self, Self::Wayland | Self::Web)
    }
}
