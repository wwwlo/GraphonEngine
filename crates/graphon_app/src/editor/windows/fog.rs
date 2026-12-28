//! Scene-owned global/local switches and shared froxel settings.
use super::*;

pub(super) fn show(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    egui::CollapsingHeader::new("Туман")
        .id_salt("fog_settings")
        .show(ui, |ui| {
            ui.add_enabled_ui(
                !world.playing
                    && !session.sequence_editor.preview
                    && !crate::editor::save_prompt::pending(session),
                |ui| {
                    let before = crate::editor::undo::FogControls::capture(world);
                    ui.horizontal_wrapped(|ui| {
                        let mut global = world.fog_enabled;
                        if ui.checkbox(&mut global, "Global Fog").changed() {
                            world.set_global_fog_enabled(global);
                        }
                        ui.checkbox(&mut world.local_fog_enabled, "Local Fog");
                    });
                    if let Some(message) = &world.fog_migration_warning {
                        ui.colored_label(ui.visuals().warn_fg_color, message);
                    }
                    ui.label("Общие настройки сетки");
                    // Дальность тома: froxel-сетка по Z — [near, min(cam_far, это)].
                    // При игровых дальностях камеры (far 1000+) без лимита шаг среза
                    // 15.6 м — свет «перепрыгивает» слои (TLoU2-стиль, ~300 м).
                    let mut fog_max = world.fog.max_distance;
                    if ui
                        .add(
                            egui::Slider::new(&mut fog_max, 10.0..=5000.0)
                                .text("Дальность тумана")
                                .suffix(" м"),
                        )
                        .changed()
                    {
                        world.fog.max_distance = fog_max;
                        world.touch();
                    }
                    // Туман на env-небе (HDRI/шейдер-граф): процедурное небо
                    // туманится всегда, режим его не касается.
                    ui.horizontal(|ui| {
                        ui.label("Туман на небе");
                        let mut sky_mode = world.fog.sky_mode;
                        egui::ComboBox::from_id_salt("fog_sky_mode")
                            .selected_text(match sky_mode {
                                graphon_render::snapshot::FogSkyMode::Off => "Выкл",
                                graphon_render::snapshot::FogSkyMode::Blend => "Смешивание",
                                graphon_render::snapshot::FogSkyMode::Full => "Как процедурное",
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut sky_mode,
                                    graphon_render::snapshot::FogSkyMode::Off,
                                    "Выкл",
                                );
                                ui.selectable_value(
                                    &mut sky_mode,
                                    graphon_render::snapshot::FogSkyMode::Blend,
                                    "Смешивание",
                                );
                                ui.selectable_value(
                                    &mut sky_mode,
                                    graphon_render::snapshot::FogSkyMode::Full,
                                    "Как процедурное",
                                );
                            });
                        if sky_mode != world.fog.sky_mode {
                            world.fog.sky_mode = sky_mode;
                            world.touch();
                        }
                    });
                    if world.fog.sky_mode == graphon_render::snapshot::FogSkyMode::Blend {
                        let mut blend = world.fog.sky_blend;
                        if ui
                            .add(
                                egui::Slider::new(&mut blend, 0.0..=1.0).text("Смешивание с небом"),
                            )
                            .changed()
                        {
                            world.fog.sky_blend = blend;
                            world.touch();
                        }
                    }

                    let max_g = graphon_render::snapshot::FOG_MAX_ANISOTROPY;
                    ui.add(egui::Slider::new(&mut world.fog.anisotropy, -max_g..=max_g)
                        .text("Анизотропия").fixed_decimals(2))
                        .on_hover_text("Общий параметр для Global, Layer, Box и Baked. 0 — изотропно; положительные значения усиливают свет при взгляде на источник, отрицательные — в обратном направлении.");
                    ui.add(
                        egui::Slider::new(&mut world.fog.temporal_alpha, 0.0..=1.0)
                            .text("Вес текущего кадра"),
                    );
                    ui.checkbox(&mut world.fog.spatial_filter, "Пространственная фильтрация");
                    ui.separator();
                    ui.label("Шум плотности (Global / Local)");
                    ui.horizontal_wrapped(|ui| {
                        use graphon_render::snapshot::FogNoiseMode;
                        ui.selectable_value(&mut world.fog.noise_mode, FogNoiseMode::Auto, "Авто")
                            .on_hover_text("С картой: прежний шум по XZ. Без карты: объёмный 3D-шум.");
                        ui.selectable_value(&mut world.fog.noise_mode, FogNoiseMode::Volume3d, "3D")
                            .on_hover_text("Процедурный объёмный шум. Выбранная карта сохраняется, но не используется.");
                        ui.selectable_value(&mut world.fog.noise_mode, FogNoiseMode::Masked3d, "3D × PNG")
                            .on_hover_text("Умножает объёмный шум на карту по XZ. Без карты работает как 3D.");
                    });
                    ui.horizontal(|ui| {
                        let current = world
                            .fog_noise
                            .as_ref()
                            .map(|n| n.rel.clone())
                            .unwrap_or_default();
                        let mut picked = current.clone();
                        crate::texture_picker::path_field(
                            ui,
                            egui::Id::new("fog_noise_pick"),
                            &mut picked,
                            crate::texture_picker::Options::optional("Без карты", "Убрать карту"),
                            || {
                                world
                                    .asset_db
                                    .by_rel
                                    .keys()
                                    .filter(|rel| {
                                        std::path::Path::new(rel)
                                            .extension()
                                            .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
                                    })
                                    .cloned()
                                    .collect()
                            },
                        );
                        if picked != current {
                            if picked.is_empty() {
                                world.fog_noise = None;
                            } else {
                                match crate::fog_noise::load_fog_noise(
                                    &std::path::Path::new(crate::asset_ids::ASSETS_ROOT)
                                        .join(&picked),
                                ) {
                                    Ok(n) => world.fog_noise = Some(n),
                                    Err(e) => log::warn!("Шум тумана «{picked}»: {e}"),
                                }
                            }
                            world.touch();
                        }
                    })
                    .response
                    .on_hover_text("Необязательная бесшовная PNG-маска плотности по XZ.");
                    let mut n_scale = world.fog.noise_scale;
                    if ui
                        .add(egui::Slider::new(&mut n_scale, 0.05..=10.0).text("Масштаб шума"))
                        .changed()
                    {
                        world.fog.noise_scale = n_scale;
                        world.touch();
                    }
                    ui.horizontal(|ui| {
                        ui.label("Ветер").on_hover_text("3D: скорость в м/с по XZ. Авто с PNG: прежняя прокрутка в UV/с.");
                        let mut wx = world.fog.wind[0];
                        let mut wz = world.fog.wind[1];
                        let changed_x = ui
                            .add(egui::DragValue::new(&mut wx).speed(0.05).prefix("x "))
                            .changed();
                        let changed_z = ui
                            .add(egui::DragValue::new(&mut wz).speed(0.05).prefix("z "))
                            .changed();
                        if changed_x || changed_z {
                            world.fog.wind = [wx, wz];
                            world.touch();
                        }
                    });
                    ui.add_enabled_ui(world.fog_enabled, |ui| {
                        let mut fog = world.fog.density;
                        if ui
                            .add(egui::Slider::new(&mut fog, 0.0..=0.02).text("Плотность"))
                            .changed()
                        {
                            world.fog.density = fog;
                            world.touch();
                        }
                        let mut falloff = world.fog.height_falloff;
                        if ui
                            .add(egui::Slider::new(&mut falloff, 0.01..=1.0).text("Высотный спад"))
                            .changed()
                        {
                            world.fog.height_falloff = falloff;
                            world.touch();
                        }
                        ui.horizontal(|ui| {
                            ui.label("Высота основания, м");
                            ui.add(egui::DragValue::new(&mut world.fog.base_height).speed(0.1));
                        });
                        ui.horizontal(|ui| {
                            ui.label("Цвет рассеяния");
                            let mut color = world.fog.tint.to_array();
                            if ui.color_edit_button_rgb(&mut color).changed() {
                                world.fog.tint = glam::Vec3::from_array(color);
                            }
                        });
                        let mut n_strength = world.fog.noise_strength;
                        if ui
                            .add(
                                egui::Slider::new(&mut n_strength, 0.0..=1.0)
                                    .text("Сила глобального шума"),
                            )
                            .changed()
                        {
                            world.fog.noise_strength = n_strength;
                            world.touch();
                        }
                        ui.label("Высотные слои (Layer)");
                        let max_bands = graphon_render::snapshot::MAX_FOG_BANDS;
                        let mut remove = None;
                        // Копия по индексу: иначе iter_mut держит borrow на world и
                        // world.touch() внутри строки не скомпилируется.
                        for i in 0..world.fog.bands.len() {
                            let mut band = world.fog.bands[i];
                            let mut touched = false;
                            ui.horizontal_wrapped(|ui| {
                                let mut density = band.density;
                                if ui
                                    .add(
                                        egui::Slider::new(&mut density, 0.0..=0.2)
                                            .text("ρ")
                                            .fixed_decimals(3),
                                    )
                                    .changed()
                                {
                                    band.density = density;
                                    touched = true;
                                }
                                if ui
                                    .add(
                                        egui::DragValue::new(&mut band.level)
                                            .speed(0.05)
                                            .prefix("Центр, м "),
                                    )
                                    .changed()
                                {
                                    touched = true;
                                }
                                let mut soft = band.softness;
                                if ui
                                    .add(
                                        egui::DragValue::new(&mut soft)
                                            .speed(0.02)
                                            .prefix("Ширина, м ")
                                            .range(0.01..=100.0),
                                    )
                                    .changed()
                                {
                                    band.softness = soft;
                                    touched = true;
                                }
                                if ui.button("✖").on_hover_text("Удалить ленту").clicked()
                                {
                                    remove = Some(i);
                                }
                            });
                            world.fog.bands[i] = band;
                            if touched {
                                world.touch();
                            }
                        }
                        if let Some(i) = remove {
                            world.fog.bands.remove(i);
                            world.touch();
                        }
                        if world.fog.bands.len() < max_bands {
                            if ui.button("+ Слой").clicked() {
                                world
                                    .fog
                                    .bands
                                    .push(graphon_render::snapshot::FogBandSnapshot {
                                        kind: graphon_render::snapshot::FogBandKind::Layer,
                                        density: 0.1,
                                        level: 2.0,
                                        softness: 1.0,
                                    });
                                world.touch();
                            }
                        }
                    });
                    session.finish_fog_controls(
                        world,
                        before,
                        ui.input(|i| i.pointer.press_start_time()).map(f64::to_bits),
                    );
                },
            );
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event, Modifiers, PointerButton, Pos2, Rect, Vec2};
    #[test]
    fn fog_switch_matrix_actual_clicks_history_and_read_only() {
        for dock in [true, false] {
            for dpi in [1.0, 2.0] {
                let ctx = Context::default();
                ctx.set_pixels_per_point(dpi);
                let mut world = World::from_scene(&crate::scene::SceneData::demo());
                world.fog_noise = Some(crate::fog_noise::FogNoiseState {
                    rel: "test/noise.png".into(),
                    width: 1,
                    height: 1,
                    key: 6789,
                    gray8: std::sync::Arc::new(vec![128]),
                });
                world.fog_enabled = true;
                world.local_fog_enabled = true;
                world.fog_authored.global_enabled = None;
                let mut session = crate::editor::test_session();
                let mut t = 0.;
                let mut draw = |world: &mut World,
                                session: &mut EditorSession,
                                events: Vec<Event>| {
                    t += 0.1;
                    let raw = egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200., 900.))),
                        events,
                        time: Some(t),
                        ..Default::default()
                    };
                    let mut full = ctx.run_ui(raw, |root| {
                        if dock {
                            egui::Panel::left("fog_test_dock")
                                .default_size(540.)
                                .show(root, |ui| show(ui, world, session));
                        } else {
                            egui::Window::new("Параметры")
                                .default_pos(Pos2::new(32., 28.))
                                .default_size(Vec2::new(540., 770.))
                                .show(root.ctx(), |ui| show(ui, world, session));
                        }
                    });
                    full.textures_delta.clear();
                    full.shapes
                        .into_iter()
                        .filter_map(|s| match s.shape {
                            egui::epaint::Shape::Text(txt) => {
                                let r = Rect::from_min_size(txt.pos, txt.galley.size())
                                    .intersect(s.clip_rect);
                                (r.width() > 1. && r.height() > 1.)
                                    .then_some((txt.galley.job.text.trim().to_owned(), r.center()))
                            }
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                };
                let mut click = |w: &mut World, s: &mut EditorSession, label: &str| {
                    for _ in 0..4 {
                        draw(w, s, vec![]);
                    }
                    let labels = draw(w, s, vec![]);
                    if label != "Туман" {
                        for control in [
                            "Авто",
                            "3D",
                            "3D × PNG",
                            "Масштаб шума",
                            "Сила глобального шума",
                        ] {
                            assert!(
                                labels.iter().any(|r| r.0 == control),
                                "{control} clipped: {dock}/{dpi}"
                            );
                        }
                        assert!(
                            labels.iter().any(|r| r.0 == "Анизотропия"),
                            "phase control clipped: {dock}/{dpi}"
                        );
                    }
                    let p = labels
                        .iter()
                        .find(|r| r.0 == label)
                        .unwrap_or_else(|| panic!("{label:?}: {labels:?}"))
                        .1;
                    draw(w, s, vec![Event::PointerMoved(p)]);
                    for pressed in [true, false] {
                        draw(
                            w,
                            s,
                            vec![Event::PointerButton {
                                pos: p,
                                button: PointerButton::Primary,
                                pressed,
                                modifiers: Modifiers::NONE,
                            }],
                        );
                    }
                    draw(w, s, vec![]);
                };
                click(&mut world, &mut session, "Туман");
                use graphon_render::snapshot::FogNoiseMode;
                let mask = world.fog_noise.as_ref().map(|n| n.key);
                for (label, mode) in [
                    ("3D", FogNoiseMode::Volume3d),
                    ("3D × PNG", FogNoiseMode::Masked3d),
                    ("Авто", FogNoiseMode::Auto),
                ] {
                    click(&mut world, &mut session, label);
                    assert_eq!(world.fog.noise_mode, mode, "{dock}/{dpi}");
                    assert_eq!(world.fog_noise.as_ref().map(|n| n.key), mask);
                }
                for (name, expected) in [
                    ("Local Fog", (true, false)),
                    ("Global Fog", (false, false)),
                    ("Local Fog", (false, true)),
                    ("Global Fog", (true, true)),
                ] {
                    click(&mut world, &mut session, name);
                    assert_eq!(
                        (world.fog_enabled, world.local_fog_enabled),
                        expected,
                        "{dock}/{dpi}"
                    );
                }
                session.undo(&mut world);
                assert_eq!((world.fog_enabled, world.local_fog_enabled), (false, true));
                session.undo(&mut world);
                session.undo(&mut world);
                assert_eq!(world.fog_authored.global_enabled, None);
                world.playing = true;
                click(&mut world, &mut session, "Global Fog");
                assert!(world.fog_enabled);
                world.playing = false;
                session.sequence_editor.preview = true;
                click(&mut world, &mut session, "Local Fog");
                assert!(!world.local_fog_enabled);
            }
        }
    }
}
