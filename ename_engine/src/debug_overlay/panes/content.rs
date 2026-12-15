//! What the debug overlay shows: panes, sections and rows as entities under one
//! [`DebugOverlayContent`] root. Every host's overlay is a view of them, so content outlives the
//! overlay and other code adds to it at runtime by spawning, and removes by despawning.
//!
//! ```ignore
//! fn add_panes(mut commands: Commands, scene: Single<Entity, With<StatsSceneSection>>) {
//!     // A pane of its own on the left, with one section.
//!     commands.spawn((
//!         DebugPane::new("Streaming", DebugPaneSide::Left, 0),
//!         children![(
//!             DebugSection::new(0).with_header(["", "tiles"]),
//!             children![DebugRow::system("Loaded", 0, loaded_tiles)],
//!         )],
//!     ));
//!     // One row in a section of the built-in Statistics pane.
//!     commands.spawn((DebugRow::diagnostic("Bodies", 20, BODY_COUNT), ChildOf(*scene)));
//! }
//!
//! fn loaded_tiles(_host: In<Entity>, tiles: Query<(), With<Tile>>) -> Option<DebugCells> {
//!     Some(DebugCells::one(tiles.iter().count().to_string()))
//! }
//! ```
//!
//! The built-in Statistics pane is spawned in `PreStartup`, so add to it from `Startup` on.

use std::borrow::Cow;

use bevy::{
    diagnostic::{DiagnosticPath, DiagnosticsStore},
    ecs::{
        entity::EntityHashMap,
        system::{BoxedSystem, RegisteredSystemError, SystemHandle, SystemId},
    },
    platform::collections::HashSet,
    prelude::*,
};

/// The root of the overlay content; its children are the [`DebugPane`]s. One exists from
/// `PreStartup` on.
#[derive(Component, Debug, Default)]
#[require(Name = Name::new("Debug overlay content"))]
pub struct DebugOverlayContent;

/// Which side of the view a pane stacks on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DebugPaneSide {
    Left,
    #[default]
    Right,
}

/// A titled pane of the debug overlay; its children are the [`DebugSection`]s. It is a child of
/// the [`DebugOverlayContent`] root, and a pane spawned without a parent is put there.
#[derive(Component, Clone, Debug, PartialEq)]
#[require(Name)]
pub struct DebugPane {
    pub title: Cow<'static, str>,
    pub side: DebugPaneSide,
    /// Panes on one side stack top to bottom by ascending order; ties keep their order among the
    /// root's children.
    pub order: i32,
}

impl DebugPane {
    pub fn new(title: impl Into<Cow<'static, str>>, side: DebugPaneSide, order: i32) -> Self {
        Self {
            title: title.into(),
            side,
            order,
        }
    }
}

/// A group of rows in a pane, drawn as one grid. Its rows are its children; it is a child of a
/// [`DebugPane`].
///
/// `title` and `header` are optional parts of one presentation value, so they are fields
/// rather than marker components.
#[derive(Component, Clone, Debug, PartialEq)]
#[require(Name)]
pub struct DebugSection {
    /// Shown above the rows when set.
    pub title: Option<Cow<'static, str>>,
    /// A dim header row: the first entry heads the label column, the rest head the value
    /// columns. Without one the section has a single value column.
    pub header: Option<Vec<Cow<'static, str>>>,
    /// Sections are shown by ascending order; ties keep their order among the pane's children.
    pub order: i32,
}

impl DebugSection {
    pub fn new(order: i32) -> Self {
        Self {
            title: None,
            header: None,
            order,
        }
    }

    pub fn titled(title: impl Into<Cow<'static, str>>, order: i32) -> Self {
        Self {
            title: Some(title.into()),
            ..Self::new(order)
        }
    }

    pub fn with_header<S: Into<Cow<'static, str>>>(
        mut self,
        header: impl IntoIterator<Item = S>,
    ) -> Self {
        self.header = Some(header.into_iter().map(Into::into).collect());
        self
    }

    /// The number of value cells each row shows: one per header entry after the first, at
    /// least one.
    pub fn value_columns(&self) -> usize {
        self.header
            .as_ref()
            .map_or(1, |header| header.len().saturating_sub(1).max(1))
    }
}

/// A row of the debug overlay; a child of a [`DebugSection`]. Spawn to add, despawn to remove.
#[derive(Component, Debug)]
#[require(Name)]
pub struct DebugRow {
    pub label: Cow<'static, str>,
    /// Rows are shown by ascending order; ties keep their order among the section's children.
    pub order: i32,
    pub source: DebugRowSource,
}

