//! Пост-вольюмы (модель Unreal PostProcessVolume): зоны сцены, чьи
//! переопределённые пост-параметры лерпятся в глобальные настройки по весу
//! влияния на камеру. Эффект всегда один — блендятся ЗНАЧЕНИЯ до прохода,
//! не изображения.
//!
//! (локальный пост-процесс: ядро — вес и блендинг; мир/редактор — лист
//! иерархии по образцу камер 35a/листьев 39)

use super::*;

/// Полуразмер бокса волюма в локальном пространстве (юнит-куб: полные
/// размеры задаёт масштаб трансформа, как у примитива «Куб»).
const HALF_EXTENT: f32 = 0.5;

/// Имя vec3-оверрайда цвета виньетки (единственный не-скалярный параметр).
pub const POST_VOLUME_COLOR_FIELD: &str = "vignette_color";

macro_rules! post_scalar_fields {
    ($mac:ident) => {
        $mac! {
            bloom_threshold, bloom_knee, bloom_intensity, bloom_spread,
            anamorphic_intensity, anamorphic_threshold,
            flare_intensity, flare_ghosts, flare_halo, flare_occlusion,
            dirt_strength,
            dof_focus_dist, dof_range, dof_max_coc, dof_radius,
            auto_exposure, exposure_key, metering_center,
            exposure_min, exposure_max, adapt_speed_up, adapt_speed_down,
            saturation, contrast, temperature,
            ca_strength, grain_intensity, grain_size, pixelate,
            vignette_strength, vignette_roundness, vignette_softness,
            purkinje, purkinje_threshold, daltonize,
            bands, night_vision, thermal, frame_width, godrays_strength,
            motion_blur.shutter_angle, motion_blur.max_pixels,
            bokeh_dof.focus_distance_m, bokeh_dof.focal_length_mm, bokeh_dof.f_number,
            bokeh_dof.sensor_width_mm, bokeh_dof.max_radius_px, bokeh_dof.blade_curvature,
            bokeh_dof.blade_rotation_deg, local_exposure.strength, local_exposure.shadows,
            local_exposure.highlights, local_exposure.detail, local_exposure.max_ev, lut3d.intensity,
            kuwahara.strength, lens_dirt.intensity, lens_distortion.strength, lens_distortion.zoom,
            anamorphic_streaks.intensity, anamorphic_streaks.length_px, anamorphic_streaks.threshold,
            anamorphic_streaks.knee, anamorphic_streaks.angle_deg,
            sharpen_deblur.strength, sharpen_deblur.radius_px, sharpen_deblur.noise_floor,
        }
    };
}

/// Имена пост-параметров, которые волюм может переопределять: скаляры —
/// ключи = поля [`PostSettingsSnapshot`] (они же ключи `settings` в .ges),
/// плюс [`POST_VOLUME_COLOR_FIELD`].
macro_rules! field_names {
    ($($name:ident $(.$sub:ident)?,)*) => {
        &[$(concat!(stringify!($name) $(, ".", stringify!($sub))?)),*]
    };
}
pub const POST_VOLUME_SCALAR_FIELDS: &[&str] = post_scalar_fields!(field_names);

/// Полный список имён для выпадающего списка инспектора (цвет первым).
pub fn post_volume_fields() -> impl Iterator<Item = &'static str> {
    std::iter::once(POST_VOLUME_COLOR_FIELD).chain(POST_VOLUME_SCALAR_FIELDS.iter().copied())
}

/// Пост-вольюм мира (лист иерархии): бокс-зона (unbound — весь уровень) с
///sparse-оверрайдами пост-параметров. Приоритет/вес/фоллау — семантика UE.
#[derive(Clone, PartialEq, Debug)]
pub struct PostVolumeNode {
    /// Стабильный идентификатор сущности (из файла сцены / new_uid).
    pub id: u64,
    pub name: String,

    /// Теги геймплея (как у объектов): HasTag/FindByTag/Chase/фильтры.
    pub tags: Vec<String>,
    /// Родитель по id — объект ИЛИ пустышка; None — корень (лист
    /// иерархии, родителем волюм быть не может).
    pub parent: Option<u64>,
    /// Локальный трансформ (относительно родителя; у корней = мировой).
    /// Масштаб = ПОЛНЫЕ размеры бокса.
    pub local: Mat4,
    /// Композированный мир (recompute_hierarchy); читают extract/гизмо.
    pub transform: Mat4,
    /// UE Unbound: действовать на весь уровень (границы и фоллау игнорируются).
    pub unbound: bool,
    /// UE Priority: выше — применяется позже и выигрывает конфликт.
    pub priority: f32,
    /// UE BlendRadius: ширина фоллау за пределами бокса (мировые единицы).
    pub blend_radius: f32,
    /// UE BlendWeight: общий множитель силы волюма (0 — выключен).
    pub blend_weight: f32,
    /// Переопределённые пост-параметры: имя поля → значение. Блендятся
    /// только заданные (UE-модель override-флагов в FPostProcessSettings).
    pub overrides: BTreeMap<String, SgParamValue>,
}

