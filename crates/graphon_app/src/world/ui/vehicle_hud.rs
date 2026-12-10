//! Gameplay HUD projection and possession-scoped Advanced Mode.
//! Possession is authoritative; editor selection and unoccupied reports are not.
use super::super::vehicle_resources::Service;
use super::World;
use crate::scene::SceneCanvas;
use graphon_behavior::vehicle::{
    DifferentialMode, DriveLayout, DrivetrainCommand, TransmissionGear,
};
use graphon_behavior::vehicle_debug::VehicleTelemetry;
use graphon_ui::{UiViewModelRegistry, UiVmValue};

pub(super) const SCHEMA_PATH: &str = "ui/viewmodels/vehicle_hud.guivm";

pub(super) fn owns_canvas(canvas: &SceneCanvas) -> bool {
    canvas
        .view_model
        .strip_prefix("assets/")
        .unwrap_or(&canvas.view_model)
        == SCHEMA_PATH
}

#[derive(Debug, Default)]
pub(crate) struct AdvancedModeState {
    chassis: Option<u64>,
    selected: usize,
    reveal_selection: bool,
    release_gate: bool,
    pub(super) winch: super::vehicle_winch::WinchState,
    pub(super) offroad: super::vehicle_offroad::OffroadState,
}

impl AdvancedModeState {
    pub(super) fn take_scroll_target(&mut self) -> Option<&'static str> {
        if std::mem::take(&mut self.reveal_selection) && self.chassis.is_some() {
            Some(ACTIONS[self.selected].path)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy)]
struct Action {
    path: &'static str,
    label: &'static str,
    command: Option<DrivetrainCommand>,
}

const ACTIONS: &[Action] = &[
    Action {
        path: "toggle_awd",
        label: "Полный привод",
        command: Some(DrivetrainCommand::ToggleAwd),
    },
    Action {
        path: "toggle_diff",
        label: "Блокировка дифференциала",
        command: Some(DrivetrainCommand::ToggleDiffLock),
    },
    Action {
        path: "toggle_park",
        label: "Стояночный тормоз",
        command: Some(DrivetrainCommand::ToggleParkingBrake),
    },
    Action {
        path: "gear_auto",
        label: "Автоматическая передача",
        command: Some(DrivetrainCommand::Automatic),
    },
    Action {
        path: "gear_reverse",
        label: "Задняя передача",
        command: Some(DrivetrainCommand::SelectGear(TransmissionGear::Reverse)),
    },
    Action {
        path: "gear_neutral",
        label: "Нейтраль",
        command: Some(DrivetrainCommand::SelectGear(TransmissionGear::Neutral)),
    },
    Action {
        path: "gear_one",
        label: "Передача 1",
        command: Some(DrivetrainCommand::SelectGear(TransmissionGear::Forward1)),
    },
    Action {
        path: "gear_two",
        label: "Передача 2",
        command: Some(DrivetrainCommand::SelectGear(TransmissionGear::Forward2)),
    },
    Action {
        path: "gear_three",
        label: "Передача 3",
        command: Some(DrivetrainCommand::SelectGear(TransmissionGear::Forward3)),
    },
    Action {
        path: "gear_four",
        label: "Передача 4",
        command: Some(DrivetrainCommand::SelectGear(TransmissionGear::Forward4)),
    },
    Action {
        path: "gear_five",
        label: "Передача 5",
        command: Some(DrivetrainCommand::SelectGear(TransmissionGear::Forward5)),
    },
    Action {
        path: "winch_mount",
        label: "Точка крепления",
        command: None,
    },
    Action {
        path: "winch_anchor",
        label: "Якорь",
        command: None,
    },
    Action {
        path: "winch_attach",
        label: "Подключить трос",
        command: None,
    },
    Action {
        path: "winch_in",
        label: "Смотать",
        command: None,
    },
    Action {
        path: "winch_out",
        label: "Размотать",
        command: None,
    },
    Action {
        path: "winch_hold",
        label: "Стоп",
        command: None,
    },
    Action {
        path: "winch_release",
        label: "Отцепить",
        command: None,
    },
    Action {
        path: "resource_refuel",
        label: "Заправка",
        command: None,
    },
    Action {
        path: "resource_repair",
        label: "Ремонт",
        command: None,
    },
    Action {
        path: "offroad_next",
        label: "Следующая машина",
        command: None,
    },
    Action {
        path: "offroad_switch",
        label: "Переключить автомобиль",
        command: None,
    },
    Action {
        path: "offroad_hitch",
        label: "Сцепка прицепа",
        command: None,
    },
    Action {
        path: "offroad_grab",
        label: "Захват груза",
        command: None,
    },
    Action {
        path: "offroad_up",
        label: "Поднять груз",
        command: None,
    },
    Action {
        path: "offroad_down",
        label: "Опустить груз",
        command: None,
    },
    Action {
        path: "offroad_trailer_brake",
        label: "Тормоз прицепа",
        command: None,
    },
    Action {
        path: "resume_camera",
        label: "Вернуться к управлению",
        command: None,
    },
];