impl DebugRow {
    /// A row whose cells come from `system`, run once per overlay with its host camera. The row
    /// owns the system: despawning the row unregisters it. A system's `Local` state is shared by
    /// all hosts.
    pub fn system<M>(
        label: impl Into<Cow<'static, str>>,
        order: i32,
        system: impl IntoSystem<In<Entity>, Option<DebugCells>, M>,
    ) -> Self {
        Self {
            label: label.into(),
            order,
            source: DebugRowSource::System(DebugRowSystem(RowSystem::Pending(Some(Box::new(
                IntoSystem::into_system(system),
            ))))),
        }
    }

    /// A row showing a Bevy diagnostic's latest value.
    pub fn diagnostic(
        label: impl Into<Cow<'static, str>>,
        order: i32,
        path: DiagnosticPath,
    ) -> Self {
        Self {
            label: label.into(),
            order,
            source: DebugRowSource::Diagnostic(path),
        }
    }
}

/// Where a [`DebugRow`]'s cells come from.
#[derive(Debug)]
pub enum DebugRowSource {
    /// The diagnostic's latest value with its suffix, in one cell; whole numbers without
    /// decimals, others with two. Hidden while the diagnostic is missing, disabled or unmeasured.
    Diagnostic(DiagnosticPath),
    /// A system given the host camera, returning one cell per value column; `None` hides the
    /// row. Build it with [`DebugRow::system`].
    System(DebugRowSystem),
}

/// A row's system, registered by the overlay the first time it is shown.
pub struct DebugRowSystem(RowSystem);

enum RowSystem {
    Pending(Option<BoxedSystem<In<Entity>, Option<DebugCells>>>),
    /// The strong handle: dropping it with the row despawns the system entity.
    Registered(SystemHandle<In<Entity>, Option<DebugCells>>),
}

impl std::fmt::Debug for DebugRowSystem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            RowSystem::Pending(_) => f.write_str("DebugRowSystem(pending)"),
            RowSystem::Registered(handle) => write!(f, "DebugRowSystem({:?})", handle.entity()),
        }
    }
}

/// The cells of one row, one per value column.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DebugCells(pub Vec<String>);

impl DebugCells {
    pub fn one(text: impl Into<String>) -> Self {
        Self(vec![text.into()])
    }
}

impl<S: Into<String>> FromIterator<S> for DebugCells {
    fn from_iter<I: IntoIterator<Item = S>>(iter: I) -> Self {
        Self(iter.into_iter().map(Into::into).collect())
    }
}

impl<S: Into<String>, const N: usize> From<[S; N]> for DebugCells {
    fn from(cells: [S; N]) -> Self {
        cells.into_iter().collect()
    }
}

/// The sorted content as the overlay draws it. An overlay built from a different layout is
/// rebuilt, which catches spawns, despawns, field edits, reparenting and child swaps.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Layout(pub Vec<PaneLayout>);

