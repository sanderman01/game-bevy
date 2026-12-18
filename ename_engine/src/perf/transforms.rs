//! Perf counters of how many `Transform`s and `GlobalTransform`s changed this frame, the input
//! to everything downstream that is change-driven: propagation, avian's `transform_to_position`
//! and AABB refits, and the render world's mesh extraction.

use bevy::{
    diagnostic::{Diagnostic, DiagnosticPath, Diagnostics, RegisterDiagnostic},
    prelude::*,
    transform::TransformSystems,
};

use super::{PerfAppExt, PerfDemand};

const CHANGED_LOCAL: DiagnosticPath = DiagnosticPath::const_new("transforms/changed_local");
const CHANGED_GLOBAL: DiagnosticPath = DiagnosticPath::const_new("transforms/changed_global");
const CHANGED_GLOBAL_MESHES: DiagnosticPath =
    DiagnosticPath::const_new("transforms/changed_global_meshes");

pub(super) fn build(app: &mut App) {
    for path in [CHANGED_LOCAL, CHANGED_GLOBAL, CHANGED_GLOBAL_MESHES] {
        app.register_diagnostic(
            Diagnostic::new(path.clone())
                .with_max_history_length(1)
                .with_smoothing_factor(0.0),
        )
        .register_perf_counter(path);
    }
    app.add_systems(
        PostUpdate,
        count_changed_transforms.after(TransformSystems::Propagate),
    );
}

/// Runs every frame, even with timing off, so `Changed` always spans exactly one frame; it
/// returns before iterating when off. Changes after it in the frame count towards the next.
fn count_changed_transforms(
    demand: Res<PerfDemand>,
    mut diagnostics: Diagnostics,
    locals: Query<(), Changed<Transform>>,
    globals: Query<(), Changed<GlobalTransform>>,
    meshes: Query<(), (Changed<GlobalTransform>, With<Mesh3d>)>,
) {
    if !demand.on() {
        return;
    }
    diagnostics.add_measurement(&CHANGED_LOCAL, || locals.iter().count() as f64);
    diagnostics.add_measurement(&CHANGED_GLOBAL, || globals.iter().count() as f64);
    diagnostics.add_measurement(&CHANGED_GLOBAL_MESHES, || meshes.iter().count() as f64);
}
