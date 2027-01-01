//! Камеры редактора и Play: орбита/свободная камера, зум/панорама,
//! фокус, проекция (camera), углы солнца для панели «Освещение».
//!
//! (этап R4: механический вынос из world.rs без изменения логики)

use super::*;

use crate::editor_settings::SceneCameraPrefs;

/// Скорость полёта камеры по умолчанию, м/с. Редакторная скорость теперь
/// настраивается (`EditorSettings.editor_cam.speed`, дефолт — эта константа);
/// Play-фолбэк без камеры-сущности (play.rs) использует её же.
pub(crate) const CAMERA_SPEED: f32 = crate::editor_settings::DEFAULT_EDITOR_CAM_SPEED;

/// Вертикальный FOV и клип-плоскости камеры — единая точка правды для окна,
/// пробы (probe) и гизмо редактора: камера пробы обязана совпадать с камерой
/// кадра (extract/профиль в main.rs использует эти же константы).
/// NEAR/FAR — ДЕФОЛТЫ редактора: рабочие значения теперь настраиваются
/// (`EditorSettings.editor_cam.near/far`, панель «Вид» ленты) и приходят
/// в мир через поля `World::editor_cam_near/far` (синк из сессии в App).
pub const FOV_DEG: f32 = 50.0;
pub const NEAR: f32 = crate::editor_settings::DEFAULT_EDITOR_CAM_NEAR;
pub const FAR: f32 = crate::editor_settings::DEFAULT_EDITOR_CAM_FAR;

impl CameraNode {
    /// Матрица проекции ноды: перспектива (fov°, NDC z∈[0,1]) или ортография
    /// (ortho_size — полувысота видимой области, м; экстенты ±size·aspect по
    /// X). Единое место сборки — camera()/extract идут сюда, а не делают
    /// свои match по проекции.
    pub(crate) fn proj_mat(&self, aspect_ratio: f32) -> Mat4 {
        projection_matrix(self.projection, self.fov, self.ortho_size, aspect_ratio, self.near, self.far)
    }
}

fn projection_matrix(projection: crate::scene::CamProjection, fov: f32, half: f32, aspect: f32, near: f32, far: f32) -> Mat4 {
    use glam::camera::rh::proj::directx;
    match projection {
        crate::scene::CamProjection::Perspective => directx::perspective(fov.to_radians(), aspect, near, far),
        crate::scene::CamProjection::Orthographic => {
            let half = half.max(0.01);
            directx::orthographic(-half*aspect, half*aspect, -half, half, near, far)
        }
    }
}

/// Направление взгляда свободной камеры по yaw/pitch.
pub(crate) fn camera_dir(yaw: f32, pitch: f32) -> Vec3 {
    vec3(
        yaw.cos() * pitch.cos(),
        pitch.sin(),
        yaw.sin() * pitch.cos(),
    )
}

/// Матрица камеры из yaw/pitch (camera_dir-конвенция, yaw от +X): взгляд
/// вдоль camera_dir, up — мировой Y. Базис собирается по колонкам
/// (z = −forward), поэтому decompose из start_play (yaw = atan2(f.z, f.x),
/// pitch = asin(f.y)) восстанавливает ровно те же углы. Тангаж клампится
/// до ±89° у вызывающих — горизонтальная составляющая не вырождена.
pub(crate) fn camera_basis(pos: Vec3, yaw: f32, pitch: f32) -> Mat4 {
    camera_basis_roll(pos, yaw, pitch, 0.0)
}

/// Базис камеры с креном вокруг направления взгляда: right/up поворачиваются
/// на `roll` вокруг forward (радианы). Эквивалент `look_at_mat4` с
/// `up = Quat::from_axis_angle(f, roll) * Vec3::Y`. roll = 0 — [`camera_basis`].
pub(crate) fn camera_basis_roll(pos: Vec3, yaw: f32, pitch: f32, roll: f32) -> Mat4 {
    let f = camera_dir(yaw, pitch);
    let r = vec3(-f.z, 0.0, f.x);
    let r = if r.length_squared() > 1e-8 {
        r.normalize()
    } else {
        Vec3::X
    };
    let z = -f;
    let mut y = z.cross(r);
    let mut r = r;
    if roll != 0.0 {
        let q = glam::Quat::from_axis_angle(f, roll);
        r = q * r;
        y = q * y;
    }
    Mat4::from_cols(r.extend(0.0), y.extend(0.0), z.extend(0.0), pos.extend(1.0))
}

