//! VehicleConfig authoring in the ordinary object Inspector.
//! Same graph can be assigned to any chassis; selection is a per-entity
//! scene script_params override, while physical tuning lives in the .gevc.
use super::*;
use graphon_behavior::model::{BgParamValue, BgValue};
use graphon_behavior::vehicle_config::VehicleConfig;
use std::path::{Component, Path, PathBuf};

const WHEELS: [&str; 4] = ["wheel_lf", "wheel_rf", "wheel_lr", "wheel_rr"];
const VEHICLE_VAR: &str = "vehicle_config";

#[derive(Clone)]
struct VehicleDraft {
    path: String,
    config: VehicleConfig,
    dirty: bool,
    message: String,
}

/// Only objects using the controller or tagged vehicle expose this section.
pub(crate) fn vehicle_config_ref(world: &World, obj: &WorldObject) -> Option<String> {
    let graph = obj
        .behavior_graph
        .iter()
        .filter_map(|uid| world.behavior_graphs.get(uid))
        .find(|graph| {
            graph
                .nodes
                .iter()
                .any(|node| node.kind == "vehicle-controller")
        });
    if graph.is_none() && !obj.tags.iter().any(|tag| tag == "vehicle") {
        return None;
    }
    let from_graph = graph.and_then(|graph| {
        graph
            .vars
            .iter()
            .find(|var| var.name == VEHICLE_VAR)
            .and_then(|var| {
                if let BgValue::Str(path) = &var.value {
                    Some(path.clone())
                } else {
                    None
                }
            })
            .or_else(|| {
                graph
                    .nodes
                    .iter()
                    .find(|node| node.kind == "vehicle-controller")
                    .map(|node| node.param_str("config.asset").to_string())
            })
    });
    let overridden = obj.script_params.get(VEHICLE_VAR).and_then(|value| {
        if let BgValue::Str(path) = value {
            Some(path.clone())
        } else {
            None
        }
    });
    overridden
        .or(from_graph)
        .filter(|path| !path.is_empty())
        .or_else(|| Some("vehicle_configs/vehicle_test.gevc".into()))
}

fn asset_root() -> Option<PathBuf> {
    #[cfg(test)]
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    #[cfg(not(test))]
    let root = PathBuf::from(crate::asset_ids::ASSETS_ROOT);

    root.canonicalize().ok()
}

/// Resolve only existing .gevc files inside assets (including symlink targets).
pub(crate) fn vehicle_asset_path(rel: &str) -> Option<PathBuf> {
    let rel = Path::new(rel);
    if rel.is_absolute()
        || rel.extension()?.to_str()? != "gevc"
        || rel
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return None;
    }
    let root = asset_root()?;
    let path = root.join(rel).canonicalize().ok()?;
    path.starts_with(root).then_some(path)
}

pub(crate) fn load_vehicle_asset(rel: &str) -> Result<VehicleConfig, String> {
    let path = vehicle_asset_path(rel).ok_or("Недопустимый путь конфигурации")?;
    let source = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
    VehicleConfig::parse(&source)
}

fn wheel_positions(config: &VehicleConfig) -> Result<[[f32; 3]; 4], String> {
    let mut positions = [[0.0; 3]; 4];
    for (i, wheel) in WHEELS.iter().enumerate() {
        let name = format!("{wheel}.local_position");
        positions[i] = match config.parameters.get(&name) {
            Some(BgParamValue::Vec3(value)) => *value,
            _ => return Err(format!("Отсутствует параметр {name}")),
        };
    }
    Ok(positions)
}

fn sync_dimensions(config: &mut VehicleConfig) -> Result<(), String> {
    let positions = wheel_positions(config)?;
    config.wheelbase =
        ((positions[0][2] + positions[1][2] - positions[2][2] - positions[3][2]) * 0.5).abs();
    config.front_track = (positions[0][0] - positions[1][0]).abs();
    config.rear_track = (positions[2][0] - positions[3][0]).abs();
    Ok(())
}

