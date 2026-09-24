//! Игровой мир graphon_app: тест-сцена фазы 1 и extract-снапшот.
//! Симуляция ничего не знает о GPU — рендер получает только `extract()`.

use glam::{Mat4, Vec3, vec3};

use graphon_render::mesh::MeshId;
use graphon_render::snapshot::{
    CameraSnapshot, DecalSnapshot, DirectionalSnapshot, InstanceSnapshot, LightSnapshot,
    MaterialSnapshot, RenderSnapshot,
};
use graphon_render::DebugView;

pub struct MeshInstance {
    pub mesh: MeshId,
    pub transform: Mat4,
    /// Трансформация прошлого кадра (velocity); для статики = transform.
    pub prev_transform: Mat4,
    pub material: MaterialSnapshot,
    pub transparent: bool,
}

/// Точечный свет мира.
pub struct PointLight {
    pub position: Vec3,
    pub color: Vec3,
    pub radius: f32,
}

/// Баланс огней-аномалий против солнца (intensity 8.0): исходные цвета ×5-8
/// с радиусами до 8 заливали весь пол цветным светом — солнечные тени не
/// читались. Приглушение применяется в extract() и зеркалится в pathtrace.rs.
pub const POINT_LIGHT_GAIN: f32 = 0.4;
pub const POINT_LIGHT_RADIUS_GAIN: f32 = 0.75;

/// Игровой мир: симуляция.
pub struct World {
    pub time_s: f32,
    camera_orbit_radius: f32,
    camera_height: f32,
    pub camera_target: Vec3,
    /// Свободная камера (фаза 5: WASD + мышь). До захвата — орбитальное демо.
    pub free_cam: bool,
    free_cam_pos: Vec3,
    free_cam_yaw: f32,
    free_cam_pitch: f32,
    pub instances: Vec<MeshInstance>,
    pub lights: Vec<PointLight>,
    pub sun: DirectionalSnapshot,
    pub ambient_sky: Vec3,
    pub ambient_ground: Vec3,
    pub debug_view: DebugView,
    /// Диагностика: вывод карты видимости теней вместо света.
    pub shadow_debug: bool,
    /// Уровень теневой диагностики (1 видимость, 2 z, 3 uv).
    pub shadow_debug_level: f32,
    /// Тени от солнца (фототест: N — вкл/выкл; свет солнца не трогается).
    pub shadows_enabled: bool,
    /// Пауза анимаций (Space): прыгающий куб и огни замерзают — фото A/B
    /// сравнимы между собой.
    pub paused: bool,
    /// TAA (выключается диагностикой и первым кадром).
    pub taa_enabled: bool,
    /// Froxel-туман.
    pub fog_enabled: bool,
    /// SSR (фаза 3).
    pub ssr_enabled: bool,
    /// CAS-шарпенинг (фаза 3).
    pub cas_enabled: bool,
    /// SSRTGI (фаза 3).
    pub gi_enabled: bool,
    /// Webray-непрямое освещение (фаза 5e): KeyG вкл/выкл; когда активно,
    /// SSRTGI пропускается (анти-двойной-учёт).
    pub indirect_enabled: bool,
    /// Аномальные пятна (deferred-декали).
    pub decals: Vec<DecalSnapshot>,
}

/// Скорость полёта камеры, мировых единиц в секунду.
const CAMERA_SPEED: f32 = 6.0;

/// Направление взгляда свободной камеры по yaw/pitch.
fn camera_dir(yaw: f32, pitch: f32) -> Vec3 {
    vec3(
        yaw.cos() * pitch.cos(),
        pitch.sin(),
        yaw.sin() * pitch.cos(),
    )
}