impl Default for PostVolumeNode {
    fn default() -> Self {
        Self {
            tags: Vec::new(),
            id: 0,
            name: String::new(),
            parent: None,
            local: Mat4::IDENTITY,
            transform: Mat4::IDENTITY,
            unbound: false,
            priority: 0.0,
            blend_radius: 2.0,
            blend_weight: 1.0,
            overrides: BTreeMap::new(),
        }
    }
}

impl PostVolumeNode {
    /// Вес влияния волюма на точку камеры: unbound/внутри бокса —
    /// blend_weight; снаружи в пределах blend_radius — линейный спад
    /// (как UE BlendRadius); дальше — 0.
    pub fn weight_at(&self, point: Vec3) -> f32 {
        if self.unbound {
            return self.blend_weight;
        }
        if self.blend_weight <= 0.0 {
            return 0.0;
        }
        let local = (self.transform.inverse() * point.extend(1.0)).truncate();
        if !local.is_finite() {
            return 0.0; // вырожденный трансформ (нулевой масштаб) — мимо
        }
        let overshoot = (local.abs() - Vec3::splat(HALF_EXTENT)).max(Vec3::ZERO);
        if overshoot.max_element() <= 0.0 {
            return self.blend_weight; // камера внутри
        }
        if self.blend_radius <= 0.0 {
            return 0.0;
        }
        // Мировое расстояние до бокса: локальный перелёт через линейную
        // часть матрицы (поворот+масштаб).
        let distance = self.transform.transform_vector3(overshoot).length();
        self.blend_weight * (1.0 - distance / self.blend_radius).clamp(0.0, 1.0)
    }

    /// Лерп переопределённых полей волюма в настройки (weight — вес точки
    /// от [`Self::weight_at`]). Неизвестные имена и типы игнорируются —
    /// сцены из будущего не роняют кадр.
    pub fn blend_into(&self, post: &mut PostSettingsSnapshot, weight: f32) {
        if weight <= 0.0 {
            return;
        }
        for (key, value) in &self.overrides {
            if key == POST_VOLUME_COLOR_FIELD {
                if let SgParamValue::Vec3(color) = value {
                    for channel in 0..3 {
                        post.vignette_color[channel] +=
                            (color[channel] - post.vignette_color[channel]) * weight;
                    }
                }
                continue;
            }
            let SgParamValue::Scalar(target) = value else {
                continue;
            };
            lerp_scalar_field(post, key, *target, weight);
        }
    }
}

fn lerp_scalar_field(post: &mut PostSettingsSnapshot, key: &str, target: f32, weight: f32) {
    macro_rules! arms {
        ($($name:ident $(.$sub:ident)?,)*) => {
            match key {
                $(concat!(stringify!($name) $(, ".", stringify!($sub))?) => {
                    post.$name $(.$sub)? += (target - post.$name $(.$sub)?) * weight;
                })*
                _ => {}
            }
        };
    }
    post_scalar_fields!(arms);
}

