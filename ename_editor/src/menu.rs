//! The top menu bar: `File` dropdown for stage operations (new/open/open-additive/save), `View`
//! dropdown for the debug switches registered with [`ViewMenuAppExt`], and `Window`
//! dropdown listing the windows in `crate::windows::WindowRegistry`. The
//! stage operations themselves live in `ename_engine::stage`; this module only draws the buttons,
//! resolves the currently selected stage from the Hierarchy panel's selection, and asks the OS for
//! a file when needed.

use std::path::{Path, PathBuf};

use bevy::prelude::*;
use bevy_inspector_egui::bevy_inspector::hierarchy::SelectedEntities;
use ename_engine::debug_switch::{DebugSwitchValue, DebugSwitchWorldExt};
use ename_engine::stage::{
    AssetRoot, SaveStageError, StageFormats, StageId, new_stage, open_stage, open_stage_additive,
    save_stage, stage_of, write_stage_file,
};

use crate::windows::{WindowDescriptor, WindowRegistry};

/// Draws the top menu bar's `File`, `View` and `Window` menus: `File` for stage operations
/// (new/open/open-additive/save), `View` for camera and debug overlay toggles, and `Window` for every registered editor window.
///
/// Returns the window the `Window` menu asked to open, if any, for the caller to open once the
/// menu bar is drawn.
pub(crate) fn ui(
    ui: &mut egui::Ui,
    world: &mut World,
    selected: &mut SelectedEntities,
) -> Option<WindowDescriptor> {
    let mut opened = None;
    egui::MenuBar::new().ui(ui, |ui| {
        ui.menu_button("File", |ui| {
            if ui.button("Open New Stage").clicked() {
                ui.close();
                let root = new_stage(world);
                selected.select_replace(root);
            }
            if ui.button("Open Stage").clicked() {
                ui.close();
                if let Some(path) = pick_stage_to_open(world) {
                    open_stage(world, &path);
                }
            }
            if ui.button("Open Stage Additive").clicked() {
                ui.close();
                if let Some(path) = pick_stage_to_open(world) {
                    open_stage_additive(world, &path);
                }
            }

            let current = stage_of(world, selected.as_slice());
            ui.add_enabled_ui(current.is_some(), |ui| {
                if ui.button("Save Stage").clicked()
                    && let Some(id) = current
                {
                    ui.close();
                    save_current_stage(world, id);
                }
            });
        });
        ui.menu_button("View", |ui| {
            view_menu(ui, world);
        });
        ui.menu_button("Window", |ui| {
            for descriptor in world.resource::<WindowRegistry>().iter() {
                if ui.button(descriptor.title).clicked() {
                    ui.close();
                    opened = Some(*descriptor);
                }
            }
        });
    });
    opened
}

/// One checkbox of the `View` menu, over a bool debug switch.
#[derive(Clone, Copy)]
struct ViewMenuSwitch {
    switch: &'static str,
    label: &'static str,
    hover: &'static str,
}

impl ViewMenuSwitch {
    /// The switch name's namespace, `overlay` in `overlay.physics`. The menu groups by it.
    fn group(&self) -> &'static str {
        self.switch.split('.').next().unwrap_or_default()
    }
}

/// The `View` menu's checkboxes, sorted by group, then in registration order.
#[derive(Resource, Default)]
struct ViewMenuSwitches(Vec<ViewMenuSwitch>);

/// Adding checkboxes to the editor's `View` menu.
pub trait ViewMenuAppExt {
    /// Adds a checkbox for the bool debug switch `switch`. It is disabled while the switch does
    /// not apply, or is not registered. Checkboxes whose switch names share a namespace, the part
    /// before the `.`, are listed together.
    fn add_view_menu_switch(
        &mut self,
        switch: &'static str,
        label: &'static str,
        hover: &'static str,
    ) -> &mut Self;
}

impl ViewMenuAppExt for App {
    fn add_view_menu_switch(
        &mut self,
        switch: &'static str,
        label: &'static str,
        hover: &'static str,
    ) -> &mut Self {
        let mut switches = self.world_mut().get_resource_or_init::<ViewMenuSwitches>();
        switches.0.push(ViewMenuSwitch {
            switch,
            label,
            hover,
        });
        switches.0.sort_by_key(ViewMenuSwitch::group);
        self
    }
}

/// The `View` menu's own checkboxes.
pub(crate) struct ViewMenuPlugin;

impl Plugin for ViewMenuPlugin {
    fn build(&self, app: &mut App) {
        app.add_view_menu_switch(
            "camera.freeze_origin",
            "Freeze Camera Origin",
            "Keep flying without recentering the world around the camera. \
             Disabled with no Grid loaded -- there is nothing to freeze.",
        )
        .add_view_menu_switch(
            "overlay.physics",
            "Avian Physics Gizmos",
            "Collider wireframes, body axes and joints, drawn by avian3d.",
        )
        .add_view_menu_switch(
            "overlay.debug",
            "Debug Overlay",
            "Panes down the sides of each view: Statistics (frame, CPU and GPU times) and what \
             the game adds (F3).",
        )
        .add_view_menu_switch(
            "overlay.grids",
            "Big Space Grid Gizmos",
            "big_space's grid axes and the bounds of the cells around the origin. Disabled \
             without ename_engine's `big_space_debug` feature.",
        );
    }
}

fn view_menu(ui: &mut egui::Ui, world: &mut World) {
    let Some(ViewMenuSwitches(switches)) = world.get_resource() else {
        return;
    };
    let mut group = None;
    for entry in switches.clone() {
        if group.is_some_and(|group| group != entry.group()) {
            ui.separator();
        }
        group = Some(entry.group());
        switch_checkbox(ui, world, entry.switch, entry.label, entry.hover);
    }
}

