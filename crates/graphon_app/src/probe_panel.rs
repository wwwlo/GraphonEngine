//! Секция «Объём проб» узла «Мир» (APV этап 2, мультивольюмы): список
//! именованных объёмов световых проб сцены, у каждого — своя сетка,
//! параметры бейка и запечённый .gepv. Переехала из удалённого окна
//! «Пробы света» (по прецеденту этапа 39: «Освещение»/«Звук» — один якорь
//! «Мир» в «Иерархии» вместо отдельных окон).
//!
//! Записи живут в сцене (settings .ges, `world.probe_volumes`; дефолт бейка
//! в файл не пишется). «Запечь» собирает треугольники всей включённой
//! непрозрачной статики с альбедо/эмиссивом и запускает GPU-трассировку В
//! ОТДЕЛЬНОМ ПОТОКЕ (probes/bake.rs, ленивое headless-устройство — рендерный
//! поток своим не делится): UI жив, секция показывает «Запекание… i/N
//! кирпичей», по завершении пишет `assets/probes/<сцена>__<имя>.gepv` и
//! привязывает его к записи вольюма. Рантайм: режим GI «объём проб»
//! (G/GRAPHON_GI_MODE=probevolume) — gi_trace сэмплит объёмы (перекрытия
//! блендятся кроссфейдом, shaders/probes.wgsl), при выключенном GI
//! свет-пасс берёт из них ambient.

use crate::editor::EditorSession;
use crate::world::probe_volume::ProbeVolumeRuntime;
use crate::world::World;

