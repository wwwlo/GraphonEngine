use super::*;
use std::time::Instant;

#[test]
fn unified_tree_asset_browser_keyboard_reaches_offscreen_and_preserves_selection() {
    super::tests::sg22i_material_files::with_folder_tree_fixture(|| {
        for dock in [true, false] {
            for zoom in [1.0, 2.0] {
                let mut h = Harness::new(0, dock, zoom, ViewMode::List);
                let first = "curves";
                let last = "input";
                h.session.browser.tree_dirs = std::iter::once(first.to_owned())
                    .chain((0..1000).map(|i| format!("fixture_{i:04}")))
                    .chain(std::iter::once(last.to_owned()))
                    .collect();
                for _ in 0..4 {
                    h.idle();
                }
                let top = h.idle();
                let (first_hit, tree_clip) =
                    label_in(&top, first, Rect::EVERYTHING).expect("first directory");
                assert!(label(&top, last).is_none());
                h.click(first_hit, egui::Modifiers::NONE);
                assert_eq!(h.session.browser.selected.as_deref(), Some(first));
                h.idle();
                let cache = h.session.browser.tree_rows.as_ref().unwrap().clone();
                h.key(egui::Key::End, egui::Modifiers::CTRL);
                for _ in 0..3 {
                    h.idle();
                }
                let bottom = h.idle();
                assert!(
                    label_in(&bottom, last, tree_clip).is_some(),
                    "Ctrl+End must reveal the focused folder: dock={dock}, zoom={zoom}"
                );
                // The selected folder still appears in the breadcrumb outside this clip.
                assert!(label_in(&bottom, first, tree_clip).is_none());
                assert!(h.session.browser.viewport_probe.tree_rows < 70);
                assert!(Arc::ptr_eq(
                    &cache,
                    h.session.browser.tree_rows.as_ref().unwrap()
                ));
                assert_eq!(h.session.browser.selected_source_rels(), [first]);
                h.key(egui::Key::Space, egui::Modifiers::CTRL);
                assert_eq!(h.session.browser.selected_source_rels(), [first, last]);
                h.key(egui::Key::Enter, egui::Modifiers::NONE);
                assert_eq!(h.session.browser.cwd, last);
            }
        }
    });
}

#[derive(Default)]
pub(super) struct Probe {
    pub(super) full_layout: bool,
    pub(super) legacy_details: bool,
    pub(super) detail_cells: usize,
    pub(super) tiles: usize,
    pub(super) tree_rows: usize,
    pub(super) last_triangle: Option<(String, Rect)>,
}

struct Harness {
    ctx: egui::Context,
    session: EditorSession,
    world: World,
    previews: PreviewStore,
    frames: u32,
    screen: Vec2,
}

impl Harness {
    fn new(count: usize, docked: bool, zoom: f32, mode: ViewMode) -> Self {
        let ctx = egui::Context::default();
        ctx.set_zoom_factor(zoom);
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        let mut session = crate::editor::test_session();
        session.browser.open = true;
        session.browser.docked = docked;
        session.browser.params_open = false;
        session.browser.dock_height = Some(480.0);
        session.browser.view = mode;
        session.browser.cwd = "scenes".into();
        session.capture_float_rect(
            "Ассеты",
            Rect::from_min_size(egui::pos2(30.0, 40.0), vec2(940.0, 600.0)),
        );
        session.browser.listing = Some(
            (0..count)
                .map(|i| {
                    let name = format!("QA{i:05}.ges");
                    AssetEntry::new(
                        name.clone(),
                        format!("scenes/{name}"),
                        AssetKind::Scene,
                        None,
                    )
                })
                .collect(),
        );
        Self {
            ctx,
            session,
            world: World::new(),
            previews: Default::default(),
            frames: 0,
            screen: vec2(1400.0, 900.0),
        }
    }

    fn paint(&mut self, events: Vec<egui::Event>, modifiers: egui::Modifiers) -> egui::FullOutput {
        self.frames += 1;
        self.session.browser.viewport_probe.tiles = 0;
        self.session.browser.viewport_probe.detail_cells = 0;
        self.session.browser.viewport_probe.tree_rows = 0;
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.screen)),
            time: Some(self.frames as f64 / 60.0),
            events: std::iter::once(egui::Event::ModifiersChanged(modifiers))
                .chain(events)
                .collect(),
            ..Default::default()
        };
        let mut full = self.ctx.run_ui(raw, |ui| {
            let dock = browser_docked_ui(ui, &mut self.world, &mut self.session, &self.previews);
            browser_float_ui(ui, &mut self.world, &mut self.session, &self.previews, dock);
        });
        full.textures_delta.clear();
        full
    }

    fn idle(&mut self) -> egui::FullOutput {
        self.paint(vec![], egui::Modifiers::NONE)
    }

    fn key(&mut self, key: egui::Key, modifiers: egui::Modifiers) {
        let event = |pressed| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        };
        self.paint(vec![event(true)], modifiers);
        self.paint(vec![event(false)], modifiers);
    }

    fn click(&mut self, pos: Pos2, modifiers: egui::Modifiers) {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers,
        };
        self.paint(
            vec![egui::Event::PointerMoved(pos), button(true)],
            modifiers,
        );
        self.paint(vec![button(false)], modifiers);
    }

    fn reveal(&mut self, key: &str) -> egui::FullOutput {
        self.session.browser.select_single(key);
        self.session.browser.scroll_to_selection = true;
        for _ in 0..4 {
            self.idle();
        }
        self.idle()
    }
}

