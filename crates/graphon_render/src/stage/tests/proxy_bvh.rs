use super::pt_scene_tests::snap_with;
use crate::bvh::ProxyBvhOptions;
use crate::mesh::{MeshId, MeshLibrary};
use glam::{Mat4, Vec3};
use std::sync::Arc;
use wgpu::{util::DeviceExt, BufferUsages};

fn terrain_fixture() -> crate::snapshot::RenderSnapshot {
    let mut lib = MeshLibrary::procedural();
    let mut vertices = Vec::new();
    for p in [[-17., 0., -17.], [-17., 0., 17.], [17., 2., -17.]] {
        let mut v = [0.; 16];
        v[..3].copy_from_slice(&p);
        v[4] = 1.;
        vertices.push(v);
    }
    let geo = crate::mesh::CpuMesh {
        vertices,
        indices: vec![0, 1, 2],
    };
    let terrain = lib.push("file:fixture.blend#_Terrain.004".into(), geo.clone());
    let water = lib.push("file:fixture.blend#Water".into(), geo);
    let mut s = snap_with(Arc::new(lib), terrain, Mat4::IDENTITY);
    let terrain = s.instances[0].clone();
    let mut water_source = terrain.clone();
    water_source.mesh = water;
    water_source.model = Mat4::from_translation(Vec3::new(60., 0., 0.));
    water_source.object_id = 12;
    water_source.material.albedo = Vec3::new(0.125, 0.5, 0.25);
    let mut sphere = water_source.clone();
    sphere.mesh = MeshId::SPHERE;
    sphere.object_id = 13;
    sphere.model = Mat4::from_translation(Vec3::new(90., 0., 0.));
    s.instances = vec![terrain, water_source, sphere].into();
    s
}

