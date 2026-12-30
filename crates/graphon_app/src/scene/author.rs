//! Авторский слой: content_scene (префаб-контент), author_* (мир →
//! Scene*), конверсии физики, impl SceneData зеркал, impl SceneMaterial.
//!
//! (этап R5: механический вынос из scene.rs без изменения логики)

use super::*;
use crate::world::SurfaceMat;

impl SceneData {
    pub(crate) fn authored_scatter_fields(world: &World) -> Vec<SceneScatterField> {
        world
            .scene_scatter
            .iter()
            .enumerate()
            .filter(|(_, f)| f.owner.grass.is_some() || f.owner.scatter.is_some())
            .filter_map(|(i, f)| {
                Some(SceneScatterField {
                    owner: author_object(world, crate::world::scatter_field_key(i))?,
                    basis: f.owner.instance.transform.to_cols_array(),
                    seed_id: f.seed_id,
                })
            })
            .collect()
    }
    /// Именованные инстансы мира: (id, имя, parent-id, инстанс). TRS-сборка
    /// тем же `trs()`, что и раньше, поэтому матрицы совпадают с прежним
    /// захардкоженным кодом бит-в-бит. Ссылки на меш резолвятся в
    /// библиотеке (файловые уже зарегистрированы сборщиком мира).
    /// Трансформ — ЛОКАЛЬНЫЙ (у корней = мировой); композицию иерархии
    /// делает `World::recompute_hierarchy`.
    pub fn to_instances(
        &self,
        library: &MeshLibrary,
        textures: &TextureLibrary,
        textures_data: &TextureLibrary,
    ) -> Vec<(
        u64,
        String,
        Option<u64>,
        MeshInstance,
        Option<graphon_physics::BodyParams>,
        bool,
        Vec<String>,
        u8,
        Option<GesGrassField>,
        Option<crate::world::ScatterHost>,
    )> {
        self.objects
            .iter()
            .map(|o| {
                let transform = trs(
                    vec3(o.pos[0], o.pos[1], o.pos[2]),
                    vec3(o.rot_x, o.rot_y, o.rot_z),
                    vec3(o.scale[0], o.scale[1], o.scale[2]),
                );
                (
                    o.id,
                    o.name.clone(),
                    o.parent,
                    MeshInstance {
                        // LOD (49b/49g): явный оверрайд сцены сильнее пина
                        // из суффикса ссылки `#base_LODk`.
                        reflection_probes: match o.refl_probes.as_str() {
                            "off" => crate::world::ReflectionProbeUsage::Off,
                            "simple" => crate::world::ReflectionProbeUsage::Simple,
                            _ => crate::world::ReflectionProbeUsage::Blend,
                        },
                        reflection_probe_anchor: o.refl_probe_anchor.unwrap_or(0),
                        lod_override: o
                            .lod_override
                            .or_else(|| crate::world::lod_pin_of_ref(&o.mesh)),
                        sg_params: o.material.sg_params.clone(),
                        material_params: o.material.params.clone(),
                        // Материал-ассет (43): в файле путь, uid ставит
                        // сборщик мира (load.rs) — как у шейдера.
                        material_asset: 0,
                        mesh: resolve_mesh(library, &o.mesh),
                        transform,
                        prev_transform: transform,
                        material: o.material.to_material(textures, textures_data),
                        transparent: o.transparent,
                        cast_shadows: o.cast_shadows,
                        // Поверхности (41b): PBR-снимки сейчас, uid шейдеров
                        // досматривает сборщик мира (load.rs) — как у объекта.
                        surface_mats: o
                            .surfaces
                            .iter()
                            .map(|s| {
                                (
                                    s.index,
                                    SurfaceMat {
                                        material: s.material.to_material(textures, textures_data),
                                        sg_params: s.material.sg_params.clone(),
                                        material_asset: 0,
                                        material_params: s.material.params.clone(),
                                        transparent: false,
                                    },
                                )
                            })
                            .collect(),
                        // Кастомные параметры поверхностей (42c): индекс →
                        // имя → значение (только переопределённые).
                        surface_params: o
                            .surfaces
                            .iter()
                            .filter(|s| !s.params.is_empty())
                            .map(|s| (s.index, s.params.clone()))
                            .collect(),
                        morph_weights: Vec::new(),
                    },
                    o.physics.map(physics_to_body),
                    o.enabled,
                    o.tags.clone(),
                    o.layer,
                    o.grass.clone(),
                    // Хост расселения (Э7): хэндлы резолвятся здесь (библиотека
                    // уже зарегистрировала файловые меши типов), uid .gmat
                    // дорисует сборщик мира — как у объектов.
                    o.scatter.as_ref().map(|h| crate::world::ScatterHost {
                        types: h
                            .types
                            .iter()
                            .map(|t| crate::world::ScatterType {
                                variants: t
                                    .variants
                                    .iter()
                                    .map(|v| crate::world::ScatterVariant {
                                        mesh: match &v.mesh {
                                            Some(key) => resolve_mesh(library, key),
                                            None => graphon_render::mesh::MeshId::BLADE,
                                        },
                                        material: v
                                            .material
                                            .as_ref()
                                            .map(|m| m.to_material(textures, textures_data)),
                                        material_asset: 0,
                                    })
                                    .collect(),
                                variant_weights: t.variant_weights.clone(),
                                density: t.density,
                                spacing: t.spacing,
                                slope_max_deg: t.slope_max_deg,
                                slope_min_deg: t.slope_min_deg,
                                scale_min: t.scale_min,
                                scale_max: t.scale_max,
                                rot_init: t.rot_init,
                                rot_range: t.rot_range,
                                align_to_normal: t.align_to_normal,
                                brush_center_scale: t.brush_center_scale,
                                brush_edge_scale: t.brush_edge_scale,
                                brush_scale_exp: t.brush_scale_exp,
                                rand_scale_offset: t.rand_scale_offset,
                                noise_texture: t.noise_texture.clone(),
                                noise_min: t.noise_min,
                                noise_max: t.noise_max,
                                noise_tile: t.noise_tile,
                                z_offset_min: t.z_offset_min,
                                z_offset_max: t.z_offset_max,
                            })
                            .collect(),
                        layers: h.layers.clone(),
                    }),
                )
            })
            .collect()
    }

    /// Уникальные ссылки на текстуры материалов И частиц (None не
    /// считается) — по ним сборщик мира грузит PNG в библиотеку, а
    /// refs_index видит «Используется в» (этап 17f). Цветные слоты:
    /// альбедо + emissive-карта (44b).
    pub fn texture_refs(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for o in self
            .objects
            .iter()
            .chain(self.scatter_fields.iter().map(|f| &f.owner))
        {
            if let Some(t) = &o.material.texture {
                if !out.contains(&t.as_str()) {
                    out.push(t);
                }
            }
            if let Some(t) = &o.material.texture_emissive {
                if !out.contains(&t.as_str()) {
                    out.push(t);
                }
            }
            for s in &o.surfaces {
                if let Some(t) = &s.material.texture {
                    if !out.contains(&t.as_str()) {
                        out.push(t);
                    }
                }
                if let Some(t) = &s.material.texture_emissive {
                    if !out.contains(&t.as_str()) {
                        out.push(t);
                    }
                }
            }
            // Расселение (Э7): цветные слоты материалов вариантов типов —
            // иначе перезагрузка сохранённой сцены не догрузит их
            // (to_material резолвит id_of по уже загруженным).
            for st in o
                .scatter
                .iter()
                .flat_map(|h| h.types.iter())
                .flat_map(|t| t.variants.iter())
                .filter_map(|v| v.material.as_ref())
            {
                if let Some(t) = &st.texture {
                    if !out.contains(&t.as_str()) {
                        out.push(t);
                    }
                }
                if let Some(t) = &st.texture_emissive {
                    if !out.contains(&t.as_str()) {
                        out.push(t);
                    }
                }
            }
        }
        for p in &self.particles {
            if let Some(t) = &p.params.texture {
                if !out.contains(&t.as_str()) {
                    out.push(t);
                }
            }
        }
        for v in &self.fog_volumes {
            if let Some(t) = &v.texture {
                if !out.contains(&t.as_str()) {
                    out.push(t);
                }
            }
        }
        out
    }

    /// Уникальные ссылки на карты данных (44b + высота тесселяции): normal/
    /// MR/height — грузятся в ЛИНЕЙНУЮ data-библиотеку (sRGB-декод цвета там
    /// вреден).
    pub fn data_texture_refs(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for o in self
            .objects
            .iter()
            .chain(self.scatter_fields.iter().map(|f| &f.owner))
        {
            for slot in [
                &o.material.texture_normal,
                &o.material.texture_mr,
                &o.material.texture_height,
            ] {
                if let Some(t) = slot {
                    if !out.contains(&t.as_str()) {
                        out.push(t);
                    }
                }
            }
            for s in &o.surfaces {
                for slot in [
                    &s.material.texture_normal,
                    &s.material.texture_mr,
                    &s.material.texture_height,
                ] {
                    if let Some(t) = slot {
                        if !out.contains(&t.as_str()) {
                            out.push(t);
                        }
                    }
                }
            }
            // Расселение (Э7): data-слоты материалов вариантов типов слоёв.
            for st in o
                .scatter
                .iter()
                .flat_map(|h| h.types.iter())
                .flat_map(|t| t.variants.iter())
                .filter_map(|v| v.material.as_ref())
            {
                for slot in [&st.texture_normal, &st.texture_mr, &st.texture_height] {
                    if let Some(t) = slot {
                        if !out.contains(&t.as_str()) {
                            out.push(t);
                        }
                    }
                }
            }
        }
        for p in &self.particles {
            for slot in [
                &p.params.normal_texture,
                &p.params.flow_texture,
                &p.params.distortion_texture,
            ] {
                if let Some(t) = slot {
                    if !out.contains(&t.as_str()) {
                        out.push(t);
                    }
                }
            }
        }
        out
    }