fn label(frame: &egui::FullOutput, text: &str) -> Option<Pos2> {
    label_in(frame, text, Rect::EVERYTHING).map(|(pos, _)| pos)
}

fn label_in(frame: &egui::FullOutput, text: &str, panel: Rect) -> Option<(Pos2, Rect)> {
    frame.shapes.iter().find_map(|s| {
        let egui::epaint::Shape::Text(t) = &s.shape else {
            return None;
        };
        let rect = Rect::from_min_size(t.pos, t.galley.size());
        (t.galley.job.text == text && s.clip_rect.intersect(panel).contains_rect(rect))
            .then(|| (rect.center(), s.clip_rect))
    })
}

#[test]
fn actual_browser_clips_and_reveals_last_tile_in_all_views() {
    for dock in [true, false] {
        for zoom in [1.0, 2.0] {
            for mode in ViewMode::ALL {
                let mut h = Harness::new(1_000, dock, zoom, mode);
                for _ in 0..4 {
                    h.idle();
                }
                let top = h.idle();
                let desc = (dock, zoom, mode);
                assert!(label(&top, "QA00000.ges").is_some(), "top {desc:?}");
                assert!(label(&top, "QA00999.ges").is_none());
                let slots = h.session.browser.tile_slots.as_ref().unwrap().clone();
                let end = h.reveal("scenes/QA00999.ges");
                let p = label(&end, "QA00999.ges")
                    .unwrap_or_else(|| panic!("last tile not visible {desc:?}"));
                assert!(label(&end, "QA00000.ges").is_none());
                assert!(Arc::ptr_eq(
                    &slots,
                    h.session.browser.tile_slots.as_ref().unwrap()
                ));
                let count = h.session.browser.viewport_probe.tiles;
                assert!(
                    (1..140).contains(&count),
                    "materialized {count} tiles: {desc:?}"
                );
                // Shift-click the last item with another anchor far outside the viewport.
                h.session.browser.select_single("scenes/QA00000.ges");
                let hit = match mode {
                    ViewMode::Icons | ViewMode::SmallIcons | ViewMode::LargeIcons => {
                        p - vec2(0.0, 24.0)
                    }
                    _ => p,
                };
                h.click(hit, egui::Modifiers::SHIFT);
                assert_eq!(
                    h.session.browser.selected_extra.len(),
                    999,
                    "Shift range {desc:?}"
                );
            }
        }
    }
}

#[test]
fn long_tile_names_stop_before_the_next_visible_column() {
    let name = format!("{}.ges", "Я".repeat(200));
    for dock in [true, false] {
        for (screen, zoom) in [(vec2(1280., 720.), 1.), (vec2(1920., 1080.), 2.)] {
            let mut h = Harness::new(0, dock, zoom, ViewMode::Tiles);
            h.screen = screen;
            h.session.browser.listing = Some(
                [&name[..], "next.ges"]
                    .into_iter()
                    .map(|n| {
                        AssetEntry::new(n.into(), format!("scenes/{n}"), AssetKind::Scene, None)
                    })
                    .collect(),
            );
            for _ in 0..4 {
                h.idle();
            }
            let out = h.idle();
            let next = label(&out, "next.ges").expect("second tile");
            let first = out
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.job.text == name => {
                        Some(Rect::from_min_size(t.pos, t.galley.size()).intersect(s.clip_rect))
                    }
                    _ => None,
                })
                .expect("long filename");
            assert!(first.is_positive() && (first.center().y - next.y).abs() < 2.);
            assert!(first.right() < next.x - 48., "dock={dock} zoom={zoom}");
        }
    }
}