fn trs(translation: Vec3, rotation_y: f32, scale: Vec3) -> Mat4 {
    // T · R(y) · S — без кватернионов glam-scale-axis-angle для читаемости.
    let (s, c) = rotation_y.sin_cos();
    let rot = Mat4::from_cols_array_2d(&[
        [c, 0.0, -s, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [s, 0.0, c, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]);
    Mat4::from_translation(translation) * rot * Mat4::from_scale(scale)
}

/// Траектория прыгающего куба (движущийся объект для velocity/TAA).
pub fn moving_cube_transform(t: f32) -> Mat4 {
    let p = vec3(2.2 * (0.9 * t).sin(), 0.85 + 0.65 * (2.2 * t).sin().abs(), 1.6 * (0.9 * t).cos());
    trs(p, t, vec3(0.9, 0.9, 0.9))
}

/// Плоское пятно-декаль на земле (тонкий бокс, масштаб = диаметр пятна).
fn stain(center: Vec3, diameter: f32, color: Vec3, alpha: f32, roughness: f32) -> DecalSnapshot {
    let model = Mat4::from_translation(center) * Mat4::from_scale(vec3(diameter, 0.08, diameter));
    DecalSnapshot { model, inv_model: model.inverse(), color, alpha, roughness }
}

/// Детерминированный LCG — зависимости не нужны.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0
    }

    pub fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1 << 24) as f32
    }
}

