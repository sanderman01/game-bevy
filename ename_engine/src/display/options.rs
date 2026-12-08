//! What the player or an agent can choose from: the monitors and their sizes.

use bevy::{
    prelude::*,
    window::{Monitor, PrimaryMonitor, VideoMode},
};
use schemars::JsonSchema;
use serde::Serialize;

/// Common 16:9 and 16:10 window sizes, largest first. Windowed and borderless cannot rely on a
/// monitor's video modes: Wayland reports only the current one.
const COMMON_SIZES: [UVec2; 12] = [
    UVec2::new(3840, 2160),
    UVec2::new(2560, 1600),
    UVec2::new(2560, 1440),
    UVec2::new(1920, 1200),
    UVec2::new(1920, 1080),
    UVec2::new(1680, 1050),
    UVec2::new(1600, 900),
    UVec2::new(1440, 900),
    UVec2::new(1366, 768),
    UVec2::new(1280, 800),
    UVec2::new(1280, 720),
    UVec2::new(1024, 576),
];

/// The monitors and, per monitor, the sizes a menu can offer. Kept current as monitors come
/// and go.
#[derive(Resource, Clone, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct DisplayOptions {
    pub monitors: Vec<MonitorOption>,
}

/// One monitor, as a menu shows it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct MonitorOption {
    /// The connector name, such as `DP-1`. What [`DisplayRequest::monitor`] takes.
    ///
    /// [`DisplayRequest::monitor`]: super::DisplayRequest::monitor
    pub name: String,
    pub primary: bool,
    /// Top-left on the desktop, physical pixels.
    #[schemars(with = "[i32; 2]")]
    pub position: IVec2,
    /// Physical pixels.
    #[schemars(with = "[u32; 2]")]
    pub size: UVec2,
    pub scale_factor: f64,
    pub refresh_hz: Option<f32>,
    /// Sizes for windowed mode that fit the monitor, largest first.
    #[schemars(with = "Vec<[u32; 2]>")]
    pub window_sizes: Vec<UVec2>,
    /// Video modes for exclusive fullscreen, largest first. Only the current one on Wayland.
    #[schemars(with = "Vec<[u32; 2]>")]
    pub fullscreen_sizes: Vec<UVec2>,
    #[serde(skip)]
    #[schemars(skip)]
    pub(super) video_modes: Vec<VideoMode>,
}

impl MonitorOption {
    pub(super) fn new(monitor: &Monitor, primary: bool) -> Self {
        let size = monitor.physical_size();
        let mut fullscreen_sizes: Vec<UVec2> = monitor
            .video_modes
            .iter()
            .map(|mode| mode.physical_size)
            .collect();
        fullscreen_sizes.sort_by_key(|size| std::cmp::Reverse((size.x * size.y, size.x)));
        fullscreen_sizes.dedup();
        Self {
            name: monitor_name(monitor),
            primary,
            position: monitor.physical_position,
            size,
            scale_factor: monitor.scale_factor,
            refresh_hz: monitor
                .refresh_rate_millihertz
                .map(|millihertz| millihertz as f32 / 1000.0),
            window_sizes: window_sizes(size),
            fullscreen_sizes,
            video_modes: monitor.video_modes.clone(),
        }
    }

    /// The video mode of `size` with the highest refresh rate and bit depth.
    pub(super) fn video_mode(&self, size: UVec2) -> Option<VideoMode> {
        self.video_modes
            .iter()
            .filter(|mode| mode.physical_size == size)
            .max_by_key(|mode| (mode.refresh_rate_millihertz, mode.bit_depth))
            .copied()
    }
}

/// A monitor's name, or its position when the platform gives none.
pub(super) fn monitor_name(monitor: &Monitor) -> String {
    monitor.name.clone().unwrap_or_else(|| {
        format!(
            "{}x{}+{}+{}",
            monitor.physical_width,
            monitor.physical_height,
            monitor.physical_position.x,
            monitor.physical_position.y
        )
    })
}

/// [`COMMON_SIZES`] that fit inside `monitor`, with room for decorations and panels.
fn window_sizes(monitor: UVec2) -> Vec<UVec2> {
    COMMON_SIZES
        .into_iter()
        .filter(|size| size.x < monitor.x && size.y < monitor.y)
        .collect()
}

/// The monitor `choice` names: a connector name, `primary` or `largest`.
pub(super) fn resolve_monitor<'a>(
    choice: &str,
    monitors: &'a [(Entity, MonitorOption)],
) -> Option<&'a (Entity, MonitorOption)> {
    if let Some(found) = monitors.iter().find(|(_, monitor)| monitor.name == choice) {
        return Some(found);
    }
    match choice {
        "primary" => monitors.iter().find(|(_, monitor)| monitor.primary),
        "largest" => monitors
            .iter()
            .max_by_key(|(_, monitor)| monitor.size.x * monitor.size.y),
        _ => None,
    }
}

/// The monitors with their entities, in desktop order (left to right, then top to bottom), so a
/// listing is stable however winit ordered them.
pub(super) fn collect_monitors(
    monitors: &Query<(Entity, &Monitor, Has<PrimaryMonitor>)>,
) -> Vec<(Entity, MonitorOption)> {
    let mut found: Vec<_> = monitors
        .iter()
        .map(|(entity, monitor, primary)| (entity, MonitorOption::new(monitor, primary)))
        .collect();
    found.sort_by_key(|(_, monitor)| (monitor.position.x, monitor.position.y));
    found
}

pub(super) fn update_options(
    monitors: Query<(Entity, &Monitor, Has<PrimaryMonitor>)>,
    mut options: ResMut<DisplayOptions>,
) {
    let monitors = collect_monitors(&monitors)
        .into_iter()
        .map(|(_, monitor)| monitor)
        .collect();
    options.set_if_neq(DisplayOptions { monitors });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn option(name: &str, size: UVec2, primary: bool) -> (Entity, MonitorOption) {
        let monitor = Monitor {
            name: Some(name.into()),
            physical_width: size.x,
            physical_height: size.y,
            physical_position: IVec2::ZERO,
            refresh_rate_millihertz: Some(60_000),
            scale_factor: 1.0,
            video_modes: Vec::new(),
        };
        (Entity::PLACEHOLDER, MonitorOption::new(&monitor, primary))
    }

    #[test]
    fn window_sizes_fit_inside_the_monitor() {
        let sizes = window_sizes(UVec2::new(1360, 768));
        assert_eq!(sizes, [UVec2::new(1280, 720), UVec2::new(1024, 576)]);
        assert!(window_sizes(UVec2::new(2560, 1440)).contains(&UVec2::new(1920, 1080)));
        assert!(!window_sizes(UVec2::new(2560, 1440)).contains(&UVec2::new(2560, 1440)));
    }

    #[test]
    fn monitors_resolve_by_name_primary_and_largest() {
        let monitors = [
            option("HDMI-A-2", UVec2::new(1360, 768), true),
            option("DP-1", UVec2::new(2560, 1440), false),
        ];
        let name = |choice| resolve_monitor(choice, &monitors).map(|(_, m)| m.name.as_str());
        assert_eq!(name("DP-1"), Some("DP-1"));
        assert_eq!(name("primary"), Some("HDMI-A-2"));
        assert_eq!(name("largest"), Some("DP-1"));
        assert_eq!(name("DP-2"), None);
    }
}
