//! The dock: the two viewport tabs, and the windows the `Window` menu opens into it.

use crate::EditorSystems;
use crate::inspector::InspectorSelection;
use crate::windows::{DefaultDock, EditorWindow, WindowContext, WindowDescriptor, WindowRegistry};
use bevy::{
    camera::{CameraOutputMode, visibility::RenderLayers},
    prelude::*,
    render::render_resource::BlendState,
};
use bevy_egui::{
    EguiGlobalSettings, EguiInput, EguiPreUpdateSet, EguiPrimaryContextPass, PrimaryEguiContext,
};
use bevy_inspector_egui::bevy_egui::EguiContext;
use bevy_inspector_egui::bevy_inspector::hierarchy::SelectedEntities;
use egui::{LayerId, UiBuilder};
use egui_dock::{DockArea, DockState, NodeIndex, NodePath, Style, SurfaceIndex};
use ename_engine::game_focus::{
    KeyboardOnGame, KeyboardOnSceneView, PointerInGameView, PointerOverGame,
};

/// Owns the dock layout and the egui context, and draws the windows that are open.
pub(crate) struct PanelsPlugin;

impl Plugin for PanelsPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(bevy_egui::EguiPlugin::default())
            .insert_resource(UiState::new())
            .init_resource::<WindowRegistry>()
            .add_systems(Startup, (spawn_egui_camera, keyboard_to_the_first_view))
            .add_systems(EguiPrimaryContextPass, show_ui_system)
            // Where bevy_egui says to edit a pass's input: after it is read, before the pass.
            .add_systems(
                PreUpdate,
                keep_keys_from_egui
                    .after(EguiPreUpdateSet::ProcessInput)
                    .after(EditorSystems::KeyboardOwner)
                    .before(EguiPreUpdateSet::BeginPass),
            )
            .register_type::<Option<Handle<Image>>>()
            .register_type::<AlphaMode>();
    }
}

/// While the Game View has the keyboard, egui sees no key press and no text: the game consumes
/// them all. Otherwise Tab focuses the first widget, which takes the keyboard from the game and
/// lets Space or Enter press it. The Scene View leaves egui its keys, for the editor's own.
/// Releases still pass, so egui never thinks a key it saw go down is held.
fn keep_keys_from_egui(
    keyboard_on_game: Res<KeyboardOnGame>,
    mut inputs: Query<&mut EguiInput, With<PrimaryEguiContext>>,
) {
    if !keyboard_on_game.0 {
        return;
    }
    for mut input in &mut inputs {
        if input.events.iter().any(is_keyboard_entry) {
            input.events.retain(|event| !is_keyboard_entry(event));
        }
    }
}

fn is_keyboard_entry(event: &egui::Event) -> bool {
    matches!(
        event,
        egui::Event::Key { pressed: true, .. }
            | egui::Event::Text(_)
            | egui::Event::Copy
            | egui::Event::Cut
            | egui::Event::Paste(_)
            | egui::Event::Ime(_)
    )
}

/// Which of Scene View / Game View is shown, and so which camera is live.
///
/// Decided once per pass by [`resolve_viewport`], after the dock has drawn, rather than by
/// whichever viewport tab happened to draw last: with the two tabs in separate splits both draw
/// every pass. `viewport.rs` uses it to decide which camera is live, and `gizmo`/`selection` use
/// it to confirm the pointer is over Scene View specifically.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ActiveViewport {
    #[default]
    Scene,
    Game,
}

#[derive(Resource)]
pub(crate) struct UiState {
    state: DockState<Tab>,
    pub(crate) active_viewport: ActiveViewport,
    pub(crate) viewport_rect: egui::Rect,
    pub(crate) selected_entities: SelectedEntities,
    inspected: InspectorSelection,
    pub(crate) pointer_in_viewport: bool,
    /// [`Self::focused_viewport`] as the last pass left it.
    focused_last_pass: Option<ActiveViewport>,
}

impl UiState {
    /// The two viewports and nothing else; windows open from the `Window` menu. Their leaf has
    /// the dock's focus, so the view shown owns the keyboard from the first frame.
    pub(crate) fn new() -> Self {
        let mut state = DockState::new(vec![Tab::SceneView, Tab::GameView]);
        state.set_focused_node_and_surface(NodePath {
            surface: SurfaceIndex::main(),
            node: NodeIndex::root(),
        });
        Self {
            state,
            active_viewport: ActiveViewport::default(),
            selected_entities: SelectedEntities::default(),
            inspected: InspectorSelection::Entities,
            viewport_rect: egui::Rect::NOTHING,
            pointer_in_viewport: false,
            focused_last_pass: None,
        }
    }

