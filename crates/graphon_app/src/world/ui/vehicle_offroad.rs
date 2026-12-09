//! Off-road navigation and equipment. Only possession-scoped commands can
//! create links; links remain with their physical chassis across driver changes.
use super::World;
use glam::{Mat4, Vec3};
use graphon_physics::BodyKind;
use std::collections::{BTreeMap, BTreeSet};

const VEHICLE: &str = "vehicle";
const HITCH: &str = "vehicle.hitch";
const DRAWBAR: &str = "vehicle.trailer.drawbar";
const TRAILER: &str = "vehicle.trailer";
const CRANE: &str = "vehicle.cargo.lift";
const CARGO: &str = "vehicle.cargo";
const STOP_SPEED: f32 = 0.5;
const COUPLE_RANGE: f32 = 1.25;
const CARGO_RANGE: f32 = 2.5;
const MAX_LIFT: f32 = 1.5;
pub(super) const MAP_SLOTS: usize = 24;
pub(super) const ROAD_SLOTS: usize = 12;
const MAP_SIZE: f32 = 264.0;

#[derive(Clone, Copy, Debug)]
struct Link {
    source: u64,
    target: u64,
    target_point: Option<u64>,
    lift: f32,
}

#[derive(Debug, Default)]
pub(super) struct OffroadState {
    selected: Option<u64>,
    hitches: BTreeMap<u64, Link>,
    trailer_brakes: BTreeSet<u64>,
    map_slots: Vec<u64>,
    cargo: BTreeMap<u64, Link>,
    message: &'static str,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct MapMarker {
    pub id: u64,
    pub offsets: [f32; 4],
    pub label: String,
    pub color: [f32; 4],
    pub vehicle: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct MapData {
    pub markers: Vec<MapMarker>,
    pub roads: Vec<[f32; 4]>,
    pub span_m: f32,
}

fn tagged(object: &super::super::WorldObject, tag: &str) -> bool {
    object.enabled && object.tags.iter().any(|value| value == tag)
}

fn vehicle_ids(world: &World) -> Vec<u64> {
    let mut ids: Vec<_> = world
        .instances
        .iter()
        .filter(|o| tagged(o, VEHICLE))
        .map(|o| o.id)
        .filter(|id| world.vehicle_telemetry.contains_key(id))
        .collect();
    ids.sort_unstable();
    ids
}

fn pose(world: &World, id: u64) -> Option<Mat4> {
    let object = world.instances.iter().find(|o| o.id == id && o.enabled)?;
    let pose = world
        .play_physics
        .as_ref()
        .and_then(|physics| physics.body_transform(id))
        .unwrap_or(object.instance.transform);
    pose.is_finite().then_some(pose)
}

fn stopped(world: &World, id: u64) -> bool {
    world
        .play_physics
        .as_ref()
        .and_then(|p| p.body_velocities(id))
        .is_some_and(|(v, w)| {
            v.is_finite() && w.is_finite() && v.length() <= STOP_SPEED && w.length() <= STOP_SPEED
        })
}

fn dynamic(world: &World, id: u64) -> bool {
    world
        .play_physics
        .as_ref()
        .is_some_and(|p| p.body_kind(id) == Some(BodyKind::Dynamic))
}

fn socket(world: &World, owner: u64, tag: &str) -> Option<u64> {
    world
        .instances
        .iter()
        .filter(|o| o.parent == Some(owner) && o.physics.is_none() && tagged(o, tag))
        .map(|o| o.id)
        .min()
}

fn socket_position(world: &World, owner: u64, point: u64, tag: &str) -> Option<Vec3> {
    let object = world.instances.iter().find(|o| {
        o.id == point && o.parent == Some(owner) && o.physics.is_none() && tagged(o, tag)
    })?;
    let position = (pose(world, owner)? * object.local).transform_point3(Vec3::ZERO);
    position.is_finite().then_some(position)
}

fn name(world: &World, id: u64) -> &str {
    world
        .instances
        .iter()
        .find(|o| o.id == id)
        .map_or("—", |o| o.name.as_str())
}

fn unique_camera(world: &World, chassis: u64) -> Option<u64> {
    let mut cameras = world
        .cameras
        .iter()
        .filter(|c| c.parent == Some(chassis) && c.tags.iter().any(|t| t == "vehicle.camera"));
    let id = cameras.next()?.id;
    cameras.next().is_none().then_some(id)
}

fn switch_unavailable(world: &World, current: u64, target: u64) -> Option<&'static str> {
    if !world.playing
        || !world.player_control_enabled
        || !world.has_tag(current, "vehicle.occupied", false)
    {
        return Some("Нет управления машиной");
    }
    if current == target {
        return Some("Уже за рулём");
    }
    if !vehicle_ids(world).contains(&target) || !dynamic(world, target) {
        return Some("Автомобиль недоступен");
    }
    if !stopped(world, current) || !stopped(world, target) {
        return Some("Остановите обе машины");
    }
    if world.has_tag(target, "vehicle.occupied", false) || unique_camera(world, target).is_none() {
        return Some("Нет свободной камеры");
    }
    // The disabled driver is kept by the existing possession system. On
    // normal exit its safe-exit code finds the player and player camera by tag.
    if world
        .instances
        .iter()
        .filter(|o| o.tags.iter().any(|t| t == "player") && !o.enabled)
        .count()
        != 1
    {
        return Some("Нет единственного водителя");
    }
    None
}

