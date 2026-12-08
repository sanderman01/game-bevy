//! Turns a [`DisplayRequest`] into window changes spread over frames, then reports the outcome.
//!
//! Three things make a one-frame write unreliable, found on KDE Plasma (see
//! `WINDOW_CONTROL_PLAN.md`):
//!
//! - `Monitor` entities appear after the window is created, so a monitor choice waits for them.
//! - Wayland lets no client place its window. Going borderless on a monitor and then windowed
//!   leaves the window on that monitor, so that is how a windowed window changes monitor there.
//! - A size written in the frame the window leaves fullscreen can lose to the compositor
//!   restoring its own geometry. Each change waits until the window holds still.

use std::collections::VecDeque;

use bevy::{
    prelude::*,
    window::{
        Monitor, MonitorSelection, OnMonitor, PrimaryMonitor, PrimaryWindow, RawHandleWrapper,
        VideoModeSelection, WindowMode, WindowMoved, WindowPosition,
    },
};

use super::{
    Backend, DisplayMode, DisplayRequest, DisplayState, Placement, Unhonoured, WindowPlacer,
    options::{MonitorOption, collect_monitors, monitor_name, resolve_monitor},
};

/// Frames a change waits at least before it counts as settled.
const MIN_SETTLE_FRAMES: u32 = 6;
/// Frames the size must hold still to count as settled.
const STABLE_FRAMES: u32 = 6;
/// Frames after which a change counts as settled anyway.
const MAX_SETTLE_FRAMES: u32 = 180;
/// Frames to wait for monitors and the window handle before planning without them.
const MAX_WAIT_FRAMES: u32 = 120;

/// One change to the window, or a wait for it to take effect.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Step {
    Mode(WindowMode),
    Position(WindowPosition),
    Size(UVec2),
    /// Ask the [`WindowPlacer`] to move the window.
    Place(Placement),
    /// Wait until the size holds still and, given a monitor, the window is on it.
    Settle {
        on: Option<Entity>,
    },
    /// Report the size clamped if the window manager gave another one. Under X11 the size is
    /// written once more when the window manager answered with a changed size: KWin bounds the
    /// first resize after a move by the screen the window came from. Not when it answered with
    /// no change: X11 sends no event for that, so `Window` would keep a size the window lacks.
    CheckSize(UVec2),
    /// Report the monitor not reached if the window is not on it.
    CheckMonitor {
        monitor: Entity,
        name: String,
    },
}

/// What the window is now, as far as planning needs it.
pub(super) struct Context<'a> {
    pub(super) backend: Backend,
    pub(super) monitors: &'a [(Entity, MonitorOption)],
    pub(super) current_monitor: Option<Entity>,
    pub(super) windowed: bool,
    /// A [`WindowPlacer`] can place the window where the app cannot.
    pub(super) placer: bool,
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct Plan {
    pub(super) steps: VecDeque<Step>,
    pub(super) unhonoured: Vec<Unhonoured>,
}

