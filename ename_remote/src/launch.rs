//! The launcher's window and debug switch options, read from `ENAME_*` variables at startup.
//!
//! Agent-facing like `ENAME_BRP_PORT`, so they live here and a shipping build never reads them.
//! The engine does the work: window options become a
//! [`DisplayRequest`](ename_engine::display::DisplayRequest), debug values become
//! [`DebugSwitchLaunchValues`](ename_engine::debug_switch::DebugSwitchLaunchValues).
//!
//! | Variable | Value |
//! | --- | --- |
//! | `ENAME_WINDOW_MODE` | `windowed`, `borderless` or `fullscreen` |
//! | `ENAME_WINDOW_MONITOR` | a monitor name such as `DP-1`, `primary` or `largest` |
//! | `ENAME_WINDOW_SIZE` | `WIDTHxHEIGHT`, physical pixels |
//! | `ENAME_WINDOW_POSITION` | `X,Y`, physical pixels from the monitor's top-left |
//! | `ENAME_DEBUG` | a JSON object of debug switch name to value |

use std::collections::BTreeMap;

use bevy::prelude::*;
use ename_engine::{
    debug_switch::{DebugSwitchLaunchValues, DebugSwitchValue},
    display::{DisplayMode, DisplayRequest},
};

pub const WINDOW_MODE_VAR: &str = "ENAME_WINDOW_MODE";
pub const WINDOW_MONITOR_VAR: &str = "ENAME_WINDOW_MONITOR";
pub const WINDOW_SIZE_VAR: &str = "ENAME_WINDOW_SIZE";
pub const WINDOW_POSITION_VAR: &str = "ENAME_WINDOW_POSITION";
pub const DEBUG_VAR: &str = "ENAME_DEBUG";

pub(crate) struct LaunchOptionsPlugin;

impl Plugin for LaunchOptionsPlugin {
    fn build(&self, app: &mut App) {
        let var = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
        match display_request(
            var(WINDOW_MODE_VAR).as_deref(),
            var(WINDOW_MONITOR_VAR),
            var(WINDOW_SIZE_VAR).as_deref(),
            var(WINDOW_POSITION_VAR).as_deref(),
        ) {
            Ok(Some(request)) => {
                info!("launch window options: {request:?}");
                app.insert_resource(request);
            }
            Ok(None) => {}
            Err(message) => error!("{message}; keeping the window as the platform opens it"),
        }
        if let Some(text) = var(DEBUG_VAR) {
            match serde_json::from_str::<BTreeMap<String, DebugSwitchValue>>(&text) {
                Ok(values) => {
                    app.insert_resource(DebugSwitchLaunchValues(values));
                }
                Err(err) => error!(
                    "{DEBUG_VAR} must be a JSON object of debug switch name to value, such as \
                     {{\"editor.ui_hidden\": true}}: {err}"
                ),
            }
        }
    }
}

/// The request the window variables describe, `None` when none is set.
fn display_request(
    mode: Option<&str>,
    monitor: Option<String>,
    size: Option<&str>,
    position: Option<&str>,
) -> Result<Option<DisplayRequest>, String> {
    if mode.is_none() && monitor.is_none() && size.is_none() && position.is_none() {
        return Ok(None);
    }
    let mode = match mode {
        None => DisplayMode::Windowed,
        Some(text) => DisplayMode::parse(text).ok_or_else(|| {
            format!("{WINDOW_MODE_VAR} must be windowed, borderless or fullscreen, not {text:?}")
        })?,
    };
    let size = size
        .map(|text| {
            parse_size(text).ok_or_else(|| {
                format!(
                    "{WINDOW_SIZE_VAR} must be WIDTHxHEIGHT in physical pixels, both above 0, \
                     not {text:?}"
                )
            })
        })
        .transpose()?;
    let position = position
        .map(|text| {
            parse_position(text)
                .ok_or_else(|| format!("{WINDOW_POSITION_VAR} must be X,Y, not {text:?}"))
        })
        .transpose()?;
    Ok(Some(DisplayRequest {
        mode,
        monitor,
        size,
        position,
    }))
}

/// `1280x800`, both above 0.
fn parse_size(text: &str) -> Option<UVec2> {
    let (width, height) = text.trim().split_once(['x', 'X'])?;
    let width: u32 = width.trim().parse().ok()?;
    let height: u32 = height.trim().parse().ok()?;
    (width > 0 && height > 0).then_some(UVec2::new(width, height))
}

/// `100,-20`.
fn parse_position(text: &str) -> Option<IVec2> {
    let (x, y) = text.trim().split_once(',')?;
    Some(IVec2::new(x.trim().parse().ok()?, y.trim().parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_width_by_height() {
        assert_eq!(parse_size("1280x800"), Some(UVec2::new(1280, 800)));
        assert_eq!(parse_size(" 1000X700 "), Some(UVec2::new(1000, 700)));
        for bad in ["0x5", "1280", "ax800", "1280x", "-1x5", ""] {
            assert_eq!(parse_size(bad), None, "{bad}");
        }
    }

    #[test]
    fn variables_become_a_request() {
        assert_eq!(display_request(None, None, None, None), Ok(None));
        assert_eq!(
            display_request(None, None, Some("1600x900"), None),
            Ok(Some(DisplayRequest {
                size: Some(UVec2::new(1600, 900)),
                ..default()
            }))
        );
        assert_eq!(
            display_request(Some("borderless"), Some("DP-1".into()), None, Some("0,-5")),
            Ok(Some(DisplayRequest {
                mode: DisplayMode::Borderless,
                monitor: Some("DP-1".into()),
                size: None,
                position: Some(IVec2::new(0, -5)),
            }))
        );
        assert!(display_request(Some("full"), None, None, None).is_err());
    }
}
