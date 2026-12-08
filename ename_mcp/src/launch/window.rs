//! The game window and debug switches a launch asks for, and the layers their defaults come from.
//!
//! Later layers win, field by field (`debug` merges by switch name):
//!
//! 1. Built in here: every launch opens in the background; the `perf` preset is the project's
//!    performance standard.
//! 2. The workspace's `Cargo.toml`: `[workspace.metadata.ename.launch.defaults]` and
//!    `[workspace.metadata.ename.launch.presets.<name>]`, so a game overrides the engine's.
//! 3. `ename.local.toml` beside it, untracked: `[defaults]` and `[presets.<name>]`, for this
//!    machine (which monitor, say).
//! 4. What the caller passes, `preset` included, for this launch.
//!
//! A preset applies on top of the defaults of its own layer. Each field reaches the game as an
//! `ENAME_WINDOW_*` variable, `debug` as `ENAME_DEBUG`; `ename_remote` reads them.

use std::{collections::BTreeMap, path::Path};

use anyhow::{Context as _, bail};
use rmcp::schemars;
use serde::{Deserialize, Serialize};

/// The untracked per-machine file at the workspace root.
pub const LOCAL_FILE: &str = "ename.local.toml";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WindowMode {
    Windowed,
    Borderless,
    /// Exclusive fullscreen; borderless on Wayland.
    Fullscreen,
}

impl WindowMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Windowed => "windowed",
            Self::Borderless => "borderless",
            Self::Fullscreen => "fullscreen",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        [Self::Windowed, Self::Borderless, Self::Fullscreen]
            .into_iter()
            .find(|mode| mode.as_str() == text)
    }
}

/// Window and debug options. Every field is optional: one layer sets what it cares about.
///
/// Not `deny_unknown_fields`, so it can be flattened into the launch params; files are checked
/// with [`check_keys`] instead.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct WindowOptions {
    /// "windowed", "borderless" or "fullscreen" (exclusive; borderless on Wayland).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_mode: Option<WindowMode>,
    /// The monitor to open on: a name such as "DP-1" (window_get lists them), "primary" or
    /// "largest".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_monitor: Option<String>,
    /// The window's inner size in physical pixels, [width, height]; the video mode for
    /// fullscreen. With the same dock layout, the same size gives the same view sizes, so
    /// captures and perf samples from two launches compare.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_size: Option<[u32; 2]>,
    /// Windowed: [x, y] of the window's top-left from the monitor's, physical pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_position: Option<[i32; 2]>,
    /// Open without keeping focus, behind the window the user is in (KDE Plasma on Wayland).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_background: Option<bool>,
    /// Debug switch launch values by name, e.g. {"editor.ui_hidden": true}: what debug_reset
    /// restores.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub debug: Option<BTreeMap<String, serde_json::Value>>,
}

impl WindowOptions {
    /// `other` on top of `self`: its fields win, its debug values join `self`'s.
    pub fn layered(mut self, other: &Self) -> Self {
        let debug = match (self.debug.take(), &other.debug) {
            (Some(mut mine), Some(theirs)) => {
                mine.extend(theirs.clone());
                Some(mine)
            }
            (mine, theirs) => theirs.clone().or(mine),
        };
        Self {
            window_mode: other.window_mode.or(self.window_mode),
            window_monitor: other.window_monitor.clone().or(self.window_monitor),
            window_size: other.window_size.or(self.window_size),
            window_position: other.window_position.or(self.window_position),
            window_background: other.window_background.or(self.window_background),
            debug,
        }
    }