    /// Opens the window `descriptor` registers, or shows it if it is open already.
    ///
    /// A new tab joins the leaf of an open window with the same [`DefaultDock`], wherever the
    /// user has moved that window, unless that leaf holds a viewport the new tab would hide.
    /// Otherwise it splits a new leaf off in its default place. Does not move the dock's focus,
    /// so the keyboard stays on the viewport it was on. An open window in a floating dock window
    /// becomes its active tab, but egui_dock has no way to raise that floating window.
    pub(crate) fn open_window(&mut self, world: &mut World, descriptor: &WindowDescriptor) {
        if let Some(path) = self
            .state
            .find_tab_from(|tab| tab.window_title() == Some(descriptor.title))
        {
            let shown = self.state.set_active_tab(path);
            debug_assert!(shown.is_ok(), "{shown:?} for a tab just found");
            return;
        }
        let tab = Tab::Window(OpenWindow {
            descriptor: *descriptor,
            window: (descriptor.create)(world),
        });
        let sibling = self
            .state
            .iter_all_tabs()
            .filter(|(_, tab)| tab.window_dock() == Some(descriptor.dock))
            .map(|(path, _)| path.node_path())
            .find(|&path| {
                self.state
                    .leaf(path)
                    .is_ok_and(|leaf| !leaf.tabs().iter().any(Tab::is_viewport))
            });
        if let Some(path) = sibling
            && let Ok(leaf) = self.state.leaf_mut(path)
        {
            // Makes the new tab the active one.
            leaf.append_tab(tab);
            return;
        }
        // Viewports can neither close nor float, so their leaf is always on the main surface.
        let Some(viewports) = self
            .state
            .find_tab_from(|tab| matches!(tab, Tab::SceneView))
            .or_else(|| self.state.find_tab_from(Tab::is_viewport))
        else {
            self.state.push_to_focused_leaf(tab);
            return;
        };
        // A split focuses the new leaf and renumbers the nodes it moves, so the focused leaf is
        // found again afterwards by one of its tabs.
        let focused = self.state.focused_leaf().and_then(|path| {
            let leaf = self.state.leaf(path).ok()?;
            Some((path.surface, leaf.tabs().first()?.id_text()))
        });
        let tree = &mut self.state[SurfaceIndex::main()];
        // egui_dock's `fraction` is the share of the left or top node, whichever one is new.
        match descriptor.dock {
            DefaultDock::Left => tree.split_left(NodeIndex::root(), 0.15, vec![tab]),
            DefaultDock::Right => tree.split_right(NodeIndex::root(), 0.8, vec![tab]),
            DefaultDock::Bottom => tree.split_below(viewports.node, 0.75, vec![tab]),
        };
        let refocus = focused.and_then(|(surface, id)| {
            let (node, _) = self.state[surface].find_tab_from(|tab| tab.id_text() == id)?;
            Some(NodePath { surface, node })
        });
        match refocus {
            Some(path) => self.state.set_focused_node_and_surface(path),
            // The root is a split now, and focusing a split clears the focus.
            None => self.state[SurfaceIndex::main()].set_focused_node(NodeIndex::root()),
        }
    }

    fn ui(&mut self, world: &mut World, ui: &mut egui::Ui) {
        // After the menu bar, whose File menu may have just unloaded what was selected.
        self.selected_entities
            .retain(|entity| world.get_entity(entity).is_ok());
        let mut drawn = DrawnViewports::default();
        let mut tab_viewer = TabViewer {
            cx: WindowContext {
                world,
                selected_entities: &mut self.selected_entities,
                inspected: &mut self.inspected,
                open_request: None,
            },
            drawn: &mut drawn,
        };
        // No collapse buttons: egui_dock 0.19 can collapse a leaf or minimize a window but has
        // no public way to expand or restore one, so `show_viewport` could not undo it.
        DockArea::new(&mut self.state)
            .style(Style::from_egui(ui.style().as_ref()))
            .show_leaf_collapse_buttons(false)
            .show_inside(ui, &mut tab_viewer);
        if let Some(title) = tab_viewer.cx.open_request
            && let Some(descriptor) = world
                .get_resource::<WindowRegistry>()
                .and_then(|registry| registry.get(title).copied())
        {
            self.open_window(world, &descriptor);
        }

        // After `show_inside`, which is where a click this pass moves the dock's focus.
        let focused = self.focused_viewport();
        self.active_viewport = resolve_viewport(self.active_viewport, &drawn, focused);
        if let Some(rect) = drawn.rect(self.active_viewport) {
            self.viewport_rect = rect;
        }
        self.pointer_in_viewport = ui
            .ctx()
            .rect_contains_pointer(LayerId::background(), self.viewport_rect.shrink(16.));
        // The whole tab, unshrunk: a click anywhere on the game's image is the game's.
        let over_game = self.active_viewport == ActiveViewport::Game
            && ui
                .ctx()
                .rect_contains_pointer(LayerId::background(), self.viewport_rect);
        if let Some(mut pointer) = world.get_resource_mut::<PointerOverGame>()
            && pointer.0 != over_game
        {
            pointer.0 = over_game;
        }
        let rect = self.viewport_rect;
        let in_game_view = ui
            .ctx()
            .pointer_latest_pos()
            .filter(|_| over_game)
            .map(|pos| {
                Vec2::new(
                    (pos.x - rect.min.x) / rect.width(),
                    (pos.y - rect.min.y) / rect.height(),
                )
            });
        if let Some(mut pointer) = world.get_resource_mut::<PointerInGameView>() {
            pointer.set_if_neq(PointerInGameView(in_game_view));
        }
        // Focusing the Game View without a click (Enter on its tab title, `editor_set_view`)
        // leaves egui's focus where it was; drop it, as a click would. Only on the change, so a
        // widget focused later still takes the keys.
        if focused == Some(ActiveViewport::Game) && self.focused_last_pass != focused {
            ui.ctx().memory_mut(|memory| memory.stop_text_input());
        }
        self.focused_last_pass = focused;
        // After the menu bar and the dock, so every popup open this pass has registered.
        let egui_takes_keys = ui.ctx().egui_wants_keyboard_input() || ui.ctx().any_popup_open();
        set_keyboard_owner(world, self.keyboard_owner(egui_takes_keys));
    }

