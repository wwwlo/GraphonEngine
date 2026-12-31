//! Патчи префабов: diff_* (шаблон → «отличия»), upsert_set_patches,
//! drop_set_patches_for.
//!
//! (этап R5: механический вынос из scene.rs без изменения логики)

use super::*;
use serde_yaml_ng::Value;

// Only store local edits, so a prefab refresh can inherit untouched properties.
#[derive(serde::Serialize, serde::Deserialize, Default)]
pub(super) struct GameplayOverrides {
    removed: Vec<String>,
    cleared: Vec<(String, String)>,
    changed: GameplayComponents,
}

impl GameplayOverrides {
    fn between(base: &GameplayComponents, local: &GameplayComponents) -> Self {
        let mut edits = Self::default();
        for (name, fields) in base {
            if let Some(current) = local.get(name) {
                for key in fields.keys().filter(|key| !current.contains_key(*key)) {
                    edits.cleared.push((name.clone(), key.clone()));
                }
            } else {
                edits.removed.push(name.clone());
            }
        }
        for (name, fields) in local {
            let Some(original) = base.get(name) else {
                edits.changed.insert(name.clone(), fields.clone());
                continue;
            };
            for (key, value) in fields {
                if original.get(key) != Some(value) {
                    edits
                        .changed
                        .entry(name.clone())
                        .or_default()
                        .insert(key.clone(), value.clone());
                }
            }
        }
        edits
    }

    pub(super) fn apply(self, target: &mut GameplayComponents) {
        for name in self.removed {
            target.remove(&name);
        }
        for (name, key) in self.cleared {
            if let Some(fields) = target.get_mut(&name) {
                fields.remove(&key);
            }
        }
        for (name, fields) in self.changed {
            target.entry(name).or_default().extend(fields);
        }
    }
}