    /// `update` for a restart: its fields replace these, `debug` as a whole.
    pub fn replaced_by(&self, update: &Self) -> Self {
        Self {
            debug: update.debug.clone().or_else(|| self.debug.clone()),
            ..self.clone().layered(&Self {
                debug: None,
                ..update.clone()
            })
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The variables `ename_remote` reads.
    pub fn env(&self) -> Vec<(&'static str, String)> {
        let mut env = Vec::new();
        if let Some(mode) = self.window_mode {
            env.push(("ENAME_WINDOW_MODE", mode.as_str().to_owned()));
        }
        if let Some(monitor) = &self.window_monitor {
            env.push(("ENAME_WINDOW_MONITOR", monitor.clone()));
        }
        if let Some([width, height]) = self.window_size {
            env.push(("ENAME_WINDOW_SIZE", format!("{width}x{height}")));
        }
        if let Some([x, y]) = self.window_position {
            env.push(("ENAME_WINDOW_POSITION", format!("{x},{y}")));
        }
        if self.window_background == Some(true) {
            env.push(("ENAME_WINDOW_BACKGROUND", "1".to_owned()));
        }
        if let Some(debug) = self.debug.as_ref().filter(|debug| !debug.is_empty()) {
            env.push((
                "ENAME_DEBUG",
                serde_json::to_string(debug).unwrap_or_default(),
            ));
        }
        env
    }
}

const KEYS: [&str; 6] = [
    "window_mode",
    "window_monitor",
    "window_size",
    "window_position",
    "window_background",
    "debug",
];

/// Fails on a key in `layer`'s `defaults` or presets that is no [`WindowOptions`] field, so a
/// typo in a file is not silently ignored. `layer` is the table holding `defaults` and `presets`.
pub fn check_keys(layer: &serde_json::Value, origin: &str) -> anyhow::Result<()> {
    let options = layer
        .get("defaults")
        .map(|defaults| ("defaults".to_owned(), defaults))
        .into_iter()
        .chain(
            layer
                .get("presets")
                .and_then(serde_json::Value::as_object)
                .into_iter()
                .flatten()
                .map(|(name, preset)| (format!("presets.{name}"), preset)),
        );
    for (table, options) in options {
        for key in options.as_object().into_iter().flat_map(|map| map.keys()) {
            if !KEYS.contains(&key.as_str()) {
                bail!(
                    "{origin}: `{table}` has `{key}`, which is no launch option; options: {}",
                    KEYS.join(", ")
                );
            }
        }
    }
    Ok(())
}

/// One layer's defaults and presets.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Layer {
    #[serde(default)]
    pub defaults: WindowOptions,
    #[serde(default)]
    pub presets: BTreeMap<String, WindowOptions>,
}

/// The engine's layer.
pub fn builtin() -> Layer {
    Layer {
        defaults: WindowOptions {
            window_background: Some(true),
            ..WindowOptions::default()
        },
        presets: BTreeMap::from([(
            "perf".to_owned(),
            WindowOptions {
                window_mode: Some(WindowMode::Windowed),
                window_monitor: Some("largest".to_owned()),
                window_size: Some([1600, 900]),
                debug: Some(BTreeMap::from([(
                    "editor.ui_hidden".to_owned(),
                    serde_json::Value::Bool(true),
                )])),
                ..WindowOptions::default()
            },
        )]),
    }
}

/// `ename.local.toml` in `workspace_root`, empty when there is none.
pub fn local(workspace_root: &Path) -> anyhow::Result<Layer> {
    let path = workspace_root.join(LOCAL_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Layer::default()),
        Err(err) => return Err(err).with_context(|| format!("cannot read {}", path.display())),
    };
    let file: serde_json::Value =
        toml::from_str(&text).with_context(|| format!("{} is not valid TOML", path.display()))?;
    let Some(launch) = file.get("launch") else {
        return Ok(Layer::default());
    };
    check_keys(launch, &format!("{} [launch]", path.display()))?;
    serde_json::from_value(launch.clone())
        .with_context(|| format!("{} has a wrong [launch] value", path.display()))
}

