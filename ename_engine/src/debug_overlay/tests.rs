mod roots {
    use bevy::prelude::*;

    use crate::{
        camera::MainCamera,
        command::CommandPlugin,
        debug_overlay::{DebugOverlayHost, DebugOverlayOf, DebugOverlayPlugin},
        debug_switch::{DebugSwitchPlugin, DebugSwitchValue, DebugSwitchWorldExt},
    };

    // No `FeathersCorePlugin`: the roots get no panes, which is all the reconcile needs.
    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            CommandPlugin,
            DebugSwitchPlugin,
            DebugOverlayPlugin,
        ));
        app.finish();
        app.cleanup();
        app
    }

    fn set_stats(app: &mut App, on: bool) {
        app.world_mut()
            .set_debug_switch("overlay.debug", DebugSwitchValue::Bool(on), "test")
            .unwrap();
        app.update();
    }

    /// Hosts with a panel root, sorted.
    fn panel_hosts(app: &mut App) -> Vec<Entity> {
        let world = app.world_mut();
        let mut hosts: Vec<Entity> = world
            .query::<&DebugOverlayOf>()
            .iter(world)
            .map(|of| of.0)
            .collect();
        hosts.sort();
        hosts
    }

    fn root_of(app: &mut App, host: Entity) -> Entity {
        let world = app.world_mut();
        world
            .query::<(Entity, &DebugOverlayOf)>()
            .iter(world)
            .find(|(_, of)| of.0 == host)
            .map(|(root, _)| root)
            .unwrap()
    }

    #[test]
    fn panels_follow_the_switch_and_their_hosts() {
        let mut app = app();
        let marked = app
            .world_mut()
            .spawn((Camera::default(), DebugOverlayHost))
            .id();
        let main = app.world_mut().spawn((Camera::default(), MainCamera)).id();
        app.world_mut().spawn(Camera::default());
        app.update();
        assert!(panel_hosts(&mut app).is_empty());

        set_stats(&mut app, true);
        let mut both = vec![marked, main];
        both.sort();
        assert_eq!(panel_hosts(&mut app), both);
        // Reconciling again spawns no second root.
        app.update();
        assert_eq!(panel_hosts(&mut app), both);

        app.world_mut()
            .entity_mut(marked)
            .remove::<DebugOverlayHost>();
        app.update();
        assert_eq!(panel_hosts(&mut app), [main]);

        // A second main camera: the filter no longer selects one.
        let second = app.world_mut().spawn((Camera::default(), MainCamera)).id();
        app.update();
        assert!(panel_hosts(&mut app).is_empty());
        app.world_mut().despawn(second);
        app.update();
        assert_eq!(panel_hosts(&mut app), [main]);

        let root = root_of(&mut app, main);
        app.world_mut().despawn(root);
        assert!(app.world().get_entity(main).is_ok());

        app.update();
        let root = root_of(&mut app, main);
        app.world_mut().despawn(main);
        assert!(app.world().get_entity(root).is_err());

        let host = app
            .world_mut()
            .spawn((Camera::default(), DebugOverlayHost))
            .id();
        app.update();
        assert_eq!(panel_hosts(&mut app), [host]);
        set_stats(&mut app, false);
        assert!(panel_hosts(&mut app).is_empty());
    }

    #[test]
    fn a_main_camera_that_is_also_a_host_gets_one_panel() {
        let mut app = app();
        let main = app
            .world_mut()
            .spawn((Camera::default(), MainCamera, DebugOverlayHost))
            .id();
        set_stats(&mut app, true);
        assert_eq!(panel_hosts(&mut app), [main]);
        app.update();
        assert_eq!(panel_hosts(&mut app), [main]);
    }

    #[test]
    fn reconcile_keeps_one_panel_per_wanted_host() {
        use crate::debug_overlay::panes::reconcile;

        let [a, b, c, p1, p2, p3] =
            [1, 2, 3, 11, 12, 13].map(|index| Entity::from_raw_u32(index).unwrap());
        // `a` wanted twice and doubled, `b` unwanted, `c` new.
        let (despawn, spawn) = reconcile([a, a, c], [(p1, a), (p2, a), (p3, b)]);
        assert_eq!(despawn, [p2, p3]);
        assert_eq!(spawn, [c]);
    }
}

/// Content tests, on the built-in Statistics pane and panes of their own.
mod content {
    use bevy::{ecs::system::SystemIdMarker, prelude::*};