/// Diff объекта с шаблонным: список отличий (prop, текущее значение).
pub(crate) fn diff_object(t: &SceneObject, c: &SceneObject) -> Vec<(String, Value)> {
    let mut d = Vec::new();
    if t.tags != c.tags {
        d.push(("tags".into(), Value::Sequence(c.tags.iter().map(|tag| v_string(tag)).collect())));
    }
    if t.name != c.name {
        d.push(("name".to_string(), v_string(&c.name)));
    }
    // Слой (ПР2): индекс в слоях проекта — set-патч «layer».
    if t.layer != c.layer {
        d.push((
            "layer".to_string(),
            serde_yaml_ng::to_value(c.layer).unwrap_or(Value::Null),
        ));
    }
    if t.pos != c.pos {
        d.push(("transform.pos".to_string(), v_f3(c.pos)));
    }
    if t.rot_x != c.rot_x {
        d.push(("transform.rot_x".to_string(), v_f32(c.rot_x)));
    }
    if t.rot_y != c.rot_y {
        d.push(("transform.rot_y".to_string(), v_f32(c.rot_y)));
    }
    if t.rot_z != c.rot_z {
        d.push(("transform.rot_z".to_string(), v_f32(c.rot_z)));
    }
    if t.scale != c.scale {
        d.push(("transform.scale".to_string(), v_f3(c.scale)));
    }
    if t.mesh != c.mesh {
        d.push((
            "mesh.source".to_string(),
            v_string(&mesh_ref(&c.mesh, None).path),
        ));
    }
    if t.transparent != c.transparent {
        d.push(("transparent".to_string(), v_bool(c.transparent)));
    }
    if t.cast_shadows != c.cast_shadows {
        d.push(("cast_shadows".to_string(), v_bool(c.cast_shadows)));
    }
    if t.sound_surfaces != c.sound_surfaces {
        d.push((
            "sound_surfaces".to_string(),
            serde_yaml_ng::to_value(&c.sound_surfaces).unwrap_or(Value::Null),
        ));
    }
    if t.footsteps != c.footsteps {
        d.push((
            "footsteps".to_string(),
            serde_yaml_ng::to_value(&c.footsteps).unwrap_or(Value::Null),
        ));
    }
    if t.interactable != c.interactable {
        d.push((
            "interactable".to_string(),
            serde_yaml_ng::to_value(&c.interactable).unwrap_or(Value::Null),
        ));
    }
    if t.gameplay != c.gameplay {
        d.push((
            "gameplay.overrides".to_string(),
            serde_yaml_ng::to_value(GameplayOverrides::between(&t.gameplay, &c.gameplay))
                .expect("typed gameplay overrides"),
        ));
    }
    let (tm, cm) = (&t.material, &c.material);
    if tm.albedo != cm.albedo {
        d.push(("material.albedo".to_string(), v_f3(cm.albedo)));
    }
    if tm.roughness != cm.roughness {
        d.push(("material.roughness".to_string(), v_f32(cm.roughness)));
    }
    if tm.metalness != cm.metalness {
        d.push(("material.metalness".to_string(), v_f32(cm.metalness)));
    }
    if tm.emissive != cm.emissive {
        d.push(("material.emissive".to_string(), v_f32(cm.emissive)));
    }
    if tm.checker != cm.checker {
        d.push(("material.checker".to_string(), v_bool(cm.checker)));
    }
    if tm.transmission != cm.transmission {
        d.push(("material.transmission".to_string(), v_f32(cm.transmission)));
    }
    if tm.ior != cm.ior {
        d.push(("material.ior".to_string(), v_f32(cm.ior)));
    }
    if tm.cull != cm.cull {
        d.push((
            "material.cull".to_owned(),
            serde_yaml_ng::to_value(cm.cull).expect("serializable face cull enum"),
        ));
    }
    // Inline surface materials are independent of the mesh's base material.
    // Patch just this field; do not capture texture/SG/asset values inherited
    // from the prefab, or hide future updates to its other material fields.
    for surface in &c.surfaces {
        let old = t
            .surfaces
            .iter()
            .find(|s| s.index == surface.index)
            .map_or(tm, |s| &s.material);
        if surface.material.material.is_none()
            && surface.material.shader.is_none()
            && old.cull != surface.material.cull
        {
            d.push((
                format!("material.surface_cull.{}", surface.index),
                serde_yaml_ng::to_value(surface.material.cull)
                    .expect("serializable face cull enum"),
            ));
        }
    }
    if tm.glass_depth != cm.glass_depth {
        d.push(("material.glass_depth".to_string(), v_bool(cm.glass_depth)));
    }
    if tm.texture != cm.texture {
        let v = match &cm.texture {
            None => Value::Null,
            Some(k) => v_string(&asset_ref(k, None).path),
        };
        d.push(("material.texture".to_string(), v));
    }
    // Оверрайды параметров графа (SG9): объединение ключей, отличие — патч
    // material.params.<имя> (Null — оверрайд снят).
    let mut keys: std::collections::BTreeSet<&String> = tm.sg_params.keys().collect();
    keys.extend(cm.sg_params.keys());
    for k in keys {
        let tv = tm.sg_params.get(k);
        let cv = cm.sg_params.get(k);
        if tv != cv {
            let v = match cv {
                None => Value::Null,
                Some(v) => serde_yaml_ng::to_value(v).unwrap_or(Value::Null),
            };
            d.push((format!("material.params.{k}"), v));
        }
    }
    // Расселение травы (Э1): поле целиком (как light.spot); Null — снято.
    if t.grass != c.grass {
        let value = match &c.grass {
            Some(g) => serde_yaml_ng::to_value(g).unwrap_or(Value::Null),
            None => Value::Null,
        };
        d.push(("grass".to_string(), value));
    }
    d
}

