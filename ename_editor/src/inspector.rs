//! The Inspector window and the Resources and Assets pickers that choose what it shows.

use std::any::TypeId;

use bevy::{
    asset::{ReflectAsset, UntypedAssetId},
    prelude::*,
    reflect::TypeRegistry,
};
use bevy_inspector_egui::DefaultInspectorConfigPlugin;
use bevy_inspector_egui::bevy_inspector::{
    self, ui_for_entities_shared_components, ui_for_entity_with_children,
};

use crate::windows::{
    DefaultDock, EditorWindow, EditorWindowAppExt, WindowContext, WindowDescriptor,
};

/// Registers the Inspector, Resources and Assets windows, and the inspector's type data.
pub(crate) struct InspectorWindowsPlugin;

impl Plugin for InspectorWindowsPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(DefaultInspectorConfigPlugin)
            .register_editor_window(WindowDescriptor {
                title: INSPECTOR,
                dock: DefaultDock::Right,
                create: |_| Box::new(Inspector),
            })
            .register_editor_window(WindowDescriptor {
                title: "Resources",
                dock: DefaultDock::Bottom,
                create: |_| Box::new(Resources),
            })
            .register_editor_window(WindowDescriptor {
                title: "Assets",
                dock: DefaultDock::Bottom,
                create: |_| Box::new(Assets),
            });
    }
}

/// Opened, or shown, when a picker chooses what it shows.
const INSPECTOR: &str = "Inspector";

/// What the Inspector shows: the selected entities, or what a picker chose.
#[derive(Eq, PartialEq)]
pub(crate) enum InspectorSelection {
    Entities,
    Resource(TypeId, String),
    Asset(TypeId, String, UntypedAssetId),
}

struct Inspector;

impl EditorWindow for Inspector {
    fn ui(&mut self, ui: &mut egui::Ui, cx: &mut WindowContext) {
        let type_registry = cx.world.resource::<AppTypeRegistry>().0.clone();
        let type_registry = type_registry.read();
        match *cx.inspected {
            InspectorSelection::Entities => match cx.selected_entities.as_slice() {
                &[entity] => ui_for_entity_with_children(cx.world, entity, ui),
                entities => ui_for_entities_shared_components(cx.world, entities, ui),
            },
            InspectorSelection::Resource(type_id, ref name) => {
                ui.label(name);
                bevy_inspector::by_type_id::ui_for_resource(
                    cx.world,
                    type_id,
                    ui,
                    name,
                    &type_registry,
                );
            }
            InspectorSelection::Asset(type_id, ref name, handle) => {
                ui.label(name);
                bevy_inspector::by_type_id::ui_for_asset(
                    cx.world,
                    type_id,
                    handle,
                    ui,
                    &type_registry,
                );
            }
        }
    }
}

struct Resources;

impl EditorWindow for Resources {
    fn ui(&mut self, ui: &mut egui::Ui, cx: &mut WindowContext) {
        let type_registry = cx.world.resource::<AppTypeRegistry>().0.clone();
        if select_resource(ui, &type_registry.read(), cx.inspected) {
            cx.open_request = Some(INSPECTOR);
        }
    }
}

struct Assets;

impl EditorWindow for Assets {
    fn ui(&mut self, ui: &mut egui::Ui, cx: &mut WindowContext) {
        let type_registry = cx.world.resource::<AppTypeRegistry>().0.clone();
        if select_asset(ui, &type_registry.read(), cx.world, cx.inspected) {
            cx.open_request = Some(INSPECTOR);
        }
    }
}

/// Lists the reflected resources; returns whether a click chose one.
fn select_resource(
    ui: &mut egui::Ui,
    type_registry: &TypeRegistry,
    selection: &mut InspectorSelection,
) -> bool {
    let mut resources: Vec<_> = type_registry
        .iter()
        .filter(|registration| registration.data::<ReflectResource>().is_some())
        .map(|registration| {
            (
                registration.type_info().type_path_table().short_path(),
                registration.type_id(),
            )
        })
        .collect();
    resources.sort_by_key(|(name_a, _)| *name_a);

    let mut chosen = false;
    for (resource_name, type_id) in resources {
        let selected = match *selection {
            InspectorSelection::Resource(selected, _) => selected == type_id,
            _ => false,
        };

        if ui.selectable_label(selected, resource_name).clicked() {
            *selection = InspectorSelection::Resource(type_id, resource_name.to_string());
            chosen = true;
        }
    }
    chosen
}

/// Lists every asset by type; returns whether a click chose one.
fn select_asset(
    ui: &mut egui::Ui,
    type_registry: &TypeRegistry,
    world: &World,
    selection: &mut InspectorSelection,
) -> bool {
    let mut assets: Vec<_> = type_registry
        .iter()
        .filter_map(|registration| {
            let reflect_asset = registration.data::<ReflectAsset>()?;
            Some((
                registration.type_info().type_path_table().short_path(),
                registration.type_id(),
                reflect_asset,
            ))
        })
        .collect();
    assets.sort_by_key(|(name_a, ..)| *name_a);

    let mut chosen = false;
    for (asset_name, asset_type_id, reflect_asset) in assets {
        let handles: Vec<_> = reflect_asset.ids(world).collect();

        ui.collapsing(format!("{asset_name} ({})", handles.len()), |ui| {
            for handle in handles {
                let selected = match *selection {
                    InspectorSelection::Asset(_, _, selected_id) => selected_id == handle,
                    _ => false,
                };

                if ui
                    .selectable_label(selected, format!("{handle:?}"))
                    .clicked()
                {
                    *selection =
                        InspectorSelection::Asset(asset_type_id, asset_name.to_string(), handle);
                    chosen = true;
                }
            }
        });
    }
    chosen
}