    /// The view that owns the keyboard: the one shown, if its tab has the dock's focus and egui
    /// takes no keys, for a focused widget or an open popup or menu.
    fn keyboard_owner(&self, egui_takes_keys: bool) -> Option<ActiveViewport> {
        self.focused_viewport()
            .filter(|&view| view == self.active_viewport && !egui_takes_keys)
    }

    /// The viewport whose tab is the active one in the dock's focused leaf, if either is.
    fn focused_viewport(&self) -> Option<ActiveViewport> {
        let path = self.state.focused_leaf()?;
        let leaf = self.state.leaf(path).ok()?;
        match leaf.tabs().get(leaf.active.0)? {
            Tab::SceneView => Some(ActiveViewport::Scene),
            Tab::GameView => Some(ActiveViewport::Game),
            _ => None,
        }
    }

    /// Shows `viewport` as clicking its tab would: makes it the active tab of its leaf and
    /// focuses that leaf, so [`resolve_viewport`] keeps it on every later pass.
    ///
    /// Takes effect in `active_viewport` at once; the layout and cameras follow on the next pass.
    pub(crate) fn show_viewport(&mut self, viewport: ActiveViewport) -> Result<(), String> {
        let tab = match viewport {
            ActiveViewport::Scene => Tab::SceneView,
            ActiveViewport::Game => Tab::GameView,
        }
        .id_text();
        let path = self
            .state
            .find_tab_from(|candidate| candidate.id_text() == tab)
            .ok_or_else(|| format!("the {tab} tab was closed and the editor cannot reopen it"))?;
        // Unreachable with the collapse buttons hidden, but a selected tab in a collapsed leaf
        // would report success and never draw.
        let tree = &self.state[path.surface];
        let mut node = Some(path.node);
        while let Some(index) = node {
            if tree[index].is_collapsed() {
                return Err(format!(
                    "the {tab} tab is in a collapsed dock panel; expand it first"
                ));
            }
            node = index.parent();
        }
        self.state
            .set_active_tab(path)
            .map_err(|err| format!("cannot show the {tab} tab: {err:?}"))?;
        self.state.set_focused_node_and_surface(path.node_path());
        self.active_viewport = viewport;
        Ok(())
    }
}

/// The first frame's keys belong to the view shown, before the first egui pass decides it.
fn keyboard_to_the_first_view(world: &mut World) {
    let owner = world.resource::<UiState>().keyboard_owner(false);
    set_keyboard_owner(world, owner);
}

fn set_keyboard_owner(world: &mut World, owner: Option<ActiveViewport>) {
    let on_game = owner == Some(ActiveViewport::Game);
    if let Some(mut keyboard) = world.get_resource_mut::<KeyboardOnGame>() {
        keyboard.set_if_neq(KeyboardOnGame(on_game));
    }
    let on_scene_view = owner == Some(ActiveViewport::Scene);
    if let Some(mut keyboard) = world.get_resource_mut::<KeyboardOnSceneView>() {
        keyboard.set_if_neq(KeyboardOnSceneView(on_scene_view));
    }
}

/// Where each viewport tab drew this pass, or `None` for a tab that did not draw.
#[derive(Default)]
struct DrawnViewports {
    scene: Option<egui::Rect>,
    game: Option<egui::Rect>,
}

impl DrawnViewports {
    fn rect(&self, viewport: ActiveViewport) -> Option<egui::Rect> {
        match viewport {
            ActiveViewport::Scene => self.scene,
            ActiveViewport::Game => self.game,
        }
    }
}

/// Which viewport is shown after a pass.
///
/// The only one drawn wins, which is every pass while the two share a leaf. When both drew, they
/// are in separate splits, and the one in the focused leaf wins: egui_dock moves focus on a click
/// on a tab or inside a leaf, and a remote switch focuses the leaf too. Otherwise nothing changes.
fn resolve_viewport(
    previous: ActiveViewport,
    drawn: &DrawnViewports,
    focused: Option<ActiveViewport>,
) -> ActiveViewport {
    match (drawn.scene.is_some(), drawn.game.is_some()) {
        (true, false) => ActiveViewport::Scene,
        (false, true) => ActiveViewport::Game,
        (true, true) => focused.unwrap_or(previous),
        (false, false) => previous,
    }
}

enum Tab {
    SceneView,
    GameView,
    Window(OpenWindow),
}

/// A window open in the dock. Dropping the tab drops the window.
struct OpenWindow {
    descriptor: WindowDescriptor,
    window: Box<dyn EditorWindow>,
}

impl Tab {
    /// The tab's egui id and title, unique in the dock.
    fn id_text(&self) -> &'static str {
        match self {
            Tab::SceneView => "SceneView",
            Tab::GameView => "GameView",
            Tab::Window(open) => open.descriptor.title,
        }
    }

    fn window_title(&self) -> Option<&'static str> {
        match self {
            Tab::Window(open) => Some(open.descriptor.title),
            _ => None,
        }
    }

    fn window_dock(&self) -> Option<DefaultDock> {
        match self {
            Tab::Window(open) => Some(open.descriptor.dock),
            _ => None,
        }
    }

    fn is_viewport(&self) -> bool {
        matches!(self, Tab::SceneView | Tab::GameView)
    }
}

struct TabViewer<'a> {
    cx: WindowContext<'a>,
    drawn: &'a mut DrawnViewports,
}

