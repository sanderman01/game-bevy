//! KDE Plasma on Wayland: what a client cannot do there, done through KWin's scripting over
//! D-Bus. Places the window for the display core ([`WindowPlacer`]), and with
//! `ENAME_WINDOW_BACKGROUND=1` hands focus back to the window that had it, so an agent's launch
//! does not cover what the user is doing.
//!
//! Each action is a one-shot KWin script, loaded, run and unloaded with `dbus-send`, off the main
//! thread. Not used on other desktops, where the display core falls back to what winit can do.

use std::{
    path::Path,
    process::Command,
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};

use bevy::{prelude::*, window::PrimaryWindow};
use ename_engine::display::{Backend, DisplayState, Placement, WindowPlacer};

pub const WINDOW_BACKGROUND_VAR: &str = "ENAME_WINDOW_BACKGROUND";

/// How long after startup the window may still take focus and be sent back.
const BACKGROUND_WINDOW: Duration = Duration::from_secs(20);

pub(crate) struct KwinPlugin;

impl Plugin for KwinPlugin {
    fn build(&self, app: &mut App) {
        let background = std::env::var_os(WINDOW_BACKGROUND_VAR).is_some_and(|value| value == "1");
        if !on_kwin_wayland() {
            if background {
                warn!(
                    "{WINDOW_BACKGROUND_VAR} needs KDE Plasma on Wayland; the window takes focus"
                );
            }
            return;
        }
        app.insert_resource(WindowPlacer::new(|placement| {
            let source = placement_script(std::process::id(), placement);
            spawn_script("place", source);
        }));
        if background {
            app.init_resource::<Background>()
                .add_systems(Last, send_to_background);
        }
    }
}

/// A Wayland session with KWin on the session bus.
fn on_kwin_wayland() -> bool {
    if std::env::var_os("WAYLAND_DISPLAY").is_none_or(|display| display.is_empty()) {
        return false;
    }
    Command::new("dbus-send")
        .args([
            "--session",
            "--print-reply",
            "--dest=org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus.NameHasOwner",
            "string:org.kde.KWin",
        ])
        .output()
        .is_ok_and(|output| String::from_utf8_lossy(&output.stdout).contains("boolean true"))
}

#[derive(Resource, Default)]
struct Background {
    /// Sent back once the window first had focus.
    after_focus: bool,
    /// Sent back again once the launch request settled, which can raise the window.
    after_request: bool,
}

fn send_to_background(
    mut background: ResMut<Background>,
    window: Single<&Window, With<PrimaryWindow>>,
    state: Res<DisplayState>,
    time: Res<Time<Real>>,
) {
    if time.elapsed() > BACKGROUND_WINDOW || state.backend != Backend::Wayland {
        return;
    }
    let mut send = false;
    if !background.after_focus && window.focused {
        background.after_focus = true;
        send = true;
    }
    if !background.after_request && state.request.is_some() && !state.applying {
        background.after_request = true;
        send = background.after_focus;
    }
    if send {
        spawn_script("background", background_script(std::process::id()));
    }
}

/// Moves this process's window: centred in the monitor's work area, or at `position` from the
/// monitor's top-left. The size stays what the client set.
fn placement_script(pid: u32, placement: &Placement) -> String {
    let offset = placement.position.map_or("null".to_owned(), |offset| {
        format!("[{}, {}]", offset.x, offset.y)
    });
    let monitor = serde_json::to_string(&placement.monitor).unwrap_or_default();
    format!(
        r#"const pid = {pid}, monitor = {monitor}, offset = {offset};
const output = workspace.screens.find(s => s.name === monitor);
if (output) {{
    for (const w of workspace.stackingOrder) {{
        if (w.pid !== pid || !w.normalWindow) continue;
        const g = w.frameGeometry;
        const area = workspace.clientArea(KWin.PlacementArea, output, workspace.currentDesktop);
        let x, y;
        if (offset) {{
            x = output.geometry.x + offset[0];
            y = output.geometry.y + offset[1];
        }} else {{
            x = area.x + Math.max(0, Math.floor((area.width - g.width) / 2));
            y = area.y + Math.max(0, Math.floor((area.height - g.height) / 2));
        }}
        w.frameGeometry = {{ x: x, y: y, width: g.width, height: g.height }};
    }}
}}
"#
    )
}

/// Gives focus to the topmost other window on the current desktop if this process has it, which
/// also raises that window above this one.
fn background_script(pid: u32) -> String {
    format!(
        r#"const pid = {pid};
const active = workspace.activeWindow;
if (active && active.pid === pid) {{
    const others = workspace.stackingOrder.filter(w =>
        w.pid !== pid && w.normalWindow && !w.minimized &&
        (w.onAllDesktops || w.desktops.includes(workspace.currentDesktop)));
    if (others.length > 0) workspace.activeWindow = others[others.length - 1];
}}
"#
    )
}

/// Runs `source` as a one-shot KWin script on a worker thread, logging failures.
fn spawn_script(kind: &'static str, source: String) {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let name = format!(
        "ename-{}-{kind}-{}",
        std::process::id(),
        COUNT.fetch_add(1, Ordering::Relaxed)
    );
    std::thread::spawn(move || {
        if let Err(err) = run_script(&name, &source) {
            warn!("KWin {kind} script failed: {err}");
        }
    });
}

fn run_script(name: &str, source: &str) -> Result<(), String> {
    let path = std::env::temp_dir().join(format!("{name}.js"));
    std::fs::write(&path, source).map_err(|err| format!("cannot write {path:?}: {err}"))?;
    let result = load_and_run(name, &path);
    let _ = std::fs::remove_file(&path);
    result
}

fn load_and_run(name: &str, path: &Path) -> Result<(), String> {
    let reply = kwin_call(
        "/Scripting",
        "org.kde.kwin.Scripting.loadScript",
        &[
            &format!("string:{}", path.display()),
            &format!("string:{name}"),
        ],
    )?;
    let id: i32 = reply
        .split_whitespace()
        .skip_while(|word| *word != "int32")
        .nth(1)
        .and_then(|id| id.parse().ok())
        .ok_or_else(|| format!("loadScript answered {reply:?}"))?;
    if id < 0 {
        return Err(format!("KWin refused the script ({id})"));
    }
    let run = kwin_call(
        &format!("/Scripting/Script{id}"),
        "org.kde.kwin.Script.run",
        &[],
    );
    let unload = kwin_call(
        "/Scripting",
        "org.kde.kwin.Scripting.unloadScript",
        &[&format!("string:{name}")],
    );
    run.and(unload).map(drop)
}

fn kwin_call(object: &str, method: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new("dbus-send")
        .args([
            "--session",
            "--print-reply",
            "--dest=org.kde.KWin",
            object,
            method,
        ])
        .args(args)
        .output()
        .map_err(|err| format!("cannot run dbus-send: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "{method}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placement_script_names_the_monitor_and_offset() {
        let placement = Placement {
            monitor: "DP-1".into(),
            monitor_position: IVec2::new(1360, 0),
            monitor_size: UVec2::new(2560, 1440),
            position: Some(IVec2::new(10, -5)),
        };
        let script = placement_script(42, &placement);
        assert!(script.starts_with("const pid = 42, monitor = \"DP-1\", offset = [10, -5];"));
        let centred = placement_script(
            42,
            &Placement {
                position: None,
                ..placement
            },
        );
        assert!(centred.contains("offset = null;"));
    }
}
