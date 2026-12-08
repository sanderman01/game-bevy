//! A hook for placing the window where the app cannot do it itself.

use std::sync::Arc;

use bevy::prelude::*;

/// Where a windowed window should go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placement {
    /// The monitor's connector name.
    pub monitor: String,
    /// The monitor's top-left on the desktop, physical pixels.
    pub monitor_position: IVec2,
    /// Physical pixels.
    pub monitor_size: UVec2,
    /// The window's top-left relative to the monitor's; `None` centres it.
    pub position: Option<IVec2>,
}

/// Places the primary window on platforms where a client cannot (Wayland), for example through
/// the compositor's scripting interface. Insert it and windowed requests use it instead of the
/// borderless round trip, which some compositors undo. It may act asynchronously: the display
/// core waits for the window to arrive and reports it if it does not.
#[derive(Resource, Clone)]
pub struct WindowPlacer(Arc<dyn Fn(&Placement) + Send + Sync>);

impl WindowPlacer {
    pub fn new(place: impl Fn(&Placement) + Send + Sync + 'static) -> Self {
        Self(Arc::new(place))
    }

    pub fn place(&self, placement: &Placement) {
        (self.0)(placement);
    }
}