fn switch_vehicle(world: &mut World, current: u64, target: u64) -> bool {
    if switch_unavailable(world, current, target).is_some() {
        return false;
    }
    let Some(camera) = unique_camera(world, target) else {
        return false;
    };
    let old_camera = world.play_source_camera_id();
    if !world.activate_play_camera(camera) {
        return false;
    }
    if !world.add_tag(target, "vehicle.occupied") || !world.remove_tag(current, "vehicle.occupied")
    {
        world.remove_tag(target, "vehicle.occupied");
        if let Some(camera) = old_camera {
            world.activate_play_camera(camera);
        }
        return false;
    }
    world.play_input_state.release_all();
    world.play_fixed_input_state.release_all();
    true
}

pub(super) fn heading(forward: Vec3) -> Option<f32> {
    if !forward.is_finite() || forward.x * forward.x + forward.z * forward.z < 1e-6 {
        return None;
    }
    Some(forward.x.atan2(-forward.z).to_degrees().rem_euclid(360.0))
}

pub(super) fn compass(world: &World, chassis: u64) -> String {
    let Some(angle) = pose(world, chassis).and_then(|m| heading(m.transform_vector3(Vec3::NEG_Z)))
    else {
        return "—".into();
    };
    let directions = ["С", "СВ", "В", "ЮВ", "Ю", "ЮЗ", "З", "СЗ"];
    format!(
        "{} {:03}°",
        directions[((angle / 45.0).round() as usize) % 8],
        (angle.round() as u32) % 360
    )
}

fn marker_kind(object: &super::super::WorldObject) -> Option<(&'static str, [f32; 4], bool)> {
    if tagged(object, VEHICLE) {
        Some(("А", [0.24, 0.48, 0.75, 1.0], true))
    } else if tagged(object, TRAILER) {
        Some(("П", [0.66, 0.49, 0.25, 1.0], false))
    } else if tagged(object, CARGO) {
        Some(("Г", [0.66, 0.49, 0.25, 1.0], false))
    } else if tagged(object, "vehicle.service.fuel") {
        Some(("Т", [0.26, 0.60, 0.32, 1.0], false))
    } else if tagged(object, "vehicle.service.repair") {
        Some(("Р", [0.72, 0.36, 0.20, 1.0], false))
    } else if tagged(object, "vehicle.map.landmark") {
        Some(("·", [0.42, 0.45, 0.42, 1.0], false))
    } else {
        None
    }
}

pub(super) fn map_position(point: Vec3, center: Vec3, span: f32) -> [f32; 2] {
    [
        ((point.x - center.x) / span + 0.5).clamp(0.0, 1.0) * MAP_SIZE,
        ((point.z - center.z) / span + 0.5).clamp(0.0, 1.0) * MAP_SIZE,
    ]
}