/// Разложение мировой матрицы камеры в `(pos, yaw, pitch, roll)` — обратное
/// [`camera_basis_roll`]: forward = −z, yaw/pitch как у `start_play`, крен —
/// угол right-вектора относительно базового right/up (без крена).
pub(crate) fn camera_pose_decompose(m: Mat4) -> (Vec3, f32, f32, f32) {
    let pos = m.w_axis.truncate();
    let f = -m.z_axis.truncate();
    let f = if f.length_squared() > 1e-8 {
        f.normalize()
    } else {
        Vec3::NEG_Z
    };
    let yaw = f.z.atan2(f.x);
    let pitch = f.y.clamp(-1.0, 1.0).asin();
    // Базовые оси без крена: right — горизонталь, up — их перпендикуляр.
    let base = camera_basis_roll(pos, yaw, pitch, 0.0);
    let r0 = base.x_axis.truncate();
    let y0 = base.y_axis.truncate();
    let y = m.y_axis.truncate();
    let y = if y.length_squared() > 1e-8 {
        y.normalize()
    } else {
        y0
    };
    // y = cos(roll)·y0 + sin(roll)·r0 (поворот вокруг forward).
    let roll = y.dot(r0).atan2(y.dot(y0));
    (pos, yaw, pitch, roll)
}

/// Направление НА солнце из азимута и высоты (градусы). Конвенция сцены
/// (world.rs/new комментарий): +X — восток, +Z — юг; азимут — от севера по
/// часовой (145° ≈ юго-восток, 10:00 при широте 55.75°), высота — угол над
/// горизонтом. Обратное преобразование — [`sun_angles`].
pub fn sun_dir_from_angles(az_deg: f32, el_deg: f32) -> Vec3 {
    let (az, el) = (az_deg.to_radians(), el_deg.to_radians());
    vec3(az.sin() * el.cos(), el.sin(), -az.cos() * el.cos()).normalize()
}

/// Азимут/высота (градусы) из направления НА солнце. На зените (высота 90°)
/// азимут вырожден — возвращается 0.
pub fn sun_angles(dir: Vec3) -> (f32, f32) {
    let d = dir.normalize_or_zero();
    let el = d.y.clamp(-1.0, 1.0).asin().to_degrees();
    let az = if el >= 89.99 {
        0.0
    } else {
        d.x.atan2(-d.z).to_degrees()
    };
    (az, el)
}

impl World {
    /// Стартовые параметры орбитальной камеры (для сохранения сцены).
    pub fn orbit_camera(&self) -> (f32, f32, Vec3) {
        (
            self.camera_orbit_radius,
            self.camera_height,
            self.camera_target,
        )
    }

    /// Снимок редакторской камеры (орбита + свободная) для настроек
    /// редактора: карта «путь сцены → ракурс» переживает смену сцен и
    /// перезапуск редактора.
    pub fn editor_camera_prefs(&self) -> SceneCameraPrefs {
        SceneCameraPrefs {
            free_cam: self.free_cam,
            pos: self.free_cam_pos.to_array(),
            yaw: self.free_cam_yaw,
            pitch: self.free_cam_pitch,
            orbit_radius: self.camera_orbit_radius,
            orbit_height: self.camera_height,
            orbit_target: self.camera_target.to_array(),
            orbit_yaw: self.orbit_yaw,
            navigation: self.navigation.snapshot(),
        }
    }

    /// Восстановление снимка редакторской камеры (загрузка сцены, старт
    /// редактора): орбита и свободная камера целиком, как было на выходе.
    /// Тангаж клампится теми же ±89°, что и у [`World::rotate_camera`].
    /// Play-камеру не трогает — вызов гейтится вызывающим (`!playing`).
    pub fn apply_editor_camera_prefs(&mut self, prefs: &SceneCameraPrefs) {
        self.navigation.restore(prefs.navigation);
        self.free_cam = prefs.free_cam;
        self.free_cam_pos = Vec3::from_array(prefs.pos);
        self.free_cam_yaw = prefs.yaw;
        self.free_cam_pitch = prefs
            .pitch
            .clamp(-89.0f32.to_radians(), 89.0f32.to_radians());
        self.camera_orbit_radius = prefs.orbit_radius;
        self.camera_height = prefs.orbit_height;
        self.camera_target = Vec3::from_array(prefs.orbit_target);
        self.orbit_yaw = prefs.orbit_yaw;
        if self.navigation.ortho_size > 0.0 {
            self.free_cam_pitch = prefs.pitch.clamp(-std::f32::consts::FRAC_PI_2, std::f32::consts::FRAC_PI_2);
        }
    }