/// Diff пустышки с шаблонной (этап 20).
pub(crate) fn diff_group(t: &SceneGroup, c: &SceneGroup) -> Vec<(String, Value)> {
    let mut d = Vec::new();
    if t.tags != c.tags {
        d.push(("tags".into(), Value::Sequence(c.tags.iter().map(|tag| v_string(tag)).collect())));
    }
    if t.name != c.name {
        d.push(("name".to_string(), v_string(&c.name)));
    }
    if t.pos != c.pos {
        d.push(("transform.pos".to_string(), v_f3(c.pos)));
    }
    if t.rot_x != c.rot_x {
        d.push(("transform.rot_x".to_string(), v_f32(c.rot_x)));
    }
    if t.rot_y != c.rot_y {
        d.push(("transform.rot_y".to_string(), v_f32(c.rot_y)));
    }
    if t.rot_z != c.rot_z {
        d.push(("transform.rot_z".to_string(), v_f32(c.rot_z)));
    }
    if t.scale != c.scale {
        d.push(("transform.scale".to_string(), v_f3(c.scale)));
    }
    if t.reflection_plane != c.reflection_plane {
        if let Ok(value) = serde_yaml_ng::to_value(&c.reflection_plane) {
            d.push(("reflection_plane".to_owned(), value));
        }
    }
    if t.spline != c.spline {
        let value = match &c.spline {
            Some(spline) => serde_yaml_ng::to_value(spline).unwrap_or(Value::Null),
            None => Value::Null,
        };
        d.push(("spline".to_string(), value));
    }
    d
}

/// Diff света с шаблонным.
pub(crate) fn diff_light(t: &SceneLight, c: &SceneLight) -> Vec<(String, Value)> {
    let mut d = Vec::new();
    if t.tags != c.tags {
        d.push(("tags".into(), Value::Sequence(c.tags.iter().map(|tag| v_string(tag)).collect())));
    }
    if t.name != c.name {
        d.push(("name".to_string(), v_string(&c.name)));
    }
    if t.pos != c.pos {
        d.push(("transform.pos".to_string(), v_f3(c.pos)));
    }
    if t.color != c.color {
        d.push(("light.color".to_string(), v_f3(c.color)));
    }
    if t.intensity != c.intensity {
        d.push(("light.intensity".to_string(), v_f32(c.intensity)));
    }
    if t.radius != c.radius {
        d.push(("light.radius".to_string(), v_f32(c.radius)));
    }
    if t.cast_shadows != c.cast_shadows {
        d.push(("light.cast_shadows".to_string(), v_bool(c.cast_shadows)));
    }
    if t.spot != c.spot {
        // Прожектор целиком: map или null (снят).
        let value = match c.spot {
            Some(s) => serde_yaml_ng::to_value(s).unwrap_or(Value::Null),
            None => Value::Null,
        };
        d.push(("light.spot".to_string(), value));
    }
    d
}

/// Diff декали с шаблонной.
pub(crate) fn diff_decal(t: &SceneDecal, c: &SceneDecal) -> Vec<(String, Value)> {
    let mut d = Vec::new();
    if t.tags != c.tags {
        d.push(("tags".into(), Value::Sequence(c.tags.iter().map(|tag| v_string(tag)).collect())));
    }
    if t.center != c.center {
        d.push(("transform.pos".to_string(), v_f3(c.center)));
    }
    if t.diameter != c.diameter {
        d.push(("decal.diameter".to_string(), v_f32(c.diameter)));
    }
    if t.color != c.color {
        d.push(("decal.color".to_string(), v_f3(c.color)));
    }
    if t.alpha != c.alpha {
        d.push(("decal.alpha".to_string(), v_f32(c.alpha)));
    }
    if t.roughness != c.roughness {
        d.push(("decal.roughness".to_string(), v_f32(c.roughness)));
    }
    d
}

