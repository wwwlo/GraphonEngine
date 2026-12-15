//! Панель «Параметры»: настройки импорта текстур (TEX_PRESETS и др.), превью параметров (этап R7: механический вынос без изменения логики).
use super::*;

/// Панель параметров выделенного ассета (этап 15e, Unigine-стиль):
/// отпечаток из ассет-базы, реимпорт, каналы текстуры, «используется в».
pub(crate) fn params_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
) {
    ui.heading("Параметры");
    ui.separator();
    let Some(key) = session.browser.selected.clone() else {
        ui.label("Выберите ассет в сетке");
        return;
    };
    let Some(rel) = rel_from_key(&key) else {
        ui.label("Виртуальный объект — параметров нет");
        return;
    };
    let Some(kind) = kind_of_rel(&rel) else {
        ui.label(format!("{rel}: тип не распознан"));
        return;
    };

    // Заголовок + звезда избранного.
    ui.horizontal(|ui| {
        let fav = session.browser.settings.is_asset_favorite(&rel);
        let star_rect = Rect::from_min_size(ui.cursor().min, vec2(14.0, 14.0));
        paint_star(ui.painter(), star_rect, fav);
        ui.add_space(18.0);
        ui.strong(last_seg(&rel));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .button(if fav {
                    "Убрать"
                } else {
                    "★ В избранное"
                })
                .clicked()
            {
                session.browser.settings.toggle_asset(&rel);
                session.browser.settings.save();
                session.browser.listing = None;
            }
        });
    });

    ui.add_space(4.0);
    ui.strong("Теги ассета");
    let tags = session
        .browser
        .settings
        .asset_tags
        .get(&rel)
        .cloned()
        .unwrap_or_default();
    ui.horizontal_wrapped(|ui| {
        for tag in tags {
            if ui
                .small_button(format!("× {tag}"))
                .on_hover_text("Удалить тег")
                .clicked()
            {
                if session.browser.settings.remove_asset_tag(&rel, &tag) {
                    let updated = session
                        .browser
                        .settings
                        .asset_tags
                        .get(&rel)
                        .cloned()
                        .unwrap_or_default();
                    world.asset_db.set_tags(Path::new(ROOT), &rel, &updated);
                    session.browser.settings.save();
                    session.browser.refresh_cached_tags(&rel);
                }
            }
        }
    });
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut session.browser.tag_input)
                .hint_text("Новый тег")
                .desired_width(120.0),
        );
        if ui.small_button("Добавить").clicked() {
            let tag = session.browser.tag_input.trim().to_owned();
            let targets = session
                .browser
                .selected
                .iter()
                .chain(session.browser.selected_extra.iter())
                .filter_map(|key| rel_from_key(key))
                .collect::<std::collections::HashSet<_>>();
            let mut changed = false;
            for target in targets {
                if session.browser.settings.add_asset_tag(&target, &tag) {
                    let updated = session
                        .browser
                        .settings
                        .asset_tags
                        .get(&target)
                        .cloned()
                        .unwrap_or_default();
                    world.asset_db.set_tags(Path::new(ROOT), &target, &updated);
                    session.browser.refresh_cached_tags(&target);
                    changed = true;
                }
            }
            if changed {
                session.browser.settings.save();
                session.browser.tag_input.clear();
            }
        }
    });

    // Отпечаток из ассет-базы (этап 15a).
    let entry = world.asset_db.entry_of_rel(&rel).cloned();
    egui::Grid::new("params_grid")
        .num_columns(2)
        .spacing([10.0, 3.0])
        .show(ui, |ui| {
            ui.label("Путь");
            ui.label(format!("{ROOT}/{rel}"));
            ui.end_row();
            ui.label("Тип");
            ui.label(kind_name(kind));
            ui.end_row();
            if let Some(e) = &entry {
                ui.label("uid");
                ui.monospace(format!("{:016x}", e.uid));
                ui.end_row();
                ui.label("Хэш");
                ui.monospace(format!("{:016x}", e.hash));
                ui.end_row();
                ui.label("Размер");
                ui.label(size_string(e.size));
                ui.end_row();
                ui.label("Изменён");
                ui.label(age_string(e.mtime));
                ui.end_row();
            } else {
                ui.label("База");
                ui.small("нет записи (файл вне скана?)");
                ui.end_row();
            }
            ui.label("Импорт");
            ui.label(match entry.as_ref().and_then(|e| e.settings.as_ref()) {
                Some(_) => "настроен",
                None => "по умолчанию",
            });
            ui.end_row();
        });

    if session.browser.cwd == ON_LEVEL_REL && kind == AssetKind::Mesh {
        if let Some(count) = session.browser.scene_counts.get(&rel).copied() {
            ui.label(format!("На сцене: {count} экземпляров"));
            if ui.button("Выделить экземпляры в сцене").clicked() {
                let targets: Vec<(usize, u64)> = world
                    .instances
                    .iter()
                    .enumerate()
                    .filter(|(_, object)| {
                        world
                            .meshes
                            .name_of(object.instance.mesh)
                            .strip_prefix("file:")
                            .and_then(|path| path.split('#').next())
                            == Some(rel.as_str())
                    })
                    .map(|(index, object)| (index, object.id))
                    .collect();
                if let Some(&(first, _)) = targets.first() {
                    session.select_entity_slot(world, crate::world::EntitySlot::Object(first));
                    session.extra_selected = targets.iter().skip(1).map(|(_, id)| *id).collect();
                    session.sync_selection(world);
                }
            }
        }
    }

    if kind == AssetKind::Mesh {
        if let Some(key) = session.browser.selected.clone() {
            orbit_model_preview(ui, world, session, previews, &key);
        }
    }

    // Настройки импорта (этап 18a): масштаб/UV для glTF/GLB/.blend.
    // Применение пишет .meta и реимпортирует — runtime-.gem
    // переконвертируется (отпечаток настроек в проверке свежести).
    if kind == AssetKind::Mesh && !is_gem(&PathBuf::from(ROOT).join(&rel)) {
        ui.add_space(4.0);
        ui.strong("Настройки импорта");
        let stored = entry
            .as_ref()
            .and_then(|e| e.settings.clone())
            .unwrap_or_default();
        // Черновик в сессии: правка виджета обязана переживать кадры
        // (значение из .meta перечитывается каждый кадр).
        let mut st = match &session.browser.mesh_draft {
            Some((cached_rel, draft)) if cached_rel == &rel => draft.clone(),
            _ => stored.clone(),
        };
        egui::Grid::new("import_settings_grid")
            .num_columns(2)
            .spacing([10.0, 3.0])
            .show(ui, |ui| {
                ui.label("Масштаб");
                ui.add(
                    egui::DragValue::new(&mut st.scale)
                        .speed(0.01)
                        .range(0.001..=1000.0),
                );
                ui.end_row();
                ui.label("Перевернуть V (UV)");
                ui.checkbox(&mut st.flip_uv_v, "");
                ui.end_row();
                ui.label("Сгладить нормали");
                ui.checkbox(&mut st.smooth_normals, "");
                ui.end_row();
            });
        ui.horizontal(|ui| {
            let changed = st != stored;
            if ui
                .add_enabled(changed, egui::Button::new("Применить и реимпорт"))
                .clicked()
            {
                let path = PathBuf::from(ROOT).join(&rel);
                if crate::asset_ids::set_settings(&path, &st) {
                    match world.reimport_asset(&rel) {
                        Ok(()) => {
                            session.browser.invalidate_asset(&rel);
                            log::info!("настройки импорта применены: {rel}");
                        }
                        Err(e) => log::warn!("{e}"),
                    }
                } else {
                    log::warn!("настройки {rel}: .meta не записан");
                }
            }
            if changed && ui.small_button("Сбросить").clicked() {
                let path = PathBuf::from(ROOT).join(&rel);
                // Черновик ниже запишет дефолт: панель показывает его же.
                st = Default::default();
                if crate::asset_ids::set_settings(&path, &Default::default())
                    && world.reimport_asset(&rel).is_ok()
                {
                    session.browser.invalidate_asset(&rel);
                    log::info!("настройки импорта сброшены: {rel}");
                }
            }
        });
        // Виджеты выше мутируют локальный st — черновик переживает кадр
        // (та же схема, что у текстурного блока ниже).
        session.browser.mesh_draft = Some((rel.clone(), st));
    }

    // Материалы импорта: встроенный inline-PBR (как прежде) или отдельные
    // ассеты .gmat рядом с мешем (extract, дефолт) — правки
    // .gmat переживают реимпорт. Применяется при следующем «Импорт как
    // сцену»/спавне; список — уже созданные .gmat источника.
    if kind == AssetKind::Mesh && !is_gem(&PathBuf::from(ROOT).join(&rel)) {
        ui.add_space(4.0);
        ui.strong("Материалы импорта");
        let path = PathBuf::from(ROOT).join(&rel);
        let mut mode = crate::asset_ids::material_mode_of(&path);
        let current = match mode {
            crate::asset_ids::MaterialMode::Inline => "Встроенные",
            crate::asset_ids::MaterialMode::Extract => "Ассеты (.gmat)",
        };
        egui::ComboBox::from_id_salt("mesh_material_mode")
            .selected_text(current)
            .show_ui(ui, |ui| {
                ui.selectable_value(
                    &mut mode,
                    crate::asset_ids::MaterialMode::Inline,
                    "Встроенные",
                );
                ui.selectable_value(
                    &mut mode,
                    crate::asset_ids::MaterialMode::Extract,
                    "Ассеты (.gmat)",
                );
            });
        let path_mode = crate::asset_ids::material_mode_of(&path);
        if mode != path_mode {
            if crate::asset_ids::set_material_mode(&path, mode) {
                session.refs_dirty = true;
                session.browser.invalidate_asset(&rel);
                log::info!("режим материалов {rel}: {}", mode.as_str());
            } else {
                log::warn!("режим материалов {rel}: .meta не записан");
            }
        }
        if mode == crate::asset_ids::MaterialMode::Extract {
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            let dir = PathBuf::from(ROOT).join("materials").join(stem);
            let mats: Vec<String> = std::fs::read_dir(&dir)
                .map(|rd| {
                    rd.flatten()
                        .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("gmat"))
                        .filter_map(|e| e.file_name().into_string().ok())
                        .collect()
                })
                .unwrap_or_default();
            if mats.is_empty() {
                ui.small("— .gmat создаются при импорте/спавне");
            } else {
                egui::ScrollArea::vertical()
                    .max_height(90.0)
                    .show(ui, |ui| {
                        for m in mats {
                            ui.label(format!("materials/{stem}/{m}"));
                        }
                    });
            }
        }
    }

    // Реимпорт (этап 15c) — для типов с загружаемым контентом.
    if matches!(
        kind,
        AssetKind::Mesh | AssetKind::Texture | AssetKind::Sound
    ) {
        if ui.button("⟳ Реимпорт с диска").clicked() {
            match world.reimport_asset(&rel) {
                Ok(()) => session.browser.invalidate_asset(&rel),
                Err(e) => log::warn!("{e}"),
            }
        }
    }

    // Настройки импорта текстуры (по образцу Unigine): пресет каналов,
    // мипмапы, POT, сжатие. Применение — аналог Convert To: .gtex
    // пересобирается по отпечатку настроек, uid и ссылки живут.
    if kind == AssetKind::Texture {
        ui.add_space(4.0);
        ui.strong("Настройки импорта");
        let path = PathBuf::from(ROOT).join(&rel);
        let stored = crate::texture_import::tex_settings_of(&path);
        // Черновик в сессии: правка виджета обязана переживать кадры
        // (значение из .meta перечитывается каждый кадр).
        let mut st = match &session.browser.tex_draft {
            Some((cached_rel, draft)) if cached_rel == &rel => draft.clone(),
            _ => stored.clone(),
        };
        egui::Grid::new("tex_import_settings_grid")
            .num_columns(2)
            .spacing([10.0, 3.0])
            .show(ui, |ui| {
                ui.label("Пресет");
                egui::ComboBox::from_id_salt("tex_preset")
                    .selected_text(tex_preset_label(&st.preset))
                    .show_ui(ui, |ui| {
                        for (value, label) in TEX_PRESETS {
                            ui.selectable_value(&mut st.preset, value.to_string(), label);
                        }
                    });
                ui.end_row();
                ui.label("Мипмапы");
                egui::ComboBox::from_id_salt("tex_mipmap")
                    .selected_text(tex_option_label(&st.mipmap, &TEX_MIPMAPS))
                    .show_ui(ui, |ui| {
                        for (value, label) in TEX_MIPMAPS {
                            ui.selectable_value(&mut st.mipmap, value.to_string(), label);
                        }
                    });
                ui.end_row();
                ui.label("Разрешение");
                egui::ComboBox::from_id_salt("tex_resolution")
                    .selected_text(tex_option_label(&st.resolution, &TEX_RESOLUTIONS))
                    .show_ui(ui, |ui| {
                        for (value, label) in TEX_RESOLUTIONS {
                            ui.selectable_value(&mut st.resolution, value.to_string(), label);
                        }
                    });
                ui.end_row();
                ui.label("Сжатие");
                egui::ComboBox::from_id_salt("tex_quality")
                    .selected_text(tex_option_label(&st.quality, &TEX_QUALITIES))
                    .show_ui(ui, |ui| {
                        for (value, label) in TEX_QUALITIES {
                            ui.selectable_value(&mut st.quality, value.to_string(), label);
                        }
                    });
                ui.end_row();
                ui.label("Unchanged (как есть)");
                ui.checkbox(&mut st.unchanged, "");
                ui.end_row();
                ui.label("Инвертировать G (нормаль)");
                ui.add_enabled(
                    st.preset == "normal",
                    egui::Checkbox::new(&mut st.invert_g, ""),
                );
                ui.end_row();
                ui.label("Гамма-коррекция мипов");
                ui.add_enabled(
                    st.effective_srgb(),
                    egui::Checkbox::new(&mut st.gamma_mips, ""),
                );
                ui.end_row();
            });
        ui.horizontal(|ui| {
            let changed = st != stored;
            if ui
                .add_enabled(changed, egui::Button::new("Применить и реимпорт"))
                .clicked()
            {
                if crate::asset_ids::set_tex_settings(&path, &st) {
                    match world.reimport_asset(&rel) {
                        Ok(()) => {
                            session.browser.invalidate_asset(&rel);
                            log::info!("настройки импорта применены: {rel} (Convert To)");
                        }
                        Err(e) => log::warn!("{e}"),
                    }
                } else {
                    log::warn!("настройки {rel}: .meta не записан");
                }
            }
        });
        // Виджеты выше мутируют локальный st — записываем его в черновик
        // КАЖДЫЙ кадр, иначе правка умирает в конце кадра (перечитается
        // из .meta). Ключ rel сбрасывает черновик при смене выделения.
        session.browser.tex_draft = Some((rel.clone(), st));
    }

    // Каналы текстуры + крупное превью.
    if kind == AssetKind::Texture {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label("Каналы");
            for (i, name) in ["R", "G", "B", "A"].iter().enumerate() {
                if ui
                    .toggle_value(&mut session.browser.tex_channels[i], *name)
                    .changed()
                {
                    // Кэш превью перегенерируется по несовпадению маски.
                }
            }
        });
        texture_params_preview(ui, session, &rel);
    }

    // «Используется в…» (этап 15f): ленивая пересборка индекса.
    ui.add_space(6.0);
    ui.separator();
    ui.strong("Используется в");
    if session.refs_dirty {
        session.refs =
            crate::refs_index::RefsIndex::build_with_project(Path::new(ROOT), &world.project);
        session.refs_dirty = false;
    }
    let users: Vec<String> = session.refs.users_of(&rel).to_vec();
    if users.is_empty() {
        ui.small("— ни одна сцена/префаб не использует");
    } else {
        egui::ScrollArea::vertical()
            .max_height(90.0)
            .show(ui, |ui| {
                for user in users {
                    ui.horizontal(|ui| {
                        let is_scene = user.ends_with(".ges");
                        let is_prefab = user.ends_with(".gesp");
                        if ui
                            .small_button(if is_scene {
                                "Открыть"
                            } else {
                                "Спавн"
                            })
                            .clicked()
                        {
                            if is_scene {
                                session.load_scene_from(world, &format!("{ROOT}/{user}"));
                            } else if is_prefab {
                                let (w, h) = session.browser.win_px;
                                session.spawn_prefab_at(
                                    world,
                                    (w * 0.5, h * 0.5),
                                    (w.max(1.0) as u32, h.max(1.0) as u32),
                                    &user,
                                );
                            }
                        }
                        ui.label(user);
                    });
                }
            });
    }
}

