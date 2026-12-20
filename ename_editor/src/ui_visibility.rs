//! The `editor.ui_hidden` debug switch (F12): no egui editor, so the shown view fills the window
//! and a perf run measures the view alone. The Scene View camera takes the whole window, and
//! the Game View's camera renders straight to it, as in a shipping build. Set it at launch with
//! the launcher's `debug` option.
//!
//! Without the panels nobody computes where the view is, so [`fill_window`] does: the view's
//! rect is the window, the pointer and keyboard go to the shown view, and the gizmo stands down.

use bevy::{prelude::*, window::PrimaryWindow};
use bevy_egui::{EguiZoomFactor, PrimaryEguiContext};
use ename_engine::{
    debug_switch::{DebugSwitchAppExt, DebugSwitchSpec, KeyChord},
    perf::PerfNotes,
};

use ename_engine::game_focus::{
    KeyboardOnGame, KeyboardOnSceneView, PointerInGameView, PointerOverGame,
};

use crate::EditorSystems;
use crate::panels::{ActiveViewport, UiState};

pub(crate) struct UiVisibilityPlugin;

/// Whether the editor's egui UI is drawn.
#[derive(Resource, Reflect, Default)]
#[reflect(Resource)]
pub(crate) struct EditorUi {
    pub(crate) hidden: bool,
}

impl Plugin for UiVisibilityPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<EditorUi>()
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
                PreUpdate,
                fill_window
                    .run_if(|ui: Res<EditorUi>| ui.hidden)
                    .in_set(EditorSystems::KeyboardOwner),
            )
            .add_systems(
                PostUpdate,
                (toggle_egui_camera, note_for_perf).run_if(resource_changed::<EditorUi>),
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

/// Perf samples say whether the editor UI was drawn, and warn when it was: egui costs about as
/// much main-thread time as the rest of a dev build's frame.
fn note_for_perf(ui: Res<EditorUi>, notes: Option<ResMut<PerfNotes>>) {
    let Some(mut notes) = notes else {
        return;
    };
    let state = if ui.hidden { "hidden" } else { "shown" };
    notes.notes.insert("editor_ui", state.to_owned());
    if ui.hidden {
        notes.warnings.remove("editor_ui_shown");
    } else {
        notes.warnings.insert(
            "editor_ui_shown",
            "the editor UI was drawn; its egui cost is in the numbers and the view is a tab, not              the window. Set `editor.ui_hidden` (debug_set) or launch with preset \"perf\""
                .to_owned(),
        );
    }
}

/// What the panels would have said about the view, with the view filling the window.
fn fill_window(
    window: Single<&Window, With<PrimaryWindow>>,
    zoom: Single<&EguiZoomFactor, With<PrimaryEguiContext>>,
    mut ui_state: ResMut<UiState>,
    mut pointer_over_game: ResMut<PointerOverGame>,
    mut pointer_in_game: ResMut<PointerInGameView>,
    mut keyboard_on_game: ResMut<KeyboardOnGame>,
    mut keyboard_on_scene: ResMut<KeyboardOnSceneView>,
) {
    // egui points, as the panels measure the rect.
    let size = window.size() / zoom.zoom_factor;
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(size.x, size.y));
    let cursor = window
        .cursor_position()
        .map(|position| position / window.size());
    let game = ui_state.active_viewport == ActiveViewport::Game;
    if ui_state.viewport_rect != rect || ui_state.pointer_in_viewport != cursor.is_some() {
        ui_state.viewport_rect = rect;
        ui_state.pointer_in_viewport = cursor.is_some();
    }
    let over_game = game && cursor.is_some();
    if pointer_over_game.0 != over_game {
        pointer_over_game.0 = over_game;
    }
    pointer_in_game.set_if_neq(PointerInGameView(cursor.filter(|_| game)));
    let focused = window.focused;
    if keyboard_on_game.0 != (focused && game) {
        keyboard_on_game.0 = focused && game;
    }
    if keyboard_on_scene.0 != (focused && !game) {
        keyboard_on_scene.0 = focused && !game;
    }
}