/// Diff эмиттера с шаблонным.
pub(crate) fn diff_audio(t: &SceneAudioEmitter, c: &SceneAudioEmitter) -> Vec<(String, Value)> {
    let mut d = Vec::new();
    if t.tags != c.tags {
        d.push(("tags".into(), Value::Sequence(c.tags.iter().map(|tag| v_string(tag)).collect())));
    }
    if t.name != c.name {
        d.push(("name".to_string(), v_string(&c.name)));
    }
    if t.pos != c.pos {
        d.push(("transform.pos".to_string(), v_f3(c.pos)));
    }
    if t.buffer != c.buffer {
        d.push((
            "audio.buffer".to_string(),
            v_string(&asset_ref(&c.buffer, None).path),
        ));
    }
    if t.gain != c.gain {
        d.push(("audio.gain".to_string(), v_f32(c.gain)));
    }
    if t.pitch != c.pitch {
        d.push(("audio.pitch".to_string(), v_f32(c.pitch)));
    }
    if t.looping != c.looping {
        d.push(("audio.looping".to_string(), v_bool(c.looping)));
    }
    if t.reference_distance != c.reference_distance {
        d.push((
            "audio.reference_distance".to_string(),
            v_f32(c.reference_distance),
        ));
    }
    if t.max_distance != c.max_distance {
        d.push(("audio.max_distance".to_string(), v_f32(c.max_distance)));
    }
    if t.send_reverb != c.send_reverb {
        d.push(("audio.send_reverb".to_string(), v_f32(c.send_reverb)));
    }
    if t.send_echo != c.send_echo {
        d.push(("audio.send_echo".to_string(), v_f32(c.send_echo)));
    }
    if t.occlusion != c.occlusion {
        d.push(("audio.occlusion".to_string(), v_f32(c.occlusion)));
    }
    d
}

/// Diff частиц с шаблонными. Параметры — атомарно: одно отличие параметров
/// = один set-патч с YAML-мапой params (по-полевой дифф 20+ полей не
/// окупается; сетевой формат читается тем же serde).
pub(crate) fn diff_particles(t: &SceneParticles, c: &SceneParticles) -> Vec<(String, Value)> {
    let mut d = Vec::new();
    if t.tags != c.tags {
        d.push(("tags".into(), Value::Sequence(c.tags.iter().map(|tag| v_string(tag)).collect())));
    }
    if t.name != c.name {
        d.push(("name".to_string(), v_string(&c.name)));
    }
    if t.pos != c.pos {
        d.push(("transform.pos".to_string(), v_f3(c.pos)));
    }
    if t.params != c.params {
        match serde_yaml_ng::to_value(&c.params) {
            Ok(v) => d.push(("particles.params".to_string(), v)),
            Err(e) => log::warn!("дифф частиц: сериализация params: {e}"),
        }
    }
    for (path, old, new) in [
        ("particles.texture", &t.params.texture, &c.params.texture),
        (
            "particles.normal_texture",
            &t.params.normal_texture,
            &c.params.normal_texture,
        ),
        (
            "particles.flow_texture",
            &t.params.flow_texture,
            &c.params.flow_texture,
        ),
        (
            "particles.distortion_texture",
            &t.params.distortion_texture,
            &c.params.distortion_texture,
        ),
        ("particles.material", &t.params.material, &c.params.material),
    ] {
        if old != new {
            let v = match new {
                None => Value::Null,
                Some(k) if k.is_empty() => Value::Null,
                Some(k) => v_string(&asset_ref(k, None).path),
            };
            d.push((path.to_string(), v));
        }
    }
    d
}

/// UpSert set-патчей одной ноды: старые set этой ноды снимаются, свежий
/// diff дописывается; add/remove прочих нод и порядок прочих set не трогаются.
/// Пустой diff = нода совпала с шаблоном — патчи сняты (авто-revert).
pub(crate) fn upsert_set_patches(
    patches: &mut Vec<GesPatch>,
    template_id: u64,
    diffs: Vec<(String, Value)>,
) {
    patches.retain(|p| match p {
        GesPatch::Set { node, .. } => *node != template_id,
        _ => true,
    });
    for (prop, value) in diffs {
        patches.push(GesPatch::Set {
            node: template_id,
            prop,
            value,
        });
    }
}

/// Revert an existing node's values without removing a child added under it.
pub(crate) fn drop_set_patches_for(patches: &mut Vec<GesPatch>, template_id: u64) {
    patches.retain(|p| !matches!(p, GesPatch::Set { node, .. } if *node == template_id));
}

// ─── Конверсии в мир и обратно ───────────────────────────────────────────