fn set_dimensions(config: &mut VehicleConfig, wheelbase: f32, front_track: f32, rear_track: f32) {
    for (i, wheel) in WHEELS.iter().enumerate() {
        let key = format!("{wheel}.local_position");
        if let Some(BgParamValue::Vec3(v)) = config.parameters.get_mut(&key) {
            let sign_x = if i % 2 == 0 { -1.0 } else { 1.0 };
            v[0] = sign_x * if i < 2 { front_track } else { rear_track } * 0.5;
            v[2] = if i < 2 {
                -wheelbase * 0.5
            } else {
                wheelbase * 0.5
            };
        }
    }
    config.wheelbase = wheelbase;
    config.front_track = front_track;
    config.rear_track = rear_track;
}

fn validated_yaml(config: &VehicleConfig) -> Result<String, String> {
    config.check_wheel_geometry(wheel_positions(config)?)?;
    let read = |key: &str| match config.parameters.get(key) {
        Some(BgParamValue::F32(v)) if v.is_finite() => Ok(*v),
        _ => Err(format!("Нет числового параметра {key}")),
    };
    let idle = read("engine.idle_rpm")?;
    let peak = read("engine.peak_torque_rpm")?;
    let redline = read("engine.redline_rpm")?;
    if !(100.0 <= idle && idle + 1.0 < peak && peak + 1.0 < redline) {
        return Err("RPM: idle < torque peak < redline, разница минимум 1 RPM".into());
    }
    if read("gearbox.downshift_rpm")? >= read("gearbox.upshift_rpm")? {
        return Err("Downshift RPM должен быть ниже Upshift RPM".into());
    }
    if read("steering.min_angle_deg")? > read("steering.max_angle_deg")? {
        return Err("Скоростной угол руля больше максимального угла".into());
    }
    for wheel in WHEELS {
        for name in ["radius", "spring_rate", "damper_rate"] {
            let value = read(&format!("{wheel}.{name}"))?;
            if !value.is_finite() || (name == "radius" && value <= 0.0) || value < 0.0 {
                return Err(format!("Неверное значение {wheel}.{name}"));
            }
        }
    }
    for key in [
        "tire.peak_slip_ratio",
        "tire.peak_slip_angle",
        "gearbox.ratio_1",
        "gearbox.ratio_2",
        "gearbox.ratio_3",
        "gearbox.ratio_4",
        "gearbox.ratio_5",
        "gearbox.reverse_ratio",
        "gearbox.final_drive",
    ] {
        if read(key)? <= 0.0 {
            return Err(format!("{key} должен быть положительным"));
        }
    }
    let serialized = config.to_yaml()?;
    VehicleConfig::parse(&serialized)?;
    Ok(serialized)
}

fn write_existing(rel: &str, cfg: &VehicleConfig) -> Result<(), String> {
    let file = vehicle_asset_path(rel).ok_or("Файл .gevc не найден или за пределами assets")?;
    let source = validated_yaml(cfg)?;
    std::fs::write(file, source).map_err(|error| error.to_string())
}