    /// Стресс-тест фазы 5: поле статичных «камней» (кубы/сферы) по земле
    /// вне центральной зоны. Демонстрирует GPU-driven indirect-батчи и BVH
    /// GI-прокси на тысячах инстансов.
    pub fn populate_rocks(&mut self, count: usize) {
        let base = self.instances.len();
        let mut rng = Rng::new(0xA12);
        let palette = [
            MaterialSnapshot {
                albedo: vec3(0.42, 0.40, 0.38),
                roughness: 0.85,
                metalness: 0.0,
                emissive_intensity: 0.0,
                checker: false,
                transmission: 0.0,
                sss_gain: 1.0,
                ior: 1.5,
                glass_depth: true,
                cull: Default::default(),
                texture: 0,
                texture_normal: 0,
                texture_mr: 0,
                texture_emissive: 0,
                texture_height: 0,
                tess: None,
                alpha_cutoff: 0.0,
                forward: false,
                alpha_hashed: false,
                fade_distance: 0.0,
                shader: 0,
                sg_params_key: 0,
                sg_statics_key: 0,
                material_asset: 0,
                planar_plane_id: None,
                base_pass: true,
            },
            MaterialSnapshot {
                albedo: vec3(0.30, 0.34, 0.44),
                roughness: 0.7,
                metalness: 0.0,
                emissive_intensity: 0.0,
                checker: false,
                transmission: 0.0,
                sss_gain: 1.0,
                ior: 1.5,
                glass_depth: true,
                cull: Default::default(),
                texture: 0,
                texture_normal: 0,
                texture_mr: 0,
                texture_emissive: 0,
                texture_height: 0,
                tess: None,
                alpha_cutoff: 0.0,
                forward: false,
                alpha_hashed: false,
                fade_distance: 0.0,
                shader: 0,
                sg_params_key: 0,
                sg_statics_key: 0,
                material_asset: 0,
                planar_plane_id: None,
                base_pass: true,
            },
            MaterialSnapshot {
                albedo: vec3(0.46, 0.38, 0.30),
                roughness: 0.9,
                metalness: 0.0,
                emissive_intensity: 0.0,
                checker: false,
                transmission: 0.0,
                sss_gain: 1.0,
                ior: 1.5,
                glass_depth: true,
                cull: Default::default(),
                texture: 0,
                texture_normal: 0,
                texture_mr: 0,
                texture_emissive: 0,
                texture_height: 0,
                tess: None,
                alpha_cutoff: 0.0,
                forward: false,
                alpha_hashed: false,
                fade_distance: 0.0,
                shader: 0,
                sg_params_key: 0,
                sg_statics_key: 0,
                material_asset: 0,
                planar_plane_id: None,
                base_pass: true,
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
            let mesh = if rng.unit() < 0.5 {
                MeshId::CUBE
            } else {
                MeshId::SPHERE
            };
            let y = if mesh == MeshId::SPHERE {
                s * 0.8
            } else {
                s * 0.5
            };
            let transform = trs(
                vec3(x, y, z),
                vec3(0.0, rng.unit() * std::f32::consts::TAU, 0.0),
                vec3(
                    s * (0.8 + rng.unit() * 0.4),
                    s,
                    s * (0.8 + rng.unit() * 0.4),
                ),
            );
            let material = palette[rng.next() as usize % palette.len()];
            self.instances.push(WorldObject {
                component_metadata: Default::default(),
                gameplay: Default::default(),
                nav_source: false,
                sound_surfaces: Default::default(),
                footsteps: None,
                interactable: None,
                grass: None,
                scatter: None,
                id: crate::scene::new_scene_id(),
                name: format!("Камень {}", base + placed),
                parent: None,
                ragdoll: false,
                tags: Vec::new(),
                layer: 0,
                local: transform,
                physics: None,
                script_params: std::collections::BTreeMap::new(),
                behavior_graph: Vec::new(),
                enabled: true,
                instance: MeshInstance {
                    lod_override: None,
                    sg_params: BTreeMap::new(),
                    material_params: BTreeMap::new(),
                    material_asset: 0,
                    mesh,
                    transform,
                    prev_transform: transform, // статичный камень: velocity = 0
                    material,
                    transparent: false,
                    cast_shadows: true,
                    surface_mats: std::collections::BTreeMap::new(),
                    surface_params: std::collections::BTreeMap::new(),
                    morph_weights: Vec::new(),
                    reflection_probes: Default::default(),
                    reflection_probe_anchor: 0,
                },

                canvas: None,
            });
            placed += 1;
        }
        self.materialize_surface_materials();
        self.touch();
    }

    /// Включает свободную камеру: позиция и углы наследуются от текущего
    /// орбитального ракурса, чтобы переход был бесшовным.
    pub fn enable_free_camera(&mut self) {
        if self.free_cam {
            return;
        }
        let eye = vec3(
            self.orbit_yaw.cos() * self.camera_orbit_radius,
            self.camera_height,
            self.orbit_yaw.sin() * self.camera_orbit_radius,
        );
        let dir = (self.camera_target - eye).normalize_or_zero();
        self.free_cam_pos = eye;
        self.free_cam_yaw = dir.z.atan2(dir.x);
        self.free_cam_pitch = dir.y.clamp(-1.0, 1.0).asin();
        self.free_cam = true;
    }

    /// Поза фототестов (screenshot/probe): время управляет анимациями,
    /// азимут камеры — тем же числом, как было до развязки (бит-в-бит
    /// прежние ракурсы GRAPHON_TIME).
    pub fn set_demo_time(&mut self, t: f32) {
        self.time_s = t;
        self.orbit_yaw = t;
    }

    /// Инструментам (screenshot/probe): жёстко задать свободную камеру
    /// позицией и точкой взгляда.
    pub fn set_free_camera(&mut self, pos: Vec3, look_at: Vec3) {
        // Scripted camera paths call this continuously; a plain pose update is not a cut.
        let lens_change = self.is_editor_orthographic() || self.navigation.inherited_fov.is_some();
        let pending_cut = self.navigation.cut.get();
        self.navigation = Default::default();
        self.navigation.cut.set(pending_cut || lens_change);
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

    /// Приближение/отдаление вдоль взгляда (колесо мыши, этап 8). В
    /// орбитальном режиме камера сначала наследует текущий ракурс —
    /// жест означает «пользователь взял камеру в руки», автоворот стоп.
    pub fn zoom_camera(&mut self, units: f32) {
        if units == 0.0 {
            return;
        }
        self.enable_free_camera();
        let dir = camera_dir(self.free_cam_yaw, self.free_cam_pitch);
        let shift = if self.navigation.distance > 0.0 {
            let new = (self.navigation.distance - units).clamp(0.02, 1e6);
            let shift = self.navigation.distance - new;
            self.navigation.distance = new;
            shift
        } else { units };
        self.free_cam_pos += dir * shift;
    }

    /// Панорама: сдвиг камеры вбок/вперёд по экрану (ММД-драг, этап 8).
    /// Сдвиг вдоль экранных осей right/up; не меняет глубину опорной точки.
    pub fn pan_camera(&mut self, right_units: f32, forward_units: f32) {
        if right_units.abs() < 1e-6 && forward_units.abs() < 1e-6 {
            return;
        }
        self.enable_free_camera();
        self.pan_editor_plane(right_units, forward_units);
    }

    /// Фокус на объекте (F): направление взгляда сохраняется, дистанция
    /// берётся из вертикального FOV, чтобы сфера `radius` вписалась в кадр
    /// целиком (как Frame Selected в Blender); запас 20%, минимум 2 м.
    pub fn focus_camera_on(&mut self, center: Vec3, radius: f32) {
        self.enable_free_camera();
        self.navigation.cut.set(true);
        let fov = self.view_params().0.to_radians();
        let dist = (radius / (fov * 0.5).sin() * 1.2).max(2.0);
        let dir = camera_dir(self.free_cam_yaw, self.free_cam_pitch);
        self.free_cam_pos = center - dir * dist;
        self.navigation.distance = dist;
        if self.is_editor_orthographic() { self.navigation.ortho_size = dist * (fov*0.5).tan(); }
        self.stop_editor_motion();
    }

    /// Сброс вида редакторской камеры (ленты ribbon, таб «Вид»): выход из
    /// free-cam в орбитальный ракурс по умолчанию текущей сцены.
    pub fn reset_camera_view(&mut self) {
        self.navigation.restore(None);
        self.free_cam = false;
        self.orbit_yaw = 0.0;
        self.camera_orbit_radius = self.cam_default.0;
        self.camera_height = self.cam_default.1;
        self.camera_target = self.cam_default.2;
    }

    /// Центр и радиус описывающей сферы инстанса (фокус камеры, подсказка
    /// UI): граница меша из библиотеки + масштаб инстанса.
    pub fn instance_bounds(&self, index: usize) -> Option<(Vec3, f32)> {
        let obj = self.instances.get(index)?;
        let asset = self.meshes.asset(obj.instance.mesh);
        let model = obj.instance.transform;
        let center = model.transform_point3(Vec3::from(asset.bounds_center));
        let scale = model
            .x_axis
            .length()
            .max(model.y_axis.length())
            .max(model.z_axis.length());
        Some((center, asset.bounds_radius * scale))
    }

    /// Центр и радиус описывающей сферы сущности любого типа (фокус камеры
    /// по F): таблица «тип → (точка, радиус)» совпадает с box-select
    /// (selection.rs). Меш-объект — сфера bounds из библиотеки, остальные
    /// типы — точка-центр с нулевым радиусом (фокус на позицию без отъезда).
    pub fn slot_focus_bounds(&self, slot: EntitySlot) -> Option<(Vec3, f32)> {
        let point = |m: Mat4| (m.w_axis.truncate(), 0.0);
        match slot {
            EntitySlot::Object(i) => self.instance_bounds(i),
            EntitySlot::Group(i) => self.groups.get(i).and_then(|n| {
                n.spline
                    .as_ref()
                    .and_then(|spline| crate::spline::world_bounds(spline, n.transform))
                    .or_else(|| Some(point(n.transform)))
            }),
            EntitySlot::Camera(i) => self.cameras.get(i).map(|n| point(n.transform)),
            EntitySlot::Light(i) => self.lights.get(i).map(|n| point(n.transform)),
            EntitySlot::Emitter(i) => self.emitters.get(i).map(|n| point(n.transform)),
            EntitySlot::Particles(i) => self.particles.get(i).map(|n| point(n.transform)),
            EntitySlot::Decal(i) => self.decals.get(i).map(|d| point(d.snapshot.model)),
            EntitySlot::PostVolume(i) => self.post_volumes.get(i).map(|n| point(n.transform)),
            EntitySlot::FogVolume(i) => self.fog_volume_nodes.get(i).map(|n| point(n.transform)),
            EntitySlot::ReflectionProbe(i) => self
                .reflection_probe_nodes
                .get(i)
                .map(|n| (n.transform.w_axis.truncate(), n.radius)),
        }
    }

    /// Текущая позиция глаза камеры (орбита или свободная) — дебаг-вывод.
    pub fn camera_position(&self) -> Vec3 {
        if self.free_cam {
            self.free_cam_pos
        } else {
            vec3(
                self.orbit_yaw.cos() * self.camera_orbit_radius,
                self.camera_height,
                self.orbit_yaw.sin() * self.camera_orbit_radius,
            )
        }
    }

    /// Поворот взгляда мышью (радианы).
    pub fn rotate_camera(&mut self, dyaw: f32, dpitch: f32) {
        if !self.free_cam {
            return;
        }
        self.free_cam_yaw += dyaw;
        self.free_cam_pitch =
            (self.free_cam_pitch + dpitch).clamp(-89.0f32.to_radians(), 89.0f32.to_radians());
    }

    /// Полёт: вперёд/вбок по взгляду (вперёд — включая тангаж). Скорость
    /// приходит из настроек редактора (`EditorSettings.editor_cam`) —
    /// const CAMERA_SPEED остался только дефолтом и для Play-фолбэка.
    pub fn move_camera(&mut self, forward_input: f32, strafe_input: f32, dt: f32, speed: f32) {
        if !self.free_cam {
            return;
        }
        let f = camera_dir(self.free_cam_yaw, self.free_cam_pitch);
        let right = vec3(-f.z, 0.0, f.x);
        let move_dir = f * forward_input + right * strafe_input;
        if move_dir.length_squared() > 1e-8 {
            self.free_cam_pos += move_dir.normalize() * speed * dt;
        }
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
        let fwd_h = if fwd_h.length_squared() > 1e-8 {
            fwd_h.normalize()
        } else {
            fwd_h
        };
        // Вбок — перпендикуляр горизонтального вперёд-вектора (единичный):
        // от наклонного взгляда он вышел бы длиной cos(pitch).
        let right = vec3(-fwd_h.z, 0.0, fwd_h.x);
        self.free_cam_pos += fwd_h * forward_units + right * strafe_units;
    }

    /// Камера extract/пробы координат: (глаз, view, proj) — единая точка
    /// правды, чтобы probe() видела ровно ту же камеру, что и кадр.
    /// В Play (этап 21c) — игровая камера: поза из [`World::play_cam`],
    /// проекция из активной камеры-сущности (дефолты без неё).
    /// В Edit — «смотреть через камеру» (35c): view_camera указывает на
    /// камеру-сущность — поза и проекция её; иначе редакторская (орбита/
    /// свободная) с переданными fov/near/far.
    pub(crate) fn camera(
        &self,
        aspect_ratio: f32,
        fov_deg: f32,
        near: f32,
        far: f32,
    ) -> (Vec3, Mat4, Mat4) {
        if self.playing {
            let (fov, near, far) = self.play_view_params();
            let play_cam = self.play_cam;
            let f = camera_dir(play_cam.yaw, play_cam.pitch);
            // Крен — поворот up-вектора камеры вокруг forward.
            let up = glam::Quat::from_axis_angle(f, play_cam.roll) * Vec3::Y;
            let v = glam::camera::rh::view::look_at_mat4(play_cam.pos, play_cam.pos + f, up);
            // Проекция — из активной камеры-сущности: ortho-нода даёт ortho.
            let proj = self
                .play_source_camera()
                .map(|c| c.proj_mat(aspect_ratio))
                .unwrap_or_else(|| {
                    glam::camera::rh::proj::directx::perspective(
                        fov.to_radians(),
                        aspect_ratio,
                        near,
                        far,
                    )
                });
            return (play_cam.pos, v, proj);
        }
        // Смотреть через камеру сцены (35c): поза ноды (взгляд вдоль −Z),
        // проекция — её fov/near/far. Несуществующий id — редакторская.
        if let Some(vid) = self.view_camera {
            if let Some(c) = self.cameras.iter().find(|c| c.id == vid) {
                let position = c.transform.w_axis.truncate();
                let f = -c.transform.z_axis.truncate();
                let f = if f.length_squared() > 1e-8 {
                    f.normalize()
                } else {
                    Vec3::NEG_Z
                };
                // up — из позы ноды (несёт крен, записанный секвенцией);
                // дефолт — мировой Y для вырожденной матрицы.
                let up = c.transform.y_axis.truncate();
                let up = if up.length_squared() > 1e-8 {
                    up.normalize()
                } else {
                    Vec3::Y
                };
                let v = glam::camera::rh::view::look_at_mat4(position, position + f, up);
                let proj = c.proj_mat(aspect_ratio);
                return (position, v, proj);
            }
        }
        let (position, view) = if self.free_cam {
            let f = camera_dir(self.free_cam_yaw, self.free_cam_pitch);
            let right = vec3(-self.free_cam_yaw.sin(), 0.0, self.free_cam_yaw.cos());
            let up = if self.navigation.roll != 0.0 || self.free_cam_pitch.abs() >= 89.9f32.to_radians() {
                glam::Quat::from_axis_angle(f, self.navigation.roll) * right.cross(f)
            } else { Vec3::Y };
            let v = glam::camera::rh::view::look_at_mat4(self.free_cam_pos, self.free_cam_pos + f, up);
            (self.free_cam_pos, v)
        } else {
            let position = vec3(
                self.orbit_yaw.cos() * self.camera_orbit_radius,
                self.camera_height,
                self.orbit_yaw.sin() * self.camera_orbit_radius,
            );
            let v = glam::camera::rh::view::look_at_mat4(position, self.camera_target, Vec3::Y);
            (position, v)
        };
        let projection = if self.is_editor_orthographic() { crate::scene::CamProjection::Orthographic } else { crate::scene::CamProjection::Perspective };
        let proj = projection_matrix(projection, fov_deg, self.navigation.ortho_size, aspect_ratio, near, far);
        (position, view, proj)
    }

    /// Параметры проекции ТЕКУЩЕГО источника вида (35c): игра — активная
    /// камера, просмотр — камера-сущность, иначе дефолты редактора. Пикинг
    /// гизмо и аудио-слушатель обязаны брать отсюда — иначе при просмотре
    /// через камеру лучи клика разъедутся с картинкой.
    pub fn view_params(&self) -> (f32, f32, f32) {
        if self.playing {
            return self.play_view_params();
        }
        if let Some(vid) = self.view_camera {
            if let Some(c) = self.cameras.iter().find(|c| c.id == vid) {
                return (c.fov, c.near, c.far);
            }
        }
        // Редакторская камера: клип-плоскости из настроек (лента «Вид»),
        // синкаемых App из сессии; без сессии — дефолты NEAR/FAR.
        let [near, far] = self.navigation.inherited_clip.unwrap_or([self.editor_cam_near,self.editor_cam_far]);
        (self.navigation.inherited_fov.unwrap_or(FOV_DEG), near, far)
    }

    /// Параметры проекции Play: активная камера-сущность или дефолты кадра.
    pub(crate) fn play_view_params(&self) -> (f32, f32, f32) {
        match self.play_source_camera() {
            Some(c) => (c.fov, c.near, c.far),
            None => (FOV_DEG, NEAR, FAR),
        }
    }

    /// Активная камера Play (35b): явная active, иначе первая «летающая»
    /// (fly — миграция старых сцен без active), иначе первая вообще.
    pub fn play_source_camera(&self) -> Option<&CameraNode> {
        self.cameras
            .iter()
            .find(|c| c.active)
            .or_else(|| self.cameras.iter().find(|c| c.fly))
            .or_else(|| self.cameras.first())
    }

    /// id активной камеры Play (write-through позы, UI).
    pub fn play_source_camera_id(&self) -> Option<u64> {
        self.play_source_camera().map(|c| c.id)
    }

    /// Игровая поза камеры: 0 — текущий вид, иначе id камеры-сущности.
    pub fn game_camera_pose(&self, id: u64) -> Option<PlayCamera> {
        if self.playing && (id == 0 || self.play_source_camera_id() == Some(id)) {
            return Some(self.play_cam);
        }
        let id = if id == 0 {
            self.play_source_camera_id()?
        } else {
            id
        };
        self.game_camera_node_pose(id)
    }

    /// Cut из графа. Сохраняет позу старой камеры и сразу читает новую.
    /// Timeline с camera/cut-треком владеет видом до Stop/Finish.
    pub fn activate_play_camera(&mut self, id: u64) -> bool {
        if !self.playing || self.sequence_owns_camera() {
            return false;
        }
        let Some(index) = self.cameras.iter().position(|camera| camera.id == id) else {
            return false;
        };
        if self.play_source_camera_id() == Some(id) {
            self.set_active_camera(Some(index));
            return true;
        }
        self.sync_play_camera_to_node();
        self.set_active_camera(Some(index));
        if let Some(pose) = self.game_camera_node_pose(id) {
            self.play_cam = pose;
        }
        self.play_cam_manual = false;
        true
    }

    fn game_camera_node_pose(&self, id: u64) -> Option<PlayCamera> {
        let camera = self.cameras.iter().find(|camera| camera.id == id)?;
        let (pos, yaw, pitch, roll) = camera_pose_decompose(camera.transform);
        Some(PlayCamera {
            pos,
            yaw,
            pitch,
            roll,
        })
    }

    /// Эксклюзивная установка активной камеры (35b, «Main Camera» Unity):
    /// у прочих active снимается. None — снять со всех (выбор вернётся к
    /// правилу «первая fly»).
    pub fn set_active_camera(&mut self, idx: Option<usize>) {
        for (i, c) in self.cameras.iter_mut().enumerate() {
            c.active = Some(i) == idx;
        }
        self.touch();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// decompose(camera_basis_roll) возвращает те же позицию/направление/крен:
    /// пересобранная матрица совпадает с исходной (углы могут отличаться на
    /// 2π, поэтому сравниваем матрицы).
    #[test]
    fn camera_basis_roll_round_trips_through_decompose() {
        let pos = vec3(1.5, -2.0, 7.0);
        for (yaw, pitch, roll) in [
            (0.0, 0.0, 0.0),
            (0.8, -0.4, 0.5),
            (2.9, 0.6, -1.2),
            (-1.3, -0.7, std::f32::consts::PI),
        ] {
            let m = camera_basis_roll(pos, yaw, pitch, roll);
            let (p, y, pi, r) = camera_pose_decompose(m);
            assert!((p - pos).length() < 1e-5, "позиция");
            let back = camera_basis_roll(p, y, pi, r);
            let (a, b) = (m.to_cols_array(), back.to_cols_array());
            for i in 0..16 {
                assert!(
                    (a[i] - b[i]).abs() < 1e-4,
                    "yaw={yaw} pitch={pitch} roll={roll}: ось {i} {} vs {}",
                    a[i],
                    b[i]
                );
            }
            // Без крена decompose даёт 0.
            let flat = camera_pose_decompose(camera_basis(pos, yaw, pitch));
            assert!(flat.3.abs() < 1e-4, "roll без крена = 0: {}", flat.3);
        }
    }

    /// Play-вид с креном: up наклонён (не мировой Y), forward прежний.
    #[test]
    fn play_view_applies_roll_to_up_only() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        world.playing = true;
        world.play_cam = PlayCamera {
            pos: Vec3::ZERO,
            yaw: 0.0,
            pitch: 0.0,
            roll: 0.5,
        };
        let (_, view, _) = world.camera(16.0 / 9.0, 50.0, 0.1, 100.0);
        // Строки view: right, up, −forward.
        let forward = -view.row(2).truncate();
        let up = view.row(1).truncate();
        assert!(
            (forward - camera_dir(0.0, 0.0)).length() < 1e-5,
            "forward не меняется креном: {forward:?}"
        );
        let expected_up = glam::Quat::from_axis_angle(camera_dir(0.0, 0.0), 0.5) * Vec3::Y;
        assert!(
            (up - expected_up).length() < 1e-5,
            "up наклонён вокруг forward: {up:?} vs {expected_up:?}"
        );
        assert!(up.dot(Vec3::Y) < 0.99, "крен реально наклоняет up");
    }

    /// Превью секвенции («смотреть через камеру»): up тоже из позы ноды —
    /// крен, записанный в матрицу, виден в Edit-виде.
    #[test]
    fn view_through_camera_respects_node_roll() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let m = camera_basis_roll(Vec3::new(0.0, 0.0, -5.0), 0.0, 0.0, 0.5);
        world.cameras.push(crate::world::CameraNode {
            tags: Vec::new(),
            id: 300,
            name: "preview".into(),
            parent: None,
            local: m,
            transform: m,
            fov: 50.0,
            near: 0.1,
            far: 100.0,
            projection: crate::scene::CamProjection::Perspective,
            post_stack: Vec::new(),
            ortho_size: crate::scene::DEFAULT_CAM_ORTHO_SIZE,
            fly: false,
            speed: 6.0,
            sensitivity: 2.2,
            active: false,
            behavior_graph: Vec::new(),
            script_params: std::collections::BTreeMap::new(),
            canvas: None,
        });
        world.view_camera = Some(300);
        let (_, view, _) = world.camera(16.0 / 9.0, 50.0, 0.1, 100.0);
        let forward = -view.row(2).truncate();
        let up = view.row(1).truncate();
        assert!(
            (forward - camera_dir(0.0, 0.0)).length() < 1e-5,
            "forward прежний: {forward:?}"
        );
        let expected_up = glam::Quat::from_axis_angle(camera_dir(0.0, 0.0), 0.5) * Vec3::Y;
        assert!(
            (up - expected_up).length() < 1e-4,
            "up из позы ноды: {up:?} vs {expected_up:?}"
        );
    }
}

/// The legacy compass is a public authored-scene convention, including at the zenith.
#[cfg(test)]
#[test]
fn time_of_day_manual_axes() {
    for (azimuth, elevation, expected) in [
        (0.0, 0.0, Vec3::NEG_Z),
        (90.0, 0.0, Vec3::X),
        (180.0, 0.0, Vec3::Z),
        (270.0, 0.0, Vec3::NEG_X),
        (213.0, 90.0, Vec3::Y),
    ] {
        let direction = sun_dir_from_angles(azimuth, elevation);
        assert!(direction.abs_diff_eq(expected, 1e-5));
        let (az, el) = sun_angles(direction);
        assert!(sun_dir_from_angles(az, el).abs_diff_eq(expected, 1e-5));
    }
}

#[cfg(test)]
mod editor_navigation_regression {
    use super::*;
    #[test]
    fn editor_camera_pan_follows_screen_vertical_not_ground() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        world.set_free_camera(Vec3::ZERO, Vec3::NEG_Z);
        world.pan_camera(0.0, 1.0);
        assert!(world.camera_position().abs_diff_eq(Vec3::Y, 1e-6));
    }
}