/// The steps that take the window from `context` to `request`.
pub(super) fn plan(request: &DisplayRequest, context: &Context) -> Plan {
    let mut plan = Plan::default();
    let target = request.monitor.as_deref().and_then(|choice| {
        let found = resolve_monitor(choice, context.monitors);
        if found.is_none() {
            plan.unhonoured.push(Unhonoured::MonitorUnknown {
                requested: choice.to_owned(),
            });
        }
        found
    });
    let target_entity = target.map(|(entity, _)| *entity);
    let selection = target_entity.map_or(MonitorSelection::Current, MonitorSelection::Entity);
    let moves = target_entity.is_some_and(|entity| context.current_monitor != Some(entity));
    let steps = &mut plan.steps;

    match request.mode {
        DisplayMode::Borderless => {
            if let Some(size) = request.size {
                plan.unhonoured
                    .push(Unhonoured::SizeIgnored { requested: size });
            }
            steps.extend([
                Step::Mode(WindowMode::BorderlessFullscreen(selection)),
                Step::Settle { on: target_entity },
            ]);
        }
        DisplayMode::Fullscreen if !context.backend.has_exclusive_fullscreen() => {
            plan.unhonoured.push(Unhonoured::ExclusiveUnsupported);
            steps.extend([
                Step::Mode(WindowMode::BorderlessFullscreen(selection)),
                Step::Settle { on: target_entity },
            ]);
        }
        DisplayMode::Fullscreen => {
            let monitor = target.or_else(|| {
                context
                    .monitors
                    .iter()
                    .find(|(entity, _)| Some(*entity) == context.current_monitor)
            });
            let video_mode = match request.size {
                None => VideoModeSelection::Current,
                Some(size) => match monitor.and_then(|(_, monitor)| monitor.video_mode(size)) {
                    Some(mode) => VideoModeSelection::Specific(mode),
                    None => {
                        plan.unhonoured
                            .push(Unhonoured::VideoModeUnavailable { requested: size });
                        VideoModeSelection::Current
                    }
                },
            };
            steps.extend([
                Step::Mode(WindowMode::Fullscreen(selection, video_mode)),
                Step::Settle { on: target_entity },
            ]);
        }
        DisplayMode::Windowed if !context.backend.can_position() && context.placer => {
            if !context.windowed {
                steps.extend([Step::Mode(WindowMode::Windowed), Step::Settle { on: None }]);
            }
            let monitor = target.or_else(|| {
                context
                    .monitors
                    .iter()
                    .find(|(entity, _)| Some(*entity) == context.current_monitor)
            });
            let place = monitor
                .filter(|_| {
                    target.is_some() || request.size.is_some() || request.position.is_some()
                })
                .map(|(entity, monitor)| {
                    [
                        Step::Place(Placement {
                            monitor: monitor.name.clone(),
                            monitor_position: monitor.position,
                            monitor_size: monitor.size,
                            position: request.position,
                        }),
                        Step::Settle { on: Some(*entity) },
                    ]
                });
            // Onto the monitor first, so its work area bounds the size; again after the resize,
            // which grows about the window's centre on some compositors.
            if let Some(place) = place.as_ref().filter(|_| request.size.is_some()) {
                steps.extend(place.clone());
            }
            push_size(steps, request.size);
            if let Some(place) = place {
                steps.extend(place);
            }
        }
        DisplayMode::Windowed if !context.backend.can_position() => {
            if request.position.is_some() {
                plan.unhonoured.push(Unhonoured::PositionUnsupported);
            }
            if moves {
                steps.extend([
                    Step::Mode(WindowMode::BorderlessFullscreen(selection)),
                    Step::Settle { on: target_entity },
                ]);
            }
            if moves || !context.windowed {
                steps.extend([Step::Mode(WindowMode::Windowed), Step::Settle { on: None }]);
            }
            push_size(steps, request.size);
        }
        DisplayMode::Windowed => {
            if !context.windowed {
                steps.extend([Step::Mode(WindowMode::Windowed), Step::Settle { on: None }]);
            }
            // Onto the monitor first, so the size is clamped by the right work area. Even when
            // the window says it is there already: at startup that can be wrong.
            if let Some((entity, monitor)) = target {
                steps.extend([
                    Step::Position(WindowPosition::At(monitor.position)),
                    Step::Settle { on: Some(*entity) },
                ]);
            }
            push_size(steps, request.size);
            let base = target
                .or_else(|| {
                    context
                        .monitors
                        .iter()
                        .find(|(entity, _)| Some(*entity) == context.current_monitor)
                })
                .map_or(IVec2::ZERO, |(_, monitor)| monitor.position);
            match request.position {
                Some(offset) => steps.extend([
                    Step::Position(WindowPosition::At(base + offset)),
                    Step::Settle { on: None },
                ]),
                None if target.is_some() => steps.extend([
                    Step::Position(WindowPosition::Centered(selection)),
                    Step::Settle { on: None },
                ]),
                None => {}
            }
        }
    }
    if let Some((entity, monitor)) = target {
        steps.push_back(Step::CheckMonitor {
            monitor: *entity,
            name: monitor.name.clone(),
        });
    }
    plan
}

fn push_size(steps: &mut VecDeque<Step>, size: Option<UVec2>) {
    if let Some(size) = size {
        steps.extend([
            Step::Size(size),
            Step::Settle { on: None },
            Step::CheckSize(size),
        ]);
    }
}

