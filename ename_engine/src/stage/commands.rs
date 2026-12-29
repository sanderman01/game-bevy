//! The stage primitives: `spawn_stage_root` starts a load (by plain path or `alias://` URL) and
//! `write_stage_file` extracts a tagged subset of the `World` back to bytes. Both are internal --
//! `ename_engine::stage::{new_stage, open_stage, open_stage_additive, save_stage}` in
//! `workflow.rs` are the public entry points everything outside this module should use.
//!
//! Also owns the `WorldInstanceReady` observer that stamps stage identity onto whatever a
//! `StageFormat` just finished spawning. Two cases share one handler: opening a stage directly
//! (the container carries `SourcePath`, and its one child carries the file's own `StageId`), and
//! loading nested content under an already-open stage (e.g. a `WorldAssetRoot`-addressed glTF
//! model authored inside a stage file) -- there the container already carries `StageMember` from
//! having been tagged as a descendant of its parent stage, and that membership is what propagates
//! further down. See `scratch/scenes-spec.md`.

use bevy::{platform::collections::HashMap, prelude::*};
use ename_asset_alias::{ALIAS_SOURCE, ContentIndex};

use super::{
    AssetRoot, SourcePath, StageFormats, StageId, StageLoading, StageMember, StageSource,
    opening::{NestedContent, Opening},
};

/// Starts loading `path` (a plain asset path, or an `alias://`-prefixed URL) and spawns its
/// container entity. Returns the container immediately -- loading is async, so the content is not
/// there yet.
///
/// Alias URLs resolve lazily inside the asset pipeline, never synchronously here, so their
/// extension is unknown at this point and format dispatch falls back to the one format this
/// project ships (see [`StageFormats::default_format`]) instead of matching by suffix.
///
/// A path already loaded spawns from the asset server's copy, without a reload; see
/// [`open_stage`](super::open_stage) for why that is fresh where it matters.
///
/// Panics if no format is registered for `path` -- a missing format is a startup wiring bug, not
/// a runtime condition to recover from. Callers taking a path from user input (the editor's file
/// picker) must validate it against a registered `StageFormat` themselves before calling this.
pub(super) fn spawn_stage_root(world: &mut World, path: &str, replaced_others: bool) -> Entity {
    let asset_server = world.resource::<AssetServer>().clone();
    world.resource_scope(|world, formats: Mut<StageFormats>| {
        let format = if path.starts_with(&format!("{ALIAS_SOURCE}://")) {
            formats.default_format()
        } else {
            formats.for_path(path)
        }
        .unwrap_or_else(|| panic!("no StageFormat registered for path {path:?}"));

        let mut commands = world.commands();
        let container = format.spawn_root(&mut commands, &asset_server, path);
        world.flush();
        let mut container_mut = world.entity_mut(container);
        container_mut.insert(Opening {
            replaced_others,
            stage: None,
        });
        container
    })
}

/// The filesystem directory `AssetPlugin` reads assets from when `AssetPlugin::file_path` is left
/// at its default (`"assets"`, true everywhere this project ships) -- `StagePlugin` uses this to
/// give [`AssetRoot`] a working default with no configuration.
pub(super) fn default_asset_root() -> std::path::PathBuf {
    crate::asset_base_path().join("assets")
}

/// Derives a stage's cosmetic name from the path it was opened with: the filename minus
/// extension for a plain path, or the alias's own name segment (the part after the last `::`)
/// for an `alias://` path, since there is no filename to read once the alias has resolved.
pub(super) fn stage_name_from_path(path: &str) -> String {
    let path = path
        .strip_prefix(&format!("{ALIAS_SOURCE}://"))
        .unwrap_or(path);
    let file_name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let stem = file_name
        .strip_suffix(".scn.ron")
        .or_else(|| file_name.strip_suffix(".scn"))
        .unwrap_or(file_name);
    stem.rsplit("::").next().unwrap_or(stem).to_owned()
}

