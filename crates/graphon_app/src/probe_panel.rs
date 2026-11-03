//! Секция «Объём проб» узла «Мир» (APV этап 1): запекание объёма световых
//! проб сцены (.gepv). Переехала из удалённого окна «Пробы света» (по
//! прецеденту этапа 39: «Освещение»/«Звук» — один якорь «Мир» в «Иерархии»
//! вместо отдельных окон).
//!
//! Геометрия сетки (мировой бокс + разрешение) и параметры бейка (лучи/
//! пробу, отскок) живут в сцене (settings .ges, `world.probe_volume` /
//! `world.probe_bake`; дефолт бейка в файл не пишется). «Запечь» собирает
//! треугольники всей включённой непрозрачной статики с альбедо/эмиссивом,
//! запускает GPU-трассировку (probes/bake.rs, отдельное ленивое headless-
//! устройство — рендерный поток своим не делится), пишет
//! `assets/probes/<сцена>.gepv` и привязывает его к сцене (probe_volume_rel
//! в .ges). Рантайм: режим GI «объём проб» (G/GRAPHON_GI_MODE=probevolume) —
//! gi_trace сэмплит запечённый объём, при выключенном GI свет-пасс берёт
//! из него ambient.

use crate::editor::EditorSession;
use crate::world::World;

/// Тело секции «Объём проб» инспектора узла «Мир». pub: смоук-бин рисует
/// секцию вне редактора.
pub fn probe_section_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    // Снимок «до» на кадр правки: undo одной командой на цепочку (как SSAO).
    // Само запекание не undoable — пишет файл .gepv.
    let vol_before = world.probe_volume;
    let bake_before = world.probe_bake;
    let mut dirty = false;

    // Статус привязки.
    match &world.probe_volume_rel {
        Some(rel) => {
            ui.horizontal(|ui| {
                ui.label("Объём:");
                ui.monospace(rel);
            });
        }
        None => {
            ui.label("Объём не привязан — запекание создаст и привяжет .gepv.");
        }
    }
    if let Some(data) = &world.probe_data {
        let valid = data.valid.iter().filter(|&&v| v).count();
        ui.label(format!(
            "Проб: {}   Валидных: {}   Сетка: {}×{}×{}",
            data.probe_count(),
            valid,
            data.dims[0],
            data.dims[1],
            data.dims[2]
        ));
    }
    ui.add_space(4.0);

    // Геометрия сетки: None — кнопка создания (автобокс по статике).
    let mut volume = world.probe_volume;
    match &mut volume {
        Some(v) => {
            ui.label("Сетка проб (мировой бокс)");
            vec3_row(ui, "Центр", &mut v.center, 0.1, -1000.0..=1000.0, "м");
            vec3_row(ui, "Размер", &mut v.size, 0.1, 0.5..=1000.0, "м");
            res_row(ui, "Разрешение", &mut v.resolution, 2..=64);
        }
        None => {
            ui.label("Объём не создан — сетка нечего запекать.");
            if ui
                .button("Создать объём по габаритам статики")
                .on_hover_text("Бокс вокруг всей включённой геометрии сцены, запас 2 м по краям")
                .clicked()
            {
                volume = Some(auto_volume(world));
            }
        }
    }
    if volume != world.probe_volume {
        world.probe_volume = volume;
        dirty = true;
    }
    ui.add_space(4.0);

    // Параметры бейка (настройка сцены: .ges settings.probe_bake).
    let mut cfg = world.probe_bake;
    ui.label("Запекание");
    param_row(
        ui,
        "Лучей на пробу",
        &mut cfg.rays_per_probe,
        1.0,
        32.0..=512.0,
        "",
    );
    ui.checkbox(&mut cfg.bounce, "Отскок непрямого света (1 bounce)")
        .on_hover_text("Второй луч с точки попадания: цветовая подсветка интерьеров; без него — прямой свет + небо");
    if cfg != world.probe_bake {
        world.probe_bake = cfg;
        dirty = true;
    }
    ui.label(
        egui::RichText::new("Источник: вся включённая непрозрачная статика; альбедо материалов (без текстур).")
            .small()
            .weak(),
    );
    if dirty {
        world.touch();
        session.push_probe_volume(vol_before, world.probe_volume, bake_before, world.probe_bake);
    }

    // Запекание.
    let can_bake = world.probe_volume.is_some();
    let bake = ui
        .add_enabled(can_bake, egui::Button::new("🔥 Запечь"))
        .on_hover_text("Перезаписать .gepv и привязать к сцене");
    if bake.clicked() {
        bake_now(world, session);
    }
    if !can_bake {
        ui.label(
            egui::RichText::new("Сначала создайте объём сетки.")
                .small()
                .weak(),
        );
    }

    // Результат последнего запекания.
    if let Some(result) = &session.probe_last_bake {
        ui.add_space(4.0);
        match result {
            Ok(stats) => {
                ui.label(format!(
                    "Проб: {}   Валидных: {}   Треугольников: {}",
                    stats.probes, stats.valid, stats.tris
                ));
                ui.label(format!("Время: {} мс", stats.millis));
            }
            Err(e) => {
                ui.colored_label(egui::Color32::LIGHT_RED, format!("Ошибка: {e}"));
            }
        }
    }
    ui.add_space(4.0);
    ui.label(
        egui::RichText::new(
            "Режим GI: клавиша G (цикл) или GRAPHON_GI_MODE=probevolume. При выключенном GI ambient берётся из проб.",
        )
        .small()
        .weak(),
    );
}

