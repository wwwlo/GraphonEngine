//! Тесты resources (этап R2: механический вынос из resources.rs без изменения логики).
use super::*;

/// Explicit hardware validation for the two runtime material formats.
#[test]
#[ignore = "requires a hardware GPU"]
fn material_texture_native_gpu_copy_and_upload_smoke() {
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .expect("hardware GPU adapter");
    let adapter_info = adapter.get_info();
    assert_ne!(
        adapter_info.device_type,
        wgpu::DeviceType::Cpu,
        "software adapter cannot prove hardware texture migration"
    );
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("material texture migration smoke"),
        ..Default::default()
    }))
    .expect("texture smoke device");

    for format in [
        wgpu::TextureFormat::Rgba8UnormSrgb,
        wgpu::TextureFormat::Rgba8Unorm,
    ] {
        let make_texture = |layers| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some("material texture smoke"),
                size: wgpu::Extent3d {
                    width: 8,
                    height: 8,
                    depth_or_array_layers: layers,
                },
                mip_level_count: 4,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };
        let source = make_texture(2);
        let destination = make_texture(4);
        for mip in 0..4 {
            let side = 8 >> mip;
            let pixels = vec![40 + mip as u8; (side * side * 4) as usize];
            let written =
                FrameResources::write_layer_level(&queue, &source, 1, mip, side, side, &pixels);
            assert_eq!(written, pixels.len() as u64);
        }
        // Flush source uploads before migrating all mip levels to the larger pool.
        queue.submit([]);
        let mut encoder = device.create_command_encoder(&Default::default());
        for mip in 0..4 {
            encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &source,
                    mip_level: mip,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: &destination,
                    mip_level: mip,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::Extent3d {
                    width: 8 >> mip,
                    height: 8 >> mip,
                    depth_or_array_layers: 2,
                },
            );
        }
        queue.submit([encoder.finish()]);

        // Read the smallest 1x1 mip of layer 1. GPU copy must preserve bytes
        // exactly; the readback staging buffer follows copy-to-buffer alignment.
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("material migration mip readback"),
            size: 256,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &destination,
                mip_level: 3,
                origin: wgpu::Origin3d { x: 0, y: 0, z: 1 },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: Some(1),
                },
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([encoder.finish()]);
        let (sender, receiver) = std::sync::mpsc::channel();
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                sender.send(result).expect("readback channel");
            });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("GPU poll");
        receiver
            .recv()
            .expect("map callback")
            .expect("readback mapping");
        let mapped = readback.slice(..).get_mapped_range().expect("mapped view");
        assert_eq!(
            &mapped[..4],
            &[43u8; 4],
            "{format:?} GPU migration corrupted"
        );
        drop(mapped);
        readback.unmap();
    }
}

#[test]
fn shadow_eligibility_counts_all_grass_and_skips_sg_and_disabled() {
    let source = crate::snapshot::InstanceSnapshot {
        mesh: crate::mesh::MeshId::BLADE,
        model: glam::Mat4::IDENTITY,
        prev_model: glam::Mat4::IDENTITY,
        material: crate::snapshot::MaterialSnapshot::default(),
        transparent: false,
        cast_shadows: true,
        skin_base: 0,
        section: u32::MAX,
        sectioned: false,
        object_id: 0,
        lod_override: None,
        lod_fade: 0.,
        morph_weights: Vec::new(),
        refl_probe: 0,
    };
    let mut instances = vec![source.clone(); 30_000];
    let mut sg = source.clone();
    sg.material.shader = 17;
    instances.push(sg);
    let mut disabled = source.clone();
    disabled.cast_shadows = false;
    instances.push(disabled);
    let mut pass_only = source.clone();
    pass_only.material.base_pass = false;
    instances.push(pass_only);
    let mut unknown_mesh = source;
    unknown_mesh.mesh = crate::mesh::MeshId(9000);
    instances.push(unknown_mesh);

    // Every mesh receives one whole-mesh slot; BLADE is MeshId(6).
    let section_bases: Vec<u32> = (0..=7).collect();
    let counts = shadow_caster_counts(&instances, &section_bases);
    assert_eq!(counts.len(), 7);
    assert_eq!(counts.iter().sum::<u32>(), 30_000);
    assert_eq!(counts[6], 30_000);
    assert_eq!(
        shadow_live_pairs(&section_bases, &counts),
        vec![(6, vec![0])]
    );
    let (prefix, binding) = shadow_list_prefix(&counts);
    assert_eq!(prefix[7], 30_016);
    assert_eq!(binding, 30_016);
}

/// Camera movement and transform-only journals cannot rebuild the
/// allocation population. Mesh/material/caster changes update only affected
/// slots; missing/dropped journals force a safe full rebuild.
#[test]
fn shadow_capacity_cache_tracks_dirty_instances_and_revision_gaps() {
    use crate::snapshot::{InstanceChange, InstanceChangeBatch};
    let template = crate::snapshot::InstanceSnapshot {
        mesh: crate::mesh::MeshId(0),
        model: glam::Mat4::IDENTITY,
        prev_model: glam::Mat4::IDENTITY,
        material: crate::snapshot::MaterialSnapshot::default(),
        transparent: false,
        cast_shadows: true,
        skin_base: 0,
        section: u32::MAX,
        sectioned: false,
        object_id: 1,
        lod_override: None,
        lod_fade: 0.,
        morph_weights: Vec::new(),
        refl_probe: 0,
    };
    let mut objects = vec![template.clone(), template];
    objects[1].object_id = 2;
    let section_bases = [0, 1, 2];
    let mut cache = ShadowCasterCountsCache::default();
    let batch = |revision, index, flags| InstanceChangeBatch {
        revision,
        events: vec![InstanceChange {
            index,
            object_id: (index + 1) as u64,
            flags,
        }]
        .into(),
    };
    assert_eq!(
        cache.update(
            &objects,
            &section_bases,
            Some(&batch(1, 0, InstanceChange::CREATED))
        ),
        &[2, 0]
    );
    // No dirty objects at revision 2: the already allocated GPU lists stand.
    assert_eq!(
        cache.update(
            &objects,
            &section_bases,
            Some(&batch(2, 0, InstanceChange::TRANSFORM))
        ),
        &[2, 0]
    );
    objects[1].material.shader = 9;
    assert_eq!(
        cache.update(
            &objects,
            &section_bases,
            Some(&batch(3, 1, InstanceChange::MATERIAL))
        ),
        &[1, 0]
    );
    objects[0].mesh = crate::mesh::MeshId(1);
    assert_eq!(
        cache.update(
            &objects,
            &section_bases,
            Some(&batch(4, 0, InstanceChange::MESH))
        ),
        &[0, 1]
    );
    objects[1].material.shader = 0;
    // A dropped revision causes full reconstruction, not stale capacities.
    assert_eq!(
        cache.update(
            &objects,
            &section_bases,
            Some(&batch(6, 1, InstanceChange::MATERIAL))
        ),
        &[1, 1]
    );
    let changed_layout = [0, 2, 3];
    assert_eq!(
        cache.update(
            &objects,
            &changed_layout,
            Some(&batch(7, 0, InstanceChange::TRANSFORM))
        ),
        &[0, 1, 1]
    );
    assert_eq!(cache.update(&objects, &changed_layout, None), &[0, 1, 1]);
}

/// Stable canonical PBR scene changes must not require per-frame CPU
/// bucket traversal or rebuild the per-mesh GPU indirect allocation bounds.
#[test]
fn pbr_slot_population_tracks_gpu_lod_capacities_incrementally() {
    use crate::snapshot::{InstanceChange, InstanceChangeBatch};
    let template = crate::snapshot::InstanceSnapshot {
        mesh: crate::mesh::MeshId(0),
        model: glam::Mat4::IDENTITY,
        prev_model: glam::Mat4::IDENTITY,
        material: crate::snapshot::MaterialSnapshot::default(),
        transparent: false,
        cast_shadows: true,
        skin_base: 0,
        section: u32::MAX,
        sectioned: false,
        object_id: 1,
        lod_override: None,
        lod_fade: 0.,
        morph_weights: Vec::new(),
        refl_probe: 0,
    };
    let mut objects = vec![template.clone(), template.clone(), template];
    objects[1].object_id = 2;
    objects[1].mesh = crate::mesh::MeshId(1);
    objects[1].material.forward = true;
    objects[2].object_id = 3;
    objects[2].material.shader = 17;
    let mut cache = PbrSlotPopulationCache::default();
    let batch = |revision, index, flags| InstanceChangeBatch {
        revision,
        events: vec![InstanceChange {
            index,
            object_id: (index + 1) as u64,
            flags,
        }]
        .into(),
    };
    cache.update(&objects, 2, Some(&batch(1, 0, InstanceChange::CREATED)));
    assert_eq!(cache.counts(), &[1, 0, 0, 0, 0, 1]);
    assert!(!cache.is_canonical_pbr_only());
    cache.update(&objects, 2, Some(&batch(2, 0, InstanceChange::TRANSFORM)));
    assert_eq!(cache.counts(), &[1, 0, 0, 0, 0, 1]);
    objects[2].material.shader = 0;
    cache.update(&objects, 2, Some(&batch(3, 2, InstanceChange::MATERIAL)));
    assert_eq!(cache.counts(), &[2, 0, 0, 0, 0, 1]);
    assert!(cache.is_canonical_pbr_only());
    objects[1].transparent = true;
    cache.update(&objects, 2, Some(&batch(4, 1, InstanceChange::MATERIAL)));
    assert_eq!(cache.counts(), &[2, 0, 0, 1, 0, 0]);
    assert!(!cache.is_canonical_pbr_only());
    cache.update(&objects, 3, Some(&batch(5, 0, InstanceChange::TRANSFORM)));
    assert_eq!(cache.counts(), &[2, 0, 0, 0, 1, 0, 0, 0, 0]);
    cache.update(&objects, 3, None);
    assert_eq!(cache.counts(), &[2, 0, 0, 0, 1, 0, 0, 0, 0]);
}