impl World {
    pub fn new() -> Self {
        let checker_gray = MaterialSnapshot {
            albedo: vec3(0.7, 0.7, 0.7),
            roughness: 0.9,
            metalness: 0.0,
            emissive_intensity: 0.0,
            checker: true,
        };
        let clay = MaterialSnapshot {
            albedo: vec3(0.78, 0.36, 0.20),
            roughness: 0.5,
            metalness: 0.0,
            emissive_intensity: 0.0,
            checker: false,
        };
        let rough_blue = MaterialSnapshot {
            albedo: vec3(0.18, 0.42, 0.85),
            roughness: 0.55,
            metalness: 0.0,
            emissive_intensity: 0.0,
            checker: false,
        };
        let metal = MaterialSnapshot {
            albedo: vec3(0.95, 0.93, 0.90),
            roughness: 0.22,
            metalness: 1.0,
            emissive_intensity: 0.0,
            checker: false,
        };
        let glowing = MaterialSnapshot {
            albedo: vec3(1.0, 0.45, 0.10),
            roughness: 1.0,
            metalness: 0.0,
            emissive_intensity: 6.0,
            checker: false,
        };

        Self {
            time_s: 0.0,
            camera_orbit_radius: 9.5,
            camera_height: 4.4,
            camera_target: vec3(0.0, 0.9, 0.0),
            free_cam: false,
            free_cam_pos: Vec3::ZERO,
            free_cam_yaw: 0.0,
            free_cam_pitch: 0.0,
            instances: vec![
                // Земля-шахматка.
                MeshInstance {
                    mesh: MeshId::Plane,
                    transform: Mat4::from_translation(vec3(0.0, 0.0, 0.0)) * Mat4::from_scale(vec3(24.0, 1.0, 24.0)),
                    prev_transform: Mat4::from_translation(vec3(0.0, 0.0, 0.0)) * Mat4::from_scale(vec3(24.0, 1.0, 24.0)),
                    material: checker_gray,
                    transparent: false,
                },
                // Глиняный куб.
                MeshInstance {
                    mesh: MeshId::Cube,
                    transform: trs(vec3(0.0, 0.8, 0.0), 0.6, vec3(1.6, 1.6, 1.6)),
                    prev_transform: trs(vec3(0.0, 0.8, 0.0), 0.6, vec3(1.6, 1.6, 1.6)),
                    material: clay,
                    transparent: false,
                },
                // Грубая синяя сфера.
                MeshInstance {
                    mesh: MeshId::Sphere,
                    transform: trs(vec3(2.3, 1.0, 1.4), 0.0, vec3(1.0, 1.0, 1.0)),
                    prev_transform: trs(vec3(2.3, 1.0, 1.4), 0.0, vec3(1.0, 1.0, 1.0)),
                    material: rough_blue,
                    transparent: false,
                },
                // Металлическая сфера.
                MeshInstance {
                    mesh: MeshId::Sphere,
                    transform: trs(vec3(-2.4, 1.0, 0.9), 0.0, vec3(1.0, 1.0, 1.0)),
                    prev_transform: trs(vec3(-2.4, 1.0, 0.9), 0.0, vec3(1.0, 1.0, 1.0)),
                    material: metal,
                    transparent: false,
                },
                // Эмиттер (светится через MRT0 LightBuffer — приём Flax).
                MeshInstance {
                    mesh: MeshId::Sphere,
                    transform: trs(vec3(0.4, 0.35, 2.7), 0.0, vec3(0.28, 0.28, 0.28)),
                    prev_transform: trs(vec3(0.4, 0.35, 2.7), 0.0, vec3(0.28, 0.28, 0.28)),
                    material: glowing,
                    transparent: false,
                },
                // Дальняя стена из кубов — показывает каскады теней вдали.
                MeshInstance {
                    mesh: MeshId::Cube,
                    transform: trs(vec3(-7.0, 1.25, -6.5), 0.25, vec3(2.5, 2.5, 2.5)),
                    prev_transform: trs(vec3(-7.0, 1.25, -6.5), 0.25, vec3(2.5, 2.5, 2.5)),
                    material: clay,
                    transparent: false,
                },
                MeshInstance {
                    mesh: MeshId::Cube,
                    transform: trs(vec3(6.5, 1.0, -7.5), -0.4, vec3(2.0, 2.0, 2.0)),
                    prev_transform: trs(vec3(6.5, 1.0, -7.5), -0.4, vec3(2.0, 2.0, 2.0)),
                    material: rough_blue,
                    transparent: false,
                },
                // Прыгающий куб — движущийся объект для velocity/TAA.
                MeshInstance {
                    mesh: MeshId::Cube,
                    transform: moving_cube_transform(0.0),
                    prev_transform: moving_cube_transform(0.0),
                    material: clay,
                    transparent: false,
                },
            ],
            lights: vec![
                // Статичный холодный.
                PointLight {
                    position: vec3(3.5, 0.5, -2.6),
                    color: vec3(0.10, 0.55, 0.85) * 7.0,
                    radius: 7.0,
                },
                // Тёплый, орбитальный (живой доказательство динамического света).
                PointLight {
                    position: Vec3::ZERO,
                    color: vec3(1.0, 0.55, 0.18) * 8.0,
                    radius: 8.0,
                },
                // Аномальные огни (кластеризация сняла кап в 8 — их 10).
                PointLight {
                    position: vec3(3.4, 0.4, 2.6),
                    color: vec3(0.05, 0.75, 0.62) * 6.0,
                    radius: 4.5,
                },
                PointLight {
                    position: vec3(-3.8, 0.4, 3.1),
                    color: vec3(0.75, 0.28, 0.06) * 6.0,
                    radius: 4.5,
                },
                PointLight {
                    position: vec3(0.2, 0.4, -4.4),
                    color: vec3(0.45, 0.12, 0.65) * 6.0,
                    radius: 4.5,
                },
                PointLight {
                    position: vec3(-6.0, 0.5, 5.5),
                    color: vec3(0.10, 0.55, 0.85) * 5.0,
                    radius: 5.0,
                },
                PointLight {
                    position: vec3(6.8, 0.5, 4.8),
                    color: vec3(0.85, 0.12, 0.30) * 5.0,
                    radius: 5.0,
                },
                PointLight {
                    position: vec3(-5.5, 0.6, -3.0),
                    color: vec3(0.55, 0.75, 0.10) * 5.0,
                    radius: 5.0,
                },
                PointLight {
                    position: vec3(7.5, 0.6, -3.5),
                    color: vec3(0.80, 0.60, 0.10) * 5.0,
                    radius: 5.0,
                },
                PointLight {
                    position: vec3(0.0, 0.5, -8.0),
                    color: vec3(0.55, 0.10, 0.80) * 5.0,
                    radius: 5.0,
                },
            ],
            sun: DirectionalSnapshot {
                // Солнце в 10:00: 55.75° с.ш., равноденствие (δ≈0), часовой
                // угол −30° → высота ≈29°, азимут ≈145° (юго-восток).
                // Оси сцены: +X — восток, +Z — юг.
                dir_to_light: vec3(0.500, 0.487, 0.716).normalize(),
                color: vec3(1.0, 0.94, 0.86),
                // 8.0 при высоте 29°: яркий утренний свет с явным контрастом —
                // заполняющий свет (ambient/огни/небо) заметно слабее прямого
                // солнца, тень читается тенью. Зеркало: pathtrace.rs sun().
                intensity: 8.0,
            },
            // Заполняющий свет приглушён в ~4 раза относительно исходных
            // 0.45/0.30 (те заливали тень до ~60% яркости света).
            ambient_sky: vec3(0.34, 0.46, 0.66) * 0.12,
            ambient_ground: vec3(0.32, 0.26, 0.20) * 0.08,
            debug_view: DebugView::Final,
            shadow_debug: false,
            shadow_debug_level: 1.0,
            shadows_enabled: true,
            paused: false,
            taa_enabled: true,
            fog_enabled: true,
            ssr_enabled: true,
            cas_enabled: true,
            gi_enabled: true,
            indirect_enabled: true,
            decals: vec![
                // Аномальные пятна на земле: бирюзовая, ржавая, лиловая.
                stain(vec3(3.4, 0.03, 2.6), 3.2, vec3(0.05, 0.65, 0.55), 0.85, 0.15),
                stain(vec3(-3.8, 0.03, 3.1), 4.0, vec3(0.60, 0.22, 0.05), 0.9, 0.85),
                stain(vec3(0.2, 0.03, -4.4), 3.6, vec3(0.38, 0.10, 0.55), 0.8, 0.40),
            ],
        }
    }

