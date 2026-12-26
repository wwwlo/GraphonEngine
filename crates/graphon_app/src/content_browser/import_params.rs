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
    let _ = previews; // 3D-превью меша уже видно в тайле сетки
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