/// Caster counts above 128 must never overflow their GPU list and
/// dynamic storage offsets must be 256-byte aligned for every volume.
#[test]
fn shadow_cull_layout_slots_are_unique() {
    let mesh_count = 3u64;
    let total_slots = 104u64;
    let mut counts = vec![0u32; total_slots as usize];
    counts[0] = 30_000;
    counts[5] = 251;
    counts[103] = 1;
    let (prefix, binding_words) = shadow_list_prefix(&counts);
    let stride = u64::from(*prefix.last().unwrap());
    assert_eq!(prefix[1], 30_016, "30k casters round up to 256B");
    let size_words = shadow_cull_buffer_size(mesh_count, total_slots, stride, binding_words) / 4;
    let mut seen = std::collections::HashSet::new();
    for v in 0..MAX_SHADOW_VOLUMES {
        for slot in 0..total_slots {
            let args = shadow_args_slot(v, slot, mesh_count, total_slots);
            let list = shadow_list_slot(v, slot, mesh_count, total_slots, &prefix);
            let count = u64::from(counts[slot as usize]);
            assert!(args + CULL_ARGS_STRIDE <= shadow_list_base(mesh_count, total_slots));
            assert!(
                list + binding_words <= size_words,
                "dynamic binding extends past buffer"
            );
            assert_eq!(list * 4 % UNIFORM_SLOT_BYTES, 0);
            assert!(seen.insert(("args", args)));
            if count > 0 {
                assert!(list + count <= size_words);
                assert!(seen.insert(("list", list)), "overlapping populated slot");
            }
        }
    }
}

/// Dense grass fields are sized by actual casters, not by slots x 128
/// (which wastes VRAM when a mesh library contains many empty sections).
#[test]
fn shadow_caster_lists_scale_with_population_not_mesh_slot_count() {
    let mut counts = vec![0u32; 1100];
    counts[1099] = 30_000;
    let (prefix, bind_words) = shadow_list_prefix(&counts);
    let stride = *prefix.last().unwrap() as u64;
    assert_eq!(stride, 30_016);
    assert_eq!(bind_words, 30_016);
    assert!(stride < 1100 * SHADOW_LIST_CAP);
    let size = shadow_cull_buffer_size(8, 1100, stride, bind_words);
    let last = shadow_list_bytes(MAX_SHADOW_VOLUMES - 1, 1099, 8, 1100, &prefix) as u64;
    assert!(last + bind_words * 4 <= size);
    let mut empty = vec![0u32; 1100];
    empty[0] = 1;
    let (prefix2, bind_words2) = shadow_list_prefix(&empty);
    assert_eq!(prefix2[1], 64);
    assert_eq!(bind_words2, SHADOW_LIST_CAP);
}

/// Keep every section when crossing the historical initial 1024-slot budget.
#[test]
fn shadow_section_bases_preserve_slots_above_initial_capacity() {
    let requests = (0..9).map(|_| shadow_mesh_slots(MAX_SHADOW_SECTIONS_PER_MESH));
    let (bases, total) = shadow_section_bases(requests);
    assert_eq!(total, 9 * (MAX_SHADOW_SECTIONS_PER_MESH as u32 + 1));
    assert!(total as u64 > INITIAL_SHADOW_SLOT_CAPACITY);
    assert_eq!(bases.len(), 10);
    assert_eq!(bases[9], total);
    let counts = vec![1u32; total as usize];
    let (prefix, bind_words) = shadow_list_prefix(&counts);
    let stride = u64::from(*prefix.last().unwrap());
    let size = shadow_cull_buffer_size(9, total as u64, stride, bind_words);
    for v in 0..MAX_SHADOW_VOLUMES {
        let last = shadow_list_bytes(v, total as u64 - 1, 9, total as u64, &prefix) as u64;
        assert!(last + bind_words * 4 <= size);
        let args = shadow_args_bytes(v, total as u64 - 1, 9, total as u64);
        assert!(args + CULL_ARGS_STRIDE * 4 <= size);
    }
}

#[test]
fn shadow_section_bases_cross_initial_capacity_without_gaps() {
    for count in [1024u64, 1025] {
        let (bases, total) = shadow_section_bases(std::iter::repeat_n(1, count as usize));
        assert_eq!(total as u64, count);
        assert_eq!(bases.len(), count as usize + 1);
        assert!(bases.windows(2).all(|w| w[1] == w[0] + 1));
        let counts = vec![1u32; count as usize];
        let (prefix, bind_words) = shadow_list_prefix(&counts);
        let stride = u64::from(*prefix.last().unwrap());
        let size = shadow_cull_buffer_size(count, count, stride, bind_words);
        let list = shadow_list_bytes(0, count - 1, count, count, &prefix) as u64;
        assert!(list + bind_words * 4 <= size);
    }
}

#[cfg(test)]
mod sg_user_texture_tests {
    use super::*;
    use crate::shader_graph::SgResourceClass;

    fn user_tex(name: &str, texture: &str) -> crate::shader_graph::SgResource {
        crate::shader_graph::SgResource {
            name: name.into(),
            class: SgResourceClass::SampledTexture,
            ty: "texture_2d<f32>".into(),
            group: 1,
            binding: 0,
            min_size: 0,
            values: Vec::new(),
            texture: texture.into(),
            imported: false,
        }
    }

    /// Сбор назначений: только у SampledTexture с непустым `texture`,
    /// без дублей, из light и compute-стека вместе.
    #[test]
    fn user_texture_names_collect_unique() {
        let mut light = crate::shader_graph::ShaderGraph::new_surface("light");
        light.resources = vec![
            user_tex("noise", "assets/tex/noise.png"),
            user_tex("mask", "assets/tex/mask.png"),
            // Дубль назначения — второй раз не собирается.
            user_tex("noise2", "assets/tex/noise.png"),
            // Пустое назначение и движковый ресурс не собираются.
            user_tex("stub", ""),
        ];
        let mut compute = crate::shader_graph::ShaderGraph::new_surface("compute");
        compute.resources = vec![user_tex("mask", "assets/tex/mask.png")];
        let graphs = [&light, &compute];
        assert_eq!(
            FrameResources::user_texture_names(&graphs),
            vec![
                "assets/tex/noise.png".to_string(),
                "assets/tex/mask.png".to_string(),
            ]
        );
        assert!(FrameResources::user_texture_names(&[]).is_empty());
    }
}

/// Теневой SG-шаблон (sg_shadow.wgsl): каждый объявленный биндинг есть в
/// соответствующем лейауте (обратное не требуется — пресеты сэмплеров
/// декларирует кодоген). Ловит рассинхрон нумерации после правок лейаута.
#[test]
fn sg_shadow_template_bindings_match_layouts() {
    let resolved = super::resolve_imports(crate::shader_graph::SG_SHADOW_WGSL);
    let (src, _, _) = super::native_material_shader::lower_material(
        &resolved,
        super::NativeMaterialPass::Shadow,
        Some(16),
        true,
        2,
    )
    .unwrap();
    // Парсинг без regex-зависимости: строки вида `@group(g) @binding(b)`.
    let mut declared: std::collections::HashSet<(u32, u32)> = std::collections::HashSet::new();
    for line in src.lines() {
        let Some(gpos) = line.find("@group(") else {
            continue;
        };
        let Some(bpos) = line.find("@binding(") else {
            continue;
        };
        let g: u32 = line[gpos + 7..]
            .split(')')
            .next()
            .unwrap()
            .parse()
            .expect("номер группы");
        let b: u32 = line[bpos + 9..]
            .split(')')
            .next()
            .unwrap()
            .parse()
            .expect("номер биндинга");
        declared.insert((g, b));
    }
    let g0: std::collections::HashSet<u32> = super::bgl_specs::bgl_shadow_sg_vp_entries()
        .iter()
        .map(|e| e.binding)
        .collect();
    let g1: std::collections::HashSet<u32> = super::bgl_specs::bgl_shadow_sg_geom_entries()
        .iter()
        .map(|e| e.binding)
        .collect();
    for (group, binding) in &declared {
        let layout = match group {
            0 => &g0,
            1 => &g1,
            g => panic!("sg_shadow.wgsl объявляет неизвестную группу {g}"),
        };
        assert!(
            layout.contains(binding),
            "sg_shadow.wgsl: g{group} b{binding} нет в лейауте",
        );
    }
    // Обязательный минимум, без которого шаблон мёртв. g0b0 (frame) и
    // g0b5 (post) шаблон не объявляет — их даёт common.wgsl.
    for b in [1, 16, 17, 6, 7] {
        assert!(
            declared.contains(&(0, b)),
            "sg_shadow.wgsl не объявляет g0b{b}"
        );
    }
    // g1b3 (sg_params) чистый шаблон не объявляет — декларацию добавляет
    // кодоген; g1b0/b1/b2 — база geometry_sg.
    for b in [0, 1, 2] {
        assert!(
            declared.contains(&(1, b)),
            "sg_shadow.wgsl не объявляет g1b{b}"
        );
    }
}

