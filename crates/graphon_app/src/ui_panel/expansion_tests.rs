use super::*;

fn panel_with_element(tpl: KindTemplate) -> PanelState {
    let mut panel = PanelState::default();
    panel.ensure_blank();
    add_element(&mut panel, Some("canvas"), tpl, None);
    panel
}

fn add_test_track(panel: &mut PanelState, element: &str) {
    add_anim(panel);
    let rt = panel.runtime.as_mut().unwrap();
    rt.doc_mut().animations[0]
        .tracks
        .push(graphon_ui::AnimTrack {
            path: format!("{element}.transform.offsets.0"),
            keys: vec![graphon_ui::AnimKey {
                t: 0.0,
                value: graphon_ui::AnimValue::F32(0.0),
                ease: Default::default(),
            }],
        });
}

#[test]
fn preview_mutations_preserve_author_and_dirty_baseline() {
    let mut panel = panel_with_element(KindTemplate::CheckBox);
    panel.refresh_dirty();
    assert!(panel.dirty);
    let author = panel.doc_text();
    panel.set_preview(true);
    let preview = panel.preview_runtime.as_mut().unwrap();
    let idx = preview.doc().find("checkbox").unwrap();
    let graphon_ui::Component::CheckBox(checkbox) =
        &mut preview.doc_mut().elements[idx].components[0]
    else {
        panic!("шаблон потерял CheckBox");
    };
    checkbox.checked = true;
    assert_ne!(
        panel
            .preview_runtime
            .as_ref()
            .map(|rt| serde_yaml_ng::to_string(rt.doc()).unwrap()),
        Some(author.clone())
    );
    panel.set_preview(false);
    assert_eq!(panel.doc_text(), author);
    assert!(panel.dirty);
    assert!(panel.preview_runtime.is_none());
}

#[test]
fn preview_hides_authoring_controls() {
    let mut session = crate::editor::test_session();
    let mut world = World::new();
    session.ui_editor_open = true;
    session.ui_editor_docked = false;
    session.ui_editing = Some(String::new());
    session.ui_panel.ensure_blank();
    add_element(
        &mut session.ui_panel,
        Some("canvas"),
        KindTemplate::Button,
        None,
    );
    session.ui_panel.set_preview(true);
    let before = session.ui_panel.doc_text();
    let ctx = egui::Context::default();
    let mut texts = run_panel_texts(&mut session, &mut world, false, &ctx);
    texts = run_panel_texts(&mut session, &mut world, false, &ctx);
    assert!(!texts.iter().any(|text| text.contains("Трансформа")));
    assert!(!texts.iter().any(|text| text.contains("＋ Компонент")));
    assert_eq!(session.ui_panel.doc_text(), before);
}

#[test]
fn multi_edit_patches_only_changed_fields() {
    let original = graphon_ui::Component::Button(graphon_ui::Button {
        text: "OK".into(),
        size: 16.0,
        hover: [1.0, 0.0, 0.0, 1.0],
        ..Default::default()
    });
    let mut target = graphon_ui::Component::Button(graphon_ui::Button {
        text: "Cancel".into(),
        size: 24.0,
        hover: [0.0, 1.0, 0.0, 1.0],
        ..Default::default()
    });
    let mut edited = original.clone();
    let graphon_ui::Component::Button(button) = &mut edited else {
        unreachable!()
    };
    button.hover = [0.0, 0.0, 1.0, 1.0];
    apply_component_changes(&mut target, &original, &edited).unwrap();
    let graphon_ui::Component::Button(button) = target else {
        unreachable!()
    };
    assert_eq!(button.text, "Cancel");
    assert_eq!(button.size, 24.0);
    assert_eq!(button.hover, [0.0, 0.0, 1.0, 1.0]);

    let original = graphon_ui::Transform2D::default();
    let mut edited = original;
    edited.anchor_min[0] = 0.5;
    let mut target = graphon_ui::Transform2D {
        offsets: [1.0, 2.0, 30.0, 40.0],
        ..Default::default()
    };
    apply_transform_changes(&mut target, &original, &edited);
    assert_eq!(target.anchor_min[0], 0.5);
    assert_eq!(target.offsets, [1.0, 2.0, 30.0, 40.0]);

    let original = graphon_ui::Transform2D::default();
    let mut edited = original;
    edited.offsets[0] = 5.0;
    let mut target = graphon_ui::Transform2D {
        offsets: [10.0, 20.0, 200.0, 200.0],
        ..Default::default()
    };
    apply_transform_changes(&mut target, &original, &edited);
    assert_eq!(target.offsets, [5.0, 20.0, 200.0, 200.0]);

    let original = graphon_ui::Component::Tabs(graphon_ui::Tabs {
        labels: vec!["A".into(), "B".into()],
        active: 0,
        ..Default::default()
    });
    let mut target = graphon_ui::Component::Tabs(graphon_ui::Tabs {
        labels: vec!["1".into(), "2".into()],
        active: 1,
        ..Default::default()
    });
    let mut edited = original.clone();
    let graphon_ui::Component::Tabs(tabs) = &mut edited else {
        unreachable!()
    };
    tabs.labels = vec!["Only".into()];
    apply_component_changes(&mut target, &original, &edited).unwrap();
    let graphon_ui::Component::Tabs(tabs) = target else {
        unreachable!()
    };
    assert_eq!(tabs.labels, vec!["Only"]);
    assert_eq!(tabs.active, 0);
}