impl Action {
    fn unavailable(self, report: &VehicleTelemetry) -> Option<&'static str> {
        match self.command {
            Some(DrivetrainCommand::ToggleAwd) if !report.awd_available => {
                Some("Нет переключаемого полного привода")
            }
            Some(DrivetrainCommand::ToggleDiffLock) if !report.diff_lock_available => {
                Some("Нет пары ведущих колёс на одной оси")
            }
            Some(DrivetrainCommand::ToggleParkingBrake) if !report.parking_brake_available => {
                Some("Стояночный тормоз не оборудован")
            }
            Some(DrivetrainCommand::Automatic | DrivetrainCommand::SelectGear(_))
                if !report.gear_selector_available =>
            {
                Some("Селектор недоступен для этой конфигурации")
            }
            _ => None,
        }
    }

    fn hint(self, report: &VehicleTelemetry) -> &'static str {
        if let Some(reason) = self.unavailable(report) {
            return reason;
        }
        match self.command {
            Some(DrivetrainCommand::ToggleAwd) => "Подключить или отключить переднюю ведущую ось",
            Some(DrivetrainCommand::ToggleDiffLock) => "Связать ведущие колёса оси",
            Some(DrivetrainCommand::ToggleParkingBrake) => "Зафиксировать или отпустить тормоз",
            Some(DrivetrainCommand::Automatic) => "Вернуть автоматическое переключение передач",
            Some(DrivetrainCommand::SelectGear(TransmissionGear::Reverse)) => {
                "Задний ход включится после снижения скорости"
            }
            Some(DrivetrainCommand::SelectGear(TransmissionGear::Neutral)) => {
                "Разомкнуть передачу момента двигателя"
            }
            Some(DrivetrainCommand::SelectGear(_)) => {
                "Запросить ручную передачу; действует защита направления"
            }
            None => "Закрыть панель и вернуть управление автомобилем",
        }
    }
}

fn service_action(path: &str) -> Option<Service> {
    match path {
        "resource_refuel" => Some(Service::Refuel),
        "resource_repair" => Some(Service::Repair),
        _ => None,
    }
}

fn occupied_chassis(world: &World) -> Option<u64> {
    if !world.playing {
        return None;
    }
    let mut occupied = world
        .instances
        .iter()
        .filter(|object| object.enabled && object.tags.iter().any(|tag| tag == "vehicle.occupied"));
    let chassis = occupied.next()?.id;
    occupied.next().is_none().then_some(chassis)
}

pub(super) fn owns_navigation(world: &World) -> bool {
    if !world.player_control_enabled
        || occupied_chassis(world).is_none()
        || world.ui.borrow().is_none()
    {
        return false;
    }
    world
        .instances
        .iter()
        .any(|object| object.canvas.as_ref().is_some_and(owns_canvas))
        || world
            .groups
            .iter()
            .any(|group| group.canvas.as_ref().is_some_and(owns_canvas))
        || world
            .cameras
            .iter()
            .any(|camera| camera.canvas.as_ref().is_some_and(owns_canvas))
}

fn open(world: &mut World) {
    if !world.player_control_enabled || !owns_navigation(world) {
        return;
    }
    let Some(chassis) = occupied_chassis(world) else {
        return;
    };
    if !world.vehicle_telemetry.contains_key(&chassis) {
        return;
    }
    world.vehicle_advanced.chassis = Some(chassis);
    world.vehicle_advanced.selected = 0;
    world.vehicle_advanced.reveal_selection = true;
    world.vehicle_advanced.release_gate = false;
    world.play_input_state.release_all();
    world.play_fixed_input_state.release_all();
    world.cursor_capture_request = Some(false);
}

fn close(world: &mut World) {
    if world.vehicle_advanced.chassis.take().is_some() {
        world.vehicle_advanced.release_gate = true;
        if world.playing && world.player_control_enabled {
            world.cursor_capture_request = Some(true);
        }
    }
}

pub(super) fn reconcile(world: &mut World) {
    if world.vehicle_advanced.winch.chassis().is_some()
        && (!world.player_control_enabled
            || occupied_chassis(world) != world.vehicle_advanced.winch.chassis())
    {
        world.vehicle_advanced.winch = Default::default();
    }
    if let Some(chassis) = world.vehicle_advanced.chassis {
        if !world.player_control_enabled
            || occupied_chassis(world) != Some(chassis)
            || !world.vehicle_telemetry.contains_key(&chassis)
            || !owns_navigation(world)
        {
            close(world);
        }
    }
}

fn activate(world: &mut World, index: usize) {
    reconcile(world);
    let Some(chassis) = world.vehicle_advanced.chassis else {
        return;
    };
    let Some(action) = ACTIONS.get(index).copied() else {
        return;
    };
    world.vehicle_advanced.selected = index;
    if action.path.starts_with("offroad_") {
        let mut offroad = std::mem::take(&mut world.vehicle_advanced.offroad);
        let switched = offroad.command(world, chassis, action.path);
        world.vehicle_advanced.offroad = offroad;
        if switched {
            world.vehicle_advanced.winch = Default::default();
            close(world);
        }
        return;
    }
    if let Some(service) = service_action(action.path) {
        world.vehicle_service(chassis, service);
        return;
    }
    if action.path.starts_with("winch_") {
        let mut winch = std::mem::take(&mut world.vehicle_advanced.winch);
        winch.command(world, chassis, action.path);
        world.vehicle_advanced.winch = winch;
        return;
    }
    let Some(command) = action.command else {
        close(world);
        return;
    };
    let Some(report) = world.vehicle_telemetry.get(&chassis) else {
        return;
    };
    if action.unavailable(report).is_some() {
        return;
    }
    let queue = world
        .vehicle_drivetrain_commands
        .entry(chassis)
        .or_default();
    if queue.len() < 32 {
        queue.push(command);
    }
}