impl World {
    /// Локальный пост (UE): волюмы с весом > 0 лерпят свои оверрайды в
    /// настройки по возрастанию priority — высокий применяется последним
    /// и выигрывает; равный — интерполяция в порядке следования.
    pub fn blend_post_volumes(&self, post: &mut PostSettingsSnapshot, camera: Vec3) {
        let mut hits: Vec<(&PostVolumeNode, f32)> = self
            .post_volumes
            .iter()
            .filter(|volume| self.visible_in_editor(volume.id))
            .map(|volume| (volume, volume.weight_at(camera)))
            .filter(|(_, weight)| *weight > 0.0)
            .collect();
        hits.sort_by(|a, b| {
            a.0.priority
                .partial_cmp(&b.0.priority)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        for (volume, weight) in hits {
            volume.blend_into(post, weight);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn volume(transform: Mat4) -> PostVolumeNode {
        PostVolumeNode {
            id: 1,
            name: "зона".into(),
            ..Default::default()
        }
        .with_transform(transform)
    }

    impl PostVolumeNode {
        fn with_transform(mut self, transform: Mat4) -> Self {
            self.local = transform;
            self.transform = transform;
            self
        }
    }

    #[test]
    fn weight_is_full_inside_and_falls_off_over_radius() {
        let v = volume(Mat4::from_translation(vec3(0.0, 2.0, 0.0)));
        // Куб 1×1×1: внутри — полный вес.
        assert_eq!(v.weight_at(vec3(0.1, 2.0, 0.0)), 1.0);
        // Дефолтный радиус 2.0: сразу за гранью — фоллау, а не ноль.
        assert!((v.weight_at(vec3(0.0, 2.75, 0.0)) - 0.875).abs() < 1e-5);
        // Нулевой радиус — жёсткая граница.
        let mut hard = v.clone();
        hard.blend_radius = 0.0;
        assert_eq!(hard.weight_at(vec3(0.0, 2.75, 0.0)), 0.0);
        // Радиус 1.0: середина фоллау (0.5 за гранью) — полвеса.
        let mut stretched = v.clone();
        stretched.blend_radius = 1.0;
        let mid = stretched.weight_at(vec3(0.0, 3.0, 0.0));
        assert!((mid - 0.5).abs() < 1e-5, "середина фоллау = полвеса, {mid}");
        assert_eq!(
            stretched.weight_at(vec3(0.0, 4.5, 0.0)),
            0.0,
            "дальше радиуса"
        );
        assert_eq!(
            stretched.weight_at(vec3(0.0, 2.0, 0.0)),
            1.0,
            "внутри — без фоллау"
        );
    }

    #[test]
    fn unbound_and_weight_rules() {
        let mut v = volume(Mat4::from_translation(Vec3::ONE * 100.0));
        v.unbound = true;
        v.blend_weight = 0.4;
        assert!(
            (v.weight_at(Vec3::ZERO) - 0.4).abs() < 1e-6,
            "unbound — везде"
        );
        v.unbound = false;
        assert_eq!(v.weight_at(Vec3::ZERO), 0.0, "нулевой вес — нигде");
    }

    #[test]
    fn blend_lerps_only_overridden_fields() {
        let mut v = volume(Mat4::IDENTITY);
        v.overrides
            .insert("bloom_intensity".into(), SgParamValue::Scalar(1.0));
        v.overrides.insert(
            POST_VOLUME_COLOR_FIELD.into(),
            SgParamValue::Vec3([1.0, 0.0, 0.5]),
        );
        v.overrides
            .insert("нет_такого".into(), SgParamValue::Scalar(9.0));
        let mut post = PostSettingsSnapshot::default();
        post.bloom_intensity = 0.25;
        post.saturation = 0.7;
        v.blend_into(&mut post, 0.5);
        assert!((post.bloom_intensity - 0.625).abs() < 1e-6, "лерп по весу");
        assert!(
            (post.saturation - 0.7).abs() < 1e-6,
            "не задано — не тронуто"
        );
        assert_eq!(post.vignette_color, [0.5, 0.0, 0.25], "цвет лерпится");
    }

    #[test]
    fn every_declared_field_is_blendable() {
        // Синхронизация списка с PostSettingsSnapshot: опечатка в имени
        // (или новое поле без ветки в lerp_scalar_field) ловится здесь.
        let mut post = PostSettingsSnapshot::default();
        for name in post_volume_fields() {
            let mut volume = PostVolumeNode::default();
            volume
                .overrides
                .insert(name.into(), SgParamValue::Scalar(123.0));
            volume.blend_into(&mut post, 1.0);
        }
        assert!((post.bloom_intensity - 123.0).abs() < 1e-5);
        assert!((post.godrays_strength - 123.0).abs() < 1e-5);
    }

    #[test]
    fn higher_priority_blends_last_and_wins() {
        let mut low = volume(Mat4::IDENTITY);
        low.priority = 0.0;
        low.overrides
            .insert("saturation".into(), SgParamValue::Scalar(0.0));
        let mut high = volume(Mat4::IDENTITY);
        high.priority = 10.0;
        high.overrides
            .insert("saturation".into(), SgParamValue::Scalar(2.0));
        let mut world = World::from_scene(&SceneData::demo());
        world.post_volumes.push(high);
        world.post_volumes.push(low);
        let mut post = PostSettingsSnapshot::default();
        world.blend_post_volumes(&mut post, Vec3::ZERO);
        assert!(
            (post.saturation - 2.0).abs() < 1e-6,
            "высокий приоритет побеждает"
        );
    }
}