/// Регион теневых граф-списков: слоты лежат в буфере за граф-регионом,
/// 256Б-выровнены (динамические offset'ы биндинга cull) и не пересекаются
/// с граф-слотами; страницы параметров теней — за compute-стеком.
#[test]
fn shadow_graph_region_layout() {
    let mesh_count = 7u64;
    let base = cull_shadow_graph_words_base(
        mesh_count,
        crate::snapshot::INITIAL_INSTANCE_CAPACITY as u64,
    );
    let size_words = cull_buffer_size(
        mesh_count,
        crate::snapshot::INITIAL_INSTANCE_CAPACITY as u64,
    ) / 4;
    for slot in 0..MAX_SHADOW_GRAPH_DRAWS as u64 {
        let off = cull_shadow_graph_slot_bytes(
            mesh_count,
            slot as usize,
            crate::snapshot::INITIAL_INSTANCE_CAPACITY as u64,
        ) as u64
            / 4;
        assert!(off >= base, "теневой слот {slot} до базы региона");
        assert!(
            off + GRAPH_SLOT_ENTRIES <= size_words,
            "теневой слот {slot} за границей буфера"
        );
        assert_eq!(off * 4 % 256, 0, "выравнивание слота {slot}");
    }
    // Граф-регион не залезает в теневой.
    assert!(
        cull_graph_words_base(
            mesh_count,
            crate::snapshot::INITIAL_INSTANCE_CAPACITY as u64
        ) + MAX_GRAPH_DRAWS as u64 * GRAPH_SLOT_ENTRIES
            <= base,
        "граф-слоты пересекают теневой регион"
    );
    assert_eq!(
        SG_SHADOW_PARAM_BASE + MAX_SHADOW_GRAPH_DRAWS,
        SG_PARTICLE_PARAM_BASE,
        "particle-страницы начинаются сразу после теневых"
    );
    assert_eq!(
        SG_PARTICLE_PARAM_BASE + crate::snapshot::MAX_PARTICLE_SYSTEMS,
        SG_MATERIAL_PASS_PARAM_BASE,
        "MaterialPass-страницы начинаются сразу после particle"
    );
    assert_eq!(
        SG_MATERIAL_PASS_PARAM_BASE + MAX_MATERIAL_PASS_DRAWS,
        SG_PARAMS_PAGES,
        "MaterialPass-страницы должны умещаться в буфере параметров"
    );
}

/// Динамический binding b1 охватывает один graph-слот и помещается даже в
/// последнем слоте теневого региона. Прежнее окно 64 КиБ ломалось с слота 65.
#[test]
fn shadow_sg_cull_binding_fits_tail_slots() {
    let mesh_count = 7u64;
    let size = cull_buffer_size(
        mesh_count,
        crate::snapshot::INITIAL_INSTANCE_CAPACITY as u64,
    );
    assert_eq!(GRAPH_SLOT_BYTES, GRAPH_SLOT_ENTRIES * 4);
    for slot in [0usize, 63, 64, 65, 127] {
        let offset = cull_shadow_graph_slot_bytes(
            mesh_count,
            slot,
            crate::snapshot::INITIAL_INSTANCE_CAPACITY as u64,
        ) as u64;
        assert!(
            offset + GRAPH_SLOT_BYTES <= size,
            "слот {slot}: binding за концом буфера"
        );
    }
    let old_window = crate::snapshot::INITIAL_INSTANCE_CAPACITY as u64 * 4;
    let offset64 = cull_shadow_graph_slot_bytes(
        mesh_count,
        64,
        crate::snapshot::INITIAL_INSTANCE_CAPACITY as u64,
    ) as u64;
    let offset65 = cull_shadow_graph_slot_bytes(
        mesh_count,
        65,
        crate::snapshot::INITIAL_INSTANCE_CAPACITY as u64,
    ) as u64;
    // Регион MaterialPass добавил хвост: прежнее 64-КиБ окно и его сосед
    // теперь помещаются, но биндинг по-прежнему не должен выходить за буфер.
    assert!(offset64 + old_window <= size);
    assert!(offset65 + old_window <= size);

    let groups = include_str!("groups.rs");
    let start = groups
        .find("fn build_shadow_geometry_sg_group")
        .expect("shadow SG group");
    let body = &groups[start..];
    let end = body.find("\n    pub").expect("следующая функция");
    assert!(
        body[..end].contains("size: BufferSize::new(GRAPH_SLOT_BYTES)"),
        "теневой SG b1 обязан биндить ровно один graph-слот"
    );
}

/// Страж от случайного удаления отсечения SG из теневого траверса: без
/// него SG-инстансы рисовались бы И indirect-списками, И CPU-бакетами.
/// Флаг — params5.w (строго SG), НЕ params2.z: тот взводится и у
/// секционированных не-SG (41c), которые в тенях кастуют списками — отсев
/// по params2.z лишал бы их теней (бакеты собирает только is_sg).
#[test]
fn cs_shadow_cull_excludes_sg_instances() {
    let src = include_str!("../../../../shaders/shadow_cull.wgsl");
    assert!(
        src.contains("inst.params5.w > 0.5"),
        "cs_shadow_cull должен отсекать SG-инстансы (params5.w) от двойного дро"
    );
    assert!(
        !src.contains("inst.params2.z > 0.5"),
        "отсев по params2.z лишает теней секционированные не-SG меши (41c)"
    );
}

/// Э3: альфа среза в обоих теневых фрагментах сэмплится НЕЯВНЫМ LOD (мип
/// по футпринту UV, McGuire/Green) — страж против регресса к фиксированному
/// LOD 0 (пиксельная пыль дальней листвы в тенях).
/// Э3+: сэмпл явным вычисленным LOD — max(естественный, ALPHA_CUT_MIP_FLOOR)
/// при hashed (пол гасит микродеталь альфы вблизи, паритет main-view),
/// естественный LOD (0.0-поле) при стохастической ветке — покрытие дальней
/// листвы там держит неявная мип-цепочка.
#[test]
fn shadow_alpha_sampling_is_mipmapped() {
    for (path, src) in [
        (
            "shadow.wgsl",
            include_str!("../../../../shaders/shadow.wgsl"),
        ),
        ("sg_shadow.wgsl", crate::shader_graph::SG_SHADOW_WGSL),
    ] {
        assert!(
            src.contains("alpha_cut_lod("),
            "{path}: альфа среза обязана идти через alpha_cut_lod (пол LOD при hashed, паритет main-view)"
        );
        assert!(
            !src.contains("textureSampleLevel(material_tex, material_sampler, in.uv, layer, 0.0)"),
            "{path}: регресс к фиксированному LOD 0 у альфы среза"
        );
    }
}

/// Alpha LOD floor (hashed): все пять дефолтных тел среза (view: mesh.wgsl,
/// mesh_forward.wgsl, mesh_forward_fill.wgsl; тени: shadow.wgsl,
/// sg_shadow.wgsl) берут альфу среза через alpha_cut_lod при params6.y —
/// иначе сглаживание альфы при магнификации разойдётся между видом и
/// тенью (силуэт тени против силуэта вида). Хелпер живёт в alpha_hash.wgsl
/// (модуль без биндингов — безопасен для всех пяти импортов).
#[test]
fn alpha_cut_lod_floor_all_cut_sites() {
    let hash = include_str!("../../../../shaders/alpha_hash.wgsl");
    assert!(
        hash.contains("ALPHA_CUT_MIP_FLOOR") && hash.contains("fn alpha_cut_lod("),
        "alpha_hash.wgsl: хелпер пола LOD альфы среза"
    );
    for (path, src) in [
        ("mesh.wgsl", crate::shader_graph::MESH_WGSL),
        ("mesh_forward.wgsl", crate::shader_graph::MESH_FORWARD_WGSL),
        (
            "mesh_forward_fill.wgsl",
            crate::shader_graph::MESH_FORWARD_FILL_WGSL,
        ),
        (
            "shadow.wgsl",
            include_str!("../../../../shaders/shadow.wgsl"),
        ),
        ("sg_shadow.wgsl", crate::shader_graph::SG_SHADOW_WGSL),
    ] {
        assert!(
            src.contains("alpha_cut_lod("),
            "{path}: альфа среза hashed обязана сэмплиться через alpha_cut_lod (паритет сглаживания вид↔тень)"
        );
    }
}

/// Э1 (v2 forward_lit): силуэт тени hashed-материала обязан совпадать с
/// силуэтом вида — оба теневых фрагмента при params6.y > 0.5 режут альфу
/// той же функцией hashed_alpha_keep от мировой позиции (main-view —
/// mesh.wgsl (deferred) и mesh_forward.wgsl/mesh_forward_fill.wgsl
/// (forward)). Иначе силуэты расходятся (тень «не совпадает» с вырезанным
/// контуром листвы).
#[test]
fn shadow_alpha_cut_matches_view_hashed() {
    for (path, src) in [
        (
            "shadow.wgsl",
            include_str!("../../../../shaders/shadow.wgsl"),
        ),
        ("sg_shadow.wgsl", crate::shader_graph::SG_SHADOW_WGSL),
    ] {
        assert!(
            src.contains("hashed_alpha_keep(") || src.contains("guide_alpha_keep("),
            "{path}: hashed-режим обязан резать альфу hashed_alpha_keep (паритет с main-view)"
        );
        assert!(
            src.contains("params6.y > 0.5"),
            "{path}: гейт hashed-режима среза по params6.y (alpha_mode)"
        );
    }
}

/// Deferred-путь (mesh.wgsl): hashed-режим альфа-среза действует и в GBuffer
/// (режим материала живёт на обоих рендер-путях — раньше deferred резал
/// только жёстким порогом, силуэт вида расходился с уже hashed-тенями).
/// Дисциплина dpdx/TBN: вызов среза сидит ПОСЛЕ %SG_END% (все производные
/// выше). Срез живёт в общем хелпере alpha_cut — им зовут fs_gbuffer и
/// fs_prepass (Z-prepass), силуэты gbuffer и prepass обязаны совпадать
/// бит-в-бит.
#[test]
fn mesh_gbuffer_alpha_cut_is_hashed() {
    let src = crate::shader_graph::MESH_WGSL;
    let helper = src.find("fn alpha_cut(").expect("хелпер alpha_cut есть");
    let helper_src = &src[helper..];
    let helper_end = helper_src.find("\n}\n").expect("тело хелпера есть");
    assert!(
        helper_src[..helper_end].contains("guide_alpha_keep("),
        "mesh.wgsl: срез альфы обязан резать hashed_alpha_keep (паритет с forward/тенями)"
    );
    assert!(
        helper_src[..helper_end].contains("params6.y > 0.5"),
        "mesh.wgsl: гейт hashed-режима среза по params6.y (alpha_mode)"
    );
    let call = src
        .find("alpha_cut(object, coverage, in.world)")
        .expect("вызов среза в fs_gbuffer (с mesh blend фейдом)");
    let end = src.find("%SG_END%").expect("маркер эпилога есть");
    assert!(
        call > end,
        "mesh.wgsl: вызов среза альфы обязан идти после %SG_END% (dpdx/TBN эпилога — до discard, uniform control flow)"
    );
}

