//! Example content for the debug overlay (`F3`): a pane of its own on the left, and a row in a
//! section of the built-in Statistics pane.

use bevy::{diagnostic::FrameTimeDiagnosticsPlugin, prelude::*};
use ename_engine::{
    debug_overlay::{DebugCells, DebugPane, DebugPaneSide, DebugRow, DebugSection},
    perf::StatsSceneSection,
};

/// Adds an "Example" pane with a mesh count, and a frame count row in the Scene section.
pub struct StatsExamplePlugin;

impl Plugin for StatsExamplePlugin {
    fn build(&self, app: &mut App) {
        // The Statistics pane exists from `PreStartup`.
        app.add_systems(Startup, add_stats);
    }
}

fn add_stats(mut commands: Commands, scene: Single<Entity, With<StatsSceneSection>>) {
    commands.spawn((
        DebugPane::new("Example", DebugPaneSide::Left, 0),
        children![(
            DebugSection::new(0).with_header(["", "value"]),
            children![DebugRow::system("Meshes", 0, mesh_count)],
        )],
    ));
    commands.spawn((
        DebugRow::diagnostic("Frames", 20, FrameTimeDiagnosticsPlugin::FRAME_COUNT),
        ChildOf(*scene),
    ));
}

fn mesh_count(_host: In<Entity>, meshes: Query<(), With<Mesh3d>>) -> Option<DebugCells> {
    Some(DebugCells::one(meshes.iter().count().to_string()))
}
