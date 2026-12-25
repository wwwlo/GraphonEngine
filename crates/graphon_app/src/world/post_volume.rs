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

mod catalog;
mod resolver;
pub(crate) use catalog::{PostField, POST_FIELDS};
pub(crate) use resolver::{enabled_on_base, PostLayerIntensities};

#[cfg(test)]
pub fn post_volume_fields() -> impl Iterator<Item = &'static str> {
    POST_FIELDS.iter().map(|field| field.key)
}

/// Пост-вольюм мира (лист иерархии): бокс-зона (unbound — весь уровень) с
///sparse-оверрайдами пост-параметров. Приоритет/вес/фоллау — семантика UE.
#[derive(Clone, PartialEq, Debug)]
pub struct PostVolumeNode {
    pub shape: crate::scene::PostVolumeShape,
    pub profile: crate::scene::LocalPostProfile,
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
            shape: Default::default(),
            profile: Default::default(),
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
        let finite =
            self.blend_weight.is_finite() && self.priority.is_finite() && point.is_finite();
        if !finite {
            return 0.;
        }
        let weight = self.blend_weight.clamp(0., 1.);
        if self.unbound || weight == 0. {
            return weight;
        }
        if !self.transform.is_finite() || self.transform.determinant().abs() <= f32::MIN_POSITIVE {
            return 0.;
        }
        let distance = match self.shape {
            crate::scene::PostVolumeShape::Sphere => {
                // The enclosing sphere uses the largest transformed axis as diameter.
                let radius = [
                    self.transform.x_axis,
                    self.transform.y_axis,
                    self.transform.z_axis,
                ]
                .into_iter()
                .map(|v| v.truncate().length())
                .fold(0., f32::max)
                    * HALF_EXTENT;
                (point.distance(self.transform.w_axis.truncate()) - radius).max(0.)
            }
            crate::scene::PostVolumeShape::Box => {
                let local = self.transform.inverse().transform_point3(point);
                if !local.is_finite() {
                    return 0.;
                }
                let nearest = local.clamp(Vec3::splat(-HALF_EXTENT), Vec3::splat(HALF_EXTENT));
                self.transform.transform_vector3(local - nearest).length()
            }
        };
        if !distance.is_finite() {
            return 0.;
        }
        if distance == 0. {
            weight
        } else if self.blend_radius.is_finite() && self.blend_radius > 0. {
            weight * (1. - distance / self.blend_radius).clamp(0., 1.)
        } else {
            0.
        }
    }

    /// Лерп переопределённых полей волюма в настройки (weight — вес точки
    /// от [`Self::weight_at`]). Неизвестные имена и типы игнорируются —
    /// сцены из будущего не роняют кадр.
    pub fn blend_into(&self, post: &mut PostSettingsSnapshot, weight: f32) {
        if weight <= 0. {
            return;
        }
        for (key, target) in &self.overrides {
            if let Some(f) = POST_FIELDS.iter().find(|f| f.key == key) {
                let v = resolver::blend_value(&(f.read)(post), target, weight);
                (f.write)(post, &v);
            } else if key == "dirt_strength" {
                // Inert historical uniform, preserved for round-trip compatibility.
                if let SgParamValue::Scalar(x) = target {
                    if x.is_finite() {
                        post.dirt_strength += (x - post.dirt_strength) * weight;
                    }
                }
            }
        }
    }
}

impl World {
    /// Preserve scene order on equal priorities, including old authored overlaps.
    pub(crate) fn active_post_volumes(&self, camera: Vec3) -> Vec<(&PostVolumeNode, f32)> {
        let mut hits: Vec<_> = self
            .post_volumes
            .iter()
            .filter(|v| self.visible_in_editor(v.id))
            .filter_map(|v| {
                let w = v.weight_at(camera);
                (w > 0.).then_some((v, w))
            })
            .collect();
        hits.sort_by(|(a, _), (b, _)| {
            a.priority
                .partial_cmp(&b.priority)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        hits
    }

    #[cfg(test)]
    pub fn blend_post_volumes(&self, post: &mut PostSettingsSnapshot, camera: Vec3) {
        for (v, w) in self.active_post_volumes(camera) {
            v.blend_into(post, w);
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

#[cfg(test)]
mod local_profile_acceptance {
    use super::*;
    #[test]
    fn local_post_profile_activates_globally_disabled_bloom_on_file_load() {
        let wire = r#"
scene: {version: 1, name: profile}
settings:
  camera: {orbit_radius: 9.5, height: 4.4, target: [0.0, 0.9, 0.0]}
  sun: {dir: [0.5, 0.487, 0.716], color: [1.0, 0.94, 0.86], intensity: 8.0}
  ambient: {sky: [0.34, 0.46, 0.66], sky_gain: 0.12, ground: [0.32, 0.26, 0.2], ground_gain: 0.08}
nodes:
  - id: 501
    name: zone
    kind: post_volume
    post_volume:
      unbound: true
      blend_weight: 0.25
      settings: {bloom_intensity: 0.8}
      profile: {effects: {bloom: true}}
"#;
        let scene =
            SceneData::from_ges_str(wire, &crate::asset_ids::AssetRegistry::empty()).unwrap();
        let mut world = World::from_scene(&scene);
        world.bloom_enabled = false;
        let snap = world.extract(1.0, 50.0, 0.1, 80.0);
        assert!(
            (snap.post.bloom_intensity - 0.2).abs() < 1e-6,
            "off outside; quarter of local 0.8 inside: got {}",
            snap.post.bloom_intensity
        );
    }
}

#[cfg(test)]
mod profile_tests;