#[test]
fn resize_reflows_columns_without_rebuilding_membership() {
    let mut h = Harness::new(1_000, true, 1.0, ViewMode::Icons);
    for _ in 0..4 {
        h.idle();
    }
    let top_count = |frame: &egui::FullOutput| {
        let y = label(frame, "QA00000.ges").unwrap().y;
        (0..100)
            .filter(|i| {
                label(frame, &format!("QA{i:05}.ges")).is_some_and(|p| (p.y - y).abs() < 2.0)
            })
            .count()
    };
    let wide = top_count(&h.idle());
    let slots = h.session.browser.tile_slots.as_ref().unwrap().clone();
    h.session.browser.select_single("scenes/QA00014.ges");
    h.screen.x = 900.0;
    for _ in 0..4 {
        h.idle();
    }
    let narrow = top_count(&h.idle());
    assert!(narrow >= 2 && narrow < wide, "wide={wide}, narrow={narrow}");
    assert!(Arc::ptr_eq(
        &slots,
        h.session.browser.tile_slots.as_ref().unwrap()
    ));
    assert_eq!(
        h.session.browser.selected.as_deref(),
        Some("scenes/QA00014.ges")
    );
    let end = h.reveal("scenes/QA00999.ges");
    assert!(label(&end, "QA00999.ges").is_some());
}

#[test]
fn tree_virtualization_hides_collapsed_descendants_and_keeps_rename_visible() {
    for dock in [true, false] {
        for zoom in [1.0, 2.0] {
            let mut h = Harness::new(0, dock, zoom, ViewMode::List);
            h.session.browser.tree_dirs = (0..1000)
                .flat_map(|i| [format!("D{i:04}"), format!("D{i:04}/child")])
                .collect();
            for _ in 0..4 {
                h.idle();
            }
            let top = h.idle();
            let first = label(&top, "D0000").expect("visible folder");
            assert!(label(&top, "D0999").is_none());
            assert!(h.session.browser.viewport_probe.tree_rows < 70);
            assert_eq!(h.session.browser.tree_order.len(), 1000);
            let mut end = top;
            for _ in 0..12 {
                end = h.paint(
                    vec![
                        egui::Event::PointerMoved(first),
                        egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            phase: egui::TouchPhase::Move,
                            delta: vec2(0.0, -50000.0),
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    egui::Modifiers::NONE,
                );
                if label(&end, "D0999").is_some() {
                    break;
                }
            }
            assert!(
                label(&end, "D0999").is_some(),
                "tree did not scroll {dock} {zoom}"
            );
            assert!(label(&end, "D0000").is_none());
            let (folder, tri) = h
                .session
                .browser
                .viewport_probe
                .last_triangle
                .clone()
                .unwrap();
            assert_eq!(folder, "D0999");
            h.click(tri.center(), egui::Modifiers::NONE);
            h.idle();
            assert!(h
                .session
                .browser
                .tree_order
                .iter()
                .any(|d| d == "D0999/child"));
            // Inline rename keeps the real widget, not a painted mock. Escape
            // must cancel the edit without trying to rename a synthetic path.
            h.session.browser.editing = Some(folder.clone());
            h.session.browser.edit_buffer = "rename_guard".to_owned();
            h.session.browser.edit_focus_pending = true;
            h.idle();
            assert!(label(&h.idle(), "rename_guard").is_some());
            let escape = egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            };
            h.paint(vec![escape], egui::Modifiers::NONE);
            assert!(h.session.browser.editing.is_none());

            assert!(h.session.browser.viewport_probe.tree_rows < 70);
        }
    }
}

#[test]
fn hidden_texture_does_not_create_preview_work_and_lod_order_remains_complete() {
    let mut h = Harness::new(1_000, true, 1.0, ViewMode::Icons);
    let rel = "meshes/fixture.gltf";
    let mesh = AssetEntry::new(
        "fixture.gltf".to_owned(),
        rel.to_owned(),
        AssetKind::Mesh,
        None,
    );
    let texture = AssetEntry::new(
        "off.png".to_owned(),
        "textures/off.png".to_owned(),
        AssetKind::Texture,
        None,
    );
    let mut entries = h.session.browser.listing.as_deref().unwrap().to_vec();
    entries.extend([mesh, texture]);
    h.session.browser.listing = Some(entries.into());
    Arc::make_mut(&mut h.session.browser.mesh_names).insert(
        rel.into(),
        ["Tree_LOD0", "Tree_LOD1", "Rock"]
            .map(str::to_owned)
            .to_vec(),
    );
    for _ in 0..4 {
        h.idle();
    }
    assert!(h.session.browser.thumb_executor.is_none());
    assert!(h.session.browser.pending_previews.is_empty());
    for view in [ViewMode::Tiles, ViewMode::List, ViewMode::Details] {
        h.session.browser.view = view;
        h.reveal("textures/off.png");
        assert!(
            h.session.browser.thumb_executor.is_none(),
            "glyph-only view {view:?} requested pixel data"
        );
        assert!(h.session.browser.pending_previews.is_empty());
    }

    assert!(h
        .session
        .browser
        .order
        .contains(&format!("file:{rel}#Tree_LOD0")));
    assert!(!h
        .session
        .browser
        .order
        .contains(&format!("file:{rel}#Tree_LOD1")));
    h.session.browser.lod_expanded.insert(format!("{rel}#Tree"));
    h.session.browser.tile_slots = None;
    h.idle();
    assert!(h
        .session
        .browser
        .order
        .contains(&format!("file:{rel}#Tree_LOD1")));
}

