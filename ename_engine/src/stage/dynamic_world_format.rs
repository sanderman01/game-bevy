//! [`StageFormat`] backed by `bevy_world_serialization`'s `DynamicWorld`/`DynamicWorldRoot`
//! (`bevy::world_serialization` in this Bevy version -- the crate was renamed to free
//! `bevy_scene` for BSN, see `scratch/scenes-spec.md`).

use std::any::TypeId;

use bevy::{
    log::warn,
    prelude::*,
    world_serialization::{DynamicWorldBuilder, WorldFilter},
};

use super::{SourcePath, StageFormat, StageFormatError};

/// Components games and add-on crates keep out of saved stages, on top of the ones
/// [`DynamicWorldFormat`] always leaves out. Filled by
/// [`DenyStageComponentAppExt::deny_stage_component`].
#[derive(Resource, Debug, Default)]
pub struct StageDeniedComponents(Vec<TypeId>);

pub trait DenyStageComponentAppExt {
    /// Keeps `T` out of saved stages: for runtime state that would be wrong in another session.
    fn deny_stage_component<T: Component>(&mut self) -> &mut Self;
}

impl DenyStageComponentAppExt for App {
    fn deny_stage_component<T: Component>(&mut self) -> &mut Self {
        self.world_mut()
            .get_resource_or_init::<StageDeniedComponents>()
            .0
            .push(TypeId::of::<T>());
        self
    }
}

/// The one stage format this project ships today: Bevy's classic reflection-based scene
/// serializer, `.scn`/`.scn.ron`.
///
/// Procedurally-created, non-file-backed assets are not preserved by this format. Serialization
/// warns when it detects the placeholder asset ID, but callers must author those assets as files.
pub struct DynamicWorldFormat;

impl StageFormat for DynamicWorldFormat {
    fn extension(&self) -> &str {
        "scn.ron"
    }

    fn spawn_root(
        &self,
        commands: &mut Commands,
        asset_server: &AssetServer,
        path: &str,
    ) -> Entity {
        commands
            .spawn((
                DynamicWorldRoot(asset_server.load(path.to_owned())),
                SourcePath(path.to_owned()),
            ))
            .id()
    }

    fn serialize(&self, world: &World, entities: &[Entity]) -> Result<Vec<u8>, StageFormatError> {
        let type_registry = world.resource::<AppTypeRegistry>().read();
        let mut filter = WorldFilter::default()
            // `VisibilityClass` made the real stage save fail: its `TypeId`s cannot serialize,
            // and Bevy's visibility system recomputes it on load, so excluding it loses no data.
            .deny::<bevy::camera::visibility::VisibilityClass>()
            // Bevy marks these defaulted camera settings opaque; defaults are restored on load.
            .deny::<bevy::camera::CameraMainTextureUsages>()
            .deny::<bevy::camera::Exposure>()
            // Camera requirements recreate this runtime-interned render graph selection on load.
            .deny::<bevy::render::camera::CameraRenderGraph>()
            // Which surface a camera renders into is runtime policy: a shipping binary puts it on
            // the window, the editor puts it in an offscreen image so the Game View tab can paint
            // it. Saving whichever the running binary happened to pick would write the editor's
            // own image handle -- an `Assets::add` handle with no asset path -- into the stage.
            // Camera's required-component default restores `Window(Primary)` on load, which is
            // what every stage means by it.
            .deny::<bevy::camera::RenderTarget>()
            // `Children` is derived from `ChildOf`. Serializing it verbatim writes entity ids that
            // may not be in `entities` (e.g. a non-StageMember entity, like the editor's camera,
            // temporarily parented under a stage's root) with no corresponding
            // entry in the file's own entity map -- a dangling reference that resolves to a
            // phantom entity on load. Denying it loses no information, but Bevy's loader skips
            // relationship hooks, so `relink_loaded_children` rebuilds it after every load.
            .deny::<Children>();
        if let Some(StageDeniedComponents(denied)) = world.get_resource() {
            for &type_id in denied {
                filter = filter.deny_by_id(type_id);
            }
        }
        let dynamic_world = DynamicWorldBuilder::from_world(world, &type_registry)
            .with_component_filter(filter)
            .extract_entities(entities.iter().copied())
            .build();
        let bytes = dynamic_world.serialize(&type_registry)?.into_bytes();
        warn_on_placeholder_asset_ids(&bytes);
        Ok(bytes)
    }
}

/// `AssetId::<A>::DEFAULT_UUID` is what a `Handle` serializes to when it has no `AssetPath` --
/// e.g. a mesh or material built with `Assets::add(...)` at runtime rather than loaded from a
/// file. Such a handle carries no usable data in the saved file and will not resolve to real
/// content on reload. This cannot be caught structurally without walking arbitrary reflected data
/// for `Handle<T>` fields, so it is a cheap textual check instead -- a warning, not a fix: the
/// caller must author the asset as a real file and address it by path or alias.
fn warn_on_placeholder_asset_ids(bytes: &[u8]) {
    let placeholder = bevy::asset::AssetId::<bevy::prelude::Mesh>::DEFAULT_UUID.to_string();
    if let Ok(text) = std::str::from_utf8(bytes)
        && text.contains(&placeholder)
    {
        warn!(
            "stage save contains a Handle with no AssetPath (serialized as the placeholder id \
             {placeholder}) -- this asset was created at runtime rather than loaded from a file, \
             and will not survive a reload. Author it as a real asset file instead."
        );
    }
}
