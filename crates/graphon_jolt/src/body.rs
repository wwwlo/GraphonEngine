//! Тела: хранение, массовые свойства, боксы движения.
//!
//! Хранение — Vec слотов (стабильный индекс = BodyId), порядок обхода —
//! индексный, детерминированный. Масштаб ноды в тело не входит: размеры
//! запечены в форму адаптером (как rapier-версия).

use glam::{Mat3, Quat, Vec3};

use crate::math::{world_inverse_inertia, Aabb};
use crate::shapes::{MassProperties, Shape};

fn unit_inertia_scale() -> Vec3 {
    Vec3::ONE
}

/// Вид движения тела (Jolt EMotionType).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
pub enum MotionType {
    /// Не двигается (пол, стены).
    #[default]
    Static,
    /// Двигается скриптом (платформы); коллизии продавливает.
    Kinematic,
    /// Двигается силами (гравитация, импульсы).
    Dynamic,
}

impl MotionType {
    pub fn is_dynamic(self) -> bool {
        matches!(self, MotionType::Dynamic)
    }
}

/// Создание тела (вход адаптера).
#[derive(Clone)]
pub struct BodySettings {
    pub position: Vec3,
    pub rotation: Quat,
    pub shape: Shape,
    pub motion_type: MotionType,
    pub friction: f32,
    pub restitution: f32,
    /// Переопределение массы (авторский `mass`); None — из объёма формы
    /// при плотности 1.0 (плотность rapier). Для static/kinematic не читается.
    pub mass_override: Option<f32>,
    /// Авторский id сущности (прозрачно для ядра — нужен адаптеру).
    pub user_id: u64,
    /// Слой коллизий (ПР3): индекс в матрице слоёв мира (0 — default).
    pub collision_layer: u8,
    /// Битмаска целевых слоёв (строка матрицы, кэш мира; обновляется
    /// `PhysicsSystem::set_layer_masks`).
    pub layer_mask: u16,
    /// Сенсор/триггер: manifold'ы пары помечаются is_sensor — солвер их
    /// пропускает (тело пролетает насквозь), события Started/Stopped
    /// продолжают fire (Jolt mIsSensor).
    pub is_sensor: bool,
}

/// Тело в мире (порт Jolt Body/BodyMotionProperties, упрощённо).
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Body {
    pub position: Vec3,
    pub rotation: Quat,
    pub shape: Shape,
    pub motion_type: MotionType,
    pub friction: f32,
    pub restitution: f32,
    pub linear_velocity: Vec3,
    pub angular_velocity: Vec3,
    /// Накопленная внешняя сила/момент на текущий шаг (apply_force;
    /// интегратор тратит и обнуляет — канал, а не состояние).
    pub force: Vec3,
    pub torque: Vec3,
    /// 1/m (0 у static/kinematic).
    pub inverse_mass: f32,
    /// Обратная инерция в локале (диагональ; ∞→0 у невращающихся).
    pub local_inverse_inertia: Vec3,
    /// Обратная инерция в мире (пересчитывается при повороте).
    pub inverse_inertia_world: Mat3,
    /// Physical centre of mass relative to shape/chassis origin (local metres).
    /// Shape transforms continue to use position, not this shifted COM.
    #[serde(default)]
    pub center_of_mass_offset: Vec3,
    /// Inertia scale relative to the geometry-derived diagonal tensor.
    #[serde(default = "unit_inertia_scale")]
    pub inertia_scale: Vec3,
    /// Мировой AABB (движения) — кэш broad phase.
    pub bounds: Aabb,
    /// Прирост позиции за последний шаг (перенос платформами).
    pub frame_delta: Vec3,
    /// Прирост вращения за последний шаг: new * old⁻¹.
    pub frame_rotation_delta: Quat,
    /// Стабильный индекс в мире (детерминированный порядок).
    pub index: u32,
    pub user_id: u64,
    /// Слой коллизий (ПР3): индекс в матрице слоёв мира (0 — default).
    pub collision_layer: u8,
    /// Битмаска целевых слоёв (строка матрицы; кэш `set_layer_masks`).
    pub layer_mask: u16,
    /// Сенсор/триггер (см. BodySettings::is_sensor).
    pub is_sensor: bool,
    /// Слот жив (false — удалено; порядок обхода слотов сохраняется).
    pub alive: bool,
    /// Отложенная поза kinematic-тела: set_kinematic_pose пишет сюда,
    /// step применяет ПОСЛЕ снимка поз (frame_delta = new − old, как
    /// set_next_kinematic rapier — иначе перенос платформой ноль).
    pub kinematic_target: Option<(Vec3, Quat)>,
    /// Номер острова последнего шага (u32::MAX — ещё не распределён;
    /// пишется в step после build_islands, читается при пробуждении).
    pub island: u32,
    /// Остров спит: тело заморожено (интеграция/солвер пропускаются,
    /// narrow phase пары «спит+спит» не строится). Просыпается от
    /// импульса/силы/контакта с бодрствующим (В2-2).
    pub sleeping: bool,
    /// Счётчик шагов ниже порогов сна (засыпание после SLEEP_STEPS).
    pub sleep_steps: u16,
    /// CCD-режим (гистерезис): включён при сдвиге за шаг > порога,
    /// выключён при скорости ниже выходного порога — иначе после первого
    /// клампа остаточная скорость падала ниже входного порога и тело
    /// дотоннеливало стену (ccd.rs).
    pub ccd_active: bool,
    /// Zero means default solver quality. Nonzero is a requested velocity iteration cap.
    #[serde(default)]
    pub velocity_iteration_cap: u8,
}