#[test]
fn selected_roots_exclude_any_selected_ancestor() {
    let mut panel = panel_with_element(KindTemplate::Panel);
    add_element(&mut panel, Some("panel"), KindTemplate::Container, None);
    add_element(&mut panel, Some("box"), KindTemplate::Text, None);
    panel.selected = vec!["panel".into(), "text".into()];
    assert_eq!(selected_roots(&panel), vec!["panel".to_string()]);
    assert!(!copy_selected(&mut panel, false));
    assert_eq!(panel.clipboard.len(), 1);
}

#[test]
fn save_as_remaps_undo_history_to_new_identity() {
    let mut session = crate::editor::test_session();
    session.push_ui_document("ui/a.gui".into(), "before".into(), "after".into(), 0);
    session.remap_ui_document_rel("ui/a.gui", "ui/b.gui");
    for command in &session.undo {
        let crate::editor::undo::Command::UiDocument { rel, .. } = command else {
            panic!("не UI-команда");
        };
        assert_eq!(rel, "ui/b.gui");
    }
}

#[test]
fn animation_stop_keeps_keys_authored_after_seek() {
    let mut panel = panel_with_element(KindTemplate::Panel);
    add_test_track(&mut panel, "panel");
    panel.refresh_dirty();
    tl_seek(&mut panel, "anim", 0.5);
    assert!(panel.preview_runtime.is_some());
    let rt = panel.runtime.as_mut().unwrap();
    rt.doc_mut().animations[0].tracks[0]
        .keys
        .push(graphon_ui::AnimKey {
            t: 0.75,
            value: graphon_ui::AnimValue::F32(12.0),
            ease: Default::default(),
        });
    assert!(panel.anim_restore());
    assert_eq!(
        panel.runtime.as_ref().unwrap().doc().animations[0].tracks[0]
            .keys
            .len(),
        2
    );
    assert!(panel.dirty);
    assert!(panel.preview_runtime.is_none());
}

#[test]
fn undo_text_is_compared_with_saved_baseline() {
    let mut panel = panel_with_element(KindTemplate::Panel);
    panel.refresh_dirty();
    let modified = panel.doc_text();
    panel.set_doc(blank_doc(), "");
    panel.reload_from_text(&modified);
    assert!(panel.dirty);
    let saved = panel.saved_text.clone();
    panel.reload_from_text(&saved);
    assert!(!panel.dirty);
}