/// Normalizes `path` (as recorded in `SourcePath`) to a plain asset-relative address for
/// `StageSource`. An `alias://` URL resolves through `ContentIndex` to the concrete file it
/// currently points at, so two ways of opening the same file -- by alias, or by picking that same
/// file directly -- agree on one `StageSource` value. Falls back to the raw URL if there is no
/// `ContentIndex` (e.g. a headless test) or the alias does not resolve, rather than losing the
/// source entirely.
pub(super) fn resolve_source_path(path: &str, content_index: Option<&ContentIndex>) -> String {
    let Some(alias) = path.strip_prefix(&format!("{ALIAS_SOURCE}://")) else {
        return path.to_owned();
    };
    content_index
        .and_then(|index| index.resolve(alias))
        .map(|resolved| resolved.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|| path.to_owned())
}

/// Stamps `StageMember` on everything a `WorldInstanceReady` event just finished spawning.
/// See the module doc for the two cases this handles.
// Bevy systems take one parameter per `Query`/`Res`/etc.; splitting this up would only hide the
// count behind a helper struct, not reduce it.
#[allow(clippy::too_many_arguments)]
pub(super) fn tag_stage_membership_on_ready(
    trigger: On<bevy::world_serialization::WorldInstanceReady>,
    children_of: Query<&Children>,
    child_of: Query<(Entity, &ChildOf)>,
    ids: Query<&StageId>,
    membership: Query<&StageMember>,
    containers: Query<(&SourcePath, Option<&Opening>, Has<RootSpawned>)>,
    nested: Query<(), NestedContent>,
    content_index: Option<Res<ContentIndex>>,
    mut commands: Commands,
) {
    let container = trigger.event().entity;
    if container == Entity::PLACEHOLDER {
        return;
    }

    let stage_id = if let Ok((SourcePath(path), opening, spawned)) = containers.get(container) {
        commands.entity(container).remove::<StageLoading>();
        // Case 1: this container is a stage we opened ourselves. Its file's data is exactly one
        // top-level entity (the stage root), carrying the file's own StageId.
        // An empty file spawns nothing, so the container has no `Children` at all.
        let children = children_of
            .get(container)
            .map_or(&[][..], |children| &children[..]);
        // Bevy can report one spawn twice (a queued spawn and an asset-change respawn landing in
        // the same frame); the first report already took the root out of the container.
        if children.is_empty() && spawned {
            return;
        }
        let [root] = children else {
            error!(
                "stage file at {path:?} did not have exactly one top-level entity (the \
                 save-time invariant that guarantees this was violated) -- discarding this load"
            );
            commands.entity(container).despawn();
            return;
        };
        let Ok(&id) = ids.get(*root) else {
            error!("stage root entity in {path:?} is missing StageId -- discarding this load");
            commands.entity(container).despawn();
            return;
        };
        let name = stage_name_from_path(path);
        let source = resolve_source_path(path, content_index.as_deref());
        commands
            .entity(*root)
            // `Name`: every entity-addressing tool in this codebase (the editor's Hierarchy
            // panel, ename_mcp) keys off it, so the stage root must carry one to be discoverable
            // by the stage's name at all. This overwrites whatever `Name` the root already had
            // (e.g. a reused content entity like a grid) -- nothing in this codebase
            // depends on such a pre-existing name surviving a load.
            .insert(Name::new(name))
            // Where `save_stage` and `open_stage_additive` find this stage again -- see
            // identity.rs's doc on `StageSource`.
            .insert(StageSource(source))
            // A loaded stage root must be top-level; big_space validates floating origins
            // against the ultimate hierarchy ancestor, not this transient load container.
            .remove::<ChildOf>();
        commands.entity(container).insert(RootSpawned);
        if let Some(&opening) = opening {
            commands.entity(container).insert(Opening {
                stage: Some((*root, id)),
                ..opening
            });
        }
        id
    } else if let Ok(&StageMember(id)) = membership.get(container) {
        // Case 2: nested content (e.g. a WorldAssetRoot-addressed model authored inside a stage)
        // that already belongs to a stage. Propagate that same membership to its new children.
        commands.entity(container).remove::<StageLoading>();
        id
    } else {
        // Not stage-related content at all.
        return;
    };

    let Ok(children) = children_of.get(container) else {
        return;
    };
    let child_map = child_of.iter().fold(
        HashMap::<Entity, Vec<Entity>>::default(),
        |mut child_map, (child, parent)| {
            child_map.entry(parent.parent()).or_default().push(child);
            child_map
        },
    );
    for &child in children {
        tag_recursive(
            child,
            stage_id,
            &children_of,
            &child_map,
            &nested,
            &mut commands,
        );
    }
}