/// Vertex paint (П4) в теневом срезе альфы: fs_shadow мультиплицирует
/// альфу в in.color.a — паритет main-view (mesh.wgsl: alpha = tex.a *
/// in.color.a). Регресс-ловушка: shortcut «только текстурная альфа»
/// расходил силуэты тени и вида у вершинно-закрашенной листвы.
#[test]
fn shadow_alpha_cut_uses_vertex_paint() {
    let src = include_str!("../../../../shaders/shadow.wgsl");
    assert!(
        src.contains("* in.color.a"),
        "shadow.wgsl: альфа среза обязана мультиплицироваться в vertex paint (паритет main-view)"
    );
    assert!(
        src.contains("@location(6) color: vec4f"),
        "shadow.wgsl: теневой VS обязан провозить color (vertex paint, loc6 общего vertex_layout)"
    );
}

/// Ядро hashed alpha (alpha_hash.wgsl) — scaled two-octave вариант статьи:
/// пороги на двух соседних октавных масштабах сетки (exp2(floor/ceil(log2))
/// + параболический CDF для равномерности. Регресс-ловушки: базовый вариант
/// (фиксированная сетка 1/32 м + mip-компенсация альфы ×4^mip) и mip-сеед.
#[test]
fn hashed_alpha_core_is_scaled() {
    let src = include_str!("../../../../shaders/alpha_hash.wgsl");
    assert!(
        src.contains("exp2(floor(log_scale))") && src.contains("exp2(ceil(log_scale))"),
        "alpha_hash.wgsl: scaled-вариант — пороги на двух октавных масштабах сетки"
    );
    assert!(
        src.contains("para") && src.contains("cases"),
        "alpha_hash.wgsl: CDF (параболические ветки) обязателен — лерп двух порогов без него неравномерен"
    );
    assert!(
        !src.contains("exp2(2.0 * mip)"),
        "alpha_hash.wgsl: регресс к mip-компенсации альфы (базовый вариант)"
    );
    assert!(
        !src.contains("u32(mip * 8.0"),
        "alpha_hash.wgsl: mip-сеед ушёл (декорреляцию уровней даёт октавный масштаб сетки)"
    );
}

/// Пороговое поле hashed alpha — interleaved gradient noise (Jimenez'14)
/// вместо белого PCG3D: зерно мирового хэша статично (паттерн прибит к
/// миру) и темпорально не усредняется — решает спектр. Белый salt-and-pepper
/// «сыплется» вблизи (репро 11-13 «зерно сидит статично и сыплется»), IGN
/// при 1 пороге на целочисленный узел сетки — тонкая стипль-картина.
/// Координаты ячейки предварительно заворачиваются в [0,1024) точным в f32
/// приёмом fract(c/1024)*1024 — без wrap'а внутренний fract IGN на больших
/// мировых координатах (≥2^24) терял точность и дальняя листва схлопывалась
/// бы в ступенчатый порог. Регресс-ловушки: возврат к bitcast/PCG (белый
/// шёпот «хэш» в любом виде), IGN без wrap (precision collapse на дистанции).
#[test]
fn hashed_alpha_threshold_is_interleaved_gradient() {
    let src = include_str!("../../../../shaders/alpha_hash.wgsl");
    assert!(
        src.contains("fn alpha_ign(") && src.contains("52.9829189"),
        "alpha_hash.wgsl: пороговое поле обязано быть interleaved gradient noise (Jimenez'14)"
    );
    assert!(
        src.contains("fract(c / 1024.0) * 1024.0"),
        "alpha_hash.wgsl: координаты ячейки обязаны заворачиваться в [0,1024) до IGN — иначе precision collapse fract на больших мировых координатах (дальняя листва)"
    );
    assert!(
        !src.contains("bitcast<u32>(p") && !src.contains("747796405u"),
        "alpha_hash.wgsl: регресс к белому PCG3D (bitcast-хэш) — статическое зерно вернётся"
    );
}

/// Поздний custom-indirect не тащит исходный GBuffer ради write_mask=empty:
/// отдельный entry и pipeline/pass имеют ровно одну цель gi_applied.
#[test]
fn custom_indirect_late_has_single_color_target() {
    let targets = super::gbuffer_late_target_states();
    assert_eq!(targets.len(), 1);
    let target = targets[0].as_ref().unwrap();
    assert_eq!(target.format, crate::passes::gbuffer::light_buffer_format());
    assert_eq!(target.write_mask, ColorWrites::ALL);

    let mesh = crate::shader_graph::MESH_WGSL;
    assert!(mesh.contains(
        "fn fs_gbuffer_late(in: VsOutGBuffer, @builtin(front_facing) ff: bool) -> @location(0) vec4f"
    ));
    let pass = include_str!("../passes/custom_indirect.rs");
    assert!(pass.contains("let attachments = [color(&rt.gi_applied_mips[0])];"));
    assert!(!pass.contains("color(&rt.gbuffer0)"));
    assert!(!pass.contains("color(&rt.velocity)"));
    assert!(!pass.contains("color(&rt.mask)"));

    let ensure = include_str!("ensure.rs");
    let start = ensure
        .find("pub(crate) fn build_late_sg_pipelines")
        .expect("late pipeline builder");
    let late = &ensure[start..];
    assert!(late.contains("let targets = gbuffer_late_target_states();"));
    assert!(late.contains("entry_point: Some(\"fs_gbuffer_late\")"));
}

/// Forward geometry must publish a complete PBR surface contract for SSR,
/// GI, screen-space occlusion and temporal consumers. The light/emissive
/// target alone stays untouched; its base is produced by forward_opaque_base.
#[test]
fn forward_fill_writes_pbr_gbuffer_contract() {
    let src = crate::shader_graph::MESH_FORWARD_FILL_WGSL;
    assert!(src.contains("@location(1) gbuffer0"));
    assert!(src.contains("@location(2) gbuffer1"));
    assert!(src.contains("@location(3) gbuffer2"));
    assert!(src
        .contains("out.gbuffer1 = pack_gbuffer1(dither_guide_normal(n_view), rough, in.pos.xy);"));
    assert!(src.contains("out.gbuffer2 = vec4f("));
    assert!(src.contains("clamp(sg_metal, 0.0, 1.0)"));
    assert!(src.contains("clamp(sg_shading_model * 0.5, 0.0, 1.0)"));
    assert!(src.contains("MASK_BIT_FORWARD"));
    let mesh = include_str!("../../../../shaders/mesh.wgsl");
    assert!(mesh.contains("fn fs_gbuffer("));
    let forward_source = super::frame_init::default_forward_fill_source();
    assert!(forward_source.contains("MASK_BIT_FORWARD"));
    assert!(forward_source
        .contains("var mask_val = (bitcast<u32>(object.params4.w) << 1u) | MASK_BIT_FORWARD;"));

    for mode in [
        crate::passes::gbuffer::NormalsMode::Rgba8Oct,
        crate::passes::gbuffer::NormalsMode::Rg16Oct,
        crate::passes::gbuffer::NormalsMode::Rgb10a2Xyz,
    ] {
        let targets = super::gbuffer_fill_target_states_normals(mode);
        assert_eq!(
            targets[0].as_ref().unwrap().write_mask,
            ColorWrites::empty()
        );
        for i in [1usize, 2, 3, 4, 5, 6] {
            assert_eq!(targets[i].as_ref().unwrap().write_mask, ColorWrites::ALL);
        }
    }
}

/// Main-camera Directional SH GI replaces the Forward hemi diffuse term,
/// while auxiliary planar/probe cameras retain ambient via output.w = 0.
#[test]
fn forward_opaque_ambient_does_not_double_count_directional_gi() {
    let source = include_str!("../../../../shaders/mesh_forward.wgsl");
    assert!(source.contains(
        "result += deferred_ambient_lighting(in.world, n, v, albedo_rgb, metal, rough, f0, ao);"
    ));
    let shading = include_str!("../../../../shaders/shading.wgsl");
    assert!(shading.contains("fn deferred_ambient_lighting("));
    assert!(shading.contains("if frame.output.w > 0.5 {"));
    let gi = include_str!("../../../../shaders/gi_apply.wgsl");
    assert!(!gi.contains("(mask & MASK_BIT_FORWARD) != 0u"));
}
#[test]
fn forward_opaque_base_feeds_indirect_ssr_and_gi_once() {
    let stages = crate::default_stages();
    let names: Vec<_> = stages.iter().map(|stage| stage.name).collect();
    let index = |name| names.iter().position(|stage| *stage == name).unwrap();
    let forward = index("forward_opaque_base");
    assert!(index("gbuffer") < forward);
    assert!(index("deferred_light") < forward);
    assert!(index("sky") < forward);
    assert!(forward < index("indirect_apply"));
    assert!(forward < index("ssr"));
    assert!(forward < index("ssr_accumulate"));
    assert!(forward < index("gi_trace"));
    assert!(forward < index("gi_apply"));
    assert!(forward < index("custom_indirect"));
    assert!(index("gi_apply") < index("forward_opaque_resolve"));
    assert!(index("custom_indirect") < index("forward_opaque_resolve"));
    assert!(index("forward_opaque_resolve") < index("material_passes_post_light"));
    assert!(forward < index("material_passes_post_light"));
    assert_eq!(
        names
            .iter()
            .filter(|name| **name == "forward_opaque_base")
            .count(),
        1
    );
    // Standard Forward geometry must never be repainted after GI.
    assert!(!names.contains(&"forward_lit"));
}