/// A checkbox over a bool debug switch, disabled while the switch does not apply. Writes go
/// through the registry, so a menu change logs the same line a key or command does.
fn switch_checkbox(ui: &mut egui::Ui, world: &mut World, name: &str, label: &str, hover: &str) {
    let current = match world.debug_switch(name) {
        Ok(Some(DebugSwitchValue::Bool(value))) => Some(value),
        _ => None,
    };
    ui.add_enabled_ui(current.is_some(), |ui| {
        let mut checked = current.unwrap_or(false);
        if ui
            .checkbox(&mut checked, label)
            .on_hover_text(hover)
            .changed()
            && let Err(err) = world.set_debug_switch(name, DebugSwitchValue::Bool(checked), "menu")
        {
            warn!("{err}");
        }
    });
}

/// Saves `id` back to its recorded source, or -- for a stage that has never been saved -- asks
/// the user where to save it and writes it there.
fn save_current_stage(world: &mut World, id: StageId) {
    match save_stage(world, id) {
        Ok(()) => {}
        Err(SaveStageError::NoSource) => {
            let Some(path) = pick_stage_save_path(world) else {
                return;
            };
            if let Err(err) = write_stage_file(&path.to_string_lossy(), world, id) {
                error!("failed to save stage: {err}");
            }
        }
        Err(err) => error!("failed to save stage: {err}"),
    }
}

/// Opens a native "pick a file" dialog rooted at the asset directory, filtered to the registered
/// stage format's extension, and returns the picked file as an asset-relative path -- or `None`,
/// logging why, if it can't be resolved to one or doesn't match a registered `StageFormat`.
/// Checking the format here, before returning, is what keeps a bad pick from ever reaching
/// `open_stage`/`open_stage_additive`, which would otherwise unload the current stage and then
/// panic on the mismatch.
fn pick_stage_to_open(world: &World) -> Option<String> {
    let formats = world.resource::<StageFormats>();
    let extension = formats.default_format()?.extension().to_owned();
    let filter_extension = extension.rsplit('.').next().unwrap_or(&extension);

    let dialog = rfd::FileDialog::new()
        .add_filter("Stage", &[filter_extension])
        .set_directory(canonical_or_self(&world.resource::<AssetRoot>().0));
    let picked = dialog.pick_file()?;
    let relative = asset_relative_path(world, &picked)?;

    if world
        .resource::<StageFormats>()
        .for_path(&relative)
        .is_none()
    {
        warn!("{relative:?} is not a recognized stage file (expected a .{extension} file)");
        return None;
    }
    Some(relative)
}

/// Opens a native "save a file" dialog the same way, and returns the absolute path the user
/// picked -- `write_stage_file` needs a real filesystem destination, and derives the stage's
/// asset-relative `StageSource` from it itself. Rejects (rather than silently rewrites) a picked
/// name that doesn't match the registered format, so the OS's own overwrite confirmation always
/// applies to the exact file this code goes on to write.
fn pick_stage_save_path(world: &World) -> Option<PathBuf> {
    let formats = world.resource::<StageFormats>();
    let extension = formats.default_format()?.extension().to_owned();
    let filter_extension = extension.rsplit('.').next().unwrap_or(&extension);

    let dialog = rfd::FileDialog::new()
        .add_filter("Stage", &[filter_extension])
        .set_directory(canonical_or_self(&world.resource::<AssetRoot>().0))
        .set_file_name(format!("new_stage.{extension}"));
    let picked = dialog.save_file()?;

    if world
        .resource::<StageFormats>()
        .for_path(&picked.to_string_lossy())
        .is_none()
    {
        warn!(
            "{picked:?} is not a recognized stage file (expected a .{extension} file); not saving there"
        );
        return None;
    }
    Some(picked)
}

/// Converts an absolute path, as a native file dialog returns, into the asset-relative path
/// `AssetServer` expects. Canonicalizes both sides first, so a symlinked `assets/` directory
/// (this project's own dev setup, per `docs/design.md`) still resolves correctly; a save target
/// that doesn't exist yet canonicalizes its parent instead and reattaches the file name. Returns
/// `None` and logs a warning if `absolute` falls outside the asset root.
fn asset_relative_path(world: &World, absolute: &Path) -> Option<String> {
    let root = canonical_or_self(&world.resource::<AssetRoot>().0);
    let absolute = if absolute.exists() {
        canonical_or_self(absolute)
    } else {
        let file_name = absolute.file_name()?;
        canonical_or_self(absolute.parent()?).join(file_name)
    };
    match absolute.strip_prefix(&root) {
        Ok(relative) => Some(relative.to_string_lossy().replace('\\', "/")),
        Err(_) => {
            warn!(
                "{absolute:?} is outside the asset root {root:?}; stages must live under assets/"
            );
            None
        }
    }
}

fn canonical_or_self(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_view_menu_lists_a_late_entry_with_its_group() {
        let mut app = App::new();
        app.add_view_menu_switch("overlay.physics", "Physics", "")
            .add_view_menu_switch("overlay.debug", "Debug", "")
            .add_view_menu_switch("camera.freeze_origin", "Freeze", "")
            .add_view_menu_switch("overlay.grids", "Grids", "");
        let labels: Vec<_> = app
            .world()
            .resource::<ViewMenuSwitches>()
            .0
            .iter()
            .map(|entry| entry.label)
            .collect();
        assert_eq!(labels, ["Freeze", "Physics", "Debug", "Grids"]);
    }
}