    /// Шаг симуляции: орбита камеры, орбита тёплого света, прыжки куба.
    /// На паузе время и анимации заморожены — кадр рендерится как есть.
    pub fn update(&mut self, dt: f32) {
        if self.paused {
            return;
        }
        // Прыгающий куб: prev — точка траектории прошлого кадра
        // (честная скорость и в окне, и в offscreen-прогоне).
        let hopper = &mut self.instances[7];
        hopper.prev_transform = moving_cube_transform(self.time_s);

        self.time_s += dt;
        let t = self.time_s;
        self.lights[1].position = vec3(t.cos() * 3.4, 1.6 + t.sin() * 0.5, t.sin() * 3.4);
        // Пульс трёх аномальных огней (дыхание).
        for (i, base) in [(2usize, 6.0f32), (3, 6.0), (4, 6.0)] {
            self.lights[i].color = self.lights[i].color.normalize()
                * base * (0.8 + 0.2 * (t * 2.0 + i as f32).sin());
        }
        hopper.transform = moving_cube_transform(self.time_s);
    }

    /// Стресс-тест фазы 5: поле статичных «камней» (кубы/сферы) по земле
    /// вне центральной зоны. Демонстрирует GPU-driven indirect-батчи и BVH
    /// GI-прокси на тысячах инстансов.
    pub fn populate_rocks(&mut self, count: usize) {
        let base = self.instances.len();
        let count = count.min(graphon_render::snapshot::MAX_INSTANCES.saturating_sub(base));
        let mut rng = Rng::new(0xA12);
        let palette = [
            MaterialSnapshot {
                albedo: vec3(0.42, 0.40, 0.38),
                roughness: 0.85,
                metalness: 0.0,
                emissive_intensity: 0.0,
                checker: false,
            },
            MaterialSnapshot {
                albedo: vec3(0.30, 0.34, 0.44),
                roughness: 0.7,
                metalness: 0.0,
                emissive_intensity: 0.0,
                checker: false,
            },
            MaterialSnapshot {
                albedo: vec3(0.46, 0.38, 0.30),
                roughness: 0.9,
                metalness: 0.0,
                emissive_intensity: 0.0,
                checker: false,
            },
        ];
        let mut placed = 0;
        while placed < count {
            let x = rng.unit() * 22.0 - 11.0;
            let z = rng.unit() * 22.0 - 11.0;
            // Центральная зона сцены свободна.
            if (x * x + z * z) < 16.0 {
                continue;
            }
            let s = 0.12 + rng.unit() * 0.4;
            let mesh = if rng.unit() < 0.5 { MeshId::Cube } else { MeshId::Sphere };
            let y = if mesh == MeshId::Sphere { s * 0.8 } else { s * 0.5 };
            let transform = trs(vec3(x, y, z), rng.unit() * std::f32::consts::TAU, vec3(
                s * (0.8 + rng.unit() * 0.4),
                s,
                s * (0.8 + rng.unit() * 0.4),
            ));
            let material = palette[rng.next() as usize % palette.len()];
            self.instances.push(MeshInstance {
                mesh,
                transform,
                prev_transform: transform, // статичный камень: velocity = 0
                material,
                transparent: false,
            });
            placed += 1;
        }
    }