#[test]
fn hybrid_provenance_matches_every_terrain_tile_and_preserves_legacy_bytes() {
    use super::super::{frame_data, terrain_sdf::TerrainCache};
    let mut scene = terrain_fixture();
    let mut instances = scene.instances.iter().cloned().collect::<Vec<_>>();
    instances[0].object_id = 0xffc0_0001_7f80_0001;
    instances[1].object_id = 7;
    // The true sphere is declared last but packs before all OBBs/terrain.
    assert_eq!(instances[2].mesh, MeshId::SPHERE);
    instances[2].object_id = 0xffff_ffff_0123_4567;
    scene.instances = instances.into();
    let mut cache = TerrainCache::default();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while cache.prepared.is_none() {
        cache.update(&scene, 1, true, &Default::default());
        assert!(std::time::Instant::now() < deadline, "{:?}", cache.status);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let field = cache.prepared.as_ref().unwrap();
    let mut owners = Vec::new();
    let (a, _, _) = frame_data::pack_gi_proxies(
        &scene,
        Default::default(),
        Some(field),
        true,
        Some(&mut owners),
    );
    let (b, _, _) =
        frame_data::build_gi_proxy_sections(&scene, Default::default(), Some(field), true);
    assert_eq!(super::super::f32_bytes(&a), super::super::f32_bytes(&b));
    assert_eq!(owners[0], [0x0123_4567, 0xffff_ffff]);
    let n = field.owners.get(&0).unwrap().len();
    assert!(n > 1);
    assert!(owners[1..=n]
        .iter()
        .all(|id| *id == [0x7f80_0001, 0xffc0_0001]));
    assert_eq!(owners.last(), Some(&[7, 0]));
    let legacy_key = frame_data::gi_proxy_key(&scene);
    scene.instances[2].object_id ^= 0x1000_0000_0000_0000;
    assert_eq!(
        legacy_key,
        frame_data::gi_proxy_key(&scene),
        "do not invalidate legacy GI material geometry on a pure sphere identity change"
    );
    let mut ids = Vec::new();
    let (c, _, _) = frame_data::pack_gi_proxies(
        &scene,
        Default::default(),
        Some(field),
        true,
        Some(&mut ids),
    );
    assert_eq!(super::super::f32_bytes(&c), super::super::f32_bytes(&a));
    assert_ne!(ids[0], owners[0]);
}

#[test]
fn clipmap_source_changes_only_dirty_the_old_and_new_world_footprints() {
    use super::super::terrain_sdf::TerrainCache;
    let mut scene = terrain_fixture();
    let mut instances = scene.instances.iter().cloned().collect::<Vec<_>>();
    let mut second = instances[0].clone();
    second.object_id = 71;
    second.model = Mat4::from_translation(Vec3::new(2048., 0., 0.));
    instances.push(second);
    scene.instances = instances.into();
    let mut cache = TerrainCache::default();
    let deformed = Default::default();
    cache.update(&scene, 1, true, &deformed);
    let initial_epoch = cache.generation();
    let mut moved = scene.instances.iter().cloned().collect::<Vec<_>>();
    moved[0].model = Mat4::from_translation(Vec3::new(128., 0., 0.));
    scene.instances = moved.into();
    cache.update(&scene, 2, true, &deformed);
    let delta = cache
        .dirty_bounds()
        .expect("old and new conservative bounds");
    assert_eq!(delta.len(), 2);
    assert!(delta.iter().all(|(lo, hi)| lo[0] < 200. && hi[0] < 200.));
    assert_ne!(initial_epoch, cache.generation());
    assert!(cache.prepared.is_none());
    let moved_epoch = cache.generation();
    cache.update(&scene, 3, true, &deformed);
    assert_eq!(
        cache.generation(),
        moved_epoch,
        "a nonterrain change is not a geometry edit"
    );
    scene.scene_serial += 1;
    cache.update(&scene, 3, true, &deformed);
    assert_ne!(
        cache.generation(),
        moved_epoch,
        "a new world may reuse all object IDs"
    );
    assert!(
        cache.dirty_bounds().is_none(),
        "scene change must reject old pages"
    );
}

#[test]
fn clipmap_camera_only_and_unrelated_mesh_edits_do_not_rescan_terrain_membership() {
    use super::super::terrain_sdf::TerrainCache;
    use crate::snapshot::{FoliageSnapshot, InstanceChange};
    let mut s = terrain_fixture();
    let mut cache = TerrainCache::default();
    let mut stamp =
        |s: &mut crate::snapshot::RenderSnapshot, rev: u64, events: Vec<InstanceChange>| {
            s.foliage = FoliageSnapshot::new(&s.instances, Arc::default())
                .with_instance_changes(rev, events);
            let token = cache.source_key(s, None);
            cache.update(s, token, true, &Default::default());
            token
        };
    let a = stamp(&mut s, 1, vec![]);
    let b = stamp(&mut s, 2, vec![]);
    assert_eq!(a, b, "a camera frame must not rescan all instances");
    let evt = |index| InstanceChange {
        index,
        object_id: 0,
        flags: InstanceChange::TRANSFORM,
    };
    assert_eq!(
        a,
        stamp(&mut s, 3, vec![evt(1)]),
        "moving water should not rescan terrain"
    );
    let c = stamp(&mut s, 4, vec![evt(0)]);
    assert_ne!(
        a, c,
        "check actual model/source if a terrain owner was touched"
    );
    assert_ne!(
        c,
        stamp(&mut s, 8, vec![]),
        "a gap in the source journal is fail-closed"
    );
}

#[test]
fn clipmap_cpu_source_survives_typed_arena_budget_rejection() {
    let s = terrain_fixture();
    let mut cache = super::super::terrain_sdf::TerrainCache::default();
    cache.request_proxy(true);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while cache.prepared.is_none() {
        cache.update(&s, 11, true, &Default::default());
        assert!(std::time::Instant::now() < deadline, "{:?}", cache.status);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(cache.typed().is_some());
    cache.reject_proxy("simulated ray arena capacity refusal".into());
    assert!(cache.prepared.is_some() && cache.typed().is_none() && !cache.status.ready);
    cache.request_proxy(false);
    cache.update(&s, 11, true, &Default::default());
    assert!(cache.prepared.is_some() && cache.typed().is_none());
    cache.request_proxy(true);
    assert!(cache.typed().is_some() && !cache.status.ready);
}

#[test]
#[ignore = "requires a physical GPU; run serially with runtime overrides unset"]
fn clipmap_live_no_ray_consumer_hot_switch_no_terrain_and_abort_gpu() {
    use crate::stage::SdfClipmapPhase as Phase;
    use graphon_runtime_config::{Key, Overrides, Value};
    let mut prefs = Overrides::default();
    let runtime = graphon_runtime_config::install_editor(&prefs);
    assert!(Key::SdfClipmap.external().is_none() && Key::TerrainSdf.external().is_none());
    let mut live = |key: Key, on| {
        prefs.set(key, Value::Bool(on)).unwrap();
        runtime.apply_live(key, &prefs);
        assert_eq!(key.enabled(), on);
    };
    let mut s = terrain_fixture();
    s.gi_enabled = false;
    s.ssr_enabled = false;
    s.indirect_enabled = false;
    s.ssao.enabled = false;
    s.shadows.contact.enabled = false;
    s.debug_view = crate::DebugView::Final;
    assert!(!super::super::needs_gi_proxies(&s));
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::VULKAN,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let a = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    assert!(matches!(
        a.get_info().device_type,
        wgpu::DeviceType::DiscreteGpu | wgpu::DeviceType::IntegratedGpu
    ));
    let (d, q) = pollster::block_on(a.request_device(&wgpu::DeviceDescriptor {
        required_limits: graphon_gfx::desktop_limits(&a),
        ..Default::default()
    }))
    .unwrap();
    let fmt = wgpu::TextureFormat::Bgra8UnormSrgb;
    let size = (96, 64);
    let dst = d.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: fmt,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = dst.create_view(&Default::default());
    let mut r = crate::Renderer::new(&d, fmt, size, 1.);
    let submit = |r: &mut crate::Renderer, s: &crate::snapshot::RenderSnapshot| {
        q.submit(r.render_batched(&d, &q, s, &view, size, false));
        d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    };
    live(Key::SdfClipmap, false);
    submit(&mut r, &s);
    assert_eq!(r.sdf_clipmap_status().phase, Phase::Disabled);
    assert!(r.sdf_clipmap_diagnostics().is_none());
    live(Key::SdfClipmap, true);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        submit(&mut r, &s);
        assert!(!r.terrain_sdf_status().ready && !r.resources.terrain_sdf_published);
        if r.sdf_clipmap_status().phase == Phase::Active {
            break;
        }
        assert_eq!(
            r.sdf_clipmap_status().phase,
            Phase::Preparing,
            "{:?}",
            r.sdf_clipmap_status()
        );
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let status = r.sdf_clipmap_status();
    assert_eq!(status.field_bytes, 12 << 20);
    assert_eq!(status.owned_terrain_bytes, status.terrain_payload_bytes);
    assert!(status.owned_terrain_bytes > 0 && status.frame.built == 8);
    let (_, fields) = r.sdf_clipmap_diagnostics().unwrap();
    assert!(fields
        .iter()
        .all(|t| t.format() == wgpu::TextureFormat::R16Float && t.width() == 128));
    let actual = clipmap_gpu_resident_counts(&d, &q, &r);
    assert_eq!(actual, r.sdf_clipmap_status().frame.resident_by_level);
    let discarded = r.render_batched(&d, &q, &s, &view, size, false);
    assert_eq!(r.sdf_clipmap_status().frame.resident, 16);
    assert_eq!(
        clipmap_gpu_resident_counts(&d, &q, &r),
        actual,
        "encoding is not submission"
    );
    drop(discarded);
    r.abort_frame();
    assert!(r.sdf_clipmap_diagnostics().is_none());
    submit(&mut r, &s);
    assert_eq!(
        r.sdf_clipmap_status().frame.resident,
        8,
        "aborted work must not be published"
    );
    assert_eq!(
        clipmap_gpu_resident_counts(&d, &q, &r),
        r.sdf_clipmap_status().frame.resident_by_level
    );
    // Transition to/from the existing P0.2 ray arena without resetting a single cached
    // brick. Allocation bytes of a borrowed source must not be charged twice.
    s.gi_enabled = true;
    s.probe_gi = false;
    live(Key::TerrainSdf, true);
    submit(&mut r, &s);
    assert!(r.terrain_sdf_status().ready && r.resources.terrain_sdf_published);
    assert_eq!(r.sdf_clipmap_status().owned_terrain_bytes, 0);
    assert_eq!(r.sdf_clipmap_status().frame.resident, 16);
    assert_eq!(
        clipmap_gpu_resident_counts(&d, &q, &r),
        r.sdf_clipmap_status().frame.resident_by_level
    );
    live(Key::TerrainSdf, false);
    s.gi_enabled = false;
    submit(&mut r, &s);
    assert!(!r.terrain_sdf_status().ready && !r.resources.terrain_sdf_published);
    assert!(r.sdf_clipmap_status().owned_terrain_bytes > 0);
    assert_eq!(r.sdf_clipmap_status().frame.resident, 24);
    assert_eq!(
        clipmap_gpu_resident_counts(&d, &q, &r),
        r.sdf_clipmap_status().frame.resident_by_level
    );
    live(Key::SdfClipmap, false);
    submit(&mut r, &s);
    assert_eq!(r.sdf_clipmap_status().cache_bytes, 0);
    assert!(r.sdf_clipmap_diagnostics().is_none());
    live(Key::SdfClipmap, true);
    let mut cooked_without_terrain = s.instances.iter().cloned().collect::<Vec<_>>();
    cooked_without_terrain.remove(0);
    s.instances = cooked_without_terrain.into();
    submit(&mut r, &s);
    assert_eq!(r.sdf_clipmap_status().phase, Phase::NoTerrain);
    assert_eq!(r.sdf_clipmap_status().cache_bytes, 0);
    live(Key::SdfClipmap, false);
    submit(&mut r, &s);
    assert!(r.sdf_clipmap_diagnostics().is_none());
}

/// Independent count of accessible world bricks in the *GPU* buffers, not the
/// scheduler's prediction. A matching generation alone does not establish residency.
fn clipmap_gpu_resident_counts(d: &wgpu::Device, q: &wgpu::Queue, r: &crate::Renderer) -> [u32; 3] {
    let (b, _) = r.sdf_clipmap_diagnostics().unwrap();
    let nt = b.tags.size();
    let ne = b.expected.size();
    let read = d.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 64 + nt + ne,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = d.create_command_encoder(&Default::default());
    enc.copy_buffer_to_buffer(b.params, 0, &read, 0, 64);
    enc.copy_buffer_to_buffer(b.tags, 0, &read, 64, nt);
    enc.copy_buffer_to_buffer(b.expected, 0, &read, 64 + nt, ne);
    q.submit([enc.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    read.slice(..)
        .map_async(wgpu::MapMode::Read, move |v| tx.send(v).unwrap());
    d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let m = read.slice(..).get_mapped_range().unwrap();
    let words = m
        .chunks_exact(4)
        .map(|p| u32::from_le_bytes(p.try_into().unwrap()))
        .collect::<Vec<_>>();
    drop(m);
    read.unmap();
    let mut count = [0; 3];
    if words[12] == 0 {
        return count;
    }
    for slot in 0..12288 {
        let l = slot / 4096;
        let cell = [slot & 15, (slot >> 4) & 15, (slot >> 8) & 15];
        let off = 16 + slot * 4;
        let tag = &words[off..off + 4];
        if tag[3] != 0
            && tag[3] == words[16 + 12288 * 4 + slot]
            && (0..3).all(|a| {
                let p = tag[a] as i32;
                let lo = words[l * 4 + a] as i32;
                (lo..lo + 16).contains(&p) && p.rem_euclid(16) as usize == cell[a]
            })
        {
            count[l] += 1;
        }
    }
    count
}

#[test]
fn terrain_sdf_packed_arena_preserves_unrelated_sphere_obb_and_triangle_header() {
    let s = terrain_fixture();
    let opt = ProxyBvhOptions::default();
    let old = super::super::build_gi_scene_with_options(&s, opt).0;
    let field = super::super::terrain_sdf::prepare_for_test(&s).unwrap();
    let new = super::super::build_gi_scene_with_terrain(&s, opt, Some(&field)).0;
    assert_eq!(field.owners.len(), 1);
    assert_eq!(field.replaced_obbs, 1);
    assert_eq!((old[0], old[1]), (1., 2.));
    assert_eq!(new[0], 1.);
    assert_eq!(new[1] as usize, 1 + field.field.tiles.len());
    assert_eq!(slot(&old, 1), slot(&new, 1)); // nonterrain sphere
    let water = 2 + field.field.tiles.len() * 4;
    assert_eq!(
        &old[(2 + 4) * 4..(2 + 8) * 4],
        &new[water * 4..(water + 4) * 4]
    ); // unchanged Water OBB
    assert_eq!(&old[old.len() - 12..], &new[new.len() - 12..]);
    let mat = new[3] as usize;
    let start = 1 + new[0] as usize + 4 * new[1] as usize + 2 * new[2] as usize;
    assert_eq!(mat - start, field.field.words.len());
    let split = super::super::build_gi_proxy_sections(&s, opt, Some(&field), false).0;
    assert_eq!(&split[..4 * start], &new[..4 * start]);
    assert_eq!(&split[4 * start..], &new[4 * mat..]);
    assert_eq!(split.len() + 4 * field.field.words.len(), new.len());
    for (i, tile) in field.field.tiles.iter().enumerate() {
        assert_eq!(slot(&new, 2 + 4 * i)[3], -1.);
        assert_eq!(
            slot(&new, 3 + 4 * i)[3] as usize,
            start + tile.start as usize
        );
    }
    assert_eq!(4 * (mat + 3 * (new[0] + new[1]) as usize), new.len());
}

#[test]
fn terrain_sdf_async_replacement_is_fail_closed_across_bake_invalidation_and_budget_rejection() {
    use super::super::terrain_sdf::TerrainCache;
    let mut scene = terrain_fixture();
    let disabled = std::collections::HashSet::new();
    let mut cache = TerrainCache::default();
    cache.update(&scene, 1, true, &disabled);
    assert!(cache.status.pending && !cache.status.ready && cache.prepared.is_none());
    // A render snapshot changes before the first result is consumed.
    let mut moved = scene.instances.iter().cloned().collect::<Vec<_>>();
    moved[0].model = Mat4::from_translation(Vec3::new(192., 0., 0.));
    scene.instances = moved.into();
    cache.update(&scene, 2, true, &disabled);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while cache.prepared.is_none() && std::time::Instant::now() < deadline {
        cache.update(&scene, 2, true, &disabled);
        assert!(cache.status.reason.is_none(), "{:?}", cache.status);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let field = cache.prepared.as_ref().unwrap();
    assert!(
        field.field.tiles.iter().all(|t| t.min[0] > 100.),
        "superseded generation leaked"
    );
    assert!(!cache.status.ready, "CPU completion is not GPU publication");
    cache.reject("simulated device budget".into());
    cache.update(&scene, 2, true, &disabled);
    assert!(!cache.status.ready && !cache.status.pending && cache.prepared.is_none());
    assert_eq!(
        super::super::build_gi_scene_with_terrain(
            &scene,
            Default::default(),
            cache.prepared.as_ref()
        )
        .0,
        super::super::build_gi_scene_with_options(&scene, Default::default()).0
    );
    cache.update(&scene, 2, false, &disabled);
    assert!(cache.prepared.is_none() && !cache.status.ready);
}

#[test]
#[ignore = "requires a physical GPU"]
fn terrain_sdf_gpu_proxy_consumers_match_independent_ramp_and_hole() {
    let s = terrain_fixture();
    let opt = ProxyBvhOptions::default();
    let field = super::super::terrain_sdf::prepare_for_test(&s).unwrap();
    let arena = super::super::build_gi_scene_with_terrain(&s, opt, Some(&field)).0;
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .unwrap();
    assert!(matches!(
        adapter.get_info().device_type,
        wgpu::DeviceType::DiscreteGpu | wgpu::DeviceType::IntegratedGpu
    ));
    let (d, q) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let buffer = || {
        d.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 64,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        })
    };
    let (a, b) = (buffer(), buffer());
    let mut residency = super::super::terrain_sdf::TerrainCache::default();
    residency.prepared = Some(super::super::terrain_sdf::prepare_for_test(&s).unwrap());
    assert!(residency.needs_payload(&a, 16));
    residency.published(&a, 16);
    assert!(!residency.needs_payload(&a, 16));
    assert!(residency.needs_payload(&a, 32) && residency.needs_payload(&b, 16));
    residency.revision += 1;
    assert!(residency.needs_payload(&a, 16));
    // Ray directly on a tile seam and both sides of it. Last three expose a hole inside
    // the old giant OBB, an unaffected Water AABB and the unrelated sphere.
    let samples = [
        (-8., -6., 6.),
        (-0.001, -6., 6.),
        (0., -6., 6.),
        (0.001, -6., 6.),
        (-16., -8., 6.),
        (2., -9., 2.),
        (13., 6., 6.),
        (60., 3., 6.),
        (90., 0., 6.),
    ];
    let rays = samples.map(|(x, z, t)| [x, 4., z, t, 0., -1., 0., 0.]);
    let update = include_str!("../../../../../shaders/ambient_cube_update.wgsl");
    let shader = GPU_QUERY
        .replace(
            "#import \"proxy_shading.wgsl\"",
            &format!("{update}\n#import \"world_cascade.wgsl\""),
        )
        .replace(
            "result.audit = vec4f(pt_audit_proxy);",
            r#"
            let column=vec2i(floor(ray.xz));
            let below=ac_classify(vec3i(column.x,-32,column.y),0u,1);
            let above=ac_classify(vec3i(column.x,4,column.y),0u,1);
            result.audit.z=f32(below.flags.z);
            result.audit.w=f32(above.flags.z);
            if hit.t>0.0 {
                result.audit.x=ws_intersect(hit.id,ray.xyz,rd);
                result.audit.y=select(0.,1.,ac_blocks(hit.id,ray.xyz,rd*ray.w,vec3f(0.,1.,0.)));
            }
        "#,
        );
    let rows = gpu_queries_source(&d, &q, arena, &rays, opt, &shader);
    let baseline = gpu_queries(
        &d,
        &q,
        super::super::build_gi_scene_with_options(&s, opt).0,
        &rays,
        opt,
    );
    let mut corrected = 0u32;
    for ((x, z, cap), row) in samples.into_iter().zip(&rows) {
        let t = if x == 90. {
            Some(3.)
        } else if x == 60. {
            Some(2.)
        } else if x + z <= 0. && x >= -17. && z >= -17. {
            Some(4. - (x + 17.) / 17.)
        } else {
            None
        };
        let expected = t.filter(|t| *t <= cap);
        assert_eq!(row[3] > 0., expected.is_some(), "x={x},z={z} t={}", row[3]);
        assert_eq!(row[5] > 0., t.is_some_and(|v| v < cap));
        if x < 30. {
            let below_x = x.floor() + 0.5;
            let below_z = z.floor() + 0.5;
            let solid = below_x >= -17. && below_z >= -17. && below_x + below_z <= 0.;
            assert_eq!(row[22] == 4., solid, "deep column at {x},{z}");
            assert_eq!(row[23], 0., "above-terrain center wrongly rejected {x},{z}");
        }
        if let Some(t) = expected {
            assert!(
                (t - row[3]).abs() < 4e-4 && (t - row[20]).abs() < 4e-4,
                "({x},{z}) {t} {:?}",
                &row[20..]
            );
            assert_eq!(row[21] > 0., t < cap);
            if x < 30. {
                let n = Vec3::new(-1. / 17., 1., 0.).normalize();
                assert!(Vec3::from_slice(&row[..3]).dot(n) > 0.99999);
                assert_eq!(&row[8..11], s.instances[0].material.albedo.as_ref());
            }
        }
        let old = baseline[rays.iter().position(|v| v[0] == x && v[2] == z).unwrap()][3];
        corrected += u32::from((old - row[3]).abs() > 0.01);
    }
    assert!(
        corrected >= 5,
        "fixture should detect the original solid-bounds error"
    );
    // Two actual terrain surfaces enclose a column whose solid sign cannot be
    // inferred. Reject reuse there; do not turn the open air segment into a blocker.
    let mut shelf_scene = s;
    let mut objects = shelf_scene.instances.to_vec();
    let mut shelf = objects[0].clone();
    shelf.object_id = 99;
    shelf.model = Mat4::from_translation(Vec3::new(0., 3., 0.));
    objects.push(shelf);
    shelf_scene.instances = objects.into();
    let shelf_field = super::super::terrain_sdf::prepare_for_test(&shelf_scene).unwrap();
    let shelf_arena =
        super::super::build_gi_scene_with_terrain(&shelf_scene, opt, Some(&shelf_field)).0;
    let source = GPU_QUERY
        .replace("#import \"proxy_shading.wgsl\"", update)
        .replace(
            "result.audit = vec4f(pt_audit_proxy);",
            r#"
        result.audit.x=f32(ac_classify(vec3i(-10,1,-10),0u,1).flags.z);
        result.audit.y=f32(ac_classify(vec3i(-10,4,-10),0u,1).flags.z);
        for(var id=u32(proxies[0].x);id<u32(proxies[0].x+proxies[0].y);id++){
            if ac_blocks(id,ray.xyz,rd*ray.w,vec3f(0.,1.,0.)){result.audit.z=1.;}
        }"#,
        );
    let output = gpu_queries_source(
        &d,
        &q,
        shelf_arena,
        &[[-9.5, 1.5, -9.5, 0.75, 1., 0., 0., 0.]],
        opt,
        &source,
    );
    assert_eq!(
        &output[0][20..23],
        &[4.0, 0.0, 0.0],
        "uncertain donor is separate from physical ray visibility"
    );
    assert!(output[0][3] < 0. && output[0][5] == 0.);
    eprintln!(
        "terrain GPU: adapter={} rays={} corrected={} tile-owner leaves={}",
        adapter.get_info().name,
        rays.len(),
        corrected,
        field.field.tiles.len()
    );
}

const CENTERS: [[f32; 3]; 9] = [
    [20.0, 0.0, 0.0], // Built-in sphere.
    [6.0, 0.0, 0.0],
    [9.0, 0.0, 0.0],
    [12.0, 0.0, 0.0],
    [6.0, -3.0, 0.0],
    [-6.0, 0.0, 0.0],
    [-9.0, 0.0, 0.0],
    [-12.0, 0.0, 0.0],
    [-6.0, -3.0, 0.0],
];
const SPHERES: usize = 5;
const RAYS: [([f32; 4], Option<usize>); 14] = [
    ([-6.0, 5.0, 0.0, 10.0], Some(5)), // Both boxes lie on this ray.
    ([-9.0, 5.0, 0.0, 10.0], Some(6)),
    ([-12.0, 5.0, 0.0, 10.0], Some(7)),
    ([-6.0, -1.0, 0.0, 10.0], Some(8)),
    ([6.0, 5.0, 0.0, 10.0], Some(1)), // Both forward spheres lie on this ray.
    ([9.4, 5.0, 0.2, 10.0], Some(2)), // Non-axial normal.
    ([12.0, 5.0, 0.0, 10.0], Some(3)),
    ([6.0, -1.0, 0.0, 10.0], Some(4)),
    ([20.0, 5.0, 0.0, 10.0], Some(0)),
    ([-6.0, 5.0, 0.0, 4.25], None),
    ([-6.0, 5.0, 0.0, 4.75], Some(5)),
    ([6.0, 5.0, 0.0, 4.0], None),
    ([6.0, 5.0, 0.0, 4.5], Some(1)),
    ([9.7, 5.0, 0.7, 10.0], None), // Inside the sphere AABB, outside the sphere.
];

fn material(id: usize) -> [[f32; 4]; 3] {
    let v = (id + 1) as f32 / 16.0;
    [
        [v, 0.25, 0.5, v],
        [v * 0.5, 0.125, 0.25, v],
        [v, 1.0 + v, 0.0, 0.0],
    ]
}

fn mixed_arena(options: ProxyBvhOptions) -> Vec<f32> {
    let mut snapshot = snap_with(
        Arc::new(MeshLibrary::procedural()),
        MeshId::CUBE,
        Mat4::IDENTITY,
    );
    let prototype = snapshot.instances[0].clone();
    // Boxes precede all forward spheres; the two classes occupy disjoint
    // spatial leaves. The explicit MeshId::SPHERE still belongs at ID 0.
    snapshot.instances = (SPHERES..CENTERS.len())
        .chain(1..SPHERES)
        .chain([0])
        .map(|id| {
            let mut instance = prototype.clone();
            instance.model = Mat4::from_translation(Vec3::from_array(CENTERS[id]));
            instance.prev_model = instance.model;
            instance.object_id = (id + 1) as _;
            instance.material.forward = (1..SPHERES).contains(&id);
            if id == 0 {
                instance.mesh = MeshId::SPHERE;
            }
            let [albedo_metal, emit_trans, ext] = material(id);
            instance.material.albedo = Vec3::from_slice(&albedo_metal[..3]);
            instance.material.metalness = albedo_metal[3];
            instance.material.emissive_intensity = 0.5;
            instance.material.transmission = emit_trans[3];
            instance.material.roughness = ext[0];
            instance.material.ior = ext[1];
            instance
        })
        .collect::<Vec<_>>()
        .into();
    super::super::build_gi_scene_with_options(&snapshot, options).0
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Hit {
    id: usize,
    distance: f32,
    normal: [f32; 3],
}

// Analytic oracle for the fixture's vertical rays, independent of the packed
// bounds, inverse matrices and leaf IDs. Forward cube proxies are spheres
// with radius sqrt(3)/2; the other cubes are unit OBBs with no rotation.
fn intersect(ray: [f32; 4], id: usize) -> Option<Hit> {
    let [x, y, z] = CENTERS[id];
    let dx = ray[0] - x;
    let dz = ray[2] - z;
    let (top, normal) = if id < SPHERES {
        let radius = if id == 0 { 1.0 } else { 0.75f32.sqrt() };
        let h2 = radius * radius - dx * dx - dz * dz;
        if h2 < 0.0 {
            return None;
        }
        let h = h2.sqrt();
        (y + h, [dx / radius, h / radius, dz / radius])
    } else if dx.abs() <= 0.5 && dz.abs() <= 0.5 {
        (y + 0.5, [0.0, 1.0, 0.0])
    } else {
        return None;
    };
    let distance = ray[1] - top;
    (distance > 0.01 && distance <= ray[3]).then_some(Hit {
        id,
        distance,
        normal,
    })
}

fn closest(ray: [f32; 4], ids: impl IntoIterator<Item = usize>) -> Option<Hit> {
    ids.into_iter()
        .filter_map(|id| intersect(ray, id))
        .min_by(|a, b| a.distance.total_cmp(&b.distance))
}

fn slot(arena: &[f32], index: usize) -> [f32; 4] {
    arena[index * 4..index * 4 + 4].try_into().unwrap()
}

fn candidates(arena: &[f32], ray: [f32; 4]) -> Vec<usize> {
    let base = 1 + arena[0] as usize + 4 * arena[1] as usize;
    let [x, y, z, limit] = ray;
    let mut ids = Vec::new();
    let mut stack = vec![0];
    while let Some(node) = stack.pop() {
        let start = base + 2 * node;
        let lo = slot(arena, start);
        let hi = slot(arena, start + 1);
        if !(lo[0] <= x
            && x <= hi[0]
            && lo[2] <= z
            && z <= hi[2]
            && y - lo[1] >= 0.0
            && y - hi[1] <= limit)
        {
            continue;
        }
        if lo[3] < 0.0 {
            ids.extend(
                slot(arena, start + 2)[..hi[3] as usize]
                    .iter()
                    .map(|&id| id as usize),
            );
        } else {
            stack.push(hi[3] as usize);
            stack.push(lo[3] as usize);
        }
    }
    ids
}

#[test]
fn mixed_proxy_leaf_ids_match_brute_force() {
    let arena = mixed_arena(ProxyBvhOptions::default());
    assert_eq!((arena[0] as usize, arena[1] as usize), (SPHERES, 4));
    let materials = arena[3] as usize;
    for (ray, expected_id) in RAYS {
        let all = closest(ray, 0..CENTERS.len());
        assert_eq!(all.map(|hit| hit.id), expected_id, "fixture ray {ray:?}");
        let leaf_ids = candidates(&arena, ray);
        let culled = closest(ray, leaf_ids.iter().copied());
        assert_eq!(culled, all, "ray {ray:?}, leaf IDs {leaf_ids:?}");
        let blocks = |id| intersect(ray, id).is_some_and(|hit| hit.distance < ray[3]);
        assert_eq!(
            leaf_ids.iter().copied().any(blocks),
            (0..CENTERS.len()).any(blocks),
            "shadow segment {ray:?}"
        );
        if let Some(hit) = culled {
            let first = materials + hit.id * 3;
            let packed: [[f32; 4]; 3] = std::array::from_fn(|i| slot(&arena, first + i));
            assert_eq!(
                packed,
                material(hit.id),
                "packed material for ID {}",
                hit.id
            );
        }
    }
}

const GPU_QUERY: &str = r#"
#import "proxy_shading.wgsl"

struct Probe {
    normal_t: vec4f,
    status: vec4f,
    albedo_metal: vec4f,
    emit_trans: vec4f,
    extension: vec4f,
    audit: vec4f,
}
struct ProbeRay { origin_limit: vec4f, direction: vec4f }
@group(1) @binding(10) var<storage, read> rays: array<ProbeRay>;
@group(1) @binding(11) var<storage, read_write> probes: array<Probe>;

@compute @workgroup_size(1)
fn check_proxies(@builtin(global_invocation_id) index: vec3u) {
    let ray = rays[index.x].origin_limit;
    let rd = rays[index.x].direction.xyz;
    let hit = hit_proxies_bounded(ray.xyz, rd, ray.w);
    var result: Probe;
    result.normal_t = vec4f(hit.n, hit.t);
    let blocked = proxy_visible(ray.xyz, rd, ray.w);
    result.status = vec4f(f32(hit.id), select(0.0, 1.0, blocked), 0.0, 0.0);
    result.audit = vec4f(pt_audit_proxy);
    if hit.t > 0.0 {
        let material = proxy_material(hit.id);
        result.albedo_metal = material.albedo_metal;
        result.emit_trans = material.emissive;
        result.extension = material.ext;
    }
    probes[index.x] = result;
}
"#;

#[test]
#[ignore = "requires a hardware GPU"]
fn mixed_proxy_shader_matches_brute_force() {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .expect("hardware GPU adapter");
    let info = adapter.get_info();
    assert!(matches!(
        info.device_type,
        wgpu::DeviceType::DiscreteGpu | wgpu::DeviceType::IntegratedGpu
    ));
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();

    let vertical = RAYS.map(|(ray, _)| [ray[0], ray[1], ray[2], ray[3], 0.0, -1.0, 0.0, 0.0]);
    let tied = [3.499, 3.5, 4.0].map(|max| [4.0, 0.0, 0.0, max, -1.0, 0.0, 0.0, 0.0]);
    let mut baseline = [None, None];
    let mut variants = 0;
    for options in [
        ProxyBvhOptions::default(),
        ProxyBvhOptions {
            near_first: true,
            ..Default::default()
        },
        ProxyBvhOptions {
            sah: true,
            ..Default::default()
        },
        ProxyBvhOptions {
            near_first: true,
            sah: true,
            ..Default::default()
        },
        ProxyBvhOptions {
            threaded: true,
            ..Default::default()
        },
        ProxyBvhOptions {
            threaded: true,
            sah: true,
            ..Default::default()
        },
        ProxyBvhOptions {
            vector_box: true,
            ..Default::default()
        },
        ProxyBvhOptions {
            threaded: true,
            vector_box: true,
            ..Default::default()
        },
    ] {
        variants += 1;
        let actual = gpu_queries(&device, &queue, mixed_arena(options), &vertical, options);
        let tie_result = gpu_queries(&device, &queue, tie_arena(options), &tied, options);
        if !options.near_first {
            let i = usize::from(options.sah);
            if options.threaded || options.vector_box {
                let (expected, expected_ties) = baseline[i].as_ref().unwrap();
                // In addition to hit ID / distance / material / blocker,
                // all four node/primitive work counters must be unchanged.
                assert_eq!(&actual, expected, "{options:?}: mixed exact output/work");
                assert_eq!(
                    &tie_result, expected_ties,
                    "{options:?}: ties exact output/work"
                );
            } else {
                baseline[i] = Some((actual.clone(), tie_result.clone()));
            }
        }
        for (row, (ray, expected_id)) in actual.into_iter().zip(RAYS) {
            let all = closest(ray, 0..CENTERS.len());
            assert_eq!(all.map(|hit| hit.id), expected_id, "fixture ray {ray:?}");
            check_result(row, all, all.is_some(), options, ray);
        }

        // Two touching front planes at x=0.5 in opposite median leaves.
        // Negative-X sign order sees the box first, but the original median
        // winner is the built-in sphere. The tNear == best_t leaf remains legal.
        let actual = tie_result;
        let nearest = Hit {
            id: 0,
            distance: 3.5,
            normal: [1.0, 0.0, 0.0],
        };
        check_result(actual[0], None, false, options, [4.0, 0.0, 0.0, 3.499]);
        check_result(
            actual[1],
            Some(nearest),
            false,
            options,
            [4.0, 0.0, 0.0, 3.5],
        );
        check_result(
            actual[2],
            Some(nearest),
            true,
            options,
            [4.0, 0.0, 0.0, 4.0],
        );
    }
    println!(
        "{} {:?}: {} mixed/tie/range queries matched in each of {variants} modes",
        info.name,
        info.backend,
        RAYS.len() + tied.len()
    );
}

fn check_result(
    actual: [f32; 24],
    expected: Option<Hit>,
    blocked: bool,
    options: ProxyBvhOptions,
    ray: [f32; 4],
) {
    assert_eq!(
        actual[5],
        if blocked { 1.0 } else { 0.0 },
        "{options:?}: blocker for {ray:?}"
    );
    if let Some(hit) = expected {
        assert_eq!(
            actual[4], hit.id as f32,
            "{options:?}: nearest ID for {ray:?}"
        );
        assert!(
            (actual[3] - hit.distance).abs() < 1e-4,
            "{options:?}: {actual:?} != {hit:?}"
        );
        for (a, b) in actual[..3].iter().zip(hit.normal) {
            assert!((*a - b).abs() < 1e-4, "{options:?}: {actual:?} != {hit:?}");
        }
        assert_eq!(
            &actual[8..20],
            material(hit.id).as_flattened(),
            "material for {ray:?}"
        );
    } else {
        assert_eq!(actual[3], -1.0, "{options:?}: bounded miss {ray:?}");
    }
}

fn tie_arena(options: ProxyBvhOptions) -> Vec<f32> {
    let mut snapshot = snap_with(
        Arc::new(MeshLibrary::procedural()),
        MeshId::CUBE,
        Mat4::IDENTITY,
    );
    let prototype = snapshot.instances[0].clone();
    snapshot.instances = [
        (-0.5, 0.0),
        (-13.0, 3.0),
        (-12.0, 3.0),
        (-11.0, 3.0),
        (0.0, 0.0),
        (11.0, 3.0),
        (12.0, 3.0),
        (13.0, 3.0),
    ]
    .into_iter()
    .enumerate()
    .map(|(id, (x, y))| {
        let mut instance = prototype.clone();
        instance.object_id = (id + 1) as _;
        instance.model = Mat4::from_translation(Vec3::new(x, y, 0.0));
        instance.prev_model = instance.model;
        if id == 0 {
            instance.mesh = MeshId::SPHERE;
        }
        let [albedo_metal, emit_trans, ext] = material(id);
        instance.material.albedo = Vec3::from_slice(&albedo_metal[..3]);
        instance.material.metalness = albedo_metal[3];
        instance.material.emissive_intensity = 0.5;
        instance.material.transmission = emit_trans[3];
        instance.material.roughness = ext[0];
        instance.material.ior = ext[1];
        instance
    })
    .collect::<Vec<_>>()
    .into();
    let (arena, stats, _) = super::super::build_gi_scene_with_options(&snapshot, options);
    assert!(stats.leaves >= 2 && stats.max_depth <= 30);
    arena
}

fn gpu_queries(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    arena: Vec<f32>,
    query_rays: &[[f32; 8]],
    options: ProxyBvhOptions,
) -> Vec<[f32; 24]> {
    gpu_queries_source(device, queue, arena, query_rays, options, GPU_QUERY)
}

fn gpu_queries_source(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    arena: Vec<f32>,
    query_rays: &[[f32; 8]],
    options: ProxyBvhOptions,
    source: &str,
) -> Vec<[f32; 24]> {
    let source = crate::resources::try_resolve_imports(source)
        .unwrap()
        .replace(
            "const PROXY_NEAR_FIRST: bool = true;",
            "const PROXY_NEAR_FIRST: bool = false;",
        )
        .replace(
            "const PROXY_MEDIAN_RANKS: bool = true;",
            "const PROXY_MEDIAN_RANKS: bool = false;",
        )
        .replace(
            "const PROXY_THREADED: bool = true;",
            "const PROXY_THREADED: bool = false;",
        )
        .replace(
            "const PROXY_VECTOR_BOX: bool = true;",
            "const PROXY_VECTOR_BOX: bool = false;",
        );
    gpu_queries_compiled(
        device,
        queue,
        arena,
        query_rays,
        &options.specialize(&source),
        (1, 9),
        3,
    )
}

/// Submit the production shader functions, not a CPU emulation. The Hybrid and
/// legacy imports publish their arena at different group/binding coordinates.
fn gpu_queries_compiled(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    arena: Vec<f32>,
    query_rays: &[[f32; 8]],
    source: &str,
    (arena_group, arena_binding): (u32, u32),
    audit_page: u32,
) -> Vec<[f32; 24]> {
    let storage = |label, values: Vec<f32>| {
        let bytes: Vec<_> = values.into_iter().flat_map(f32::to_ne_bytes).collect();
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(label),
            contents: &bytes,
            usage: BufferUsages::STORAGE,
        })
    };
    let proxies = storage("packed mixed proxies", arena);
    let rays = storage(
        "mixed proxy rays",
        query_rays.iter().flatten().copied().collect(),
    );
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("production mixed proxy queries"),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("mixed proxy conformance"),
        layout: None,
        module: &module,
        entry_point: Some("check_proxies"),
        compilation_options: wgpu::PipelineCompilationOptions {
            constants: &[("PT_AUDIT_PAGE", f64::from(audit_page))],
            ..Default::default()
        },
        cache: None,
    });
    let stride = 6 * 16;
    let size = (stride * query_rays.len()) as u64;
    let buffer = |label, usage| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage,
            mapped_at_creation: false,
        })
    };
    let output = buffer(
        "proxy query results",
        BufferUsages::STORAGE | BufferUsages::COPY_SRC,
    );
    let readback = buffer(
        "proxy query readback",
        BufferUsages::COPY_DST | BufferUsages::MAP_READ,
    );
    let empty: Vec<_> = (0..arena_group)
        .map(|g| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &pipeline.get_bind_group_layout(g),
                entries: &[],
            })
        })
        .collect();
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(arena_group),
        entries: &[
            wgpu::BindGroupEntry {
                binding: arena_binding,
                resource: proxies.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 10,
                resource: rays.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 11,
                resource: output.as_entire_binding(),
            },
        ],
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        for (i, empty) in empty.iter().enumerate() {
            pass.set_bind_group(i as u32, empty, &[]);
        }
        pass.set_bind_group(arena_group, &group, &[]);
        pass.dispatch_workgroups(query_rays.len() as u32, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&output, 0, &readback, 0, size);
    queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    readback
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| tx.send(result).unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let mapped = readback.slice(..).get_mapped_range().unwrap();
    let results = mapped
        .chunks_exact(stride)
        .map(|row| {
            std::array::from_fn(|i| f32::from_ne_bytes(row[i * 4..i * 4 + 4].try_into().unwrap()))
        })
        .collect();
    drop(mapped);
    readback.unmap();
    results
}

mod hybrid;
mod segment_masks;

mod geometry_cache;
mod ssrtgi;

#[test]
fn ssrtgi_hybrid_is_deliberate_and_has_a_world_flags_abi() {
    use graphon_runtime_config::Key;
    let _ = Key::SsrtgiHybrid;
    assert_eq!(
        crate::resources::FRAME_SSRTGI_WORLD_FLAGS_OFFSET + 4,
        crate::resources::FRAME_UNIFORM_SIZE
    );
}