    /// Уникальные ссылки на шейдер-графы материалов (SG7e) — refs_index
    /// видит «Используется в» для .gsg. Поверхности (41b) — тоже.
    pub fn shader_refs(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for o in self
            .objects
            .iter()
            .chain(self.scatter_fields.iter().map(|f| &f.owner))
        {
            if let Some(s) = &o.material.shader {
                if !out.contains(&s.as_str()) {
                    out.push(s);
                }
            }
            for s in &o.surfaces {
                if let Some(sh) = &s.material.shader {
                    if !out.contains(&sh.as_str()) {
                        out.push(sh);
                    }
                }
            }
            for material in o
                .scatter
                .iter()
                .flat_map(|h| &h.types)
                .flat_map(|t| &t.variants)
                .filter_map(|v| v.material.as_ref())
                .filter_map(|m| m.shader.as_deref())
            {
                if !out.contains(&material) {
                    out.push(material);
                }
            }
        }
        for v in &self.fog_volumes {
            if let Some(sh) = &v.shader {
                if !out.contains(&sh.as_str()) {
                    out.push(sh);
                }
            }
        }
        out
    }

    /// Уникальные файловые ссылки на меши ("file:...") в порядке появления —
    /// по ним сборщик мира грузит glTF в библиотеку.
    pub fn file_mesh_refs(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for o in self
            .objects
            .iter()
            .chain(self.scatter_fields.iter().map(|f| &f.owner))
        {
            if o.mesh.starts_with("file:") && !out.contains(&o.mesh.as_str()) {
                out.push(&o.mesh);
            }
            // Слои расселения (Э7): меши вариантов типов — тоже файловые
            // ссылки, регистрируются до to_instances (он резолвит по ключу).
            for key in o
                .scatter
                .iter()
                .flat_map(|h| h.types.iter())
                .flat_map(|t| t.variants.iter())
                .filter_map(|v| v.mesh.as_ref())
            {
                if key.starts_with("file:") && !out.contains(&key.as_str()) {
                    out.push(key);
                }
            }
        }
        out
    }

    /// Уникальные ссылки на материалы-ассеты (43) — refs_index видит
    /// «Используется в» для .gmat. Поверхности — тоже.
    pub fn material_refs(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for o in self
            .objects
            .iter()
            .chain(self.scatter_fields.iter().map(|f| &f.owner))
        {
            if let Some(m) = &o.material.material {
                if !out.contains(&m.as_str()) {
                    out.push(m);
                }
            }
            for s in &o.surfaces {
                if let Some(m) = &s.material.material {
                    if !out.contains(&m.as_str()) {
                        out.push(m);
                    }
                }
            }
            for material in o
                .scatter
                .iter()
                .flat_map(|h| &h.types)
                .flat_map(|t| &t.variants)
                .filter_map(|v| v.material.as_ref())
                .filter_map(|m| m.material.as_deref())
            {
                if !out.contains(&material) {
                    out.push(material);
                }
            }
        }
        for p in &self.particles {
            if let Some(m) = &p.params.material {
                if !m.is_empty() && !out.contains(&m.as_str()) {
                    out.push(m);
                }
            }
        }
        out
    }

    /// Уникальные WAV-ссылки эмиттеров (не «procedural:*») — по ним сборщик
    /// мира грузит звук в библиотеку.
    pub fn audio_buffer_refs(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for e in &self.audio {
            if e.buffer.starts_with("procedural:") || out.contains(&e.buffer.as_str()) {
                continue;
            }
            out.push(&e.buffer);
        }
        out
    }