/// Э3 (v2 forward_lit): диагностика «forward mask» — маркер forward-пикселей
/// (бит 31 mask) ставит masked-заливка forward-региона, композит подсвечивает
/// по чекбоксу ленты «Вид» (frame.sky.z). Бит вне id (биты 1..30) — TAA
/// (>> 1u) не ломается.
#[test]
fn forward_mask_debug_bit_plumbed() {
    let common = include_str!("../../../../shaders/common.wgsl");
    assert!(
        common.contains("const MASK_BIT_FORWARD"),
        "константа бита маркера — в common.wgsl"
    );
    let fill = crate::shader_graph::MESH_FORWARD_FILL_WGSL;
    assert!(
        fill.contains("MASK_BIT_FORWARD"),
        "заливка forward-региона обязана ставить бит маркера в mask"
    );
    let comp = include_str!("../../../../shaders/composite.wgsl");
    assert!(
        comp.contains("MASK_BIT_FORWARD"),
        "композит обязан читать бит маркера"
    );
    assert!(
        comp.contains("frame.sky.z"),
        "композит: гейт подсветки по чекбоксу (frame.sky.z)"
    );
}

/// Hashed alpha (Wyman'17) — бит 30 gbuffer-mask: выжившие hashed-фрагменты
/// маркируются в mask (deferred mesh.wgsl и forward-заливка mesh_forward_fill
/// — оба пути, паритет силуэтов). Бит вне id (биты 1..29) — извлечение
/// `>> 1u` у потребителей не ломается (паритет бита 31 forward,
/// forward_mask_debug_bit_plumbed). Читатель — taa.wgsl: по биту релаксится
/// дисокклюзионная валидация истории (taa_validation_relaxed_for_alpha_hash).
#[test]
fn alpha_hash_mask_bit_plumbed() {
    let common = include_str!("../../../../shaders/common.wgsl");
    assert!(
        common.contains("const MASK_BIT_ALPHA_HASH"),
        "константа бита hashed-альфы — в common.wgsl"
    );
    for (path, src) in [
        ("mesh.wgsl", crate::shader_graph::MESH_WGSL),
        (
            "mesh_forward_fill.wgsl",
            crate::shader_graph::MESH_FORWARD_FILL_WGSL,
        ),
    ] {
        assert!(
            src.contains("MASK_BIT_ALPHA_HASH"),
            "{path}: hashed-фрагмент обязан ставить бит маркера в mask"
        );
        assert!(
            src.contains("<< 1u"),
            "{path}: id объекта обязан оставаться сдвинутым (биты 1..29, потребители делают >> 1u)"
        );
    }
}

#[test]
fn forward_mesh_blend_uses_faded_coverage_in_guides_and_color() {
    let fill = crate::shader_graph::MESH_FORWARD_FILL_WGSL;
    let color = crate::shader_graph::MESH_FORWARD_WGSL;
    for shader in [fill, color] {
        assert!(shader.contains("forward_mesh_fade(fade_depth, object.params6.z, in.pos)"));
        assert!(shader.contains("object.params3.w > 0.0 || object.params6.z > 0.0"));
    }
    assert!(fill.contains("guide_alpha_keep(coverage, in.world)"));
    assert!(fill.contains("dither_guide_mask(mask_val, coverage, in.world)"));
    assert!(fill.contains("coverage < object.params3.w"));
    assert!(color.contains("frame_hashed_alpha_keep(sg_alpha * fade, in.world)"));
}

/// Particle hashed alpha использует тот же мировой хэш и mip-floor, что mesh.
/// Color/depth/motion/merged делят particle_fragment_color, а выделенный
/// depth+motion entry пишет velocity и бит 30 только для выживших фрагментов.
#[test]
fn particle_hashed_alpha_contract() {
    let view = crate::shader_graph::PARTICLES_WGSL;
    let shadow = crate::shader_graph::PARTICLES_SHADOW_WGSL;
    for (path, src) in [("particles.wgsl", view), ("particles_shadow.wgsl", shadow)] {
        assert!(src.contains("hashing: vec4f"), "{path}: GPU-флаг hashed");
        assert!(src.contains("alpha_cut_lod("), "{path}: mip-floor альфы");
        assert!(
            src.contains("hashed_alpha_keep("),
            "{path}: общий мировой хэш"
        );
    }
    assert!(
        view.contains("return vec4f(color.rgb, 1.0);"),
        "выживший hashed Alpha-фрагмент имеет бинарное покрытие"
    );
    let entry = view
        .split_once("fn fs_particles_hashed_motion")
        .expect("hashed depth+motion entry")
        .1;
    assert!(entry.contains("particle_fragment_color(in, true)"));
    assert!(entry.contains("particle_velocity(in)"));
    assert!(entry.contains("vec4u(MASK_BIT_ALPHA_HASH)"));

    let pipelines = include_str!("frame_init/pipelines_geometry.rs");
    assert!(pipelines.contains("format: TextureFormat::R32Uint"));
    assert!(pipelines.contains("write_mask: if hashed_alpha"));
    let graph = include_str!("../render_graph.rs");
    assert_eq!(graph.matches("\"particles\", \"mask\"").count(), 2);
}

/// SSR-промахи трассируются и шейдятся в world-space: и BVH-fallback, и
/// reflection probes обязаны получать мировую нормаль. View-space нормаль из
/// GBuffer без inv_view поворачивала отражённый луч вместе с камерой — при
/// pitch отражения смещались и растягивались. GI-фильтр при этом остаётся во
/// view-space: он сравнивает нормали соседних тапов того же GBuffer.
#[test]
fn ssr_miss_reflections_use_world_normals() {
    let fallback = include_str!("../../../../shaders/ssr_fallback.wgsl");
    assert!(
        fallback.contains("let n = g1_normal_world(g1);"),
        "ssr_fallback: world-space BVH/env/Fresnel требуют g1_normal_world"
    );

    let gi_apply = include_str!("../../../../shaders/gi_apply.wgsl");
    assert!(
        fallback.contains("let r_base = reflect(-v, n);")
            && fallback.contains("environment_miss(world, r_base, rough, pcode)"),
        "environment miss must use reflection of the world-space normal"
    );
    assert!(
        gi_apply.contains("gi_filter(in.uv, depth, n_c, ao, rough)"),
        "gi_filter обязан сохранить view-space нормаль для сравнения тапов"
    );
}

/// Fallback не должен возвращать идеальное зеркало на промахах стохастического
/// SSR: иначе его чёткий BVH/on-screen хит перекрывает GGX-размытие основного
/// прохода. Оба пути используют VNDF с α = rough²; сэмпл под поверхностью
/// остаётся на префильтрованном окружении, а не трассуется по зеркальному лучу.
#[test]
fn ssr_fallback_preserves_roughness_lobe() {
    let primary = include_str!("../../../../shaders/ssr.wgsl");
    let fallback = include_str!("../../../../shaders/ssr_fallback.wgsl");
    for (path, src) in [("ssr.wgsl", primary), ("ssr_fallback.wgsl", fallback)] {
        assert!(
            src.contains("fn sample_ggx_vndf(n: vec3f, v: vec3f, alpha: f32, xi: vec2f)"),
            "{path}: нужен общий по форме VNDF-сэмплер GGX"
        );
        assert!(
            src.contains("let alpha = pow(max(rough, 0.045), 2.0);"),
            "{path}: ширина лобы обязана следовать roughness (α = rough²)"
        );
        assert!(
            src.contains("let h = sample_ggx_vndf(n"),
            "{path}: отражённое направление обязано строиться из сэмпла полу-вектора"
        );
    }
    assert!(
        fallback.contains("let r_base = reflect(-v, n);")
            && fallback.contains("r = select(r_base, r_sample, valid_dir);")
            && fallback.contains(
                "let walk = trace_enabled && (!SSR_VNDF || valid_dir) && ray_limit > 0.0;"
            ),
        "fallback: идеальный луч допустим только для префильтрованного неба при невалидном сэмпле"
    );
    assert!(
        fallback.contains("@group(1) @binding(13) var blue_noise")
            && fallback.contains("let bn_uv = (vec2f(pix) + vec2f(0.5)) / 64.0;")
            && fallback.contains("textureSampleLevel(blue_noise, linear_sampler, bn_uv")
            && !fallback.contains("hash12(noise_p)"),
        "fallback обязан использовать общий blue-noise паттерн, а не белый hash-шум"
    );
    let init = include_str!("frame_init.rs");
    assert!(
        init.contains("replaced != ssr_fallback_src"),
        "GRAPHON_SSR_VNDF=0 обязан реально переключать и основной SSR, и fallback"
    );
}

/// Пользовательский порог roughness выключает оба физических пути трассировки,
/// но оставляет environment/probes: primary возвращает miss=1 до march/VNDF,
/// fallback пропускает hit_proxies и сохраняет префильтрованное небо.
#[test]
fn ssr_roughness_threshold_gates_primary_and_fallback() {
    let primary = include_str!("../../../../shaders/ssr.wgsl");
    let gate = primary.find("if (rough > frame.output.z)").unwrap();
    let march = primary.find("let p_view = view_pos").unwrap();
    let vndf = primary.find("sample_ggx_vndf(n_view").unwrap();
    assert!(
        gate < march && gate < vndf && primary[gate..march].contains("out.miss = 1.0"),
        "primary SSR: roughness-гейт обязан завершаться до march/VNDF с miss=1"
    );

    let fallback = include_str!("../../../../shaders/ssr_fallback.wgsl");
    for marker in [
        "let trace_enabled = ssr_receiver_enabled(g2) && rough <= frame.output.z;",
        "r = select(r_base, r_sample, valid_dir);",
        "let walk = trace_enabled && (!SSR_VNDF || valid_dir) && ray_limit > 0.0;",
        "environment_miss(world, r_base, rough, pcode)",
    ] {
        assert!(fallback.contains(marker), "fallback: нет `{marker}`");
    }
}