pub(super) fn map_data(world: &World, current: u64, selected: Option<u64>) -> MapData {
    let mut points: Vec<_> = world
        .instances
        .iter()
        .filter_map(|object| {
            let kind = marker_kind(object)?;
            let point = pose(world, object.id)?.transform_point3(Vec3::ZERO);
            point.is_finite().then_some((object.id, point, kind))
        })
        .collect();
    // Stable ordering for hit testing; current and selected first, then vehicles,
    // service stations and equipment, then optional scenery landmarks.
    points.sort_by_key(|(id, _, (symbol, _, vehicle))| {
        (
            if *id == current {
                0
            } else if Some(*id) == selected {
                1
            } else if *vehicle {
                2
            } else if *symbol == "·" {
                4
            } else {
                3
            },
            *id,
        )
    });
    points.truncate(MAP_SLOTS);
    // Only the capped set is prioritized. Stable slot order and the actual
    // published ID table prevent a marker click targeting a different car.
    points.sort_by_key(|(id, _, _)| *id);
    let Some((_, first, _)) = points.first().copied() else {
        return MapData::default();
    };
    let mut roads: Vec<_> = world
        .instances
        .iter()
        .filter(|o| tagged(o, "vehicle.map.road"))
        .filter_map(|o| {
            let transform = pose(world, o.id)?;
            let corners = [
                Vec3::new(-0.5, 0.0, -0.5),
                Vec3::new(0.5, 0.0, -0.5),
                Vec3::new(-0.5, 0.0, 0.5),
                Vec3::new(0.5, 0.0, 0.5),
            ]
            .map(|p| transform.transform_point3(p));
            if !corners.iter().all(|p| p.is_finite()) {
                return None;
            }
            let (min, max) = corners
                .into_iter()
                .fold((corners[0], corners[0]), |(min, max), p| {
                    (min.min(p), max.max(p))
                });
            Some((o.id, min, max))
        })
        .collect();
    roads.sort_by_key(|(id, _, _)| *id);
    roads.truncate(ROAD_SLOTS);
    let (min, max) = points.iter().fold((first, first), |(min, max), (_, p, _)| {
        (min.min(*p), max.max(*p))
    });
    let (min, max) = roads.iter().fold((min, max), |(min, max), (_, a, b)| {
        (min.min(*a), max.max(*b))
    });
    let center = (min + max) * 0.5;
    let extent = max - min;
    let span = (extent.x.max(extent.z) * 1.15).max(80.0);
    if !span.is_finite() || !center.is_finite() {
        return MapData::default();
    }
    let roads = roads
        .into_iter()
        .map(|(_, a, b)| {
            let [x0, y0] = map_position(a, center, span);
            let [x1, y1] = map_position(b, center, span);
            [x0, y0, x1, y1]
        })
        .collect();
    let markers = points
        .into_iter()
        .map(|(id, point, (symbol, mut color, vehicle))| {
            let [x, y] = map_position(point, center, span);
            if id == current {
                color = [0.23, 0.70, 0.34, 1.0];
            } else if Some(id) == selected {
                color = [0.92, 0.64, 0.24, 1.0];
            }
            MapMarker {
                id,
                offsets: [x - 8.0, y - 8.0, x + 8.0, y + 8.0],
                label: symbol.into(),
                color,
                vehicle,
            }
        })
        .collect();
    MapData {
        markers,
        roads,
        span_m: span,
    }
}

fn force_for_error(
    error: Vec3,
    relative_velocity: Vec3,
    mass: f32,
    stiffness: f32,
    limit: f32,
) -> Vec3 {
    if !error.is_finite() || !relative_velocity.is_finite() || !mass.is_finite() || mass <= 0.0 {
        return Vec3::ZERO;
    }
    (mass * (error * stiffness + relative_velocity * 8.0)).clamp_length_max(mass * limit)
}

impl OffroadState {
    pub(super) fn selected(&self, world: &World, current: u64) -> Option<u64> {
        let ids = vehicle_ids(world);
        self.selected
            .filter(|id| ids.contains(id))
            .or_else(|| ids.iter().copied().find(|id| *id != current))
    }

    pub(super) fn remember_markers(&mut self, map: &MapData) {
        self.map_slots.clear();
        self.map_slots
            .extend(map.markers.iter().map(|marker| marker.id));
    }

    pub(super) fn select_marker(&mut self, world: &World, index: usize) {
        if let Some(&id) = self.map_slots.get(index) {
            if vehicle_ids(world).contains(&id) {
                self.selected = Some(id);
                self.message = "";
            }
        }
    }

