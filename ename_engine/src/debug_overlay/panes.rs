//! The debug overlay's panes (`overlay.debug`, `F3`): per host camera, a column of feathers panes
//! down the left and one down the right of its viewport, showing the [`DebugPane`]s,
//! [`DebugSection`]s and [`DebugRow`]s under the [`DebugOverlayContent`] root. Panes on one side
//! stack top to bottom. `panes/content.rs` says how other code adds panes, sections and rows.

pub(crate) mod content;

use std::time::Duration;

use bevy::{
    feathers::{
        FeathersCorePlugin,
        constants::fonts,
        containers::{pane, pane_body, pane_header},
        dark_theme::create_dark_theme,
        display::{label, label_dim},
        theme::{SemanticToken, ThemeBackgroundColor, ThemeToken, ThemedText, UiTheme},
        tokens,
    },
    prelude::*,
    scene::{SpawnSceneError, WorldSceneExt},
    text::{FontSize, FontSourceTemplate},
    time::common_conditions::on_real_timer,
};

pub use content::{
    DebugCells, DebugOverlayContent, DebugPane, DebugPaneSide, DebugRow, DebugRowSource,
    DebugRowSystem, DebugSection,
};

use content::{DebugOverlayValues, DebugWarnings, Layout, PaneLayout};

use super::DebugOverlays;
use crate::camera::MainCameraFilter;

/// How often the values are re-texted.
const REFRESH: Duration = Duration::from_millis(250);
/// Above game UI.
const OVERLAY_Z: i32 = 1 << 20;
const TEXT_SIZE: FontSize = FontSize::Px(12.0);
const MARGIN: f32 = 8.0;
const MIN_PANE_WIDTH: f32 = 190.0;

/// Pane colours of our own, so the panes can be translucent over the scene.
const PANE_BG: ThemeToken = ThemeToken::new_static("ename.debug_overlay.bg");
const PANE_HEADER_BG: ThemeToken = ThemeToken::new_static("ename.debug_overlay.header.bg");
const PANE_BG_COLOR: SemanticToken = SemanticToken::new_static("ename.debug_overlay.bg");
const PANE_HEADER_BG_COLOR: SemanticToken =
    SemanticToken::new_static("ename.debug_overlay.header.bg");

/// A camera that gets a debug overlay while `overlay.debug` is on. The `MainCameraFilter`
/// camera gets one without it.
#[derive(Component, Reflect, Clone, Copy, Debug, Default)]
#[reflect(Component, Default)]
pub struct DebugOverlayHost;

/// On an overlay root: the camera it reports on. Not reflected, so stages never save it.
#[derive(Component, Debug)]
#[relationship(relationship_target = DebugOverlayRoots)]
pub struct DebugOverlayOf(pub Entity);

/// On a host camera: its overlay roots, despawned with it.
#[derive(Component, Debug)]
#[relationship_target(relationship = DebugOverlayOf, linked_spawn)]
pub struct DebugOverlayRoots(Vec<Entity>);

/// The overlay's refresh, in `Update`, four times a second of real time while it is shown and
/// when a host gets an overlay. Both sets share one run condition, so code that gathers what its
/// rows show runs in [`DebugOverlaySystems::Gather`] exactly when the rows are read.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DebugOverlaySystems {
    /// Before the rows are read: where game code samples the values its rows format.
    Gather,
    /// The rows are read and the panes re-texted.
    Refresh,
}

/// The parent of both [`DebugOverlaySystems`], holding their one run condition.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct DebugOverlayTick;

/// On an overlay root: its left and right columns.
#[derive(Component, Clone, Copy, Debug)]
struct Columns {
    left: Entity,
    right: Entity,
}

impl Columns {
    fn of(&self, side: DebugPaneSide) -> Entity {
        match side {
            DebugPaneSide::Left => self.left,
            DebugPaneSide::Right => self.right,
        }
    }
}

/// Present when feathers draws the panes; without it the roots get values but no panes.
#[derive(Resource, Debug)]
struct PanesDrawn;

/// On an overlay root: the layout its panes were built from, and the nodes built for it.
#[derive(Component, Debug)]
struct BuiltPanes {
    layout: Layout,
    panes: Vec<BuiltPane>,
}

#[derive(Clone, Debug)]
struct BuiltPane {
    node: Entity,
    sections: BuiltSections,
}

/// Per section: its grid node, and per row the label and value cells.
type BuiltSections = Vec<(Entity, Vec<Vec<Entity>>)>;