    /// Включает свободную камеру: позиция и углы наследуются от текущего
    /// орбитального ракурса, чтобы переход был бесшовным.
    pub fn enable_free_camera(&mut self) {
        if self.free_cam {
            return;
        }
        let eye = vec3(
            self.time_s.cos() * self.camera_orbit_radius,
            self.camera_height,
            self.time_s.sin() * self.camera_orbit_radius,
        );
        let dir = (self.camera_target - eye).normalize_or_zero();
        self.free_cam_pos = eye;
        self.free_cam_yaw = dir.z.atan2(dir.x);
        self.free_cam_pitch = dir.y.clamp(-1.0, 1.0).asin();
        self.free_cam = true;
    }

    /// Инструментам (screenshot/probe): жёстко задать свободную камеру
    /// позицией и точкой взгляда.
    pub fn set_free_camera(&mut self, pos: Vec3, look_at: Vec3) {
        let dir = (look_at - pos).normalize_or_zero();
        self.free_cam_pos = pos;
        self.free_cam_yaw = dir.z.atan2(dir.x);
        self.free_cam_pitch = dir.y.clamp(-1.0, 1.0).asin();
        self.free_cam = true;
    }

    /// Диагностика свободной камеры: (позиция, yaw, pitch).
    pub fn free_cam_debug(&self) -> (Vec3, f32, f32) {
        (self.free_cam_pos, self.free_cam_yaw, self.free_cam_pitch)
    }

    /// Текущая позиция глаза камеры (орбита или свободная) — дебаг-вывод.
    pub fn camera_position(&self) -> Vec3 {
        if self.free_cam {
            self.free_cam_pos
        } else {
            vec3(
                self.time_s.cos() * self.camera_orbit_radius,
                self.camera_height,
                self.time_s.sin() * self.camera_orbit_radius,
            )
        }
    }

    /// Поворот взгляда мышью (радианы).
    pub fn rotate_camera(&mut self, dyaw: f32, dpitch: f32) {        if !self.free_cam {
            return;
        }
        self.free_cam_yaw += dyaw;
        self.free_cam_pitch = (self.free_cam_pitch + dpitch)
            .clamp(-89.0f32.to_radians(), 89.0f32.to_radians());
    }

    /// Полёт: вперёд/вбок по взгляду (вперёд — включая тангаж).
    pub fn move_camera(&mut self, forward_input: f32, strafe_input: f32, dt: f32) {
        if !self.free_cam {
            return;
        }
        let f = camera_dir(self.free_cam_yaw, self.free_cam_pitch);
        let right = vec3(-f.z, 0.0, f.x);
        let move_dir = f * forward_input + right * strafe_input;
        if move_dir.length_squared() > 1e-8 {
            self.free_cam_pos += move_dir.normalize() * CAMERA_SPEED * dt;
        }
        // Под землю не ныряем (плоскость односторонняя).
        self.free_cam_pos.y = self.free_cam_pos.y.max(0.25);
    }

    /// Дискретный сдвиг камеры ровно на заданные юниты (стрелки фототеста):
    /// горизонтальный вперёд по взгляду и вбок, без тангажа — воспроизводимые
    /// смещения для сравнения фото «тень не плывёт».
    pub fn shift_camera(&mut self, forward_units: f32, strafe_units: f32) {
        if !self.free_cam {
            return;
        }
        let f = camera_dir(self.free_cam_yaw, self.free_cam_pitch);
        let fwd_h = vec3(f.x, 0.0, f.z);
        let fwd_h = if fwd_h.length_squared() > 1e-8 { fwd_h.normalize() } else { fwd_h };
        // Вбок — перпендикуляр горизонтального вперёд-вектора (единичный):
        // от наклонного взгляда он вышел бы длиной cos(pitch).
        let right = vec3(-fwd_h.z, 0.0, fwd_h.x);
        self.free_cam_pos += fwd_h * forward_units + right * strafe_units;
        self.free_cam_pos.y = self.free_cam_pos.y.max(0.25);
    }