#[test]
#[ignore = "matched CPU A/B; run alone with --ignored --nocapture --test-threads=1"]
fn bench_real_asset_browser_viewport() {
    for n in [1_000, 10_000] {
        let mut old = Harness::new(n, true, 1.0, ViewMode::Icons);
        let mut new = Harness::new(n, true, 1.0, ViewMode::Icons);
        old.session.browser.viewport_probe.full_layout = true;
        for _ in 0..6 {
            old.idle();
            new.idle();
        }
        let mut times = [Vec::new(), Vec::new()];
        for round in 0..64 {
            for arm in [round % 2, 1 - round % 2] {
                let h = if arm == 0 { &mut old } else { &mut new };
                let begin = Instant::now();
                drop(h.idle());
                times[arm].push(begin.elapsed().as_secs_f64() * 1000.);
            }
        }
        for (arm, samples) in times.iter_mut().enumerate() {
            println!(
                "asset_browser_raw n={n} layout={} cpu_ms={samples:?}",
                ["full", "viewport"][arm]
            );
            samples.sort_by(f64::total_cmp);
            let q = |p: usize| samples[(p * samples.len()).div_ceil(100) - 1];
            let h = if arm == 0 { &old } else { &new };
            println!(
                "asset_browser n={n} layout={} frames={} tiles={} p50_ms={:.4} p95_ms={:.4} p99_ms={:.4}",
                ["full", "viewport"][arm],
                samples.len(),
                h.session.browser.viewport_probe.tiles,
                q(50),
                q(95),
                q(99)
            );
        }
    }
}

fn narrow_details(count: usize, dock: bool, zoom: f32) -> Harness {
    let mut h = Harness::new(count, dock, zoom, ViewMode::Details);
    h.screen = vec2(820.0, 900.0);
    h.session.capture_float_rect(
        "Ассеты",
        Rect::from_min_size(egui::pos2(14.0, 24.0), vec2(760.0, 620.0)),
    );
    h
}

