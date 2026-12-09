//! Optional Play-session resources for vehicles. UI is a projection of this
//! state, never the source of fuel or damage. All consumption is fixed-step.
use super::World;
use crate::behavior_graph::BgValue;
use glam::Vec3;
use graphon_behavior::vehicle::VehicleController;

const RESOURCE_TAG: &str = "vehicle.resources";
const FUEL_STATION: &str = "vehicle.service.fuel";
const REPAIR_STATION: &str = "vehicle.service.repair";
const SERVICE_RADIUS: f32 = 6.0;
const SERVICE_SPEED: f32 = 0.5;
const IMPACT_THRESHOLD: f32 = 2.5;
const IDLE_LPH: f32 = 1.2;
const LITRES_PER_KWH: f32 = 0.32;
const MAX_LEAK_LPH: f32 = 8.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct ComponentDamage {
    pub engine: f32,
    pub transmission: f32,
    pub suspension: f32,
    pub tires: [f32; 4],
    pub tank: f32,
}

impl ComponentDamage {
    fn is_damaged(self) -> bool {
        self.engine > 0.0
            || self.transmission > 0.0
            || self.suspension > 0.0
            || self.tank > 0.0
            || self.tires.iter().any(|&damage| damage > 0.0)
    }

    fn impact(&mut self, delta_v: f32, local: Vec3) {
        if !delta_v.is_finite() || delta_v <= IMPACT_THRESHOLD || !local.is_finite() {
            return;
        }
        let severity = ((delta_v - IMPACT_THRESHOLD) / 18.0).clamp(0.0, 0.8);
        let add = |value: &mut f32, weight: f32| {
            *value = (*value + severity * weight).min(1.0);
        };
        // Contact point in normalized chassis coordinates: -Z is forward.
        add(&mut self.engine, if local.z < -0.15 { 1.0 } else { 0.2 });
        add(&mut self.transmission, 0.35);
        add(&mut self.suspension, if local.y < 0.0 { 0.85 } else { 0.3 });
        add(&mut self.tank, if local.z > 0.15 { 0.85 } else { 0.1 });
        let wheel = usize::from(local.z >= 0.0) * 2 + usize::from(local.x >= 0.0);
        add(&mut self.tires[wheel], 0.8);
    }

    fn percent(value: f32) -> u32 {
        (value.clamp(0.0, 1.0) * 100.0).round() as u32
    }

    pub(super) fn label(self) -> String {
        format!(
            "ДВС {}%  КПП {}%  Подвеска {}%\nШины ЛП/ПП/ЛЗ/ПЗ {}/{}/{}/{}%  Бак {}%",
            Self::percent(self.engine),
            Self::percent(self.transmission),
            Self::percent(self.suspension),
            Self::percent(self.tires[0]),
            Self::percent(self.tires[1]),
            Self::percent(self.tires[2]),
            Self::percent(self.tires[3]),
            Self::percent(self.tank)
        )
    }

    pub(super) fn maximum(self) -> f32 {
        self.tires.into_iter().fold(
            self.engine
                .max(self.transmission)
                .max(self.suspension)
                .max(self.tank),
            f32::max,
        )
    }
}

#[derive(Clone, Debug)]
pub(super) struct VehicleResources {
    pub capacity_l: f64,
    pub fuel_l: f64,
    pub consumption_lph: f32,
    pub damage: ComponentDamage,
}

impl VehicleResources {
    fn new(capacity_l: f32, fuel_l: f32) -> Self {
        Self {
            capacity_l: f64::from(capacity_l),
            fuel_l: f64::from(fuel_l.clamp(0.0, capacity_l)),
            consumption_lph: 0.0,
            damage: ComponentDamage::default(),
        }
    }

    pub(super) fn fuel_fraction(&self) -> f32 {
        (self.fuel_l / self.capacity_l) as f32
    }