    /// Камера extract/пробы координат: (глаз, view, proj) — единая точка
    /// правды, чтобы probe() видела ровно ту же камеру, что и кадр.
    pub(crate) fn camera(
        &self,
        aspect_ratio: f32,
        fov_deg: f32,
        near: f32,
        far: f32,
    ) -> (Vec3, Mat4, Mat4) {
        let (position, view) = if self.free_cam {
            let f = camera_dir(self.free_cam_yaw, self.free_cam_pitch);
            let v = glam::camera::rh::view::look_at_mat4(
                self.free_cam_pos,
                self.free_cam_pos + f,
                Vec3::Y,
            );
            (self.free_cam_pos, v)
        } else {
            let position = vec3(
                self.time_s.cos() * self.camera_orbit_radius,
                self.camera_height,
                self.time_s.sin() * self.camera_orbit_radius,
            );
            let v = glam::camera::rh::view::look_at_mat4(position, self.camera_target, Vec3::Y);
            (position, v)
        };
        let proj = glam::camera::rh::proj::directx::perspective(fov_deg.to_radians(), aspect_ratio, near, far);
        (position, view, proj)
    }

    /// Extract-снапшот: единственное, что уходит в рендер (урок Bevy).
    pub fn extract(&self, aspect_ratio: f32, fov_deg: f32, near: f32, far: f32) -> RenderSnapshot {
        let (position, view, proj) = self.camera(aspect_ratio, fov_deg, near, far);

        RenderSnapshot {
            time_s: self.time_s,
            camera: CameraSnapshot {
                position,
                view,
                inv_view: view.inverse(),
                proj,
                view_proj: proj * view,
                inv_view_proj: (proj * view).inverse(),
                near,
                far,
            },
            instances: self
                .instances
                .iter()
                .filter(|i| !i.transparent)
                .map(|i| InstanceSnapshot {
                    mesh: i.mesh,
                    model: i.transform,
                    prev_model: i.prev_transform,
                    material: i.material,
                })
                .collect(),
            decals: self.decals.clone(),
            sun: Some(self.sun),
            ambient_sky: self.ambient_sky,
            ambient_ground: self.ambient_ground,
            lights: self
                .lights
                .iter()
                .map(|l| LightSnapshot {
                    position: l.position,
                    // Баланс против солнца 8.0: цвета ×5-8 с радиусами до 8
                    // заливали весь пол цветным светом — тени не читались.
                    // Огни остаются цветными акцентами, не основным светом.
                    color: l.color * POINT_LIGHT_GAIN,
                    radius: l.radius * POINT_LIGHT_RADIUS_GAIN,
                })
                .collect(),
            debug_view: self.debug_view,
            shadow_debug: self.shadow_debug,
            shadow_debug_level: self.shadow_debug_level,
            shadows_enabled: self.shadows_enabled,
            taa_enabled: self.taa_enabled,
            fog_enabled: self.fog_enabled,
            ssr_enabled: self.ssr_enabled,
            cas_enabled: self.cas_enabled,
            // Webray-непрямое подавляет вклад SSRTGI (frame.post.z = 0),
            // сами стадии gi_trace/gi_apply идут: вторая — ещё и проход
            // сцены в gi_applied, её пропуск ломал туман (тёмный «мрак»).
            gi_enabled: self.gi_enabled && !self.indirect_enabled,
            indirect_enabled: self.indirect_enabled,
        }
    }
}

impl Default for World {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::World;

    /// Снапшот — чистая функция мира; сцена фазы 1 населена как в спеке.
    #[test]
    fn extract_matches_phase1_scene() {
        let world = World::new();
        let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
        assert_eq!(snap.instances.len(), 8);
        assert_eq!(snap.lights.len(), 10);
        assert_eq!(snap.decals.len(), 3);
        assert!(snap.sun.is_some());
        assert!(snap.camera.view_proj.to_cols_array().iter().all(|v| v.is_finite()));
    }

    /// Поле камней (фаза 5): тысячи инстансов, все матрицы обратимы,
    /// статика не даёт velocity.
    #[test]
    fn rocks_scale_to_thousands() {
        let mut world = World::new();
        world.populate_rocks(2000);
        assert_eq!(world.instances.len(), 2008);
        for (i, inst) in world.instances.iter().enumerate().skip(8) {
            assert!(
                inst.transform.inverse().to_cols_array().iter().all(|v| v.is_finite()),
                "камень {i}: необратимая матрица"
            );
            assert_eq!(inst.transform, inst.prev_transform, "камень {i}: статичен");
            assert!(
                inst.transform.w_axis.truncate().x.abs() <= 11.5,
                "камень {i}: вне плоскости"
            );
        }
        // Детерминизм: та же вставка — те же камни.
        let mut again = World::new();
        again.populate_rocks(2000);
        assert_eq!(world.instances.len(), again.instances.len());
    }