impl egui_dock::TabViewer for TabViewer<'_> {
    type Tab = Tab;

    fn ui(&mut self, ui: &mut egui_dock::egui::Ui, tab: &mut Self::Tab) {
        match tab {
            Tab::SceneView => self.drawn.scene = Some(ui.clip_rect()),
            Tab::GameView => {
                self.drawn.game = Some(ui.clip_rect());
                crate::game_view::ui(ui, self.cx.world);
            }
            Tab::Window(open) => open.window.ui(ui, &mut self.cx),
        }
    }

    fn id(&mut self, tab: &mut Self::Tab) -> egui_dock::egui::Id {
        egui_dock::egui::Id::new(tab.id_text())
    }

    fn title(&mut self, tab: &mut Self::Tab) -> egui_dock::egui::WidgetText {
        tab.id_text().into()
    }

    /// Nothing reopens a viewport, and `editor.set_view` needs both.
    fn is_closeable(&self, tab: &Self::Tab) -> bool {
        !tab.is_viewport()
    }

    /// Scene View renders behind the dock, on the background layer, so it cannot float; Game
    /// View stays with it so the main surface always holds the viewport leaf.
    fn allowed_in_windows(&self, tab: &mut Self::Tab) -> bool {
        !tab.is_viewport()
    }

    /// Scene View is the one tab egui must not paint over: its camera renders straight into the
    /// window behind the dock. Game View arrives as an egui texture and needs a background under
    /// it, for the frames where there is no stage camera to draw.
    fn clear_background(&self, tab: &Self::Tab) -> bool {
        !matches!(tab, Tab::SceneView)
    }
}

fn show_ui_system(world: &mut World) {
    if world.resource::<crate::ui_visibility::EditorUi>().hidden {
        return;
    }
    let Ok(egui_context) = world
        .query_filtered::<&mut EguiContext, With<PrimaryEguiContext>>()
        .single(world)
    else {
        return;
    };
    let mut egui_context = egui_context.clone();
    let ctx = egui_context.get_mut();

    // egui 0.34 deprecated the panel `show(ctx, ..)` entry points, so an integration builds its
    // own root `Ui` instead. Same shape as bevy-inspector-egui's egui_dock example.
    let mut ui = egui::Ui::new(
        ctx.clone(),
        "viewport".into(),
        UiBuilder::new()
            .layer_id(LayerId::background())
            .max_rect(ctx.viewport_rect()),
    );

    world.resource_scope::<UiState, _>(|world, mut ui_state| {
        // Claims a horizontal strip at the top of `ui` and advances `ui`'s own cursor past it,
        // the same way `console.rs`'s `egui::Panel::bottom(...)` claims the detail pane's slice
        // of its tab -- so the dock below only ever sees what's left.
        let opened = egui::Panel::top("menu_bar")
            .show(&mut ui, |ui| {
                crate::menu::ui(ui, world, &mut ui_state.selected_entities)
            })
            .inner;
        if let Some(descriptor) = opened {
            ui_state.open_window(world, &descriptor);
        }
        ui_state.ui(world, &mut ui);
    });
}

