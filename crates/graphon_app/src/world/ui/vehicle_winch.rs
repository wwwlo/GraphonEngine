//! Possession-scoped winch. Authored mounts are direct non-physics children;
//! anchors are explicitly tagged physics bodies. All forces use solver poses.
use super::World;
use glam::Vec3;
use graphon_physics::BodyKind;

const MOUNT_TAG: &str = "vehicle.winch.mount";
const ANCHOR_TAG: &str = "vehicle.winch.anchor";
const MIN_LENGTH: f32 = 0.5;
const MAX_LENGTH: f32 = 20.0;
const REEL_SPEED: f32 = 1.0;
const SPRING_PER_KG: f32 = 25.0;
const DAMPER_PER_KG: f32 = 6.0;
const MAX_PULL_PER_KG: f32 = 12.0;
const BREAK_EXTENSION: f32 = 2.5;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Reel {
    #[default]
    Hold,
    In,
    Out,
}

#[derive(Debug, Default)]
pub(super) struct WinchState {
    chassis: Option<u64>,
    mount: Option<u64>,
    anchor: Option<u64>,
    length: Option<f32>,
    reel: Reel,
    tension: f32,
    limit: f32,
    message: &'static str,
}

fn tagged(object: &super::super::WorldObject, tag: &str) -> bool {
    object.enabled && object.tags.iter().any(|value| value == tag)
}

fn mounts(world: &World, chassis: u64) -> impl Iterator<Item = u64> + '_ {
    world
        .instances
        .iter()
        .filter(move |object| {
            object.parent == Some(chassis) && object.physics.is_none() && tagged(object, MOUNT_TAG)
        })
        .map(|object| object.id)
}

pub(super) fn has_mount(world: &World, chassis: u64) -> bool {
    mounts(world, chassis).next().is_some()
}

fn mount_position(world: &World, chassis: u64, mount: u64) -> Option<Vec3> {
    let object = world.instances.iter().find(|object| {
        object.id == mount
            && object.parent == Some(chassis)
            && object.physics.is_none()
            && tagged(object, MOUNT_TAG)
    })?;
    let pose = world.play_physics.as_ref()?.body_transform(chassis)?;
    let position = (pose * object.local).transform_point3(Vec3::ZERO);
    position.is_finite().then_some(position)
}

fn anchor_position(world: &World, chassis: u64, anchor: u64) -> Option<Vec3> {
    let object = world
        .instances
        .iter()
        .find(|object| object.id == anchor && anchor != chassis && tagged(object, ANCHOR_TAG))?;
    if object.physics?.sensor {
        return None;
    }
    let position = world
        .play_physics
        .as_ref()?
        .body_transform(anchor)?
        .transform_point3(Vec3::ZERO);
    position.is_finite().then_some(position)
}

fn next_id(ids: &[u64], current: Option<u64>) -> Option<u64> {
    let index = current.and_then(|id| ids.iter().position(|&candidate| candidate == id));
    ids.get(index.map_or(0, |i| (i + 1) % ids.len())).copied()
}

/// A cable can pull but never push. Damping uses relative endpoint velocity.
fn cable_force(extension: f32, separating_speed: f32, mass: f32) -> f32 {
    if !extension.is_finite()
        || !separating_speed.is_finite()
        || !mass.is_finite()
        || mass <= 0.0
        || extension <= 0.0
    {
        return 0.0;
    }
    (mass * (SPRING_PER_KG * extension + DAMPER_PER_KG * separating_speed))
        .clamp(0.0, mass * MAX_PULL_PER_KG)
}

fn reel_length(length: f32, reel: Reel, dt: f32) -> f32 {
    let delta = match reel {
        Reel::Hold => 0.0,
        Reel::In => -REEL_SPEED * dt,
        Reel::Out => REEL_SPEED * dt,
    };
    (length + delta).clamp(MIN_LENGTH, MAX_LENGTH)
}