    pub(super) fn trailer_brake(&self, trailer: u64) -> bool {
        !self.hitches.values().any(|link| link.target == trailer)
            || self.trailer_brakes.contains(&trailer)
    }

    pub(super) fn hitch_attached(&self, chassis: u64) -> bool {
        self.hitches.contains_key(&chassis)
    }

    pub(super) fn cargo_attached(&self, chassis: u64) -> bool {
        self.cargo.contains_key(&chassis)
    }

    pub(super) fn trailer_braked(&self, chassis: u64) -> bool {
        self.hitches
            .get(&chassis)
            .is_some_and(|link| self.trailer_brake(link.target))
    }

    pub(super) fn selection_label(&self, world: &World, current: u64) -> String {
        self.selected(world, current)
            .map_or("Нет машин".into(), |id| {
                format!("Выбрано: {}", name(world, id))
            })
    }

    pub(super) fn equipment_label(&self, world: &World, current: u64) -> String {
        let trailer = self.hitches.get(&current).map_or("—".into(), |link| {
            format!(
                "{} / {}",
                name(world, link.target),
                if self.trailer_brake(link.target) {
                    "ТОРМОЗ"
                } else {
                    "СВОБОДЕН"
                }
            )
        });
        let cargo = self.cargo.get(&current).map_or("—".into(), |link| {
            format!("{} / {:.1} м", name(world, link.target), link.lift)
        });
        format!("Прицеп: {trailer}\nГруз: {cargo}\n{}", self.message)
    }

    fn target_available(&self, id: u64) -> bool {
        !self
            .hitches
            .values()
            .chain(self.cargo.values())
            .any(|link| link.target == id)
    }

    fn candidate(&self, world: &World, current: u64, cargo: bool) -> Option<Link> {
        let (source_tag, target_tag, range) = if cargo {
            (CRANE, CARGO, CARGO_RANGE)
        } else {
            (HITCH, TRAILER, COUPLE_RANGE)
        };
        let source = socket(world, current, source_tag)?;
        let a = socket_position(world, current, source, source_tag)?;
        let physics = world.play_physics.as_ref()?;
        let source_mass = physics.body_mass(current)?;
        world
            .instances
            .iter()
            .filter(|o| {
                tagged(o, target_tag)
                    && o.id != current
                    && self.target_available(o.id)
                    && dynamic(world, o.id)
                    && stopped(world, o.id)
            })
            .filter_map(|o| {
                // Refuse loads whose mass would exceed the crane/chassis limit.
                if cargo && physics.body_mass(o.id)? > source_mass * 0.6 {
                    return None;
                }
                let target_point = if cargo {
                    None
                } else {
                    Some(socket(world, o.id, DRAWBAR)?)
                };
                let b = if let Some(point) = target_point {
                    socket_position(world, o.id, point, DRAWBAR)?
                } else {
                    pose(world, o.id)?.transform_point3(Vec3::ZERO)
                };
                let distance = a.distance(b);
                (distance.is_finite() && distance <= range).then_some((
                    distance,
                    Link {
                        source,
                        target: o.id,
                        target_point,
                        lift: 0.0,
                    },
                ))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.target.cmp(&b.1.target)))
            .map(|(_, link)| link)
    }