fn spawn_egui_camera(mut commands: Commands, mut egui_global_settings: ResMut<EguiGlobalSettings>) {
    egui_global_settings.auto_create_primary_context = false;

    // egui camera
    commands.spawn((
        Camera2d,
        Name::new("Egui Camera"),
        PrimaryEguiContext,
        RenderLayers::none(),
        // egui draws no MSAA content; this only saves the multisampled texture.
        Msaa::Off,
        Camera {
            // Above the transform gizmo's overlay camera, which hardcodes `order: 1`.
            order: 2,
            // Cleared to transparent and blended over the window, so the UI composes over the scene
            // cameras' output whether or not they share this camera's texture (an HDR one does not).
            clear_color: ClearColorConfig::Custom(Color::NONE),
            output_mode: CameraOutputMode::Write {
                blend_state: Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                clear_color: ClearColorConfig::None,
            },
            ..default()
        },
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ui_state(state: DockState<Tab>) -> UiState {
        UiState {
            state,
            ..UiState::new()
        }
    }

    /// Two viewports in one leaf, as the default layout has them.
    fn shared_leaf() -> UiState {
        ui_state(DockState::new(vec![Tab::SceneView, Tab::GameView]))
    }

    /// Scene View and Game View side by side, so both draw every pass.
    fn split_leaves() -> UiState {
        let mut state = DockState::new(vec![Tab::SceneView]);
        state
            .main_surface_mut()
            .split_right(NodeIndex::root(), 0.5, vec![Tab::GameView]);
        ui_state(state)
    }

    /// One headless egui pass over the dock, the same call `show_ui_system` makes.
    fn pass(ui_state: &mut UiState, world: &mut World, ctx: &egui::Context) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            ..default()
        };
        let mut output = ctx.run_ui(input, |ui| ui_state.ui(world, ui));
        // No painter applies texture deltas here, and egui asserts they were handled.
        output.textures_delta.clear();
    }

    fn world() -> World {
        let mut world = World::new();
        world.init_resource::<AppTypeRegistry>();
        world
    }

    struct Blank;

    impl EditorWindow for Blank {
        fn ui(&mut self, _ui: &mut egui::Ui, _cx: &mut WindowContext) {}
    }

    fn blank(_: &mut World) -> Box<dyn EditorWindow> {
        Box::new(Blank)
    }

    const LEFT: WindowDescriptor = WindowDescriptor {
        title: "Left",
        dock: DefaultDock::Left,
        create: blank,
    };
    const RIGHT: WindowDescriptor = WindowDescriptor {
        title: "Right",
        dock: DefaultDock::Right,
        create: blank,
    };
    const BOTTOM: WindowDescriptor = WindowDescriptor {
        title: "Bottom",
        dock: DefaultDock::Bottom,
        create: blank,
    };
    const BOTTOM_TOO: WindowDescriptor = WindowDescriptor {
        title: "Bottom Too",
        dock: DefaultDock::Bottom,
        create: blank,
    };

    fn tab_count(state: &UiState) -> usize {
        state.state.iter_all_tabs().count()
    }

    fn leaf_of<'a>(state: &'a UiState, id: &str) -> (NodePath, &'a egui_dock::LeafNode<Tab>) {
        let path = state
            .state
            .find_tab_from(|tab| tab.id_text() == id)
            .unwrap_or_else(|| panic!("no {id} tab"));
        let path = path.node_path();
        (path, state.state.leaf(path).unwrap())
    }

    #[test]
    fn the_default_layout_holds_only_the_viewports() {
        let state = UiState::new();
        let ids: Vec<_> = state
            .state
            .iter_all_tabs()
            .map(|(_, tab)| tab.id_text())
            .collect();
        assert_eq!(ids, ["SceneView", "GameView"]);
    }

    #[test]
    fn opening_an_open_window_shows_it_without_a_second_tab() {
        let (mut world, mut state) = (world(), shared_leaf());
        state.open_window(&mut world, &BOTTOM);
        state.open_window(&mut world, &BOTTOM_TOO);
        state.open_window(&mut world, &BOTTOM);
        assert_eq!(tab_count(&state), 4);
        let (_, leaf) = leaf_of(&state, "Bottom");
        assert_eq!(leaf.tabs()[leaf.active.0].id_text(), "Bottom");
    }

    #[test]
    fn windows_of_one_dock_share_a_leaf_and_each_dock_gets_its_own() {
        let (mut world, mut state) = (world(), shared_leaf());
        for descriptor in [BOTTOM, LEFT, RIGHT, BOTTOM_TOO] {
            state.open_window(&mut world, &descriptor);
        }
        let node = |id| leaf_of(&state, id).0;
        assert_eq!(node("Bottom"), node("Bottom Too"));
        let nodes: std::collections::HashSet<_> = ["SceneView", "Left", "Right", "Bottom"]
            .map(|id| (node(id).surface, node(id).node))
            .into();
        assert_eq!(nodes.len(), 4);
        assert_eq!(node("SceneView"), node("GameView"));
    }

    #[test]
    fn each_default_dock_takes_its_side_and_share_of_the_window() {
        let (mut world, ctx, mut state) = (world(), egui::Context::default(), shared_leaf());
        for descriptor in [LEFT, RIGHT, BOTTOM] {
            state.open_window(&mut world, &descriptor);
        }
        pass(&mut state, &mut world, &ctx);
        let rect = |id| leaf_of(&state, id).1.rect;
        let (left, right, bottom, viewports) = (
            rect("Left"),
            rect("Right"),
            rect("Bottom"),
            rect("SceneView"),
        );

        assert!(left.min.x < 1.0 && left.height() > 590.0, "{left:?}");
        assert!((0.1..0.2).contains(&(left.width() / 800.0)), "{left:?}");
        assert!(right.max.x > 799.0 && right.height() > 590.0, "{right:?}");
        assert!((0.12..0.25).contains(&(right.width() / 800.0)), "{right:?}");
        assert!(
            bottom.min.y >= viewports.max.y - 1.0,
            "{bottom:?} {viewports:?}"
        );
        assert!((bottom.min.x - viewports.min.x).abs() < 1.0);
        assert!(
            (0.15..0.35).contains(&(bottom.height() / 600.0)),
            "{bottom:?}"
        );
    }

    #[test]
    fn a_window_does_not_join_a_same_dock_sibling_in_the_viewport_leaf() {
        let (mut world, mut state) = (world(), shared_leaf());
        state.show_viewport(ActiveViewport::Scene).unwrap();
        state.open_window(&mut world, &BOTTOM);
        // As if the user had dragged Bottom into the viewports' leaf.
        let path = state
            .state
            .find_tab_from(|tab| tab.id_text() == "Bottom")
            .unwrap();
        let bottom = state.state.remove_tab(path).unwrap();
        let viewports = leaf_of(&state, "SceneView").0;
        state.state.leaf_mut(viewports).unwrap().append_tab(bottom);
        state.show_viewport(ActiveViewport::Scene).unwrap();

        state.open_window(&mut world, &BOTTOM_TOO);
        assert_ne!(
            leaf_of(&state, "Bottom Too").0,
            leaf_of(&state, "SceneView").0
        );
        assert_eq!(state.focused_viewport(), Some(ActiveViewport::Scene));
    }

    #[test]
    fn a_window_joins_a_same_dock_sibling_in_a_floating_window() {
        let (mut world, mut state) = (world(), shared_leaf());
        state.open_window(&mut world, &BOTTOM);
        let path = state
            .state
            .find_tab_from(|tab| tab.id_text() == "Bottom")
            .unwrap();
        let bottom = state.state.remove_tab(path).unwrap();
        let floating = state.state.add_window(vec![bottom]);

        state.open_window(&mut world, &BOTTOM_TOO);
        assert_eq!(leaf_of(&state, "Bottom Too").0.surface, floating);
        assert_eq!(tab_count(&state), 4);
    }

    #[test]
    fn a_bottom_window_opens_under_scene_view_wherever_game_view_is() {
        let (mut world, ctx) = (world(), egui::Context::default());
        let mut dock = DockState::new(vec![Tab::GameView]);
        dock.main_surface_mut()
            .split_right(NodeIndex::root(), 0.5, vec![Tab::SceneView]);
        let mut state = ui_state(dock);
        state.open_window(&mut world, &BOTTOM);
        pass(&mut state, &mut world, &ctx);
        let rect = |id| leaf_of(&state, id).1.rect;
        let (bottom, scene) = (rect("Bottom"), rect("SceneView"));
        assert!(
            (bottom.min.x - scene.min.x).abs() < 1.0,
            "{bottom:?} {scene:?}"
        );
        assert!(bottom.min.y >= scene.max.y - 1.0, "{bottom:?} {scene:?}");
    }

    #[test]
    fn opening_windows_leaves_the_keyboard_on_the_viewport() {
        for mut state in [shared_leaf(), split_leaves()] {
            let mut world = world();
            state.show_viewport(ActiveViewport::Game).unwrap();
            for descriptor in [LEFT, BOTTOM, RIGHT, BOTTOM_TOO, LEFT] {
                state.open_window(&mut world, &descriptor);
                assert_eq!(state.focused_viewport(), Some(ActiveViewport::Game));
            }
        }
    }

    #[test]
    fn closing_a_window_drops_it_and_reopening_builds_a_new_one() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static CREATED: AtomicUsize = AtomicUsize::new(0);
        static DROPPED: AtomicUsize = AtomicUsize::new(0);
        struct Counted;
        impl EditorWindow for Counted {
            fn ui(&mut self, _ui: &mut egui::Ui, _cx: &mut WindowContext) {}
        }
        impl Drop for Counted {
            fn drop(&mut self) {
                DROPPED.fetch_add(1, Ordering::SeqCst);
            }
        }
        let counted = WindowDescriptor {
            title: "Counted",
            dock: DefaultDock::Bottom,
            create: |_| {
                CREATED.fetch_add(1, Ordering::SeqCst);
                Box::new(Counted)
            },
        };

        let (mut world, mut state) = (world(), shared_leaf());
        state.open_window(&mut world, &counted);
        let path = state
            .state
            .find_tab_from(|tab| tab.id_text() == "Counted")
            .unwrap();
        drop(state.state.remove_tab(path));
        assert_eq!(DROPPED.load(Ordering::SeqCst), 1);
        assert_eq!(tab_count(&state), 2);

        state.open_window(&mut world, &counted);
        assert_eq!(CREATED.load(Ordering::SeqCst), 2);
        assert_eq!(tab_count(&state), 3);
    }

    #[test]
    fn viewports_cannot_close_or_float_and_windows_can() {
        use egui_dock::TabViewer as _;
        let (mut world, mut drawn) = (world(), DrawnViewports::default());
        let (mut selected, mut inspected) =
            (SelectedEntities::default(), InspectorSelection::Entities);
        let viewer = TabViewer {
            cx: WindowContext {
                world: &mut world,
                selected_entities: &mut selected,
                inspected: &mut inspected,
                open_request: None,
            },
            drawn: &mut drawn,
        };
        let window = Tab::Window(OpenWindow {
            descriptor: LEFT,
            window: Box::new(Blank),
        });
        for (mut tab, movable) in [
            (Tab::SceneView, false),
            (Tab::GameView, false),
            (window, true),
        ] {
            assert_eq!(viewer.is_closeable(&tab), movable);
            assert_eq!(viewer.allowed_in_windows(&mut tab), movable);
        }
    }

    #[test]
    fn a_switch_in_a_shared_leaf_survives_later_passes() {
        let (mut world, ctx, mut state) = (world(), egui::Context::default(), shared_leaf());
        pass(&mut state, &mut world, &ctx);
        assert_eq!(state.active_viewport, ActiveViewport::Scene);

        state.show_viewport(ActiveViewport::Game).unwrap();
        assert_eq!(state.active_viewport, ActiveViewport::Game);
        pass(&mut state, &mut world, &ctx);
        pass(&mut state, &mut world, &ctx);
        assert_eq!(state.active_viewport, ActiveViewport::Game);
        assert!(state.viewport_rect.is_positive());
    }

    #[test]
    fn a_switch_between_split_leaves_survives_later_passes() {
        let (mut world, ctx, mut state) = (world(), egui::Context::default(), split_leaves());
        pass(&mut state, &mut world, &ctx);
        assert_eq!(state.active_viewport, ActiveViewport::Scene);
        let scene_rect = state.viewport_rect;

        state.show_viewport(ActiveViewport::Game).unwrap();
        pass(&mut state, &mut world, &ctx);
        pass(&mut state, &mut world, &ctx);
        assert_eq!(state.active_viewport, ActiveViewport::Game);
        assert_ne!(state.viewport_rect, scene_rect);

        state.show_viewport(ActiveViewport::Scene).unwrap();
        pass(&mut state, &mut world, &ctx);
        pass(&mut state, &mut world, &ctx);
        assert_eq!(state.active_viewport, ActiveViewport::Scene);
        assert_eq!(state.viewport_rect, scene_rect);
    }

    #[test]
    fn a_despawned_entity_is_dropped_from_the_selection_before_the_panels_draw() {
        let (mut world, ctx, mut state) = (world(), egui::Context::default(), shared_leaf());
        let kept = world.spawn_empty().id();
        let gone = world.spawn_empty().id();
        state.selected_entities.select_replace(kept);
        state.selected_entities.select_maybe_add(gone, true);
        world.despawn(gone);

        pass(&mut state, &mut world, &ctx);

        assert_eq!(state.selected_entities.as_slice(), [kept]);
    }

    #[test]
    fn showing_a_tab_in_a_collapsed_leaf_fails_and_changes_nothing() {
        let mut state = split_leaves();
        let path = state
            .state
            .find_tab_from(|tab| matches!(tab, Tab::GameView))
            .unwrap();
        state.state[path.surface][path.node].set_collapsed(true);
        assert!(state.show_viewport(ActiveViewport::Game).is_err());
        assert_eq!(state.active_viewport, ActiveViewport::Scene);
        assert_eq!(state.state.focused_leaf(), None);
    }

    #[test]
    fn showing_a_closed_tab_fails_and_changes_nothing() {
        let mut state = ui_state(DockState::new(vec![Tab::SceneView]));
        assert!(state.show_viewport(ActiveViewport::Game).is_err());
        assert_eq!(state.active_viewport, ActiveViewport::Scene);
    }

    #[test]
    fn the_only_viewport_drawn_wins_and_the_focused_one_breaks_a_tie() {
        use ActiveViewport::{Game, Scene};
        let rect = Some(egui::Rect::EVERYTHING);
        let scene = DrawnViewports {
            scene: rect,
            game: None,
        };
        let game = DrawnViewports {
            scene: None,
            game: rect,
        };
        let both = DrawnViewports {
            scene: rect,
            game: rect,
        };
        let neither = DrawnViewports::default();

        assert_eq!(resolve_viewport(Game, &scene, Some(Game)), Scene);
        assert_eq!(resolve_viewport(Scene, &game, None), Game);
        assert_eq!(resolve_viewport(Scene, &both, Some(Game)), Game);
        assert_eq!(resolve_viewport(Game, &both, None), Game);
        assert_eq!(resolve_viewport(Game, &neither, Some(Scene)), Game);
    }

    fn key(key: egui::Key, pressed: bool) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn tab(pressed: bool) -> egui::Event {
        key(egui::Key::Tab, pressed)
    }

    fn click(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    /// The editor's frames, headless: the key filter, then one egui pass over a menu bar with a
    /// File menu and the dock, as `show_ui_system` draws them.
    struct Frames {
        world: World,
        ctx: egui::Context,
        context: Entity,
        file_button: egui::Rect,
        file_menu_open: bool,
    }

    impl Frames {
        /// Starts as the editor does, with the engine's default keyboard resources.
        fn start(ui_state: UiState) -> Self {
            use bevy::ecs::system::RunSystemOnce;
            let mut world = world();
            world.insert_resource(ui_state);
            world.init_resource::<KeyboardOnGame>();
            world.init_resource::<KeyboardOnSceneView>();
            world.run_system_once(keyboard_to_the_first_view).unwrap();
            let context = world.spawn((PrimaryEguiContext, EguiInput::default())).id();
            Self {
                world,
                ctx: egui::Context::default(),
                context,
                file_button: egui::Rect::NOTHING,
                file_menu_open: false,
            }
        }

        /// One frame with `events`; returns the events egui got.
        fn run(&mut self, events: Vec<egui::Event>) -> Vec<egui::Event> {
            use bevy::ecs::system::RunSystemOnce;
            self.world.get_mut::<EguiInput>(self.context).unwrap().0 = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                events,
                ..default()
            };
            self.world.run_system_once(keep_keys_from_egui).unwrap();
            let input = self.world.get::<EguiInput>(self.context).unwrap().0.clone();
            let received = input.events.clone();
            let (world, mut file_button, mut file_menu_open) =
                (&mut self.world, egui::Rect::NOTHING, false);
            let mut output = self.ctx.run_ui(input, |ui| {
                world.resource_scope::<UiState, _>(|world, mut ui_state| {
                    egui::Panel::top("menu_bar").show(ui, |ui| {
                        egui::MenuBar::new().ui(ui, |ui| {
                            let menu = ui.menu_button("File", |ui| {
                                file_menu_open = true;
                                let _ = ui.button("Quit");
                            });
                            file_button = menu.response.rect;
                        });
                    });
                    ui_state.ui(world, ui);
                });
            });
            output.textures_delta.clear();
            (self.file_button, self.file_menu_open) = (file_button, file_menu_open);
            received
        }

        fn keyboard_on_game(&self) -> bool {
            self.world.resource::<KeyboardOnGame>().0
        }

        fn keyboard_on_scene_view(&self) -> bool {
            self.world.resource::<KeyboardOnSceneView>().0
        }

        fn widget_focused(&self) -> bool {
            self.ctx.memory(|memory| memory.focused().is_some())
        }

        /// Presses Tab until the Game View's tab title has egui's focus.
        fn tab_to_the_game_view_title(&mut self) {
            for _ in 0..10 {
                if self.ctx.memory(|memory| memory.focused()) == Some(game_view_title()) {
                    return;
                }
                self.run(vec![tab(true), tab(false)]);
            }
            panic!("Tab never reached the Game View tab title");
        }
    }

    /// The id egui_dock 0.21 gives the title of the default leaf's second tab (`leaf.rs`).
    fn game_view_title() -> egui::Id {
        egui::Id::new("egui_dock::DockArea")
            .with((SurfaceIndex::main(), "surface"))
            .with((NodeIndex::root(), "node"))
            .with((1_usize, "tab"))
    }

    /// Enter on the Game View's tab title, reached with Tab from the Scene View, shows the Game
    /// View and hands it the keyboard: the title does not keep egui's focus.
    #[test]
    fn enter_on_the_game_view_tab_title_gives_the_game_the_keyboard() {
        let mut frames = Frames::start(UiState::new());
        frames.run(vec![]);
        frames.tab_to_the_game_view_title();
        assert!(!frames.keyboard_on_game());

        frames.run(vec![key(egui::Key::Enter, true)]);
        assert_eq!(
            frames.world.resource::<UiState>().active_viewport,
            ActiveViewport::Game
        );
        assert!(!frames.widget_focused(), "the tab title kept egui's focus");
        assert!(frames.keyboard_on_game());
        frames.run(vec![key(egui::Key::Enter, false)]);
        assert!(frames.keyboard_on_game());
    }

    /// Showing the Game View as `editor_set_view` does drops a widget's focus, as a click would.
    /// Only on the switch: a widget focused while the Game View stays shown takes the keyboard.
    #[test]
    fn showing_the_game_view_drops_egui_focus_once() {
        let mut frames = Frames::start(UiState::new());
        frames.run(vec![]);
        frames.run(vec![tab(true), tab(false)]);
        assert!(frames.widget_focused(), "Tab focused no widget");

        frames
            .world
            .resource_mut::<UiState>()
            .show_viewport(ActiveViewport::Game)
            .unwrap();
        frames.run(vec![]);
        assert!(!frames.widget_focused(), "the widget kept egui's focus");
        assert!(frames.keyboard_on_game());

        frames
            .ctx
            .memory_mut(|memory| memory.request_focus(game_view_title()));
        frames.run(vec![]);
        frames.run(vec![]);
        assert!(frames.widget_focused(), "a later focus was dropped");
        assert!(!frames.keyboard_on_game());
    }

    /// The view shown owns the keyboard from the first frame, before anything is clicked.
    #[test]
    fn the_view_shown_owns_the_keyboard_from_the_first_frame() {
        let mut scene = Frames::start(UiState::new());
        assert!(scene.keyboard_on_scene_view() && !scene.keyboard_on_game());
        scene.run(vec![]);
        assert!(scene.keyboard_on_scene_view() && !scene.keyboard_on_game());

        // As if the editor started on the Game View: its tab active, nothing clicked.
        let mut state = UiState::new();
        let path = state
            .state
            .find_tab_from(|tab| matches!(tab, Tab::GameView))
            .unwrap();
        state.state.set_active_tab(path).unwrap();
        state.active_viewport = ActiveViewport::Game;
        let mut game = Frames::start(state);
        assert!(game.keyboard_on_game() && !game.keyboard_on_scene_view());
        game.run(vec![tab(true), tab(false)]);
        assert!(!game.widget_focused(), "Tab focused the menu bar");
        assert!(game.keyboard_on_game());
    }

    /// With the Game View focused, an open menu takes the keyboard: Escape reaches egui and
    /// closes it, and the game has the keyboard again once it is closed.
    #[test]
    fn an_open_menu_owns_the_keyboard() {
        let mut state = UiState::new();
        state.show_viewport(ActiveViewport::Game).unwrap();
        let mut frames = Frames::start(state);
        frames.run(vec![]);
        assert!(frames.keyboard_on_game());

        let at = frames.file_button.center();
        frames.run(vec![egui::Event::PointerMoved(at), click(at, true)]);
        frames.run(vec![click(at, false)]);
        frames.run(vec![]);
        assert!(frames.file_menu_open, "the click did not open the menu");
        assert!(!frames.keyboard_on_game());

        let escape = key(egui::Key::Escape, true);
        let received = frames.run(vec![escape.clone()]);
        assert!(received.contains(&escape), "Escape was kept from egui");
        assert!(
            !frames.keyboard_on_game(),
            "the game owns the keyboard the frame after Escape"
        );
        frames.run(vec![key(egui::Key::Escape, false)]);
        assert!(!frames.file_menu_open, "Escape did not close the menu");
        assert!(frames.keyboard_on_game());
    }

    /// Tab while the Game View has the keyboard focuses no widget; otherwise, as while the Scene
    /// View or a text field has it, egui takes Tab as before.
    #[test]
    fn tab_moves_egui_focus_unless_the_game_view_has_the_keyboard() {
        use bevy::ecs::system::RunSystemOnce;

        let text = egui::Event::Text("x".into());
        let focused_after_tab = |on_game: bool, on_scene_view: bool| {
            let mut world = World::new();
            world.insert_resource(KeyboardOnGame(on_game));
            world.insert_resource(KeyboardOnSceneView(on_scene_view));
            let context = world
                .spawn((
                    PrimaryEguiContext,
                    EguiInput(egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(800.0, 600.0),
                        )),
                        events: vec![tab(true), text.clone(), tab(false)],
                        ..default()
                    }),
                ))
                .id();
            world.run_system_once(keep_keys_from_egui).unwrap();
            let input = world.get::<EguiInput>(context).unwrap().0.clone();
            assert!(
                input.events.contains(&tab(false)),
                "the release was dropped"
            );
            assert_eq!(input.events.contains(&text), !on_game);
            let ctx = egui::Context::default();
            let mut output = ctx.run_ui(input, |ui| {
                let _ = ui.button("File");
            });
            output.textures_delta.clear();
            ctx.memory(|memory| memory.focused().is_some())
        };
        assert!(!focused_after_tab(true, false));
        assert!(focused_after_tab(false, true));
        assert!(focused_after_tab(false, false));
    }
}