fn horizontal_wheel(h: &mut Harness, p: Pos2) -> egui::FullOutput {
    let mut frame = h.idle();
    for _ in 0..10 {
        frame = h.paint(
            vec![
                egui::Event::PointerMoved(p),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    phase: egui::TouchPhase::Move,
                    delta: vec2(-600.0, 0.0),
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            egui::Modifiers::NONE,
        );
    }
    frame
}

#[test]
fn first_switch_to_details_does_not_repeat_editor_layout() {
    let mut h = Harness::new(1_000, true, 1.0, ViewMode::List);
    for _ in 0..5 {
        h.idle();
    }
    h.session.browser.view = ViewMode::Details;
    let first = h.idle();
    assert_eq!(first.platform_output.num_completed_passes, 1);
    assert!(label(&first, "QA00000.ges").is_some());
}

#[test]
fn details_header_and_filename_survive_independent_scroll_axes() {
    for dock in [true, false] {
        for zoom in [1.0, 2.0] {
            let mut h = narrow_details(10_000, dock, zoom);
            for _ in 0..5 {
                h.idle();
            }
            let top = h.idle();
            let header = label(&top, "Имя").expect("visible name header before scrolling");
            assert!(label(&top, "Тип").is_some());
            let end = h.reveal("scenes/QA09999.ges");
            let filename = label(&end, "QA09999.ges").expect("last asset after reveal");
            let after = label(&end, "Имя").expect("pinned header after scrolling to row 9999");
            assert!(
                (after.y - header.y).abs() <= 1.0,
                "header moved in {dock}/{zoom}"
            );
            let shifted = horizontal_wheel(&mut h, filename);
            assert!(
                label(&shifted, "Тип").is_none(),
                "scrolling half did not move: {dock}/{zoom}"
            );
            let pinned = label(&shifted, "QA09999.ges").expect("name remained visible");
            assert!((pinned.x - filename.x).abs() <= 0.1);
            let path = label(&shifted, "scenes/QA09999.ges").expect("project-relative path");
            h.session.browser.select_single("scenes/QA00000.ges");
            h.click(path, egui::Modifiers::SHIFT);
            assert_eq!(
                h.session.browser.selected_extra.len(),
                9999,
                "metadata click {dock}/{zoom}"
            );
            assert!(h.session.browser.viewport_probe.detail_cells < 200);
            assert!(h.session.browser.viewport_probe.tiles < 50);
        }
    }
}

#[test]
fn details_metadata_and_pinned_cells_share_asset_actions() {
    for dock in [false, true] {
        for zoom in [1.0, 2.0] {
            let mut h = narrow_details(0, dock, zoom);
            let rel = "shaders/guard.gsf";
            h.session.browser.listing = Some(
                vec![AssetEntry::new(
                    "guard.gsf".into(),
                    rel.into(),
                    AssetKind::ShaderFunction,
                    None,
                )]
                .into(),
            );
            for _ in 0..5 {
                h.idle();
            }
            let p = label(&h.idle(), "guard.gsf").unwrap();
            let shifted = horizontal_wheel(&mut h, p);
            let path = label(&shifted, rel).expect("scrollable metadata");
            let pointer = |pos, button, pressed| egui::Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            h.paint(
                vec![
                    egui::Event::PointerMoved(path),
                    pointer(path, egui::PointerButton::Primary, true),
                ],
                egui::Modifiers::NONE,
            );
            h.paint(
                vec![egui::Event::PointerMoved(path + vec2(22.0, 1.0))],
                egui::Modifiers::NONE,
            );
            let drag = egui::DragAndDrop::payload::<DragAsset>(&h.ctx).expect("metadata drag");
            assert_eq!(drag.rel, rel);
            h.paint(
                vec![pointer(path, egui::PointerButton::Primary, false)],
                egui::Modifiers::NONE,
            );
            for _ in 0..24 {
                h.idle();
            }
            h.click(p, egui::Modifiers::NONE);
            h.click(p, egui::Modifiers::NONE);
            assert!(h.session.shader_editor_open, "double-click pinned name");
            assert_eq!(h.session.shader_editing.as_deref(), Some(rel));
            h.paint(
                vec![
                    egui::Event::PointerMoved(path),
                    pointer(path, egui::PointerButton::Secondary, true),
                ],
                egui::Modifiers::NONE,
            );
            h.paint(
                vec![pointer(path, egui::PointerButton::Secondary, false)],
                egui::Modifiers::NONE,
            );
            assert!(
                label(&h.idle(), "★ В избранное").is_some(),
                "metadata context menu {dock}/{zoom}"
            );
        }
    }
}

#[test]
#[ignore = "matched old virtual rows vs egui_table, CPU only; run alone"]
fn bench_details_table() {
    for n in [1_000, 10_000, 100_000] {
        let mut old = narrow_details(n, true, 1.0);
        old.session.browser.viewport_probe.legacy_details = true;
        let mut new = narrow_details(n, true, 1.0);
        for _ in 0..12 {
            old.idle();
            new.idle();
        }
        let mut times = [Vec::new(), Vec::new()];
        for pair in 0..150 {
            for which in [pair % 2, 1 - pair % 2] {
                let h = if which == 0 { &mut old } else { &mut new };
                let begin = Instant::now();
                drop(h.idle());
                times[which].push(begin.elapsed().as_secs_f64() * 1000.);
            }
        }
        for (i, samples) in times.iter_mut().enumerate() {
            samples.sort_by(f64::total_cmp);
            let q = |p: usize| samples[(p * samples.len()).div_ceil(100) - 1];
            let h = if i == 0 { &old } else { &new };
            let rows = h.session.browser.viewport_probe.tiles;
            let cells = if i == 0 {
                rows * 4
            } else {
                h.session.browser.viewport_probe.detail_cells
            };
            println!(
                "details_table n={n} layout={} frames={} rows={rows} cells={cells} p50_ms={:.4} p95_ms={:.4} p99_ms={:.4}",
                ["prior_virtual_rows", "egui_table"][i],
                samples.len(),
                q(50),
                q(95),
                q(99)
            );
        }
    }
}

#[test]
fn unified_tree_asset_browser_branches_ranges_and_modal_focus() {
    super::tests::sg22i_material_files::with_folder_tree_fixture(|| {
        use crate::editor_hotkeys::Chord;
        use egui::{Key, Modifiers as M};
        use winit::keyboard::KeyCode;
        for dock in [true, false] {
            for zoom in [1., 2.] {
                let mut h = Harness::new(0, dock, zoom, ViewMode::List);
                h.session.browser.tree_dirs =
                    ["behaviors", "behaviors/ai_demo", "curves", "fonts", "input"]
                        .map(str::to_owned)
                        .to_vec();
                for _ in 0..4 {
                    h.idle();
                }
                let start = label(&h.idle(), "behaviors").unwrap();
                h.click(start, M::NONE);
                h.idle();
                assert!(h.session.browser.expanded.contains("behaviors"));
                h.key(Key::ArrowLeft, M::NONE);
                assert!(!h.session.browser.expanded.contains("behaviors"));
                h.key(Key::ArrowRight, M::NONE);
                assert!(h.session.browser.expanded.contains("behaviors"));
                h.key(Key::ArrowRight, M::NONE);
                assert_eq!(
                    h.session.browser.selected_source_rels(),
                    ["behaviors/ai_demo"]
                );
                assert_eq!(h.session.browser.cwd, "behaviors"); // select, do not open yet
                h.key(Key::ArrowLeft, M::NONE);
                assert_eq!(h.session.browser.selected_source_rels(), ["behaviors"]);
                h.key(Key::ArrowDown, M::SHIFT);
                assert_eq!(
                    h.session.browser.selected_source_rels(),
                    ["behaviors", "behaviors/ai_demo"]
                );
                h.key(Key::End, M::CTRL | M::SHIFT);
                assert_eq!(
                    h.session.browser.selected_source_rels(),
                    ["behaviors", "behaviors/ai_demo", "curves", "fonts", "input"]
                );
                // Changing the cached index must not move keyboard focus to a different
                // folder. Insert a directory before the End cursor, then Ctrl+Space.
                h.session.browser.tree_dirs.insert(0, "anims".into());
                h.session.browser.tree_rows = None;
                h.idle();
                h.key(Key::Space, M::CTRL);
                assert!(!h.session.browser.selection_contains_rel("input"));
                assert!(h.session.browser.selection_contains_rel("fonts"));
                h.key(Key::Space, M::CTRL);
                assert_eq!(h.session.browser.selected_source_rels().len(), 5);
                // Keyboard scope belongs to the tree but explicit browser accelerators
                // still reach its existing command queue. Do not execute a file edit.
                for code in [
                    KeyCode::F2,
                    KeyCode::Delete,
                    KeyCode::ArrowLeft,
                    KeyCode::ArrowRight,
                    KeyCode::ArrowUp,
                ] {
                    let alt = !matches!(code, KeyCode::Delete | KeyCode::F2);
                    assert!(h
                        .session
                        .browser
                        .queue_shortcut(&h.ctx, Chord::key(code, false, false, alt)));
                    h.session.browser.shortcuts.clear();
                }
                h.session.pending_guard = Some(crate::editor::PendingGuard {
                    action: crate::editor::GuardAction::New,
                });
                h.key(Key::Home, M::NONE);
                assert_eq!(h.session.browser.selected_source_rels().len(), 5);
                h.session.pending_guard = None;
                let search = label(&h.idle(), "Поиск…").expect("visible search field");
                h.click(search, M::NONE);
                h.paint(vec![egui::Event::Text("qa".into())], M::NONE);
                h.key(Key::Home, M::NONE);
                h.key(Key::Space, M::CTRL);
                assert_eq!(h.session.browser.search, "qa");
                assert!(h.session.browser.selected_source_rels().is_empty());
                assert!(!h
                    .session
                    .browser
                    .queue_shortcut(&h.ctx, Chord::key(KeyCode::Delete, false, false, false)));
            }
        }
    });
}

#[test]
fn unified_tree_asset_browser_drag_into_only_keeps_invalid_destination_read_only() {
    super::tests::sg22i_material_files::with_folder_tree_fixture(|| {
        use egui::{Event, Modifiers, PointerButton};
        for dock in [true, false] {
            for zoom in [1., 2.] {
                let mut h = Harness::new(0, dock, zoom, ViewMode::List);
                h.session.browser.tree_dirs = ["behaviors", "behaviors/ai_demo", "curves"]
                    .map(str::to_owned)
                    .to_vec();
                h.session.browser.expanded.insert("behaviors".into());
                for _ in 0..4 {
                    h.idle();
                }
                let frame = h.idle();
                let start = label(&frame, "behaviors").unwrap();
                let invalid = label(&frame, "ai_demo").unwrap();
                let valid = label(&frame, "curves").unwrap();
                let button = |pos, pressed| Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                };
                h.paint(
                    vec![Event::PointerMoved(start), button(start, true)],
                    Modifiers::NONE,
                );
                // Cross the drag threshold while staying over the source, then hover
                // its descendant and a valid target. No OS clipboard/file mutation.
                for p in [start + vec2(9., 0.), invalid, valid] {
                    begin_asset_drag_frame(&h.ctx, &mut h.session.browser);
                    h.paint(vec![Event::PointerMoved(p)], Modifiers::NONE);
                    h.idle();
                    let preview = asset_drop_preview(&h.ctx).expect("folder drag feedback");
                    assert_eq!(preview.target, AssetDropTarget::Folder);
                    assert!(preview.rect.contains(p));
                    assert_eq!(preview.count, 1);
                    assert_eq!(preview.valid, p == valid);
                }
                egui::DragAndDrop::clear_payload(&h.ctx);
                h.paint(vec![button(valid, false)], Modifiers::NONE);
            }
        }
    });
}