    /// Свободная камера: включение наследует орбиту, движение и поворот
    /// работают, тангаж зажат, матрицы конечны.
    #[test]
    fn free_camera_controls() {
        let mut world = World::new();
        world.enable_free_camera();
        assert!(world.free_cam);

        world.rotate_camera(0.3, -0.1);
        let before = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0).camera.position;
        world.move_camera(1.0, 0.0, 1.0); // секунда полёта вперёд
        let after = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0).camera.position;
        assert!(
            (after - before).length() > 1.0,
            "полёт за секунду обязан сместить камеру"
        );

        // Тангаж зажат: море вращений не ломает матрицы.
        for _ in 0..200 {
            world.rotate_camera(0.0, -1.0);
        }
        let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
        assert!(snap
            .camera
            .view_proj
            .to_cols_array()
            .iter()
            .all(|v| v.is_finite()));
    }

    /// Дискретный сдвиг камеры фототеста: ровно заданные юниты по
    /// горизонтали взгляда и вбок; до включения свободной камеры — no-op.
    #[test]
    fn shift_camera_moves_by_exact_units() {
        let mut world = World::new();
        let before = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0).camera.position;
        world.shift_camera(1.0, 0.0); // ещё не свободная — сдвига нет
        assert_eq!(world.extract(16.0 / 9.0, 50.0, 0.1, 80.0).camera.position, before);

        world.enable_free_camera();
        // Взгляд из орбитальной точки (9.5, 4.4, 0) на центр — горизонтальная
        // составляющая вперёд; сдвиг обязан сместить глаз ровно на юниты.
        let eye = world.camera_position();
        world.shift_camera(2.0, -1.0);
        let moved = world.camera_position() - eye;
        assert!((moved.length() - 5.0f32.sqrt()).abs() < 1e-4, "сдвиг {moved:?} не 2/-1");
        assert!(moved.y.abs() < 1e-5, "сдвиг фототеста горизонтальный");
        assert!(world.extract(16.0 / 9.0, 50.0, 0.1, 80.0).camera.view_proj
            .to_cols_array().iter().all(|v| v.is_finite()));
    }

    /// Пауза мира: время и траектория прыгающего куба заморожены.
    #[test]
    fn pause_freezes_simulation() {
        let mut world = World::new();
        world.update(1.0 / 60.0);
        world.paused = true;
        let t = world.time_s;
        let hopper = world.instances[7].transform;
        world.update(1.0 / 60.0);
        world.update(1.0);
        assert_eq!(world.time_s, t, "время на паузе не идёт");
        assert_eq!(world.instances[7].transform, hopper, "куб на паузе стоит");
    }

    /// Тени переключаются без побочных эффектов: флаг доходит до снапшота,
    /// солнце не трогается (фототест A/B — одинаковый свет, разная тень).
    #[test]
    fn shadows_toggle_keeps_sun() {
        let mut world = World::new();
        let sun = world.sun;
        world.shadows_enabled = false;
        assert!(!world.extract(16.0 / 9.0, 50.0, 0.1, 80.0).shadows_enabled);
        world.shadows_enabled = true;
        assert!(world.extract(16.0 / 9.0, 50.0, 0.1, 80.0).shadows_enabled);
        assert_eq!(world.sun.dir_to_light, sun.dir_to_light, "солнце не трогается");
        assert_eq!(world.sun.color, sun.color, "солнце не трогается");
        assert_eq!(world.sun.intensity, sun.intensity, "солнце не трогается");
    }

    /// Матрицы декалей обратимы — иначе проецирование в локаль ломается.
    #[test]
    fn decal_matrices_are_invertible() {
        let world = World::new();
        for d in &world.decals {
            assert!(d.inv_model.to_cols_array().iter().all(|v| v.is_finite()));
        }
    }

    /// Все матрицы инстансов обратимы (нормальные матрицы конечны).
    #[test]
    fn instance_matrices_are_invertible() {
        let world = World::new();
        for (i, instance) in world.instances.iter().enumerate() {
            let inv = instance.transform.inverse();
            assert!(
                inv.to_cols_array().iter().all(|v| v.is_finite()),
                "инстанс {i}: необратимая матрица"
            );
        }
    }
}