#[test]
fn dirty_external_conflict_never_overwrites_local_document() {
    let path = std::env::temp_dir().join(format!(
        "graphon_ui_external_{}_{}.gui",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let disk = serde_yaml_ng::to_string(&blank_doc()).unwrap();
    std::fs::write(&path, &disk).unwrap();
    let rel = path.to_string_lossy().replace('\\', "/");
    let mut panel = PanelState::default();
    panel.ensure_loaded(&rel);
    let rt = panel.runtime.as_mut().unwrap();
    rt.doc_mut().add_element(None, "local");
    panel.refresh_dirty();
    let local = panel.doc_text();
    std::thread::sleep(std::time::Duration::from_millis(40));
    let mut external = blank_doc();
    external.elements[0].name = "external".into();
    std::fs::write(&path, serde_yaml_ng::to_string(&external).unwrap()).unwrap();
    panel.check_external();
    assert!(panel.external_conflict);
    assert_eq!(panel.doc_text(), local);
    panel.keep_local_changes();
    assert!(!panel.external_conflict);
    assert_eq!(panel.doc_text(), local);
    panel.reload_external();
    assert!(!panel.dirty);
    assert!(panel
        .runtime
        .as_ref()
        .unwrap()
        .doc()
        .find("external")
        .is_some());
    let _ = std::fs::remove_file(path);
}

#[test]
fn clipboard_roundtrip_remaps_animation_target() {
    let mut panel = panel_with_element(KindTemplate::Panel);
    add_test_track(&mut panel, "panel");
    assert!(!copy_selected(&mut panel, false));
    assert!(paste_selected(&mut panel));
    let fresh = panel.selected[0].clone();
    assert_ne!(fresh, "panel");
    assert!(panel.runtime.as_ref().unwrap().doc().animations[0]
        .tracks
        .iter()
        .any(|track| track.path == format!("{fresh}.transform.offsets.0")));
}

#[test]
fn native_collection_inspector_fields_visible_at_small_and_large_widths() {
    for width in [340.0, 1600.0] {
        let ctx = egui::Context::default();
        let mut collection = graphon_ui::CollectionView::default();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(width, 900.0),
        ));
        let mut output = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.set_max_width(320.0);
                collection_view_fields(
                    ui,
                    &mut collection,
                    &mut collection_authoring::CollectionAuthoringState::default(),
                );
            });
        });
        let labels: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) => Some(text.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        for required in [
            "Данные",
            "Шаблон элемента",
            "Поле стабильного ключа",
            "Подпись пустого списка",
            "Запас невидимых строк",
            "Выбор",
            "Снизу",
        ] {
            assert!(
                labels.iter().any(|label| label.contains(required)),
                "UI editor: '{required}' hidden at width {width}: {labels:?}"
            );
        }
        output.textures_delta.clear();
    }
}

#[test]
fn palette_and_track_candidates_cover_runtime_properties() {
    let mut panel = PanelState::default();
    panel.ensure_blank();
    for tpl in KindTemplate::ALL {
        add_element(&mut panel, Some("canvas"), tpl, None);
    }
    assert_eq!(
        panel.runtime.as_ref().unwrap().doc().elements.len(),
        KindTemplate::ALL.len() + 1
    );

    for (tpl, paths) in [
        (
            KindTemplate::Text,
            vec!["text.size", "transform.anchor_min.0"],
        ),
        (
            KindTemplate::Button,
            vec!["button.hover", "button.corner_radius"],
        ),
        (KindTemplate::Image, vec!["image.color"]),
        (KindTemplate::List, vec!["dropdown.selected"]),
    ] {
        add_element(&mut panel, Some("canvas"), tpl, None);
        let name = panel.selected[0].clone();
        let candidates = track_candidates(panel.runtime.as_ref().unwrap(), &name);
        for path in paths {
            let path = format!("{name}.{path}");
            assert!(
                candidates.iter().any(|(_, candidate)| candidate == &path),
                "нет {path} для {name}"
            );
        }
    }
}

#[test]
fn undo_groups_merge_only_continuous_edit() {
    let mut session = crate::editor::test_session();
    session.push_ui_document("ui/a.gui".into(), "0".into(), "1".into(), 0);
    session.push_ui_document("ui/a.gui".into(), "1".into(), "2".into(), 0);
    assert_eq!(session.undo.len(), 2);
    session.push_ui_document("ui/a.gui".into(), "2".into(), "3".into(), 7);
    session.push_ui_document("ui/a.gui".into(), "3".into(), "4".into(), 7);
    assert_eq!(session.undo.len(), 3);
    session.push_ui_document("ui/a.gui".into(), "4".into(), "5".into(), 8);
    assert_eq!(session.undo.len(), 4);
}