/// Draggable orbit preview: the camera is baked on the existing async GPU
/// preview path and never modifies the main editor camera.
fn orbit_model_preview(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
    mesh_key: &str,
) {
    if session.browser.orbit_asset.as_deref() != Some(mesh_key) {
        session.browser.orbit_asset = Some(mesh_key.to_string());
        session.browser.orbit_yaw = 40f32.to_radians();
        session.browser.orbit_pitch = 28f32.to_radians();
        session.browser.orbit_distance = 2.6;
        session.browser.orbit_requested_key = None;
        session.browser.orbit_texture = None;
        session.browser.orbit_last_request_time = f64::NEG_INFINITY;
    }

    ui.add_space(6.0);
    ui.strong("3D-предпросмотр");
    let side = ui.available_width().clamp(128.0, 256.0);
    let (rect, response) = ui.allocate_exact_size(vec2(side, side), egui::Sense::click_and_drag());
    let mut camera_changed = false;
    if response.dragged() {
        let delta = ui.input(|input| input.pointer.delta());
        if delta.length_sq() > 0.0 {
            session.browser.orbit_yaw += delta.x * 0.012;
            session.browser.orbit_pitch =
                (session.browser.orbit_pitch - delta.y * 0.012).clamp(-1.35, 1.35);
            camera_changed = true;
        }
    }
    if response.hovered() {
        let wheel = ui.input(|input| input.smooth_scroll_delta.y);
        if wheel.abs() > 0.01 {
            let zoom_factor = (-wheel * 0.003).exp();
            session.browser.orbit_distance =
                (session.browser.orbit_distance * zoom_factor).clamp(1.7, 8.0);
            camera_changed = true;
        }
    }
    if response.double_clicked() {
        session.browser.orbit_yaw = 40f32.to_radians();
        session.browser.orbit_pitch = 28f32.to_radians();
        session.browser.orbit_distance = 2.6;
        camera_changed = true;
    }

    let yaw = session.browser.orbit_yaw;
    let pitch = session.browser.orbit_pitch;
    let distance = session.browser.orbit_distance;
    let request_key = format!("orbit:{yaw:.3}:{pitch:.3}:{distance:.2}:{mesh_key}");

    // Drop stale readbacks and keep only the current camera texture.
    let pending_image = {
        let mut store = previews_lock(previews);
        let image = store.remove(&request_key);
        store.retain(|key, _| !key.starts_with("orbit:"));
        image
    };
    if let Some(image) = pending_image {
        let texture = ui.ctx().load_texture(
            format!("asset-orbit:{mesh_key}"),
            image,
            egui::TextureOptions::LINEAR,
        );
        session.browser.orbit_texture = Some((request_key.clone(), texture));
    }

    let mut displayed = false;
    if let Some((_, texture)) = session.browser.orbit_texture.as_ref() {
        paint_image(
            ui.painter(),
            rect,
            texture.id(),
            texture.size()[0] as f32,
            texture.size()[1] as f32,
        );
        displayed = true;
    }
    if !displayed {
        if let Some((image, width, height)) =
            mesh_thumb_resolve(ui, world, session, previews, mesh_key)
        {
            paint_image(ui.painter(), rect, image, width, height);
            displayed = true;
        }
    }
    if !displayed {
        ui.painter()
            .rect_filled(rect, 4.0, Color32::from_rgb(34, 36, 40));
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "Подготовка модели",
            FontId::proportional(12.0),
            GHOST,
        );
    }

    let now = ui.input(|input| input.time);
    let last_request_age = now - session.browser.orbit_last_request_time;
    let was_requested =
        session.browser.orbit_requested_key.as_deref() == Some(request_key.as_str());
    let is_ready = session
        .browser
        .orbit_texture
        .as_ref()
        .is_some_and(|(key, _)| key == &request_key);
    // Retry requests lost to frame coalescing, and throttle camera drag to
    // <= 8 GPU previews per second. After mouse release, request the
    // exact final orbit even if the last drag update was recent.
    let interacting = response.dragged() || camera_changed;
    let request_due = !interacting || last_request_age >= 0.12;
    if !is_ready && (!was_requested || last_request_age >= 0.5) && request_due {
        if world.meshes.id_of(mesh_key).is_none() {
            crate::world::ensure_file_mesh(std::sync::Arc::make_mut(&mut world.meshes), mesh_key);
        }
        if let Some(id) = world.meshes.id_of(mesh_key) {
            session
                .browser
                .preview_requests
                .push((id.0, request_key.clone()));
            session.browser.orbit_requested_key = Some(request_key);
            session.browser.orbit_last_request_time = now;
        }
    }

    response.on_hover_text("ЛКМ + движение — вращение, колесо — масштаб, двойной клик — сброс");
    ui.horizontal_wrapped(|ui| {
        ui.small("ЛКМ: вращение · колесо: масштаб");
        if ui.small_button("Сброс").clicked() {
            session.browser.orbit_yaw = 40f32.to_radians();
            session.browser.orbit_pitch = 28f32.to_radians();
            session.browser.orbit_distance = 2.6;
            session.browser.orbit_requested_key = None;
        }
    });
}