pub(super) fn build(app: &mut App) {
    content::build(app);
    app.register_type::<DebugOverlayHost>()
        .configure_sets(
            Update,
            (
                (DebugOverlaySystems::Gather, DebugOverlaySystems::Refresh)
                    .chain()
                    .in_set(DebugOverlayTick),
                DebugOverlayTick.run_if((|overlays: Res<DebugOverlays>| overlays.debug).and_then(
                    on_real_timer(REFRESH).or_else(any_match_filter::<Added<DebugOverlayOf>>),
                )),
            ),
        )
        .add_systems(
            Update,
            (
                reconcile_roots.before(DebugOverlayTick),
                refresh_overlays.in_set(DebugOverlaySystems::Refresh),
            ),
        );
}

/// Feathers draws the panes; without `FeathersCorePlugin` the roots stay empty.
pub(super) fn finish(app: &mut App) {
    if !app.is_plugin_added::<FeathersCorePlugin>() {
        return;
    }
    if let Some(mut theme) = app.world_mut().get_resource_mut::<UiTheme>()
        && theme.0.token_assignments.is_empty()
    {
        *theme = UiTheme(create_dark_theme());
    }
    app.insert_resource(PanesDrawn)
        .add_systems(Update, add_pane_colors.run_if(resource_changed::<UiTheme>));
}

/// Adds the panes' colours to a theme that lacks them, derived from its pane colours.
fn add_pane_colors(mut theme: ResMut<UiTheme>) {
    let props = &theme.0;
    let missing = |token: &ThemeToken| !props.token_assignments.contains_key(token);
    if !missing(&PANE_BG) && !missing(&PANE_HEADER_BG) {
        return;
    }
    let base = |token, fallback: Color| {
        if missing(&token) {
            fallback
        } else {
            props.color(&token)
        }
    };
    let body = base(tokens::PANE_BODY_BG, Color::srgb(0.13, 0.13, 0.14)).with_alpha(0.86);
    let header = base(tokens::PANE_HEADER_BG, Color::srgb(0.09, 0.09, 0.1)).with_alpha(0.92);
    for (token, semantic, color) in [
        (PANE_BG, PANE_BG_COLOR, body),
        (PANE_HEADER_BG, PANE_HEADER_BG_COLOR, header),
    ] {
        let props = &mut theme.0;
        if !props.token_assignments.contains_key(&token) {
            props.token_assignments.insert(token, semantic.clone());
            props.semantic_base.entry(semantic).or_insert(color);
        }
    }
}

/// Gives every qualifying host an overlay root and despawns the roots of hosts that no longer
/// qualify.
fn reconcile_roots(
    mut commands: Commands,
    overlays: Res<DebugOverlays>,
    hosts: Query<Entity, (With<Camera>, With<DebugOverlayHost>)>,
    main_camera: Query<Entity, MainCameraFilter>,
    roots: Query<(Entity, &DebugOverlayOf)>,
) {
    if !overlays.debug && roots.is_empty() {
        return;
    }
    let wanted = overlays
        .debug
        .then(|| hosts.iter().chain(main_camera.single().ok()))
        .into_iter()
        .flatten();
    let roots = roots.iter().map(|(root, of)| (root, of.0));
    let (despawn, spawn) = reconcile(wanted, roots);
    for root in despawn {
        commands.entity(root).despawn();
    }
    for host in spawn {
        spawn_root(&mut commands, host);
    }
}

/// The `(root, host)` pairs to despawn and the hosts to give a root, so each wanted host has
/// exactly one. A host can be wanted twice: the main camera may also be a `DebugOverlayHost`.
pub(crate) fn reconcile(
    wanted: impl IntoIterator<Item = Entity>,
    roots: impl IntoIterator<Item = (Entity, Entity)>,
) -> (Vec<Entity>, Vec<Entity>) {
    let mut missing: bevy::ecs::entity::EntityHashSet = wanted.into_iter().collect();
    let mut despawn = Vec::new();
    for (root, host) in roots {
        // The first root of a wanted host stays; later ones and unwanted ones go.
        if !missing.remove(&host) {
            despawn.push(root);
        }
    }
    let mut spawn: Vec<Entity> = missing.into_iter().collect();
    spawn.sort();
    (despawn, spawn)
}