/// On a stage load container once a spawn has given it its root, which then leaves the container
/// (the root is made top-level). A later ready report with no children is a repeat, not an empty
/// file.
#[derive(Component, Clone, Copy, Debug)]
pub(super) struct RootSpawned;

/// Rebuilds `Children` for everything a `WorldInstanceReady` event just finished spawning.
///
/// Bevy's world loading inserts components with relationship hooks skipped, because it expects a
/// file to carry both halves of every relationship. Stage files deliberately carry only `ChildOf`
/// (`DynamicWorldFormat` denies `Children`), so after a load no parent lists its children, and
/// whatever walks `Children` -- transform propagation, the editor's Hierarchy -- skips
/// them. Re-inserting each `ChildOf` with hooks running rebuilds the parent's list. Children are
/// relinked in entity order, which is spawn order, so siblings keep a stable order.
pub(super) fn relink_loaded_children(
    trigger: On<bevy::world_serialization::WorldInstanceReady>,
    child_of: Query<(Entity, &ChildOf)>,
    mut commands: Commands,
) {
    let container = trigger.event().entity;
    if container == Entity::PLACEHOLDER {
        return;
    }
    let mut child_map = child_of.iter().fold(
        HashMap::<Entity, Vec<Entity>>::default(),
        |mut child_map, (child, parent)| {
            child_map.entry(parent.parent()).or_default().push(child);
            child_map
        },
    );
    for children in child_map.values_mut() {
        children.sort();
    }
    // The container's own children were spawned by Bevy with hooks; only their subtrees need it.
    let mut stack: Vec<Entity> = child_map.get(&container).cloned().unwrap_or_default();
    while let Some(parent) = stack.pop() {
        let Some(children) = child_map.get(&parent) else {
            continue;
        };
        for &child in children {
            commands.queue(move |world: &mut World| relink(world, child, parent));
            stack.push(child);
        }
    }
}

/// Re-inserts `child`'s `ChildOf(parent)` with hooks running, if it is still that: another ready
/// observer may have despawned the child, such as a `COL_` node's mesh, or moved it elsewhere and
/// despawned its old parent, as a model split onto a vehicle's bodies does.
fn relink(world: &mut World, child: Entity, parent: Entity) {
    let unchanged = world
        .get::<ChildOf>(child)
        .is_some_and(|child_of| child_of.parent() == parent);
    if unchanged && world.get_entity(parent).is_ok() {
        world.entity_mut(child).insert(ChildOf(parent));
    }
}

fn tag_recursive(
    entity: Entity,
    id: StageId,
    children_of: &Query<&Children>,
    child_map: &HashMap<Entity, Vec<Entity>>,
    nested: &Query<(), NestedContent>,
    commands: &mut Commands,
) {
    // Another ready observer may despawn it first, such as a `COL_` node's mesh.
    commands.entity(entity).try_insert(StageMember(id));
    // Nested content spawns later; the stage is not open until it has (see `opening`).
    if nested.contains(entity) {
        commands.entity(entity).try_insert(StageLoading);
    }
    let children = children_of
        .get(entity)
        .map(|children| &children[..])
        .ok()
        .or_else(|| child_map.get(&entity).map(Vec::as_slice))
        .unwrap_or_default();
    for &child in children {
        tag_recursive(child, id, children_of, child_map, nested, commands);
    }
}