/// Таблицы настроек импорта текстур: значение в .meta → подпись в UI.
pub(crate) const TEX_PRESETS: [(&str, &str); 11] = [
    ("albedo", "Albedo (альбедо)"),
    ("diffuse", "Diffuse (диффуз)"),
    ("normal", "Normal (нормаль)"),
    ("shading", "Shading (шейдинг)"),
    ("specular", "Specular (спекуляр)"),
    ("ao", "AO (затенение)"),
    ("emission", "Emission (свечение)"),
    ("parallax", "Parallax (высота)"),
    ("mask", "Маска"),
    ("lightmap", "Лайтмапа"),
    ("hdr", "HDR (float)"),
];
pub(crate) const TEX_MIPMAPS: [(&str, &str); 5] = [
    ("box", "Box"),
    ("point", "Point"),
    ("combine", "Combine"),
    ("sharpen", "Sharpen"),
    ("blur", "Blur"),
];
pub(crate) const TEX_RESOLUTIONS: [(&str, &str); 2] =
    [("auto", "Auto (степень двойки)"), ("original", "Original")];
pub(crate) const TEX_QUALITIES: [(&str, &str); 4] = [
    ("none", "Без сжатия"),
    ("low", "Низкое"),
    ("normal", "Обычное"),
    ("high", "Высокое"),
];

