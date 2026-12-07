//! PROOF OF CONCEPT, not for merging: the `editor.ui_hidden` debug switch (F12), which stops
//! drawing the egui editor so the shown view fills the window. `ENAME_POC_HIDE_UI=1` starts with
//! it on. See `WINDOW_CONTROL_PLAN.md`.

use bevy::prelude::*;
use bevy_egui::PrimaryEguiContext;
use ename_engine::debug_switch::{DebugSwitchAppExt, DebugSwitchSpec, KeyChord};

pub(crate) struct UiVisibilityPlugin;

/// Whether the editor's egui UI is drawn.
#[derive(Resource, Reflect, Default)]
#[reflect(Resource)]
pub(crate) struct EditorUi {
    pub(crate) hidden: bool,
}

impl Plugin for UiVisibilityPlugin {
    fn build(&self, app: &mut App) {
        let hidden = std::env::var_os("ENAME_POC_HIDE_UI").is_some_and(|v| v == "1");
        app.insert_resource(EditorUi { hidden })
            .register_type::<EditorUi>()
            .add_field_debug_switch::<EditorUi>(
                DebugSwitchSpec::new(
                    "editor",
                    "editor.ui_hidden",
                    "Hide the editor UI so the shown view fills the window.",
                )
                .key(KeyChord::new(KeyCode::F12)),
                "hidden",
            )
            .add_systems(
                PostUpdate,
                toggle_egui_camera.run_if(resource_changed::<EditorUi>),
            );
    }
}

/// No egui render pass while hidden.
fn toggle_egui_camera(
    ui: Res<EditorUi>,
    mut camera: Single<&mut Camera, With<PrimaryEguiContext>>,
) {
    camera.is_active = !ui.hidden;
}