/// Тело секции «Объём проб» инспектора узла «Мир». pub: смоук-бин рисует
/// секцию вне редактора.
pub fn probe_section_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    // Снимок «до» на кадр правки: undo одной командой на цепочку (как SSAO).
    // Само запекание не undoable — пишет файл .gepv.
    let before = world.probe_volume_entries();
    let mut dirty = false;

    // Бейк идёт в потоке (этап 4): забираем завершённый результат на кадре.
    // Точка здесь, а не в frame.rs: писать .gepv и привязывать к вольюму
    // должен тот, у кого &mut World. Если секция не рисуется (выбрали
    // другой узел), результат ждёт её — на практике бейк смотрят из этой
    // секции.
    apply_finished_bake(world, session);

    // Шапка списка: выбор вольюма + добавить/удалить.
    if world.probe_volumes.is_empty() {
        ui.label("Объёмы не созданы — запечённого GI нет.");
        if ui
            .button("Создать объём по габаритам статики")
            .on_hover_text("Бокс вокруг всей включённой геометрии сцены, запас 2 м по краям")
            .clicked()
        {
            world.probe_volumes.push(new_volume(world));
            session.probe_selected = world.probe_volumes.len() - 1;
            dirty = true;
        }
    } else {
        if session.probe_selected >= world.probe_volumes.len() {
            session.probe_selected = world.probe_volumes.len() - 1;
        }
        let selected = session.probe_selected.min(world.probe_volumes.len() - 1);
        let names: Vec<String> = world.probe_volumes.iter().map(|v| v.name.clone()).collect();
        let current = names.get(selected).cloned().unwrap_or_default();
        ui.horizontal(|ui| {
            ui.label("Объём");
            egui::ComboBox::from_id_salt("probe_volume_pick")
                .width(140.0)
                .selected_text(clip_middle(&current, 24))
                .show_ui(ui, |ui| {
                    for (i, name) in names.iter().enumerate() {
                        ui.selectable_value(&mut session.probe_selected, i, name);
                    }
                });
            let can_add =
                world.probe_volumes.len() < graphon_render::probe::MAX_PROBE_TABLE_ENTRIES;
            if ui
                .add_enabled(can_add, egui::Button::new("＋"))
                .on_hover_text("Добавить объём (автобокс по габаритам статики)")
                .clicked()
            {
                world.probe_volumes.push(new_volume(world));
                session.probe_selected = world.probe_volumes.len() - 1;
                dirty = true;
            }
            if ui
                .button("✕")
                .on_hover_text(
                    "Удалить выбранный объём: отвязка undoable, запечённый .gepv остаётся на диске",
                )
                .clicked()
            {
                world.probe_volumes.remove(selected);
                session.probe_selected = session.probe_selected.min(world.probe_volumes.len());
                dirty = true;
            }
        });
    }

    // Контролы выбранного вольюма.
    if session.probe_selected < world.probe_volumes.len() {
        let index = session.probe_selected;

        // Имя: подпись вольюма и часть имени файла при запекании.
        let mut name = world.probe_volumes[index].name.clone();
        ui.horizontal(|ui| {
            ui.label("Имя");
            ui.add(egui::TextEdit::singleline(&mut name).desired_width(140.0))
                .on_hover_text(
                    "Подпись вольюма; при запекании файл называется probes/<сцена>__<имя>.gepv",
                );
        });
        if name != world.probe_volumes[index].name {
            world.probe_volumes[index].name = name;
            dirty = true;
        }

        // Статус привязки + статистика запечённых кирпичей (этап 3:
        // адаптивные брики — базовая сетка + вставки уточнения).
        match &world.probe_volumes[index].rel {
            Some(rel) => {
                ui.horizontal(|ui| {
                    ui.label("Привязан:");
                    ui.monospace(clip_middle(rel, 40));
                });
            }
            None => {
                ui.label("Не привязан — запекание создаст и привяжет .gepv.");
            }
        }
        let bricks = &world.probe_volumes[index].bricks;
        if !bricks.is_empty() {
            let probes: usize = bricks.iter().map(|b| b.probe_count()).sum();
            let valid: usize = bricks
                .iter()
                .map(|b| b.valid.iter().filter(|&&v| v).count())
                .sum();
            ui.label(format!(
                "Кирпичей: {}   Проб: {}   Валидных: {}",
                bricks.len(),
                probes,
                valid
            ));
        }
        ui.add_space(4.0);

        // Геометрия сетки.
        ui.label("Сетка проб (мировой бокс)");
        let mut volume = world.probe_volumes[index].volume;
        vec3_row(ui, "Центр", &mut volume.center, 0.1, -1000.0..=1000.0, "м");
        vec3_row(ui, "Размер", &mut volume.size, 0.1, 0.5..=1000.0, "м");
        res_row(ui, "Разрешение", &mut volume.resolution, 2..=64);
        if volume != world.probe_volumes[index].volume {
            world.probe_volumes[index].volume = volume;
            dirty = true;
        }
        ui.add_space(4.0);

        // Плотность адаптивной сетки (этап 4): множитель вольюма + ручные
        // adjustment/exclusion-боксы — вход планировщика кирпичей (счётчики
        // ячеек ×mul, пороги не меняются); сэмплинг их не видит. Действуют
        // при включённой «Адаптивной сетке», равномерный бейк их игнорит.
        let mut density = world.probe_volumes[index].density;
        ui.horizontal(|ui| {
            ui.label("Плотность");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add(egui::DragValue::new(&mut density).speed(0.05).range(0.01..=4.0));
            });
        })
        .response
        .on_hover_text(
            "Множитель счётчиков плотности: > 1 — больше вставок /2 (/4), < 1 — реже; 1 — авто-пороги (4/24 триса на ячейку)",
        );
        let mut boxes = world.probe_volumes[index].density_boxes.clone();
        ui.horizontal(|ui| {
            ui.label("Боксы плотности");
            if ui
                .button("＋")
                .on_hover_text(
                    "Добавить бокс: множитель > 1 — плотнее, 0…1 — реже, 0 — без вставок (exclusion); вложенные: действует самый внутренний",
                )
                .clicked()
            {
                // Дефолт — куб 4×4×4 в центре сетки, уплотнение ×2.
                let c = glam::Vec3::from_array(world.probe_volumes[index].volume.center);
                boxes.push(crate::scene::ProbeDensityBox {
                    min: (c - glam::Vec3::splat(2.0)).to_array(),
                    max: (c + glam::Vec3::splat(2.0)).to_array(),
                    mul: 2.0,
                });
            }
        });
        if boxes.is_empty() {
            ui.label(
                egui::RichText::new("Нет боксов — плотность из геометрии.")
                    .small()
                    .weak(),
            );
        }
        let mut remove = None;
        for (bi, b) in boxes.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.label(format!("Бокс {}", bi + 1));
                if ui.button("✕").on_hover_text("Удалить бокс").clicked() {
                    remove = Some(bi);
                }
            });
            vec3_row(ui, "Мин", &mut b.min, 0.1, -1000.0..=1000.0, "м");
            vec3_row(ui, "Макс", &mut b.max, 0.1, -1000.0..=1000.0, "м");
            ui.horizontal(|ui| {
                ui.label("Множ");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add(
                        egui::DragValue::new(&mut b.mul)
                            .speed(0.05)
                            .range(0.0..=8.0),
                    );
                });
            })
            .response
            .on_hover_text("0 — exclusion (вставок нет; базовая сетка бокс всё равно покрывает)");
        }
        if let Some(bi) = remove {
            boxes.remove(bi);
        }
        if density != world.probe_volumes[index].density {
            world.probe_volumes[index].density = density;
            dirty = true;
        }
        if boxes != world.probe_volumes[index].density_boxes {
            world.probe_volumes[index].density_boxes = boxes;
            dirty = true;
        }
        ui.add_space(4.0);

        // Параметры бейка выбранного вольюма (в запись, .ges не пишет дефолт).
        let mut cfg = world.probe_volumes[index].bake;
        ui.label("Запекание");
        param_row(
            ui,
            "Лучей на пробу",
            &mut cfg.rays_per_probe,
            1.0,
            8.0..=512.0,
            "",
        );
        ui.checkbox(&mut cfg.bounce, "Отскок непрямого света (1 bounce)")
            .on_hover_text("Второй луч с точки попадания: цветовая подсветка интерьеров; без него — прямой свет + небо");
        ui.checkbox(&mut cfg.adaptive, "Адаптивная сетка (брики)")
            .on_hover_text("Базовая сетка + вставки с шагом /2 (/4 в плотной геометрии); выкл — равномерная сетка (как этап 1)");
        if cfg != world.probe_volumes[index].bake {
            world.probe_volumes[index].bake = cfg;
            dirty = true;
        }
        ui.label(
            egui::RichText::new(
                "Источник: вся включённая непрозрачная статика; альбедо материалов (без текстур).",
            )
            .small()
            .weak(),
        );

        // Запекание выбранного вольюма. Идёт в потоке (этап 4): пока
        // активен — прогресс вместо кнопки, второй бейк не запустить.
        if let Some(job) = &session.probe_bake {
            let done = job.progress.done.load(std::sync::atomic::Ordering::SeqCst);
            let total = job.progress.total.load(std::sync::atomic::Ordering::SeqCst);
            ui.label(format!(
                "⏳ Запекание «{}»: {done}/{total} кирпичей…",
                job.name
            ));
        } else {
            let bake = ui
                .button("🔥 Запечь")
                .on_hover_text("Перезаписать .gepv и привязать к сцене");
            if bake.clicked() {
                bake_now(world, session, index);
            }
        }

        // Результат последнего запекания этого вольюма.
        if let Some(result) = session
            .probe_last_bake
            .get(&world.probe_volumes[index].name)
        {
            ui.add_space(4.0);
            match result {
                Ok(stats) => {
                    ui.label(format!(
                        "Кирпичей: {}   Проб: {}   Валидных: {}   Треугольников: {}",
                        stats.bricks, stats.probes, stats.valid, stats.tris
                    ));
                    ui.label(format!("Время: {} мс", stats.millis));
                }
                Err(e) => {
                    ui.colored_label(egui::Color32::LIGHT_RED, format!("Ошибка: {e}"));
                }
            }
        }
    }
    ui.add_space(4.0);
    ui.label(
        egui::RichText::new(
            "Режим GI: клавиша G (цикл) или GRAPHON_GI_MODE=probevolume. При выключенном GI ambient берётся из проб; перекрытия вольюмов блендятся кроссфейдом.",
        )
        .small()
        .weak(),
    );
    if dirty {
        world.touch();
        session.push_probe_volume(before, world.probe_volume_entries());
    }
}