impl Body {
    pub fn new(mut settings: BodySettings) -> Self {
        settings.shape = settings.shape.flatten_compound();
        let (inverse_mass, local_inverse_inertia) = match settings.motion_type {
            MotionType::Dynamic => {
                let MassProperties { mass, inertia } = settings.shape.mass_properties(1.0);
                // Переопределение массы масштабирует и инерцию (равномерно
                // по распределению формы): иначе масса и инерция
                // расходятся и динамика вращения ломается (маятник
                // «пружинил» при инерции формы с массой ×2).
                let (mass, inertia) = match settings.mass_override {
                    Some(m) => {
                        let ratio = m / mass.max(1e-6);
                        (m, inertia * ratio)
                    }
                    None => (mass, inertia),
                };
                let inv_mass = 1.0 / mass.max(1e-3);
                let inv_inertia = Vec3::new(
                    if inertia.x > 1e-6 {
                        1.0 / inertia.x
                    } else {
                        0.0
                    },
                    if inertia.y > 1e-6 {
                        1.0 / inertia.y
                    } else {
                        0.0
                    },
                    if inertia.z > 1e-6 {
                        1.0 / inertia.z
                    } else {
                        0.0
                    },
                );
                (inv_mass, inv_inertia)
            }
            MotionType::Static | MotionType::Kinematic => (0.0, Vec3::ZERO),
        };
        let inverse_inertia_world = world_inverse_inertia(settings.rotation, local_inverse_inertia);
        let bounds = Self::compute_bounds(
            &settings.shape,
            settings.position,
            settings.rotation,
            Vec3::ZERO,
        );
        Self {
            position: settings.position,
            rotation: settings.rotation,
            shape: settings.shape,
            motion_type: settings.motion_type,
            friction: settings.friction,
            restitution: settings.restitution,
            linear_velocity: Vec3::ZERO,
            angular_velocity: Vec3::ZERO,
            force: Vec3::ZERO,
            torque: Vec3::ZERO,
            inverse_mass,
            local_inverse_inertia,
            inverse_inertia_world,
            center_of_mass_offset: Vec3::ZERO,
            inertia_scale: Vec3::ONE,
            bounds,
            frame_delta: Vec3::ZERO,
            frame_rotation_delta: Quat::IDENTITY,
            index: 0,
            user_id: settings.user_id,
            collision_layer: settings.collision_layer,
            layer_mask: settings.layer_mask,
            is_sensor: settings.is_sensor,
            alive: true,
            kinematic_target: None,
            island: u32::MAX,
            sleeping: false,
            sleep_steps: 0,
            ccd_active: false,
            velocity_iteration_cap: 0,
        }
    }

    /// Мировой AABB формы + предиктивное поле скорости (Jolt MotionBounds:
    /// граница покрывает шаг движения — broad phase ловит пары на опережение).
    pub fn compute_bounds(shape: &Shape, position: Vec3, rotation: Quat, motion: Vec3) -> Aabb {
        let local = shape.local_bounds();
        let b = local.transformed(rotation, position);
        if motion.length_squared() > 1e-12 {
            let mut out = b;
            out.include(&b.translated(motion));
            out
        } else {
            b
        }
    }

    /// World-space physical mass centre; the rendered/collision shape origin
    /// stays at position. A nonzero offset changes actual impulse lever arms.
    pub fn center_of_mass_world(&self) -> Vec3 {
        self.position + self.rotation * self.center_of_mass_offset
    }

    /// Integrate the COM translation and angular motion together. Rotating
    /// around a shifted mass centre must not orbit the COM around shape origin.
    pub fn integrate_pose(&mut self, dt: f32) {
        let com = self.center_of_mass_world() + self.linear_velocity * dt;
        self.rotation = crate::math::integrate_rotation(self.rotation, self.angular_velocity, dt);
        self.position = com - self.rotation * self.center_of_mass_offset;
    }

    /// Пересчитать кэши после изменения позы/формы.
    pub fn update_derived(&mut self, motion: Vec3) {
        self.inverse_inertia_world =
            world_inverse_inertia(self.rotation, self.local_inverse_inertia);
        self.bounds = Self::compute_bounds(&self.shape, self.position, self.rotation, motion);
    }

    pub fn world_inverse_inertia_times(&self, v: Vec3) -> Vec3 {
        if self.motion_type != MotionType::Dynamic {
            return Vec3::ZERO;
        }
        self.inverse_inertia_world * v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dynamic_body_mass_from_shape_or_override() {
        let shape = Shape::Sphere { radius: 0.5 };
        let b = Body::new(BodySettings {
            position: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            shape,
            motion_type: MotionType::Dynamic,
            friction: 0.2,
            restitution: 0.0,
            mass_override: None,
            user_id: 0,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        // m = 4/3 π 0.125 ≈ 0.5236.
        assert!((1.0 / b.inverse_mass - 0.5236).abs() < 1e-3);
        let b2 = Body::new(BodySettings {
            mass_override: Some(2.0),
            ..BodySettings {
                position: Vec3::ZERO,
                rotation: Quat::IDENTITY,
                shape: Shape::Sphere { radius: 0.5 },
                motion_type: MotionType::Dynamic,
                friction: 0.2,
                restitution: 0.0,
                mass_override: None,
                user_id: 0,
                collision_layer: 0,
                layer_mask: 0xFFFF,
                is_sensor: false,
            }
        });
        assert!((1.0 / b2.inverse_mass - 2.0).abs() < 1e-5);
        let s = Body::new(BodySettings {
            position: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            shape: Shape::Sphere { radius: 0.5 },
            motion_type: MotionType::Static,
            friction: 0.2,
            restitution: 0.0,
            mass_override: None,
            user_id: 0,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        assert_eq!(s.inverse_mass, 0.0);
    }
}