    use crate::{
        command::CommandPlugin,
        debug_overlay::{
            DebugCells, DebugOverlayHost, DebugOverlayOf, DebugOverlayPlugin, DebugPane,
            DebugPaneSide, DebugRow, DebugSection,
            panes::{
                content::{self, DebugOverlayValues, DebugWarning, DebugWarnings, Layout},
                refresh_overlays,
            },
        },
        debug_switch::{DebugSwitchPlugin, DebugSwitchValue, DebugSwitchWorldExt},
        perf::{
            PerfPlugin, StatisticsPane, StatsFpsSection, StatsSceneSection, StatsTimingSection,
        },
    };

    /// No feathers: overlays get values but no UI, which is all these need.
    fn app() -> (App, Entity) {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            CommandPlugin,
            DebugSwitchPlugin,
            DebugOverlayPlugin,
            PerfPlugin,
        ));
        app.finish();
        app.cleanup();
        let host = app
            .world_mut()
            .spawn((Camera::default(), DebugOverlayHost, Name::new("host a")))
            .id();
        app.world_mut()
            .set_debug_switch("overlay.debug", DebugSwitchValue::Bool(true), "test")
            .unwrap();
        app.update();
        (app, host)
    }

    fn layout(app: &mut App) -> Layout {
        content::layout(app.world_mut(), &mut DebugWarnings::default())
    }

    fn name(app: &App, entity: Entity) -> String {
        app.world().get::<Name>(entity).unwrap().to_string()
    }

    /// Section names with their row labels, in overlay order.
    fn outline(app: &mut App) -> Vec<(String, Vec<String>)> {
        let layout = layout(app);
        layout
            .sections()
            .map(|section| {
                let rows = section.rows.iter().map(|row| row.label.to_string());
                (name(app, section.entity), rows.collect())
            })
            .collect()
    }

    fn section<T: Component>(app: &mut App) -> Entity {
        let world = app.world_mut();
        world
            .query_filtered::<Entity, With<T>>()
            .single(world)
            .unwrap()
    }

    /// Pane titles per side, in overlay order.
    fn panes(app: &mut App) -> Vec<(DebugPaneSide, String)> {
        let layout = layout(app);
        layout
            .0
            .iter()
            .map(|pane| (pane.side, pane.title.to_string()))
            .collect()
    }

    fn refresh(app: &mut App) {
        refresh_overlays(app.world_mut());
    }

    fn values(app: &mut App, host: Entity) -> &DebugOverlayValues {
        let world = app.world_mut();
        let panel = world
            .query::<(Entity, &DebugOverlayOf)>()
            .iter(world)
            .find(|(_, of)| of.0 == host)
            .map(|(panel, _)| panel)
            .unwrap();
        app.world().get::<DebugOverlayValues>(panel).unwrap()
    }

    fn cells(app: &mut App, host: Entity, row: Entity) -> Option<Vec<String>> {
        values(app, host).row(row).map(<[String]>::to_vec)
    }

    fn warned(app: &App, row: Entity, warning: DebugWarning) -> usize {
        let warnings = &app.world().resource::<DebugWarnings>().0;
        warnings.iter().filter(|w| **w == (row, warning)).count()
    }

    fn text(text: &'static str) -> impl Fn(In<Entity>) -> Option<DebugCells> {
        move |_| Some(DebugCells::one(text))
    }

    fn strings(cells: &[&str]) -> Option<Vec<String>> {
        Some(cells.iter().map(|cell| cell.to_string()).collect())
    }

    #[test]
    fn sections_and_rows_sort_by_order_with_ties_in_child_order() {
        let (mut app, _) = app();
        let pane = section::<StatisticsPane>(&mut app);
        let world = app.world_mut();
        world.spawn((
            ChildOf(pane),
            DebugSection::titled("A", 5),
            children![
                DebugRow::system("a1", 10, text("1")),
                DebugRow::system("a2", 0, text("2")),
                DebugRow::system("a3", 10, text("3")),
            ],
        ));
        world.spawn((DebugSection::titled("B", 5), ChildOf(pane)));
        world.spawn((DebugSection::titled("C", -1), ChildOf(pane)));
        app.update();
        let outline = outline(&mut app);
        let sections: Vec<&str> = outline.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(sections, ["C", "FPS", "A", "B", "Timing", "Scene"]);
        assert_eq!(outline[2].1, ["a2", "a1", "a3"]);
        assert_eq!(outline[4].1, ["Frame", "CPU", "GPU"]);
        assert_eq!(outline[5].1, ["Entities", "View"]);
    }

    #[test]
    fn rows_added_and_despawned_at_runtime_follow() {
        let (mut app, host) = app();
        let scene = section::<StatsSceneSection>(&mut app);
        let row = app
            .world_mut()
            .spawn((DebugRow::system("Extra", 20, text("x")), ChildOf(scene)))
            .id();
        refresh(&mut app);
        assert_eq!(outline(&mut app)[2].1, ["Entities", "View", "Extra"]);
        assert_eq!(cells(&mut app, host, row), strings(&["x"]));

        app.world_mut().despawn(row);
        refresh(&mut app);
        assert_eq!(outline(&mut app)[2].1, ["Entities", "View"]);
        assert_eq!(cells(&mut app, host, row), None);
    }

    #[test]
    fn a_row_moves_with_its_parent() {
        let (mut app, _) = app();
        let scene = section::<StatsSceneSection>(&mut app);
        let fps = section::<StatsFpsSection>(&mut app);
        let row = app
            .world_mut()
            .spawn((DebugRow::system("Moving", 5, text("m")), ChildOf(scene)))
            .id();
        assert_eq!(outline(&mut app)[2].1, ["Entities", "Moving", "View"]);
        app.world_mut().entity_mut(row).insert(ChildOf(fps));
        let outline = outline(&mut app);
        assert_eq!(outline[0].1, ["FPS", "Moving"]);
        assert_eq!(outline[2].1, ["Entities", "View"]);
    }

    #[test]
    fn field_edits_and_child_swaps_change_the_layout() {
        let (mut app, _) = app();
        let pane = section::<StatisticsPane>(&mut app);
        let section = app
            .world_mut()
            .spawn((
                ChildOf(pane),
                DebugSection::titled("Edits", 100),
                children![
                    DebugRow::system("one", 0, text("1")),
                    DebugRow::system("two", 0, text("2")),
                ],
            ))
            .id();
        app.update();
        let before = layout(&mut app);
        let rows = &before.sections().last().unwrap().rows;
        let (first, second) = (rows[0].entity, rows[1].entity);

        app.world_mut().get_mut::<DebugRow>(first).unwrap().order = 1;
        let reordered = layout(&mut app);
        assert_ne!(reordered, before);
        assert_eq!(outline(&mut app)[3].1, ["two", "one"]);
        app.world_mut().get_mut::<DebugRow>(first).unwrap().order = 0;
        assert_eq!(layout(&mut app), before);

        app.world_mut().get_mut::<DebugRow>(second).unwrap().label = "deux".into();
        assert_ne!(layout(&mut app), before);
        app.world_mut().get_mut::<DebugRow>(second).unwrap().label = "two".into();
        assert_eq!(layout(&mut app), before);

        app.world_mut()
            .get_mut::<Children>(section)
            .unwrap()
            .swap(0, 1);
        assert_ne!(layout(&mut app), before);
        assert_eq!(outline(&mut app)[3].1, ["two", "one"]);
    }

    #[test]
    fn a_despawned_section_takes_its_rows() {
        let (mut app, _) = app();
        let pane = section::<StatisticsPane>(&mut app);
        let section = app
            .world_mut()
            .spawn((
                ChildOf(pane),
                DebugSection::titled("Gone", 100),
                children![DebugRow::system("row", 0, text("r"))],
            ))
            .id();
        app.update();
        let row = layout(&mut app).sections().last().unwrap().rows[0].entity;
        app.world_mut().despawn(section);
        assert!(app.world().get_entity(row).is_err());
        assert_eq!(outline(&mut app).len(), 3);
    }

    #[test]
    fn removed_rows_leave_no_system_entities() {
        let (mut app, _) = app();
        let scene = section::<StatsSceneSection>(&mut app);
        let count = |app: &mut App| {
            let world = app.world_mut();
            world.query::<&SystemIdMarker>().iter(world).count()
        };
        refresh(&mut app);
        app.update();
        let base = count(&mut app);
        for _ in 0..3 {
            let row = app
                .world_mut()
                .spawn((DebugRow::system("Temp", 50, text("t")), ChildOf(scene)))
                .id();
            refresh(&mut app);
            assert_eq!(count(&mut app), base + 1);
            app.world_mut().despawn(row);
            app.update();
            assert_eq!(count(&mut app), base);
        }
    }

    #[derive(Resource)]
    struct Missing;

    #[test]
    fn a_failing_or_removed_system_hides_its_row_and_warns_once() {
        let (mut app, host) = app();
        let scene = section::<StatsSceneSection>(&mut app);
        let failing = app
            .world_mut()
            .spawn((
                DebugRow::system("Failing", 50, |_: In<Entity>, _: Res<Missing>| {
                    Some(DebugCells::one("never"))
                }),
                ChildOf(scene),
            ))
            .id();
        refresh(&mut app);
        refresh(&mut app);
        assert_eq!(cells(&mut app, host, failing), None);
        assert_eq!(warned(&app, failing, DebugWarning::Failed), 1);

        let systems = |app: &mut App| {
            let world = app.world_mut();
            let mut systems: Vec<Entity> = world
                .query_filtered::<Entity, With<SystemIdMarker>>()
                .iter(world)
                .collect();
            systems.sort();
            systems
        };
        let before = systems(&mut app);
        let removed = app
            .world_mut()
            .spawn((DebugRow::system("Removed", 60, text("r")), ChildOf(scene)))
            .id();
        refresh(&mut app);
        assert_eq!(cells(&mut app, host, removed), strings(&["r"]));
        let added: Vec<Entity> = systems(&mut app)
            .into_iter()
            .filter(|system| !before.contains(system))
            .collect();
        assert_eq!(added.len(), 1);
        app.world_mut().despawn(added[0]);
        refresh(&mut app);
        refresh(&mut app);
        assert_eq!(cells(&mut app, host, removed), None);
        assert_eq!(warned(&app, removed, DebugWarning::Failed), 1);
    }

    #[test]
    fn a_row_can_differ_per_host() {
        let (mut app, a) = app();
        let b = app
            .world_mut()
            .spawn((Camera::default(), DebugOverlayHost, Name::new("host b")))
            .id();
        app.update();
        let scene = section::<StatsSceneSection>(&mut app);
        let row = app
            .world_mut()
            .spawn((
                DebugRow::system("Host", 50, |In(host): In<Entity>, names: Query<&Name>| {
                    Some(DebugCells::one(names.get(host).ok()?.as_str()))
                }),
                ChildOf(scene),
            ))
            .id();
        refresh(&mut app);
        assert_eq!(cells(&mut app, a, row), strings(&["host a"]));
        assert_eq!(cells(&mut app, b, row), strings(&["host b"]));
    }

    #[test]
    fn a_cell_count_mismatch_is_joined_into_the_last_column_and_warns_once() {
        let (mut app, host) = app();
        let timing = section::<StatsTimingSection>(&mut app);
        let scene = section::<StatsSceneSection>(&mut app);
        let three = app
            .world_mut()
            .spawn((
                DebugRow::system("Three", 50, |_: In<Entity>| {
                    Some(DebugCells::from(["a", "b", "c"]))
                }),
                ChildOf(timing),
            ))
            .id();
        let two = app
            .world_mut()
            .spawn((
                DebugRow::system("Two", 50, |_: In<Entity>| {
                    Some(DebugCells::from(["x", "y"]))
                }),
                ChildOf(scene),
            ))
            .id();
        refresh(&mut app);
        refresh(&mut app);
        assert_eq!(cells(&mut app, host, three), strings(&["", "a b c"]));
        assert_eq!(cells(&mut app, host, two), strings(&["x y"]));
        assert_eq!(warned(&app, three, DebugWarning::Cells), 1);
        assert_eq!(warned(&app, two, DebugWarning::Cells), 1);
    }

    #[test]
    fn a_section_whose_rows_all_hide_is_hidden() {
        let (mut app, host) = app();
        let pane = section::<StatisticsPane>(&mut app);
        let section = app
            .world_mut()
            .spawn((
                ChildOf(pane),
                DebugSection::titled("Quiet", 100).with_header(["", "value"]),
                children![
                    DebugRow::system("none", 0, |_: In<Entity>| None),
                    DebugRow::system("skipped", 10, |_: In<Entity>, _: Single<&Missing>| {
                        Some(DebugCells::one("never"))
                    }),
                ],
            ))
            .id();
        refresh(&mut app);
        let layout = layout(&mut app);
        let quiet = layout.sections().find(|s| s.entity == section).unwrap();
        assert!(!values(&mut app, host).shows(quiet));
        // `Skipped` is not a failure.
        assert_eq!(app.world().resource::<DebugWarnings>().0.len(), 0);

        app.world_mut()
            .spawn((DebugRow::system("some", 20, text("1")), ChildOf(section)));
        refresh(&mut app);
        let layout = self::layout(&mut app);
        let quiet = layout.sections().find(|s| s.entity == section).unwrap();
        assert!(values(&mut app, host).shows(quiet));
    }

    #[test]
    fn a_row_without_a_section_is_ignored_and_warns_once() {
        let (mut app, host) = app();
        let loose = app
            .world_mut()
            .spawn(DebugRow::system("Loose", 0, text("l")))
            .id();
        let parent = app.world_mut().spawn_empty().id();
        let misplaced = app
            .world_mut()
            .spawn((DebugRow::system("Misplaced", 0, text("m")), ChildOf(parent)))
            .id();
        refresh(&mut app);
        refresh(&mut app);
        let outline = outline(&mut app);
        assert!(outline.iter().all(|(_, rows)| rows.len() <= 3));
        assert_eq!(cells(&mut app, host, loose), None);
        assert_eq!(cells(&mut app, host, misplaced), None);
        assert_eq!(warned(&app, loose, DebugWarning::Unplaced), 1);
        assert_eq!(warned(&app, misplaced, DebugWarning::Unplaced), 1);
    }

    #[test]
    fn panes_sort_by_side_then_order_with_ties_in_child_order() {
        let (mut app, _) = app();
        let world = app.world_mut();
        world.spawn(DebugPane::new("R5", DebugPaneSide::Right, 5));
        world.spawn(DebugPane::new("L1", DebugPaneSide::Left, 1));
        world.spawn(DebugPane::new("L0a", DebugPaneSide::Left, 0));
        world.spawn(DebugPane::new("L0b", DebugPaneSide::Left, 0));
        world.spawn(DebugPane::new("R-1", DebugPaneSide::Right, -1));
        app.update();
        let (left, right) = (DebugPaneSide::Left, DebugPaneSide::Right);
        let expected = [
            (left, "L0a"),
            (left, "L0b"),
            (left, "L1"),
            (right, "R-1"),
            (right, "Statistics"),
            (right, "R5"),
        ]
        .map(|(side, title)| (side, title.to_owned()));
        assert_eq!(panes(&mut app), expected);
    }

    #[test]
    fn a_pane_shows_while_any_of_its_rows_shows() {
        let (mut app, host) = app();
        let pane = app
            .world_mut()
            .spawn((
                DebugPane::new("Mine", DebugPaneSide::Left, 0),
                children![(
                    DebugSection::new(0),
                    children![DebugRow::system("none", 0, |_: In<Entity>| None)],
                )],
            ))
            .id();
        app.update();
        refresh(&mut app);
        let shows = |app: &mut App| {
            let layout = layout(app);
            let mine = layout.0.iter().find(|p| p.entity == pane).unwrap().clone();
            values(app, host).shows_pane(&mine)
        };
        assert!(!shows(&mut app));
        let section = layout(&mut app)
            .0
            .iter()
            .find(|p| p.entity == pane)
            .unwrap()
            .sections[0]
            .entity;
        app.world_mut()
            .spawn((DebugRow::system("some", 10, text("1")), ChildOf(section)));
        refresh(&mut app);
        assert!(shows(&mut app));
    }

    #[test]
    fn a_section_outside_a_pane_is_ignored_and_warns_once() {
        let (mut app, host) = app();
        let root = section::<crate::debug_overlay::DebugOverlayContent>(&mut app);
        let loose = app
            .world_mut()
            .spawn((
                DebugSection::new(0),
                children![DebugRow::system("loose", 0, text("l"))],
            ))
            .id();
        let under_root = app
            .world_mut()
            .spawn((
                DebugSection::new(0),
                ChildOf(root),
                children![DebugRow::system("rooted", 0, text("r"))],
            ))
            .id();
        app.update();
        refresh(&mut app);
        refresh(&mut app);
        let rows: Vec<Entity> = [loose, under_root]
            .iter()
            .map(|&section| app.world().get::<Children>(section).unwrap()[0])
            .collect();
        for row in rows {
            assert_eq!(cells(&mut app, host, row), None);
        }
        assert_eq!(warned(&app, loose, DebugWarning::Unplaced), 1);
        assert_eq!(warned(&app, under_root, DebugWarning::Unplaced), 1);
        // A pane under a pane is not placed either.
        let statistics = section::<StatisticsPane>(&mut app);
        let nested = app
            .world_mut()
            .spawn((
                DebugPane::new("Nested", DebugPaneSide::Left, 0),
                ChildOf(statistics),
            ))
            .id();
        app.update();
        refresh(&mut app);
        assert_eq!(warned(&app, nested, DebugWarning::Unplaced), 1);
        assert!(panes(&mut app).iter().all(|(_, title)| title != "Nested"));
    }
}