/// Лёгкий SSR-денойз: 5 тапов temporal / 9 тапов однокадрового режима внутри
/// уже существующего пасса, только дельта отражения (не базовый цвет),
/// геометрические edge-stop'ы и variance-clamp истории из тех же данных.
#[test]
fn ssr_spatial_denoise_is_bounded_and_edge_aware() {
    let src = include_str!("../../../../shaders/ssr_accumulate.wgsl");
    for marker in [
        "let tap_count = select(5u, 9u, single_frame);",
        "for (var i = 0u; i < tap_count; i++)",
        "let w_depth =",
        "let w_normal =",
        "let w_rough =",
        "if (d >= 1.0 || id != id_c || !ssr_receiver_enabled(textureLoad(g_metal, q, 0)))",
        "rough_c < SSR_SPATIAL_ROUGH_MIN",
        "q.x < 0 || q.y < 0 || q.x >= dims.x || q.y >= dims.y",
        "out.value = mix(filtered_raw, mean, strength);",
        "delta = textureLoad(current, q, 0).rgb - textureLoad(scene_pre, q, 0).rgb",
        "accepted = clamp(",
        "spatial.sigma * SSR_HISTORY_SIGMA",
        "new_delta = mix(accepted, cur_delta, a);",
    ] {
        assert!(src.contains(marker), "ssr_accumulate: нет `{marker}`");
    }
    let reset = src.find("if (acc_params.x > 0.5)").unwrap();
    let filter = src.find("spatial = filter_spatial_delta").unwrap();
    assert!(
        reset > filter,
        "reset обязан использовать уже отфильтрованный текущий кадр"
    );

    let init = include_str!("frame_init.rs");
    assert!(
        init.contains("GRAPHON_SSR_SPATIAL")
            && init.contains("const SSR_SPATIAL: bool = false;")
            && init.contains("replaced != ssr_acc_src")
            && src.contains("const SSR_SPATIAL: bool = true;"),
        "A/B temporal-only обязан проверять фактическую замену маркера в шейдере"
    );
}

/// Два режима денойза: temporal ограничен тремя сэмплами со счётчиком в
/// alpha RGBA16F history; single-frame использует 3×3, variance-adaptive
/// силу и firefly clamp без чтения истории.
#[test]
fn ssr_history_is_capped_and_single_frame_is_independent() {
    let src = include_str!("../../../../shaders/ssr_accumulate.wgsl");
    for marker in [
        "const SSR_HISTORY_MAX_SAMPLES: f32 = 3.0;",
        "floor(hist.a + 0.5)",
        "min(history_samples + 1.0, SSR_HISTORY_MAX_SAMPLES)",
        "let a = max(1.0 / next_samples, speed_alpha);",
        "vec4f(new_delta, new_count)",
        "let single_frame = acc_params.w > 0.5;",
        "if (!single_frame",
        "let variance_strength = smoothstep(0.08, 0.35, noise_ratio);",
        "let median = lumas[invalid + (valid_count - 1u) / 2u];",
        "let firefly_limit = 0.02 + SSR_FIREFLY_MEDIAN_GAIN * median;",
        "strength = max(rough_strength, variance_strength);",
        "filtered_raw = raw * min(1.0, firefly_limit / max(raw_luma, 1e-4));",
    ] {
        assert!(src.contains(marker), "ssr_accumulate: нет `{marker}`");
    }
    let prepare = include_str!("../stage/renderer_prepare.rs");
    assert!(
        prepare.contains("if snapshot.ssr_temporal_enabled"),
        "acc_params.w обязан переключаться существующим флагом накопления"
    );
    let targets = include_str!("render_targets.rs");
    let pipelines = include_str!("frame_init/pipelines_trace.rs");
    assert!(
        targets
            .matches("ssr delta a\", TextureFormat::Rgba16Float")
            .count()
            == 1
            && targets
                .matches("ssr delta b\", TextureFormat::Rgba16Float")
                .count()
                == 1
            && pipelines.contains("format: TextureFormat::Rgba16Float"),
        "для alpha-счётчика нужна RGBA16F history (у R11G11B10 alpha нет)"
    );
}

/// Код reflection-пробы объекта в mask (биты 25..29, этап Г плана
/// «отражения объектами сцены»): константы в common.wgsl, запись в обоих
/// писателях маски (gbuffer + masked-заливка forward), чтение в gi_apply
/// (вклад) и ssr_fallback (гашение неба). Регресс-ловушки: потеря бита на
/// forward-заливке (объект вдруг Blend), рассинхрон сдвига читатель/писатель.
#[test]
fn probe_code_mask_bits_plumbed() {
    let common = include_str!("../../../../shaders/common.wgsl");
    for c in ["MASK_PROBE_SHIFT", "MASK_PROBE_MASK"] {
        assert!(common.contains(c), "константа {c} — в common.wgsl");
    }
    for (path, src) in [
        ("mesh.wgsl", crate::shader_graph::MESH_WGSL),
        (
            "mesh_forward_fill.wgsl",
            crate::shader_graph::MESH_FORWARD_FILL_WGSL,
        ),
    ] {
        assert!(
            src.contains("MASK_PROBE_SHIFT"),
            "{path}: код пробы обязан писаться в mask"
        );
        assert!(
            src.contains("<< 1u"),
            "{path}: id объекта обязан оставаться сдвинутым (биты 1..24, потребители делают >> 1u)"
        );
    }
    for (path, src) in [(
        "ssr_fallback.wgsl",
        include_str!("../../../../shaders/ssr_fallback.wgsl"),
    )] {
        assert!(
            src.contains("MASK_PROBE_SHIFT"),
            "{path}: код пробы обязан читаться из mask"
        );
    }
    // Писатель params6.w — упаковка инстанса (frame_data), хэш id урезан
    // до 24 бит (биты 25..29 заняты кодом пробы).
    let frame_data = include_str!("../stage/frame_data.rs");
    assert!(
        frame_data.contains("0x00FF_FFFF"),
        "object_id_hash обязан урезать хэш до 24 бит"
    );
}

/// TAA × hashed alpha: дисокклюзионная валидация истории (глубина/нормаль/id
/// против снимков прошлого кадра) релаксится на пикселях с битом
/// MASK_BIT_ALPHA_HASH — текущем ИЛИ прошлом кадре. Механика: мировой хэш
/// кадро-стабилен, но покрытие силуэта флипает «выживший/дырка» от джиттера/
/// движения камеры — все три строгих рубежа ломались бы каждый флип, история
/// сбрасывалась бы в сырой дизер 1 кадр (мерцание силуэтной полосы вблизи,
/// «TAA не помогает»). На hashed-пикселях историю впитывает кламп 3×3, TAA
/// усредняет покрытие до гладкой альфы. Прошлый кадр проверяется тоже:
/// «дырка» несёт маску фона и без hashed_prev продолжала бы сбрасываться.
/// Регресс-ловушки: релаксация без hashed_prev; потеря строгого пути для
/// непрозрачной геометрии (гостинг при реальной дисокклюзии).
#[test]
fn transparent_motion_sky_reprojection_contract() {
    let source = include_str!("../../../../shaders/taa.wgsl");
    let forward = include_str!("../passes/forward.rs");
    let groups = include_str!("groups.rs");
    let draw_lists = include_str!("../stage/renderer_encode.rs");
    assert!(draw_lists.contains("let chunk_size = if li == 1 {"));
    assert!(!draw_lists.contains("li == 1 && !transparency_oit"));
    assert!(source.contains("@group(1) @binding(11) var transparent_motion_tex"));
    assert!(source.contains("textureLoad(transparent_motion_tex, pix, 0)"));
    assert!(source.contains("mix(sky_prev_uv, in.uv, coverage)"));
    assert!(source.contains("transparent_motion.xy * vec2f(0.5, -0.5)"));
    assert!(crate::resources::bgl_specs::bgl_taa_entries()
        .iter()
        .any(|entry| entry.binding == 11));
    // All four TAA input groups now use a common constructor, including
    // both history parities when a BeforeTaa graph publishes post_a.
    let make_taa = groups
        .split("let make_taa = ")
        .nth(1)
        .expect("shared TAA input constructor");
    let (entries, consumers) = make_taa.split_once("let taa_a = ").expect("TAA inputs");
    assert!(entries.contains("binding: 11,"));
    assert!(entries.contains("resource: tex(&rt.transparent_motion.view)"));
    assert!(consumers.starts_with("make_taa(&rt.fogged, &rt.taa_a);"));
    assert!(consumers.contains("let taa_b = make_taa(&rt.fogged, &rt.taa_b);"));
    assert!(consumers.contains("make_taa(&rt.post_a, &rt.taa_a)"));
    assert!(consumers.contains("make_taa(&rt.post_a, &rt.taa_b)"));
    let run = forward
        .split("pub fn run_transparent(ctx: &mut FrameContext)")
        .nth(1)
        .expect("transparent stage");
    assert!(
        run.find("reset_transparent_motion(ctx);").unwrap()
            < run.find("if !transparent_enabled(ctx)").unwrap(),
        "coverage must be cleared even when all transparent objects disappear"
    );

    // NDC delta is premultiplied; transparency must not erase the sky's
    // own camera reprojection in the uncovered fraction.
    let reprojection = |sky: [f32; 2], uv: [f32; 2], motion: [f32; 2], a: f32| {
        [
            sky[0] * (1.0 - a) + uv[0] * a - motion[0] * 0.5,
            sky[1] * (1.0 - a) + uv[1] * a + motion[1] * 0.5,
        ]
    };
    let sky = [0.2, 0.7];
    let uv = [0.6, 0.4];
    assert_eq!(reprojection(sky, uv, [0.0, 0.0], 0.0), sky);
    let full = reprojection(sky, uv, [0.3, -0.1], 1.0);
    assert!((full[0] - 0.45).abs() < 1e-6);
    assert!((full[1] - 0.35).abs() < 1e-6);
    let half = reprojection(sky, uv, [0.15, -0.05], 0.5);
    assert!((half[0] - 0.325).abs() < 1e-6);
    assert!((half[1] - 0.525).abs() < 1e-6);
}
#[test]
fn taa_validation_relaxed_for_alpha_hash() {
    let src = include_str!("../../../../shaders/taa.wgsl");
    for marker in ["hashed_here", "hashed_prev"] {
        assert!(
            src.contains(marker),
            "taa.wgsl: флаг релаксации {marker} обязан быть (бит 30 mask)"
        );
    }
    assert!(
        src.contains("& MASK_BIT_ALPHA_HASH"),
        "taa.wgsl: флаги обязаны читаться по биту MASK_BIT_ALPHA_HASH (g_mask и taa_id_hist)"
    );
    assert!(
        src.contains("!hashed_here && !hashed_prev"),
        "taa.wgsl: строгая валидация только когда hashed-флага нет ни в текущем, ни в прошлом кадре"
    );
    for strict in ["id_here != id_prev", "TAA_NORMAL_MIN", "d_prev >= 1.0"] {
        assert!(
            src.contains(strict),
            "taa.wgsl: строгий рубеж валидации непрозрачной геометрии на месте: {strict}"
        );
    }
}