fn duplicate_config(chassis: u64, cfg: &VehicleConfig) -> Result<String, String> {
    use std::io::Write;
    let root = asset_root().ok_or("Не найден каталог assets")?;
    let dir = root.join("vehicle_configs");
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let dir = dir.canonicalize().map_err(|error| error.to_string())?;
    if !dir.starts_with(root) {
        return Err("Каталог конфигов вне assets".into());
    }
    let yaml = validated_yaml(cfg)?;
    for index in 0..100u32 {
        let name = if index == 0 {
            format!("vehicle_{chassis}.gevc")
        } else {
            format!("vehicle_{chassis}_{index}.gevc")
        };
        let path = dir.join(&name);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
        {
            Ok(mut file) => {
                if let Err(error) = file.write_all(yaml.as_bytes()) {
                    return Err(error.to_string());
                }
                return Ok(format!("vehicle_configs/{name}"));
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    Err("Нет свободного имени конфигурации".into())
}

fn available_configs() -> Vec<String> {
    let Some(root) = asset_root() else {
        return Vec::new();
    };
    let mut entries: Vec<String> = std::fs::read_dir(root.join("vehicle_configs"))
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            (path.extension().is_some_and(|ext| ext == "gevc"))
                .then(|| {
                    entry
                        .file_name()
                        .to_str()
                        .map(|name| format!("vehicle_configs/{name}"))
                })
                .flatten()
        })
        .collect();
    entries.sort();
    entries
}

fn float_field(
    ui: &mut egui::Ui,
    cfg: &mut VehicleConfig,
    key: &str,
    label: &str,
    min: f32,
    max: f32,
    speed: f32,
) -> bool {
    let Some(BgParamValue::F32(mut value)) = cfg.parameters.get(key).cloned() else {
        return false;
    };
    let changed = ui
        .horizontal(|ui| {
            ui.label(label);
            ui.add(
                egui::DragValue::new(&mut value)
                    .range(min..=max)
                    .speed(speed),
            )
            .changed()
        })
        .inner;
    if changed {
        cfg.parameters.insert(key.into(), BgParamValue::F32(value));
    }
    changed
}

fn toggle_field(ui: &mut egui::Ui, cfg: &mut VehicleConfig, key: &str, label: &str) -> bool {
    let Some(BgParamValue::Bool(mut value)) = cfg.parameters.get(key).cloned() else {
        return false;
    };
    let changed = ui.checkbox(&mut value, label).changed();
    if changed {
        cfg.parameters.insert(key.into(), BgParamValue::Bool(value));
    }
    changed
}

fn vec3_field(
    ui: &mut egui::Ui,
    cfg: &mut VehicleConfig,
    key: &str,
    label: &str,
    speed: f64,
) -> bool {
    let Some(BgParamValue::Vec3(mut value)) = cfg.parameters.get(key).cloned() else {
        return false;
    };
    ui.label(label);
    let mut changed = false;
    ui.horizontal(|ui| {
        for (i, suffix) in ["X", "Y", "Z"].into_iter().enumerate() {
            ui.label(suffix);
            changed |= ui
                .add(
                    egui::DragValue::new(&mut value[i])
                        .speed(speed)
                        .range(-100.0..=100.0),
                )
                .changed();
        }
    });
    if changed {
        cfg.parameters.insert(key.into(), BgParamValue::Vec3(value));
    }
    changed
}

/// Preview the *actual* current piecewise torque model (idle/peak/redline).
fn torque_curve_ui(ui: &mut egui::Ui, cfg: &VehicleConfig) {
    let get = |key| match cfg.parameters.get(key) {
        Some(BgParamValue::F32(v)) => *v,
        _ => 0.0,
    };
    let idle = get("engine.idle_rpm").max(100.0);
    let peak = get("engine.peak_torque_rpm").max(idle + 1.0);
    let redline = get("engine.redline_rpm").max(peak + 1.0);
    let torque = get("engine.peak_torque_nm").max(0.0);
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width().max(120.0), 96.0),
        egui::Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, egui::Color32::from_gray(25));
    let coord = |rpm: f32, nm: f32| {
        egui::pos2(
            rect.left() + 8.0 + (rect.width() - 16.0) * (rpm / redline).clamp(0.0, 1.0),
            rect.bottom() - 8.0 - (rect.height() - 16.0) * (nm / torque.max(1.0)).clamp(0.0, 1.0),
        )
    };
    let samples = [
        coord(idle, 0.68 * torque),
        coord(peak, torque),
        coord((redline - 1.0).max(peak), 0.25 * torque),
        coord(redline, 0.0),
    ];
    painter.add(egui::Shape::line(
        samples.to_vec(),
        egui::Stroke::new(2.0, egui::Color32::LIGHT_GREEN),
    ));
    ui.small(format!(
        "RPM: {idle:.0} — {peak:.0} — {redline:.0}; момент: {torque:.1} Н·м"
    ));
}

