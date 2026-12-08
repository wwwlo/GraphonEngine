//! Read-only gameplay HUD projection of the latest solved vehicle state.
//! Possession is authoritative; editor selection and unoccupied reports are not.
use super::World;
use crate::scene::SceneCanvas;
use graphon_behavior::vehicle::{DifferentialMode, DriveLayout, DrivetrainCommand, TransmissionGear};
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
            state.awd_active = report.drive_layout == DriveLayout::Awd;
            state.diff_locked = report.differential == DifferentialMode::Locked;
            state.park_active = report.parking_brake;
            state.selected_gear = if report.automatic { None } else { Some(report.requested_gear) };
            state.drive_label = match report.drive_layout {
                DriveLayout::Awd => "AWD",
                DriveLayout::Fwd => "FWD",
                DriveLayout::Rwd => "RWD",
            }.into();
            state.diff_label = match report.differential {
                DifferentialMode::Open => "OPEN",
                DifferentialMode::LimitedSlip => "LSD",
                DifferentialMode::Locked => "LOCKED",
            }.into();
            state.park_label = if report.parking_brake { "PARK: ON" } else { "PARK: OFF" }.into();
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
        Self::from_vehicle(&vehicle.name, world.vehicle_telemetry.get(&vehicle.id))
    }

    pub(super) fn publish(&self, registry: &mut UiViewModelRegistry, owner: u64) {
        use UiVmValue::{Bool, Color, Float, Int, String as Text};
        let button_color = |active| Color(if active { [0.34, 0.48, 0.28, 1.0] } else { [0.12, 0.17, 0.16, 1.0] });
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
            ("awd_color", button_color(self.awd_active)),
            ("diff_color", button_color(self.diff_locked)),
            ("park_color", button_color(self.park_active)),
            ("gear_auto_color", button_color(self.has_telemetry && self.selected_gear == None)),
            ("gear_reverse_color", button_color(self.has_telemetry && self.selected_gear == Some(-1))),
            ("gear_neutral_color", button_color(self.has_telemetry && self.selected_gear == Some(0))),
            ("gear_one_color", button_color(self.has_telemetry && self.selected_gear == Some(1))),
            ("gear_two_color", button_color(self.has_telemetry && self.selected_gear == Some(2))),
            ("gear_three_color", button_color(self.has_telemetry && self.selected_gear == Some(3))),
            ("gear_four_color", button_color(self.has_telemetry && self.selected_gear == Some(4))),
            ("gear_five_color", button_color(self.has_telemetry && self.selected_gear == Some(5))),
        ];
        for (name, value) in values {
            if let Err(error) = registry.set(owner, name, value) {
                log::warn!("Vehicle HUD #{owner}.{name}: {error}");
            }
        }
    }
}

/// Only clicks from the reserved HUD canvas become commands. The target
/// is the occupied live chassis, never the editor selection or canvas id.
pub(super) fn handle_event(world: &mut World, event: &graphon_ui::UiEvent) -> bool {
    if event.kind != graphon_ui::UiEventKind::Click || !world.playing {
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
    let command = match path {
        "toggle_awd" => DrivetrainCommand::ToggleAwd,
        "toggle_diff" => DrivetrainCommand::ToggleDiffLock,
        "toggle_park" => DrivetrainCommand::ToggleParkingBrake,
        "gear_auto" => DrivetrainCommand::Automatic,
        "gear_reverse" => DrivetrainCommand::SelectGear(TransmissionGear::Reverse),
        "gear_neutral" => DrivetrainCommand::SelectGear(TransmissionGear::Neutral),
        "gear_one" => DrivetrainCommand::SelectGear(TransmissionGear::Forward1),
        "gear_two" => DrivetrainCommand::SelectGear(TransmissionGear::Forward2),
        "gear_three" => DrivetrainCommand::SelectGear(TransmissionGear::Forward3),
        "gear_four" => DrivetrainCommand::SelectGear(TransmissionGear::Forward4),
        "gear_five" => DrivetrainCommand::SelectGear(TransmissionGear::Forward5),
        "resume_camera" => {
            if world.instances.iter().any(|object| {
                object.enabled && object.tags.iter().any(|tag| tag == "vehicle.occupied")
            }) {
                world.cursor_capture_request = Some(true);
            }
            return true;
        }
        _ => return false,
    };
    let mut occupied = world.instances.iter().filter(|object| {
        object.enabled && object.tags.iter().any(|tag| tag == "vehicle.occupied")
    });
    let Some(chassis) = occupied.next().map(|object| object.id) else {
        return true;
    };
    if occupied.next().is_some() || !world.vehicle_telemetry.contains_key(&chassis) {
        return true;
    }
    let queue = world.vehicle_drivetrain_commands.entry(chassis).or_default();
    if queue.len() < 32 {
        queue.push(command);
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
        assert_eq!(
            graphon_behavior::BgHost::vehicle_take_drivetrain_commands(&mut world, first_id),
            vec![DrivetrainCommand::SelectGear(TransmissionGear::Reverse)],
        );
        assert!(graphon_behavior::BgHost::vehicle_take_drivetrain_commands(&mut world, first_id).is_empty());
        assert!(!world.vehicle_drivetrain_commands.contains_key(&second_id));
        assert_property(&world, owner, "hud.visible", UiValue::Bool(true));
        assert_property(&world, owner, "speed.text.value", UiValue::Str("36".into()));
        assert_property(&world, owner, "gear.text.value", UiValue::Str("2".into()));
        assert_property(
            &world,
            owner,
            "throttle.progress_bar.value",
            UiValue::F32(0.75),
        );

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

        assert!(handle_event(&mut world, &click));
        assert!(world.vehicle_drivetrain_commands.contains_key(&second_id));
        assert!(world.remove_tag(second_id, "vehicle.occupied"));
        assert!(!world.vehicle_drivetrain_commands.contains_key(&second_id));
        assert!(handle_event(&mut world, &click));
        assert!(world.vehicle_drivetrain_commands.is_empty());
        world.sync_ui_bindings();
        assert_property(&world, owner, "hud.visible", UiValue::Bool(false));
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
