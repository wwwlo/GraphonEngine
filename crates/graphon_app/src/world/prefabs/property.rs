//! Typed property projection: a path is writable only when the actual codec
//! represents it in the target node and removing it is independent of every
//! other override. Structural, opaque and older patches are never rewritten.
use super::*;
use serde_yaml_ng::Value;

pub(crate) struct PrefabProperty {
    pub(crate) selected: GesPatch,
    pub(crate) remaining: Vec<GesPatch>,
    pub(crate) source: SceneData,
    pub(crate) inherited: Value,
    pub(crate) current: Value,
}

fn yaml(v: impl serde::Serialize) -> Option<Value> { serde_yaml_ng::to_value(v).ok() }

pub(super) fn value(scene: &SceneData, node: u64, path: &str) -> Option<Value> {
    if let Some(n) = scene.objects.iter().find(|x| x.id == node) {
        return match path {
            "tags" => yaml(&n.tags),
            "name" => yaml(&n.name),
            "transform.pos" => yaml(&n.pos),
            "transform.scale" => yaml(&n.scale),
            "transform.rot_x" => yaml(&n.rot_x),
            "transform.rot_y" => yaml(&n.rot_y),
            "transform.rot_z" => yaml(&n.rot_z),
            "mesh.source" => yaml(&n.mesh),
            "mesh.lod_override" => yaml(&n.lod_override),
            "transparent" => yaml(&n.transparent),
            "enabled" => yaml(&n.enabled),
            "layer" => yaml(&n.layer),
            "cast_shadows" => yaml(&n.cast_shadows),
            "physics" => yaml(&n.physics),
            "sound_surfaces" => yaml(&n.sound_surfaces),
            "footsteps" => yaml(&n.footsteps),
            "interactable" => yaml(&n.interactable),
            "gameplay.overrides" => yaml(&n.gameplay),
            "gameplay" => yaml(&n.gameplay),
            p if p.starts_with("component/") => crate::scene::ComponentProperties::component_property(n, p),
            "material.albedo" => yaml(&n.material.albedo),
            "material.roughness" => yaml(&n.material.roughness),
            "material.metalness" => yaml(&n.material.metalness),
            "material.emissive" => yaml(&n.material.emissive),
            "material.checker" => yaml(&n.material.checker),
            "material.transmission" => yaml(&n.material.transmission),
            "material.sss_gain" => yaml(&n.material.sss_gain),
            "material.ior" => yaml(&n.material.ior),
            "material.cull" => yaml(&n.material.cull),
            "material.glass_depth" => yaml(&n.material.glass_depth),
            "material.texture" => yaml(&n.material.texture),
            "script_params" => yaml(&n.script_params),
            "behavior_graph" => yaml(&n.behavior_graph),
            "grass" => yaml(&n.grass),
            "scatter" => yaml(n.scatter.as_ref().map(|s| crate::scene::ges_scatter_host(s, None))),
            p if p.starts_with("material.params.") => yaml(n.material.sg_params.get(&p["material.params.".len()..])),
            p if p.starts_with("material.surface_cull.") => {
                let idx = p["material.surface_cull.".len()..].parse::<u32>().ok()?;
                yaml(n.surfaces.iter().find(|s| s.index == idx).map_or(n.material.cull, |s| s.material.cull))
            }
            _ => None,
        };
    }
    if let Some(n) = scene.groups.iter().find(|x| x.id == node) {
        return match path {
            "tags" => yaml(&n.tags),
            "name" => yaml(&n.name),
            "transform.pos" => yaml(&n.pos),
            "transform.rot_x" => yaml(&n.rot_x),
            "transform.rot_y" => yaml(&n.rot_y),
            "transform.rot_z" => yaml(&n.rot_z),
            "transform.scale" => yaml(&n.scale),
            "reflection_plane" => yaml(&n.reflection_plane),
            "spline" => yaml(&n.spline),

            _ => None,
        };
    }
    if let Some(n) = scene.lights.iter().find(|x| x.id == node) {
        return match path {
            "tags" => yaml(&n.tags),
            "name" => yaml(&n.name),
            "transform.pos" => yaml(&n.pos),
            "light.color" => yaml(&n.color),
            "light.intensity" => yaml(&n.intensity),
            "light.cast_shadows" => yaml(&n.cast_shadows),
            "light.radius" => yaml(&n.radius),
            "light.spot" => yaml(&n.spot),

            _ => None,
        };
    }
    if let Some(n) = scene.decals.iter().find(|x| x.id == node) {
        return match path {
            "tags" => yaml(&n.tags),
            "transform.pos" => yaml(&n.center),
            "decal.diameter" => yaml(&n.diameter),
            "decal.color" => yaml(&n.color),
            "decal.alpha" => yaml(&n.alpha),
            "decal.roughness" => yaml(&n.roughness),

            _ => None,
        };
    }
    if let Some(n) = scene.audio.iter().find(|x| x.id == node) {
        return match path {
            "tags" => yaml(&n.tags),
            "name" => yaml(&n.name),
            "transform.pos" => yaml(&n.pos),
            "audio.buffer" => yaml(&n.buffer),
            "audio.gain" => yaml(&n.gain),
            "audio.pitch" => yaml(&n.pitch),
            "audio.looping" => yaml(&n.looping),
            "audio.reference_distance" => yaml(&n.reference_distance),
            "audio.max_distance" => yaml(&n.max_distance),
            "audio.send_reverb" => yaml(&n.send_reverb),
            "audio.send_echo" => yaml(&n.send_echo),
            "audio.occlusion" => yaml(&n.occlusion),
            "audio.bus" => yaml(&n.bus),
            "audio.source.enabled" => yaml(n.source.enabled),
            "audio.source.play_on_awake" => yaml(n.source.play_on_awake),
            "audio.source.spatial" => yaml(n.source.spatial),
            "audio.source.editor_autoplay" => yaml(n.source.editor_autoplay),
            "audio.source.spatialize_stereo" => yaml(n.source.spatialize_stereo),

            _ => None,
        };
    }
    if let Some(n) = scene.particles.iter().find(|x| x.id == node) {
        return match path {
            "tags" => yaml(&n.tags),
            "name" => yaml(&n.name),
            "transform.pos" => yaml(&n.pos),
            "particles.params" => yaml(&n.params),
            "particles.texture" => yaml(&n.params.texture),
            "particles.normal_texture" => yaml(&n.params.normal_texture),
            "particles.flow_texture" => yaml(&n.params.flow_texture),
            "particles.distortion_texture" => yaml(&n.params.distortion_texture),
            "particles.material" => yaml(&n.params.material),

            _ => None,
        };
    }
    None
}