#[test]
fn missing_assets_are_visible_in_issue_list() {
    let mut doc = blank_doc();
    doc.elements[0]
        .components
        .push(graphon_ui::Component::Image(graphon_ui::Image {
            texture: "ui/__definitely_missing__.png".into(),
            ..Default::default()
        }));
    let issues = validation::validate_assets(&doc);
    assert!(issues
        .iter()
        .any(|issue| issue.message.contains("__definitely_missing__")));
}

fn run_panel_texts(
    session: &mut EditorSession,
    world: &mut World,
    docked: bool,
    ctx: &egui::Context,
) -> Vec<String> {
    let mut raw = egui::RawInput::default();
    raw.screen_rect = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(1100.0, 720.0),
    ));
    let mut full = ctx.run_ui(raw, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            if docked {
                docked_ui(ui, world, session);
            } else {
                show(ui, world, session);
            }
        });
    });
    full.textures_delta.clear();
    full.shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn texture_edit_refreshes_designer_atlas() {
    let mut panel = panel_with_element(KindTemplate::Image);
    let rt = panel.runtime.as_mut().unwrap();
    let idx = rt.doc().find("image").unwrap();
    let graphon_ui::Component::Image(image) = &mut rt.doc_mut().elements[idx].components[0] else {
        panic!("шаблон потерял Image");
    };
    image.texture = "textures/grid.png".into();
    panel.resources_dirty = true;
    panel.flush_resource_changes();
    assert!(panel
        .runtime
        .as_ref()
        .unwrap()
        .atlas()
        .uv(&graphon_ui::AtlasKey::Image("textures/grid.png".into()))
        .is_some());
}

#[test]
fn close_guard_covers_stash_and_has_all_choices() {
    let mut session = crate::editor::test_session();
    session
        .ui_stash
        .insert("ui/dirty.gui".into(), PanelState::default());
    session.ui_stash.get_mut("ui/dirty.gui").unwrap().dirty = true;
    assert!(session.any_ui_dirty());
    session.ui_close_pending = Some(crate::editor::UiCloseAction::Quit);
    let ctx = egui::Context::default();
    let mut world = World::new();
    let mut full = ctx.run_ui(egui::RawInput::default(), |ctx| {
        crate::editor::windows::ui_guard_ui(ctx, &mut world, &mut session);
    });
    full.textures_delta.clear();
    // Первый кадр нового egui::Window — sizing-пасс.
    full = ctx.run_ui(egui::RawInput::default(), |ctx| {
        crate::editor::windows::ui_guard_ui(ctx, &mut world, &mut session);
    });
    full.textures_delta.clear();
    let texts: Vec<String> = full
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) => Some(text.galley.job.text.clone()),
            _ => None,
        })
        .collect();
    for needle in [
        "Несохранённые интерфейсы",
        "Сохранить",
        "Не сохранять",
        "Отмена",
    ] {
        assert!(
            texts.iter().any(|text| text.contains(needle)),
            "{needle}: {texts:?}"
        );
    }
    session.discard_all_ui();
    assert!(!session.any_ui_dirty());
    assert!(session.ui_stash.is_empty());
}

#[test]
fn discarded_active_tab_cannot_return_through_stash() {
    let mut session = crate::editor::test_session();
    session.ui_editing = Some("ui/dirty.gui".into());
    session.ui_tabs = vec!["ui/dirty.gui".into(), "ui/other.gui".into()];
    session.ui_panel.loaded = Some("ui/dirty.gui".into());
    session.ui_panel.dirty = true;
    session.close_ui_tab_now("ui/dirty.gui");
    assert!(session.ui_panel.runtime.is_none());
    assert!(!session.ui_stash.contains_key("ui/dirty.gui"));
    assert_eq!(session.ui_editing.as_deref(), Some("ui/other.gui"));
}

