//! `window.get` and `window.set`.

use bevy::{platform::time::Instant, prelude::*};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    DisplayMode, DisplayOptions, DisplayRequest, DisplayState, apply::Applying,
    options::resolve_monitor,
};
use crate::command::{
    Call, CommandAppExt, CommandError, CommandScope, CommandSpec, JobHandle, Jobs, NoParams,
    OnCancel,
};

const DEFAULT_TIMEOUT_SECONDS: f64 = 10.0;
const MAX_TIMEOUT_SECONDS: f64 = 60.0;

#[derive(Serialize, JsonSchema)]
struct WindowInfo {
    state: DisplayState,
    options: DisplayOptions,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetParams {
    /// "windowed", "borderless" or "fullscreen" (exclusive; borderless on Wayland). Omitted:
    /// the current mode.
    #[serde(default)]
    mode: Option<DisplayMode>,
    /// A monitor name from `window.get` (such as "DP-1"), "primary" or "largest". Omitted: the
    /// current monitor.
    #[serde(default)]
    monitor: Option<String>,
    /// [width, height] in physical pixels: the window's inner size, or the fullscreen video
    /// mode. Omitted: unchanged.
    #[serde(default)]
    size: Option<[u32; 2]>,
    /// Windowed only: [x, y] of the window's top-left relative to the monitor's, physical
    /// pixels. Not possible on Wayland.
    #[serde(default)]
    position: Option<[i32; 2]>,
    /// Real seconds to wait for the window to settle, up to 60. Defaults to 10.
    #[serde(default)]
    timeout_seconds: Option<f64>,
}

pub(super) fn register(app: &mut App) {
    app.register_command(
        CommandSpec::new(
            "window.get",
            "The primary window: backend, mode, size, monitor, position, and the monitors with \
             the window and fullscreen sizes each offers.",
        )
        .scope(CommandScope::Safe)
        .read_only(),
        get,
    )
    .register_job_command(
        CommandSpec::new(
            "window.set",
            "Change the primary window's mode, monitor, size or position, wait until it \
             settles, and return its state with anything the platform did not honour.",
        )
        .scope(CommandScope::Safe),
        set,
    )
    .add_systems(Last, finish_window_set);
}

fn get(In(_): In<Call<NoParams>>, world: &mut World) -> Result<WindowInfo, CommandError> {
    Ok(WindowInfo {
        state: world.resource::<DisplayState>().clone(),
        options: world.resource::<DisplayOptions>().clone(),
    })
}

/// A running `window.set`: done once a request after `after` has completed.
#[derive(Component)]
struct WindowSetWait {
    job: JobHandle<DisplayState>,
    after: u64,
    started: Instant,
    timeout_seconds: f64,
}

fn set(
    In(call): In<Call<SetParams>>,
    world: &mut World,
) -> Result<JobHandle<DisplayState>, CommandError> {
    let params = &call.params;
    let timeout_seconds = params.timeout_seconds.unwrap_or(DEFAULT_TIMEOUT_SECONDS);
    if !(timeout_seconds > 0.0 && timeout_seconds <= MAX_TIMEOUT_SECONDS) {
        return Err(invalid(format!(
            "`timeout_seconds` must be above 0 and at most {MAX_TIMEOUT_SECONDS}"
        )));
    }
    let state = world.resource::<DisplayState>();
    let mode = params.mode.unwrap_or(state.mode);
    let size = params.size.map(UVec2::from);
    if size.is_some_and(|size| size.x == 0 || size.y == 0) {
        return Err(invalid("`size` must be above 0 in both directions"));
    }
    if params.position.is_some() && mode != DisplayMode::Windowed {
        return Err(invalid("`position` applies to windowed mode only"));
    }
    if let Some(monitor) = &params.monitor {
        let options = world.resource::<DisplayOptions>();
        let monitors: Vec<_> = options
            .monitors
            .iter()
            .map(|monitor| (Entity::PLACEHOLDER, monitor.clone()))
            .collect();
        if resolve_monitor(monitor, &monitors).is_none() {
            let names: Vec<_> = options.monitors.iter().map(|m| m.name.as_str()).collect();
            return Err(
                invalid(format!("no monitor `{monitor}`")).with_hint(format!(
                    "Monitors: {}, or \"primary\" or \"largest\".",
                    names.join(", ")
                )),
            );
        }
    }
    let request = DisplayRequest {
        mode,
        monitor: params.monitor.clone(),
        size,
        position: params.position.map(IVec2::from),
    };

    let after = world.resource::<Applying>().started;
    let work = world.spawn_empty().id();
    let job = match call.start_job(world, work, OnCancel::Despawn) {
        Ok(job) => job,
        Err(err) => {
            world.despawn(work);
            return Err(err);
        }
    };
    world.insert_resource(request);
    world.entity_mut(work).insert(WindowSetWait {
        job: job.clone(),
        after,
        started: Instant::now(),
        timeout_seconds,
    });
    Ok(job)
}

fn finish_window_set(
    waits: Query<(Entity, &WindowSetWait)>,
    applying: Res<Applying>,
    state: Res<DisplayState>,
    jobs: Option<ResMut<Jobs>>,
    mut commands: Commands,
) {
    let Some(mut jobs) = jobs else {
        return;
    };
    for (entity, wait) in &waits {
        let result = if applying.completed > wait.after && !state.applying {
            Ok(state.clone())
        } else if wait.started.elapsed().as_secs_f64() > wait.timeout_seconds {
            Err(CommandError::failed(
                "timed_out",
                format!(
                    "the window did not settle within {} s; it is now {:?} at {}",
                    wait.timeout_seconds, state.mode, state.size
                ),
            )
            .with_hint("`window.get` shows where it is now."))
        } else {
            continue;
        };
        jobs.finish(&wait.job, result);
        commands.entity(entity).despawn();
    }
}

fn invalid(message: impl Into<String>) -> CommandError {
    CommandError::invalid("invalid_params", message)
}