    /// Уникальные назначенные .geb (поведения объектов/групп/света/камер,
    /// 23b/35b) — Б2: сборщик билда тянет их в замыкание, refs_index видит
    /// «Используется в».
    pub fn behavior_graph_refs(&self) -> Vec<&str> {
        fn push_list<'a>(out: &mut Vec<&'a str>, v: &'a [String]) {
            for p in v {
                if !p.is_empty() && !out.contains(&p.as_str()) {
                    out.push(p);
                }
            }
        }
        let mut out: Vec<&str> = Vec::new();
        for o in &self.objects {
            push_list(&mut out, &o.behavior_graph);
        }
        for g in &self.groups {
            push_list(&mut out, &g.behavior_graph);
        }
        for l in &self.lights {
            push_list(&mut out, &l.behavior_graph);
        }
        for c in &self.cameras {
            push_list(&mut out, &c.behavior_graph);
        }
        out
    }

    /// Уникальные .gdm декалей (50b) — Б2: материалы декалей обязаны
    /// попасть в билг вместе со сценой.
    pub fn decal_material_refs(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for d in &self.decals {
            if let Some(m) = &d.material {
                if !m.path.is_empty() && !out.contains(&m.path.as_str()) {
                    out.push(&m.path);
                }
            }
        }
        out
    }

    /// Уникальные .gecv кривых/градиентов частиц (пикеры полей) — «Используется
    /// в» + Б2: ассеты обязаны попасть в билд вместе со сценой.
    pub fn curve_refs(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for p in &self.particles {
            let mut paths: Vec<&str> = Vec::new();
            p.params.curve_asset_paths(&mut paths);
            for path in paths {
                if !path.is_empty() && !out.contains(&path) {
                    out.push(path);
                }
            }
        }
        out
    }

    /// Уникальные .genla NLA-композиций меш-нод — «Используется в» +
    /// Б2: ассеты обязаны попасть в билд вместе со сценой.
    pub fn nla_refs(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for o in &self.objects {
            if let Some(r) = &o.animation_nla {
                if !r.path.is_empty() && !out.contains(&r.path.as_str()) {
                    out.push(&r.path);
                }
            }
        }
        out
    }

    /// Уникальные .geam анимационных машин меш-нод — «Используется в» +
    /// Б2: ассеты обязаны попасть в билд вместе со сценой.
    pub fn machine_refs(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for o in &self.objects {
            if let Some(r) = &o.animation_machine {
                if !r.path.is_empty() && !out.contains(&r.path.as_str()) {
                    out.push(&r.path);
                }
            }
        }
        out
    }

    /// Эмиттеры мира из авторских записей (позиция хозяина не запекается).
    /// 39: attach → полный родитель (local = трансляция; композит
    /// докомпонирует recompute_hierarchy после сборки мира).
    pub fn to_audio_emitters(&self) -> Vec<AudioEmitter> {
        self.audio
            .iter()
            .map(|e| {
                let local = Mat4::from_translation(vec3(e.pos[0], e.pos[1], e.pos[2]));
                AudioEmitter {
                    id: e.id,
                    name: e.name.clone(),
                    tags: e.tags.clone(),
                    buffer: e.buffer.clone(),
                    bus: e.bus.clone(),
                    parent: e.parent,
                    local,
                    transform: local,
                    gain: e.gain,
                    pitch: e.pitch,
                    looping: e.looping,
                    reference_distance: e.reference_distance,
                    max_distance: e.max_distance,
                    send_reverb: e.send_reverb,
                    send_echo: e.send_echo,
                    occlusion: e.occlusion,
                }
            })
            .collect()
    }

    /// Партикл-системы мира из авторских записей (позиция хозяина не
    /// запекается; params — как есть, кламп на вызывавшем). 39: attach →
    /// полный родитель, как у эмиттеров.
    pub fn to_particles(&self) -> Vec<ParticlesNode> {
        self.particles
            .iter()
            .map(|p| {
                let local = Mat4::from_translation(vec3(p.pos[0], p.pos[1], p.pos[2]));
                ParticlesNode {
                    id: p.id,
                    name: p.name.clone(),
                    tags: p.tags.clone(),
                    parent: p.parent,
                    local,
                    transform: local,
                    params: p.params.clone(),
                }
            })
            .collect()
    }

    /// Настройки звука из сцены (неизвестный ключ пресета — Off с warn).
    pub fn audio_settings(&self) -> graphon_audio::AudioSettings {
        let preset = graphon_audio::ReverbPreset::parse(&self.audio_settings.reverb_preset)
            .unwrap_or_else(|| {
                log::warn!(
                    "сцена: реверб-пресет «{}» не известен — выкл (ключи: off/room/hall/cave/stadium)",
                    self.audio_settings.reverb_preset
                );
                graphon_audio::ReverbPreset::Off
            });
        graphon_audio::AudioSettings {
            master_gain: self.audio_settings.master_gain,
            doppler_factor: self.audio_settings.doppler_factor,
            reverb_preset: preset,
            reverb_wet: self.audio_settings.reverb_wet,
            echo_wet: self.audio_settings.echo_wet,
            echo: graphon_audio::EchoParams {
                delay: self.audio_settings.echo.delay,
                lr_delay: 0.01,
                damping: self.audio_settings.echo.damping,
                feedback: self.audio_settings.echo.feedback,
                spread: 1.0,
            },
        }
    }

    /// Огни мира: цвет × intensity (как в прежнем коде, бит-в-бит). Имя и
    /// id — авторские: сцена переживает save/load без «Огонь N».
    /// 39: parent — объект/пустышка, local = трансляция (авторский pos).
    pub fn to_point_lights(&self) -> Vec<PointLight> {
        self.lights
            .iter()
            .map(|l| {
                let local = Mat4::from_translation(vec3(l.pos[0], l.pos[1], l.pos[2]));
                PointLight {
                    id: l.id,
                    name: l.name.clone(),
                    tags: l.tags.clone(),
                    parent: l.parent,
                    local,
                    transform: local,
                    color: vec3(l.color[0], l.color[1], l.color[2]),
                    intensity: l.intensity,
                    radius: l.radius,
                    pulse: 1.0,
                    spot: l.spot.map(|s| crate::world::SpotParams {
                        yaw: s.yaw,
                        pitch: s.pitch,
                        angle_deg: s.angle,
                        softness: s.soft,
                    }),
                    cast_shadows: l.cast_shadows,
                    // uid резолвится в load.rs (общий список bg_loaded со
                    // скриптами объектов/камер).
                    behavior_graph: Vec::new(),
                    script_params: l.script_params.clone(),
                }
            })
            .collect()
    }

    /// Камеры мира из авторских записей (этап 21 → 35a): TRS-сборка
    /// локального трансформа тем же `trs()`; мировой докомпонирует
    /// recompute_hierarchy (у корней local = мировой — как было).
    pub fn to_cameras(&self) -> Vec<crate::world::CameraNode> {
        self.cameras
            .iter()
            .map(|c| crate::world::CameraNode {
                id: c.id,
                name: c.name.clone(),
                tags: c.tags.clone(),
                parent: c.parent.filter(|p| *p != c.id),
                local: trs(
                    vec3(c.pos[0], c.pos[1], c.pos[2]),
                    vec3(c.rot_x, c.rot_y, c.rot_z),
                    Vec3::ONE,
                ),
                transform: trs(
                    vec3(c.pos[0], c.pos[1], c.pos[2]),
                    vec3(c.rot_x, c.rot_y, c.rot_z),
                    Vec3::ONE,
                ),
                fov: c.fov,
                near: c.near,
                far: c.far,
                fly: c.fly,
                speed: c.speed,
                sensitivity: c.sensitivity,
                projection: c.projection,
                post_stack: c.post_stack.clone(),
                ortho_size: c.ortho_size,
                active: c.active,
                // uid резолвится в load.rs (общий список bg_loaded со
                // скриптами объектов).
                behavior_graph: Vec::new(),
                script_params: c.script_params.clone(),
                canvas: c.canvas.clone(),
            })
            .collect()
    }

    /// Пост-вольюмы мира (локальный пост): TRS-сборка с масштабом —
    /// полные размеры бокса; мировой докомпонирует recompute_hierarchy.
    pub fn to_post_volumes(&self) -> Vec<crate::world::PostVolumeNode> {
        self.post_volumes
            .iter()
            .map(|v| crate::world::PostVolumeNode {
                shape: v.shape,
                profile: v.profile.clone(),
                id: v.id,
                name: v.name.clone(),
                tags: v.tags.clone(),
                parent: v.parent.filter(|p| *p != v.id),
                local: trs(
                    vec3(v.pos[0], v.pos[1], v.pos[2]),
                    vec3(v.rot_x, v.rot_y, v.rot_z),
                    vec3(v.scale[0], v.scale[1], v.scale[2]),
                ),
                transform: trs(
                    vec3(v.pos[0], v.pos[1], v.pos[2]),
                    vec3(v.rot_x, v.rot_y, v.rot_z),
                    vec3(v.scale[0], v.scale[1], v.scale[2]),
                ),
                unbound: v.unbound,
                priority: v.priority,
                blend_radius: v.blend_radius,
                blend_weight: v.blend_weight,
                overrides: v.settings.clone(),
            })
            .collect()
    }

    /// Туманные объёмы сцены: ноды-листья; центр = pos, радиус — поле
    /// (масштаб единичный, сфера им не управляется).
    pub fn to_fog_volumes(&self) -> Vec<crate::world::FogVolumeNode> {
        self.fog_volumes
            .iter()
            .map(|v| crate::world::FogVolumeNode {
                medium: v.medium.clone(),
                field: None,
                id: v.id,
                name: v.name.clone(),
                tags: v.tags.clone(),
                parent: v.parent.filter(|p| *p != v.id),
                local: trs(
                    vec3(v.pos[0], v.pos[1], v.pos[2]),
                    vec3(v.rot_x, v.rot_y, v.rot_z),
                    Vec3::from_array(v.scale),
                ),
                transform: trs(
                    vec3(v.pos[0], v.pos[1], v.pos[2]),
                    vec3(v.rot_x, v.rot_y, v.rot_z),
                    Vec3::from_array(v.scale),
                ),
                radius: v.radius,
                shape: match v.shape.as_str() {
                    "box" => graphon_render::snapshot::VolumeShape::Box,
                    _ => graphon_render::snapshot::VolumeShape::Sphere,
                },
                half_extents: Vec3::from_array(v.box_half_extents),
                tint: v.tint,
                density: v.density,
                shader: 0,
                shader_rel: v.shader.clone(),
                texture: v.texture.clone(),
                atlas: v.atlas,
                steps: v.steps,
                shadow_steps: v.shadow_steps,
                shadow_distance: v.shadow_distance,
            })
            .collect()
    }

    /// Reflection-пробы сцены: ноды-листья; центр сферы = pos, радиус —
    /// поле (масштаб единичный, сфера им не управляется).
    pub fn to_reflection_probes(&self) -> Vec<crate::world::ReflectionProbeNode> {
        self.reflection_probes
            .iter()
            .map(|v| crate::world::ReflectionProbeNode {
                id: v.id,
                name: v.name.clone(),
                tags: v.tags.clone(),
                parent: v.parent.filter(|p| *p != v.id),
                local: trs(
                    vec3(v.pos[0], v.pos[1], v.pos[2]),
                    vec3(v.rot_x, v.rot_y, v.rot_z),
                    Vec3::ONE,
                ),
                transform: trs(
                    vec3(v.pos[0], v.pos[1], v.pos[2]),
                    vec3(v.rot_x, v.rot_y, v.rot_z),
                    Vec3::ONE,
                ),
                radius: v.radius,
                blend_distance: v.blend_distance,
                intensity: v.intensity,
                shape: match v.shape.as_str() {
                    "box" => graphon_render::snapshot::ProbeShape::Box,
                    _ => graphon_render::snapshot::ProbeShape::Sphere,
                },
                box_half_extents: Vec3::from_array(v.box_half_extents),
                box_offset: Vec3::from_array(v.box_offset),
                box_projection: v.box_projection,
                importance: v.importance,
                mode: match v.mode.as_str() {
                    "baked" => crate::world::ProbeMode::Baked,
                    "custom" => crate::world::ProbeMode::Custom,
                    _ => crate::world::ProbeMode::Realtime,
                },
                baked_rel: v.baked_rel.clone(),
            })
            .collect()
    }

    /// Солнце: нормализация направления — на сборке мира, как и раньше.
    pub fn to_sun(&self) -> DirectionalSnapshot {
        DirectionalSnapshot {
            dir_to_light: vec3(self.sun.dir[0], self.sun.dir[1], self.sun.dir[2]).normalize(),
            color: vec3(self.sun.color[0], self.sun.color[1], self.sun.color[2]),
            intensity: self.sun.intensity,
            sun_size: self.sun.size,
        }
    }

    /// Заполняющий свет неба (цвет × gain).
    pub fn ambient_sky(&self) -> glam::Vec3 {
        vec3(
            self.ambient.sky[0],
            self.ambient.sky[1],
            self.ambient.sky[2],
        ) * self.ambient.sky_gain
    }

    /// Заполняющий свет земли (цвет × gain).
    pub fn ambient_ground(&self) -> glam::Vec3 {
        vec3(
            self.ambient.ground[0],
            self.ambient.ground[1],
            self.ambient.ground[2],
        ) * self.ambient.ground_gain
    }

    /// Декали мира как узлы иерархии (39): local = T·R·S(d, 0.08, d)
    /// (поворот пятна больше не теряется), snapshot.model = local — композит
    /// докомпонирует recompute_hierarchy.
    pub fn to_decals(&self) -> Vec<DecalNode> {
        self.decals
            .iter()
            .map(|d| {
                let local = trs(
                    vec3(d.center[0], d.center[1], d.center[2]),
                    vec3(d.rot[0], d.rot[1], d.rot[2]),
                    vec3(d.diameter, 0.08, d.diameter),
                );
                let snapshot = graphon_render::snapshot::DecalSnapshot {
                    id: 0,
                    shader: 0,
                    sg_identity_hash: 0,
                    sg_params_key: 0,
                    model: local,
                    inv_model: local.inverse(),
                    color: vec3(d.color[0], d.color[1], d.color[2]),
                    alpha: d.alpha,
                    roughness: d.roughness,
                    metal: 0.0,
                    albedo_layer: 0,
                    normal_layer: 0,
                    mr_layer: 0,
                    blend: graphon_render::snapshot::decal_blend::WET_STAIN,
                };
                DecalNode {
                    id: d.id,
                    tags: d.tags.clone(),
                    parent: d.parent,
                    local,
                    snapshot,
                    material: d.material.clone(),
                }
            })
            .collect()
    }

    /// Сборка сцены из живого мира (Ctrl+S редактора, этап 5).
    ///
    /// Контент снимается как есть: трансформы разбираются в TRS (объекты
    /// собраны `trs()` — разбор точен), огни — в авторском виде (цвет без
    /// интенсивности, пульс не захватывается: он в отдельном множителе).
    /// Нюансы: ambient сохраняется с gain 1.0 (мир держит уже умноженный
    /// заполняющий свет); направление солнца — уже нормализованное
    /// (допустимо: загрузка нормализует повторно); -0.0 нормализуется.
    /// Сущности префаб-инстансов (14b) в обычные секции НЕ попадают —
    /// инстансы сериализуются свёрнутыми нодами с патчами.
    /// Сцена из подмножества сущностей живого мира (сейв по сценам, МС-3):
    /// from_world + retain по id-набору. Мир-настройки остаются живыми —
    /// для неактивной сцены вызывающий подменяет их `apply_settings_from`.
    /// Orphan-правило: дети сцены с родителем чужой сцены встают в корни
    /// (данные не теряются; to_ges соберёт их корнями и так).
    pub fn from_world_subset(world: &World, ids: &std::collections::HashSet<u64>) -> Self {
        let mut s = Self::from_world(world);
        s.scatter_fields.retain(|f| ids.contains(&f.owner.id));
        s.objects.retain(|o| ids.contains(&o.id));
        s.deformables.retain(|id, _| ids.contains(id));
        s.groups.retain(|g| ids.contains(&g.id));
        s.lights.retain(|l| ids.contains(&l.id));
        s.cameras.retain(|c| ids.contains(&c.id));
        s.decals.retain(|d| ids.contains(&d.id));
        s.audio.retain(|a| ids.contains(&a.id));
        s.particles.retain(|p| ids.contains(&p.id));
        s.post_volumes.retain(|v| ids.contains(&v.id));
        s.fog_volumes.retain(|v| ids.contains(&v.id));
        s.instances.retain(|i| ids.contains(&i.id));
        s.physics
            .joints
            .retain(|j| ids.contains(&j.a) && ids.contains(&j.b));
        // Порядок детей (v2): чистим по сету оставленных id.
        s.child_order.roots.retain(|id| ids.contains(id));
        s.child_order.by_parent.retain(|p, kids| {
            let keep = ids.contains(p);
            if keep {
                kids.retain(|id| ids.contains(id));
            }
            keep
        });
        // v2: родителем может быть любой тип — их id тоже «известные».
        let known: std::collections::HashSet<u64> = s
            .objects
            .iter()
            .map(|o| o.id)
            .chain(s.groups.iter().map(|g| g.id))
            .chain(s.cameras.iter().map(|c| c.id))
            .chain(s.lights.iter().map(|l| l.id))
            .chain(s.decals.iter().map(|d| d.id))
            .chain(s.audio.iter().map(|a| a.id))
            .chain(s.particles.iter().map(|p| p.id))
            .chain(s.post_volumes.iter().map(|v| v.id))
            .chain(s.fog_volumes.iter().map(|v| v.id))
            .chain(s.reflection_probes.iter().map(|v| v.id))
            .collect();
        let fix = |parent: &mut Option<u64>| {
            if let Some(p) = parent {
                if !known.contains(p) {
                    *parent = None;
                }
            }
        };
        for o in &mut s.objects {
            fix(&mut o.parent);
        }
        for g in &mut s.groups {
            fix(&mut g.parent);
        }
        for l in &mut s.lights {
            fix(&mut l.parent);
        }
        for c in &mut s.cameras {
            fix(&mut c.parent);
        }
        for d in &mut s.decals {
            fix(&mut d.parent);
        }
        for a in &mut s.audio {
            fix(&mut a.parent);
        }
        for p in &mut s.particles {
            fix(&mut p.parent);
        }
        for v in &mut s.post_volumes {
            fix(&mut v.parent);
        }
        for v in &mut s.fog_volumes {
            // A cross-scene parent is absent from this file. Serialize the
            // volume as a root while preserving its baked-volume world bounds.
            if v.parent.is_some_and(|id| !known.contains(&id)) {
                if let Some(node) = world.fog_volume_nodes.iter().find(|node| node.id == v.id) {
                    let (p, r, k) = decompose_trs(node.transform);
                    v.pos = p.to_array();
                    v.rot_x = r.x;
                    v.rot_y = r.y;
                    v.rot_z = r.z;
                    v.scale = k.to_array();
                }
            }
            fix(&mut v.parent);
        }
        s
    }

    /// Мир-настройки из другой сцены (сейв неактивной, МС-3): сущности не
    /// трогаем — только «Мир»: солнце/ambient/небо/туман/SSAO/экспозиция/
    /// физика/глобальное аудио/пост/compute-цепочки и их параметры/ракурс
    /// камеры/кастомные параметры/туманные объёмы/последовательности/имя.
    pub fn apply_settings_from(&mut self, src: &Self) {
        self.name = src.name.clone();
        self.camera = src.camera;
        self.sun = src.sun;
        self.ambient = src.ambient;
        self.physics = src.physics.clone();
        self.fog = src.fog.clone();
        self.ssao = src.ssao;
        self.shadows = src.shadows.validated();
        self.sao = src.sao;
        self.occlusion = src.occlusion;
        self.sky_mode = src.sky_mode;
        self.time_of_day.clone_from(&src.time_of_day);
        self.atmosphere = src.atmosphere;
        self.cloud_thickness_map
            .clone_from(&src.cloud_thickness_map);
        self.sky_env_rel = src.sky_env_rel.clone();
        self.sky_graph_rel = src.sky_graph_rel.clone();
        self.sky_env_intensity = src.sky_env_intensity;
        self.navmesh_rel = src.navmesh_rel.clone();
        self.ui_doc = src.ui_doc.clone();
        self.ui_lang = src.ui_lang.clone();
        // Последовательности (Э9–Э11): у неактивной сцены свои refs/активный
        // файл/тейк, а не живые значения активной сцены в мире.
        self.sequence = src.sequence.clone();
        self.sequences = src.sequences.clone();
        self.active_sequence = src.active_sequence;
        self.active_take = src.active_take;
        self.sequence_takes = src.sequence_takes.clone();
        self.probe_volumes = src.probe_volumes.clone();
        self.reflection_probes = src.reflection_probes.clone();
        self.exposure = src.exposure;
        self.audio_settings = src.audio_settings.clone();
        self.post_graphs = src.post_graphs.clone();
        self.advanced_post = src.advanced_post.clone();
        self.post_effect_order = src.post_effect_order;
        self.post_params = src.post_params.clone();
        self.compute_graphs = src.compute_graphs.clone();
        self.compute_params = src.compute_params.clone();
        self.custom_params = src.custom_params.clone();
    }

    pub fn from_world(world: &World) -> Self {
        let (orbit_radius, height, target) = world.orbit_camera();
        Self {
            name: world.scene_name.clone(),
            alife_authoring: world.alife_authoring.clone(),
            custom_params: ges_custom_params_of(&world.custom_params),
            // Явный порядок детей (v2): из живого мира (реордер дерева).
            child_order: world.child_order.clone(),
            camera: SceneCamera {
                orbit_radius: trim_zero(orbit_radius),
                height: trim_zero(height),
                target: trim_zero3([target.x, target.y, target.z]),
            },
            deformables: world.deformable_scene.clone(),
            scatter_fields: Self::authored_scatter_fields(world),
            objects: (0..world.instances.len())
                .filter(|&i| !world.is_prefab_linked(EntityId::Object(world.instances[i].id)))
                .map(|i| author_object(world, i).expect("индекс из диапазона"))
                .collect(),
            lights: world
                .lights
                .iter()
                .filter(|l| !world.is_prefab_linked(EntityId::Light(l.id)))
                .map(|l| author_light(world, l))
                .collect(),
            sun: SceneSun {
                dir: trim_zero3([
                    world.sun.dir_to_light.x,
                    world.sun.dir_to_light.y,
                    world.sun.dir_to_light.z,
                ]),
                color: trim_zero3([world.sun.color.x, world.sun.color.y, world.sun.color.z]),
                intensity: trim_zero(world.sun.intensity),
                size: trim_zero(world.sun.sun_size),
            },
            ambient: SceneAmbient {
                sky: trim_zero3([
                    world.ambient_sky.x,
                    world.ambient_sky.y,
                    world.ambient_sky.z,
                ]),
                sky_gain: 1.0,
                ground: trim_zero3([
                    world.ambient_ground.x,
                    world.ambient_ground.y,
                    world.ambient_ground.z,
                ]),
                ground_gain: 1.0,
            },
            decals: (0..world.decals.len())
                .filter(|&i| !world.is_prefab_linked(EntityId::Decal(world.decals[i].id)))
                .map(|i| author_decal(world, i).expect("индекс из диапазона"))
                .collect(),
            // Звук (этап 11b): авторские данные эмиттеров (позиция хозяина
            // не запекается) и глобальные настройки.
            audio: world
                .emitters
                .iter()
                .filter(|e| !world.is_prefab_linked(EntityId::Emitter(e.id)))
                .map(author_emitter)
                .collect(),
            // Частицы (этап 17): та же партиция по префаб-связям.
            particles: world
                .particles
                .iter()
                .filter(|p| !world.is_prefab_linked(EntityId::Particles(p.id)))
                .map(author_particles)
                .collect(),
            // Пустышки (этап 20): та же партиция.
            groups: (0..world.groups.len())
                .filter(|&i| !world.is_prefab_linked(EntityId::Group(world.groups[i].id)))
                .map(|i| author_group(world, i).expect("индекс из диапазона"))
                .collect(),
            // Камеры (этап 21 → 35b): local (иерархия) + behavior uid → путь.
            cameras: (0..world.cameras.len())
                .filter(|&i| !world.is_prefab_linked(EntityId::Camera(world.cameras[i].id)))
                .map(|i| author_camera_with_world(world, i).expect("индекс из диапазона"))
                .collect(),
            // Пост-вольюмы (локальный пост): та же партиция по префаб-связям.
            post_volumes: (0..world.post_volumes.len())
                .filter(|&i| {
                    !world.is_prefab_linked(EntityId::PostVolume(world.post_volumes[i].id))
                })
                .map(|i| author_post_volume(world, i).expect("индекс из диапазона"))
                .collect(),
            // Физика (этап 22): гравитация и джойнты (52d) сцены.
            physics: ScenePhysicsSettings {
                gravity: [
                    trim_zero(world.physics_gravity.x),
                    trim_zero(world.physics_gravity.y),
                    trim_zero(world.physics_gravity.z),
                ],
                joints: world
                    .physics_joints
                    .iter()
                    // SwingTwist — рантайм-тип куклы (ragdoll::build),
                    // в .ges не сериализуется: на Play кукла строится
                    // из флага ноды заново.
                    .filter(|j| !matches!(j.kind, graphon_physics::JointKind::SwingTwist { .. }))
                    .map(|j| {
                        let (kind, axis, limits) = match j.kind {
                            graphon_physics::JointKind::Fixed => {
                                (GesJointKind::Fixed, [0.0; 3], None)
                            }
                            graphon_physics::JointKind::Revolute { axis, limits } => (
                                GesJointKind::Revolute,
                                [trim_zero(axis.x), trim_zero(axis.y), trim_zero(axis.z)],
                                limits.map(|(a, b)| [trim_zero(a), trim_zero(b)]),
                            ),
                            graphon_physics::JointKind::Spherical => {
                                (GesJointKind::Spherical, [0.0; 3], None)
                            }
                            graphon_physics::JointKind::Slider { axis, limits } => (
                                GesJointKind::Slider,
                                [trim_zero(axis.x), trim_zero(axis.y), trim_zero(axis.z)],
                                limits.map(|(a, b)| [trim_zero(a), trim_zero(b)]),
                            ),
                            // Пределы расстояния — в limits (метры).
                            graphon_physics::JointKind::Distance { min, max } => (
                                GesJointKind::Distance,
                                [0.0; 3],
                                Some([trim_zero(min), trim_zero(max)]),
                            ),
                            // Отфильтрован выше — рантайм-тип куклы.
                            graphon_physics::JointKind::SwingTwist { .. } => {
                                unreachable!("swing-twist не сериализуется в .ges")
                            }
                        };
                        GesJoint {
                            a: j.a,
                            b: j.b,
                            kind,
                            axis,
                            limits,
                            anchor_a: [
                                trim_zero(j.anchor_a.x),
                                trim_zero(j.anchor_a.y),
                                trim_zero(j.anchor_a.z),
                            ],
                            anchor_b: [
                                trim_zero(j.anchor_b.x),
                                trim_zero(j.anchor_b.y),
                                trim_zero(j.anchor_b.z),
                            ],
                        }
                    })
                    .collect(),
            },
            // Туман и экспозиция (этап 24d): настройки сцены; ленты и
            // глобальный профиль — из снапшотных настроек мира, rel-путь
            // шума — из состояния декода.
            fog: SceneFogSettings::from_world_fog(world),
            ssao: world.ssao,
            shadows: world.shadows.validated(),
            sao: world.sao,
            occlusion: world.occlusion,
            // Небо (нода «Мир»): режим и rel-пути — в сейв; декод HDRI
            // и uid графа восстанавливаются при открытии (world/load.rs).
            sky_mode: world.sky_mode(),
            atmosphere: world.atmosphere,
            weather: world.weather,
            time_of_day: world.time_of_day.clone(),
            cloud_thickness_map: world.cloud_thickness.selected.clone(),
            sky_env_rel: world.sky_hdri_path().map(str::to_owned),
            sky_graph_rel: world.sky_graph_path().map(str::to_owned),
            sky_env_intensity: trim_zero(world.sky_env_intensity),
            navmesh_rel: world.navmesh_rel.clone(),
            ui_doc: world.ui_doc.clone(),
            sequence: world.sequence_ref.clone(),
            sequences: world.sequence_refs.clone(),
            active_sequence: world.sequence_active as u32,
            active_take: world.sequence_take as u32,
            sequence_takes: world.sequence_takes.iter().map(|t| *t as u32).collect(),
            ui_lang: world.ui_lang.clone(),
            probe_volumes: world
                .probe_volumes
                .iter()
                .map(|v| crate::scene::SceneProbeVolumeEntry {
                    name: v.name.clone(),
                    volume: v.volume,
                    bake: v.bake,
                    rel: v.rel.clone(),
                    density: v.density,
                    density_boxes: v.density_boxes.clone(),
                })
                .collect(),
            reflection_probes: world
                .reflection_probe_nodes
                .iter()
                .map(|v| {
                    let (pos, rot, _scale) = decompose_trs(v.local);
                    SceneReflectionProbeNode {
                        id: v.id,
                        name: v.name.clone(),
                        tags: v.tags.clone(),
                        parent: v.parent.filter(|p| *p != v.id),
                        pos: pos.to_array(),
                        rot_x: rot.x,
                        rot_y: rot.y,
                        rot_z: rot.z,
                        radius: v.radius,
                        blend_distance: v.blend_distance,
                        intensity: v.intensity,
                        shape: match v.shape {
                            graphon_render::snapshot::ProbeShape::Box => "box".to_string(),
                            graphon_render::snapshot::ProbeShape::Sphere => "sphere".to_string(),
                        },
                        box_half_extents: v.box_half_extents.to_array(),
                        box_offset: v.box_offset.to_array(),
                        box_projection: v.box_projection,
                        importance: v.importance,
                        mode: match v.mode {
                            crate::world::ProbeMode::Baked => "baked".to_string(),
                            crate::world::ProbeMode::Custom => "custom".to_string(),
                            crate::world::ProbeMode::Realtime => "realtime".to_string(),
                        },
                        baked_rel: v.baked_rel.clone(),
                    }
                })
                .collect(),
            fog_volumes: world
                .fog_volume_nodes
                .iter()
                .map(|v| {
                    let (pos, rot, scale) = decompose_trs(v.local);
                    SceneFogVolume {
                        scale: scale.to_array(),
                        medium: v.medium.clone(),
                        id: v.id,
                        name: v.name.clone(),
                        tags: v.tags.clone(),
                        parent: v.parent.filter(|p| *p != v.id),
                        pos: pos.to_array(),
                        rot_x: rot.x,
                        rot_y: rot.y,
                        rot_z: rot.z,
                        radius: v.radius,
                        shape: match v.shape {
                            graphon_render::snapshot::VolumeShape::Sphere => "sphere".to_string(),
                            graphon_render::snapshot::VolumeShape::Box => "box".to_string(),
                        },
                        box_half_extents: v.half_extents.to_array(),
                        tint: v.tint,
                        density: v.density,
                        shader: v.shader_rel.clone(),
                        texture: v.texture.clone(),
                        atlas: v.atlas,
                        steps: v.steps,
                        shadow_steps: v.shadow_steps,
                        shadow_distance: v.shadow_distance,
                    }
                })
                .collect(),
            exposure: world.exposure,
            // Пост-цепочка (SG7c): uid → rel-ключ → «assets/…» (форма
            // asset_key); SG16 — ключ может быть и рукописным .wgsl.
            // Пост-параметры (SG9) — по rel-ключу.
            post_params: world
                .post_graph_uids
                .iter()
                .filter_map(|uid| {
                    let rel = world.shader_rel_of(*uid)?;
                    let v = world.post_sg_params.get(uid)?;
                    Some((format!("assets/{rel}"), v.clone()))
                })
                .collect(),
            advanced_post: world.advanced_post_state(),
            post_effect_order: world.post.order,
            post_graphs: world
                .post_graph_uids
                .iter()
                .filter_map(|uid| world.shader_rel_of(*uid).map(|rel| format!("assets/{rel}")))
                .collect(),
            compute_graphs: world
                .compute_graph_uids
                .iter()
                .filter_map(|uid| world.shader_rel_of(*uid).map(|rel| format!("assets/{rel}")))
                .collect(),
            compute_params: world
                .compute_graph_uids
                .iter()
                .filter_map(|uid| {
                    let rel = world.shader_rel_of(*uid)?;
                    let v = world.compute_sg_params.get(uid)?;
                    Some((format!("assets/{rel}"), v.clone()))
                })
                .collect(),
            audio_settings: SceneAudioSettings {
                master_gain: trim_zero(world.audio.master_gain),
                doppler_factor: trim_zero(world.audio.doppler_factor),
                reverb_preset: world.audio.reverb_preset.as_key().to_string(),
                reverb_wet: trim_zero(world.audio.reverb_wet),
                echo_wet: trim_zero(world.audio.echo_wet),
                echo: SceneEchoParams {
                    delay: trim_zero(world.audio.echo.delay),
                    feedback: trim_zero(world.audio.echo.feedback),
                    damping: trim_zero(world.audio.echo.damping),
                },
            },
            // Инстансы (14b): свёрнутые записи — трансформ корня и патчи.
            instances: world
                .prefab_instances
                .iter()
                .map(|inst| SceneInstance {
                    id: inst.instance_id,
                    name: inst.name.clone(),
                    transform: root_transform(world, inst.instance_id),
                    source: GesRef {
                        uid: inst.source_uid,
                        path: inst.source_path.clone(),
                    },
                    patches: inst.patches.clone(),
                })
                .collect(),
            // from_world — выгрузка живого мира (Ctrl+S): файл не читался,
            // предупреждений парсера нет.
            warnings: Vec::new(),
        }
    }
}