    pub(super) fn tick(&mut self, rpm: f32, torque_nm: f32, dt: f32, engine_on: bool) {
        if !dt.is_finite() || dt <= 0.0 || !rpm.is_finite() || !torque_nm.is_finite() {
            return;
        }
        if self.fuel_l <= 0.0 {
            self.consumption_lph = 0.0;
            return;
        }
        let kw = rpm.max(0.0) * torque_nm.max(0.0) * std::f32::consts::TAU / 60_000.0;
        let engine_rate = if engine_on && self.damage.engine < 1.0 {
            (IDLE_LPH + LITRES_PER_KWH * kw) * (1.0 + 0.5 * self.damage.engine)
        } else {
            0.0
        };
        let leak = self.damage.tank * self.damage.tank * MAX_LEAK_LPH;
        let used = (f64::from(engine_rate + leak) * f64::from(dt) / 3600.0).min(self.fuel_l);
        self.fuel_l = (self.fuel_l - used).max(0.0);
        self.consumption_lph = (used * 3600.0 / f64::from(dt)) as f32;
    }

    fn apply(&self, controller: &mut VehicleController) {
        let engine = if self.fuel_l > 0.0 {
            1.0 - self.damage.engine
        } else {
            0.0
        };
        controller.drivetrain.peak_torque_nm *= engine;
        // A broken gearbox cannot transmit positive engine torque.
        controller.drivetrain.efficiency *= 1.0 - self.damage.transmission;
        let suspension = 1.0 - 0.75 * self.damage.suspension;
        for wheel in &mut controller.wheels {
            wheel.spring_rate *= suspension;
            wheel.damper_rate *= suspension;
        }
        controller.suspension.front_anti_roll_rate *= suspension;
        controller.suspension.rear_anti_roll_rate *= suspension;
    }

    pub(super) fn grip_scales(&self) -> [f32; 4] {
        self.damage.tires.map(|damage| 1.0 - 0.85 * damage)
    }

