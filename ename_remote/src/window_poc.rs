//! PROOF OF CONCEPT, not for merging: `ENAME_POC_WINDOW` launch options for the primary window,
//! to find out what the window manager honours. See `WINDOW_CONTROL_PLAN.md`.
//!
//! `ENAME_POC_WINDOW=key=value,...` with keys `focused=0|1`, `level=bottom|normal|top`,
//! `pos=X:Y`, `size=WxH`, `mode=windowed|borderless|fullscreen`, `monitor=<name>`,
//! `at_create=0|1` (set `mode` with `MonitorSelection::Index(0)` before the window exists instead
//! of after the monitors are known), `then_windowed=<frames>` (switch back to windowed after
//! that many frames once the mode is applied). It logs what the window ended up as.

use bevy::{
    prelude::*,
    window::{
        Monitor, MonitorSelection, OnMonitor, PrimaryWindow, VideoModeSelection, WindowLevel,
        WindowMode, WindowPosition,
    },
};

pub(crate) struct WindowPocPlugin;

#[derive(Resource, Default, Debug)]
struct Poc {
    mode: Option<String>,
    monitor: Option<String>,
    size: Option<UVec2>,
    then_windowed: Option<u32>,
    applied_at: Option<u32>,
    frame: u32,
    last_report: f32,
    frames_since_report: u32,
    stress_period: Option<u32>,
    stress_step: usize,
}

/// `stress=P`: every P frames, the next of these. Monitor names are this machine's.
const STRESS: &[(&str, Option<&str>, UVec2)] = &[
    ("borderless", Some("DP-1"), UVec2::ZERO),
    ("windowed", None, UVec2::new(1600, 900)),
    ("borderless", Some("HDMI-A-2"), UVec2::ZERO),
    ("windowed", None, UVec2::new(1280, 720)),
    ("windowed", None, UVec2::new(1360, 710)),
    ("fullscreen", Some("DP-1"), UVec2::ZERO),
    ("windowed", None, UVec2::new(1024, 600)),
    ("borderless", Some("DP-1"), UVec2::ZERO),
    ("borderless", Some("HDMI-A-2"), UVec2::ZERO),
    ("windowed", None, UVec2::new(1920, 1080)),
];

impl Plugin for WindowPocPlugin {
    fn build(&self, app: &mut App) {
        let Ok(text) = std::env::var("ENAME_POC_WINDOW") else {
            return;
        };
        let mut poc = Poc::default();
        let mut at_create = false;
        let world = app.world_mut();
        let mut query = world.query_filtered::<&mut Window, With<PrimaryWindow>>();
        let mut window = query.single_mut(world).expect("a primary window");
        for pair in text.split(',').filter(|pair| !pair.is_empty()) {
            let Some((key, value)) = pair.split_once('=') else {
                warn!("poc: no '=' in {pair}");
                continue;
            };
            match key {
                "focused" => window.focused = value == "1",
                "level" => {
                    window.window_level = match value {
                        "bottom" => WindowLevel::AlwaysOnBottom,
                        "top" => WindowLevel::AlwaysOnTop,
                        _ => WindowLevel::Normal,
                    }
                }
                "pos" => {
                    let (x, y) = value.split_once(':').expect("pos=X:Y");
                    window.position =
                        WindowPosition::At(IVec2::new(x.parse().unwrap(), y.parse().unwrap()));
                }
                "size" => {
                    let (w, h) = value.split_once('x').expect("size=WxH");
                    let size = UVec2::new(w.parse().unwrap(), h.parse().unwrap());
                    window.resolution.set_physical_resolution(size.x, size.y);
                    poc.size = Some(size);
                }
                "mode" => poc.mode = Some(value.into()),
                "monitor" => poc.monitor = Some(value.into()),
                "at_create" => at_create = value == "1",
                "then_windowed" => poc.then_windowed = value.parse().ok(),
                "stress" => poc.stress_period = value.parse().ok(),
                _ => warn!("poc: unknown key {key}"),
            }
        }
        if at_create && let Some(mode) = &poc.mode {
            window.mode = mode_for(mode, MonitorSelection::Index(0));
            poc.mode = None;
        }
        info!("poc: launch options {poc:?}, window {:?}", window.mode);
        app.insert_resource(poc)
            .add_systems(Update, (apply_deferred_mode, stress, report).chain());
    }
}

