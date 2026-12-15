//! The Hierarchy window: the entity tree, whose clicks set the editor's selection.

use bevy::prelude::*;
use bevy_inspector_egui::bevy_inspector::hierarchy::hierarchy_ui;

use crate::inspector::InspectorSelection;
use crate::windows::{
    DefaultDock, EditorWindow, EditorWindowAppExt, WindowContext, WindowDescriptor,
};

/// Registers the Hierarchy window.
pub(crate) struct HierarchyWindowPlugin;

impl Plugin for HierarchyWindowPlugin {
    fn build(&self, app: &mut App) {
        app.register_editor_window(WindowDescriptor {
            title: "Hierarchy",
            dock: DefaultDock::Left,
            create: |_| Box::new(Hierarchy),
        });
    }
}

struct Hierarchy;

impl EditorWindow for Hierarchy {
    fn ui(&mut self, ui: &mut egui::Ui, cx: &mut WindowContext) {
        if hierarchy_ui(cx.world, ui, cx.selected_entities) {
            *cx.inspected = InspectorSelection::Entities;
        }
    }
}