/// Скелетная анимация обязана попадать в velocity: SSR temporal и TAA
/// репроецируют историю по clip_prev, а не только по prev_model корня.
#[test]
fn skinned_velocity_uses_previous_joint_palette() {
    for (name, group) in [
        ("mesh.wgsl", 1),
        ("mesh_forward.wgsl", 2),
        ("mesh_forward_fill.wgsl", 2),
    ] {
        let src = match name {
            "mesh.wgsl" => include_str!("../../../../shaders/mesh.wgsl"),
            "mesh_forward.wgsl" => include_str!("../../../../shaders/mesh_forward.wgsl"),
            _ => include_str!("../../../../shaders/mesh_forward_fill.wgsl"),
        };
        let binding = format!("@group({group}) @binding(25)");
        assert!(src.contains(&binding), "{name}: нет prev-палитры на b25");
        assert!(
            src.contains("prev_skin_matrix(slots, in.weights)"),
            "{name}: предыдущая поза не проходит через prev-палитру"
        );
        assert!(
            src.contains("var vs_prev_pos = prev_pos;")
                && src.contains("object.prev_model * vec4f(vs_prev_pos, 1.0)")
                && src.contains("graphon_history_valid != 0u"),
            "{name}: clip_prev не использует предыдущую скин-позицию"
        );
    }
}

/// Э5 (v2 forward_lit): скан вариантов, ожидающих ленивую сборку forward-
/// пайплайнов — дедуп по индексу, пропуск дефолт-PBR сентинела, битых
/// вариантов и тех, у кого сборка уже предпринималась (повторная попытка
/// раз в жизнь варианта, не каждый кадр).
#[test]
fn forward_pending_vis_scan() {
    fn variant(error: bool, attempted: bool) -> SurfaceVariant {
        SurfaceVariant {
            uid: 0,
            static_key: 0,
            error: error.then(|| "битый".to_string()),
            gbuffer: None,
            gbuffer_skinned: None,
            early_depth: None,
            shadow: None,
            shadow_skinned: None,
            shadow_point: None,
            shadow_point_skinned: None,
            glass: None,
            glass_oit: None,
            hybrid: None,
            glass_motion: None,
            glass_deform_motion: None,
            glass_deform_motion_reset: None,
            glass_zwrite: false,
            glass_depth: None,
            glass_blended: false,
            glass_sort_priority: 0,
            forward: None,
            forward_attempted: attempted,
            planar: None,
            planar_attempted: false,
            late: None,
            post: None,
            sky_bake: None,
            compute: None,
        }
    }
    fn draw(variant: usize) -> GraphDraw {
        GraphDraw {
            depth_faded: false,
            probe_base: false,
            variant,
            mesh: 0,
            byte_offset: 0,
            params_offset: 0,
            count: 1,
            first_index: 0,
            index_count: 3,
            lod: 0,
            depth: 0.0,
            glass_depth: true,
        }
    }
    let variants = [
        variant(false, false), // 0: ждёт сборки
        variant(false, true),  // 1: попытка уже была (forward None — фолбэк)
        variant(true, false),  // 2: битый вариант — скип
        variant(false, false), // 3: ждёт сборки
    ];
    // Сентинел дефолтного PBR, дубль индекса 0, все четыре варианта.
    let draws = [
        draw(DEFAULT_PIPELINE_VARIANT),
        draw(0),
        draw(0),
        draw(1),
        draw(2),
        draw(3),
    ];
    assert_eq!(
        FrameResources::forward_pending_vis(&draws, &variants),
        vec![0, 3],
        "только свежие безошибочные варианты, по одному разу"
    );
    assert!(
        FrameResources::forward_pending_vis(&[], &variants).is_empty(),
        "без forward-бакетов — никого"
    );
}

/// Этап 8 (доработка отражений): скан вариантов, ожидающих ленивую сборку
/// planar-зеркальных пайплайнов. Два списка бакетов (deferred + forward),
/// дедуп по индексу, пропуск дефолт-PBR сентинела, битых вариантов и тех,
/// у кого попытка уже была. Паритет поведения forward_pending_vis.
#[test]
fn planar_pending_vis_scan() {
    fn variant(error: bool, attempted: bool) -> SurfaceVariant {
        SurfaceVariant {
            uid: 0,
            static_key: 0,
            error: error.then(|| "битый".to_string()),
            gbuffer: None,
            gbuffer_skinned: None,
            early_depth: None,
            shadow: None,
            shadow_skinned: None,
            shadow_point: None,
            shadow_point_skinned: None,
            glass: None,
            glass_oit: None,
            hybrid: None,
            glass_motion: None,
            glass_deform_motion: None,
            glass_deform_motion_reset: None,
            glass_zwrite: false,
            glass_depth: None,
            glass_blended: false,
            glass_sort_priority: 0,
            forward: None,
            forward_attempted: false,
            planar: None,
            planar_attempted: attempted,
            late: None,
            post: None,
            sky_bake: None,
            compute: None,
        }
    }
    fn draw(variant: usize) -> GraphDraw {
        GraphDraw {
            depth_faded: false,
            probe_base: false,
            variant,
            mesh: 0,
            byte_offset: 0,
            params_offset: 0,
            count: 1,
            first_index: 0,
            index_count: 3,
            lod: 0,
            depth: 0.0,
            glass_depth: true,
        }
    }
    let variants = [
        variant(false, false), // 0: ждёт сборки
        variant(false, true),  // 1: попытка уже была
        variant(true, false),  // 2: битый вариант — скип
        variant(false, false), // 3: ждёт сборки
    ];
    // Сентинел дефолтного PBR, дубль индекса 0; вариант 3 живёт только во
    // втором списке (forward), вариант 0 — только в первом (deferred).
    let draws_a = [
        draw(DEFAULT_PIPELINE_VARIANT),
        draw(0),
        draw(0),
        draw(1),
        draw(2),
    ];
    let draws_b = [draw(DEFAULT_PIPELINE_VARIANT), draw(3)];
    assert_eq!(
        FrameResources::planar_pending_vis(&draws_a, &draws_b, &variants),
        vec![0, 3],
        "объединение обоих списков бакетов, по одному разу"
    );
    assert!(
        FrameResources::planar_pending_vis(&[], &[], &variants).is_empty(),
        "без бакетов зеркала — никого"
    );
}

/// Э5 (v2 forward_lit): страж отката жадной сборки — forward-пайплайны
/// обязаны собираться лениво (ensure_forward_pipes по бакетам кадра), а не
/// в compile_surface_variant: иначе десятки SG-графов без forward-инстансов
/// снова платят за 4 пайплайна на вариант при загрузке сцены.
#[test]
fn forward_pipes_compile_lazily_not_in_variant_compile() {
    let src = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/resources/ensure.rs"),
    )
    .expect("ensure.rs рядом с крейтом");
    let start = src
        .find("fn compile_surface_variant")
        .expect("compile_surface_variant в ensure.rs");
    let end = src[start..]
        .find("fn compile_raw_variant")
        .map(|i| start + i)
        .expect("compile_raw_variant следует сразу после");
    let body = &src[start..end];
    assert!(
        !body.contains("variant.forward ="),
        "compile_surface_variant снова собирает forward жадно — ленивость (Э5 v2) потеряна"
    );
    assert!(
        !body.contains("compile_forward_sg(") && !body.contains("compile_forward_free_sg("),
        "compile_surface_variant не должен звать компиляцию forward-пайплайнов"
    );
    assert!(
        src.contains("fn ensure_forward_pipes"),
        "ленивая сборка живёт в ensure_forward_pipes"
    );
}

#[test]
fn surface_variant_hot_path_uses_precomputed_identity() {
    let src = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/resources/ensure.rs"),
    )
    .expect("ensure.rs рядом с крейтом");
    let start = src
        .find("pub fn ensure_surface_variants")
        .expect("ensure_surface_variants в ensure.rs");
    let end = src[start..]
        .find("pub fn ensure_forward_pipes")
        .map(|i| start + i)
        .expect("ensure_forward_pipes следует после ensure_surface_variants");
    let body = &src[start..end];
    assert!(body.contains("fg.identity_hash"));
    assert!(
        !body.contains("structure_key_with"),
        "канонизация SG-графа не должна повторяться на каждом кадре"
    );
}

/// Hotfix (2026-11-13, падение «bgl geometry vs bgl forward light» на
/// группе 1): masked-заливка forward-региона в gbuffer-пассе обязана
/// перебиндивать группу 1 на КАЖДОЙ итерации (fwd_light для live_sg,
/// geometry для дефолтных fill-дро). Паттерн «fwd_light один раз до
/// цикла» падал в валидации wgpu, когда дефолтное дро шло перед SG-дро:
/// дефолт оставлял geometry-группу на группе 1, и SG-пайплайн
/// [frame, fwd_light, geometry_sg] не совпадал с ней (Expected entry 5..12).
#[test]
fn forward_fill_rebinds_fwd_light_per_draw() {
    let src = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/passes/gbuffer.rs"),
    )
    .expect("gbuffer.rs рядом с крейтом");
    // The early depth pass now has its own independent per-draw bindings.
    let src = &src[src.find("fn draw_gbuffer(").expect("draw_gbuffer")..];
    let loop_at = src
        .find("for gd in ctx.resources.forward_graph_draws()")
        .expect("цикл forward_graph_draws в gbuffer.rs");
    assert!(
        !src[..loop_at].contains("fwd_light_group"),
        "fwd_light не должен биндиться до цикла — паттерн «один раз» ломается на перемешанных дефолтных дро"
    );
    let body_end = src[loop_at..]
        .find("Шейдер-графы (SG2)")
        .map(|i| loop_at + i)
        .expect("за циклом следует блок SG2");
    let body = &src[loop_at..body_end];
    let live_sg_at = body.find("let live_sg").expect("live_sg-ветка в цикле");
    let end = body.floor_char_boundary((live_sg_at + 600).min(body.len()));
    let window = &body[live_sg_at..end];
    assert!(
        window.contains("fwd_light_group(parity)"),
        "live_sg-итерация обязана перебиндивать fwd_light на группу 1"
    );
}