/// Короткая подпись для комбо/моноширинных строк (ловушка №2a
/// egui-layout-guard: широкий ComboBox в ScrollArea раздувает окно) —
/// середина-эллипсис, полный текст остаётся в выпадающем списке/тултипе.
fn clip_middle(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    let head = max_chars * 2 / 3;
    let tail = max_chars - head;
    let head_s: String = s.chars().take(head).collect();
    let tail_s: String = s.chars().skip(count - tail).collect();
    format!("{head_s}…{tail_s}")
}

/// Новый вольюм списка: автобокс по статике, уникальное имя «Объём N».
pub(crate) fn new_volume(world: &World) -> ProbeVolumeRuntime {
    let volume = auto_volume(world);
    let mut n = world.probe_volumes.len() + 1;
    let name = loop {
        let candidate = format!("Объём {n}");
        if !world.probe_volumes.iter().any(|v| v.name == candidate) {
            break candidate;
        }
        n += 1;
    };
    ProbeVolumeRuntime {
        name,
        volume,
        bake: Default::default(),
        density: 1.0,
        density_boxes: Vec::new(),
        bricks: Vec::new(),
        rel: None,
    }
}

fn vec3_row(
    ui: &mut egui::Ui,
    label: &str,
    v: &mut [f32; 3],
    speed: f32,
    range: std::ops::RangeInclusive<f32>,
    suffix: &str,
) {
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

/// Запекание вольюма `index`: сбор сцены → GPU-бейк → запись
/// `probes/<сцена>__<имя>.gepv` → привязка к записи. Результат — в сессию
/// по имени вольюма (статистика или ошибка).
/// Запуск запекания в потоке (этап 4): мир недоступен из потока — копии
/// параметров и суп статики делаем до спавна. Результат (кирпичи/ошибка)
/// кладём в ячейку job'а; секция забирает его на ближайшем кадре, пишет
/// .gepv и привязывает к вольюму. UI не блокируется — минутный бейк
/// сопровождается строкой прогресса, а не «висюком».
fn bake_now(world: &mut World, session: &mut EditorSession, index: usize) {
    if session.probe_bake.is_some() {
        return; // одновременно — один бейк (кнопка выключена, страховка).
    }
    let Some(runtime) = world.probe_volumes.get(index) else {
        return;
    };
    let volume = runtime.volume;
    let config = runtime.bake;
    let name = runtime.name.clone();
    let density = runtime.density;
    let density_boxes = runtime.density_boxes.clone();
    let (tris, albedos, emissives) = world.collect_render_triangles();
    let mut env = bake_env(world);
    let (apv_sky_tx, apv_sky_rx) =
        std::sync::mpsc::channel::<Result<crate::probes::bake::ProbeSkyFrame, String>>();
    let progress = crate::probes::BakeProgress::default();
    let result = std::sync::Arc::new(std::sync::Mutex::new(None));
    let result_t = result.clone();
    let progress_t = progress.clone();
    std::thread::Builder::new()
        .name("probe-bake".into())
        .spawn(move || {
            let outcome = (|| {
                // No GPU readback of the sky through the UI thread; this
                // worker only starts once the frame containing the click has
                // submitted and the render thread has frozen its sky source.
                let sky = apv_sky_rx
                    .recv()
                    .map_err(|_| "Кадр запекания не был отправлен на GPU".to_string())??;
                env.sampled_sky = sky.sampled;
                env.sky_optics = sky.optics;
                if sky.override_sun {
                    env.sun = sky.sun;
                }
                crate::probes::bake(
                    &sky.device,
                    &sky.queue,
                    &tris,
                    &albedos,
                    &emissives,
                    &env,
                    &volume,
                    &config,
                    density,
                    &density_boxes,
                    Some(&progress_t),
                )
            })();
            *result_t.lock().expect("probe-bake result") = Some(outcome);
        })
        .expect("спавн потока бейка проб");
    session.probe_bake = Some(crate::probes::ProbeBakeJob {
        sky_request: Some(apv_sky_tx),
        scene_serial: world.scene_serial,
        registry_generation: session.scene_registry_generation,
        name,
        index,
        rays_per_probe: config.rays_per_probe,
        bounce: config.bounce,
        progress,
        result,
    });
}

/// Забор завершённого бейка (этап 4): пишем .gepv, привязываем к вольюму,
/// статистику/ошибку — в probe_last_bake (показ под кнопкой, как раньше).
/// Бейк не undoable (пишет файл) — конвенция этапа 1.
fn apply_finished_bake(world: &mut World, session: &mut EditorSession) {
    let finished = session
        .probe_bake
        .as_ref()
        .map(|j| j.result.lock().map(|r| r.is_some()).unwrap_or(false))
        .unwrap_or(false);
    if !finished {
        return;
    }
    let job = session.probe_bake.take().expect("job проверен выше");
    let outcome = job.result.lock().expect("probe-bake result").take();
    let Some(outcome) = outcome else { return };
    let name = job.name.clone();
    let result = match outcome {
        Ok((bricks, stats)) => (|| {
            if job.scene_serial != world.scene_serial
                || job.registry_generation != session.scene_registry_generation
                || world
                    .probe_volumes
                    .get(job.index)
                    .is_none_or(|v| v.name != job.name)
            {
                return Err("Сцена или объём изменились: результат запекания не записан".into());
            }
            // Параметры, которыми пекли (за время бейка конфиг могли
            // изменить) — .gepv несёт их в метаданных.
            let cfg = crate::probes::ProbeBakeConfig {
                rays_per_probe: job.rays_per_probe,
                bounce: job.bounce,
                adaptive: true,
            };
            let rel = write_probe_asset(world, &job.name, &bricks, &cfg)?;
            world.set_probe_volume(job.index, bricks, rel);
            Ok(stats)
        })(),
        Err(e) => Err(e),
    };
    session.probe_last_bake.insert(name, result);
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
    crate::probes::BakeEnv {
        sun,
        lights,
        ..Default::default()
    }
}

/// Запись .gepv в assets/probes/<сцена>__<имя вольюма>.gepv (перезапись
/// при повторе с тем же именем). Формат v2: список кирпичей (базовая
/// сетка + вставки уточнения).
fn write_probe_asset(
    world: &World,
    volume_name: &str,
    bricks: &[graphon_render::probe::ProbeVolumeData],
    config: &crate::probes::ProbeBakeConfig,
) -> Result<String, String> {
    use crate::asset_ids::{ensure_uid, MetaKind};
    let root = std::path::Path::new(crate::asset_ids::ASSETS_ROOT);
    let dir = root.join("probes");
    std::fs::create_dir_all(&dir).map_err(|e| format!("probes/: {e}"))?;
    let stem = sanitize_stem(&world.scene_name);
    let vol = sanitize_stem(volume_name);
    let rel = format!("probes/{stem}__{vol}.gepv");
    let asset =
        crate::probes::ProbeVolumeAsset::to_asset(bricks, config.rays_per_probe, config.bounce);
    let text = asset
        .to_gepv_string()
        .map_err(|e| format!("сериализация: {e}"))?;
    std::fs::write(root.join(&rel), text).map_err(|e| format!("{rel}: {e}"))?;
    ensure_uid(root.join(&rel).as_path(), MetaKind::LightProbeVolume)
        .ok_or_else(|| format!("{rel}: не удалось записать .meta"))?;
    Ok(rel)
}

/// Имя для имени файла: буквы/цифры/-/_, остальное — '_', кап 32.
pub(crate) fn sanitize_stem(s: &str) -> String {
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
    /// состояния списка (пусто — кнопка создания; с вольюмом — выбор,
    /// сетка, бейк). Опорные подписи — снизу сгиба (бейк и подсказка).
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
        // Пустой список: кнопка создания + подсказка режима (низ секции).
        for needle in [
            "Объёмы не созданы",
            "Создать объём по габаритам статики",
            "Режим GI",
        ] {
            let texts = run(&mut world, &mut session);
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "пустой список: «{needle}» пропал: {texts:?}"
            );
        }
        // С вольюмом: выбор, сетка, плотность, параметры бейка, кнопка.
        world.probe_volumes.push(ProbeVolumeRuntime {
            name: "Терраин".to_string(),
            volume: crate::scene::SceneProbeVolume::default(),
            bake: Default::default(),
            density: 1.0,
            density_boxes: vec![crate::scene::ProbeDensityBox {
                min: [-2.0, -0.5, -2.0],
                max: [2.0, 3.5, 2.0],
                mul: 2.0,
            }],
            bricks: Vec::new(),
            rel: None,
        });
        session.probe_selected = 0;
        for needle in [
            "Сетка проб",
            "Разрешение",
            "Плотность",
            "Боксы плотности",
            "Множ",
            "Лучей на пробу",
            "Отскок непрямого света",
            "Адаптивная сетка",
            "Запечь",
        ] {
            let texts = run(&mut world, &mut session);
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "с вольюмом: «{needle}» пропал: {texts:?}"
            );
        }
        // Тело в ПЛАВАЮЩЕМ окне (оба варианта по egui-layout-guard):
        // первый кадр — sizing-пасс egui, проверяем второй. Опорные
        // подписи — хвост секции (боксы плотности + запекание).
        let ctx = egui::Context::default();
        let mut run_float = |world: &mut World, session: &mut EditorSession| -> Vec<String> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::Window::new("Мир").show(ctx, |ui| {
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
        let _warmup = run_float(&mut world, &mut session);
        let texts = run_float(&mut world, &mut session);
        for needle in ["Плотность", "Боксы плотности", "Множ", "Запечь"]
        {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "плавающее окно: «{needle}» пропал: {texts:?}"
            );
        }
        // Бейк в потоке (этап 4): индикатор прогресса вместо кнопки; затем
        // завершение с ошибкой — текст уходит в probe_last_bake и рисуется
        // под кнопкой (Ok-ветка писала бы .gepv — в страже не делаем).
        let job = |done: usize,
                   total: usize,
                   result: Option<
            Result<
                (
                    Vec<graphon_render::probe::ProbeVolumeData>,
                    crate::probes::ProbeBakeStats,
                ),
                String,
            >,
        >| {
            let progress = crate::probes::BakeProgress::default();
            progress
                .done
                .store(done, std::sync::atomic::Ordering::SeqCst);
            progress
                .total
                .store(total, std::sync::atomic::Ordering::SeqCst);
            crate::probes::ProbeBakeJob {
                sky_request: None,
                scene_serial: 0,
                registry_generation: 0,
                name: "Терраин".to_string(),
                index: 0,
                rays_per_probe: 128,
                bounce: true,
                progress,
                result: std::sync::Arc::new(std::sync::Mutex::new(result)),
            }
        };
        session.probe_bake = Some(job(2, 23, None));
        for needle in ["Запекание", "кирпичей"] {
            let texts = run(&mut world, &mut session);
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "бейк идёт: «{needle}» пропал: {texts:?}"
            );
        }
        session.probe_bake = Some(job(23, 23, Some(Err("тестовый сбой".to_string()))));
        for needle in ["Ошибка", "тестовый сбой"] {
            let texts = run(&mut world, &mut session);
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "бейк завершился: «{needle}» пропал: {texts:?}"
            );
        }
        session.probe_bake = None;
    }
}