#[test]
fn hello_egui_async_listing_shows_loading_before_new_search_results() {
    super::tests::sg22i_material_files::with_folder_tree_fixture(|| {
        for d in 0..24 {
            let path = PathBuf::from(ROOT).join(format!("batch{d:02}"));
            std::fs::create_dir_all(&path).unwrap();
            for f in 0..50 {
                std::fs::write(path.join(format!("query{f:03}.geb")), []).unwrap();
            }
        }
        let query = "batch19/query040";
        let expected = ["batch19/query040.geb"];
        for dock in [true, false] {
            for zoom in [1.0, 2.0] {
                let mut h = Harness::new(1, dock, zoom, ViewMode::List);
                for _ in 0..4 {
                    h.idle();
                }
                h.session.browser.set_search_str(query.into());
                let start = Instant::now();
                let first = h.idle();
                let submit = start.elapsed();
                assert!(
                    h.session.browser.listing.is_none(),
                    "recursive filesystem walk ran in the submit frame: {submit:?}"
                );
                assert!(label(&first, "Загрузка списка…").is_some());
                let deadline = Instant::now() + std::time::Duration::from_secs(8);
                while h.session.browser.listing.is_none() && Instant::now() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                    h.idle();
                }
                assert_eq!(h.session.browser.order, expected);
                assert!(h.session.browser.viewport_probe.tiles <= 2);
            }
        }
    });
}

