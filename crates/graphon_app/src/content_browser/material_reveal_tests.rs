use super::*;
use egui::epaint::Shape;

#[test]
fn material_reveal_scopes_paths_to_project_without_losing_real_assets_folder() {
    let tmp = TempDir::new("material_reveal_paths");
    let root = tmp.0.join("assets");
    for rel in [
        "shaders/test.gsg",
        "assets/shaders/test.gsg",
        "mats/nested/x.gmat",
    ] {
        let file = root.join(rel);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, []).unwrap();
    }
    let mut browser = Browser::default();
    let absolute = root.join("mats/nested/x.gmat");
    let canonical = absolute.canonicalize().unwrap();
    for (input, expected) in [
        ("assets/shaders/test.gsg", "assets/shaders/test.gsg"),
        ("assets/mats/nested/x.gmat", "mats/nested/x.gmat"),
        (absolute.to_str().unwrap(), "mats/nested/x.gmat"),
        (canonical.to_str().unwrap(), "mats/nested/x.gmat"),
        ("./assets/mats/nested/x.gmat", "mats/nested/x.gmat"),
    ] {
        assert!(browser.reveal_in(&root, input), "{input}");
        assert_eq!(browser.selected.as_deref(), Some(expected));
    }
    let external = tmp.0.join("outside.gmat");
    std::fs::write(&external, []).unwrap();
    for invalid in [
        external.to_str().unwrap(),
        "../outside.gmat",
        "assets/../outside.gmat",
    ] {
        assert!(!browser.reveal_in(&root, invalid));
        assert_eq!(browser.selected.as_deref(), Some("mats/nested/x.gmat"));
    }
}