// SSR compact dispatch covers the image in 2D; the separate fallback pass
// consumes an indirect grid linearized by workgroup count, not image width.
#[test]
fn ssr_indirect_dispatch_has_separate_producer_and_consumer() {
    let run = include_str!("../passes/ssr.rs");
    let writer = include_str!("../../../../shaders/ssr_miss_dispatch.wgsl");
    let reader = include_str!("../../../../shaders/ssr_fallback.wgsl");
    assert_eq!(run.matches("dispatch_workgroups(gw, gh, 1)").count(), 2);
    assert!(run.contains("dispatch_workgroups_indirect(args, 0)"));
    assert!(writer.contains("any(pixel >= dims)"));
    assert!(reader.contains("any(gid.xy >= dims)"));
    assert!(reader.contains("@builtin(num_workgroups)"));
    assert!(reader.contains("min(atomicLoad(&miss_list[0]), arrayLength(&miss_list) - 1u)"));
    assert!(!reader.contains("var<storage, read_write> args"));
}

/// Hotfix (2026-11-13, «при изменении масштаба рендера небо переключается
/// на HDRI, хотя в ноде Мир стоит шейдер»): rebuild_rt_groups при ресайзе
/// таргетов пересобирает sky-группу и обязан биндить ТО ЖЕ env-view, что
/// ensure_sky_env (бейк sky-графа в режиме «Шейдер-граф», иначе сырой
/// HDRI). Старый код биндил self.sky_env_view безусловно → после смены
/// размера/масштаба рендера небо молча отдавалось HDRI. Страж держит
/// оба пути на общем хелпере sky_env_binding.
#[test]
fn sky_group_resize_uses_same_env_binding_as_prepare() {
    let src = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/resources/ensure.rs"),
    )
    .expect("ensure.rs рядом с крейтом");
    let rebuild_at = src
        .find("fn rebuild_rt_groups")
        .expect("rebuild_rt_groups в ensure.rs");
    let rebuild_end = src[rebuild_at..]
        .find("\n    fn ")
        .map(|i| rebuild_at + i)
        .expect("тело rebuild_rt_groups ограничено следующей fn");
    let body = &src[rebuild_at..rebuild_end];
    assert!(
        body.contains("self.sky_env_binding()"),
        "реcайз-пересборка sky-группы идёт через общий sky_env_binding"
    );
    assert!(
        !body.contains("self.sky_env_view"),
        "реcайз-пересборка не биндит сырой HDRI напрямую — режим графа потерялся бы"
    );
    let ensure_at = src
        .find("pub fn ensure_sky_env")
        .expect("ensure_sky_env в ensure.rs");
    // Тело ограничено док-комментарием следующего метода (ensure_fog_textures).
    let ensure_end = src[ensure_at..]
        .find("\n    /// ")
        .map(|i| ensure_at + i)
        .expect("за ensure_sky_env следует следующий метод");
    let ensure_body = &src[ensure_at..ensure_end];
    assert!(
        ensure_body.contains("self.sky_env_binding()"),
        "ensure_sky_env биндит через тот же sky_env_binding — пути не расходятся"
    );
}

/// Transparent compositing must capture fogged HDR without the LDR/sRGB swapchain transform.
#[test]
fn scene_color_capture_uses_linear_hdr_fragment() {
    let source = include_str!("frame_init/pipelines_light.rs");
    let begin = source
        .find("let scene_color_copy_pipeline =")
        .expect("HDR capture pipeline");
    let end = source[begin..]
        .find("let mip_blit_pipeline =")
        .map(|offset| begin + offset)
        .expect("capture pipeline precedes mip generator");
    let capture = &source[begin..end];
    assert!(
        capture.contains("entry_point: Some(\"fs_blit_linear\")"),
        "scene color must preserve linear HDR before OIT or refraction"
    );
    assert!(
        !capture.contains("entry_point: Some(\"fs_blit\")"),
        "fs_blit decodes sRGB and clamps HDR; do not use it for the scene grab"
    );
}

#[test]
#[ignore = "requires hardware GPU"]
fn glass_screen_inputs_follow_gi_target_reallocation_gpu() {
    use wgpu::*;

    let adapter = pollster::block_on(Instance::default().request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .expect("hardware GPU");
    let info = adapter.get_info();
    assert_ne!(info.device_type, DeviceType::Cpu);
    eprintln!("hardware_gpu=true adapter={info:?}");
    let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("device");
    let size = (64, 64);
    let mut res = FrameResources::new(
        &device,
        TextureFormat::Bgra8UnormSrgb,
        size,
        size,
        crate::passes::gbuffer::NormalsMode::default(),
    );
    // Read the three screen inputs through the same actual bind group used by
    // generated transparent color, refraction and motion passes.
    let shader = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("glass input regression"),
        source: ShaderSource::Wgsl(
            r#"
@group(0) @binding(2) var scene_color: texture_2d<f32>;
@group(0) @binding(3) var scene_depth: texture_depth_2d;
@group(0) @binding(6) var gi_applied: texture_2d<f32>;
@vertex fn vs_main(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((vi << 1u) & 2u), f32(vi & 2u));
    return vec4f(uv * 2.0 - 1.0, 0.0, 1.0);
}
@fragment fn fs_main() -> @location(0) vec4f {
    let p = vec2i(0);
    return vec4f(textureLoad(scene_color, p, 0).r,
                 textureLoad(gi_applied, p, 0).r,
                 textureLoad(scene_depth, p, 0), 1.0);
}
"#
            .into(),
        ),
    });
    let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: &[Some(&res.bgl_glass_sg)],
        immediate_size: 0,
    });
    let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
        label: None,
        layout: Some(&pipeline_layout),
        vertex: VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(ColorTargetState {
                format: TextureFormat::Rgba8Unorm,
                blend: None,
                write_mask: ColorWrites::ALL,
            })],
        }),
        primitive: PrimitiveState::default(),
        depth_stencil: None,
        multisample: MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });
    let extent = Extent3d {
        width: 1,
        height: 1,
        depth_or_array_layers: 1,
    };
    let output = device.create_texture(&TextureDescriptor {
        label: None,
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Rgba8Unorm,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = output.create_view(&Default::default());
    let readback = device.create_buffer(&BufferDescriptor {
        label: None,
        size: 256,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    fn color_attachment(view: &TextureView, r: f64) -> Option<RenderPassColorAttachment<'_>> {
        Some(RenderPassColorAttachment {
            view,
            resolve_target: None,
            depth_slice: None,
            ops: Operations {
                load: LoadOp::Clear(Color {
                    r,
                    g: 0.,
                    b: 0.,
                    a: 1.,
                }),
                store: StoreOp::Store,
            },
        })
    }
    // Switch RGB 1/8 -> default GI 1/4 -> SH 1/1 -> RGB 1/8,
    // updating inputs again in consecutive frames at the same resolution.
    for (frame, divisor) in [4, 8, 8, 4, 1, 8, 8].into_iter().enumerate() {
        res.ensure_size_with_gi(&device, size, size, divisor);
        let scene = (frame + 1) as f64 / 8.0;
        let gi = (7 - frame) as f64 / 8.0;
        let depth = ((frame + 2) as f32 / 10.0).clamp(0.0, 1.0);
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let _pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("publish current screen inputs"),
                color_attachments: &[
                    color_attachment(&res.rt.scene_color_mips[0], scene),
                    color_attachment(&res.rt.gi_applied_mips[0], gi),
                ],
                depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                    view: &res.rt.depth,
                    depth_ops: Some(Operations {
                        load: LoadOp::Clear(depth),
                        store: StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
        }
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                color_attachments: &[color_attachment(&view, 0.)],
                ..Default::default()
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, res.glass_sg(), &[0, 0]);
            pass.draw(0..3, 0..1);
        }
        encoder.copy_texture_to_buffer(
            output.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &readback,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: Some(1),
                },
            },
            extent,
        );
        queue.submit([encoder.finish()]);
        let slice = readback.slice(..);
        let (send, recv) = std::sync::mpsc::channel();
        slice.map_async(MapMode::Read, move |r| send.send(r).unwrap());
        device.poll(PollType::wait_indefinitely()).unwrap();
        recv.recv().unwrap().unwrap();
        let mapped = slice.get_mapped_range().unwrap();
        let actual: [u8; 4] = mapped[..4].try_into().unwrap();
        let expected = [scene, gi, f64::from(depth), 1.0].map(|x| (x * 255.0).round() as u8);
        eprintln!("frame={frame} divisor={divisor} actual={actual:?} expected={expected:?}");
        drop(mapped);
        readback.unmap();
        assert!(
            actual
                .iter()
                .zip(expected)
                .all(|(&a, b)| a.abs_diff(b) <= 1),
            "glass must read current scene color, GI and depth after GI target replacement"
        );
    }
}

#[test]
fn glass_depth_opt_in_preserves_opaque_probes() {
    let source = include_str!("../passes/forward.rs");
    assert!(source.contains("for target in [&depth.color_tex, &depth.motion_tex]"));
    assert!(source.contains("rt.depth_tex.as_image_copy()"));
    assert!(source.contains("glass_forward_depth"));
    let depth = include_str!("../passes/glass_depth.rs");
    assert!(depth.contains("if !gd.glass_depth"));
    let shader = include_str!("../../../../shaders/glass.wgsl");
    assert!(shader.contains("let exiting = !ff;"));
    assert!(shader.contains("glass_dielectric_fresnel(unit_rd, n, ior, exiting)"));
}