    pub(super) fn unavailable(
        &self,
        world: &World,
        current: u64,
        action: &str,
    ) -> Option<&'static str> {
        if !world.playing
            || !world.player_control_enabled
            || !dynamic(world, current)
            || !world.has_tag(current, "vehicle.occupied", false)
            || world
                .instances
                .iter()
                .filter(|o| tagged(o, "vehicle.occupied"))
                .count()
                != 1
        {
            return Some("Нет управления машиной");
        }
        match action {
            "offroad_next" => (vehicle_ids(world).len() < 2).then_some("Нет других машин"),
            "offroad_switch" => match self.selected(world, current) {
                Some(target) => switch_unavailable(world, current, target),
                None => Some("Выберите автомобиль"),
            },
            "offroad_hitch" if self.hitches.contains_key(&current) => {
                (!stopped(world, current)).then_some("Остановите автомобиль")
            }
            "offroad_hitch" => {
                if socket(world, current, HITCH).is_none() {
                    Some("Нет фаркопа")
                } else if !stopped(world, current) {
                    Some("Остановите автомобиль")
                } else if self.candidate(world, current, false).is_none() {
                    Some("Подъедьте к дышлу (1,25 м)")
                } else {
                    None
                }
            }
            "offroad_trailer_brake" => {
                if !self.hitches.contains_key(&current) {
                    Some("Подключите прицеп")
                } else if !stopped(world, current) {
                    Some("Остановите автомобиль")
                } else {
                    None
                }
            }
            "offroad_grab" if self.cargo.contains_key(&current) => {
                (!stopped(world, current)).then_some("Остановите автомобиль")
            }
            "offroad_grab" => {
                if socket(world, current, CRANE).is_none() {
                    Some("Нет грузового механизма")
                } else if !stopped(world, current) {
                    Some("Остановите автомобиль")
                } else if self.candidate(world, current, true).is_none() {
                    Some("Нет груза в радиусе 2,5 м")
                } else {
                    None
                }
            }
            "offroad_up" | "offroad_down" => {
                let Some(link) = self.cargo.get(&current) else {
                    return Some("Захватите груз");
                };
                if !stopped(world, current) {
                    Some("Остановите автомобиль")
                } else if action == "offroad_up" && link.lift >= MAX_LIFT {
                    Some("Максимальная высота")
                } else if action == "offroad_down" && link.lift <= 0.0 {
                    Some("Минимальная высота")
                } else {
                    None
                }
            }
            _ => Some("Действие недоступно"),
        }
    }

    pub(super) fn hint(&self, world: &World, current: u64, action: &str) -> &'static str {
        self.unavailable(world, current, action)
            .unwrap_or(match action {
                "offroad_next" => "Выбрать следующую машину на карте",
                "offroad_switch" => "Переключить управление и камеру",
                "offroad_hitch" if self.hitch_attached(current) => {
                    "Отсоединить прицеп и включить его тормоз"
                }
                "offroad_hitch" => "Сцепить ближайший прицеп",
                "offroad_trailer_brake" if self.trailer_braked(current) => {
                    "Отпустить стояночный тормоз прицепа"
                }
                "offroad_trailer_brake" => "Включить стояночный тормоз прицепа",
                "offroad_grab" if self.cargo_attached(current) => "Освободить груз",
                "offroad_grab" => "Захватить ближайший груз",
                "offroad_up" => "Поднять груз на 0,25 м",
                "offroad_down" => "Опустить груз на 0,25 м",
                _ => "",
            })
    }

    /// Returns true only for a successful change of possession.
    pub(super) fn command(&mut self, world: &mut World, current: u64, action: &str) -> bool {
        if let Some(reason) = self.unavailable(world, current, action) {
            self.message = reason;
            return false;
        }
        self.message = "";
        match action {
            "offroad_next" => {
                let ids = vehicle_ids(world);
                let selected = self.selected(world, current);
                let index = ids.iter().position(|id| Some(*id) == selected).unwrap_or(0);
                self.selected = ids.get((index + 1) % ids.len()).copied();
            }
            "offroad_switch" => {
                if let Some(target) = self.selected(world, current) {
                    if switch_vehicle(world, current, target) {
                        self.selected = Some(current);
                        return true;
                    }
                    self.message = "Не удалось переключить камеру";
                }
            }
            "offroad_hitch" => {
                let target = if let Some(link) = self.hitches.remove(&current) {
                    self.trailer_brakes.remove(&link.target);
                    Some(link.target)
                } else if let Some(link) = self.candidate(world, current, false) {
                    self.trailer_brakes.remove(&link.target);
                    self.hitches.insert(current, link);
                    Some(link.target)
                } else {
                    None
                };
                if let (Some(target), Some(physics)) = (target, world.play_physics.as_mut()) {
                    physics.wake_body(target);
                }
            }
            "offroad_trailer_brake" => {
                if let Some(link) = self.hitches.get(&current) {
                    let target = link.target;
                    if !self.trailer_brakes.remove(&target) {
                        self.trailer_brakes.insert(target);
                    }
                    if let Some(physics) = world.play_physics.as_mut() {
                        physics.wake_body(target);
                    }
                }
            }
            "offroad_grab" => {
                if self.cargo.remove(&current).is_none() {
                    if let Some(link) = self.candidate(world, current, true) {
                        self.cargo.insert(current, link);
                    }
                }
            }
            "offroad_up" | "offroad_down" => {
                if let Some(link) = self.cargo.get_mut(&current) {
                    let delta = if action == "offroad_up" { 0.25 } else { -0.25 };
                    link.lift = (link.lift + delta).clamp(0.0, MAX_LIFT);
                }
            }
            _ => {}
        }
        false
    }

    pub(super) fn step(&mut self, world: &mut World, dt: f32) {
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        self.hitches
            .retain(|&chassis, link| step_link(world, chassis, link, false));
        self.cargo
            .retain(|&chassis, link| step_link(world, chassis, link, true));
        let hitches = &self.hitches;
        self.trailer_brakes
            .retain(|id| hitches.values().any(|link| link.target == *id));
    }
}