/// Нейтральный документ с контентом (шаблоны префабов, 14b): глобальные
/// настройки спавном не читаются — заполняются дефолтом смок-сцен.
pub(crate) fn content_scene(
    name: String,
    objects: Vec<SceneObject>,
    lights: Vec<SceneLight>,
    decals: Vec<SceneDecal>,
    audio: Vec<SceneAudioEmitter>,
    particles: Vec<SceneParticles>,
    groups: Vec<SceneGroup>,
    cameras: Vec<SceneCameraNode>,
) -> SceneData {
    SceneData {
        name,
        alife_authoring: None,
        ui_lang: crate::scene::default_ui_lang(),
        camera: SceneCamera {
            orbit_radius: 9.5,
            height: 4.4,
            target: [0.0, 0.4, 0.0],
        },
        custom_params: Default::default(),
        objects,
        scatter_fields: Vec::new(),
        deformables: BTreeMap::new(),
        lights,
        decals,
        audio,
        particles,
        sun: SceneSun {
            dir: [0.5, 0.487, 0.716],
            color: [1.0, 0.94, 0.86],
            intensity: 8.0,
            size: DEFAULT_SUN_SIZE,
        },
        ambient: SceneAmbient {
            sky: [0.34, 0.46, 0.66],
            sky_gain: 0.12,
            ground: [0.32, 0.26, 0.2],
            ground_gain: 0.08,
        },
        audio_settings: SceneAudioSettings {
            master_gain: 1.0,
            doppler_factor: 1.0,
            reverb_preset: "off".into(),
            reverb_wet: 0.0,
            echo_wet: 0.0,
            echo: SceneEchoParams {
                delay: 0.0,
                feedback: 0.0,
                damping: 0.0,
            },
        },
        groups,
        cameras,
        post_volumes: Vec::new(),
        instances: Vec::new(),
        physics: ScenePhysicsSettings::default(),
        fog: SceneFogSettings::default(),
        ssao: SsaoSettings::default(),
        sao: SaoSettings::default(),
        occlusion: OcclusionSettings::default(),
        shadows: ShadowSettings::default(),
        sky_mode: crate::world::SkyMode::default(),
        atmosphere: Default::default(),
        weather: Default::default(),
        time_of_day: Default::default(),
        cloud_thickness_map: None,
        sky_env_rel: None,
        sky_graph_rel: None,
        sky_env_intensity: 1.0,
        navmesh_rel: None,
        ui_doc: None,
        sequence: None,
        sequences: Vec::new(),
        active_sequence: 0,
        active_take: 0,
        sequence_takes: Vec::new(),
        probe_volumes: Vec::new(),
        reflection_probes: Vec::new(),
        fog_volumes: Vec::new(),
        exposure: 1.0,
        post_graphs: Vec::new(),
        advanced_post: Default::default(),
        post_effect_order: Default::default(),
        post_params: BTreeMap::new(),
        compute_graphs: Vec::new(),
        compute_params: BTreeMap::new(),
        warnings: Vec::new(),
        child_order: Default::default(),
    }
}