use bevy::platform::collections::HashSet;

/// A [`save_stage`](super::save_stage) or [`write_stage_file`] call failed.
#[derive(Debug, thiserror::Error)]
pub enum SaveStageError {
    #[error("stage has no recorded source to save back to -- save it to a path first")]
    NoSource,
    #[error("no StageFormat registered for {0:?}")]
    UnknownFormat(String),
    #[error(transparent)]
    Format(#[from] super::StageFormatError),
    #[error("failed to write stage file: {0}")]
    Io(#[from] std::io::Error),
    #[error("cannot save the stage: {0}")]
    ReadOnlySource(std::io::Error),
}

/// A stage root made here, not loaded. It has a `Transform` because Bevy propagates one only down
/// from a root that has its own.
pub(super) fn engine_made_root(id: StageId) -> impl Bundle {
    (
        id,
        StageMember(id),
        Transform::default(),
        Visibility::default(),
    )
}

/// Saves every entity tagged `StageMember(id)` to `path` -- a literal filesystem destination,
/// not an asset-relative address -- choosing a format by `path`'s extension. Records the
/// resolved root's new [`StageSource`], derived from `path` via [`AssetRoot`] when `path` falls
/// under it (the normal case for a save driven by [`save_stage`](super::save_stage) or the
/// editor's Save-As dialog), or `path` verbatim otherwise. `world` is mutated: if the tagged
/// entities have no single natural root (a lone top-level entity with no `ChildOf` into the
/// tagged set), a synthetic root is created and the orphans reparented under it, so the saved
/// file always has exactly one top-level entity -- the invariant [`spawn_stage_root`]'s
/// membership tagging depends on. See `scratch/scenes-spec.md`.
pub fn write_stage_file(path: &str, world: &mut World, id: StageId) -> Result<(), SaveStageError> {
    // Before anything is serialised or reparented: a stage inside an archive cannot be saved back.
    // The browser has no archives, and its `fs::write` below fails on its own.
    #[cfg(not(target_arch = "wasm32"))]
    ename_asset_content::check_writable(world, std::path::Path::new(path))
        .map_err(SaveStageError::ReadOnlySource)?;
    let root = world.resource_scope(
        |world, formats: Mut<StageFormats>| -> Result<Entity, SaveStageError> {
            let mut query = world.query::<(Entity, &StageMember)>();
            let tagged: Vec<Entity> = query
                .iter(world)
                .filter(|(_, membership)| membership.0 == id)
                .map(|(entity, _)| entity)
                .collect();

            let tagged_set: HashSet<Entity> = tagged.iter().copied().collect();
            let top_level: Vec<Entity> = tagged
                .iter()
                .copied()
                .filter(|&entity| {
                    world
                        .get::<ChildOf>(entity)
                        .is_none_or(|child_of| !tagged_set.contains(&child_of.0))
                })
                .collect();

            let root = match top_level.as_slice() {
                [single] => {
                    let single = *single;
                    if world.get::<StageId>(single).is_none() {
                        world.entity_mut(single).insert(id);
                    }
                    single
                }
                _ => {
                    let synthetic = world.spawn(engine_made_root(id)).id();
                    for &orphan in &top_level {
                        world.entity_mut(orphan).insert(ChildOf(synthetic));
                    }
                    synthetic
                }
            };

            let mut entities = tagged;
            if !entities.contains(&root) {
                entities.push(root);
            }

            let format = formats
                .for_path(path)
                .ok_or_else(|| SaveStageError::UnknownFormat(path.to_owned()))?;
            let bytes = format.serialize(world, &entities)?;
            std::fs::write(path, bytes)?;
            Ok(root)
        },
    )?;

    let source = world
        .get_resource::<AssetRoot>()
        .and_then(|root| {
            // Canonicalize both sides before comparing, the same way `ename_editor::menu`'s
            // `asset_relative_path` already does for opening: this project's own `assets/` is
            // routinely a symlink (see docs/design.md), and a lexical `strip_prefix` against the
            // un-resolved root would miss a path a native save dialog returned through it.
            let canonical_root = std::fs::canonicalize(&root.0).unwrap_or_else(|_| root.0.clone());
            let canonical_path =
                std::fs::canonicalize(path).unwrap_or_else(|_| std::path::PathBuf::from(path));
            canonical_path
                .strip_prefix(&canonical_root)
                .ok()
                .map(|relative| relative.to_string_lossy().replace('\\', "/"))
        })
        .unwrap_or_else(|| path.to_owned());
    if world
        .get::<StageSource>(root)
        .is_none_or(|existing| existing.0 != source)
    {
        world.entity_mut(root).insert(StageSource(source));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use bevy::{
        prelude::*,
        world_serialization::{WorldInstanceReady, WorldInstanceSpawner},
    };

    use super::{ContentIndex, relink_loaded_children, resolve_source_path};

    #[test]
    fn relink_keeps_a_child_another_ready_observer_moved_and_whose_old_parent_it_despawned() {
        let mut world = World::new();
        world.init_resource::<WorldInstanceSpawner>();
        world.add_observer(relink_loaded_children);
        let container = world.spawn_empty().id();
        let scene = world.spawn(ChildOf(container)).id();
        let part = world.spawn(ChildOf(scene)).id();
        let elsewhere = world.spawn_empty().id();
        let instance_id = world
            .resource_mut::<WorldInstanceSpawner>()
            .spawn(Handle::default());

        // The relink observer queues its commands; before they apply, the part moves away and its
        // old parent goes, as a model split does from its own ready observer.
        world.trigger(WorldInstanceReady {
            entity: container,
            instance_id,
        });
        world.entity_mut(part).insert(ChildOf(elsewhere));
        world.entity_mut(scene).despawn();
        world.flush();

        assert_eq!(
            world.get::<ChildOf>(part).map(ChildOf::parent),
            Some(elsewhere),
            "a stale relink must not pull the part back under its despawned old parent"
        );
        assert!(
            world
                .get::<Children>(elsewhere)
                .is_some_and(|children| children.contains(&part))
        );
    }

    // Fix B's regression coverage is a unit test of `resolve_source_path` alone rather than a full
    // `open_stage_additive` end-to-end test: exercising the real `alias://` load path needs
    // `AliasSourcePlugin` registered *before* `AssetPlugin` builds (it registers a live asset
    // source into `AssetSourceBuilders`, which `AssetPlugin::build` consumes exactly once), but
    // this crate's `test_app` helper (in `tests/stage_workflow.rs`) already constructs `AssetPlugin`
    // directly, with no such source. Retrofitting that ordering into every existing test in that
    // file -- to exercise a fix that lives entirely inside `resolve_source_path`'s normalization --
    // was judged more invasive than the bug it covers; testing the normalization function directly
    // proves the same fact `despawn_stage_members` now relies on: an `alias://` URL and its
    // resolved concrete path normalize to the same `StageSource` string.
    #[test]
    fn resolve_source_path_normalizes_an_alias_url_through_content_index() {
        let mut index = ContentIndex::default();
        index
            .insert("test::target", "target.scn.ron")
            .expect("valid alias");

        assert_eq!(
            resolve_source_path("alias://test::target", Some(&index)),
            "target.scn.ron",
            "an alias:// URL must normalize to the concrete path it resolves to"
        );
        assert_eq!(
            resolve_source_path("target.scn.ron", Some(&index)),
            "target.scn.ron",
            "a plain path must round-trip unchanged, so both ways of addressing the same file \
             agree on one StageSource value"
        );
        assert_eq!(
            resolve_source_path("alias://test::missing", Some(&index)),
            "alias://test::missing",
            "an alias that does not resolve must fall back to the raw URL rather than losing the \
             source entirely"
        );
        assert_eq!(
            resolve_source_path("alias://test::target", None),
            "alias://test::target",
            "with no ContentIndex resource at all (e.g. a headless test), the raw URL must be \
             kept rather than losing the source"
        );
    }
}