/// The fixture redirects the entire editor working directory and restores it on drop.
/// No files, settings or thumbnails in the user's project are modified.
#[test]
fn hello_egui_async_listing_error_retry_and_navigation_coalesce() {
    super::tests::sg22i_material_files::with_folder_tree_fixture(|| {
        for d in ["one", "two"] {
            std::fs::create_dir_all(PathBuf::from(ROOT).join(d)).unwrap();
            std::fs::write(PathBuf::from(ROOT).join(d).join("known.geb"), []).unwrap();
        }
        for dock in [true, false] {
            for zoom in [1.0, 2.0] {
                let mut h = Harness::new(1, dock, zoom, ViewMode::List);
                for _ in 0..4 {
                    h.idle();
                }
                h.session.browser.navigate("one");
                h.idle(); // Request A
                h.session.browser.navigate("two");
                h.idle(); // Supersede A, even if its completion was already published
                std::fs::write(PathBuf::from(ROOT).join("one/reloaded.geb"), []).unwrap();
                h.session.browser.invalidate_asset("one/reloaded.geb");
                h.session.browser.navigate("one");
                h.idle(); // A again with different contents
                let _ = wait_for_browser(&mut h, |b| b.listing.is_some());
                assert_eq!(
                    h.session.browser.order,
                    ["one/known.geb", "one/reloaded.geb"]
                );
                assert_eq!(h.session.browser.cwd, "one");
                let ready = h.session.browser.listing.clone().unwrap();
                for _ in 0..4 {
                    h.idle();
                }
                assert!(Arc::ptr_eq(
                    h.session.browser.listing.as_ref().unwrap(),
                    &ready
                ));

                // Loading failure is a real filesystem error, not an empty folder.
                std::fs::rename(ROOT, "missing-root").unwrap();
                h.session.browser.invalidate();
                let failed = wait_for_browser(&mut h, |b| b.listing_loader.error.is_some());
                let retry = label(&failed, "Повторить").expect("visible Retry on failure");
                assert!(h.session.browser.listing.is_none());
                assert!(h.session.browser.order.is_empty());
                std::fs::rename("missing-root", ROOT).unwrap();
                for _ in 0..3 {
                    h.idle();
                    assert!(
                        h.session.browser.listing_loader.error.is_some(),
                        "no automatic retry loop"
                    );
                }
                h.click(retry, egui::Modifiers::NONE);
                wait_for_browser(&mut h, |b| b.listing.is_some());
                assert_eq!(
                    h.session.browser.order,
                    ["one/known.geb", "one/reloaded.geb"]
                );
                std::fs::remove_file(PathBuf::from(ROOT).join("one/reloaded.geb")).unwrap();
            }
        }
    });
}