/// Декомпозиция мировой трансформы корня инстанса в авторский TRS.
pub(crate) fn root_transform(world: &World, instance_id: u64) -> GesTransform {
    // Вклад ИНСТАНСА в трансформ корня: instance_trs = root.world ∘
    // root_local⁻¹ — шаблонная локаль корня вычитается (иначе она
    // применялась бы дважды при каждом save/load).
    let inst = world
        .prefab_instances
        .iter()
        .find(|i| i.instance_id == instance_id);
    let Some(inst) = inst else {
        return GesTransform::default();
    };
    let Some(idx) = world
        .instances
        .iter()
        .position(|o| o.id == inst.root_entity)
    else {
        return GesTransform::default();
    };
    let root_world = world.instances[idx].instance.transform;
    let root_local = inst
        .template
        .objects
        .iter()
        .find(|o| {
            o.parent.is_none()
                && crate::scene::derived_id(inst.instance_id, o.id) == inst.root_entity
        })
        .map(|t| {
            trs(
                vec3(t.pos[0], t.pos[1], t.pos[2]),
                vec3(t.rot_x, t.rot_y, t.rot_z),
                vec3(t.scale[0], t.scale[1], t.scale[2]),
            )
        })
        .unwrap_or(Mat4::IDENTITY);
    let (pos, rot, scale) = decompose_trs(root_world * root_local.inverse());
    GesTransform {
        pos: [pos.x, pos.y, pos.z],
        rot_x: rot.x,
        rot_y: rot.y,
        rot_z: rot.z,
        scale: [scale.x, scale.y, scale.z],
    }
}