#[test]
fn edit_mode_canvas_click_does_not_mutate_widget() {
    let mut session = crate::editor::test_session();
    let mut world = World::new();
    session.ui_editor_open = true;
    session.ui_editor_docked = false;
    session.ui_editing = Some(String::new());
    session.ui_panel.ensure_blank();
    add_element(
        &mut session.ui_panel,
        Some("canvas"),
        KindTemplate::CheckBox,
        None,
    );
    session.ui_panel.refresh_dirty();
    let before = session.ui_panel.doc_text();
    let ctx = egui::Context::default();
    fn run(
        events: Vec<egui::Event>,
        ctx: &egui::Context,
        session: &mut EditorSession,
        world: &mut World,
    ) {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1100.0, 720.0),
        ));
        raw.events = events;
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| show(ui, world, session));
        });
        full.textures_delta.clear();
    }
    run(Vec::new(), &ctx, &mut session, &mut world);
    run(Vec::new(), &ctx, &mut session, &mut world);
    let point = {
        let panel = &mut session.ui_panel;
        let rt = panel.runtime.as_mut().unwrap();
        let idx = rt.doc().find("checkbox").unwrap();
        let rect = rt.layout_rect(idx).unwrap();
        egui::pos2(
            panel.origin.x + (rect.x + rect.w * 0.5) * panel.zoom,
            panel.origin.y + (rect.y + rect.h * 0.5) * panel.zoom,
        )
    };
    run(
        vec![egui::Event::PointerMoved(point)],
        &ctx,
        &mut session,
        &mut world,
    );
    run(
        vec![egui::Event::PointerButton {
            pos: point,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        }],
        &ctx,
        &mut session,
        &mut world,
    );
    run(
        vec![egui::Event::PointerButton {
            pos: point,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        }],
        &ctx,
        &mut session,
        &mut world,
    );
    // Вне канваса Delete не принадлежит UI-дизайнеру (и не должен
    // дублироваться глобальным scene-action внутри него).
    run(
        vec![egui::Event::PointerMoved(egui::Pos2::ZERO)],
        &ctx,
        &mut session,
        &mut world,
    );
    run(
        vec![egui::Event::Key {
            key: egui::Key::Delete,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }],
        &ctx,
        &mut session,
        &mut world,
    );
    assert_eq!(session.ui_panel.doc_text(), before);
}

#[test]
fn expanded_sections_visible_at_default_size_both_variants() {
    for docked in [true, false] {
        let mut session = crate::editor::test_session();
        let mut world = World::new();
        session.ui_editor_open = true;
        session.ui_editor_docked = docked;
        session.ui_editing = Some(String::new());
        session.ui_panel.ensure_blank();
        session.ui_panel.selected = vec!["canvas".into()];
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|style| style.animation_time = 0.0);
        let mut texts = run_panel_texts(&mut session, &mut world, docked, &ctx);
        if !docked {
            texts = run_panel_texts(&mut session, &mut world, docked, &ctx);
        }
        // The default-size viewport guarantees the hierarchy and inspector
        // header. Long lower sections are accessible via the side ScrollArea,
        // not necessarily painted in the first 720 px.
        for needle in ["Поиск", "Трансформа"] {
            assert!(
                texts.iter().any(|text| text.contains(needle)),
                "{needle} не виден, docked={docked}: {texts:?}"
            );
        }
        // The validation section sits below the Inspector in a scrollable
        // side column. Its contents must still render correctly when reached,
        // even though they are not in the first 720 screen pixels.
        let validation_ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(440.0, 720.0),
        ));
        let mut output = validation_ctx.run_ui(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                issues_ui(ui, &mut session.ui_panel);
            });
        });
        output.textures_delta.clear();
        let validation_texts: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        for needle in ["Проблемы", "Проверить сейчас"] {
            assert!(
                validation_texts.iter().any(|text| text.contains(needle)),
                "{needle} отсутствует в секции валидации: {validation_texts:?}"
            );
        }

        add_anim(&mut session.ui_panel);
        session.ui_panel.timeline = true;
        let mut texts = run_panel_texts(&mut session, &mut world, docked, &ctx);
        if !docked {
            texts = run_panel_texts(&mut session, &mut world, docked, &ctx);
        }
        for needle in ["Таймлайн", "＋ трек", "＋ событие", "события"] {
            assert!(
                texts.iter().any(|text| text.contains(needle)),
                "{needle} не виден на таймлайне, docked={docked}: {texts:?}"
            );
        }
    }
}
