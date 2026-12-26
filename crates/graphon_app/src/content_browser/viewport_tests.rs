use super::*;
use std::time::Instant;

#[derive(Default)]
pub(super) struct Probe {
    pub(super) full_layout: bool,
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
    frame.shapes.iter().find_map(|s| {
        let egui::epaint::Shape::Text(t) = &s.shape else {
            return None;
        };
        let rect = Rect::from_min_size(t.pos, t.galley.size());
        (t.galley.job.text == text && s.clip_rect.contains_rect(rect)).then(|| rect.center())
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
    h.session.browser.mesh_names.insert(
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
            println!("asset_browser n={n} layout={} frames={} tiles={} p50_ms={:.4} p95_ms={:.4} p99_ms={:.4}",
                  ["full","viewport"][arm],samples.len(),h.session.browser.viewport_probe.tiles,q(50),q(95),q(99));
        }
    }
}