fn vec3_row(ui: &mut egui::Ui, label: &str, v: &mut [f32; 3], speed: f32, range: std::ops::RangeInclusive<f32>, suffix: &str) {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(suffix);
            for c in v.iter_mut() {
                ui.add(egui::DragValue::new(c).speed(speed).range(range.clone()));
            }
        });
    });
}

fn res_row(ui: &mut egui::Ui, label: &str, r: &mut [u32; 3], range: std::ops::RangeInclusive<u32>) {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            for c in r.iter_mut() {
                ui.add(egui::DragValue::new(c).speed(1).range(range.clone()));
            }
        });
    });
}

fn param_row(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut u32,
    speed: f32,
    range: std::ops::RangeInclusive<f32>,
    suffix: &str,
) {
    let mut v = *value as f32;
    ui.horizontal(|ui| {
        ui.label(label);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(suffix);
            ui.add(egui::DragValue::new(&mut v).speed(speed).range(range));
        });
    });
    *value = v.round().clamp(32.0, 512.0) as u32;
}

/// Автобокс сетки: границы всей включённой статики + запас 2 м по краям.
fn auto_volume(world: &World) -> crate::scene::SceneProbeVolume {
    let (tris, _, _) = world.collect_render_triangles();
    let mut min = glam::Vec3::splat(f32::INFINITY);
    let mut max = glam::Vec3::splat(f32::NEG_INFINITY);
    for tri in &tris {
        for v in tri {
            min = min.min(*v);
            max = max.max(*v);
        }
    }
    if !min.is_finite() {
        return crate::scene::SceneProbeVolume::default();
    }
    let pad = 2.0f32;
    let size = (max - min) + glam::Vec3::splat(pad * 2.0);
    crate::scene::SceneProbeVolume {
        center: ((min + max) * 0.5).to_array(),
        size: size.max(glam::Vec3::splat(4.0)).to_array(),
        resolution: [16, 8, 16],
    }
}