/// The request being applied and how far it got.
#[derive(Resource, Default)]
pub(super) struct Applying {
    /// Requests picked up so far. A caller that saw `started` before writing a request waits
    /// for [`Applying::completed`] to pass it.
    pub(super) started: u64,
    pub(super) completed: u64,
    /// Picked up, waiting for monitors and the window handle before it is planned.
    pending: Option<DisplayRequest>,
    waited: u32,
    steps: VecDeque<Step>,
    settle: Settle,
    /// A position was written and the platform has not reported the window moved since. Where
    /// winit guesses the monitor from the requested position (X11), only the move event says
    /// the window is there.
    awaiting_move: bool,
    unhonoured: Vec<Unhonoured>,
}

#[derive(Default)]
struct Settle {
    frames: u32,
    stable: u32,
    last_size: UVec2,
}

type PrimaryWindowQuery<'a> = (
    Entity,
    &'a mut Window,
    Option<&'a OnMonitor>,
    Option<&'a RawHandleWrapper>,
);

pub(super) fn apply_request(
    request: Option<Res<DisplayRequest>>,
    placer: Option<Res<WindowPlacer>>,
    mut applying: ResMut<Applying>,
    mut state: ResMut<DisplayState>,
    window: Single<PrimaryWindowQuery, With<PrimaryWindow>>,
    monitors: Query<(Entity, &Monitor, Has<PrimaryMonitor>)>,
    mut moved: MessageReader<WindowMoved>,
) {
    let (window_entity, mut window, on_monitor, handle) = window.into_inner();
    if let Some(request) = request.filter(|request| request.is_changed()) {
        applying.started += 1;
        applying.pending = Some(request.clone());
        applying.waited = 0;
        applying.steps.clear();
        applying.unhonoured.clear();
        state.applying = true;
        state.request = Some(request.clone());
    }

    if let Some(request) = &applying.pending {
        let backend = handle.map_or(Backend::Unknown, Backend::from_handle);
        let ready = !monitors.is_empty() && handle.is_some();
        if !ready && applying.waited < MAX_WAIT_FRAMES {
            applying.waited += 1;
            return;
        }
        let monitors = collect_monitors(&monitors);
        let context = Context {
            backend,
            monitors: &monitors,
            current_monitor: on_monitor.map(|on| on.0),
            windowed: matches!(window.mode, WindowMode::Windowed),
            placer: placer.is_some(),
        };
        let plan = plan(request, &context);
        info!("display: applying {request:?} as {:?}", plan.steps);
        applying.steps = plan.steps;
        applying.unhonoured = plan.unhonoured;
        applying.pending = None;
        applying.settle = Settle::default();
    }

    let current_monitor = on_monitor.map(|on| on.0);
    let size = window.resolution.physical_size();
    let Applying {
        steps,
        settle,
        awaiting_move,
        unhonoured,
        ..
    } = &mut *applying;
    if moved.read().any(|moved| moved.window == window_entity) {
        *awaiting_move = false;
    }
    while let Some(step) = steps.front().cloned() {
        match step {
            Step::Mode(mode) => window.mode = mode,
            Step::Position(position) => {
                *awaiting_move = window.position != position;
                window.position = position;
            }
            Step::Size(size) => window.resolution.set_physical_resolution(size.x, size.y),
            Step::Place(placement) => {
                if let Some(placer) = &placer {
                    placer.place(&placement);
                }
            }
            Step::Settle { on } => {
                settle.frames += 1;
                if size == settle.last_size {
                    settle.stable += 1;
                } else {
                    settle.stable = 0;
                    settle.last_size = size;
                }
                let on_target = on.is_none_or(|on| current_monitor == Some(on));
                let settled = settle.frames >= MIN_SETTLE_FRAMES
                    && settle.stable >= STABLE_FRAMES
                    && on_target
                    && !*awaiting_move;
                if !settled && settle.frames < MAX_SETTLE_FRAMES {
                    // `bevy_winit` refreshes `OnMonitor` only for a changed window.
                    if on.is_some() {
                        window.set_changed();
                    }
                    break;
                }
                *settle = Settle::default();
                *awaiting_move = false;
            }
            Step::CheckSize(wanted) if wanted == size => {}
            Step::CheckSize(wanted) => unhonoured.push(Unhonoured::SizeClamped {
                requested: wanted,
                actual: size,
            }),
            Step::CheckMonitor { monitor, .. } if current_monitor == Some(monitor) => {}
            Step::CheckMonitor { name, .. } => {
                let actual = monitors
                    .get(current_monitor.unwrap_or(Entity::PLACEHOLDER))
                    .ok()
                    .map(|(_, monitor, _)| monitor_name(monitor));
                unhonoured.push(Unhonoured::MonitorNotReached {
                    requested: name,
                    actual,
                });
            }
        }
        steps.pop_front();
    }

    if state.applying && applying.pending.is_none() && applying.steps.is_empty() {
        applying.completed = applying.started;
        state.applying = false;
        state.unhonoured = std::mem::take(&mut applying.unhonoured);
        if state.unhonoured.is_empty() {
            info!("display: applied {:?}", state.request);
        } else {
            warn!(
                "display: applied {:?}, not honoured: {:?}",
                state.request, state.unhonoured
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use bevy::window::Monitor;

    use super::*;

    const SMALL: Entity = Entity::from_raw_u32(1).unwrap();
    const LARGE: Entity = Entity::from_raw_u32(2).unwrap();

    fn monitors() -> Vec<(Entity, MonitorOption)> {
        let monitor = |name: &str, x: i32, size: UVec2| Monitor {
            name: Some(name.into()),
            physical_width: size.x,
            physical_height: size.y,
            physical_position: IVec2::new(x, 0),
            refresh_rate_millihertz: Some(60_000),
            scale_factor: 1.0,
            video_modes: Vec::new(),
        };
        vec![
            (
                SMALL,
                MonitorOption::new(&monitor("HDMI-A-2", 0, UVec2::new(1360, 768)), true),
            ),
            (
                LARGE,
                MonitorOption::new(&monitor("DP-1", 1360, UVec2::new(2560, 1440)), false),
            ),
        ]
    }

    fn plan_for(backend: Backend, windowed: bool, request: DisplayRequest) -> Plan {
        let monitors = monitors();
        plan(
            &request,
            &Context {
                backend,
                monitors: &monitors,
                current_monitor: Some(SMALL),
                windowed,
                placer: false,
            },
        )
    }

    fn windowed_on_large(size: Option<UVec2>, position: Option<IVec2>) -> DisplayRequest {
        DisplayRequest {
            mode: DisplayMode::Windowed,
            monitor: Some("DP-1".into()),
            size,
            position,
        }
    }

    fn size_steps(size: UVec2) -> [Step; 3] {
        [
            Step::Size(size),
            Step::Settle { on: None },
            Step::CheckSize(size),
        ]
    }

    #[test]
    fn wayland_changes_monitor_through_borderless() {
        let size = UVec2::new(1600, 900);
        let plan = plan_for(
            Backend::Wayland,
            true,
            windowed_on_large(Some(size), Some(IVec2::ONE)),
        );
        let mut expected = vec![
            Step::Mode(WindowMode::BorderlessFullscreen(MonitorSelection::Entity(
                LARGE,
            ))),
            Step::Settle { on: Some(LARGE) },
            Step::Mode(WindowMode::Windowed),
            Step::Settle { on: None },
        ];
        expected.extend(size_steps(size));
        expected.push(Step::CheckMonitor {
            monitor: LARGE,
            name: "DP-1".into(),
        });
        assert_eq!(Vec::from(plan.steps), expected);
        assert_eq!(plan.unhonoured, [Unhonoured::PositionUnsupported]);
    }

    #[test]
    fn a_placer_places_after_sizing_without_borderless() {
        let monitors = monitors();
        let size = UVec2::new(1600, 900);
        let plan = plan(
            &windowed_on_large(Some(size), None),
            &Context {
                backend: Backend::Wayland,
                monitors: &monitors,
                current_monitor: Some(SMALL),
                windowed: true,
                placer: true,
            },
        );
        let place = [
            Step::Place(Placement {
                monitor: "DP-1".into(),
                monitor_position: IVec2::new(1360, 0),
                monitor_size: UVec2::new(2560, 1440),
                position: None,
            }),
            Step::Settle { on: Some(LARGE) },
        ];
        let mut expected = Vec::from(place.clone());
        expected.extend(size_steps(size));
        expected.extend(place);
        expected.extend([Step::CheckMonitor {
            monitor: LARGE,
            name: "DP-1".into(),
        }]);
        assert_eq!(Vec::from(plan.steps), expected);
        assert!(plan.unhonoured.is_empty());
    }

    #[test]
    fn wayland_leaving_fullscreen_sizes_after_the_mode_settles() {
        let size = UVec2::new(1280, 720);
        let plan = plan_for(
            Backend::Wayland,
            false,
            DisplayRequest {
                size: Some(size),
                ..default()
            },
        );
        let mut expected = vec![Step::Mode(WindowMode::Windowed), Step::Settle { on: None }];
        expected.extend(size_steps(size));
        assert_eq!(Vec::from(plan.steps), expected);
        assert!(plan.unhonoured.is_empty());
    }

    #[test]
    fn x11_moves_then_sizes_then_centres() {
        let size = UVec2::new(1600, 900);
        let plan = plan_for(Backend::X11, true, windowed_on_large(Some(size), None));
        let mut expected = vec![
            Step::Position(WindowPosition::At(IVec2::new(1360, 0))),
            Step::Settle { on: Some(LARGE) },
        ];
        expected.extend(size_steps(size));
        expected.extend([
            Step::Position(WindowPosition::Centered(MonitorSelection::Entity(LARGE))),
            Step::Settle { on: None },
            Step::CheckMonitor {
                monitor: LARGE,
                name: "DP-1".into(),
            },
        ]);
        assert_eq!(Vec::from(plan.steps), expected);
    }

    #[test]
    fn x11_position_is_relative_to_the_monitor() {
        let plan = plan_for(
            Backend::X11,
            true,
            windowed_on_large(None, Some(IVec2::new(10, 20))),
        );
        assert!(
            plan.steps
                .contains(&Step::Position(WindowPosition::At(IVec2::new(1370, 20))))
        );
    }

    #[test]
    fn wayland_fullscreen_goes_borderless() {
        let plan = plan_for(
            Backend::Wayland,
            true,
            DisplayRequest {
                mode: DisplayMode::Fullscreen,
                ..default()
            },
        );
        assert_eq!(
            plan.steps.front(),
            Some(&Step::Mode(WindowMode::BorderlessFullscreen(
                MonitorSelection::Current
            )))
        );
        assert_eq!(plan.unhonoured, [Unhonoured::ExclusiveUnsupported]);
    }

    #[test]
    fn unknown_monitor_and_missing_video_mode_are_reported() {
        let plan = plan_for(
            Backend::X11,
            true,
            DisplayRequest {
                mode: DisplayMode::Fullscreen,
                monitor: Some("DP-9".into()),
                size: Some(UVec2::new(1024, 768)),
                position: None,
            },
        );
        assert_eq!(
            plan.unhonoured,
            [
                Unhonoured::MonitorUnknown {
                    requested: "DP-9".into()
                },
                Unhonoured::VideoModeUnavailable {
                    requested: UVec2::new(1024, 768)
                },
            ]
        );
    }

    /// Runs `apply_request` against a window that never takes the requested size.
    #[test]
    fn a_size_that_does_not_stick_is_reported_and_not_rewritten() {
        let mut app = App::new();
        app.init_resource::<Applying>()
            .init_resource::<DisplayState>()
            .add_message::<WindowMoved>()
            .add_systems(Update, apply_request);
        let window = app
            .world_mut()
            .spawn((Window::default(), PrimaryWindow))
            .id();
        let actual = app
            .world()
            .get::<Window>(window)
            .unwrap()
            .resolution
            .physical_size();
        app.world_mut().spawn(Monitor {
            name: Some("M".into()),
            physical_width: 1000,
            physical_height: 700,
            physical_position: IVec2::ZERO,
            refresh_rate_millihertz: None,
            scale_factor: 1.0,
            video_modes: Vec::new(),
        });
        let wanted = UVec2::new(4000, 3000);
        app.insert_resource(DisplayRequest {
            size: Some(wanted),
            ..default()
        });
        // Without a window handle, planning waits `MAX_WAIT_FRAMES` first.
        for _ in 0..MAX_WAIT_FRAMES + 1 {
            app.update();
        }
        let mut writes = 0;
        for _ in 0..200 {
            if app.world().resource::<DisplayState>().applying {
                let mut window = app.world_mut().get_mut::<Window>(window).unwrap();
                if window.resolution.physical_size() == wanted {
                    writes += 1;
                    // The window manager refuses.
                    window
                        .resolution
                        .set_physical_resolution(actual.x, actual.y);
                }
            }
            app.update();
        }
        let state = app.world().resource::<DisplayState>();
        assert!(!state.applying);
        assert_eq!(writes, 1);
        assert_eq!(
            state.unhonoured,
            [Unhonoured::SizeClamped {
                requested: wanted,
                actual
            }]
        );
    }
}