/// A root covering the host's viewport, with a column down each side that its panes stack in.
fn spawn_root(commands: &mut Commands, host: Entity) {
    let root = commands
        .spawn((
            Name::new("Debug overlay"),
            DebugOverlayOf(host),
            UiTargetCamera(host),
            Node {
                position_type: PositionType::Absolute,
                width: percent(100),
                height: percent(100),
                ..default()
            },
            GlobalZIndex(OVERLAY_Z),
            Pickable::IGNORE,
        ))
        .id();
    let column = |side: DebugPaneSide| {
        let (left, right) = match side {
            DebugPaneSide::Left => (px(MARGIN), Val::Auto),
            DebugPaneSide::Right => (Val::Auto, px(MARGIN)),
        };
        (
            Node {
                position_type: PositionType::Absolute,
                top: px(MARGIN),
                left,
                right,
                min_width: px(MIN_PANE_WIDTH),
                flex_direction: FlexDirection::Column,
                // Panes on one side share one width.
                align_items: AlignItems::Stretch,
                row_gap: px(MARGIN),
                ..default()
            },
            Pickable::IGNORE,
            ChildOf(root),
        )
    };
    let left = commands.spawn(column(DebugPaneSide::Left)).id();
    let right = commands.spawn(column(DebugPaneSide::Right)).id();
    commands.entity(root).insert(Columns { left, right });
}

/// Every refresh: the content's layout, each overlay's values, and its panes, rebuilt where the
/// layout changed. Exclusive, since row systems run with `run_system_with`.
pub(crate) fn refresh_overlays(world: &mut World) {
    let mut warnings = world.remove_resource::<DebugWarnings>().unwrap_or_default();
    warnings.prune(world);
    let layout = content::layout(world, &mut warnings);
    let drawn = world.contains_resource::<PanesDrawn>();
    let mut roots = world.query::<(Entity, &DebugOverlayOf)>();
    let roots: Vec<(Entity, Entity)> = roots.iter(world).map(|(root, of)| (root, of.0)).collect();
    for (root, host) in roots {
        // Hidden views stay current too, so switching views never shows an empty overlay.
        if world.get::<Camera>(host).is_none() {
            continue;
        }
        let values = content::values(world, &layout, host, &mut warnings);
        // A row's system may have despawned the root.
        if world.get_entity(root).is_err() {
            continue;
        }
        if drawn {
            sync_panes(world, root, &layout, &values);
        }
        world.entity_mut(root).insert(values);
    }
    world.insert_resource(warnings);
}

/// Rebuilds the root's panes when its layout is stale, then writes values and visibility.
fn sync_panes(world: &mut World, root: Entity, layout: &Layout, values: &DebugOverlayValues) {
    let Some(&columns) = world.get::<Columns>(root) else {
        return;
    };
    if world
        .get::<BuiltPanes>(root)
        .is_none_or(|built| built.layout != *layout)
    {
        if let Some(built) = world.entity_mut(root).take::<BuiltPanes>() {
            for pane in built.panes {
                if let Ok(node) = world.get_entity_mut(pane.node) {
                    node.despawn();
                }
            }
        }
        let mut panes = Vec::new();
        for pane in &layout.0 {
            match build_pane(world, columns.of(pane.side), pane) {
                Ok(built) => panes.push(built),
                Err(error) => {
                    // Logged once: an empty build of this layout is kept, so it is not retried
                    // until the layout changes.
                    warn!(
                        "Debug overlay {root}: could not build pane {:?}: {error}",
                        pane.title
                    );
                    for built in panes {
                        world.entity_mut(built.node).despawn();
                    }
                    world.entity_mut(root).insert(BuiltPanes {
                        layout: layout.clone(),
                        panes: Vec::new(),
                    });
                    return;
                }
            }
        }
        world.entity_mut(root).insert(BuiltPanes {
            layout: layout.clone(),
            panes,
        });
    }
    let Some(built) = world.get::<BuiltPanes>(root) else {
        return;
    };
    let built = built.panes.clone();
    for (pane, built) in layout.0.iter().zip(built) {
        let shown = values.shows_pane(pane);
        set_display(world, built.node, shown.then_some(Display::Flex));
        for (section, (node, rows)) in pane.sections.iter().zip(built.sections) {
            set_display(world, node, values.shows(section).then_some(Display::Grid));
            for (row, cells) in section.rows.iter().zip(rows) {
                let row_values = values.row(row.entity);
                let display = row_values.is_some().then_some(Display::Flex);
                for (column, cell) in cells.into_iter().enumerate() {
                    set_display(world, cell, display);
                    if let Some(text) =
                        row_values.and_then(|v| column.checked_sub(1).and_then(|c| v.get(c)))
                        && let Some(mut value) = world.get_mut::<Text>(cell)
                        && value.0 != *text
                    {
                        value.0.clone_from(text);
                    }
                }
            }
        }
    }
}

/// `None` hides the node.
fn set_display(world: &mut World, node: Entity, display: Option<Display>) {
    let display = display.unwrap_or(Display::None);
    if let Some(mut node) = world.get_mut::<Node>(node)
        && node.display != display
    {
        node.display = display;
    }
}

