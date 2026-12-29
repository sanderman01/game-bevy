//! A game or an add-on crate can keep a component of its own out of saved stages.

use bevy::{app::TaskPoolPlugin, asset::AssetPlugin, prelude::*};
use ename_engine::stage::{DenyStageComponentAppExt, DynamicWorldFormat, StageFormat};

#[derive(Component, Reflect, Default)]
#[reflect(Component)]
struct Saved(i32);

#[derive(Component, Reflect, Default)]
#[reflect(Component)]
struct RuntimeOnly;

/// A stage holding one entity with both components, as saved by `app`.
fn save(mut app: App) -> String {
    app.add_plugins((TaskPoolPlugin::default(), AssetPlugin::default()))
        .register_type::<Saved>()
        .register_type::<RuntimeOnly>();
    let entity = app.world_mut().spawn((Saved(7), RuntimeOnly)).id();
    let bytes = DynamicWorldFormat
        .serialize(app.world(), &[entity])
        .expect("serialize succeeds");
    String::from_utf8(bytes).expect("ron is valid utf8")
}

#[test]
fn a_denied_component_is_not_saved_and_the_rest_is() {
    let text = save(App::new());
    assert!(text.contains("RuntimeOnly"), "saved by default: {text}");

    let mut app = App::new();
    app.deny_stage_component::<RuntimeOnly>();
    let text = save(app);
    assert!(!text.contains("RuntimeOnly"), "{text}");
    assert!(text.contains("Saved"), "{text}");
}