/// Запекание: сбор сцены → GPU-бейк → запись `probes/<сцена>.gepv` →
/// привязка к миру. Результат — в сессию (статистика или ошибка).
fn bake_now(world: &mut World, session: &mut EditorSession) {
    let Some(volume) = world.probe_volume else {
        session.probe_last_bake = Some(Err("объём сетки не создан".to_string()));
        return;
    };
    let (tris, albedos, emissives) = world.collect_render_triangles();
    let env = bake_env(world);
    let result = (|| {
        let (device, queue) = crate::probes::bake_device()?;
        let (data, stats) = crate::probes::bake(
            device,
            queue,
            &tris,
            &albedos,
            &emissives,
            &env,
            &volume,
            &world.probe_bake,
        )?;
        let rel = write_probe_asset(world, &data, &world.probe_bake)?;
        world.set_probe_volume(data, rel);
        Ok(stats)
    })();
    session.probe_last_bake = Some(result);
}

/// Световая среда бейка: солнце мира + точечные (мировые позиции,
/// цвет × интенсивность × дыхание).
fn bake_env(world: &World) -> crate::probes::BakeEnv {
    let sun = (world.sun.intensity > 0.0).then(|| {
        (
            world.sun.dir_to_light.to_array(),
            (world.sun.color * world.sun.intensity).to_array(),
        )
    });
    let lights = world
        .lights
        .iter()
        .map(|l| crate::probes::BakeLight {
            pos: l.transform.transform_point3(glam::Vec3::ZERO).to_array(),
            radius: l.radius,
            color: (l.color * l.intensity * l.pulse).to_array(),
        })
        .collect();
    crate::probes::BakeEnv { sun, lights }
}

/// Запись .gepv в assets/probes/<сцена>.gepv (перезапись при повторе).
fn write_probe_asset(
    world: &World,
    data: &graphon_render::probe::ProbeVolumeData,
    config: &crate::probes::ProbeBakeConfig,
) -> Result<String, String> {
    use crate::asset_ids::{ensure_uid, MetaKind};
    let root = std::path::Path::new(crate::asset_ids::ASSETS_ROOT);
    let dir = root.join("probes");
    std::fs::create_dir_all(&dir).map_err(|e| format!("probes/: {e}"))?;
    let stem = sanitize_stem(&world.scene_name);
    let rel = format!("probes/{stem}.gepv");
    let asset = crate::probes::ProbeVolumeAsset::to_asset(
        data,
        config.rays_per_probe,
        config.bounce,
    );
    let text = asset
        .to_gepv_string()
        .map_err(|e| format!("сериализация: {e}"))?;
    std::fs::write(root.join(&rel), text).map_err(|e| format!("{rel}: {e}"))?;
    ensure_uid(root.join(&rel).as_path(), MetaKind::LightProbeVolume)
        .ok_or_else(|| format!("{rel}: не удалось записать .meta"))?;
    Ok(rel)
}

/// Имя сцены для имени файла: буквы/цифры/-/_, остальное — '_', кап 32.
fn sanitize_stem(s: &str) -> String {
    let stem: String = s
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(32)
        .collect();
    if stem.is_empty() {
        "scene".to_string()
    } else {
        stem
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Страж видимости секции (egui-layout-guard): тело рисует оба
    /// состояния объёма (None — кнопка создания; Some — сетка + бейк).
    /// Опорные подписи — снизу сгиба (параметры бейка и кнопка).
    #[test]
    fn probe_section_visible_headless() {
        let mut session = crate::editor::test_session();
        let mut world = World::from_scene(&crate::scene::SceneData::empty());
        let ctx = egui::Context::default();
        let run = |world: &mut World, session: &mut EditorSession| -> Vec<String> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    probe_section_ui(ui, world, session);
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
        };
        // Без объёма: кнопка создания + параметры бейка.
        for needle in [
            "Создать объём по габаритам статики",
            "Лучей на пробу",
            "Отскок непрямого света",
        ] {
            let texts = run(&mut world, &mut session);
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "без объёма: «{needle}» пропал: {texts:?}"
            );
        }
        // С объёмом: сетка и кнопка бейка.
        world.probe_volume = Some(crate::scene::SceneProbeVolume::default());
        for needle in ["Сетка проб", "Разрешение", "Запечь"] {
            let texts = run(&mut world, &mut session);
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "с объёмом: «{needle}» пропал: {texts:?}"
            );
        }
    }
}