fn config_fields(ui: &mut egui::Ui, cfg: &mut VehicleConfig) -> bool {
    let mut dirty = false;
    egui::CollapsingHeader::new("Кузов / база / колея")
        .default_open(true)
        .show(ui, |ui| {
            dirty |= ui
                .add(
                    egui::DragValue::new(&mut cfg.mass_kg)
                        .speed(0.25)
                        .range(1.0..=100_000.0)
                        .prefix("Масса, кг "),
                )
                .changed();
            let mut dims = [cfg.wheelbase, cfg.front_track, cfg.rear_track];
            for (i, label) in ["База, м", "Передняя колея, м", "Задняя колея, м"]
                .into_iter()
                .enumerate()
            {
                ui.horizontal(|ui| {
                    ui.label(label);
                    dirty |= ui
                        .add(
                            egui::DragValue::new(&mut dims[i])
                                .speed(0.01)
                                .range(0.3..=20.0),
                        )
                        .changed();
                });
            }
            if dims != [cfg.wheelbase, cfg.front_track, cfg.rear_track] {
                set_dimensions(cfg, dims[0], dims[1], dims[2]);
            }
            dirty |= vec3_field(
                ui,
                cfg,
                "chassis.center_of_mass_offset",
                "Центр масс, м",
                0.01,
            );
            dirty |= vec3_field(ui, cfg, "chassis.inertia_scale", "Масштаб инерции", 0.02);
        });
    egui::CollapsingHeader::new("Колёса и подвеска")
        .default_open(true)
        .show(ui, |ui| {
            for (i, wheel) in WHEELS.iter().enumerate() {
                egui::CollapsingHeader::new(
                    [
                        "Левое переднее",
                        "Правое переднее",
                        "Левое заднее",
                        "Правое заднее",
                    ][i],
                )
                .id_salt(wheel)
                .show(ui, |ui| {
                    if vec3_field(
                        ui,
                        cfg,
                        &format!("{wheel}.local_position"),
                        "Точка крепления, м",
                        0.01,
                    ) {
                        let _ = sync_dimensions(cfg);
                        dirty = true;
                    }
                    for (field, label, min, max, speed) in [
                        ("radius", "Радиус, м", 0.05, 2.0, 0.005),
                        (
                            "suspension_rest_length",
                            "Длина подвески, м",
                            0.0,
                            4.0,
                            0.01,
                        ),
                        ("max_compression", "Макс. сжатие, м", 0.0, 3.0, 0.01),
                        ("max_droop", "Макс. отбой, м", 0.0, 3.0, 0.01),
                        ("spring_rate", "Пружина, Н/м", 0.0, 100000.0, 5.0),
                        ("damper_rate", "Демпфер, Н·с/м", 0.0, 50000.0, 1.0),
                    ] {
                        dirty |= float_field(
                            ui,
                            cfg,
                            &format!("{wheel}.{field}"),
                            label,
                            min,
                            max,
                            speed,
                        );
                    }
                    for (key, label) in [
                        ("steer", "Рулевое"),
                        ("driven", "Ведущее"),
                        ("brake", "Тормозное"),
                    ] {
                        dirty |= toggle_field(ui, cfg, &format!("{wheel}.{key}"), label);
                    }
                });
            }
            dirty |= float_field(
                ui,
                cfg,
                "suspension.front_anti_roll_rate",
                "Стабилизатор передний",
                0.0,
                100000.0,
                10.0,
            );
            dirty |= float_field(
                ui,
                cfg,
                "suspension.rear_anti_roll_rate",
                "Стабилизатор задний",
                0.0,
                100000.0,
                10.0,
            );
        });
    egui::CollapsingHeader::new("Управление и шины")
        .default_open(true)
        .show(ui, |ui| {
            for (key, label, min, max, speed) in [
                (
                    "steering.max_angle_deg",
                    "Угол руля макс. °",
                    0.0,
                    75.0,
                    0.5,
                ),
                (
                    "steering.min_angle_deg",
                    "Угол на скорости °",
                    0.0,
                    75.0,
                    0.5,
                ),
                (
                    "steering.speed_reference",
                    "Порог скорости, м/с",
                    0.1,
                    150.0,
                    0.25,
                ),
                ("steering.input_rate", "Скорость поворота", 0.0, 100.0, 0.2),
                ("steering.return_rate", "Возврат руля", 0.0, 100.0, 0.2),
                ("tire.friction", "Множитель сцепления", 0.0, 4.0, 0.01),
                (
                    "tire.peak_slip_ratio",
                    "Пик продольного slip",
                    0.001,
                    2.0,
                    0.005,
                ),
                (
                    "tire.peak_slip_angle",
                    "Пик угла slip, рад",
                    0.001,
                    2.0,
                    0.005,
                ),
                (
                    "tire.sliding_grip",
                    "Сцепление при скольжении",
                    0.0,
                    1.0,
                    0.01,
                ),
                (
                    "tire.rolling_resistance",
                    "Сопротивление качению",
                    0.0,
                    0.2,
                    0.001,
                ),
                (
                    "tire.wheel_inertia_factor",
                    "Инерция колеса",
                    0.05,
                    5.0,
                    0.01,
                ),
                (
                    "tire.reference_speed",
                    "Регуляризация slip, м/с",
                    0.05,
                    10.0,
                    0.05,
                ),
            ] {
                dirty |= float_field(ui, cfg, key, label, min, max, speed);
            }
        });
    egui::CollapsingHeader::new("Двигатель / кривая момента")
        .default_open(true)
        .show(ui, |ui| {
            for (key, label, min, max, speed) in [
                (
                    "engine.peak_torque_nm",
                    "Пиковый момент, Н·м",
                    0.0,
                    50000.0,
                    1.0,
                ),
                ("engine.idle_rpm", "Холостой RPM", 100.0, 5000.0, 10.0),
                (
                    "engine.peak_torque_rpm",
                    "RPM пика момента",
                    101.0,
                    20000.0,
                    10.0,
                ),
                (
                    "engine.redline_rpm",
                    "Ограничитель RPM",
                    102.0,
                    25000.0,
                    10.0,
                ),
                ("engine.throttle_response", "Отклик газа", 0.0, 100.0, 0.25),
                (
                    "engine.clutch_response",
                    "Отклик сцепления",
                    0.0,
                    100.0,
                    0.25,
                ),
                (
                    "engine.engine_braking_nm",
                    "Торможение двигателем",
                    0.0,
                    5000.0,
                    0.1,
                ),
            ] {
                dirty |= float_field(ui, cfg, key, label, min, max, speed);
            }
            torque_curve_ui(ui, cfg);
        });
    egui::CollapsingHeader::new("Коробка передач / дифференциал").show(ui, |ui| {
        for (key, label, min, max, speed) in [
            ("gearbox.ratio_1", "Передача 1", 0.01, 20.0, 0.02),
            ("gearbox.ratio_2", "Передача 2", 0.01, 20.0, 0.02),
            ("gearbox.ratio_3", "Передача 3", 0.01, 20.0, 0.02),
            ("gearbox.ratio_4", "Передача 4", 0.01, 20.0, 0.02),
            ("gearbox.ratio_5", "Передача 5", 0.01, 20.0, 0.02),
            ("gearbox.reverse_ratio", "Задний ход", 0.01, 20.0, 0.02),
            ("gearbox.final_drive", "Главная пара", 0.01, 20.0, 0.02),
            ("gearbox.efficiency", "КПД", 0.0, 1.0, 0.01),
            ("gearbox.upshift_rpm", "Upshift RPM", 200.0, 25000.0, 25.0),
            (
                "gearbox.downshift_rpm",
                "Downshift RPM",
                100.0,
                25000.0,
                25.0,
            ),
            (
                "gearbox.shift_duration",
                "Время переключения",
                0.0,
                10.0,
                0.01,
            ),
            (
                "drivetrain.layout",
                "Привод (0 FWD, 1 RWD, 2 AWD)",
                0.0,
                3.0,
                1.0,
            ),
            (
                "drivetrain.awd_front_split",
                "Разделение AWD",
                0.0,
                1.0,
                0.01,
            ),
            (
                "differential.mode",
                "Дифференциал (0 открытый, 1 LSD)",
                0.0,
                1.0,
                1.0,
            ),
            ("differential.lsd_bias", "LSD bias", 1.0, 20.0, 0.1),
            (
                "differential.lsd_preload_nm",
                "LSD preload Н·м",
                0.0,
                5000.0,
                1.0,
            ),
        ] {
            dirty |= float_field(ui, cfg, key, label, min, max, speed);
        }
    });
    egui::CollapsingHeader::new("Тормоза / ассистенты / аэродинамика").show(ui, |ui| {
        for key in [
            "assist.abs_enabled",
            "assist.tcs_enabled",
            "assist.esc_enabled",
        ] {
            dirty |= toggle_field(ui, cfg, key, key);
        }
        for (key, label, min, max, speed) in [
            (
                "brakes.front_bias",
                "Передний баланс тормозов",
                0.0,
                1.0,
                0.01,
            ),
            ("brakes.handbrake_force", "Ручник Н", 0.0, 30000.0, 10.0),
            ("assist.abs_target_slip", "ABS target slip", 0.0, 1.0, 0.01),
            ("assist.tcs_target_slip", "TCS target slip", 0.0, 1.0, 0.01),
            (
                "assist.esc_max_brake_fraction",
                "ESC тормозная доля",
                0.0,
                1.0,
                0.01,
            ),
            ("aero.drag_coefficient", "Коэффициент Cd", 0.0, 5.0, 0.01),
            ("aero.frontal_area", "Лобовая площадь, м²", 0.0, 50.0, 0.05),
            ("aero.downforce_coefficient", "Прижим Cd", 0.0, 5.0, 0.01),
            (
                "aero.downforce_area",
                "Площадь прижима, м²",
                0.0,
                50.0,
                0.05,
            ),
        ] {
            dirty |= float_field(ui, cfg, key, label, min, max, speed);
        }
        dirty |= vec3_field(ui, cfg, "aero.center_local", "Аэродинамический центр", 0.01);
    });
    // Every underlying physical parameter remains editable even if it is
    // not promoted into the primary purpose-built groups above. This also
    // keeps the Inspector forward-compatible when the controller gains a
    // new tire/assist/aerodynamic field without a graph/YAML edit.
    egui::CollapsingHeader::new(format!(
        "Расширенные параметры — все {} значений",
        cfg.parameters.len(),
    ))
    .show(ui, |ui| {
        egui::ScrollArea::vertical()
            .max_height(380.0)
            .show(ui, |ui| {
                let keys: Vec<String> = cfg.parameters.keys().cloned().collect();
                for key in keys {
                    let Some(value) = cfg.parameters.get(&key).cloned() else {
                        continue;
                    };
                    match value {
                        BgParamValue::F32(_) => {
                            dirty |= float_field(ui, cfg, &key, &key, -100000.0, 100000.0, 0.02);
                        }
                        BgParamValue::Bool(_) => {
                            dirty |= toggle_field(ui, cfg, &key, &key);
                        }
                        BgParamValue::Vec3(_) => {
                            dirty |= vec3_field(ui, cfg, &key, &key, 0.02);
                            if key.ends_with(".local_position") {
                                let _ = sync_dimensions(cfg);
                            }
                        }
                        BgParamValue::Int(mut number) => {
                            if ui
                                .horizontal(|ui| {
                                    ui.label(&key);
                                    ui.add(egui::DragValue::new(&mut number)).changed()
                                })
                                .inner
                            {
                                cfg.parameters.insert(key, BgParamValue::Int(number));
                                dirty = true;
                            }
                        }
                        BgParamValue::Str(mut value) => {
                            if ui
                                .horizontal(|ui| {
                                    ui.label(&key);
                                    ui.text_edit_singleline(&mut value).changed()
                                })
                                .inner
                            {
                                cfg.parameters.insert(key, BgParamValue::Str(value));
                                dirty = true;
                            }
                        }
                    }
                }
            });
    });
    dirty
}