/// Scene loading is intentionally permissive for forward compatibility. An
/// authoring transaction may only consume a payload whose supplied fields
/// survived typed decoding. Permit omitted defaults, but never unknown keys
/// or silently dropped entries; compare float fields at engine precision.
fn wire_matches(input: &Value, decoded: &Value) -> bool {
    match (input, decoded) {
        (Value::Mapping(a), Value::Mapping(b)) => a.iter().all(|(k,v)| b.get(k).is_some_and(|x| wire_matches(v,x))),
        (Value::Sequence(a), Value::Sequence(b)) => a.len()==b.len() && a.iter().zip(b).all(|(v,x)| wire_matches(v,x)),
        (Value::Number(a), Value::Number(b)) if a.is_f64() || b.is_f64() => {
            let (Some(a),Some(b))=(a.as_f64(),b.as_f64()) else {return false};
            (a as f32).is_finite() && (b as f32).is_finite() && (a as f32)==(b as f32)
        }
        (Value::Tagged(a),Value::Tagged(b))=>a.tag==b.tag && wire_matches(&a.value,&b.value),
        _=>input==decoded,
    }
}

fn wire_value(base:&SceneData, after:&SceneData, node:u64, path:&str, current:&Value)->Option<Value> {
    match path {
        "gameplay.overrides" => {
            let a=base.objects.iter().find(|x|x.id==node)?;
            let b=after.objects.iter().find(|x|x.id==node)?;
            Some(crate::scene::legacy_gameplay_delta(&a.gameplay, &b.gameplay))
        },
        "behavior_graph" => {
            let a=after.objects.iter().find(|x|x.id==node)?;
            match a.behavior_graph.as_slice() {[]=>Some(Value::Null), [path]=>yaml(path), _=>None}
        },
        "mesh.source"|"material.texture"|"audio.buffer"|"particles.texture"|"particles.normal_texture"|"particles.flow_texture"|"particles.distortion_texture"|"particles.material" => {
            if current.is_null(){return Some(Value::Null)}
            let key=current.as_str()?;
            if path=="mesh.source" {yaml(crate::scene::mesh_ref(key,None).path)} else {yaml(crate::scene::asset_ref(key,None).path)}
        },
        _=>Some(current.clone()),
    }
}