/// Render-frame input is consumed here, never repeated by multiple FixedPre
/// ticks. The release gate prevents PadEast (also vehicle_exit) from leaking.
pub(super) fn update_input(world: &mut World, input: &crate::input::InputState) -> bool {
    reconcile(world);
    if world.vehicle_advanced.release_gate {
        let held = [
            "vehicle_advanced",
            "vehicle_advanced_cancel",
            "vehicle_advanced_accept",
            "vehicle_advanced_prev",
            "vehicle_advanced_next",
            "vehicle_exit",
            "pause",
        ]
        .iter()
        .any(|action| input.action(action));
        world.vehicle_advanced.release_gate = held;
        return true;
    }
    if world.vehicle_advanced.chassis.is_some() {
        if input.pressed("vehicle_advanced")
            || input.pressed("vehicle_advanced_cancel")
            || input.pressed("pause")
        {
            close(world);
        } else {
            let previous = input.pressed("vehicle_advanced_prev");
            let next = input.pressed("vehicle_advanced_next");
            if previous != next {
                let count = ACTIONS.len();
                world.vehicle_advanced.selected = (world.vehicle_advanced.selected
                    + if previous { count - 1 } else { 1 })
                    % count;
                world.vehicle_advanced.reveal_selection = true;
            }
            if input.pressed("vehicle_advanced_accept") {
                let selected = world.vehicle_advanced.selected;
                activate(world, selected);
            }
        }
        return true;
    }
    if input.pressed("vehicle_advanced") && world.player_control_enabled {
        open(world);
        return world.vehicle_advanced.chassis.is_some();
    }
    false
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct VehicleHudState {
    visible: bool,
    has_telemetry: bool,
    vehicle_name: String,
    speed_kmh: i64,
    rpm: i64,
    gear: String,
    throttle: f32,
    brake: f32,
    handbrake: bool,
    grounded_wheels: u8,
    abs_active: bool,
    tcs_active: bool,
    esc_active: bool,
    awd_available: bool,
    drive_label: String,
    diff_label: String,
    park_label: String,
    selector_label: String,
    awd_active: bool,
    diff_locked: bool,
    park_active: bool,
    selected_gear: Option<i32>,
    advanced_visible: bool,
    advanced_selection: String,
    advanced_hint: String,
    advanced_selected: Option<usize>,
    compass_label: String,
    map_data: super::vehicle_offroad::MapData,
    hitch_text: String,
    cargo_text: String,
    trailer_brake_text: String,
    map_selection: String,
    equipment_label: String,
    offroad_available: [bool; 7],
    fuel_label: String,
    fuel_fraction: f32,
    damage_label: String,
    damage_fraction: f32,
    refuel_available: bool,
    repair_available: bool,
    service_label: String,
    winch_label: String,
    winch_load: f32,
    winch_detail: String,
    winch_available: bool,
    winch_attached: bool,
    diff_available: bool,
    park_available: bool,
    gear_available: bool,
}

fn nonnegative_display(value: f32) -> i64 {
    if value.is_finite() {
        value.max(0.0).round() as i64
    } else {
        0
    }
}

fn unit(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

impl VehicleHudState {
    fn from_vehicle(name: &str, report: Option<&VehicleTelemetry>) -> Self {
        let mut state = Self {
            visible: true,
            vehicle_name: name.to_owned(),
            ..Self::default()
        };
        if let Some(report) = report {
            state.has_telemetry = true;
            state.speed_kmh = nonnegative_display(report.speed_mps * 3.6);
            state.rpm = nonnegative_display(report.rpm);
            state.gear = match report.gear {
                gear if gear < 0 => "R".into(),
                0 => "N".into(),
                gear => gear.to_string(),
            };
            state.throttle = unit(report.throttle);
            state.brake = unit(report.brake);
            state.handbrake = unit(report.handbrake) > 0.01;
            state.grounded_wheels = report.grounded_wheels;
            state.abs_active = report.wheels.iter().any(|wheel| wheel.abs_pressure < 0.99);
            state.tcs_active = report.wheels.iter().any(|wheel| wheel.tcs_cut > 0.01);
            state.esc_active = report.esc_brake_total > 0.01;
            state.awd_available = report.awd_available;
            state.diff_available = report.diff_lock_available;
            state.park_available = report.parking_brake_available;
            state.gear_available = report.gear_selector_available;
            state.awd_active = report.drive_layout == DriveLayout::Awd;
            state.diff_locked = report.differential == DifferentialMode::Locked;
            state.park_active = report.parking_brake;
            state.selected_gear = if report.automatic {
                None
            } else {
                Some(report.requested_gear)
            };
            state.drive_label = match report.drive_layout {
                DriveLayout::Awd => "AWD",
                DriveLayout::Fwd => "FWD",
                DriveLayout::Rwd => "RWD",
            }
            .into();
            state.diff_label = match report.differential {
                DifferentialMode::Open => "OPEN",
                DifferentialMode::LimitedSlip => "LSD",
                DifferentialMode::Locked => "LOCKED",
            }
            .into();
            state.park_label = if report.parking_brake {
                "PARK: ON"
            } else {
                "PARK: OFF"
            }
            .into();
            state.selector_label = if report.automatic {
                "AUTO".into()
            } else {
                let requested = match report.requested_gear {
                    -1 => "R".into(),
                    0 => "N".into(),
                    gear => gear.to_string(),
                };
                if report.gear == report.requested_gear {
                    format!("MANUAL {requested}")
                } else {
                    format!("Запрошено: {requested}")
                }
            };
        }
        state
    }

    pub(super) fn from_world(world: &World) -> Self {
        if !world.playing {
            return Self::default();
        }
        let mut occupied = world.instances.iter().filter(|object| {
            object.enabled && object.tags.iter().any(|tag| tag == "vehicle.occupied")
        });
        let Some(vehicle) = occupied.next() else {
            return Self::default();
        };
        // Possession normally guarantees exactly one vehicle. Do not silently
        // display the wrong vehicle if a malformed scene violates that invariant.
        if occupied.next().is_some() {
            return Self::default();
        }
        let report = world.vehicle_telemetry.get(&vehicle.id);
        let mut state = Self::from_vehicle(&vehicle.name, report);
        if let Some(resources) = world.vehicle_resources.get(&vehicle.id) {
            state.fuel_label = resources.fuel_label();
            state.fuel_fraction = resources.fuel_fraction();
            state.damage_label = resources.damage.label();
            state.damage_fraction = resources.damage.maximum();
        } else {
            state.fuel_label = "Ресурсы не активны".into();
        }
        let refuel = world.vehicle_service_unavailable(vehicle.id, Service::Refuel);
        let repair = world.vehicle_service_unavailable(vehicle.id, Service::Repair);
        state.refuel_available = refuel.is_none();
        state.repair_available = repair.is_none();
        state.service_label = format!(
            "АЗС: {} | Сервис: {}",
            refuel.unwrap_or("Доступна"),
            repair.unwrap_or("Доступен")
        );
        let offroad = &world.vehicle_advanced.offroad;
        state.compass_label = super::vehicle_offroad::compass(world, vehicle.id);
        state.map_selection = offroad.selection_label(world, vehicle.id);
        state.equipment_label = offroad.equipment_label(world, vehicle.id);
        state.hitch_text = if offroad.hitch_attached(vehicle.id) {
            "Отцепить"
        } else {
            "Сцепить"
        }
        .into();
        state.cargo_text = if offroad.cargo_attached(vehicle.id) {
            "Отпустить"
        } else {
            "Захват"
        }
        .into();
        state.trailer_brake_text = if offroad.trailer_braked(vehicle.id) {
            "Тормоз: ВКЛ"
        } else {
            "Тормоз: ВЫКЛ"
        }
        .into();
        let winch = &world.vehicle_advanced.winch;
        state.winch_available = super::vehicle_winch::has_mount(world, vehicle.id);
        state.winch_attached = winch.chassis() == Some(vehicle.id) && winch.attached();
        state.winch_label = winch.status(world, vehicle.id);
        state.winch_detail = winch.selection(world, vehicle.id);
        state.winch_load = if state.winch_attached {
            winch.load()
        } else {
            0.0
        };
        if world.vehicle_advanced.chassis == Some(vehicle.id) {
            if let Some(report) = report {
                let index = world.vehicle_advanced.selected.min(ACTIONS.len() - 1);
                let action = ACTIONS[index];
                state.advanced_visible = true;
                state.map_data = super::vehicle_offroad::map_data(
                    world,
                    vehicle.id,
                    offroad.selected(world, vehicle.id),
                );
                state.offroad_available = std::array::from_fn(|i| {
                    offroad
                        .unavailable(world, vehicle.id, ACTIONS[20 + i].path)
                        .is_none()
                });
                state.advanced_selected = Some(index);
                state.advanced_selection = action.label.to_owned();
                state.advanced_hint = if action.path.starts_with("offroad_") {
                    offroad.hint(world, vehicle.id, action.path).to_owned()
                } else if action.path.starts_with("winch_") {
                    winch.hint(world, vehicle.id, action.path).to_owned()
                } else if let Some(service) = service_action(action.path) {
                    world
                        .vehicle_service_unavailable(vehicle.id, service)
                        .unwrap_or(match service {
                            Service::Refuel => "Заполнить бак до полной ёмкости",
                            Service::Repair => "Восстановить повреждённые компоненты",
                        })
                        .to_owned()
                } else {
                    action.hint(report).to_owned()
                };
            }
        }
        state
    }

    pub(super) fn remember_map(&self, world: &mut World) {
        world
            .vehicle_advanced
            .offroad
            .remember_markers(&self.map_data);
    }

    pub(super) fn publish_map(&self, ui: &mut graphon_ui::UiRuntime, owner: u64) {
        use graphon_ui::UiValue;
        if !self.advanced_visible {
            return;
        }
        let title = format!("КАРТА • С ↑ • {:.0} м", self.map_data.span_m);
        let title_path = format!("#{owner}/map_title.text.value");
        let value = UiValue::Str(title);
        if ui.get_property(&title_path).ok().as_ref() != Some(&value) {
            let _ = ui.set_property(&title_path, value);
        }
        for index in 0..super::vehicle_offroad::ROAD_SLOTS {
            let path = format!("#{owner}/map_road_{index}");
            let road = self.map_data.roads.get(index);
            let mut set = |field: &str, value: UiValue| {
                let property = format!("{path}.{field}");
                if ui.get_property(&property).ok().as_ref() != Some(&value) {
                    let _ = ui.set_property(&property, value);
                }
            };
            set("visible", UiValue::Bool(road.is_some()));
            if let Some(road) = road {
                for (i, offset) in road.iter().enumerate() {
                    set(&format!("transform.offsets.{i}"), UiValue::F32(*offset));
                }
            }
        }
        // Fixed marker slots avoid rebuilding the document and keep navigation
        // hit regions in the same coordinate system as the visible markers.
        for index in 0..super::vehicle_offroad::MAP_SLOTS {
            let path = format!("#{owner}/map_marker_{index}");
            let marker = self.map_data.markers.get(index);
            let mut set = |field: &str, value: UiValue| {
                let property = format!("{path}.{field}");
                if ui.get_property(&property).ok().as_ref() != Some(&value) {
                    let _ = ui.set_property(&property, value);
                }
            };
            set("visible", UiValue::Bool(marker.is_some()));
            if let Some(marker) = marker {
                for (i, offset) in marker.offsets.iter().enumerate() {
                    set(&format!("transform.offsets.{i}"), UiValue::F32(*offset));
                }
                set("button.text", UiValue::Str(marker.label.clone()));
                set("button.normal", UiValue::Color(marker.color));
            }
        }
    }

    pub(super) fn publish(&self, registry: &mut UiViewModelRegistry, owner: u64) {
        use UiVmValue::{Bool, Color, Float, Int, String as Text};
        let button_color = |index, available, active| {
            Color(if self.advanced_selected == Some(index) {
                if available {
                    [0.58, 0.43, 0.19, 1.0]
                } else {
                    [0.34, 0.27, 0.20, 1.0]
                }
            } else if !available {
                [0.09, 0.10, 0.10, 1.0]
            } else if active {
                [0.34, 0.48, 0.28, 1.0]
            } else {
                [0.12, 0.17, 0.16, 1.0]
            })
        };
        let handbrake_label = if self.handbrake {
            "РУЧНИК: ВКЛ"
        } else {
            "РУЧНИК: ВЫКЛ"
        };
        let assists = format!(
            "ABS {}  TCS {}  ESC {}",
            if self.abs_active { "+" } else { "—" },
            if self.tcs_active { "+" } else { "—" },
            if self.esc_active { "+" } else { "—" },
        );
        let values = [
            ("visible", Bool(self.visible)),
            ("has_telemetry", Bool(self.has_telemetry)),
            (
                "awaiting_telemetry",
                Bool(self.visible && !self.has_telemetry),
            ),
            ("vehicle_name", Text(self.vehicle_name.clone())),
            ("speed_kmh", Int(self.speed_kmh)),
            ("rpm", Int(self.rpm)),
            ("gear", Text(self.gear.clone())),
            ("throttle", Float(self.throttle)),
            ("brake", Float(self.brake)),
            ("handbrake", Bool(self.handbrake)),
            ("handbrake_label", Text(handbrake_label.into())),
            ("grounded_wheels", Int(i64::from(self.grounded_wheels))),
            (
                "contacts_label",
                Text(format!("Контакт: {}/4", self.grounded_wheels)),
            ),
            ("abs_active", Bool(self.abs_active)),
            ("tcs_active", Bool(self.tcs_active)),
            ("esc_active", Bool(self.esc_active)),
            ("assists_label", Text(assists)),
            ("awd_available", Bool(self.awd_available)),
            ("drive_label", Text(self.drive_label.clone())),
            ("diff_label", Text(self.diff_label.clone())),
            ("park_label", Text(self.park_label.clone())),
            ("selector_label", Text(self.selector_label.clone())),
            ("advanced_visible", Bool(self.advanced_visible)),
            ("advanced_selection", Text(self.advanced_selection.clone())),
            ("advanced_hint", Text(self.advanced_hint.clone())),
            ("compass_label", Text(self.compass_label.clone())),
            ("map_selection", Text(self.map_selection.clone())),
            ("equipment_label", Text(self.equipment_label.clone())),
            (
                "offroad_next_color",
                button_color(20, self.offroad_available[0], false),
            ),
            (
                "offroad_switch_color",
                button_color(21, self.offroad_available[1], false),
            ),
            (
                "offroad_hitch_color",
                button_color(22, self.offroad_available[2], false),
            ),
            (
                "offroad_grab_color",
                button_color(23, self.offroad_available[3], false),
            ),
            (
                "offroad_up_color",
                button_color(24, self.offroad_available[4], false),
            ),
            (
                "offroad_down_color",
                button_color(25, self.offroad_available[5], false),
            ),
            (
                "offroad_trailer_brake_color",
                button_color(26, self.offroad_available[6], false),
            ),
            ("hitch_text", Text(self.hitch_text.clone())),
            ("cargo_text", Text(self.cargo_text.clone())),
            ("trailer_brake_text", Text(self.trailer_brake_text.clone())),
            ("fuel_label", Text(self.fuel_label.clone())),
            ("fuel_fraction", Float(self.fuel_fraction)),
            ("damage_label", Text(self.damage_label.clone())),
            ("damage_fraction", Float(self.damage_fraction)),
            ("service_label", Text(self.service_label.clone())),
            (
                "refuel_color",
                button_color(18, self.refuel_available, false),
            ),
            (
                "repair_color",
                button_color(19, self.repair_available, false),
            ),
            ("winch_label", Text(self.winch_label.clone())),
            ("winch_detail", Text(self.winch_detail.clone())),
            ("winch_load", Float(self.winch_load)),
            (
                "winch_mount_color",
                button_color(11, self.winch_available && !self.winch_attached, false),
            ),
            (
                "winch_anchor_color",
                button_color(12, self.winch_available && !self.winch_attached, false),
            ),
            (
                "winch_attach_color",
                button_color(13, self.winch_available && !self.winch_attached, false),
            ),
            (
                "winch_in_color",
                button_color(14, self.winch_available && self.winch_attached, false),
            ),
            (
                "winch_out_color",
                button_color(15, self.winch_available && self.winch_attached, false),
            ),
            (
                "winch_hold_color",
                button_color(16, self.winch_available && self.winch_attached, false),
            ),
            (
                "winch_release_color",
                button_color(17, self.winch_available && self.winch_attached, false),
            ),
            (
                "advanced_close_color",
                button_color(ACTIONS.len() - 1, true, false),
            ),
            (
                "awd_color",
                button_color(0, self.awd_available, self.awd_active),
            ),
            (
                "diff_color",
                button_color(1, self.diff_available, self.diff_locked),
            ),
            (
                "park_color",
                button_color(2, self.park_available, self.park_active),
            ),
            (
                "gear_auto_color",
                button_color(
                    3,
                    self.gear_available,
                    self.has_telemetry && self.selected_gear == None,
                ),
            ),
            (
                "gear_reverse_color",
                button_color(
                    4,
                    self.gear_available,
                    self.has_telemetry && self.selected_gear == Some(-1),
                ),
            ),
            (
                "gear_neutral_color",
                button_color(
                    5,
                    self.gear_available,
                    self.has_telemetry && self.selected_gear == Some(0),
                ),
            ),
            (
                "gear_one_color",
                button_color(
                    6,
                    self.gear_available,
                    self.has_telemetry && self.selected_gear == Some(1),
                ),
            ),
            (
                "gear_two_color",
                button_color(
                    7,
                    self.gear_available,
                    self.has_telemetry && self.selected_gear == Some(2),
                ),
            ),
            (
                "gear_three_color",
                button_color(
                    8,
                    self.gear_available,
                    self.has_telemetry && self.selected_gear == Some(3),
                ),
            ),
            (
                "gear_four_color",
                button_color(
                    9,
                    self.gear_available,
                    self.has_telemetry && self.selected_gear == Some(4),
                ),
            ),
            (
                "gear_five_color",
                button_color(
                    10,
                    self.gear_available,
                    self.has_telemetry && self.selected_gear == Some(5),
                ),
            ),
        ];
        for (name, value) in values {
            if let Err(error) = registry.set(owner, name, value) {
                log::warn!("Vehicle HUD #{owner}.{name}: {error}");
            }
        }
    }
}

/// Route mouse click and hover only from the reserved HUD canvas.
pub(super) fn handle_event(world: &mut World, event: &graphon_ui::UiEvent) -> bool {
    use graphon_ui::UiEventKind::{Click, Hover};
    if !matches!(event.kind, Click | Hover) || !world.playing {
        return false;
    }
    let Some((head, path)) = event.path.split_once('/') else {
        return false;
    };
    let Some(owner) = head.strip_prefix('#').and_then(|id| id.parse::<u64>().ok()) else {
        return false;
    };
    if !world.canvas_of(owner).is_some_and(owns_canvas) {
        return false;
    }
    if path == "open_advanced" {
        if event.kind == Click {
            if world.vehicle_advanced.chassis.is_some() {
                close(world);
            } else {
                open(world);
            }
        }
        return true;
    }
    if let Some(index) = path
        .strip_prefix("map_marker_")
        .and_then(|value| value.parse::<usize>().ok())
    {
        reconcile(world);
        if event.kind == Click {
            if world.vehicle_advanced.chassis.is_some() {
                let mut offroad = std::mem::take(&mut world.vehicle_advanced.offroad);
                offroad.select_marker(world, index);
                world.vehicle_advanced.offroad = offroad;
            }
        }
        return true;
    }
    let Some(index) = ACTIONS.iter().position(|action| action.path == path) else {
        return false;
    };
    reconcile(world);
    if world.vehicle_advanced.chassis.is_some() {
        world.vehicle_advanced.selected = index;
        if event.kind == Click {
            activate(world, index);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset_ids::AssetRegistry;
    use crate::scene::SceneData;
    use graphon_behavior::vehicle_debug::VehicleWheelTelemetry;
    use graphon_ui::UiValue;

    fn report(chassis: u64, speed_mps: f32, gear: i32) -> VehicleTelemetry {
        VehicleTelemetry {
            chassis,
            speed_mps,
            forward_speed_mps: speed_mps,
            rpm: 1234.0,
            peak_longitudinal_slip: 0.12,
            peak_lateral_slip_rad: 0.10,
            gear,
            requested_gear: gear,
            automatic: true,
            awd_available: true,
            diff_lock_available: true,
            parking_brake_available: true,
            gear_selector_available: true,
            drive_layout: DriveLayout::Awd,
            differential: DifferentialMode::Open,
            parking_brake: false,
            throttle: 0.75,
            brake: 0.25,
            steer: 0.0,
            handbrake: 1.0,
            esc_brake_total: 0.0,
            grounded_wheels: 4,
            wheels: [VehicleWheelTelemetry {
                abs_pressure: 1.0,
                ..Default::default()
            }; 4],
        }
    }

    fn assert_property(world: &World, owner: u64, path: &str, expected: UiValue) {
        let ui = world.ui.borrow();
        let runtime = ui.as_ref().expect("HUD runtime");
        assert_eq!(
            runtime.get_property(&format!("#{owner}/{path}")).unwrap(),
            expected,
            "{path}"
        );
    }

    #[test]
    fn vehicle_hud_projects_real_values_and_reverse_neutral() {
        let mut telemetry = report(40, 10.0, -1);
        telemetry.wheels[0].abs_pressure = 0.5;
        telemetry.wheels[1].tcs_cut = 0.1;
        telemetry.esc_brake_total = 10.0;
        let state = VehicleHudState::from_vehicle("Truck", Some(&telemetry));
        assert_eq!(state.speed_kmh, 36);
        assert_eq!(state.rpm, 1234);
        assert_eq!(state.gear, "R");
        assert_eq!(state.throttle, 0.75);
        assert_eq!(state.brake, 0.25);
        assert!(state.handbrake && state.abs_active && state.tcs_active && state.esc_active);
        telemetry.gear = 0;
        assert_eq!(
            VehicleHudState::from_vehicle("Truck", Some(&telemetry)).gear,
            "N"
        );
    }

    #[test]
    fn vehicle_advanced_mode_routes_input_and_rejects_unavailable_actions() {
        let assets = super::super::ui_assets_root();
        let source = std::fs::read_to_string(assets.join("scenes/vehicle_character_test.ges"))
            .expect("vehicle test scene");
        let scene = SceneData::from_ges_str(&source, &AssetRegistry::empty()).unwrap();
        let canvas = scene
            .groups
            .iter()
            .find(|group| group.canvas.as_ref().is_some_and(owns_canvas))
            .expect("authored HUD canvas");
        let owner = canvas.id;
        let doc = canvas.canvas.as_ref().unwrap().doc.clone();
        let mut world = World::from_scene(&scene);
        world.load_ui_source(&doc).unwrap();
        let car = world
            .instances
            .iter()
            .find(|object| object.tags.iter().any(|tag| tag == "vehicle"))
            .unwrap()
            .id;
        world.playing = true;
        let mut input = crate::input::InputState::default();
        input.set_action("vehicle_advanced", true);
        assert!(!update_input(&mut world, &input));
        assert!(world.vehicle_advanced.chassis.is_none());
        world
            .instances
            .iter_mut()
            .find(|object| object.id == car)
            .unwrap()
            .tags
            .push("vehicle.occupied".into());
        let mut telemetry = report(car, 0.0, 1);
        telemetry.awd_available = false;
        world.vehicle_telemetry.insert(car, telemetry);
        assert!(update_input(&mut world, &input));
        assert_eq!(world.vehicle_advanced.chassis, Some(car));
        assert_eq!(world.cursor_capture_request, Some(false));
        world.sync_ui_bindings();
        assert_property(&world, owner, "advanced_panel.visible", UiValue::Bool(true));
        assert_property(
            &world,
            owner,
            "advanced_hint.text.value",
            UiValue::Str("Нет переключаемого полного привода".into()),
        );
        let mut accept = crate::input::InputState::default();
        accept.set_action("vehicle_advanced_accept", true);
        assert!(update_input(&mut world, &accept));
        assert!(world.vehicle_drivetrain_commands.is_empty());

        let mut next = crate::input::InputState::default();
        next.set_action("vehicle_advanced_next", true);
        assert!(update_input(&mut world, &next));
        assert_eq!(world.vehicle_advanced.selected, 1);
        assert!(update_input(&mut world, &accept));
        assert_eq!(
            graphon_behavior::BgHost::vehicle_take_drivetrain_commands(&mut world, car),
            vec![DrivetrainCommand::ToggleDiffLock]
        );

        let event = graphon_ui::UiEvent {
            kind: graphon_ui::UiEventKind::Hover,
            path: format!("#{owner}/toggle_park"),
            value: None,
            index: None,
        };
        assert!(handle_event(&mut world, &event));
        assert_eq!(world.vehicle_advanced.selected, 2);
        assert!(world.vehicle_drivetrain_commands.is_empty());

        world
            .ui
            .borrow_mut()
            .as_mut()
            .unwrap()
            .set_viewport([960.0, 540.0]);
        let brake_index = ACTIONS
            .iter()
            .position(|a| a.path == "offroad_trailer_brake")
            .unwrap();
        for _ in world.vehicle_advanced.selected..brake_index {
            assert!(update_input(&mut world, &next));
        }
        assert_eq!(world.vehicle_advanced.selected, brake_index);
        world.sync_ui_bindings();
        {
            let mut ui = world.ui.borrow_mut();
            let ui = ui.as_mut().unwrap();
            let index = ui
                .doc()
                .find(&format!("#{owner}/offroad_trailer_brake"))
                .unwrap();
            let rect = ui.layout_rect(index).unwrap();
            assert!(rect.y >= 52.0 && rect.y + rect.h <= 540.0);
        }

        let mut cancel = crate::input::InputState::default();
        cancel.set_action("vehicle_advanced_cancel", true);
        cancel.set_action("vehicle_exit", true);
        world.play_update(&cancel, 1.0 / 60.0);
        assert!(world.vehicle_advanced.chassis.is_none());
        assert_eq!(world.cursor_capture_request, Some(true));
        assert!(!world.play_input_state.action("vehicle_exit"));
        world.play_update(&cancel, 1.0 / 60.0);
        assert!(!world.play_input_state.action("vehicle_exit"));
        world.sync_ui_bindings();
        assert_property(
            &world,
            owner,
            "advanced_panel.visible",
            UiValue::Bool(false),
        );
        assert!(world.remove_tag(car, "vehicle.occupied"));
        assert!(!owns_navigation(&world));
    }

    #[test]
    fn vehicle_hud_scene_binding_follows_possession_and_resets() {
        let assets = super::super::ui_assets_root();
        let source = std::fs::read_to_string(assets.join("scenes/vehicle_character_test.ges"))
            .expect("vehicle test scene");
        let scene = SceneData::from_ges_str(&source, &AssetRegistry::empty()).unwrap();
        let canvas = scene
            .groups
            .iter()
            .find(|group| group.canvas.as_ref().is_some_and(owns_canvas))
            .expect("authored HUD canvas");
        let owner = canvas.id;
        let doc = canvas.canvas.as_ref().unwrap().doc.clone();
        let mut world = World::from_scene(&scene);
        world.load_ui_source(&doc).unwrap();
        assert_property(&world, owner, "hud.visible", UiValue::Bool(false));

        let cars: Vec<_> = world
            .instances
            .iter()
            .enumerate()
            .filter(|(_, object)| object.tags.iter().any(|tag| tag == "vehicle"))
            .map(|(index, _)| index)
            .collect();
        assert!(cars.len() >= 2);
        let first = cars[0];
        let second = cars[1];
        let first_id = world.instances[first].id;
        let second_id = world.instances[second].id;
        world.playing = true;
        world
            .vehicle_telemetry
            .insert(first_id, report(first_id, 10.0, 2));
        world.sync_ui_bindings();
        assert_property(&world, owner, "hud.visible", UiValue::Bool(false));

        world.instances[first].tags.push("vehicle.occupied".into());
        world.sync_ui_bindings();
        let click = graphon_ui::UiEvent {
            kind: graphon_ui::UiEventKind::Click,
            path: format!("#{owner}/gear_reverse"),
            value: None,
            index: None,
        };
        assert!(handle_event(&mut world, &click));
        assert!(world.vehicle_drivetrain_commands.is_empty());
        open(&mut world);
        world.sync_ui_bindings();
        assert_property(&world, owner, "compass_panel.visible", UiValue::Bool(true));
        assert_property(&world, owner, "offroad_map.visible", UiValue::Bool(true));
        assert_property(&world, owner, "map_marker_0.visible", UiValue::Bool(true));
        assert_property(&world, owner, "map_road_0.visible", UiValue::Bool(true));
        assert!(handle_event(&mut world, &click));
        assert_eq!(
            graphon_behavior::BgHost::vehicle_take_drivetrain_commands(&mut world, first_id),
            vec![DrivetrainCommand::SelectGear(TransmissionGear::Reverse)],
        );
        assert!(
            graphon_behavior::BgHost::vehicle_take_drivetrain_commands(&mut world, first_id)
                .is_empty()
        );
        assert!(!world.vehicle_drivetrain_commands.contains_key(&second_id));
        assert_property(&world, owner, "hud.visible", UiValue::Bool(true));
        assert_property(&world, owner, "speed.text.value", UiValue::Str("36".into()));
        assert_property(
            &world,
            owner,
            "winch_status.text.value",
            UiValue::Str("Лебёдка: свободна".into()),
        );
        assert_property(
            &world,
            owner,
            "winch_load.progress_bar.value",
            UiValue::F32(0.0),
        );
        assert_property(
            &world,
            owner,
            "fuel_status.text.value",
            UiValue::Str("Ресурсы не активны".into()),
        );
        assert_property(
            &world,
            owner,
            "fuel_level.progress_bar.value",
            UiValue::F32(0.0),
        );
        assert_property(&world, owner, "gear.text.value", UiValue::Str("2".into()));
        assert_property(
            &world,
            owner,
            "throttle.progress_bar.value",
            UiValue::F32(0.75),
        );

        close(&mut world);
        world.instances[first]
            .tags
            .retain(|tag| tag != "vehicle.occupied");
        world.instances[second].tags.push("vehicle.occupied".into());
        world.sync_ui_bindings();
        assert_property(&world, owner, "readings.visible", UiValue::Bool(false));
        assert_property(&world, owner, "pending.visible", UiValue::Bool(true));
        world
            .vehicle_telemetry
            .insert(second_id, report(second_id, 5.0, -1));
        world.sync_ui_bindings();
        assert_property(&world, owner, "pending.visible", UiValue::Bool(false));
        assert_property(&world, owner, "speed.text.value", UiValue::Str("18".into()));
        assert_property(&world, owner, "gear.text.value", UiValue::Str("R".into()));

        open(&mut world);
        assert!(handle_event(&mut world, &click));
        assert!(world.vehicle_drivetrain_commands.contains_key(&second_id));
        assert!(world.remove_tag(second_id, "vehicle.occupied"));
        assert!(!world.vehicle_drivetrain_commands.contains_key(&second_id));
        reconcile(&mut world);
        assert!(world.vehicle_advanced.chassis.is_none());
        assert!(handle_event(&mut world, &click));
        assert!(world.vehicle_drivetrain_commands.is_empty());
        world.sync_ui_bindings();
        assert_property(&world, owner, "hud.visible", UiValue::Bool(false));
        assert_property(&world, owner, "compass_panel.visible", UiValue::Bool(false));
        assert_property(&world, owner, "offroad_map.visible", UiValue::Bool(false));
        world.instances[first].tags.push("vehicle.occupied".into());
        world.sync_ui_bindings();
        assert_property(&world, owner, "hud.visible", UiValue::Bool(true));
        world.playing = false;
        world.sync_ui_bindings();
        assert_property(&world, owner, "hud.visible", UiValue::Bool(false));
        world.rebuild_ui();
        assert_property(&world, owner, "hud.visible", UiValue::Bool(false));
    }
}
