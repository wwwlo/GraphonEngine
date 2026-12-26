use super::*;
use crate::{editor::test_session, editor_settings::UiPrefs};
use egui_tiles::{Container, Tile, TileId};
use serde_yaml_ng::Value;

fn id(dock: &DockLayout, pane: DockPane) -> TileId {
    dock.tree.tiles.find_pane(&pane).unwrap()
}

fn tab_group(dock: &DockLayout, pane: DockPane) -> TileId {
    dock.tree.tiles.parent_of(id(dock, pane)).unwrap()
}

fn active(dock: &DockLayout, pane: DockPane) -> bool {
    dock.tree.active_tiles().contains(&id(dock, pane))
}

fn move_beside(dock: &mut DockLayout, pane: DockPane, neighbor: DockPane) {
    dock.tree
        .move_tile_to_container(id(dock, pane), tab_group(dock, neighbor), 1, false);
    dock.tree
        .make_active(|_, t| matches!(t, Tile::Pane(p) if *p == pane));
}

#[test]
fn old_profile_migrates_all_flags_float_bounds_and_browser_height() {
    let ui: UiPrefs = serde_yaml_ng::from_str("browser_open: true\nbrowser_docked: true\nbrowser_dock_height: 340\noutliner_open: true\noutliner_docked: false\nfloat_rects: { Outliner: [30, 40, 350, 600] }\n").unwrap();
    let mut session = test_session();
    session.apply_ui_settings(&ui, &Default::default(), false, false);
    let mut dock = DockLayout::default();
    dock.sync_sized(&session, egui::vec2(1440.0, 900.0));
    for pane in DockPane::ALL {
        let (open, docked) = pane.flags(&session);
        assert_eq!(
            dock.tree.is_visible(id(&dock, pane)),
            open && docked,
            "{pane:?}"
        );
    }
    let browser_group = tab_group(&dock, DockPane::Browser);
    let Some(Container::Linear(vertical)) = dock.tree.tiles.get_container(dock.tree.root.unwrap())
    else {
        panic!()
    };
    assert_eq!(vertical.dir, LinearDir::Vertical);
    assert!((vertical.shares[browser_group] / 2.0 - 340.0 / 900.0).abs() < 0.00001);
    assert_eq!(session.float_rects, ui.float_rects);
    assert!(active(&dock, DockPane::Scene));
}

#[test]
fn moved_tab_order_shares_and_active_tab_survive_settings_roundtrip() {
    let mut a = test_session();
    a.details.open = true;
    a.details.docked = true;
    a.outliner.open = true;
    a.outliner.docked = true;
    let mut dock = DockLayout::default();
    dock.sync(&a);
    move_beside(&mut dock, DockPane::Details, DockPane::Outliner);
    let root = dock.tree.root.unwrap();
    let Some(Tile::Container(Container::Linear(split))) = dock.tree.tiles.get_mut(root) else {
        panic!()
    };
    split.shares.set_share(split.children[1], 0.731);
    a.workspace_dock = dock;

    let yaml = serde_yaml_ng::to_string(&a.ui_snapshot()).unwrap();
    let decoded: UiPrefs = serde_yaml_ng::from_str(&yaml).unwrap();
    let mut b = test_session();
    b.apply_ui_settings(&decoded, &Default::default(), false, false);
    let mut restored = std::mem::take(&mut b.workspace_dock);
    restored.sync(&b);
    assert!(active(&restored, DockPane::Details));
    assert!(!active(&restored, DockPane::Outliner));
    assert_eq!(
        restored.snapshot(),
        a.workspace_dock.snapshot(),
        "split shares, descendants, tab order and selection"
    );
    // Steady-state sync must not reinitialize or reselect when the host changes size.
    let before = restored.snapshot();
    restored.sync_sized(&b, egui::vec2(3840.0, 2160.0));
    assert_eq!(restored.snapshot(), before);
}