/// Обратный поиск rel-пути .geb по uid (35b): авторинг живых назначений —
/// редактор хранит uid, файл — путь ассета.
pub(crate) fn behavior_key_of(world: &World, uid: Option<u64>) -> Option<String> {
    let uid = uid?;
    world.behavior_graph_paths.get(&uid).cloned()
}

/// Список uid'ов назначенных .geb → список rel-путей (пустые/битые —
/// пропускаются с warn).
pub(crate) fn behavior_keys_of(world: &World, uids: &[u64]) -> Vec<String> {
    uids.iter()
        .filter_map(|uid| behavior_key_of(world, Some(*uid)))
        .collect()
}

/// Авторская запись объекта мира (idx в instances): TRS-декомпозиция
/// локального трансформа, материал, ссылка на меш. None — индекс вне сцены.
/// Снимок материала → авторский вид (Э7, слои расселения): обратная
/// конверсия без оверрайдов — имена текстур по библиотекам мира.
fn scene_material_of_snapshot(
    world: &World,
    m: graphon_render::snapshot::MaterialSnapshot,
) -> SceneMaterial {
    SceneMaterial {
        albedo: trim_zero3([m.albedo.x, m.albedo.y, m.albedo.z]),
        roughness: trim_zero(m.roughness),
        metalness: trim_zero(m.metalness),
        emissive: trim_zero(m.emissive_intensity),
        checker: m.checker,
        transmission: trim_zero(m.transmission),
        sss_gain: m.sss_gain,
        ior: trim_zero(m.ior),
        glass_depth: m.glass_depth,
        cull: m.cull,
        texture: (m.texture != 0).then(|| world.textures.name_of(m.texture).to_string()),
        texture_normal: (m.texture_normal != 0)
            .then(|| world.textures_data.name_of(m.texture_normal).to_string()),
        texture_mr: (m.texture_mr != 0)
            .then(|| world.textures_data.name_of(m.texture_mr).to_string()),
        texture_emissive: (m.texture_emissive != 0)
            .then(|| world.textures.name_of(m.texture_emissive).to_string()),
        texture_height: (m.texture_height != 0)
            .then(|| world.textures_data.name_of(m.texture_height).to_string()),
        tess: m.tess,
        shader: (m.shader != 0)
            .then(|| world.assets.path_of(m.shader))
            .flatten()
            .map(str::to_string),
        material: None,
        alpha_cutoff: trim_zero(m.alpha_cutoff),
        forward: m.forward,
        alpha_hashed: m.alpha_hashed,
        fade_distance: trim_zero(m.fade_distance),
        sg_params: Default::default(),
        params: Default::default(),
    }
}

pub(crate) fn author_object(world: &World, idx: usize) -> Option<SceneObject> {
    let o = world.scatter_carrier(idx)?;
    // Родитель — объект ИЛИ пустышка (этап 20): единый резолв по id.
    let parent_world = o.parent.and_then(|p| world.world_transform_of(p));
    let local = match parent_world {
        Some(pw) => pw.inverse() * o.instance.transform,
        None => o.instance.transform,
    };
    let (pos, rot, scale) = decompose_trs(local);
    let m = o.instance.material;
    // Материал-ассет объекта (43): задан — материал в файле сводится к
    // ссылке (оверрайды sg_params/материальных значений сохраняются).
    let obj_asset_rel = (o.instance.material_asset != 0)
        .then(|| world.material_paths.get(&o.instance.material_asset))
        .flatten()
        .cloned();
    // Поверхности (41b): оверрайды → авторский вид; имя поверхности — из
    // ассета меша (SURF), без списка — surface_N. 42c: объединение с
    // поверхностями, у которых есть только кастомные параметры (суррогат
    // с пустым материалом).
    let asset = world.meshes.asset(o.instance.mesh);
    let mut surface_indices: Vec<u32> = o.instance.surface_mats.keys().copied().collect();
    for i in o.instance.surface_params.keys() {
        if !surface_indices.contains(i) {
            surface_indices.push(*i);
        }
    }
    surface_indices.sort_unstable();
    let surfaces = surface_indices
        .iter()
        .map(|i| {
            let sm = o.instance.surface_mats.get(i);
            let mm = sm
                .map(|s| s.material)
                .unwrap_or_else(graphon_render::snapshot::MaterialSnapshot::default);
            let sg_params = sm.map(|s| s.sg_params.clone()).unwrap_or_default();
            // Материал-ассет поверхности (43): задан — материал в файле
            // сводится к ссылке (inline-поля не используются, как Unity).
            let asset_rel = sm
                .filter(|s| s.material_asset != 0)
                .and_then(|s| world.material_paths.get(&s.material_asset))
                .cloned();
            SceneSurface {
                index: *i,
                name: asset
                    .surfaces
                    .get(*i as usize)
                    .map(|s| s.name.clone())
                    .unwrap_or_else(|| format!("surface_{i}")),
                material: if let Some(rel) = asset_rel {
                    SceneMaterial {
                        material: Some(rel),
                        sg_params,
                        params: sm.map(|s| s.material_params.clone()).unwrap_or_default(),
                        ..Default::default()
                    }
                } else {
                    SceneMaterial {
                        albedo: trim_zero3([mm.albedo.x, mm.albedo.y, mm.albedo.z]),
                        roughness: trim_zero(mm.roughness),
                        metalness: trim_zero(mm.metalness),
                        emissive: trim_zero(mm.emissive_intensity),
                        checker: mm.checker,
                        transmission: trim_zero(mm.transmission),
                        sss_gain: mm.sss_gain,
                        ior: trim_zero(mm.ior),
                        glass_depth: mm.glass_depth,
                        cull: mm.cull,
                        texture: if mm.texture == 0 {
                            None
                        } else {
                            Some(world.textures.name_of(mm.texture).to_string())
                        },
                        texture_normal: if mm.texture_normal == 0 {
                            None
                        } else {
                            Some(world.textures_data.name_of(mm.texture_normal).to_string())
                        },
                        texture_mr: if mm.texture_mr == 0 {
                            None
                        } else {
                            Some(world.textures_data.name_of(mm.texture_mr).to_string())
                        },
                        texture_emissive: if mm.texture_emissive == 0 {
                            None
                        } else {
                            Some(world.textures.name_of(mm.texture_emissive).to_string())
                        },
                        texture_height: if mm.texture_height == 0 {
                            None
                        } else {
                            Some(world.textures_data.name_of(mm.texture_height).to_string())
                        },
                        tess: mm.tess,
                        shader: if mm.shader == 0 {
                            None
                        } else {
                            world.assets.path_of(mm.shader).map(str::to_string)
                        },
                        material: None,
                        alpha_cutoff: trim_zero(mm.alpha_cutoff),
                        forward: mm.forward,
                        alpha_hashed: mm.alpha_hashed,
                        fade_distance: trim_zero(mm.fade_distance),
                        sg_params,
                        params: sm.map(|s| s.material_params.clone()).unwrap_or_default(),
                    }
                },
                params: o
                    .instance
                    .surface_params
                    .get(i)
                    .cloned()
                    .unwrap_or_default(),
            }
        })
        .collect();
    Some(SceneObject {
        gameplay: o.gameplay.clone(),
        id: o.id,
        name: o.name.clone(),
        mesh: if let Some(original) = world.play_deformable_mesh_aliases.get(&o.id) {
            world
                .play_deformable_original_meshes
                .as_ref()
                .unwrap_or(&world.meshes)
                .name_of(*original)
                .to_string()
        } else {
            world.meshes.name_of(o.instance.mesh).to_string()
        },
        pos: [pos.x, pos.y, pos.z],
        rot_x: rot.x,
        rot_y: rot.y,
        rot_z: rot.z,
        scale: [scale.x, scale.y, scale.z],
        material: if let Some(rel) = obj_asset_rel {
            SceneMaterial {
                material: Some(rel),
                sg_params: o.instance.sg_params.clone(),
                params: o.instance.material_params.clone(),
                ..Default::default()
            }
        } else {
            SceneMaterial {
                albedo: trim_zero3([m.albedo.x, m.albedo.y, m.albedo.z]),
                roughness: trim_zero(m.roughness),
                metalness: trim_zero(m.metalness),
                emissive: trim_zero(m.emissive_intensity),
                checker: m.checker,
                transmission: trim_zero(m.transmission),
                sss_gain: m.sss_gain,
                ior: trim_zero(m.ior),
                glass_depth: m.glass_depth,
                cull: m.cull,
                texture: if m.texture == 0 {
                    None
                } else {
                    Some(world.textures.name_of(m.texture).to_string())
                },
                texture_normal: if m.texture_normal == 0 {
                    None
                } else {
                    Some(world.textures_data.name_of(m.texture_normal).to_string())
                },
                texture_mr: if m.texture_mr == 0 {
                    None
                } else {
                    Some(world.textures_data.name_of(m.texture_mr).to_string())
                },
                texture_emissive: if m.texture_emissive == 0 {
                    None
                } else {
                    Some(world.textures.name_of(m.texture_emissive).to_string())
                },
                texture_height: if m.texture_height == 0 {
                    None
                } else {
                    Some(world.textures_data.name_of(m.texture_height).to_string())
                },
                tess: m.tess,
                shader: if m.shader == 0 {
                    None
                } else {
                    world.assets.path_of(m.shader).map(str::to_string)
                },
                material: None,
                alpha_cutoff: trim_zero(m.alpha_cutoff),
                forward: m.forward,
                alpha_hashed: m.alpha_hashed,
                fade_distance: trim_zero(m.fade_distance),
                sg_params: o.instance.sg_params.clone(),
                params: o.instance.material_params.clone(),
            }
        },
        transparent: o.instance.transparent,
        cast_shadows: o.instance.cast_shadows,
        // LOD (49g): фиксированный уровень — как есть; None не пишется.
        // Пин ссылки `#base_LODk` нормализуется при сохранении: библиотека
        // хранит base-ключ группы, поэтому уровень уходит сюда явно.
        refl_probes: match o.instance.reflection_probes {
            crate::world::ReflectionProbeUsage::Off => "off".to_string(),
            crate::world::ReflectionProbeUsage::Simple => "simple".to_string(),
            crate::world::ReflectionProbeUsage::Blend => String::new(),
        },
        refl_probe_anchor: (o.instance.reflection_probe_anchor != 0)
            .then_some(o.instance.reflection_probe_anchor),
        lod_override: o.instance.lod_override,
        grass: o.grass.clone(),
        // Хост расселения (Э7): runtime → авторский вид. Встроенная трава
        // (blade) пишется mesh: None; материал-ассет главнее inline-снимка.
        scatter: o.scatter.as_ref().map(|h| SceneScatterHost {
            types: h
                .types
                .iter()
                .map(|t| SceneScatterType {
                    variants: t
                        .variants
                        .iter()
                        .map(|v| SceneScatterVariant {
                            mesh: if v.mesh == graphon_render::mesh::MeshId::BLADE {
                                None
                            } else {
                                Some(world.meshes.name_of(v.mesh).to_string())
                            },
                            material: if v.material_asset != 0 {
                                world.material_paths.get(&v.material_asset).map(|rel| {
                                    SceneMaterial {
                                        material: Some(rel.clone()),
                                        ..Default::default()
                                    }
                                })
                            } else {
                                v.material.map(|m| scene_material_of_snapshot(world, m))
                            },
                        })
                        .collect(),
                    variant_weights: t.variant_weights.clone(),
                    density: t.density,
                    spacing: t.spacing,
                    slope_max_deg: t.slope_max_deg,
                    slope_min_deg: t.slope_min_deg,
                    scale_min: t.scale_min,
                    scale_max: t.scale_max,
                    rot_init: t.rot_init,
                    rot_range: t.rot_range,
                    align_to_normal: t.align_to_normal,
                    brush_center_scale: t.brush_center_scale,
                    brush_edge_scale: t.brush_edge_scale,
                    brush_scale_exp: t.brush_scale_exp,
                    rand_scale_offset: t.rand_scale_offset,
                    noise_texture: t.noise_texture.clone(),
                    noise_min: t.noise_min,
                    noise_max: t.noise_max,
                    noise_tile: t.noise_tile,
                    z_offset_min: t.z_offset_min,
                    z_offset_max: t.z_offset_max,
                })
                .collect(),
            layers: h.layers.clone(),
        }),
        script_params: o.script_params.clone(),
        physics: o.physics.map(body_to_physics),
        nav_source: o.nav_source,
        ragdoll: o.ragdoll,
        // 35b: живые назначения .geb сохраняются (uid → rel-путь) — раньше
        // behavior_graph терялся при Ctrl+S (писался None).
        behavior_graph: behavior_keys_of(world, &o.behavior_graph),
        enabled: o.enabled,
        tags: o.tags.clone(),
        layer: o.layer,
        // Стартовые слои = текущий плейбек (этап 31c): Ctrl+S сохраняет то,
        // что играет; без аниматора — None (при загрузке автоплей клипа 0).
        animation: world.animation_snapshot(idx),
        // Назначенная NLA-композиция (.genla) — uid → rel-путь, как у .geb.
        animation_nla: world
            .animators
            .iter()
            .find(|a| a.instance == idx)
            .and_then(|a| a.nla.as_ref())
            .and_then(|pb| {
                world
                    .nla_paths
                    .get(&pb.asset)
                    .map(|p| crate::scene::GesRef {
                        uid: pb.asset,
                        path: p.clone(),
                    })
            }),
        // Назначенная анимационная машина (.geam) — uid → rel-путь, как у .genla.
        animation_machine: world
            .animators
            .iter()
            .find(|a| a.instance == idx)
            .and_then(|a| a.machine.as_ref())
            .and_then(|pb| {
                world
                    .machine_paths
                    .get(&pb.asset)
                    .map(|p| crate::scene::GesRef {
                        uid: pb.asset,
                        path: p.clone(),
                    })
            }),
        // Привязанный скелет (.gskel/.gesk) — uid → rel-путь, как у .geam.
        skeleton: world
            .animators
            .iter()
            .find(|a| a.instance == idx)
            .and_then(|a| a.skeleton_asset)
            .and_then(|uid| {
                world
                    .skeleton_paths
                    .get(&uid)
                    .map(|p| crate::scene::GesRef {
                        uid,
                        path: p.clone(),
                    })
            }),
        surfaces,
        parent: o.parent,
        canvas: o.canvas.clone(),
        // Звуковые поверхности и риг шагов: авторские данные едут из мира
        // как есть (shared-модель scene::SurfaceBindings/FootstepRig).
        sound_surfaces: o.sound_surfaces.clone(),
        footsteps: o.footsteps.clone(),
        interactable: o.interactable.clone(),
    })
}