/// Spawns one feathers pane at the end of `column`, with one grid per section, all hidden until
/// valued. Nothing is left behind when it fails.
fn build_pane(
    world: &mut World,
    column: Entity,
    layout: &PaneLayout,
) -> Result<BuiltPane, SpawnSceneError> {
    let mut pane = world.spawn_scene(bsn! { @pane() Node { display: Display::None } })?;
    pane.insert((Pickable::IGNORE, ChildOf(column)));
    let node = pane.id();
    let sections = fill_pane(world, node, layout);
    if sections.is_err() {
        world.entity_mut(node).despawn();
    }
    Ok(BuiltPane {
        node,
        sections: sections?,
    })
}

/// The header and body of the pane `node`; per section its grid node and row cells.
fn fill_pane(
    world: &mut World,
    node: Entity,
    layout: &PaneLayout,
) -> Result<BuiltSections, SpawnSceneError> {
    let title = layout.title.to_string();
    let mut header = world.spawn_scene(bsn! {
        @pane_header()
        Node { min_height: px(24), padding: px(4) }
        ThemeBackgroundColor(PANE_HEADER_BG)
    })?;
    header.insert((Pickable::IGNORE, ChildOf(node)));
    let header = header.id();
    let mut text = world.spawn_scene(bsn! { Text(title) ThemedText })?;
    text.insert((Pickable::IGNORE, ChildOf(header)));
    let mut body = world.spawn_scene(bsn! {
        @pane_body()
        Node { row_gap: px(6), padding: px(6) }
        ThemeBackgroundColor(PANE_BG)
    })?;
    body.insert((Pickable::IGNORE, ChildOf(node)));
    let body = body.id();
    let mut sections = Vec::new();
    for section in &layout.sections {
        let columns = u16::try_from(section.columns).unwrap_or(u16::MAX);
        let grid = world
            .spawn((
                Node {
                    display: Display::None,
                    grid_template_columns: vec![
                        RepeatedGridTrack::flex(1, 1.0),
                        RepeatedGridTrack::auto(columns),
                    ],
                    column_gap: px(12),
                    row_gap: px(1),
                    ..default()
                },
                Pickable::IGNORE,
                ChildOf(body),
            ))
            .id();
        if let Some(title) = &section.title {
            let title = spawn_cell(world, grid, small(title.to_string()), JustifySelf::Start)?;
            if let Some(mut node) = world.get_mut::<Node>(title) {
                node.grid_column = GridPlacement::span(columns.saturating_add(1));
            }
        }
        if let Some(header) = &section.header {
            // Padded, so the rows start on a line of their own.
            let mut header = header.iter().map(|text| text.to_string());
            let first = header.next().unwrap_or_default();
            spawn_cell(world, grid, small_dim(first), JustifySelf::Start)?;
            for _ in 0..section.columns {
                let text = header.next().unwrap_or_default();
                spawn_cell(world, grid, mono_dim(text), JustifySelf::End)?;
            }
        }
        let mut rows = Vec::new();
        for row in &section.rows {
            let mut cells = vec![spawn_cell(
                world,
                grid,
                small_dim(row.label.to_string()),
                JustifySelf::Start,
            )?];
            for _ in 0..section.columns {
                cells.push(spawn_cell(world, grid, mono(), JustifySelf::End)?);
            }
            for &cell in &cells {
                set_display(world, cell, None);
            }
            rows.push(cells);
        }
        sections.push((grid, rows));
    }
    Ok(sections)
}

fn spawn_cell(
    world: &mut World,
    grid: Entity,
    scene: impl Scene,
    justify: JustifySelf,
) -> Result<Entity, SpawnSceneError> {
    let mut cell = world.spawn_scene(scene)?;
    cell.insert((Pickable::IGNORE, ChildOf(grid)));
    let id = cell.id();
    if let Some(mut node) = world.get_mut::<Node>(id) {
        node.justify_self = justify;
    }
    Ok(id)
}

fn small(text: String) -> impl Scene {
    bsn! { @label(text) TextFont { font_size: TEXT_SIZE } }
}

fn small_dim(text: String) -> impl Scene {
    bsn! { @label_dim(text) TextFont { font_size: TEXT_SIZE } }
}

fn mono_dim(text: String) -> impl Scene {
    bsn! {
        @label_dim(text)
        TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: TEXT_SIZE }
    }
}

fn mono() -> impl Scene {
    bsn! {
        @label("")
        TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: TEXT_SIZE }
    }
}