#[test]
fn closing_floating_and_reopening_keep_custom_parent_and_reactivate() {
    let mut session = test_session();
    let pane = DockPane::Browser;
    pane.set_open(&mut session, true);
    pane.set_docked(&mut session, true);
    session.details.open = true;
    session.details.docked = true;
    let mut dock = DockLayout::default();
    dock.sync(&session);
    move_beside(&mut dock, pane, DockPane::Details);
    let tile = id(&dock, pane);
    let group = tab_group(&dock, pane);
    for float in [false, true] {
        if float {
            pane.set_docked(&mut session, false);
        } else {
            pane.set_open(&mut session, false);
        }
        dock.sync(&session);
        assert!(!dock.tree.is_visible(tile));
        dock.tree
            .make_active(|_, t| matches!(t, Tile::Pane(DockPane::Details)));
        pane.set_docked(&mut session, true);
        pane.set_open(&mut session, true);
        dock.sync(&session);
        assert_eq!(id(&dock, pane), tile);
        assert_eq!(tab_group(&dock, pane), group);
        assert!(active(&dock, pane));
    }
}

#[test]
fn reset_recovers_split_scene_without_mutating_visibility_or_floats() {
    let mut session = test_session();
    session.browser.open = true;
    session.browser.docked = false;
    session
        .float_rects
        .insert("browser".into(), [20., 25., 400., 600.]);
    let mut dock = DockLayout::default();
    dock.sync(&session);
    let initial = dock.snapshot();
    move_beside(&mut dock, DockPane::Scene, DockPane::Details);
    assert_ne!(dock.snapshot(), initial);
    dock.reset();
    dock.sync(&session);
    assert_eq!(dock.snapshot(), initial);
    assert_eq!(session.float_rects["browser"], [20., 25., 400., 600.]);
    assert_eq!(DockPane::Browser.flags(&session), (true, false));
    assert!(active(&dock, DockPane::Scene));
}

#[test]
fn invalid_topology_only_discards_workspace_not_other_editor_preferences() {
    let mut session = test_session();
    let mut dock = DockLayout::default();
    dock.sync(&session);
    let valid = serde_yaml_ng::to_value(dock.snapshot().unwrap()).unwrap();
    let integer = |n: usize| serde_yaml_ng::to_value(n).unwrap();
    let mut corrupt = Vec::new();
    let nodes = valid["nodes"].as_sequence().unwrap();
    let pane_indices: Vec<_> = nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| n["kind"].as_str() == Some("pane"))
        .map(|(i, _)| i)
        .collect();
    let scene = pane_indices
        .iter()
        .copied()
        .find(|&i| nodes[i]["pane"].as_str() == Some("Scene"))
        .unwrap();
    let non_scene = *pane_indices.iter().find(|i| **i != scene).unwrap();
    let mut duplicate = valid.clone();
    duplicate["nodes"][scene]["pane"] = nodes[non_scene]["pane"].clone();
    corrupt.push(duplicate);
    let mut unknown = valid.clone();
    unknown["nodes"][non_scene]["pane"] = Value::String("NotAPane".into());
    corrupt.push(unknown);
    let mut wrong_version = valid.clone();
    wrong_version["version"] = integer(99);
    corrupt.push(wrong_version);
    let root = nodes.len() - 1;
    let mut cycle = valid.clone();
    cycle["nodes"][root]["children"][0] = integer(root);
    corrupt.push(cycle);
    let mut missing_child = valid.clone();
    missing_child["nodes"][root]["children"][0] = integer(9999);
    corrupt.push(missing_child);
    let mut nan = valid.clone();
    nan["nodes"][root]["shares"][0] = serde_yaml_ng::to_value(f32::NAN).unwrap();
    corrupt.push(nan);
    let tabs = nodes
        .iter()
        .position(|v| v["kind"].as_str() == Some("tabs"))
        .unwrap();
    let mut invalid_tab = valid.clone();
    invalid_tab["nodes"][tabs]["active"] = integer(999);
    corrupt.push(invalid_tab);
    corrupt.push(Value::String("invalid old structure".into()));
    for invalid in corrupt {
        let mut prefs = serde_yaml_ng::to_value(UiPrefs::default()).unwrap();
        prefs["workspace_dock"] = invalid;
        prefs["browser_search"] = Value::String("untouched".into());
        let decoded: UiPrefs = serde_yaml_ng::from_value(prefs).unwrap();
        assert_eq!(decoded.browser_search, "untouched");
        assert!(decoded.workspace_dock.is_none());
        session.apply_ui_settings(&decoded, &Default::default(), false, false);
        let mut restored = std::mem::take(&mut session.workspace_dock);
        restored.sync(&session);
        assert!(active(&restored, DockPane::Scene));
    }
}