pub(crate) fn tex_preset_label(value: &str) -> &'static str {
    TEX_PRESETS
        .iter()
        .find(|(k, _)| *k == value)
        .map_or("albedo", |(_, label)| *label)
}

pub(crate) fn tex_option_label<'a>(value: &'a str, table: &'a [(&'a str, &'a str)]) -> &'a str {
    table
        .iter()
        .find(|(k, _)| *k == value)
        .map_or(value, |(_, label)| *label)
}

/// Крупное превью текстуры с маской каналов (кэш по rel+маске).
pub(crate) fn texture_params_preview(ui: &mut egui::Ui, session: &mut EditorSession, rel: &str) {
    let mask = session.browser.tex_channels;
    let cached = session
        .browser
        .params_tex
        .as_ref()
        .filter(|(cached_rel, cached_mask, _)| cached_rel == rel && *cached_mask == mask)
        .map(|(_, _, h)| (h.size()[0] as f32, h.size()[1] as f32, h.id()));
    let (w, h, tex_id) = match cached {
        Some(data) => data,
        None => {
            let image = crate::texture_import::load_texture_for_library(&format!("{ROOT}/{rel}"))
                .ok()
                .map(|(rgba, w, h, _)| {
                    let (bytes, tw, th) = downsample_rgba(&rgba, w, h, 256);
                    let masked = apply_channel_mask(&bytes, mask);
                    egui::ColorImage::from_rgba_unmultiplied([tw as usize, th as usize], &masked)
                })
                .unwrap_or_else(|| egui::ColorImage::new([8, 8], vec![Color32::DARK_GRAY; 64]));
            let handle = ui.ctx().load_texture(
                format!("params:{rel}"),
                image,
                egui::TextureOptions::NEAREST,
            );
            let (w, h) = (handle.size()[0] as f32, handle.size()[1] as f32);
            let tex_id = handle.id();
            session.browser.params_tex = Some((rel.to_string(), mask, handle));
            (w, h, tex_id)
        }
    };
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 110.0), egui::Sense::hover());
    paint_image(ui.painter(), rect, tex_id, w, h);
}