fn stress(
    mut poc: ResMut<Poc>,
    mut window: Single<&mut Window, With<PrimaryWindow>>,
    monitors: Query<(Entity, &Monitor)>,
) {
    let Some(period) = poc.stress_period else {
        return;
    };
    if monitors.is_empty() || !poc.frame.is_multiple_of(period) {
        return;
    }
    let (mode, monitor, size) = STRESS[poc.stress_step % STRESS.len()];
    poc.stress_step += 1;
    let selection = monitor
        .and_then(|name| {
            monitors
                .iter()
                .find(|(_, m)| m.name.as_deref() == Some(name))
        })
        .map_or(MonitorSelection::Current, |(entity, _)| {
            MonitorSelection::Entity(entity)
        });
    window.mode = mode_for(mode, selection);
    if size != UVec2::ZERO {
        window.resolution.set_physical_resolution(size.x, size.y);
    }
    info!(
        "poc: stress step {} {mode} {monitor:?} {size}",
        poc.stress_step
    );
}

fn mode_for(mode: &str, monitor: MonitorSelection) -> WindowMode {
    match mode {
        "borderless" => WindowMode::BorderlessFullscreen(monitor),
        "fullscreen" => WindowMode::Fullscreen(monitor, VideoModeSelection::Current),
        _ => WindowMode::Windowed,
    }
}

/// Applies `mode`/`monitor` once the monitors exist, which is after the window is created.
fn apply_deferred_mode(
    mut poc: ResMut<Poc>,
    mut window: Single<&mut Window, With<PrimaryWindow>>,
    monitors: Query<(Entity, &Monitor)>,
) {
    poc.frame += 1;
    if poc.applied_at.is_none() && (poc.mode.is_some() || poc.monitor.is_some()) {
        if monitors.is_empty() {
            return;
        }
        let selection = match &poc.monitor {
            Some(name) => match monitors
                .iter()
                .find(|(_, m)| m.name.as_deref() == Some(name))
            {
                Some((entity, _)) => MonitorSelection::Entity(entity),
                None => {
                    warn!("poc: no monitor named {name}");
                    MonitorSelection::Current
                }
            },
            None => MonitorSelection::Current,
        };
        match poc.mode.as_deref() {
            Some(mode) => window.mode = mode_for(mode, selection),
            None => window.position = WindowPosition::Centered(selection),
        }
        info!(
            "poc: frame {} applied mode {:?} position {:?}",
            poc.frame, window.mode, window.position
        );
        poc.applied_at = Some(poc.frame);
    }
    if let (Some(at), Some(delay)) = (poc.applied_at, poc.then_windowed)
        && poc.frame == at + delay
    {
        window.mode = WindowMode::Windowed;
        if let Some(size) = poc.size {
            window.resolution.set_physical_resolution(size.x, size.y);
        }
        info!("poc: frame {} back to windowed", poc.frame);
    }
}

/// Every 2 s: the frame rate and where the window is, so an occluded or unfocused window that
/// stops presenting shows up.
fn report(
    mut poc: ResMut<Poc>,
    time: Res<Time<Real>>,
    window: Single<(&Window, Option<&OnMonitor>), With<PrimaryWindow>>,
    monitors: Query<&Monitor>,
) {
    poc.frames_since_report += 1;
    let now = time.elapsed_secs();
    if now - poc.last_report < 2.0 {
        return;
    }
    let (window, on_monitor) = *window;
    let monitor = on_monitor
        .and_then(|on| monitors.get(on.0).ok())
        .and_then(|m| m.name.clone());
    info!(
        "poc: {:.1} fps, size {}, position {:?}, mode {:?}, focused {}, monitor {monitor:?}",
        poc.frames_since_report as f32 / (now - poc.last_report),
        window.resolution.physical_size(),
        window.position,
        window.mode,
        window.focused,
    );
    poc.last_report = now;
    poc.frames_since_report = 0;
}