/// Авторская запись пустышки мира (idx в groups): TRS-декомпозиция
/// локального трансформа относительно родителя (объект или пустышка).
pub(crate) fn author_group(world: &World, idx: usize) -> Option<SceneGroup> {
    let g = world.groups.get(idx)?;
    let parent_world = g.parent.and_then(|p| world.world_transform_of(p));
    let local = match parent_world {
        Some(pw) => pw.inverse() * g.transform,
        None => g.transform,
    };
    let (pos, rot, scale) = decompose_trs(local);
    Some(SceneGroup {
        id: g.id,
        name: g.name.clone(),
        tags: g.tags.clone(),
        pos: [pos.x, pos.y, pos.z],
        rot_x: rot.x,
        rot_y: rot.y,
        rot_z: rot.z,
        scale: [scale.x, scale.y, scale.z],
        parent: g.parent,
        behavior_graph: behavior_keys_of(world, &g.behavior_graph),
        script_params: g.script_params.clone(),
        canvas: g.canvas.clone(),
        spline: g.spline.clone(),
    })
}

/// Авторская запись света мира (39: pos — из ЛОКАЛЬНОГО трансформа,
/// parent — объект/пустышка).
pub(crate) fn author_light(world: &World, l: &PointLight) -> SceneLight {
    let p = l.local.w_axis.truncate();
    SceneLight {
        id: l.id,
        name: l.name.clone(),
        tags: l.tags.clone(),
        parent: l.parent,
        pos: trim_zero3([p.x, p.y, p.z]),
        color: trim_zero3([l.color.x, l.color.y, l.color.z]),
        intensity: trim_zero(l.intensity),
        radius: trim_zero(l.radius),
        spot: l.spot.map(|s| SceneSpot {
            yaw: trim_zero(s.yaw),
            pitch: trim_zero(s.pitch),
            angle: trim_zero(s.angle_deg),
            soft: trim_zero(s.softness),
        }),
        cast_shadows: l.cast_shadows,
        behavior_graph: behavior_keys_of(world, &l.behavior_graph),
        script_params: l.script_params.clone(),
    }
}

/// Авторская запись декали мира (i в decals; 39: TRS-декомпозиция local —
/// поворот пятна сохраняется, диаметр из X-колонны масштаба).
pub(crate) fn author_decal(world: &World, i: usize) -> Option<SceneDecal> {
    let d = world.decals.get(i)?;
    let (p, rot, sc) = decompose_trs(d.local);
    Some(SceneDecal {
        id: d.id,
        tags: d.tags.clone(),
        parent: d.parent,
        center: trim_zero3([p.x, p.y, p.z]),
        rot: [trim_zero(rot.x), trim_zero(rot.y), trim_zero(rot.z)],
        diameter: trim_zero(sc.x),
        color: trim_zero3([d.snapshot.color.x, d.snapshot.color.y, d.snapshot.color.z]),
        alpha: trim_zero(d.snapshot.alpha),
        roughness: trim_zero(d.snapshot.roughness),
        material: d.material.clone(),
    })
}

/// Авторская запись эмиттера мира (39: parent напрямую, pos — из
/// ЛОКАЛЬНОГО трансформа).
pub(crate) fn author_emitter(e: &AudioEmitter) -> SceneAudioEmitter {
    let p = e.local.w_axis.truncate();
    SceneAudioEmitter {
        id: e.id,
        name: e.name.clone(),
        tags: e.tags.clone(),
        buffer: e.buffer.clone(),
        bus: e.bus.clone(),
        parent: e.parent,
        pos: trim_zero3([p.x, p.y, p.z]),
        gain: trim_zero(e.gain),
        pitch: trim_zero(e.pitch),
        looping: e.looping,
        reference_distance: trim_zero(e.reference_distance),
        max_distance: trim_zero(e.max_distance),
        send_reverb: trim_zero(e.send_reverb),
        send_echo: trim_zero(e.send_echo),
        occlusion: trim_zero(e.occlusion),
    }
}

/// Авторская запись партикл-системы мира (этап 17; 39: parent напрямую).
pub(crate) fn author_particles(pn: &ParticlesNode) -> SceneParticles {
    let p = pn.local.w_axis.truncate();
    SceneParticles {
        id: pn.id,
        name: pn.name.clone(),
        tags: pn.tags.clone(),
        parent: pn.parent,
        pos: trim_zero3([p.x, p.y, p.z]),
        params: pn.params.clone(),
    }
}

/// Обратная конверсия: параметры симуляции → файловое зеркало (этап 22).
pub(crate) fn body_to_physics(b: graphon_physics::BodyParams) -> GesPhysics {
    use graphon_physics::{BodyKind, ColliderKind};
    GesPhysics {
        body: match b.kind {
            BodyKind::Static => GesBodyKind::Static,
            BodyKind::Dynamic => GesBodyKind::Dynamic,
            BodyKind::Kinematic => GesBodyKind::Kinematic,
        },
        collider: match b.collider {
            ColliderKind::Box => GesColliderKind::Box,
            ColliderKind::Sphere => GesColliderKind::Sphere,
            ColliderKind::Capsule => GesColliderKind::Capsule,
            ColliderKind::Cylinder => GesColliderKind::Cylinder,
            ColliderKind::Cone => GesColliderKind::Cone,
            ColliderKind::Hull => GesColliderKind::Hull,
            ColliderKind::Mesh => GesColliderKind::Mesh,
        },
        mass: b.mass,
        friction: b.friction,
        vehicle_surface: match b.vehicle_surface {
            graphon_physics::VehicleSurface::Generic => GesVehicleSurface::Generic,
            graphon_physics::VehicleSurface::Asphalt => GesVehicleSurface::Asphalt,
            graphon_physics::VehicleSurface::WetAsphalt => GesVehicleSurface::WetAsphalt,
            graphon_physics::VehicleSurface::Dirt => GesVehicleSurface::Dirt,
            graphon_physics::VehicleSurface::Gravel => GesVehicleSurface::Gravel,
            graphon_physics::VehicleSurface::Grass => GesVehicleSurface::Grass,
            graphon_physics::VehicleSurface::Ice => GesVehicleSurface::Ice,
        },
        vehicle_grip_longitudinal: b.vehicle_grip_longitudinal,
        vehicle_grip_lateral: b.vehicle_grip_lateral,
        restitution: b.restitution,
        size: b.size,
        sensor: b.sensor,
    }
}

