//! Dockable editor windows that open from the menu bar's `Window` menu.
//!
//! Each window's module registers a [`WindowDescriptor`] from its own plugin; the menu only
//! lists the [`WindowRegistry`]. An open window is a dock tab owning its `Box<dyn EditorWindow>`,
//! so closing the tab drops the window's state, and a closed window is never drawn.

use bevy::prelude::*;
use bevy_inspector_egui::bevy_inspector::hierarchy::SelectedEntities;

use crate::inspector::InspectorSelection;

/// Where a window docks when it opens and no window of the same dock is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DefaultDock {
    /// A full-height column left of everything else.
    Left,
    /// A full-height column right of everything else.
    Right,
    /// Under the viewports.
    Bottom,
}

/// One entry of the `Window` menu.
#[derive(Clone, Copy)]
pub(crate) struct WindowDescriptor {
    /// The menu label, the tab's title and its egui id. Unique across the registry.
    pub(crate) title: &'static str,
    pub(crate) dock: DefaultDock,
    /// Builds the window's state, each time it opens.
    pub(crate) create: fn(&mut World) -> Box<dyn EditorWindow>,
}

/// Every registered window, in the order the `Window` menu lists them.
#[derive(Resource, Default)]
pub(crate) struct WindowRegistry(Vec<WindowDescriptor>);

impl WindowRegistry {
    pub(crate) fn iter(&self) -> impl Iterator<Item = &WindowDescriptor> {
        self.0.iter()
    }

    pub(crate) fn get(&self, title: &str) -> Option<&WindowDescriptor> {
        self.0.iter().find(|descriptor| descriptor.title == title)
    }
}

/// The viewport tabs' ids, which share the namespace window titles live in.
const RESERVED_TITLES: [&str; 2] = ["SceneView", "GameView"];

pub(crate) trait EditorWindowAppExt {
    /// Adds `descriptor` to the `Window` menu. Panics if its title is already registered.
    fn register_editor_window(&mut self, descriptor: WindowDescriptor) -> &mut Self;
}

impl EditorWindowAppExt for App {
    fn register_editor_window(&mut self, descriptor: WindowDescriptor) -> &mut Self {
        let mut registry = self.world_mut().get_resource_or_init::<WindowRegistry>();
        assert!(
            !RESERVED_TITLES.contains(&descriptor.title),
            "editor window {:?} would share a viewport tab's id",
            descriptor.title
        );
        assert!(
            registry.get(descriptor.title).is_none(),
            "editor window {:?} registered twice",
            descriptor.title
        );
        registry.0.push(descriptor);
        self
    }
}

/// An open window's state and drawing. Dropped when its tab closes.
pub(crate) trait EditorWindow: Send + Sync + 'static {
    fn ui(&mut self, ui: &mut egui::Ui, cx: &mut WindowContext);
}

/// Editor state a window reads or changes. It outlives every window: the viewport, gizmo and
/// File menu use the selection with all windows closed.
pub(crate) struct WindowContext<'a> {
    pub(crate) world: &'a mut World,
    pub(crate) selected_entities: &'a mut SelectedEntities,
    pub(crate) inspected: &'a mut InspectorSelection,
    /// A window to open, or show, once the dock has drawn, by its title.
    pub(crate) open_request: Option<&'static str>,
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Blank;

    impl EditorWindow for Blank {
        fn ui(&mut self, _ui: &mut egui::Ui, _cx: &mut WindowContext) {}
    }

    fn descriptor(title: &'static str) -> WindowDescriptor {
        WindowDescriptor {
            title,
            dock: DefaultDock::Bottom,
            create: |_| Box::new(Blank),
        }
    }

    #[test]
    fn windows_list_in_registration_order() {
        let mut app = App::new();
        app.register_editor_window(descriptor("B"))
            .register_editor_window(descriptor("A"));
        let titles: Vec<_> = app
            .world()
            .resource::<WindowRegistry>()
            .iter()
            .map(|descriptor| descriptor.title)
            .collect();
        assert_eq!(titles, ["B", "A"]);
    }

    #[test]
    #[should_panic(expected = "share a viewport tab's id")]
    fn a_viewport_id_as_a_title_panics() {
        App::new().register_editor_window(descriptor("SceneView"));
    }

    #[test]
    #[should_panic(expected = "registered twice")]
    fn a_title_registered_twice_panics() {
        App::new()
            .register_editor_window(descriptor("A"))
            .register_editor_window(descriptor("A"));
    }
}
