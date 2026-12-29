//! Publishes the frame big_space draws in, for [`spatial`](ename_engine::spatial).

use bevy::prelude::*;
use big_space::prelude::{BigSpace, Grid};

use ename_engine::spatial::{CurrentRenderFrame, RenderFrame};

/// The one root grid's frame as of this frame's propagation, its floating origin's cell and the
/// transform from that cell to render space; `None` with zero or several root grids.
pub(crate) fn publish_render_frame(
    roots: Query<&Grid, With<BigSpace>>,
    mut current: ResMut<CurrentRenderFrame>,
) {
    let mut roots = roots.iter();
    let frame = match (roots.next(), roots.next()) {
        (Some(grid), None) => {
            let local = grid.local_floating_origin();
            Some(RenderFrame::new(
                grid.cell_to_float(&local.cell()),
                local.grid_transform(),
            ))
        }
        _ => None,
    };
    current.set_if_neq(CurrentRenderFrame(frame));
}