/// Конверсия файлового зеркала физики в параметры симуляции (этап 22).
pub(crate) fn physics_to_body(g: GesPhysics) -> graphon_physics::BodyParams {
    use graphon_physics::{BodyKind, BodyParams, ColliderKind};
    BodyParams {
        kind: match g.body {
            GesBodyKind::Static => BodyKind::Static,
            GesBodyKind::Dynamic => BodyKind::Dynamic,
            GesBodyKind::Kinematic => BodyKind::Kinematic,
        },
        collider: match g.collider {
            GesColliderKind::Box => ColliderKind::Box,
            GesColliderKind::Sphere => ColliderKind::Sphere,
            GesColliderKind::Capsule => ColliderKind::Capsule,
            GesColliderKind::Cylinder => ColliderKind::Cylinder,
            GesColliderKind::Cone => ColliderKind::Cone,
            GesColliderKind::Hull => ColliderKind::Hull,
            GesColliderKind::Mesh => ColliderKind::Mesh,
        },
        mass: g.mass,
        friction: g.friction,
        vehicle_surface: match g.vehicle_surface {
            GesVehicleSurface::Generic => graphon_physics::VehicleSurface::Generic,
            GesVehicleSurface::Asphalt => graphon_physics::VehicleSurface::Asphalt,
            GesVehicleSurface::WetAsphalt => graphon_physics::VehicleSurface::WetAsphalt,
            GesVehicleSurface::Dirt => graphon_physics::VehicleSurface::Dirt,
            GesVehicleSurface::Gravel => graphon_physics::VehicleSurface::Gravel,
            GesVehicleSurface::Grass => graphon_physics::VehicleSurface::Grass,
            GesVehicleSurface::Ice => graphon_physics::VehicleSurface::Ice,
        },
        vehicle_grip_longitudinal: g.vehicle_grip_longitudinal,
        vehicle_grip_lateral: g.vehicle_grip_lateral,
        restitution: g.restitution,
        size: g.size,
        // Слой живёт на ноде (ПР2), не в payload physics: start_play
        // ставит его из `o.layer` поверх этих параметров.
        collision_layer: 0,
        sensor: g.sensor,
    }
}

/// Авторская запись камеры мира (этап 21 → 35a): TRS-декомпозиция
/// ЛОКАЛЬНОГО трансформа (иерархия: сохраняется относительная поза,
/// мировую докомпонирует recompute_hierarchy).
pub(crate) fn author_camera(c: &crate::world::CameraNode) -> SceneCameraNode {
    let (pos, rot, _) = decompose_trs(c.local);
    SceneCameraNode {
        id: c.id,
        name: c.name.clone(),
        tags: c.tags.clone(),
        parent: c.parent.filter(|p| *p != c.id),
        pos: [pos.x, pos.y, pos.z],
        rot_x: rot.x,
        rot_y: rot.y,
        rot_z: rot.z,
        fov: c.fov,
        near: c.near,
        far: c.far,
        fly: c.fly,
        speed: c.speed,
        sensitivity: c.sensitivity,
        projection: c.projection,
        post_stack: c.post_stack.clone(),
        ortho_size: c.ortho_size,
        active: c.active,
        behavior_graph: Vec::new(), // uid → путь дописывает from_world (нужен world)
        script_params: c.script_params.clone(),
        canvas: c.canvas.clone(),
    }
}

/// Авторская запись камеры с дополнениями, требующими весь мир (35b):
/// обратный поиск rel-пути назначенного .geb по uid.
pub(crate) fn author_camera_with_world(world: &World, idx: usize) -> Option<SceneCameraNode> {
    let c = world.cameras.get(idx)?;
    let mut scene = author_camera(c);
    scene.behavior_graph = behavior_keys_of(world, &c.behavior_graph);
    Some(scene)
}

/// Авторская запись пост-вольюма (локальный пост): local разбирается в TRS,
/// масштаб = полные размеры бокса.
pub(crate) fn author_post_volume(world: &World, idx: usize) -> Option<ScenePostVolume> {
    let v = world.post_volumes.get(idx)?;
    let (pos, rot, scale) = decompose_trs(v.local);
    Some(ScenePostVolume {
        shape: v.shape,
        profile: v.profile.clone(),
        id: v.id,
        name: v.name.clone(),
        tags: v.tags.clone(),
        parent: v.parent.filter(|p| *p != v.id),
        pos: [pos.x, pos.y, pos.z],
        rot_x: rot.x,
        rot_y: rot.y,
        rot_z: rot.z,
        scale: [scale.x, scale.y, scale.z],
        unbound: v.unbound,
        priority: trim_zero(v.priority),
        blend_radius: trim_zero(v.blend_radius),
        blend_weight: trim_zero(v.blend_weight),
        settings: v.overrides.clone(),
    })
}

/// Авторская запись туманного объёма (сфера-лист): local → TRS (масштаб
/// единичный, в файле не живёт).
pub(crate) fn author_fog_volume(world: &World, idx: usize) -> Option<SceneFogVolume> {
    let v = world.fog_volume_nodes.get(idx)?;
    let (pos, rot, scale) = decompose_trs(v.local);
    Some(SceneFogVolume {
        scale: scale.to_array(),
        medium: v.medium.clone(),
        id: v.id,
        name: v.name.clone(),
        tags: v.tags.clone(),
        parent: v.parent.filter(|p| *p != v.id),
        pos: [pos.x, pos.y, pos.z],
        rot_x: rot.x,
        rot_y: rot.y,
        rot_z: rot.z,
        radius: v.radius,
        shape: match v.shape {
            graphon_render::snapshot::VolumeShape::Sphere => "sphere".to_string(),
            graphon_render::snapshot::VolumeShape::Box => "box".to_string(),
        },
        box_half_extents: v.half_extents.to_array(),
        tint: v.tint,
        density: v.density,
        shader: v.shader_rel.clone(),
        texture: v.texture.clone(),
        atlas: v.atlas,
        steps: v.steps,
        shadow_steps: v.shadow_steps,
        shadow_distance: v.shadow_distance,
    })
}

/// Авторская запись reflection-пробы: local разбирается в TRS, масштаб
/// не используется (сфера).
pub(crate) fn author_reflection_probe(
    world: &World,
    idx: usize,
) -> Option<SceneReflectionProbeNode> {
    let v = world.reflection_probe_nodes.get(idx)?;
    let (pos, rot, _scale) = decompose_trs(v.local);
    Some(SceneReflectionProbeNode {
        id: v.id,
        name: v.name.clone(),
        tags: v.tags.clone(),
        parent: v.parent.filter(|p| *p != v.id),
        pos: [pos.x, pos.y, pos.z],
        rot_x: rot.x,
        rot_y: rot.y,
        rot_z: rot.z,
        radius: v.radius,
        blend_distance: v.blend_distance,
        intensity: v.intensity,
        shape: match v.shape {
            graphon_render::snapshot::ProbeShape::Box => "box".to_string(),
            graphon_render::snapshot::ProbeShape::Sphere => "sphere".to_string(),
        },
        box_half_extents: v.box_half_extents.to_array(),
        box_offset: v.box_offset.to_array(),
        box_projection: v.box_projection,
        importance: v.importance,
        mode: match v.mode {
            crate::world::ProbeMode::Baked => "baked".to_string(),
            crate::world::ProbeMode::Custom => "custom".to_string(),
            crate::world::ProbeMode::Realtime => "realtime".to_string(),
        },
        baked_rel: v.baked_rel.clone(),
    })
}

impl SceneMaterial {
    /// Материал рендера из авторской записи. normal/MR резолвятся в
    /// data-библиотеке (44b), альбедо/emissive — в цветной. Слота нет —
    /// слой 0 («нет текстуры»); путь есть, а файла нет — слой «потерян»
    /// (маджента-шахматка).
    pub(crate) fn to_material(
        &self,
        textures: &TextureLibrary,
        textures_data: &TextureLibrary,
    ) -> MaterialSnapshot {
        let slot = |tex: Option<&str>, lib: &TextureLibrary| match tex {
            None => 0,
            Some(name) => lib
                .id_of(name)
                .unwrap_or(graphon_render::textures::MISSING_TEXTURE_LAYER),
        };
        MaterialSnapshot {
            albedo: vec3(self.albedo[0], self.albedo[1], self.albedo[2]),
            roughness: self.roughness,
            metalness: self.metalness,
            emissive_intensity: self.emissive,
            checker: self.checker,
            transmission: self.transmission,
            sss_gain: self.sss_gain,
            ior: self.ior,
            glass_depth: self.glass_depth,
            cull: self.cull,
            texture: slot(self.texture.as_deref(), textures),
            texture_normal: slot(self.texture_normal.as_deref(), textures_data),
            texture_mr: slot(self.texture_mr.as_deref(), textures_data),
            texture_emissive: slot(self.texture_emissive.as_deref(), textures),
            texture_height: slot(self.texture_height.as_deref(), textures_data),
            tess: self.tess,
            alpha_cutoff: self.alpha_cutoff,
            forward: self.forward,
            alpha_hashed: self.alpha_hashed,
            fade_distance: self.fade_distance,
            // Шейдер-граф (SG5): в снимке всегда 0 — uid досматривает
            // сборщик мира (load.rs) и спавн префабов по пути из файла.
            shader: 0,
            sg_params_key: 0,
            sg_statics_key: 0,
            material_asset: 0,
            base_pass: true,
        }
    }
}