/// The options a launch runs with: every layer's defaults and `preset`, then `explicit`.
pub fn resolve(
    layers: &[&Layer],
    preset: Option<&str>,
    explicit: &WindowOptions,
) -> anyhow::Result<WindowOptions> {
    if let Some(preset) = preset
        && !layers
            .iter()
            .any(|layer| layer.presets.contains_key(preset))
    {
        let mut names: Vec<&str> = layers
            .iter()
            .flat_map(|layer| layer.presets.keys().map(String::as_str))
            .collect();
        names.sort_unstable();
        names.dedup();
        bail!("no launch preset `{preset}`; presets: {}", names.join(", "));
    }
    let mut options = WindowOptions::default();
    for layer in layers {
        options = options.layered(&layer.defaults);
        if let Some(preset) = preset.and_then(|preset| layer.presets.get(preset)) {
            options = options.layered(preset);
        }
    }
    Ok(options.layered(explicit))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn later_layers_win_and_debug_merges() {
        let project = Layer {
            presets: BTreeMap::from([(
                "perf".to_owned(),
                WindowOptions {
                    window_size: Some([1280, 720]),
                    debug: Some(BTreeMap::from([("overlay.fps".into(), true.into())])),
                    ..WindowOptions::default()
                },
            )]),
            ..Layer::default()
        };
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(LOCAL_FILE),
            "[launch.presets.perf]\nwindow_monitor = \"DP-1\"\n[launch.defaults]\nwindow_background = false\n",
        )
        .unwrap();
        let local = local(dir.path()).unwrap();
        let explicit = WindowOptions {
            window_size: Some([800, 600]),
            ..WindowOptions::default()
        };
        let builtin = builtin();
        let options = resolve(&[&builtin, &project, &local], Some("perf"), &explicit).unwrap();
        assert_eq!(options.window_mode, Some(WindowMode::Windowed));
        assert_eq!(options.window_monitor.as_deref(), Some("DP-1"));
        assert_eq!(options.window_size, Some([800, 600]));
        assert_eq!(options.window_background, Some(false));
        let debug = options.debug.unwrap();
        assert_eq!(debug.len(), 2);
    }

    #[test]
    fn without_a_preset_only_defaults_apply() {
        let options = resolve(&[&builtin()], None, &WindowOptions::default()).unwrap();
        assert_eq!(options.env(), [("ENAME_WINDOW_BACKGROUND", "1".to_owned())]);
    }

    #[test]
    fn an_unknown_preset_names_the_known_ones() {
        let err = resolve(&[&builtin()], Some("fast"), &WindowOptions::default()).unwrap_err();
        assert!(err.to_string().contains("presets: perf"), "{err}");
    }

    #[test]
    fn a_typo_in_the_local_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(LOCAL_FILE),
            "[launch.presets.perf]\nwindow_monitr = \"DP-1\"\n",
        )
        .unwrap();
        let err = local(dir.path()).unwrap_err();
        assert!(err.to_string().contains("`window_monitr`"), "{err}");
        assert_eq!(local(&dir.path().join("none")).unwrap(), Layer::default());
    }

    #[test]
    fn env_carries_every_field() {
        let options = WindowOptions {
            window_mode: Some(WindowMode::Borderless),
            window_monitor: Some("DP-1".into()),
            window_size: Some([1600, 900]),
            window_position: Some([10, -5]),
            window_background: Some(false),
            debug: Some(BTreeMap::from([("editor.ui_hidden".into(), true.into())])),
        };
        assert_eq!(
            options.env(),
            [
                ("ENAME_WINDOW_MODE", "borderless".to_owned()),
                ("ENAME_WINDOW_MONITOR", "DP-1".to_owned()),
                ("ENAME_WINDOW_SIZE", "1600x900".to_owned()),
                ("ENAME_WINDOW_POSITION", "10,-5".to_owned()),
                ("ENAME_DEBUG", "{\"editor.ui_hidden\":true}".to_owned()),
            ]
        );
    }

    #[test]
    fn a_restart_update_replaces_debug_whole() {
        let first = WindowOptions {
            window_size: Some([800, 600]),
            debug: Some(BTreeMap::from([("a.b".into(), true.into())])),
            ..WindowOptions::default()
        };
        let update = WindowOptions {
            debug: Some(BTreeMap::from([("c.d".into(), true.into())])),
            ..WindowOptions::default()
        };
        let next = first.replaced_by(&update);
        assert_eq!(next.window_size, Some([800, 600]));
        assert_eq!(next.debug.unwrap().keys().collect::<Vec<_>>(), ["c.d"]);
    }
}
