//! `wait.until` in a big_space grid: positions are absolute, and half of one cannot be waited on.

use bevy::{prelude::*, time::TimePlugin};
use ename_big_space::{CellCoord, GRID_BACKEND, Grid};
use ename_engine::{
    command::{
        Caller, CommandError, CommandPlugin, CommandScope, CommandWorldExt, JobId, JobStatus, Jobs,
        Reply,
    },
    time::TimeControlPlugin,
    wait::WaitPlugin,
};
use serde_json::{Value, json};

/// One named entity in cell 2 of a grid with 100 m cells, and one outside every grid.
fn app() -> (App, Entity) {
    let mut app = App::new();
    app.add_plugins((TimePlugin, TimeControlPlugin, CommandPlugin, WaitPlugin))
        .register_type::<Transform>()
        .register_type::<CellCoord>()
        .insert_resource(GRID_BACKEND);
    let grid = app.world_mut().spawn(Grid::new(100.0, 0.0)).id();
    let body = app
        .world_mut()
        .spawn((
            Name::new("Body"),
            ChildOf(grid),
            CellCoord::new(0, 2, 0),
            Transform::from_xyz(0.0, 5.0, 0.0),
        ))
        .id();
    app.world_mut()
        .spawn((Name::new("Crate"), Transform::default()));
    (app, body)
}

fn call(app: &mut App, condition: Value) -> Result<JobId, CommandError> {
    let caller = Caller {
        scope: CommandScope::Development,
        cwd: None,
    };
    let params = json!({ "condition": condition });
    match app.world_mut().call_command("wait.until", params, caller)? {
        Reply::Job(job) => Ok(job),
        Reply::Done(value) => panic!("not a job: {value}"),
    }
}

fn status(app: &App, job: &JobId) -> JobStatus {
    app.world()
        .resource::<Jobs>()
        .status(job, CommandScope::Development)
        .unwrap()
}

fn below(name: &str, value: f64) -> Value {
    json!({ "position": { "name": name, "axis": "y", "op": "lt", "value": value } })
}

#[test]
fn a_position_condition_compares_absolute_metres() {
    let (mut app, body) = app();
    // Cell 2 of 100 m plus 5 m: 205 m, not the 5 m the transform alone says.
    let job = call(&mut app, below("Body", 200.0)).unwrap();
    app.update();
    assert_eq!(status(&app, &job).state, "running");
    app.world_mut()
        .entity_mut(body)
        .insert(CellCoord::new(0, 1, 0));
    app.update();
    assert_eq!(
        status(&app, &job).result.unwrap()["met"]["position"],
        json!([0.0, 105.0, 0.0])
    );
}

#[test]
fn an_entity_outside_every_grid_has_no_position_to_wait_for() {
    let (mut app, _) = app();
    let err = call(&mut app, below("Crate", 1.0)).unwrap_err();
    assert_eq!(err.kind, "not_on_grid");
}

#[test]
fn half_a_grid_position_is_refused_with_a_hint() {
    let (mut app, _) = app();
    for path in ["translation.y", ".translation", "#0", ".#0.y", ""] {
        let condition = json!({ "component": {
            "name": "Body", "component": "Transform", "path": path, "op": "lt", "value": 0
        } });
        let err = call(&mut app, condition).unwrap_err();
        assert_eq!(err.kind, "invalid_params", "{path}");
    }
    let condition =
        json!({ "component": { "name": "Body", "component": "CellCoord", "op": "exists" } });
    let err = call(&mut app, condition).unwrap_err();
    assert_eq!(err.kind, "invalid_params");
    assert!(err.hint.unwrap().contains("position"));
}