fn step_link(world: &mut World, chassis: u64, link: &Link, cargo: bool) -> bool {
    if !dynamic(world, chassis)
        || !dynamic(world, link.target)
        || !world.has_tag(link.target, if cargo { CARGO } else { TRAILER }, false)
    {
        return false;
    }
    let tag = if cargo { CRANE } else { HITCH };
    let Some(a) = socket_position(world, chassis, link.source, tag) else {
        return false;
    };
    let Some(target_pose) = pose(world, link.target) else {
        return false;
    };
    let b = if let Some(point) = link.target_point {
        let Some(point) = socket_position(world, link.target, point, DRAWBAR) else {
            return false;
        };
        point
    } else {
        target_pose.transform_point3(Vec3::ZERO)
    };
    let desired = a + Vec3::Y * link.lift;
    let error = desired - b;
    if !error.is_finite() || error.length() > 5.0 {
        return false;
    }
    let Some(physics) = world.play_physics.as_mut() else {
        return false;
    };
    let (Some(ma), Some(mb), Some(va), Some(vb)) = (
        physics.body_mass(chassis),
        physics.body_mass(link.target),
        physics.body_velocity_at_point(chassis, a),
        physics.body_velocity_at_point(link.target, b),
    ) else {
        return false;
    };
    if !ma.is_finite() || !mb.is_finite() || ma <= 0.0 || mb <= 0.0 {
        return false;
    }
    let effective_mass = ma.min(mb);
    let mut force = force_for_error(error, va - vb, effective_mass, 40.0, 35.0);
    if cargo {
        // Counterbalance gravity while held; reaction is applied to the crane.
        force += Vec3::Y * (mb * 9.81);
        force = force.clamp_length_max(effective_mass * 45.0);
    }
    if !force.is_finite() {
        return false;
    }
    if force.length_squared() > 1e-6 {
        physics.wake_body(chassis);
        physics.wake_body(link.target);
        if !physics.apply_force_at_point(link.target, force, b) {
            return false;
        }
        if !physics.apply_force_at_point(chassis, -force, a) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    fn test_world() -> World {
        use crate::asset_ids::AssetRegistry;
        use crate::scene::SceneData;

        let scene = SceneData::from_ges_str(
            r#"
scene:
  version: 1
  name: Offroad physics test
settings:
  camera: {orbit_radius: 10.0, height: 5.0, target: [0.0, 0.0, 0.0]}
  sun: {dir: [0.42, 0.70, 0.58], color: [1.0, 0.96, 0.91], intensity: 7.0}
  ambient: {sky: [0.20, 0.30, 0.44], sky_gain: 0.24, ground: [0.19, 0.17, 0.15], ground_gain: 0.17}
nodes:
- id: 1
  name: Tow vehicle
  kind: mesh
  tags: [vehicle]
  transform: {pos: [0, 5, 0], scale: [1, 1, 1]}
  mesh:
    source: {path: "procedural:cube"}
  physics: {body: dynamic, collider: box, mass: 40}
  children:
  - id: 11
    name: Hitch
    kind: mesh
    tags: [vehicle.hitch]
    transform: {pos: [0.8, 0, 0], scale: [0.1, 0.1, 0.1]}
    mesh:
      source: {path: "procedural:cube"}
  - id: 12
    name: Lift
    kind: mesh
    tags: [vehicle.cargo.lift]
    transform: {pos: [0, 0, 1.3], scale: [0.1, 0.1, 0.1]}
    mesh:
      source: {path: "procedural:cube"}
  - id: 13
    name: Vehicle camera A
    kind: camera
    tags: [vehicle.camera]
    transform: {pos: [0, 3, 5]}
    camera: {fov: 65.0, active: true}
- id: 2
  name: Second vehicle
  kind: mesh
  tags: [vehicle]
  transform: {pos: [10, 5, 0], scale: [1, 1, 1]}
  mesh:
    source: {path: "procedural:cube"}
  physics: {body: dynamic, collider: box, mass: 40}
  children:
  - id: 21
    name: Vehicle camera B
    kind: camera
    tags: [vehicle.camera]
    transform: {pos: [0, 3, 5]}
    camera: {fov: 65.0, active: false}
- id: 3
  name: Trailer
  kind: mesh
  tags: [vehicle.trailer]
  transform: {pos: [3, 5, 0], scale: [1, 1, 1]}
  mesh:
    source: {path: "procedural:cube"}
  physics: {body: dynamic, collider: box, mass: 20}
  children:
  - id: 31
    name: Drawbar
    kind: mesh
    tags: [vehicle.trailer.drawbar]
    transform: {pos: [-1.5, 0, 0], scale: [0.1, 0.1, 0.1]}
    mesh:
      source: {path: "procedural:cube"}
- id: 4
  name: Cargo
  kind: mesh
  tags: [vehicle.cargo]
  transform: {pos: [0, 5, 2], scale: [1, 1, 1]}
  mesh:
    source: {path: "procedural:cube"}
  physics: {body: dynamic, collider: box, mass: 10}
- id: 5
  name: Driver
  kind: mesh
  tags: [player]
  transform: {pos: [20, 5, 0]}
  mesh:
    source: {path: "procedural:cube"}
  children:
  - id: 51
    name: Driver camera
    kind: camera
    tags: [player.camera]
    camera: {fov: 60.0, active: false}
- id: 6
  name: Road
  kind: mesh
  tags: [vehicle.map.road, vehicle.map.landmark]
  transform: {pos: [5, 0, 0], scale: [20, 0.1, 4]}
  mesh:
    source: {path: "procedural:cube"}
"#,
            &AssetRegistry::empty(),
        )
        .unwrap();
        let mut world = World::from_scene(&scene);
        world.start_play();
        world.player_control_enabled = true;
        world
            .instances
            .iter_mut()
            .find(|o| o.id == 5)
            .unwrap()
            .enabled = false;
        world.add_tag(1, "vehicle.occupied");
        assert!(world.activate_play_camera(13));
        world
    }

    fn register_vehicle(world: &mut World, id: u64) {
        use graphon_behavior::vehicle::{VehicleController, VehicleInput};
        use graphon_behavior::vehicle_debug::VehicleTelemetry;
        let config = VehicleController::default();
        let input = VehicleInput::default();
        let step = config.fixed_pre_step(world, id, input, 1.0 / 60.0).unwrap();
        world.vehicle_telemetry.insert(
            id,
            VehicleTelemetry::from_step(id, &step, &config, input, 0.0),
        );
    }

    #[test]
    fn offroad_map_selection_switches_only_stationary_vehicles_and_cameras() {
        let mut world = test_world();
        register_vehicle(&mut world, 1);
        register_vehicle(&mut world, 2);
        let mut offroad = OffroadState::default();
        let map = map_data(&world, 1, offroad.selected(&world, 1));
        assert_eq!(map.roads.len(), 1);
        assert!(map
            .markers
            .iter()
            .any(|marker| marker.id == 3 && !marker.vehicle));
        let slot = map
            .markers
            .iter()
            .position(|marker| marker.id == 2)
            .unwrap();
        offroad.remember_markers(&map);
        offroad.select_marker(&world, slot);
        assert_eq!(offroad.selected(&world, 1), Some(2));
        world
            .play_physics
            .as_mut()
            .unwrap()
            .set_body_velocities(2, Vec3::X, Vec3::ZERO);
        assert!(!offroad.command(&mut world, 1, "offroad_switch"));
        assert_eq!(world.play_source_camera_id(), Some(13));
        assert!(world.has_tag(1, "vehicle.occupied", false));
        world
            .play_physics
            .as_mut()
            .unwrap()
            .set_body_velocities(2, Vec3::ZERO, Vec3::ZERO);
        assert!(offroad.command(&mut world, 1, "offroad_switch"));
        assert!(!world.has_tag(1, "vehicle.occupied", false));
        assert!(world.has_tag(2, "vehicle.occupied", false));
        assert_eq!(world.play_source_camera_id(), Some(21));
        assert!(!world.instances.iter().find(|o| o.id == 5).unwrap().enabled);
    }

    #[test]
    fn offroad_hitch_brake_and_physical_pull() {
        let mut world = test_world();
        let mut state = OffroadState::default();
        assert!(state.trailer_brake(3));
        state.command(&mut world, 1, "offroad_hitch");
        assert!(state.hitch_attached(1));
        assert!(!state.trailer_brake(3));
        state.command(&mut world, 1, "offroad_trailer_brake");
        assert!(state.trailer_brake(3));
        state.command(&mut world, 1, "offroad_trailer_brake");
        assert!(!state.trailer_brake(3));
        let dt = 1.0 / 60.0;
        state.step(&mut world, dt);
        let physics = world.play_physics.as_mut().unwrap();
        physics.step(dt);
        let (tow, _) = physics.body_velocities(1).unwrap();
        let (trailer, _) = physics.body_velocities(3).unwrap();
        assert!(tow.x > 0.0 && trailer.x < 0.0);
        let momentum =
            tow.x * physics.body_mass(1).unwrap() + trailer.x * physics.body_mass(3).unwrap();
        assert!(momentum.abs() < 0.01, "horizontal momentum: {momentum}");
        physics.set_body_velocities(1, Vec3::ZERO, Vec3::ZERO);
        physics.set_body_velocities(3, Vec3::ZERO, Vec3::ZERO);
        state.command(&mut world, 1, "offroad_hitch");
        assert!(!state.hitch_attached(1));
        assert!(state.trailer_brake(3));
    }

    #[test]
    fn offroad_cargo_lifts_with_reaction_and_releases() {
        let mut world = test_world();
        let mut state = OffroadState::default();
        state.command(&mut world, 1, "offroad_grab");
        assert!(state.cargo_attached(1));
        for _ in 0..10 {
            state.command(&mut world, 1, "offroad_up");
        }
        assert_eq!(state.cargo[&1].lift, MAX_LIFT);
        state.command(&mut world, 1, "offroad_down");
        assert_eq!(state.cargo[&1].lift, MAX_LIFT - 0.25);
        let dt = 1.0 / 60.0;
        state.step(&mut world, dt);
        let physics = world.play_physics.as_mut().unwrap();
        physics.step(dt);
        let (vehicle, _) = physics.body_velocities(1).unwrap();
        let (cargo, _) = physics.body_velocities(4).unwrap();
        assert!(cargo.y > 0.0 && vehicle.y < 0.0);
        physics.set_body_velocities(1, Vec3::ZERO, Vec3::ZERO);
        state.command(&mut world, 1, "offroad_grab");
        assert!(!state.cargo_attached(1));
    }

    #[test]
    fn offroad_compass_cardinal_axes_and_map_projection() {
        assert_eq!(heading(Vec3::NEG_Z), Some(0.0));
        assert_eq!(heading(Vec3::X), Some(90.0));
        assert_eq!(heading(Vec3::Z), Some(180.0));
        assert_eq!(heading(Vec3::NEG_X), Some(270.0));
        assert_eq!(heading(Vec3::Y), None);
        assert_eq!(map_position(Vec3::ZERO, Vec3::ZERO, 80.0), [132.0, 132.0]);
        assert_eq!(
            map_position(Vec3::new(40.0, 0.0, -40.0), Vec3::ZERO, 80.0),
            [264.0, 0.0]
        );
    }

    #[test]
    fn offroad_link_force_is_bidirectional_and_bounded() {
        assert_eq!(
            force_for_error(Vec3::ZERO, Vec3::ZERO, 20.0, 40.0, 35.0),
            Vec3::ZERO
        );
        let force = force_for_error(Vec3::X, Vec3::ZERO, 20.0, 40.0, 35.0);
        assert!(force.x > 0.0 && force.length() <= 700.001);
        assert_eq!(
            force_for_error(Vec3::NEG_X, Vec3::ZERO, 20.0, 40.0, 35.0),
            -force
        );
        assert_eq!(
            force_for_error(Vec3::splat(f32::NAN), Vec3::ZERO, 20.0, 40.0, 35.0),
            Vec3::ZERO
        );
    }
}
