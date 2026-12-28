//! Панель «Параметры»: настройки импорта текстур (TEX_PRESETS и др.), превью параметров (этап R7: механический вынос без изменения логики).
use super::*;

/// Known key columns do not need egui::Grid's extra full-editor sizing pass.
/// Cap the key column in narrow inspectors and wrap both labels and values.
fn field_row(ui: &mut egui::Ui, key_width: f32, key: &str, value: impl FnOnce(&mut egui::Ui)) {
    let width = key_width.min((ui.available_width() - 10.0).max(0.0) * 0.6);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        ui.allocate_ui_with_layout(
            vec2(width, 0.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(width);
                ui.add(egui::Label::new(key).wrap());
            },
        );
        ui.vertical(value);
    });
}

/// Панель параметров выделенного ассета (этап 15e, Unigine-стиль):
/// отпечаток из ассет-базы, реимпорт, каналы текстуры, «используется в».
pub(crate) fn params_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
) {
    // The first heading sits immediately against the scroll clip. On a
    // fractional floating-window origin the HiDPI text snaps up to a pixel.
    ui.add_space(2.0);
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
                session.browser.invalidate_listing();
            }
        });
    });

    ui.add_space(4.0);
    ui.strong("Теги ассета");
    let tags = asset_tags::effective_tags(&world.asset_db, &session.browser.settings, &rel);
    ui.horizontal_wrapped(|ui| {
        for tag in tags {
            if ui
                .small_button(format!("× {tag}"))
                .on_hover_text("Удалить тег")
                .clicked()
                && asset_tags::edit_tag(
                    Path::new(ROOT),
                    &mut world.asset_db,
                    &mut session.browser.settings,
                    &rel,
                    &tag,
                    false,
                )
            {
                session.browser.settings.save();
                session.browser.refresh_cached_tags(&rel);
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
            let targets = session.browser.selected_source_rels();
            let mut changed = false;
            for target in targets {
                if kind_of_rel(&target).is_some()
                    && asset_tags::edit_tag(
                        Path::new(ROOT),
                        &mut world.asset_db,
                        &mut session.browser.settings,
                        &target,
                        &tag,
                        true,
                    )
                {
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
    if kind != AssetKind::Texture {
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            let row = |ui: &mut egui::Ui, name: &str, text: egui::RichText| {
                field_row(ui, 62.0, name, |ui| {
                    ui.add(egui::Label::new(text).wrap());
                });
            };
            row(ui, "Путь", format!("{ROOT}/{rel}").into());
            row(ui, "Тип", kind_name(kind).into());
            if let Some(e) = &entry {
                row(
                    ui,
                    "uid",
                    egui::RichText::new(format!("{:016x}", e.uid)).monospace(),
                );
                row(
                    ui,
                    "Хэш",
                    egui::RichText::new(format!("{:016x}", e.hash)).monospace(),
                );
                row(ui, "Размер", size_string(e.size).into());
                row(ui, "Изменён", age_string(e.mtime).into());
            } else {
                row(
                    ui,
                    "База",
                    egui::RichText::new("нет записи (файл вне скана?)").small(),
                );
            }
            row(
                ui,
                "Импорт",
                if entry.as_ref().and_then(|e| e.settings.as_ref()).is_some() {
                    "настроен"
                } else {
                    "по умолчанию"
                }
                .into(),
            );
        });
    }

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
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            field_row(ui, 124.0, "Масштаб", |ui| {
                ui.add(
                    egui::DragValue::new(&mut st.scale)
                        .speed(0.01)
                        .range(0.001..=1000.0),
                );
            });
            field_row(ui, 124.0, "Перевернуть V (UV)", |ui| {
                ui.checkbox(&mut st.flip_uv_v, "");
            });
            field_row(ui, 124.0, "Сгладить нормали", |ui| {
                ui.checkbox(&mut st.smooth_normals, "");
            });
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
        let overridden = kind == AssetKind::Texture
            && crate::texture_import::imported_texture_overridden(Path::new(ROOT), &rel);
        if ui
            .add_enabled(!overridden, egui::Button::new("⟳ Реимпорт с диска"))
            .on_disabled_hover_text("Путь перекрыт активным монтированием.")
            .clicked()
        {
            let path = PathBuf::from(ROOT).join(&rel);
            let result = if kind == AssetKind::Texture {
                let settings = crate::texture_import::tex_settings_of(&path);
                if crate::texture_import::texture_import_editable(&path, &settings) {
                    world.apply_texture_import_settings(Path::new(ROOT), &rel, &settings)
                } else {
                    crate::texture_import::texture_import_target(Path::new(ROOT), &rel)
                        .and_then(|_| world.reimport_asset(&rel))
                }
            } else {
                world.reimport_asset(&rel)
            };
            match result {
                Ok(()) => {
                    session.browser.invalidate_asset(&rel);
                    session.browser.texture_import_error = None;
                }
                Err(e) => {
                    log::warn!("{e}");
                    if kind == AssetKind::Texture {
                        session.browser.texture_import_error = Some((rel.clone(), e));
                    }
                }
            }
        }
    }

    if kind == AssetKind::Texture {
        texture_import_controls::texture_settings_ui(ui, world, session, &rel);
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
    let scene = (session.scene_registry_generation, session.active_scene());
    if session.browser.orbit_asset.as_deref() != Some(mesh_key)
        || session.browser.orbit_scene != Some(scene)
    {
        session.browser.invalidate_orbit();
        session.browser.orbit_scene = Some(scene);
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
    let side = ui.available_width().clamp(1.0, 256.0);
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
    let generation = session.browser.orbit_generation;
    let request_key = format!("orbit:{yaw:.3}:{pitch:.3}:{distance:.2}:g{generation}:{mesh_key}");

    // The publisher bounds outstanding orbit images; frame painting only
    // consumes the matching camera, scene and asset generation.
    let pending_image = previews_lock(previews).remove(&request_key);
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
pub(crate) const TEX_MIPMAPS: [(&str, &str); 6] = [
    ("box", "Box"),
    ("point", "Point"),
    ("combine", "Combine"),
    ("sharpen", "Sharpen"),
    ("blur", "Blur"),
    ("none", "Без мипов"),
];
pub(super) const TEX_HDR_MIPS: [(&str, &str); 2] = [("box", "Box"), ("none", "Без мипов")];
pub(crate) const TEX_RESOLUTIONS: [(&str, &str); 4] = [
    ("auto", "Растянуть до ближайшей"),
    ("original", "Исходное"),
    ("pad", "Дополнить до степени двойки"),
    ("pad_square", "Дополнить до квадрата"),
];
pub(crate) const TEX_QUALITIES: [(&str, &str); 4] = [
    ("none", "Без сжатия"),
    ("low", "Низкое (как обычное)"),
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
            // The browser lists authoring files from the base project, not the
            // winning mounted override used by the scene renderer.
            let image = std::path::absolute(Path::new(ROOT).join(rel))
                .ok()
                .and_then(|path| {
                    crate::texture_picker::read_import_thumbnail(&path.to_string_lossy())
                })
                .map(|mut image| {
                    let bytes: Vec<_> = image
                        .pixels
                        .iter()
                        .flat_map(|p| p.to_srgba_unmultiplied())
                        .collect();
                    let masked = apply_channel_mask(&bytes, mask);
                    image.pixels = masked
                        .chunks_exact(4)
                        .map(|p| Color32::from_rgba_unmultiplied(p[0], p[1], p[2], p[3]))
                        .collect();
                    image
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
    ui.weak(format!("Битмап предпросмотра: {w:.0} × {h:.0}"));
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 110.0), egui::Sense::hover());
    paint_image(ui.painter(), rect, tex_id, w, h);
}