impl World {
    pub(crate) fn prefab_property(&self, idx: usize, node:u64, path:&str) -> Result<PrefabProperty,String> {
        let inst = self.prefab_instances.get(idx).ok_or("Экземпляр отсутствует")?;
        let sid = crate::scene::derived_id(inst.instance_id, node);
        if self.link_of(sid).is_none_or(|link| link.instance_id != inst.instance_id || link.template_id != node) {
            return Err("Нода удалена или ссылка больше не принадлежит экземпляру".into());
        }
        let matches_key = |p:&GesPatch| matches!(p, GesPatch::Set {node:n, prop,..} if *n == node && prop == path);
        let mut selected = inst.patches.iter().filter(|p| matches_key(p));
        let patch = selected.next().ok_or("Для свойства нет локального изменения")?;
        if selected.next().is_some() { return Err("Конфликт: несколько записей для одного свойства".into()); }
        let remaining:Vec<_> = inst.patches.iter().filter(|p| !matches_key(p)).cloned().collect();
        let base=&inst.template;
        let inherited=value(base,node,path).ok_or("Неизвестный путь или узел добавлен структурным патчем")?;
        if let GesPatch::Set { value: payload, .. } = patch {
            if path=="mesh.lod_override" && !payload.is_null() && payload.as_u64().is_none_or(|n| n>u8::MAX as u64) {
                return Err("Некорректный индекс LOD".into())
            }
            if (matches!(path,"mesh.source"|"material.texture"|"audio.buffer"|"particles.texture"|"particles.material"|"particles.normal_texture"|"particles.flow_texture"|"particles.distortion_texture")) && !payload.is_null() && payload.as_str().is_none() {
                return Err("Некорректная ссылка ресурса".into())
            }
        }
        let mut source=base.clone();
        source.apply_spawn_patches(std::slice::from_ref(patch), &self.assets)?;
        let current=value(&source,node,path).ok_or("Путь не поддерживается")?;
        if inherited==current { return Err("Значение совпадает с шаблоном или имеет неверный тип".into()); }
        if let GesPatch::Set {value:payload,..}=patch {
            let canonical=wire_value(base,&source,node,path,&current)
                .ok_or("Свойство не имеет однозначного сериализованного значения")?;
            // Null is the historical spelling for an empty script parameter map.
            let empty_params=path=="script_params" && payload.is_null() && canonical.as_mapping().is_some_and(|m|m.is_empty());
            if !empty_params && !wire_matches(payload,&canonical) {
                return Err("Не все данные патча соответствуют типу свойства; исходник сохранён".into());
            }
        }
        let mut without=base.clone();
        without.apply_spawn_patches(&remaining,&self.assets)?;
        let mut existing=base.clone();
        existing.apply_spawn_patches(&inst.patches,&self.assets)?;
        let mut reordered=source.clone();
        reordered.apply_spawn_patches(&remaining,&self.assets)?;
        if reordered!=existing || value(&without,node,path).as_ref()!=Some(&inherited) || value(&existing,node,path).as_ref()!=Some(&current) {
            return Err("Свойство перекрывается другими изменениями или удалено".into());
        }
        Ok(PrefabProperty { selected:patch.clone(), remaining, source, inherited, current })
    }
}


impl SceneData {
    pub(crate) fn prefab_field(&self,node:u64,path:&str)->Option<Value> {value(self,node,path)}
}