impl WinchState {
    pub(super) fn chassis(&self) -> Option<u64> {
        self.chassis
    }

    pub(super) fn attached(&self) -> bool {
        self.length.is_some()
    }

    pub(super) fn load(&self) -> f32 {
        if self.limit > 0.0 {
            (self.tension / self.limit).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    fn release(&mut self, message: &'static str) {
        self.length = None;
        self.reel = Reel::Hold;
        self.tension = 0.0;
        self.limit = 0.0;
        self.message = message;
    }

    pub(super) fn command(&mut self, world: &World, chassis: u64, action: &str) {
        if self.chassis != Some(chassis) {
            *self = Self {
                chassis: Some(chassis),
                ..Self::default()
            };
        }
        if !has_mount(world, chassis) {
            self.release("Лебёдка не установлена");
            return;
        }
        if self.attached() {
            match action {
                "winch_in" => self.reel = Reel::In,
                "winch_out" => self.reel = Reel::Out,
                "winch_hold" => self.reel = Reel::Hold,
                "winch_release" => self.release("Трос отцеплен"),
                _ => {}
            }
            return;
        }
        if !matches!(action, "winch_mount" | "winch_anchor" | "winch_attach") {
            return;
        }
        let mut points: Vec<_> = mounts(world, chassis).collect();
        points.sort_unstable();
        if action == "winch_mount" {
            self.mount = next_id(&points, self.mount);
            self.anchor = None;
        } else if !self.mount.is_some_and(|id| points.contains(&id)) {
            self.mount = points.first().copied();
        }
        let Some(position) = self.mount.and_then(|id| mount_position(world, chassis, id)) else {
            self.message = "Нет физической точки крепления";
            return;
        };
        let mut candidates: Vec<_> = world
            .instances
            .iter()
            .filter_map(|object| {
                if !tagged(object, ANCHOR_TAG) {
                    return None;
                }
                let point = anchor_position(world, chassis, object.id)?;
                let distance = point.distance(position);
                (distance >= MIN_LENGTH && distance <= MAX_LENGTH).then_some((object.id, distance))
            })
            .collect();
        candidates.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
        let ids: Vec<_> = candidates.iter().map(|candidate| candidate.0).collect();
        if action == "winch_anchor" {
            self.anchor = next_id(&ids, self.anchor);
        } else if self.anchor.is_none() {
            self.anchor = ids.first().copied();
        } else if !self.anchor.is_some_and(|id| ids.contains(&id)) {
            self.anchor = None;
            self.message = "Якорь вне зоны. Выберите новый";
            return;
        }
        self.message = if self.anchor.is_some() {
            "Якорь выбран"
        } else {
            "Нет якорей в радиусе 20 м"
        };
        if action == "winch_attach" {
            if let Some((_, distance)) = candidates
                .iter()
                .find(|candidate| Some(candidate.0) == self.anchor)
            {
                self.length = Some(*distance);
                self.reel = Reel::Hold;
                self.message = "";
            }
        }
    }

    pub(super) fn hint(&self, world: &World, chassis: u64, action: &str) -> &'static str {
        if !has_mount(world, chassis) {
            return "Лебёдка не установлена";
        }
        let attached = self.chassis == Some(chassis) && self.attached();
        match action {
            "winch_mount" | "winch_anchor" | "winch_attach" if attached => "Сначала отцепите трос",
            "winch_in" | "winch_out" | "winch_hold" | "winch_release" if !attached => {
                "Сначала подключите трос"
            }
            "winch_mount" => "Выбрать следующую точку на кузове",
            "winch_anchor" => "Выбрать следующий якорь в радиусе 20 м",
            "winch_attach" => "Закрепить трос на выбранном якоре",
            "winch_in" => "Сматывать трос до команды Стоп",
            "winch_out" => "Разматывать трос до команды Стоп",
            "winch_hold" => "Зафиксировать длину троса",
            "winch_release" => "Освободить трос",
            _ => "",
        }
    }

    pub(super) fn status(&self, world: &World, chassis: u64) -> String {
        if !has_mount(world, chassis) {
            return "Лебёдка: не установлена".into();
        }
        if self.chassis != Some(chassis) {
            return "Лебёдка: свободна".into();
        }
        if let Some(length) = self.length {
            let mode = match self.reel {
                Reel::Hold => "СТОП",
                Reel::In => "СМОТКА",
                Reel::Out => "РАЗМОТКА",
            };
            format!("{mode} | {length:.1} м | {:.0} Н", self.tension)
        } else if self.message.is_empty() {
            "Лебёдка: свободна".into()
        } else {
            self.message.into()
        }
    }

    pub(super) fn selection(&self, world: &World, chassis: u64) -> String {
        if self.chassis != Some(chassis) {
            return "Точка / якорь: —".into();
        }
        let name = |id| {
            world
                .instances
                .iter()
                .find(|object| Some(object.id) == id)
                .map_or("—", |object| object.name.as_str())
        };
        format!("{} → {}", name(self.mount), name(self.anchor))
    }

    /// Called once per fixed step, after vehicle Behavior and before solver.
    pub(super) fn step(&mut self, world: &mut World, dt: f32) {
        let (Some(chassis), Some(mount), Some(anchor), Some(length)) =
            (self.chassis, self.mount, self.anchor, self.length)
        else {
            return;
        };
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        let Some(a) = mount_position(world, chassis, mount) else {
            self.release("Точка крепления потеряна");
            return;
        };
        let Some(b) = anchor_position(world, chassis, anchor) else {
            self.release("Якорь потерян");
            return;
        };
        let Some(physics) = world.play_physics.as_mut() else {
            self.release("Нет физического мира");
            return;
        };
        let Some(mass) = physics
            .body_mass(chassis)
            .filter(|m| m.is_finite() && *m > 0.0)
        else {
            self.release("Нет динамического кузова");
            return;
        };
        let delta = b - a;
        let distance = delta.length();
        let length = reel_length(length, self.reel, dt);
        if !distance.is_finite()
            || distance > MAX_LENGTH + BREAK_EXTENSION
            || distance - length > BREAK_EXTENSION
        {
            self.release("Трос сорван: перегрузка");
            return;
        }
        self.length = Some(length);
        self.limit = mass * MAX_PULL_PER_KG;
        self.tension = 0.0;
        if distance <= length || distance <= f32::EPSILON {
            return;
        }
        let axis = delta / distance;
        let (Some(va), Some(vb)) = (
            physics.body_velocity_at_point(chassis, a),
            physics.body_velocity_at_point(anchor, b),
        ) else {
            self.release("Физическое тело потеряно");
            return;
        };
        self.tension = cable_force(distance - length, (vb - va).dot(axis), mass);
        if self.tension <= 0.0 {
            return;
        }
        let force = axis * self.tension;
        physics.wake_body(chassis);
        if physics.apply_force_at_point(chassis, force, a)
            && physics.body_kind(anchor) == Some(BodyKind::Dynamic)
        {
            physics.wake_body(anchor);
            physics.apply_force_at_point(anchor, -force, b);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn winch_slack_and_approaching_endpoints_never_push() {
        assert_eq!(cable_force(-1.0, 20.0, 25.0), 0.0);
        assert_eq!(cable_force(0.1, -10.0, 25.0), 0.0);
        assert_eq!(cable_force(f32::NAN, 1.0, 25.0), 0.0);
    }

    #[test]
    fn winch_tension_increases_and_is_limited_by_mass() {
        assert!(cable_force(0.1, 0.0, 25.0) > 0.0);
        assert!(cable_force(0.1, 0.1, 25.0) > cable_force(0.1, 0.0, 25.0));
        assert_eq!(cable_force(2.0, 20.0, 25.0), 300.0);
    }

    #[test]
    fn winch_reel_rate_and_limits() {
        assert_eq!(reel_length(10.0, Reel::In, 0.5), 9.5);
        assert_eq!(reel_length(10.0, Reel::Out, 0.5), 10.5);
        assert_eq!(reel_length(10.0, Reel::Hold, 0.5), 10.0);
        assert_eq!(reel_length(MIN_LENGTH, Reel::In, 1.0), MIN_LENGTH);
        assert_eq!(reel_length(MAX_LENGTH, Reel::Out, 1.0), MAX_LENGTH);
    }

    #[test]
    fn winch_applies_equal_opposite_forces_in_physics_world() {
        use crate::asset_ids::AssetRegistry;
        use crate::scene::SceneData;

        let scene = SceneData::from_ges_str(
            r#"
scene:
  version: 1
  name: Winch physics test
settings:
  camera: {orbit_radius: 10.0, height: 5.0, target: [0.0, 0.0, 0.0]}
  sun: {dir: [0.42, 0.70, 0.58], color: [1.0, 0.96, 0.91], intensity: 7.0}
  ambient: {sky: [0.20, 0.30, 0.44], sky_gain: 0.24, ground: [0.19, 0.17, 0.15], ground_gain: 0.17}
nodes:
- id: 1
  name: Chassis
  kind: mesh
  tags: [vehicle, vehicle.occupied]
  transform: {pos: [0, 5, 0], scale: [1, 1, 1]}
  mesh:
    source: {path: "procedural:cube"}
  physics: {body: dynamic, collider: box, mass: 10}
  children:
  - id: 2
    name: Mount
    kind: mesh
    tags: [vehicle.winch.mount]
    transform: {pos: [0.5, 0, 0], scale: [0.1, 0.1, 0.1]}
    mesh:
      source: {path: "procedural:cube"}
- id: 3
  name: Dynamic anchor
  kind: mesh
  tags: [vehicle.winch.anchor]
  transform: {pos: [5, 5, 0], scale: [1, 1, 1]}
  mesh:
    source: {path: "procedural:cube"}
  physics: {body: dynamic, collider: box, mass: 10}
"#,
            &AssetRegistry::empty(),
        )
        .unwrap();
        let mut world = World::from_scene(&scene);
        world.start_play();
        let mut state = WinchState::default();
        state.command(&world, 1, "winch_attach");
        assert_eq!(state.mount, Some(2));
        assert_eq!(state.anchor, Some(3));
        assert!(state.attached());
        state.command(&world, 1, "winch_in");
        let dt = 1.0 / 60.0;
        state.step(&mut world, dt);
        assert!(state.tension > 0.0);
        let physics = world.play_physics.as_mut().unwrap();
        physics.step(dt);
        let (chassis_v, _) = physics.body_velocities(1).unwrap();
        let (anchor_v, _) = physics.body_velocities(3).unwrap();
        assert!(chassis_v.x > 0.0);
        assert!(anchor_v.x < 0.0);
        let momentum = chassis_v.x * physics.body_mass(1).unwrap()
            + anchor_v.x * physics.body_mass(3).unwrap();
        assert!(momentum.abs() < 0.01, "horizontal momentum: {momentum}");
        state.command(&world, 1, "winch_release");
        assert!(!state.attached());
        assert_eq!(state.tension, 0.0);
    }

    #[test]
    fn winch_selection_wraps_and_release_clears_force() {
        assert_eq!(next_id(&[], None), None);
        assert_eq!(next_id(&[8, 2], Some(2)), Some(8));
        let mut state = WinchState {
            length: Some(5.0),
            reel: Reel::In,
            tension: 10.0,
            ..Default::default()
        };
        state.release("released");
        assert!(!state.attached());
        assert_eq!(state.tension, 0.0);
        assert!(state.reel == Reel::Hold);
    }
}