pub(crate) fn vehicle_section_ui(
    ui: &mut egui::Ui,
    world: &World,
    obj: &WorldObject,
    edits: &mut ObjectInspectorDraft,
) {
    let Some(default_path) = vehicle_config_ref(world, obj) else {
        return;
    };
    section_ui(
        ui,
        "vehicle_config_section",
        "Vehicle — автомобиль",
        |ui| {
            let telemetry_id = egui::Id::new("vehicle_telemetry_overlay_enabled");
            let gizmo_id = egui::Id::new("vehicle_gizmos_overlay_enabled");
            let mut telemetry = ui
                .ctx()
                .data(|d| d.get_temp::<bool>(telemetry_id).unwrap_or(true));
            let mut gizmos = ui
                .ctx()
                .data(|d| d.get_temp::<bool>(gizmo_id).unwrap_or(true));
            ui.horizontal(|ui| {
                if ui.checkbox(&mut telemetry, "Телеметрия Play").changed() {
                    ui.ctx()
                        .data_mut(|d| d.insert_temp(telemetry_id, telemetry));
                }
                if ui.checkbox(&mut gizmos, "Gizmos").changed() {
                    ui.ctx().data_mut(|d| d.insert_temp(gizmo_id, gizmos));
                }
            });
            let mut selected_path = default_path;
            let old_path = selected_path.clone();
            ui.horizontal(|ui| {
                ui.label("Конфиг");
                egui::ComboBox::from_id_salt(("vehicle_cfg_pick", obj.id))
                    .selected_text(selected_path.as_str())
                    .show_ui(ui, |ui| {
                        for path in available_configs() {
                            ui.selectable_value(&mut selected_path, path.clone(), path);
                        }
                    });
            });
            if selected_path != old_path {
                edits.sync_script(obj);
                edits
                    .script_params
                    .insert(VEHICLE_VAR.into(), BgValue::Str(selected_path.clone()));
                edits.dirty_script_params = true;
            }
            let draft_id = egui::Id::new(("vehicle_config_draft", obj.id));
            let mut draft = ui
                .ctx()
                .data_mut(|d| d.get_temp::<VehicleDraft>(draft_id))
                .filter(|draft| draft.path == selected_path);
            if draft.is_none() {
                match load_vehicle_asset(&selected_path) {
                    Ok(config) => {
                        draft = Some(VehicleDraft {
                            path: selected_path.clone(),
                            config,
                            dirty: false,
                            message: String::new(),
                        })
                    }
                    Err(error) => {
                        ui.colored_label(egui::Color32::LIGHT_RED, error);
                    }
                }
            }
            let Some(mut draft) = draft else {
                return;
            };
            if world.playing {
                ui.small(
                    "Play: конфигурация только для просмотра. Для редактирования остановите Play.",
                );
                ui.label(format!(
                    "Масса: {:.1} кг; база: {:.2} м",
                    draft.config.mass_kg, draft.config.wheelbase
                ));
            } else {
                draft.dirty |= config_fields(ui, &mut draft.config);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(draft.dirty, egui::Button::new("Сохранить .gevc"))
                        .clicked()
                    {
                        match write_existing(&selected_path, &draft.config) {
                            Ok(()) => {
                                draft.message = "Конфиг сохранён".into();
                                draft.dirty = false;
                            }
                            Err(error) => draft.message = format!("Ошибка: {error}"),
                        }
                    }
                    if ui.button("Дублировать конфиг").clicked() {
                        match duplicate_config(obj.id, &draft.config) {
                            Ok(new_path) => {
                                edits.sync_script(obj);
                                edits
                                    .script_params
                                    .insert(VEHICLE_VAR.into(), BgValue::Str(new_path.clone()));
                                edits.dirty_script_params = true;
                                draft.path = new_path;
                                draft.dirty = false;
                                draft.message = "Создан отдельный конфиг для этой машины".into();
                            }
                            Err(error) => draft.message = format!("Ошибка: {error}"),
                        }
                    }
                    if ui.button("Отменить правки").clicked() {
                        match load_vehicle_asset(&selected_path) {
                            Ok(config) => {
                                draft.config = config;
                                draft.dirty = false;
                                draft.message.clear();
                            }
                            Err(error) => draft.message = error,
                        }
                    }
                });
            }
            if draft.dirty {
                ui.colored_label(
                    egui::Color32::YELLOW,
                    "Есть несохранённые изменения VehicleConfig",
                );
            }
            if !draft.message.is_empty() {
                ui.small(&draft.message);
            }
            ui.ctx().data_mut(|d| d.insert_temp(draft_id, draft));
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vehicle_inspector_controls_visible_in_dock_and_window() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        world.instances[0].tags.push("vehicle".into());
        let mut session = crate::editor::test_session();
        session.details.open = true;
        session.select_entity_slot(&world, crate::editor::EntitySlot::Object(0));
        session.float_rects.insert(
            crate::editor::WIN_DETAILS.to_string(),
            [8.0, 8.0, 700.0, 4000.0],
        );

        for docked in [true, false] {
            session.details.docked = docked;
            session.details.category = crate::details::InspectorCategory::Behavior;
            session.details.tab = crate::details::PanelTab::Node;
            let ctx = egui::Context::default();
            ctx.all_styles_mut(|style| style.animation_time = 0.0);
            let mut draw = |events: Vec<egui::Event>| {
                let mut input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1600.0, 5000.0),
                    )),
                    events,
                    ..Default::default()
                };
                input
                    .viewports
                    .entry(egui::ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(1.0);
                let mut output = ctx.run_ui(input, |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        if docked {
                            crate::details::docked_ui(ui, &mut world, &mut session);
                        } else {
                            crate::details::float_ui(ui, &mut world, &mut session);
                        }
                    });
                });
                output.textures_delta.clear();
                output.shapes
            };
            // Floating windows perform a sizing pass on their first frame.
            draw(vec![]);
            let shapes = draw(vec![]);
            let link = shapes.iter().find_map(|clipped| {
                let egui::epaint::Shape::Text(text) = &clipped.shape else { return None };
                let rect = egui::Rect::from_min_size(text.pos, text.galley.size());
                (text.galley.job.text == "Транспорт → Физика" && clipped.clip_rect.contains(rect.center()))
                    .then_some(rect.center())
            }).expect("Behavior must link to vehicle settings in Physics");
            for pressed in [true, false] {
                draw(vec![
                    egui::Event::PointerMoved(link),
                    egui::Event::PointerButton {
                        pos: link,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ]);
            }
            // The Node frame handles the click and the next frame draws Physics.
            let shapes = draw(vec![]);
            // Also verify original controls at the same layout/scale after following the link.
            assert_eq!(session.details.tab, crate::details::PanelTab::Physics);
            let visible: Vec<_> = shapes
                .iter()
                .filter_map(|clipped| {
                    let egui::epaint::Shape::Text(text) = &clipped.shape else {
                        return None;
                    };
                    let rect = egui::Rect::from_min_size(text.pos, text.galley.size());
                    clipped
                        .clip_rect
                        .intersects(rect)
                        .then_some(text.galley.job.text.as_str())
                })
                .collect();
            for label in [
                "Коробка передач / дифференциал",
                "Расширенные параметры",
                "Сохранить .gevc",
            ] {
                assert!(
                    visible.iter().any(|text| text.contains(label)),
                    "Vehicle Inspector (docked={docked}): missing {label}; visible: {visible:?}",
                );
            }
        }
    }

    #[test]
    fn wheel_geometry_follows_dimensions_and_individual_mounts() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/vehicle_configs/vehicle_test.gevc");
        let source = std::fs::read_to_string(path).unwrap();
        let mut cfg = VehicleConfig::parse(&source).unwrap();
        set_dimensions(&mut cfg, 2.75, 1.6, 1.7);
        cfg.check_wheel_geometry(wheel_positions(&cfg).unwrap())
            .unwrap();
        if let Some(BgParamValue::Vec3(point)) = cfg.parameters.get_mut("wheel_lf.local_position") {
            point[0] = -0.75;
        }
        sync_dimensions(&mut cfg).unwrap();
        cfg.check_wheel_geometry(wheel_positions(&cfg).unwrap())
            .unwrap();
        assert!((cfg.front_track - 1.55).abs() < 0.0001);
        assert!(validated_yaml(&cfg).unwrap().contains("wheelbase"));
        cfg.parameters
            .insert("engine.redline_rpm".into(), BgParamValue::F32(800.0));
        assert!(
            validated_yaml(&cfg).is_err(),
            "invalid RPM order must block saving"
        );
        assert!(vehicle_asset_path("../private.gevc").is_none());
    }
}