#[test]
fn material_reveal_buttons_select_material_or_current_shader_uid_without_editing() {
    let tmp = TempDir::new("material_reveal_controls");
    let material = "props/lab/chamber.gmat";
    for shader in ["code/glass/clear.gsg", "code/glass/clear.wgsl"] {
        let old_path = format!("retired/{}", shader.rsplit('/').next().unwrap());
        for path in [material, shader, &old_path] {
            let file = tmp.0.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, b"unchanged").unwrap();
        }
        for docked in [true, false] {
            for scale in [1.0, 2.0] {
                let ctx = egui::Context::default();
                ctx.all_styles_mut(|s| s.animation_time = 0.0);
                let mut world = World::new();
                world.assets.insert_test(40, shader);
                world.assets.insert_test(90, &old_path);
                let registry = world.assets.clone();
                let mut mat = crate::graphon_material::GraphonMaterial::new("Glass");
                mat.shader = Some(crate::scene::GesRef {
                    uid: 40,
                    path: old_path.clone(),
                });
                let original = mat.clone();
                let mut session = crate::editor::test_session();
                let mut browser = Browser::default();
                let mut frame = |events, blocked: bool| {
                    let mut raw = egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 900.0))),
                        events,
                        ..Default::default()
                    };
                    raw.viewports
                        .entry(egui::ViewportId::ROOT)
                        .or_default()
                        .native_pixels_per_point = Some(scale);
                    let mut out = ctx.run_ui(raw, |ui| {
                        let mut body = |ui: &mut egui::Ui| {
                            let mut open_parent = false;
                            crate::shader_graph_panel::material_body_ui(
                                ui,
                                &mut world,
                                &mut session,
                                material,
                                &mut mat,
                                &mut open_parent,
                            );
                            assert!(!open_parent);
                        };
                        if docked {
                            egui::Panel::right("material")
                                .exact_size(470.0)
                                .show(ui, body);
                        } else {
                            egui::Window::new("Материал")
                                .default_size(vec2(470.0, 600.0))
                                .show(ui.ctx(), &mut body);
                        }
                        if blocked {
                            egui::Modal::new(Id::new("save_guard"))
                                .show(ui.ctx(), |ui| ui.label("Сохранить?"));
                        }
                    });
                    out.textures_delta.clear();
                    out
                };
                for (target, icon) in [(material, false), (shader, true)] {
                    browser.search = "old filter".into();
                    let kind = classify(target).unwrap();
                    *browser.filters.flag_mut(kind).unwrap() = false;
                    for _ in 0..3 {
                        let _ = frame(vec![], false);
                    }
                    let out = frame(vec![], false);
                    let pos = out
                        .shapes
                        .iter()
                        .find_map(|s| {
                            let rect = match &s.shape {
                                Shape::Text(t)
                                    if !icon && t.galley.job.text == "Показать в браузере" =>
                                {
                                    Rect::from_min_size(t.pos, t.galley.size())
                                }
                                Shape::Rect(r) if icon && r.rect.size() == vec2(14.0, 10.0) => {
                                    r.rect
                                }
                                _ => return None,
                            };
                            s.clip_rect.contains_rect(rect).then_some(rect.center())
                        })
                        .unwrap_or_else(|| {
                            panic!("missing visible button {target}, dock={docked} scale={scale}")
                        });
                    for blocked in [true, false] {
                        for _ in 0..2 {
                            let _ = frame(vec![], blocked);
                        }
                        for pressed in [true, false] {
                            let _ = frame(
                                vec![
                                    egui::Event::PointerMoved(pos),
                                    egui::Event::PointerButton {
                                        pos,
                                        pressed,
                                        button: egui::PointerButton::Primary,
                                        modifiers: egui::Modifiers::NONE,
                                    },
                                ],
                                blocked,
                            );
                        }
                        if blocked {
                            assert!(reveal::take_request(&ctx).is_none());
                        }
                    }
                    let request = reveal::take_request(&ctx).expect("button must navigate");
                    assert_eq!(request.uid, if icon { 40 } else { 0 });
                    assert!(browser.reveal_reference_in(&tmp.0, &registry, &request));
                    assert_eq!(
                        browser.selected.as_deref(),
                        Some(target),
                        "dock={docked} scale={scale}"
                    );
                    assert_eq!(browser.cwd, parent_of(target));
                    assert!(
                        browser.open && browser.scroll_to_selection && browser.search.is_empty()
                    );
                    assert!(*browser.filters.flag_mut(kind).unwrap());
                }
                assert_eq!(original, mat);
            }
        }
    }
}

#[test]
fn material_reveal_rejects_recycled_filename_for_unregistered_uid() {
    let tmp = TempDir::new("material_reveal_recycled");
    let rel = "brick.gmat";
    let file = tmp.0.join(rel);
    std::fs::write(&file, b"preserve").unwrap();
    let mut registry = crate::asset_ids::AssetRegistry::empty();
    let mut browser = Browser::default();
    let stale = crate::scene::GesRef {
        uid: 19,
        path: rel.into(),
    };
    assert!(
        browser.reveal_reference_in(&tmp.0, &registry, &stale),
        "legacy path without metadata"
    );
    assert!(!crate::asset_ids::meta_path_of(&file).exists());
    // On-disk owner not yet indexed: matching the old filename is not enough.
    let owner = crate::asset_ids::ensure_uid(&file, crate::asset_ids::MetaKind::Material).unwrap();
    assert_ne!(owner, stale.uid);
    browser.search = "keep this".into();
    assert!(!browser.reveal_reference_in(&tmp.0, &registry, &stale));
    registry.insert_test(owner, rel);
    assert!(!browser.reveal_reference_in(&tmp.0, &registry, &stale));
    assert_eq!(browser.search, "keep this");
    // A real registry path is root-relative, never a legacy project-relative key.
    registry.insert_test(71, "assets/brick.gmat");
    let gone = crate::scene::GesRef {
        uid: 71,
        path: rel.into(),
    };
    assert!(!browser.reveal_reference_in(&tmp.0, &registry, &gone));
    assert_eq!(std::fs::read(file).unwrap(), b"preserve");
}