impl Layout {
    pub(crate) fn sections(&self) -> impl Iterator<Item = &SectionLayout> {
        self.0.iter().flat_map(|pane| &pane.sections)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PaneLayout {
    pub entity: Entity,
    pub side: DebugPaneSide,
    pub order: i32,
    pub title: Cow<'static, str>,
    pub sections: Vec<SectionLayout>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SectionLayout {
    pub entity: Entity,
    pub order: i32,
    pub title: Option<Cow<'static, str>>,
    pub header: Option<Vec<Cow<'static, str>>>,
    pub columns: usize,
    pub rows: Vec<RowLayout>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RowLayout {
    pub entity: Entity,
    pub order: i32,
    pub label: Cow<'static, str>,
}

/// The cells of the rows an overlay shows, by row entity, fitted to their section's columns.
#[derive(Component, Debug, Default)]
pub(crate) struct DebugOverlayValues(pub EntityHashMap<Vec<String>>);

impl DebugOverlayValues {
    pub(crate) fn row(&self, row: Entity) -> Option<&[String]> {
        self.0.get(&row).map(Vec::as_slice)
    }

    /// A section whose rows are all hidden is hidden too, title and header included.
    pub(crate) fn shows(&self, section: &SectionLayout) -> bool {
        section
            .rows
            .iter()
            .any(|row| self.0.contains_key(&row.entity))
    }

    /// A pane whose sections are all hidden is hidden too.
    pub(crate) fn shows_pane(&self, pane: &PaneLayout) -> bool {
        pane.sections.iter().any(|section| self.shows(section))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum DebugWarning {
    /// A row not under a shown section, a section not under a pane of the root, or a pane not
    /// under the root.
    Unplaced,
    /// The row's system could not run.
    Failed,
    /// The row's cells did not match its section's columns.
    Cells,
}

/// Warnings already logged, once per entity and kind.
#[derive(Resource, Debug, Default)]
pub(crate) struct DebugWarnings(pub HashSet<(Entity, DebugWarning)>);

impl DebugWarnings {
    /// True the first time, so the caller logs.
    fn first(&mut self, entity: Entity, warning: DebugWarning) -> bool {
        self.0.insert((entity, warning))
    }

    pub(crate) fn prune(&mut self, world: &World) {
        self.0
            .retain(|(entity, _)| world.get_entity(*entity).is_ok());
    }
}

pub(super) fn build(app: &mut App) {
    app.init_resource::<DebugWarnings>()
        .add_systems(PreStartup, spawn_content_root)
        .add_observer(place_pane)
        .add_observer(name_pane)
        .add_observer(name_section)
        .add_observer(name_row);
}

fn spawn_content_root(world: &mut World) {
    content_root(world);
}

/// The content root, spawned if there is none yet.
pub(crate) fn content_root(world: &mut World) -> Entity {
    let mut roots = world.query_filtered::<Entity, With<DebugOverlayContent>>();
    if let Some(root) = roots.iter(world).next() {
        return root;
    }
    world.spawn(DebugOverlayContent).id()
}

/// Puts a pane spawned without a parent under the content root.
fn place_pane(add: On<Add<DebugPane>>, parented: Query<(), With<ChildOf>>, mut commands: Commands) {
    if parented.contains(add.entity) {
        return;
    }
    let pane = add.entity;
    // Deferred, so a `ChildOf` inserted right after the spawn wins.
    commands.queue(move |world: &mut World| {
        if world.get_entity(pane).is_err() || world.get::<ChildOf>(pane).is_some() {
            return;
        }
        let root = content_root(world);
        world.entity_mut(pane).insert(ChildOf(root));
    });
}

fn name_pane(add: On<Add<DebugPane>>, mut panes: Query<(&DebugPane, &mut Name)>) {
    if let Ok((pane, mut name)) = panes.get_mut(add.entity)
        && name.as_str().is_empty()
    {
        name.set(pane.title.clone());
    }
}

fn name_section(add: On<Add<DebugSection>>, mut sections: Query<(&DebugSection, &mut Name)>) {
    if let Ok((section, mut name)) = sections.get_mut(add.entity)
        && name.as_str().is_empty()
    {
        name.set(section.title.clone().unwrap_or("Debug section".into()));
    }
}

fn name_row(add: On<Add<DebugRow>>, mut rows: Query<(&DebugRow, &mut Name)>) {
    if let Ok((row, mut name)) = rows.get_mut(add.entity)
        && name.as_str().is_empty()
    {
        name.set(row.label.clone());
    }
}

/// The panes under the content root, their sections and those sections' rows, each sorted by
/// side and order. Content outside that tree warns once and is left out.
pub(crate) fn layout(world: &mut World, warnings: &mut DebugWarnings) -> Layout {
    let mut roots = world.query_filtered::<&Children, With<DebugOverlayContent>>();
    let mut panes = world.query::<(&DebugPane, Option<&Children>)>();
    let mut sections = world.query::<(&DebugSection, Option<&Children>)>();
    let mut rows = world.query::<&DebugRow>();
    let mut layout = Vec::new();
    for children in roots.iter(world) {
        for &pane_entity in children {
            let Ok((pane, pane_children)) = panes.get(world, pane_entity) else {
                continue;
            };
            let mut pane_sections: Vec<SectionLayout> = pane_children
                .into_iter()
                .flatten()
                .filter_map(|&entity| {
                    let (section, children) = sections.get(world, entity).ok()?;
                    let mut section_rows: Vec<RowLayout> = children
                        .into_iter()
                        .flatten()
                        .filter_map(|&row| {
                            let debug_row = rows.get(world, row).ok()?;
                            Some(RowLayout {
                                entity: row,
                                order: debug_row.order,
                                label: debug_row.label.clone(),
                            })
                        })
                        .collect();
                    section_rows.sort_by_key(|row| row.order);
                    Some(SectionLayout {
                        entity,
                        order: section.order,
                        title: section.title.clone(),
                        header: section.header.clone(),
                        columns: section.value_columns(),
                        rows: section_rows,
                    })
                })
                .collect();
            pane_sections.sort_by_key(|section| section.order);
            layout.push(PaneLayout {
                entity: pane_entity,
                side: pane.side,
                order: pane.order,
                title: pane.title.clone(),
                sections: pane_sections,
            });
        }
    }
    layout.sort_by_key(|pane| (pane.side, pane.order));
    let layout = Layout(layout);
    warn_unplaced(world, &layout, warnings);
    layout
}

fn warn_unplaced(world: &mut World, layout: &Layout, warnings: &mut DebugWarnings) {
    let placed_panes: HashSet<Entity> = layout.0.iter().map(|pane| pane.entity).collect();
    let placed_sections: HashSet<Entity> =
        layout.sections().map(|section| section.entity).collect();
    let placed_rows: HashSet<Entity> = layout
        .sections()
        .flat_map(|section| section.rows.iter().map(|row| row.entity))
        .collect();
    let mut panes = world.query::<(Entity, &DebugPane)>();
    for (entity, pane) in panes.iter(world) {
        if !placed_panes.contains(&entity) && warnings.first(entity, DebugWarning::Unplaced) {
            warn!(
                "Debug pane {:?} ({entity}) is not a child of the debug overlay content root; not shown",
                pane.title
            );
        }
    }
    let mut sections = world.query_filtered::<(Entity, &Name), With<DebugSection>>();
    for (entity, name) in sections.iter(world) {
        if !placed_sections.contains(&entity) && warnings.first(entity, DebugWarning::Unplaced) {
            warn!("Debug section {name} ({entity}) is not in a shown DebugPane; not shown");
        }
    }
    let mut rows = world.query::<(Entity, &DebugRow)>();
    for (entity, row) in rows.iter(world) {
        if !placed_rows.contains(&entity) && warnings.first(entity, DebugWarning::Unplaced) {
            warn!(
                "Debug row {:?} ({entity}) is not in a shown DebugSection; not shown",
                row.label
            );
        }
    }
}

/// The cells of every row the overlay of `host` shows.
pub(crate) fn values(
    world: &mut World,
    layout: &Layout,
    host: Entity,
    warnings: &mut DebugWarnings,
) -> DebugOverlayValues {
    let mut values = DebugOverlayValues::default();
    for section in layout.sections() {
        for row in &section.rows {
            let Some(cells) = row_cells(world, row, host, warnings) else {
                continue;
            };
            let (cells, fitted) = fit_cells(cells.0, section.columns);
            if !fitted && warnings.first(row.entity, DebugWarning::Cells) {
                warn!(
                    "Debug row {:?} ({}) returned a cell count other than its section's {} columns; joined into the last",
                    row.label, row.entity, section.columns
                );
            }
            values.0.insert(row.entity, cells);
        }
    }
    values
}

/// Exactly `columns` cells; a different count is joined into the last. False when it did not fit.
pub(crate) fn fit_cells(cells: Vec<String>, columns: usize) -> (Vec<String>, bool) {
    if cells.len() == columns {
        return (cells, true);
    }
    let mut fitted = vec![String::new(); columns.saturating_sub(1)];
    fitted.push(cells.join(" "));
    (fitted, false)
}

fn row_cells(
    world: &mut World,
    row: &RowLayout,
    host: Entity,
    warnings: &mut DebugWarnings,
) -> Option<DebugCells> {
    let debug_row = world.get::<DebugRow>(row.entity)?;
    if let DebugRowSource::Diagnostic(path) = &debug_row.source {
        return diagnostic_cells(world, path);
    }
    let id = row_system(world, row.entity)?;
    match world.run_system_with(id, host) {
        Ok(cells) => cells,
        // Not an error: a parameter such as `Single` found nothing.
        Err(RegisteredSystemError::Skipped(_)) => None,
        Err(error) => {
            if warnings.first(row.entity, DebugWarning::Failed) {
                warn!(
                    "Debug row {:?} ({}) is hidden: {error}",
                    row.label, row.entity
                );
            }
            None
        }
    }
}

fn diagnostic_cells(world: &World, path: &DiagnosticPath) -> Option<DebugCells> {
    let diagnostic = world.get_resource::<DiagnosticsStore>()?.get(path)?;
    if !diagnostic.is_enabled {
        return None;
    }
    let value = diagnostic.value()?;
    let text = if value.fract() == 0.0 {
        format!("{value:.0}")
    } else {
        format!("{value:.2}")
    };
    Some(DebugCells::one(format!("{text}{}", diagnostic.suffix)))
}

/// The row's system id, registering the system on first use. `None` for a diagnostic row.
fn row_system(world: &mut World, row: Entity) -> Option<SystemId<In<Entity>, Option<DebugCells>>> {
    let pending = {
        let mut debug_row = world.get_mut::<DebugRow>(row)?;
        let DebugRowSource::System(system) = &mut debug_row.bypass_change_detection().source else {
            return None;
        };
        match &mut system.0 {
            RowSystem::Registered(handle) => return Some(SystemId::from(&*handle)),
            RowSystem::Pending(pending) => pending.take()?,
        }
    };
    let handle = world.register_tracked_boxed_system(pending);
    let id = SystemId::from(&handle);
    let mut debug_row = world.get_mut::<DebugRow>(row)?;
    if let DebugRowSource::System(system) = &mut debug_row.bypass_change_detection().source {
        system.0 = RowSystem::Registered(handle);
    }
    Some(id)
}
