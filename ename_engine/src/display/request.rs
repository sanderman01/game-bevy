//! What a caller asks of the window, and what could not be done.

use bevy::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// How the window covers its monitor.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, Reflect,
)]
#[serde(rename_all = "snake_case")]
pub enum DisplayMode {
    /// A decorated window of a chosen size.
    #[default]
    Windowed,
    /// A borderless window covering the whole monitor at its current video mode.
    Borderless,
    /// Exclusive fullscreen at a chosen video mode. Where the platform has none (Wayland), the
    /// window goes borderless and the request reports [`Unhonoured::ExclusiveUnsupported`].
    Fullscreen,
}

impl DisplayMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Windowed => "windowed",
            Self::Borderless => "borderless",
            Self::Fullscreen => "fullscreen",
        }
    }

    /// `windowed`, `borderless` or `fullscreen`.
    pub fn parse(text: &str) -> Option<Self> {
        [Self::Windowed, Self::Borderless, Self::Fullscreen]
            .into_iter()
            .find(|mode| mode.as_str() == text)
    }
}

/// What the primary window should become. Insert or change this resource and the display core
/// applies it over the next frames, then reports the outcome in
/// [`DisplayState`](super::DisplayState).
///
/// A settings menu writes all fields from its choices; agent tools write it through
/// `window.set`. Nothing happens until the resource exists, so a game that never inserts it
/// keeps the window the platform gave it.
#[derive(Resource, Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DisplayRequest {
    pub mode: DisplayMode,
    /// The monitor: a connector name from [`DisplayOptions`](super::DisplayOptions) such as
    /// `DP-1`, `primary`, or `largest` (most pixels). `None` keeps the current monitor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monitor: Option<String>,
    /// Physical pixels. Windowed: the window's inner size. Fullscreen: the video mode. Not used
    /// for borderless, which always covers the monitor. `None` keeps the current size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<[u32; 2]>")]
    pub size: Option<UVec2>,
    /// Windowed only: the window's top-left in physical pixels, relative to the monitor's
    /// top-left. `None` centres it when the monitor changes and leaves it otherwise. Not
    /// possible on Wayland.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<[i32; 2]>")]
    pub position: Option<IVec2>,
}

/// A part of a [`DisplayRequest`] that did not take effect, and why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Unhonoured {
    /// No monitor matches the requested name; the window stayed on its monitor.
    MonitorUnknown { requested: String },
    /// The platform cannot place windows (Wayland); the compositor chose the position.
    PositionUnsupported,
    /// No exclusive fullscreen on this platform (Wayland); the window went borderless instead.
    ExclusiveUnsupported,
    /// The monitor has no video mode of the requested size; fullscreen kept the current mode.
    VideoModeUnavailable {
        #[schemars(with = "[u32; 2]")]
        requested: UVec2,
    },
    /// Borderless always covers the monitor, so the requested size was not used.
    SizeIgnored {
        #[schemars(with = "[u32; 2]")]
        requested: UVec2,
    },
    /// The window manager gave a different size, usually because the window did not fit the
    /// monitor's work area.
    SizeClamped {
        #[schemars(with = "[u32; 2]")]
        requested: UVec2,
        #[schemars(with = "[u32; 2]")]
        actual: UVec2,
    },
    /// The window did not end up on the requested monitor.
    MonitorNotReached {
        requested: String,
        actual: Option<String>,
    },
}