fn wait_for_browser(h: &mut Harness, ready: impl Fn(&Browser) -> bool) -> egui::FullOutput {
    let deadline = Instant::now() + std::time::Duration::from_secs(8);
    loop {
        let out = h.idle();
        if ready(&h.session.browser) {
            return out;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for browser state"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

#[test]
fn hello_egui_async_listing_ab_real_frames() {
    super::tests::sg22i_material_files::with_folder_tree_fixture(|| {
        let root = Path::new(ROOT);
        for d in 0..32 {
            let path = root.join(format!("pack{d:02}"));
            std::fs::create_dir_all(&path).unwrap();
            for f in 0..64 {
                std::fs::write(path.join(format!("asset{f:03}.geb")), []).unwrap();
            }
        }
        // Each arm uses a fresh UI cache but the same warm OS file cache, same
        // physical files and target, same view and egui frame. No renderer FPS claim.
        let query = "pack12/asset014";
        println!(
            "ASYNC_LISTING_AB;pair;arm;submit_frame_us;ready_elapsed_us;steady_frame_us;matches"
        );
        for pair in 0..8 {
            for asynchronous in if pair % 2 == 0 {
                [false, true]
            } else {
                [true, false]
            } {
                let mut h = Harness::new(1, true, 1.0, ViewMode::List);
                for _ in 0..4 {
                    h.idle();
                }
                h.session.browser.set_search_str(query.into());
                let started = Instant::now();
                if !asynchronous {
                    // Exact former cold search path: recursive search, directory tree,
                    // snapshot publication, then painting through the same virtualized UI.
                    let entries = search_all(root, query);
                    walk_dirs(root, "", &mut h.session.browser.tree_dirs);
                    h.session.browser.listing = Some(entries.into());
                    h.session.browser.tile_slots = None;
                    h.session.browser.tree_rows = None;
                }
                h.idle();
                let submit = started.elapsed().as_micros();
                if asynchronous {
                    wait_for_browser(&mut h, |b| b.listing.is_some());
                }
                let visible = started.elapsed().as_micros();
                let start = Instant::now();
                for _ in 0..16 {
                    h.idle();
                }
                let idle = start.elapsed().as_micros() / 16;
                assert_eq!(h.session.browser.order, ["pack12/asset014.geb"]);
                println!(
                    "ASYNC_LISTING_AB;{pair};{};{submit};{visible};{idle};1",
                    if asynchronous { "async" } else { "sync" }
                );
            }
        }
    });
}

#[test]
fn hello_egui_async_listing_hydrates_mesh_names_and_respects_hot_reload() {
    super::tests::sg22i_material_files::with_folder_tree_fixture(|| {
        let path = PathBuf::from(ROOT).join("scenes/model.gltf");
        let meta = path.with_extension("gltf.meta");
        let uid = b"uid: 12345\n";
        std::fs::write(&meta, uid).unwrap();
        let data = r#"{"asset":{"version":"2.0"},"buffers":[{"byteLength":36,"uri":"positions.bin"}],"bufferViews":[{"buffer":0,"byteLength":36}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,1]}],"meshes":[{"name":"old","primitives":[{"attributes":{"POSITION":0}}]}]}"#;
        std::fs::write(&path, data).unwrap();
        assert_eq!(std::fs::read(&meta).unwrap(), uid);
        let mut h = Harness::new(1, true, 1.0, ViewMode::List);
        // World::new -> scan_asset_bases deliberately backfills fingerprint,
        // kind and timestamps *before* a browser task is ever submitted.
        let initialized_meta = std::fs::read(&meta).unwrap();
        assert_ne!(initialized_meta, uid);
        assert_eq!(crate::asset_ids::read_meta(&path).unwrap().uid, 12345);
        let scene = crate::scene::SceneData::empty();
        for path in ["assets/scenes/first.ges", "assets/scenes/second.ges"] {
            scene.save_ges(path, None).unwrap();
        }
        h.session
            .load_scene_from(&mut h.world, "assets/scenes/first.ges");
        assert_eq!(h.session.scene_path, "assets/scenes/first.ges");
        assert_eq!(std::fs::read(&meta).unwrap(), initialized_meta);
        h.session.browser.set_search_str("model.gltf".into());
        wait_for_browser(&mut h, |b| b.listing.is_some());
        assert_eq!(h.session.browser.order, ["file:scenes/model.gltf#old"]);
        // Cold request has its own generation. Even if its parser finishes after
        // the watcher event, no stale submesh key or thumbnail job survives.
        h.session.browser.invalidate_asset("scenes/model.gltf");
        h.idle();
        // This is the editor's actual scene-open path; no worker owns World or
        // per-scene IDs, so swapping the scene while discovery is pending is safe.
        h.session
            .load_scene_from(&mut h.world, "assets/scenes/second.ges");
        assert_eq!(h.session.scene_path, "assets/scenes/second.ges");
        std::fs::write(&path, data.replace("old", "new")).unwrap();
        h.session.browser.invalidate_asset("scenes/model.gltf");
        wait_for_browser(&mut h, |b| b.listing.is_some());
        assert_eq!(h.session.browser.order, ["file:scenes/model.gltf#new"]);
        assert_eq!(std::fs::read(&meta).unwrap(), initialized_meta);
        assert_eq!(crate::asset_ids::read_meta(&path).unwrap().uid, 12345);
        assert!(h.session.browser.thumb_executor.is_none());
    });
}