    pub(super) fn fuel_label(&self) -> String {
        let warning = if self.fuel_l <= 0.0 {
            " | ПУСТО"
        } else if self.fuel_fraction() <= 0.15 {
            " | МАЛО"
        } else {
            ""
        };
        format!(
            "{:.1}/{:.1} л • {:.1} л/ч{warning}",
            self.fuel_l, self.capacity_l, self.consumption_lph
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Service {
    Refuel,
    Repair,
}

impl Service {
    fn tag(self) -> &'static str {
        match self {
            Self::Refuel => FUEL_STATION,
            Self::Repair => REPAIR_STATION,
        }
    }
}

impl World {
    pub(super) fn apply_vehicle_resource_limits(
        &mut self,
        chassis: u64,
        controller: &mut VehicleController,
    ) {
        if !self.playing {
            return;
        }
        if !self.vehicle_resources.contains_key(&chassis) {
            let Some(index) = self.vehicle_object_index(chassis) else {
                return;
            };
            let object = &self.instances[index];
            if !object.enabled || !object.tags.iter().any(|tag| tag == RESOURCE_TAG) {
                return;
            }
            let number = |name, default: f32| match object.script_params.get(name) {
                Some(BgValue::F32(value)) if value.is_finite() => *value,
                _ => default,
            };
            let capacity = number("fuel_capacity_l", 40.0).clamp(0.1, 2000.0);
            let initial = number("initial_fuel_l", capacity);
            self.vehicle_resources
                .insert(chassis, VehicleResources::new(capacity, initial));
        }
        if let Some(resources) = self.vehicle_resources.get(&chassis) {
            resources.apply(controller);
        }
    }

    pub(super) fn vehicle_resource_impact(&mut self, chassis: u64, impulse: f32, point: Vec3) {
        let Some(resources) = self.vehicle_resources.get_mut(&chassis) else {
            return;
        };
        let Some(physics) = self.play_physics.as_ref() else {
            return;
        };
        let Some(mass) = physics
            .body_mass(chassis)
            .filter(|m| *m > 0.0 && m.is_finite())
        else {
            return;
        };
        let Some(pose) = physics.body_transform(chassis) else {
            return;
        };
        resources
            .damage
            .impact(impulse / mass, pose.inverse().transform_point3(point));
    }

    /// Returns the reason a service cannot be performed; the same predicate
    /// gates HUD actions and authoritative mutations.
    pub(super) fn vehicle_service_unavailable(
        &self,
        chassis: u64,
        service: Service,
    ) -> Option<&'static str> {
        let Some(resources) = self.vehicle_resources.get(&chassis) else {
            return Some("Ресурсы для этой машины отключены");
        };
        if !self.playing
            || !self.player_control_enabled
            || !self.has_tag(chassis, "vehicle.occupied", false)
        {
            return Some("Сначала сядьте за руль");
        }
        let Some(physics) = self.play_physics.as_ref() else {
            return Some("Нет физического мира");
        };
        let Some((velocity, angular)) = physics.body_velocities(chassis) else {
            return Some("Нет физического кузова");
        };
        if !velocity.is_finite()
            || !angular.is_finite()
            || velocity.length() > SERVICE_SPEED
            || angular.length() > SERVICE_SPEED
        {
            return Some("Остановите автомобиль");
        }
        let Some(position) = physics.body_position(chassis) else {
            return Some("Нет физического кузова");
        };
        if !self.instances.iter().any(|object| {
            object.enabled
                && object.id != chassis
                && object.tags.iter().any(|tag| tag == service.tag())
                && object
                    .instance
                    .transform
                    .transform_point3(Vec3::ZERO)
                    .distance(position)
                    <= SERVICE_RADIUS
        }) {
            return Some(match service {
                Service::Refuel => "Подъедьте к АЗС (6 м)",
                Service::Repair => "Подъедьте к ремонтной зоне (6 м)",
            });
        }
        match service {
            Service::Refuel if resources.fuel_l >= resources.capacity_l - 0.0001 => {
                Some("Бак уже полный")
            }
            Service::Repair if !resources.damage.is_damaged() => Some("Машина не повреждена"),
            _ => None,
        }
    }

    pub(super) fn vehicle_service(&mut self, chassis: u64, service: Service) -> bool {
        if self.vehicle_service_unavailable(chassis, service).is_some() {
            return false;
        }
        let Some(resources) = self.vehicle_resources.get_mut(&chassis) else {
            return false;
        };
        match service {
            Service::Refuel => resources.fuel_l = resources.capacity_l,
            Service::Repair => resources.damage = ComponentDamage::default(),
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vehicle_resources_fixed_step_fuel_and_power() {
        let mut idle = VehicleResources::new(40.0, 20.0);
        let mut loaded = idle.clone();
        idle.tick(900.0, 0.0, 1.0, true);
        loaded.tick(3000.0, 100.0, 1.0, true);
        assert!(loaded.fuel_l < idle.fuel_l);
        assert!(loaded.consumption_lph > idle.consumption_lph);
        let mut split = VehicleResources::new(40.0, 20.0);
        for _ in 0..60 {
            split.tick(3000.0, 100.0, 1.0 / 60.0, true);
        }
        assert!((split.fuel_l - loaded.fuel_l).abs() < 0.0002);
    }

    #[test]
    fn vehicle_resources_empty_tank_disables_torque_not_brakes() {
        let mut resources = VehicleResources::new(10.0, 0.0001);
        resources.tick(6000.0, 200.0, 1.0, true);
        assert_eq!(resources.fuel_l, 0.0);
        let authored = VehicleController::default();
        let mut effective = authored;
        resources.apply(&mut effective);
        assert_eq!(effective.drivetrain.peak_torque_nm, 0.0);
        assert_eq!(
            effective.brakes.max_brake_force,
            authored.brakes.max_brake_force
        );
        assert_eq!(
            effective.wheels[0].spring_rate,
            authored.wheels[0].spring_rate
        );
    }

    #[test]
    fn vehicle_resources_impact_location_and_component_effects() {
        let mut resources = VehicleResources::new(40.0, 20.0);
        resources.damage.impact(1.0, Vec3::ZERO);
        assert_eq!(resources.damage, ComponentDamage::default());
        resources.damage.impact(12.0, Vec3::new(-0.4, -0.4, -0.5));
        assert!(resources.damage.engine > resources.damage.tank);
        assert!(resources.damage.tires[0] > 0.0);
        assert_eq!(resources.damage.tires[1], 0.0);
        let original = VehicleController::default();
        let mut effective = original;
        resources.apply(&mut effective);
        assert!(effective.drivetrain.peak_torque_nm < original.drivetrain.peak_torque_nm);
        assert!(effective.drivetrain.efficiency < original.drivetrain.efficiency);
        assert!(effective.wheels[0].spring_rate < original.wheels[0].spring_rate);
        assert!(resources.grip_scales()[0] < 1.0);
        assert_eq!(resources.grip_scales()[1..], [1.0; 3]);
    }

    #[test]
    fn vehicle_resources_services_require_station_and_stationary_possession() {
        use crate::asset_ids::AssetRegistry;
        use crate::scene::SceneData;

        let scene = SceneData::from_ges_str(
            r#"
scene:
  version: 1
  name: Resource service test
settings:
  camera: {orbit_radius: 10.0, height: 5.0, target: [0.0, 0.0, 0.0]}
  sun: {dir: [0.42, 0.70, 0.58], color: [1.0, 0.96, 0.91], intensity: 7.0}
  ambient: {sky: [0.20, 0.30, 0.44], sky_gain: 0.24, ground: [0.19, 0.17, 0.15], ground_gain: 0.17}
nodes:
- id: 1
  name: Chassis
  kind: mesh
  tags: [vehicle, vehicle.resources]
  transform: {pos: [0, 2, 0], scale: [1, 1, 1]}
  mesh:
    source: {path: "procedural:cube"}
  physics: {body: dynamic, collider: box, mass: 25}
  script_params:
    fuel_capacity_l: 20.0
    initial_fuel_l: 5.0
- id: 2
  name: Workshop
  kind: mesh
  tags: [vehicle.service.repair, vehicle.service.fuel]
  transform: {pos: [3, 2, 0], scale: [1, 1, 1]}
  mesh:
    source: {path: "procedural:cube"}
"#,
            &AssetRegistry::empty(),
        )
        .unwrap();
        let mut world = World::from_scene(&scene);
        world.start_play();
        let mut controller = VehicleController::default();
        world.apply_vehicle_resource_limits(1, &mut controller);
        assert!(world.vehicle_resources.contains_key(&1));
        assert_eq!(world.vehicle_resources[&1].fuel_l, 5.0);
        assert!(!world.vehicle_service(1, Service::Refuel));
        world
            .instances
            .iter_mut()
            .find(|object| object.id == 1)
            .unwrap()
            .tags
            .push("vehicle.occupied".into());
        world.player_control_enabled = true;
        world
            .play_physics
            .as_mut()
            .unwrap()
            .set_body_velocities(1, Vec3::X, Vec3::ZERO);
        assert!(!world.vehicle_service(1, Service::Refuel));
        world
            .play_physics
            .as_mut()
            .unwrap()
            .set_body_velocities(1, Vec3::ZERO, Vec3::ZERO);
        assert!(world.vehicle_service(1, Service::Refuel));
        assert_eq!(world.vehicle_resources[&1].fuel_l, 20.0);
        assert!(!world.vehicle_service(1, Service::Refuel));
        world.vehicle_resource_impact(1, 250.0, Vec3::new(0.0, 2.0, -0.5));
        assert!(world.vehicle_resources[&1].damage.engine > 0.0);
        let station = world
            .instances
            .iter_mut()
            .find(|object| object.id == 2)
            .unwrap();
        station.enabled = false;
        assert!(!world.vehicle_service(1, Service::Repair));
        world
            .instances
            .iter_mut()
            .find(|object| object.id == 2)
            .unwrap()
            .enabled = true;
        assert!(world.vehicle_service(1, Service::Repair));
        assert_eq!(
            world.vehicle_resources[&1].damage,
            ComponentDamage::default()
        );
    }

    #[test]
    fn vehicle_resources_large_tank_does_not_round_away_idle_consumption() {
        let mut resources = VehicleResources::new(2000.0, 2000.0);
        resources.tick(900.0, 0.0, 1.0 / 60.0, true);
        assert!(resources.fuel_l < 2000.0);
    }

    #[test]
    fn vehicle_resources_leak_while_unoccupied() {
        let mut resources = VehicleResources::new(40.0, 20.0);
        resources.tick(900.0, 0.0, 1.0, false);
        assert_eq!(resources.fuel_l, 20.0);
        resources.damage.tank = 1.0;
        resources.tick(900.0, 0.0, 1.0, false);
        assert!(resources.fuel_l < 20.0);
        assert!((resources.consumption_lph - MAX_LEAK_LPH).abs() < 0.001);
    }
}
