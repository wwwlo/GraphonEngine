//! Тесты stage: pt_scene_tests (ключи сцен) + tests_41c (блоки кастомных параметров) (этап R6: механический вынос без изменения логики).

mod compact_skin_consumers;
mod compact_skin_gpu;
mod fog_phase_gpu;
mod fog_slice_depth;
mod ibl_bake;
mod post_chain_acceptance;
mod proxy_bvh;
mod smaa;
mod ssr_ray_distance_screen_gpu;
mod transparency_debug;
mod ycocg_switch;

#[test]
fn camera_lod_changes_invalidate_only_affected_instance_records() {
    use super::frame_data::{camera_lod_dirty_slots, InstanceRecordInput};

    let record = |lod, forced| InstanceRecordInput {
        planar_slot: 1,
        lod,
        forced,
        moved: false,
        bounds_inflate: 0.0,
        tess_stage2: false,
        camera_rejected: false,
        disable_sided_pbr: false,
    };
    let cached = [
        record(0, false),
        record(1, false),
        record(2, true),
        record(3, false),
    ];
    let unchanged = [(0, false), (1, false), (2, true), (3, false)];
    assert_eq!(camera_lod_dirty_slots(&unchanged, &cached).count(), 0);

    let moved_camera_lods = [(0, false), (2, false), (2, false), (3, false)];
    assert_eq!(
        camera_lod_dirty_slots(&moved_camera_lods, &cached).collect::<Vec<_>>(),
        vec![1, 2]
    );
}

#[test]
fn fog_integrates_view_slices_along_pixel_ray() {
    let shader = include_str!("../../../../shaders/fog_apply.wgsl");
    assert!(shader.contains("let ray_scale = length(frustum_ray_view(in.uv))"));
    // Both the ordinary march and the split cloud/fog composition integrate
    // metric overlap. A normalized froxel-coordinate span is not a distance.
    assert_eq!(shader.matches("fog_slice_overlap(").count(), 2);
    assert!(!shader.contains("0.5 + jz"));
}

#[cfg(test)]
mod telemetry_tests {
    #[test]
    fn frame_breakdowns_start_from_zero() {
        let prep = crate::stage::PrepBreakdown::default();
        assert_eq!(prep.frame_uniforms_ms, 0.0);
        assert_eq!(prep.scene_assets_ms, 0.0);
        assert_eq!(prep.cull_data_ms, 0.0);
        assert_eq!(prep.instance_records_ms, 0.0);
        assert_eq!(prep.gi_proxy_count, 0);

        let encode = crate::stage::EncodeBreakdown::default();
        assert_eq!(encode.setup_ms, 0.0);
        assert_eq!(encode.csm_ms, 0.0);
        assert_eq!(encode.prepare_uniforms_ms, 0.0);
        assert_eq!(encode.upload_finish_ms, 0.0);
        assert_eq!(encode.stages_wall_ms, 0.0);
        assert_eq!(encode.tail_ms, 0.0);
    }
}

#[cfg(test)]
mod pt_scene_tests {
    use crate::debug_view::DebugView;
    use crate::snapshot::{CameraSnapshot, InstanceSnapshot, MaterialSnapshot, RenderSnapshot};
    use glam::{Mat4, Vec3};

    #[test]
    fn stock_pbr_capacity_fallback_restores_canonical_routes_then_recovers() {
        use crate::resources::{PbrSlotPopulationCache, ShadowCasterCountsCache, MAX_GRAPH_DRAWS};
        let mut scene = snap_with_cube(Mat4::IDENTITY);
        scene.instances[0].material.cull = crate::shader_graph::SgCull::Back;
        scene.instances[0].sectioned = false;
        scene.instances[0].section = u32::MAX;
        let mut budget = crate::stage::pbr_budget::SidedBudget::default();
        budget.update(&scene, (MAX_GRAPH_DRAWS, MAX_GRAPH_DRAWS));
        assert!(budget.has_sided && !budget.disabled);
        let mut glass = scene.instances[0].clone();
        glass.transparent = true;
        glass.cast_shadows = false;
        for id in 0..MAX_GRAPH_DRAWS {
            glass.object_id = 100 + id as u64;
            scene.instances.push(glass.clone());
        }
        budget.update(&scene, (MAX_GRAPH_DRAWS, MAX_GRAPH_DRAWS));
        assert!(budget.disabled);
        budget.update(&scene, (MAX_GRAPH_DRAWS * 16, MAX_GRAPH_DRAWS * 16));
        assert!(
            !budget.disabled,
            "a supported 2049th draw must not change sided PBR"
        );
        let mesh_count = scene.meshes.len();
        let section_base = (0..=mesh_count as u32).collect::<Vec<_>>();
        let mut pbr = PbrSlotPopulationCache::default();
        let mut shadow = ShadowCasterCountsCache::default();
        for fallback in [false, true] {
            pbr.disable_sided_pbr = fallback;
            shadow.disable_sided_pbr = fallback;
            pbr.update(&scene.instances, mesh_count, None);
            let stock = scene.instances[0].mesh.0 as usize;
            assert_eq!(pbr.counts()[stock], u32::from(fallback));
            assert_eq!(
                shadow.update(&scene.instances, &section_base, None)[stock],
                u32::from(fallback)
            );
        }
        scene.instances.truncate(1);
        budget.update(&scene, (MAX_GRAPH_DRAWS, MAX_GRAPH_DRAWS));
        assert!(budget.has_sided && !budget.disabled);
    }

    fn snap_with_cube(model: Mat4) -> RenderSnapshot {
        snap_with(
            std::sync::Arc::new(crate::mesh::MeshLibrary::procedural()),
            crate::mesh::MeshId::CUBE,
            model,
        )
    }

    #[test]
    fn simulation_mesh_lod_raster_rt_geometry_parity() {
        use crate::mesh::{MeshId, MeshLibrary, MeshLod};
        use crate::simulation_mesh_lod::{select_simulation_mesh_lod, SimulationMeshQuality};
        let mut meshes = MeshLibrary::procedural();
        let base = meshes.asset(MeshId::CUBE).cpu.clone();
        let base_triangles = base.indices.len() as u64 / 3;
        let mut reduced = base.clone();
        reduced.indices.truncate(6);
        let mut coarse = base.clone();
        coarse.indices.truncate(3);
        assert!(meshes.replace_full(
            MeshId::CUBE,
            base,
            None,
            None,
            None,
            vec![],
            vec![
                MeshLod {
                    name: "reduced".into(),
                    cpu: reduced,
                    surfaces: vec![]
                },
                MeshLod {
                    name: "abstract".into(),
                    cpu: coarse,
                    surfaces: vec![]
                }
            ],
            vec![]
        ));
        let asset = meshes.asset(MeshId::CUBE);
        let reduced =
            select_simulation_mesh_lod(asset, None, SimulationMeshQuality::Reduced).unwrap();
        let coarse =
            select_simulation_mesh_lod(asset, None, SimulationMeshQuality::Abstract).unwrap();
        let mut snapshot = snap_with(std::sync::Arc::new(meshes), MeshId::CUBE, Mat4::IDENTITY);
        let mut second = snapshot.instances[0].clone();
        second.object_id = 42;
        second.model = Mat4::from_translation(Vec3::X * 4.);
        second.lod_override = Some(0);
        snapshot.instances.push(second);
        let mut cache = crate::raytracing::RaySceneCache::default();
        let mut history = std::collections::HashMap::new();
        const LIMIT: u64 = 16 * 1024 * 1024;
        for (pin, effective, triangles) in [
            (0, 0, base_triangles),
            (reduced, 1, 2),
            (coarse, 2, 1),
            (255, 2, 1),
            (0, 0, base_triangles),
        ] {
            snapshot.instances[0].lod_override = Some(pin);
            let lods = super::super::frame_data::select_frame_lods(&snapshot, &mut history);
            assert_eq!(lods, vec![(effective, true), (0, true)]);
            assert_eq!(
                snapshot
                    .meshes
                    .asset(MeshId::CUBE)
                    .lod_cpu(effective as usize)
                    .unwrap()
                    .indices
                    .len() as u64
                    / 3,
                triangles
            );
            assert!(cache.prepare(&snapshot, true, LIMIT, 16, false));
            let stats = cache.stats();
            assert_eq!(stats.instances, 2);
            assert_eq!(stats.blas_count, if effective == 0 { 1 } else { 2 });
            assert_eq!(
                stats.triangles,
                if effective == 0 {
                    base_triangles
                } else {
                    base_triangles + triangles
                }
            );
        }
        // Strategic: the removed instance disappears from TLAS, but its
        // neighbor sharing the base mesh remains valid.
        snapshot.instances.remove(0);
        assert!(cache.prepare(&snapshot, true, LIMIT, 16, false));
        assert_eq!(cache.stats().instances, 1);
        assert_eq!(cache.stats().triangles, base_triangles);
        snapshot.instances.clear();
        assert!(cache.prepare(&snapshot, true, LIMIT, 16, false));
        assert_eq!(cache.stats().instances, 0);
        assert_eq!(cache.stats().blas_count, 0);
    }

    #[test]
    fn planar_node_slot_contract_is_stable_and_fails_closed() {
        use crate::snapshot::{PlanarSnapshot, ReflectionPlaneSnapshot};
        let mut scene = snap_with_cube(Mat4::IDENTITY);
        let plane = |id, enabled| ReflectionPlaneSnapshot {
            id, capture: PlanarSnapshot { enabled, ..Default::default() },
        };
        scene.reflection_planes = vec![
            plane(9,true), plane(4,true), plane(2,false), plane(1,true), plane(6,true),
            plane(0,true), plane(3,true), plane(3,false),
        ];
        let a = scene.planar_slots();
        assert_eq!(a.for_material(None), 1);
        for (id, expected) in [(0,0),(1,2),(2,0),(3,0),(4,3),(6,4),(9,0),(999,0)] {
            assert_eq!(a.for_material(Some(id)), expected);
        }
        scene.reflection_planes.reverse();
        assert_eq!(a.routing_key(), scene.planar_slots().routing_key());
        scene.planar.enabled = true;
        assert_eq!(scene.planar_slots().for_material(None), 1);
        assert_eq!(a.routing_key(), scene.planar_slots().routing_key());
        scene.reflection_planes.retain(|p| p.id != 1);
        assert_eq!(scene.planar_slots().for_material(Some(1)), 0);
        assert_eq!(scene.planar_slots().for_material(Some(4)), 2);
    }

    #[test]
    fn triangle_scene_reuses_blas_and_refits_instances() {
        let mut snapshot = snap_with_cube(Mat4::IDENTITY);
        let mut second = snapshot.instances[0].clone();
        second.object_id = 42;
        second.model = Mat4::from_translation(Vec3::new(4.0, 0.0, 0.0));
        snapshot.instances.push(second);
        let mut cache = crate::raytracing::RaySceneCache::default();
        assert!(cache.prepare(&snapshot, true, 16 * 1024 * 1024, 16, false));
        assert_eq!(cache.header[3].to_bits(), 2);
        let geometry_len = cache.geometry().len();
        let geometry = cache
            .geometry()
            .iter()
            .flatten()
            .map(|x| x.to_bits())
            .collect::<Vec<_>>();
        let first = cache.tail[4][0].to_bits();
        assert_eq!(first, cache.tail[14][0].to_bits(), "instances share BLAS");
        assert_eq!(
            cache.geometry_upload_ranges(32, 16384),
            vec![0..geometry_len]
        );
        assert!(cache.geometry_upload_ranges(32, 16384).is_empty());
        snapshot.instances[1].model = Mat4::from_translation(Vec3::new(4.1, 0.0, 0.0));
        assert!(cache.prepare(&snapshot, true, 16 * 1024 * 1024, 16, false));
        assert_eq!(geometry_len, cache.geometry().len());
        assert_eq!(
            geometry,
            cache
                .geometry()
                .iter()
                .flatten()
                .map(|x| x.to_bits())
                .collect::<Vec<_>>()
        );
        assert!(cache.geometry_upload_ranges(32, 16384).is_empty());
        let root = (cache.header[1].to_bits() as usize) - geometry_len - 1;
        assert!((cache.tail[root + 1][0] - 4.6).abs() < 1e-5);
        assert!(
            !cache.geometry_upload_ranges(48, 16384).is_empty(),
            "proxy prefix relocation invalidates upload"
        );
        snapshot.instances.clear();
        assert!(cache.prepare(&snapshot, true, 16 * 1024 * 1024, 16, false));
        assert_eq!(cache.header[1].to_bits(), u32::MAX);
        assert_eq!(cache.header[3].to_bits(), 0);
        assert!(cache.tail.is_empty());
    }

    #[test]
    fn triangle_scene_incremental_blas_refit_and_allocation() {
        use crate::mesh::{self, MeshId};
        let mut snapshot = snap_with_cube(Mat4::IDENTITY);
        let mut second = snapshot.instances[0].clone();
        second.mesh = MeshId::PLANE;
        second.object_id = 42;
        snapshot.instances.push(second);
        let mut cache = crate::raytracing::RaySceneCache::default();
        const LIMIT: u64 = 16 * 1024 * 1024;
        assert!(cache.prepare(&snapshot, true, LIMIT, 16, false));
        let geometry_len = cache.geometry().len();
        let plane_root = cache.tail[14][0].to_bits();
        let cube_root = cache.tail[4][0].to_bits();
        let original = cache
            .geometry()
            .iter()
            .map(|s| s.map(f32::to_bits))
            .collect::<Vec<_>>();
        cache.geometry_upload_ranges(32, LIMIT);
        let mut cube = mesh::cube();
        for v in &mut cube.vertices {
            v[0] += 0.125;
        }
        assert!(std::sync::Arc::make_mut(&mut snapshot.meshes).replace(MeshId::CUBE, cube, None));
        assert!(cache.prepare(&snapshot, true, LIMIT, 16, false));
        assert_eq!(cache.geometry().len(), geometry_len);
        assert_eq!(cache.tail[14][0].to_bits(), plane_root);
        assert_eq!(cache.tail[4][0].to_bits(), cube_root);
        let ranges = cache.geometry_upload_ranges(32, LIMIT);
        assert_eq!(ranges.len(), 1);
        assert!(ranges[0].len() < geometry_len);
        for (i, s) in cache.geometry().iter().enumerate() {
            if !ranges[0].contains(&i) {
                assert_eq!(s.map(f32::to_bits), original[i]);
            }
        }
        let root = cache.header[1].to_bits() as usize - geometry_len - 1;
        assert!((cache.tail[root + 1][0] - 0.625).abs() < 1e-5);
        // Growing a BLAS must not relocate the other mesh.
        assert!(std::sync::Arc::make_mut(&mut snapshot.meshes).replace(
            MeshId::CUBE,
            mesh::sphere(16, 8),
            None
        ));
        assert!(cache.prepare(&snapshot, true, LIMIT, 16, false));
        assert_eq!(cache.tail[14][0].to_bits(), plane_root);
        assert_ne!(cache.tail[4][0].to_bits(), cube_root);
        let ranges = cache.geometry_upload_ranges(32, LIMIT);
        assert_eq!(ranges.len(), 1);
        assert!(ranges[0].start > plane_root as usize);
        // Remove the large BLAS; adding it back reuses available space.
        snapshot.instances.remove(0);
        assert!(cache.prepare(&snapshot, true, LIMIT, 16, false));
        assert_eq!(cache.tail[4][0].to_bits(), plane_root);
        assert!(cache.geometry_upload_ranges(32, LIMIT).is_empty());
    }

    #[test]
    fn triangle_scene_gpu_raw_allocations_and_dirty_candidates() {
        use crate::mesh::{self, MeshId};
        const LIMIT: u64 = 16 * 1024 * 1024;
        let mut snapshot = snap_with_cube(Mat4::IDENTITY);
        let mut second = snapshot.instances[0].clone();
        second.mesh = MeshId::PLANE;
        second.object_id = 42;
        snapshot.instances.push(second);
        let mut cache = crate::raytracing::RaySceneCache::default();
        cache.set_gpu_build(true);
        assert!(cache.prepare(&snapshot, true, LIMIT, 16, false));
        let ranges = cache.geometry_upload_ranges(32, LIMIT);
        let jobs = cache.build_jobs(1, &ranges, false);
        assert_eq!(jobs.len(), 2);
        for job in &jobs {
            assert!(job.force_rebuild);
            let root = job.scene[1] as usize - 1;
            assert!(cache.geometry()[root..root + job.nodes as usize * 3]
                .iter()
                .flatten()
                .all(|v| v.to_bits() == 0));
        }
        let tlas = cache.tlas_build_job(1).unwrap();
        assert_eq!(tlas.nodes, 3);
        assert!(tlas.force_rebuild);
        let root = tlas.scene[1] as usize - cache.geometry().len() - 1;
        assert!(cache.tail[root..root + 9]
            .iter()
            .flatten()
            .all(|v| v.to_bits() == 0));
        snapshot.instances[1].model = Mat4::from_translation(Vec3::X * 2.0);
        assert!(cache.prepare(&snapshot, true, LIMIT, 16, false));
        let ranges = cache.geometry_upload_ranges(32, LIMIT);
        assert!(ranges.is_empty());
        assert!(cache.build_jobs(1, &ranges, false).is_empty());
        assert!(!cache.tlas_build_job(1).unwrap().force_rebuild);
        assert_eq!(
            cache.tail_upload_ranges(),
            vec![0..root - 1, root + 9..cache.tail.len()]
        );
        let mut cube = mesh::cube();
        for v in &mut cube.vertices {
            v[0] += 0.125;
        }
        assert!(std::sync::Arc::make_mut(&mut snapshot.meshes).replace(MeshId::CUBE, cube, None));
        assert!(cache.prepare(&snapshot, true, LIMIT, 16, false));
        let ranges = cache.geometry_upload_ranges(32, LIMIT);
        let jobs = cache.build_jobs(1, &ranges, false);
        assert_eq!(jobs.len(), 1);
        assert!(
            !jobs[0].force_rebuild,
            "same topology is GPU quality candidate"
        );
        assert_eq!(cache.dirty_refit_jobs(1, &ranges).len(), 1);
        let ranges = cache.geometry_upload_ranges(48, LIMIT);
        assert!(cache.tlas_build_job(1).unwrap().force_rebuild);
        assert!(cache
            .build_jobs(1, &ranges, false)
            .iter()
            .all(|job| job.force_rebuild));
        // Switching the topology owner must not expose stale CPU/GPU nodes.
        cache.set_gpu_build(false);
        assert!(cache.prepare(&snapshot, true, LIMIT, 16, false));
        assert!(cache.tlas_build_job(1).is_none());
    }

    #[test]
    fn triangle_scene_limit_disables_backend_without_partial_header() {
        let snapshot = snap_with_cube(Mat4::IDENTITY);
        let mut cache = crate::raytracing::RaySceneCache::default();
        assert!(!cache.prepare(&snapshot, true, 32, 16, false));
        assert_eq!(cache.header, [0.0; 4]);
        assert!(cache.prepare(&snapshot, true, 16 * 1024 * 1024, 16, false));
        assert!(!cache.prepare(&snapshot, false, 16 * 1024 * 1024, 16, false));
        assert_eq!(cache.header, [0.0; 4]);
    }

    /// Тот же снапшот, но с произвольной библиотекой/мешем (тесты k-OBB).
    pub(super) fn snap_with(
        meshes: std::sync::Arc<crate::mesh::MeshLibrary>,
        mesh: crate::mesh::MeshId,
        model: Mat4,
    ) -> RenderSnapshot {
        let material = MaterialSnapshot {
            albedo: Vec3::ONE,
            roughness: 1.0,
            metalness: 0.0,
            emissive_intensity: 0.0,
            checker: false,
            ..Default::default()
        };
        RenderSnapshot {
            reset_history: false,
            scene_asset_shader_revision: 0,
            scene_asset_material_revision: 0,
            ui: None,
            time_s: 0.0,
            compute_graphs: Vec::new(),
            volume_graphs: Vec::new(),
            celestial: Default::default(),
            sky_source: crate::snapshot::SkySource::Procedural,
            fn_graphs: Vec::new(),
            material_pipelines: Vec::new(),
            free_light: None,
            free_compute: Vec::new(),
            custom_params: Default::default(),
            reflection_probes: Vec::new(),
            reflection_probes_enabled: false,
            meshes,
            textures: std::sync::Arc::new(crate::textures::TextureLibrary::with_white_layer()),
            textures_data: std::sync::Arc::new(crate::textures::TextureLibrary::with_white_layer()),
            camera: CameraSnapshot {
                position: Vec3::ZERO,
                view: Mat4::IDENTITY,
                inv_view: Mat4::IDENTITY,
                proj: Mat4::IDENTITY,
                view_proj: Mat4::IDENTITY,
                inv_view_proj: Mat4::IDENTITY,
                near: 0.1,
                far: 100.0,
            },
            instances: vec![InstanceSnapshot {
                mesh,
                model,
                prev_model: model,
                material,
                transparent: false,
                cast_shadows: true,
                skin_base: 0,
                section: 0,
                sectioned: false,
                object_id: 0,
                lod_override: None,
                lod_fade: 0.,
                morph_weights: Vec::new(),
                refl_probe: 0,
            }]
            .into(),
            foliage: Default::default(),
            camera_visibility: Vec::new(),
            skin_palette: vec![],
            skin_skeleton_overrides: Default::default(),
            particles: Default::default(),
            particles_enabled: true,
            decals: vec![],
            sun: None,
            ambient_sky: Vec3::ZERO,
            ambient_ground: Vec3::ZERO,
            lights: vec![],
            debug_view: DebugView::Final,
            has_forward: false,
            forward_mask_debug: false,
            shadow_debug: false,
            debug_shadow_range: [0.0, 1.0],
            normals_mode: crate::passes::gbuffer::NormalsMode::default(),
            shadow_debug_level: 0.0,
            shadows_enabled: true,
            lod_enabled: true,
            lod_bias: 0.0,
            taa_enabled: true,
            fog_enabled: false,
            ssr_enabled: true,
            ssr_temporal_enabled: true,
            ssr_roughness_threshold: crate::stage::DEFAULT_SSR_ROUGHNESS_THRESHOLD,
            ssr_ray_distance: 0.0,
            env_spec_enabled: true,
            planar: Default::default(),
            reflection_planes: Vec::new(),
            cas_enabled: true,
            shadow_taa_enabled: true,
            shadows: crate::snapshot::ShadowSettings::default(),
            ssao: crate::snapshot::SsaoSettings::default(),
            sao: crate::snapshot::SaoSettings::default(),
            occlusion: crate::snapshot::OcclusionSettings::default(),
            occlusion_flags: None,
            gi_enabled: true,
            probe_volumes: Vec::new(),
            probe_gi: false,
            indirect_enabled: true,
            glass_enabled: true,
            transparency_mode: Default::default(),
            glass_depth_enabled: true,
            z_prepass_enabled: true,
            has_opaque: true,
            has_fade: false,
            pt_temporal_enabled: true,
            pt_denoise_enabled: true,
            pt_accum_enabled: true,
            gi_accum_enabled: true,
            ssrtgi_ycocg_enabled: false,
            directional_gi_enabled: false,
            directional_gi: Default::default(),
            ssrtgi: Default::default(),
            ray_backend: Default::default(),
            pt_reset_gi_switch: false,
            pt_reset_lights: false,
            pt_reset_camera: false,
            taa_history_alpha: crate::stage::TAA_HISTORY_ALPHA,
            render_scale: 1.0,
            pt_temporal_max_frames: crate::stage::PT_TEMPORAL_MAX_FRAMES,
            pt_outlier_sigmas: crate::stage::PT_TEMPORAL_OUTLIER_K,

            sg_envs: Vec::new(),
            sky_env_intensity: 1.0,
            scene_version: 0,
            scene_serial: 0,
            capture_frame_execution: false,
            selected: Vec::new(),
            editor_grid: None,
            surface_flash: None,
            exposure: 1.0,
            post: Default::default(),
            fog_volumes: Vec::new(),
            fog: crate::snapshot::FogSettingsSnapshot::default(),
            fog_noise: None,
            local_fog_enabled: true,
            fog_media: Vec::new(),
            cloud_thickness_map: None,
            surface_graphs: Vec::new(),
            post_graphs: Vec::new(),
            local_post: Default::default(),
            lut3d_asset: None,
            lens_dirt_mask: None,
        }
    }

    #[test]
    fn transport_epoch_tracks_non_geometry_inputs_and_ignores_smooth_view_motion() {
        let mut s = snap_with_cube(Mat4::IDENTITY);
        let key = super::super::scene_keys::transport_scene_key;
        let old = key(&s);
        s.camera.view = Mat4::from_translation(Vec3::new(0.1, 0.0, 0.0));
        assert_eq!(key(&s), old);
        s.scene_asset_material_revision += 1;
        assert_ne!(key(&s), old);
        let a = key(&s);
        s.scene_asset_shader_revision += 1;
        assert_ne!(key(&s), a);
        let b = key(&s);
        s.sky_env_intensity += 0.25;
        assert_ne!(key(&s), b);
        let c = key(&s);
        s.ambient_sky += Vec3::splat(0.1);
        assert_ne!(key(&s), c);
        let d = key(&s);
        s.shadows_enabled = !s.shadows_enabled;
        assert_ne!(key(&s), d);
    }

    /// Ключ полного сброса temporal-накопителя webray: движение камеры его
    /// НЕ меняет (иначе история обнулялась бы в 1 spp шум при каждом повороте),
    /// а смена режима просмотра — меняет.
    #[test]
    fn pt_scene_key_ignores_camera_motion() {
        use crate::debug_view::DebugView;
        let mut a = snap_with_cube(Mat4::IDENTITY);
        a.camera.view = Mat4::from_translation(Vec3::new(1.0, 2.0, 3.0));
        let mut b = snap_with_cube(Mat4::IDENTITY);
        b.camera.view = Mat4::from_translation(Vec3::new(-4.0, 0.5, 9.0));
        assert_eq!(
            super::super::pt_scene_key(&a, true),
            super::super::pt_scene_key(&b, true),
            "с temporal движение камеры не должно сбрасывать историю"
        );
        // Без temporal — прежнее поведение: смена ракурса обесценивает историю.
        assert_ne!(
            super::super::pt_scene_key(&a, false),
            super::super::pt_scene_key(&b, false),
            "без temporal смена ракурса обязана сбрасывать накопитель"
        );

        let mut c = snap_with_cube(Mat4::IDENTITY);
        c.debug_view = DebugView::PathTrace;
        assert_ne!(
            super::super::pt_scene_key(&a, true),
            super::super::pt_scene_key(&c, true),
            "смена режима обязана сбросить накопитель"
        );

        // PathTrace усредняет зависящее от камеры значение (радианс луча):
        // движение камеры там сбрасывает накопитель даже с temporal.
        let mut d = snap_with_cube(Mat4::IDENTITY);
        d.debug_view = DebugView::PathTrace;
        d.camera.view = Mat4::from_translation(Vec3::new(3.0, 1.0, -2.0));
        assert_ne!(
            super::super::pt_scene_key(&c, true),
            super::super::pt_scene_key(&d, true),
            "в режиме PathTrace смена ракурса обязана сбрасывать"
        );

        // Indirect (иррадианс приёмника) — не сбрасывает: ракурс не важен.
        let mut e = snap_with_cube(Mat4::IDENTITY);
        e.debug_view = DebugView::Indirect;
        let mut f = snap_with_cube(Mat4::IDENTITY);
        f.debug_view = DebugView::Indirect;
        f.camera.view = Mat4::from_translation(Vec3::new(-2.0, 0.0, 5.0));
        assert_eq!(
            super::super::pt_scene_key(&e, true),
            super::super::pt_scene_key(&f, true),
            "в режиме Indirect ракурс историю не рвёт"
        );
    }

    /// Ключ сброса EMA-истории froxel-тумана (fog_scatter.wgsl): ракурс
    /// камеры его НЕ меняет (история репроецируется по prev_view_proj), а
    /// настройки тумана, солнце, near/дальность тома и размер таргета —
    /// меняют. Дальность тома = min(cam_far, fog.max_distance): сырой cam_far
    /// за пределами max_distance сетку не меняет — сброса нет. Центр
    /// fog_volume-объёма в ключ не входит: движение объёма даёт шлейф,
    /// а не мерцание от полного сброса.
    #[test]
    fn fog_sources_are_independent_and_temporal_inputs_invalidate() {
        let mut s = snap_with_cube(Mat4::IDENTITY);
        s.fog_enabled = false;
        s.local_fog_enabled = false;
        assert!(!s.has_froxel_fog());
        let a = super::super::fog_scene_key(&s, (256, 256));
        s.local_fog_enabled = true;
        assert!(!s.has_froxel_fog()); // SG and empty Local never dispatch scatter.
        s.fog_media.push(crate::snapshot::FogMediumSnapshot {
            id: 1,
            world_to_uvw: Mat4::IDENTITY,
            tint: Vec3::ONE,
            density: 1.,
            edge: 0.,
            noise_strength: 0.,
            field: None,
        });
        assert!(s.has_froxel_fog());
        let b = super::super::fog_scene_key(&s, (256, 256));
        assert_ne!(a, b);
        s.fog_media[0].world_to_uvw = Mat4::from_scale(Vec3::splat(2.));
        assert_ne!(b, super::super::fog_scene_key(&s, (256, 256)));
        s.local_fog_enabled = false;
        assert!(!s.has_froxel_fog());
        s.fog_enabled = true;
        assert!(s.has_froxel_fog());
    }

    #[test]
    fn fog_noise_mode_resolves_optional_mask_and_resets_history() {
        use crate::snapshot::FogNoiseMode;
        for (mode, with_mask) in [
            (FogNoiseMode::Auto, 1.),
            (FogNoiseMode::Volume3d, 0.),
            (FogNoiseMode::Masked3d, 2.),
        ] {
            assert_eq!(mode.shader_mode(false), 0.);
            assert_eq!(mode.shader_mode(true), with_mask);
        }
        let mut s = snap_with_cube(Mat4::IDENTITY);
        let auto = super::super::fog_scene_key(&s, (256, 256));
        s.fog.noise_mode = FogNoiseMode::Masked3d;
        assert_ne!(auto, super::super::fog_scene_key(&s, (256, 256)));
    }

    #[test]
    fn fog_scene_key_reset_semantics() {
        let mut phase = snap_with_cube(Mat4::IDENTITY);
        let baseline = super::super::fog_scene_key(&phase, (100, 100));
        phase.shadows_enabled = !phase.shadows_enabled;
        assert_ne!(baseline, super::super::fog_scene_key(&phase, (100, 100)));
        phase.shadows_enabled = !phase.shadows_enabled;
        assert_eq!(baseline, super::super::fog_scene_key(&phase, (100, 100)));
        phase.fog.anisotropy = -0.7;
        assert_ne!(baseline, super::super::fog_scene_key(&phase, (100, 100)));
        let base = || snap_with_cube(Mat4::IDENTITY);
        let size = (1920u32, 1080u32);

        // Стабилен между вызовами.
        assert_eq!(
            super::super::fog_scene_key(&base(), size),
            super::super::fog_scene_key(&base(), size)
        );

        // Движение камеры (view) историю не рвёт — репроекция.
        let mut moved = base();
        moved.camera.view = Mat4::from_translation(Vec3::new(3.0, 1.0, -2.0));
        assert_eq!(
            super::super::fog_scene_key(&base(), size),
            super::super::fog_scene_key(&moved, size),
            "поворот/перемещение камеры не должны сбрасывать историю тумана"
        );

        // near меняет разводку сетки — сброс.
        let mut other_near = base();
        other_near.camera.near = 0.5;
        assert_ne!(
            super::super::fog_scene_key(&base(), size),
            super::super::fog_scene_key(&other_near, size),
            "смена near обязана сбросить историю (другая z-разводка)"
        );

        // cam_far, ПЕРЕСЕКАЮЩИЙ max_distance (80 → 500 при дефолте 300):
        // дальность тома меняется (80 → 300) — сброс.
        let mut other_far = base();
        other_far.camera.far = 500.0;
        assert_ne!(
            super::super::fog_scene_key(&base(), size),
            super::super::fog_scene_key(&other_far, size),
            "смена far через max_distance обязана сбросить историю"
        );

        // cam_far ЗА пределами max_distance (оба > 300): дальность тома
        // по-прежнему max_distance — сетка та же, сброса НЕТ (репроекция
        // добирает историю через prev near/far + prev_view_proj).
        let mut capped_a = base();
        capped_a.fog.max_distance = 50.0; // effective = 50
        let mut capped_b = base();
        capped_b.fog.max_distance = 50.0;
        capped_b.camera.far = 5000.0; // effective = 50 — без изменений
        assert_eq!(
            super::super::fog_scene_key(&capped_a, size),
            super::super::fog_scene_key(&capped_b, size),
            "cam_far за пределами max_distance не должен сбрасывать историю"
        );

        // Смена max_distance, меняющая дальность тома, — сброс.
        let mut wider = base();
        wider.fog.max_distance = 50.0; // effective = 50
        let mut wider_b = base();
        wider_b.fog.max_distance = 500.0; // effective = 80 (cam_far) — иная сетка
        assert_ne!(
            super::super::fog_scene_key(&wider, size),
            super::super::fog_scene_key(&wider_b, size),
            "смена max_distance, меняющая дальность тома, обязана сбросить историю"
        );

        // max_distance за пределами cam_far (effective = cam_far в обоих) —
        // сетка не меняется, сброса нет.
        let mut uncapped_a = base();
        uncapped_a.fog.max_distance = 100.0; // effective = 80
        let mut uncapped_b = base();
        uncapped_b.fog.max_distance = 200.0; // effective = 80
        assert_eq!(
            super::super::fog_scene_key(&uncapped_a, size),
            super::super::fog_scene_key(&uncapped_b, size),
            "max_distance за пределами cam_far не меняет дальность тома — сброса нет"
        );

        // Плотность тумана — сброс.
        let mut dense = base();
        dense.fog.density = 0.02;
        assert_ne!(
            super::super::fog_scene_key(&base(), size),
            super::super::fog_scene_key(&dense, size),
            "смена плотности обязана сбросить историю"
        );

        // Resize внутреннего таргета — сброс.
        assert_ne!(
            super::super::fog_scene_key(&base(), size),
            super::super::fog_scene_key(&base(), (1280, 720)),
            "resize обязан сбросить историю"
        );

        // Движение fog_volume (центр) — НЕ сброс: цена — шлейф ~10 кадров.
        let vol_at = |x: f32| {
            vec![crate::snapshot::FogVolumeSnapshot {
                center: Vec3::new(x, 0.0, 0.0),
                radius: 5.0,
                tint: Vec3::ONE,
                density: 0.5,
                shader: 0,
                texture_layer: None,
                atlas: [8, 8],
                steps: 48,
                shadow_steps: 8,
                shadow_distance: 10.0,
                world_to_local: glam::Mat4::IDENTITY,
                shape: crate::snapshot::VolumeShape::Sphere,
            }]
        };
        let mut vol_a = base();
        vol_a.fog_volumes = vol_at(0.0);
        let mut vol_b = base();
        vol_b.fog_volumes = vol_at(10.0);
        assert_eq!(
            super::super::fog_scene_key(&vol_a, size),
            super::super::fog_scene_key(&vol_b, size),
            "движение объёма даёт шлейф, а не полный сброс"
        );
        // Смена плотности объёма — сброс.
        vol_b.fog_volumes[0].density = 0.8;
        assert_ne!(
            super::super::fog_scene_key(&vol_a, size),
            super::super::fog_scene_key(&vol_b, size),
            "смена плотности объёма обязана сбросить историю"
        );

        // Солнце — сброс.
        use crate::snapshot::DirectionalSnapshot;
        let mut sunny = base();
        sunny.sun = Some(DirectionalSnapshot {
            dir_to_light: Vec3::new(0.4, 0.8, 0.3).normalize(),
            color: Vec3::ONE,
            intensity: super::super::PREVIEW_SUN_INTENSITY,
            sun_size: super::super::PREVIEW_SUN_SIZE,
        });
        assert_ne!(
            super::super::fog_scene_key(&base(), size),
            super::super::fog_scene_key(&sunny, size),
            "смена солнца обязана сбросить историю"
        );
    }

    /// Переключатели инвалидации радианса (pt_reset_*): смена GI, движение
    /// света и камеры меняют ключ только при включённом флаге.
    #[test]
    fn pt_scene_key_radiance_reset_switches() {
        use crate::snapshot::{DirectionalSnapshot, LightSnapshot};
        // Смена GI: флаг выкл (текущее поведение) — ключ тот же, остаточное
        // изображение тает через EMA; флаг вкл (дефолт редактора) — сброс.
        let mut a = snap_with_cube(Mat4::IDENTITY);
        let mut b = snap_with_cube(Mat4::IDENTITY);
        b.indirect_enabled = false;
        assert_eq!(
            super::super::pt_scene_key(&a, true),
            super::super::pt_scene_key(&b, true),
            "без флага смена GI ключ не меняет (прежнее поведение)"
        );
        a.pt_reset_gi_switch = true;
        b.pt_reset_gi_switch = true;
        assert_ne!(
            super::super::pt_scene_key(&a, true),
            super::super::pt_scene_key(&b, true),
            "с флагом смена GI обязана сбрасывать накопитель"
        );

        // Движение света: флаг выкл — ключ (и сходимость) не трогается.
        let sun = DirectionalSnapshot {
            dir_to_light: Vec3::new(0.4, 0.8, 0.3).normalize(),
            color: Vec3::ONE,
            intensity: super::super::PREVIEW_SUN_INTENSITY,
            sun_size: super::super::PREVIEW_SUN_SIZE,
        };
        let mut c = snap_with_cube(Mat4::IDENTITY);
        c.sun = Some(sun);
        let mut d = snap_with_cube(Mat4::IDENTITY);
        d.sun = Some(DirectionalSnapshot {
            dir_to_light: Vec3::new(-0.5, 0.7, 0.4).normalize(),
            ..sun
        });
        assert_eq!(
            super::super::pt_scene_key(&c, true),
            super::super::pt_scene_key(&d, true),
            "без флага движение солнца ключ не меняет"
        );
        c.pt_reset_lights = true;
        d.pt_reset_lights = true;
        assert_ne!(
            super::super::pt_scene_key(&c, true),
            super::super::pt_scene_key(&d, true),
            "с флагом движение солнца обязано сбрасывать"
        );
        // Точечный огонь — тоже свет.
        let mut e = snap_with_cube(Mat4::IDENTITY);
        e.lights = vec![LightSnapshot {
            id: 1,
            position: Vec3::ONE,
            color: Vec3::splat(2.0),
            radius: 0.3,
            spot: None,
            cast_shadows: true,
            contact: [1.0, 1.0],
        }];
        let mut f = snap_with_cube(Mat4::IDENTITY);
        f.lights = vec![LightSnapshot {
            position: Vec3::new(2.0, 1.0, 3.0),
            ..e.lights[0].clone()
        }];
        e.pt_reset_lights = true;
        f.pt_reset_lights = true;
        assert_ne!(
            super::super::pt_scene_key(&e, true),
            super::super::pt_scene_key(&f, true),
            "с флагом движение точечного огня обязано сбрасывать"
        );

        // Движение камеры в Final: флаг вкл делает поведение как в PathTrace.
        let mut g = snap_with_cube(Mat4::IDENTITY);
        let mut h = snap_with_cube(Mat4::IDENTITY);
        h.camera.view = Mat4::from_translation(Vec3::new(5.0, 0.0, 0.0));
        assert_eq!(
            super::super::pt_scene_key(&g, true),
            super::super::pt_scene_key(&h, true),
            "без флага камера в Final ключ не меняет"
        );
        g.pt_reset_camera = true;
        h.pt_reset_camera = true;
        assert_ne!(
            super::super::pt_scene_key(&g, true),
            super::super::pt_scene_key(&h, true),
            "с флагом движение камеры обязано сбрасывать"
        );
    }

    /// Мутация контента (этап 3, scene_version) инвалидирует ключ сброса
    /// во всех режимах: старая история описывает другую сцену.
    #[test]
    fn scene_version_busts_reset_key() {
        let a = snap_with_cube(Mat4::IDENTITY);
        let mut b = snap_with_cube(Mat4::IDENTITY);
        b.scene_version = 7;
        assert_ne!(
            super::super::pt_scene_key(&a, true),
            super::super::pt_scene_key(&b, true),
            "temporal: правка сцены обязана сбросить накопитель"
        );
        assert_ne!(
            super::super::pt_scene_key(&a, false),
            super::super::pt_scene_key(&b, false),
            "без temporal: правка сцены обязана сбросить накопитель"
        );
    }

    /// Non-reprojected GI modes still reset for view motion; scene, light and
    /// debug changes must invalidate their compatibility history as well.
    #[test]
    fn gi_scene_key_resets_on_camera_and_scene_changes() {
        use crate::debug_view::DebugView;
        use crate::snapshot::{DirectionalSnapshot, LightSnapshot};

        let a = snap_with_cube(Mat4::IDENTITY);
        let mut b = snap_with_cube(Mat4::IDENTITY);
        b.camera.view = Mat4::from_translation(Vec3::new(1.0, 2.0, 3.0));
        assert_ne!(
            super::super::gi_scene_key(&a),
            super::super::gi_scene_key(&b),
            "non-RGB history must reset on camera motion"
        );

        let mut c = snap_with_cube(Mat4::IDENTITY);
        c.debug_view = DebugView::GiHits;
        assert_ne!(
            super::super::gi_scene_key(&a),
            super::super::gi_scene_key(&c),
            "смена дебаг-вью обязана сбрасывать (viz пишется в ¼-таргет)"
        );

        let mut d = snap_with_cube(Mat4::IDENTITY);
        d.gi_enabled = false;
        assert_ne!(
            super::super::gi_scene_key(&a),
            super::super::gi_scene_key(&d),
            "переключение GI-режима обязано сбрасывать"
        );

        let mut e = snap_with_cube(Mat4::IDENTITY);
        e.gi_accum_enabled = false;
        assert_ne!(
            super::super::gi_scene_key(&a),
            super::super::gi_scene_key(&e),
            "тогл накопления обязан менять ключ (включение — с чистой историей)"
        );

        let mut f = snap_with_cube(Mat4::IDENTITY);
        f.lights = vec![LightSnapshot {
            id: 1,
            position: Vec3::ONE,
            color: Vec3::splat(2.0),
            radius: 0.3,
            spot: None,
            cast_shadows: true,
            contact: [1.0, 1.0],
        }];
        let mut g = snap_with_cube(Mat4::IDENTITY);
        g.lights = vec![LightSnapshot {
            position: Vec3::new(2.0, 1.0, 3.0),
            ..f.lights[0].clone()
        }];
        assert_ne!(
            super::super::gi_scene_key(&f),
            super::super::gi_scene_key(&g),
            "движение огня обязано сбрасывать (proxy_direct_light)"
        );

        let sun = DirectionalSnapshot {
            dir_to_light: Vec3::new(0.4, 0.8, 0.3).normalize(),
            color: Vec3::ONE,
            intensity: super::super::PREVIEW_SUN_INTENSITY,
            sun_size: super::super::PREVIEW_SUN_SIZE,
        };
        let mut h = snap_with_cube(Mat4::IDENTITY);
        h.sun = Some(sun);
        let mut i = snap_with_cube(Mat4::IDENTITY);
        i.sun = Some(DirectionalSnapshot {
            dir_to_light: Vec3::new(-0.5, 0.7, 0.4).normalize(),
            ..sun
        });
        assert_ne!(
            super::super::gi_scene_key(&h),
            super::super::gi_scene_key(&i),
            "движение солнца обязано сбрасывать"
        );

        // Тот же снапшот — тот же ключ (иначе накопление не сходилось бы).
        let j = snap_with_cube(Mat4::IDENTITY);
        let k = snap_with_cube(Mat4::IDENTITY);
        assert_eq!(
            super::super::gi_scene_key(&j),
            super::super::gi_scene_key(&k)
        );
    }

    #[test]
    fn directional_sh_key_keeps_view_motion_but_resets_scene_projection_and_mode() {
        let a = snap_with_cube(Mat4::IDENTITY);
        let mut b = snap_with_cube(Mat4::IDENTITY);
        let key = super::super::scene_keys::gi_sh_scene_key(&a);
        let mut environment = snap_with_cube(Mat4::IDENTITY);
        environment.ambient_sky += Vec3::splat(0.25);
        assert_ne!(key, super::super::scene_keys::gi_sh_scene_key(&environment));
        let mut environment = snap_with_cube(Mat4::IDENTITY);
        environment.sky_env_intensity += 0.5;
        assert_ne!(key, super::super::scene_keys::gi_sh_scene_key(&environment));
        b.camera.view = Mat4::from_translation(Vec3::new(1.0, 2.0, 3.0));
        b.camera.position += Vec3::ONE;
        assert_eq!(key, super::super::scene_keys::gi_sh_scene_key(&b));
        b.camera.proj.x_axis.x *= 1.1;
        assert_ne!(key, super::super::scene_keys::gi_sh_scene_key(&b));
        b.camera.proj = a.camera.proj;
        b.gi_accum_enabled = !a.gi_accum_enabled;
        assert_ne!(key, super::super::scene_keys::gi_sh_scene_key(&b));
        b.gi_accum_enabled = a.gi_accum_enabled;
        b.scene_serial = a.scene_serial.wrapping_add(1);
        assert_ne!(key, super::super::scene_keys::gi_sh_scene_key(&b));
    }

    /// Кластеры света (38b): индексированные списки — счётчик + индексы
    /// огней; огонь за far-планом не попадает ни в один кластер;
    /// переполнение капится ёмкостью списка.
    #[test]
    fn light_clusters_build_indexed_lists() {
        use crate::resources::{CLUSTER_LIST_CAP, CLUSTER_STRIDE};
        use crate::snapshot::LightSnapshot;
        let mut snap = snap_with_cube(Mat4::IDENTITY);
        let proj = glam::camera::rh::proj::directx::perspective(
            60f32.to_radians(),
            16.0 / 9.0,
            0.1,
            100.0,
        );
        snap.camera.proj = proj;
        snap.camera.view_proj = proj;
        let light = |p: Vec3, r: f32| LightSnapshot {
            id: 1,
            position: p,
            color: Vec3::ONE,
            radius: r,
            spot: None,
            cast_shadows: true,
            contact: [1.0, 1.0],
        };
        // Два огня у центра экрана с близкой глубиной + один за far-планом.
        snap.lights = vec![
            light(Vec3::new(0.0, 0.0, -10.0), 1.0),
            light(Vec3::new(0.0, 0.0, -10.5), 1.0),
            light(Vec3::new(0.0, 0.0, -200.0), 1.0),
        ];
        let clusters = super::super::build_light_clusters(&snap);
        let cell = |clusters: &[u32], s: u32, x: u32, y: u32| -> (u32, Vec<u32>) {
            let base = ((s * 16 + y) * 16 + x) as usize * CLUSTER_STRIDE as usize;
            let count = clusters[base];
            (
                count,
                clusters[base + 1..base + 1 + count as usize].to_vec(),
            )
        };
        // Слайс огня: nd = (10 − 0.1)/(100 − 0.1) ≈ 0.099 → слайсы 1..2.
        let (count, list) = cell(&clusters, 1, 8, 8);
        assert_eq!(count, 2, "оба огня в центральном кластере: {list:?}");
        assert!(
            list.contains(&0) && list.contains(&1),
            "индексы обоих огней: {list:?}"
        );
        // Огонь за far-планом (индекс 2) не встречается ни в одном списке.
        for c in 0..(16 * 16 * 16) as usize {
            let base = c * CLUSTER_STRIDE as usize;
            let n = clusters[base] as usize;
            for k in 0..n {
                assert!(
                    clusters[base + 1 + k] < 2,
                    "огонь за far-планом попал в кластер {c}"
                );
            }
        }
        // Огонь за спиной камеры: центр в +z, но сфера достаёт в кадр —
        // обязан остаться в кластерах (ранний выход по w≤0 центра гасил
        // его целиком); короткодействующий сосед за спиной не долетает.
        snap.lights = vec![
            light(Vec3::new(0.0, 0.0, 5.0), 6.0),
            light(Vec3::new(0.0, 0.0, 5.0), 2.0),
        ];
        let clusters = super::super::build_light_clusters(&snap);
        let (count, list) = cell(&clusters, 0, 8, 8);
        assert_eq!(count, 1, "огонь за спиной досвечивает в кадр: {list:?}");
        assert_eq!(
            list[0], 0,
            "остался только дальнобойный (индекс 0): {list:?}"
        );
        // Переполнение: 17 огней в одной точке — счётчик капится 16,
        // раскладка не ломается (все записи в границах stride).
        snap.lights = (0..17)
            .map(|i| light(Vec3::new(0.0, 0.0, -10.0 - i as f32 * 0.001), 0.1))
            .collect();
        let clusters = super::super::build_light_clusters(&snap);
        let (count, list) = cell(&clusters, 1, 8, 8);
        assert_eq!(
            count, CLUSTER_LIST_CAP,
            "переполнение капится ёмкостью: {list:?}"
        );
    }

    /// Регрессия Cornell: источник на потолке должен освещать пол и стены,
    /// а не исчезать под горизонтальной границей кластеров (Light Complexity).
    /// Старая оценка проецировала r/depth, хотя у близкой сферы силуэт
    /// определяется касательной. Пол (0,0,-1) попадал в область вне AABB.
    #[test]
    fn light_clusters_cornell_ceiling_light_covers_floor() {
        use crate::resources::CLUSTER_STRIDE;
        use crate::snapshot::LightSnapshot;
        let mut snap = snap_with_cube(Mat4::IDENTITY);
        let eye = Vec3::new(0.0, 2.1, 6.8);
        let target = Vec3::new(0.0, 1.8, -0.5);
        let view = glam::camera::rh::view::look_at_mat4(eye, target, Vec3::Y);
        let proj =
            glam::camera::rh::proj::directx::perspective(50f32.to_radians(), 16.0 / 9.0, 0.1, 80.0);
        snap.camera.position = eye;
        snap.camera.view = view;
        snap.camera.proj = proj;
        snap.camera.view_proj = proj * view;
        snap.camera.near = 0.1;
        snap.camera.far = 80.0;
        let pos = Vec3::new(0.0, 3.65, 0.0);
        snap.lights = vec![LightSnapshot {
            id: 9,
            position: pos,
            color: Vec3::ONE,
            radius: 6.0, // actual GPU radius: scene radius 8 × 0.75
            spot: None,
            cast_shadows: true,
            contact: [1.0, 1.0],
        }];
        let clusters = super::super::build_light_clusters(&snap);
        // Both horizontal and vertical boundaries should conservatively
        // include every pixel whose reconstructed world point is in range.
        for (name, p) in [
            ("floor", Vec3::new(0.0, 0.0, -1.0)),
            ("floor left", Vec3::new(-2.0, 0.0, 0.0)),
            ("red wall", Vec3::new(-2.8, 1.0, 0.0)),
            ("green wall", Vec3::new(2.8, 1.0, 0.0)),
            ("back wall", Vec3::new(0.0, 2.0, -3.0)),
            ("block", Vec3::new(1.1, 2.0, -1.2)),
        ] {
            assert!(p.distance(pos) < 6.0, "{name} outside light range");
            let clip = snap.camera.view_proj * p.extend(1.0);
            let uv = glam::Vec2::new(clip.x / clip.w * 0.5 + 0.5, 0.5 - clip.y / clip.w * 0.5);
            assert!(
                uv.x > 0.0 && uv.x < 1.0 && uv.y > 0.0 && uv.y < 1.0,
                "{name} off-screen at {uv:?}"
            );
            let depth = -(view * p.extend(1.0)).z;
            let s = (((depth - 0.1) / (80.0 - 0.1)) * 16.0)
                .floor()
                .clamp(0.0, 15.0) as usize;
            let x = (uv.x * 16.0).floor() as usize;
            let y = (uv.y * 16.0).floor() as usize;
            let base = ((s * 16 + y) * 16 + x) * CLUSTER_STRIDE as usize;
            let count = clusters[base] as usize;
            assert!(
                clusters[base + 1..base + 1 + count].contains(&0),
                "{name} at uv={uv:?}, slice={s}, tile=({x},{y}) lost point light"
            );
        }
    }

    /// When the camera lies inside the influence sphere, all screen tiles
    /// in overlapping depth slices must include the emitter.
    #[test]
    fn light_clusters_sphere_crossing_camera_plane_is_fullscreen() {
        use crate::resources::CLUSTER_STRIDE;
        use crate::snapshot::LightSnapshot;
        let mut snap = snap_with_cube(Mat4::IDENTITY);
        snap.camera.view = Mat4::IDENTITY;
        snap.camera.proj = glam::camera::rh::proj::directx::perspective(
            60f32.to_radians(),
            16.0 / 9.0,
            0.1,
            100.0,
        );
        snap.camera.near = 0.1;
        snap.camera.far = 100.0;
        snap.lights = vec![LightSnapshot {
            id: 1,
            position: Vec3::new(0.0, 0.0, -1.0),
            color: Vec3::ONE,
            radius: 5.0,
            spot: None,
            cast_shadows: false,
            contact: [0.0, 0.0],
        }];
        let clusters = super::super::build_light_clusters(&snap);
        for y in 0..16_usize {
            for x in 0..16_usize {
                let base = (y * 16 + x) * CLUSTER_STRIDE as usize;
                assert_eq!(clusters[base], 1, "light missing at ({x},{y})");
                assert_eq!(clusters[base + 1], 0);
            }
        }
    }

    /// Поле pt_temporal в uniform: temporal вкл → кап истории и пороги из
    /// констант Unigine; выкл → нули (x <= 0 выключает накопитель в шейдере).
    #[test]
    fn frame_uniform_pt_temporal_reflects_flag() {
        let snap = snap_with_cube(Mat4::IDENTITY);
        let csm = crate::csm::fit_cascades(
            &snap.camera,
            Vec3::Y,
            &crate::snapshot::ShadowSettings::default()
                .validated()
                .split_distances(),
            2.0,
            crate::snapshot::ShadowSettings::default().tile_size(),
        );
        let base = |pt_temporal: bool, pt_denoise: bool| {
            super::super::build_frame_uniform(
                &snap,
                &csm,
                0,
                1.0,
                &snap.camera.view_proj,
                &snap.camera.inv_view_proj,
                &snap.camera.view_proj,
                1.0,
                (64, 64),
                (64, 64),
                true,
                false,
                0,
                false,
                pt_temporal,
                pt_denoise,
                false,
                false,
                false,
                false,
                None,
            )
        };
        // pt_temporal — последний vec4 (после shadows): 196..200 флоаты;
        // shadows.w = 199 — флаг денойза.
        let idx = 4 * 16 + 9 * 4 + 4 * 16 + 16 + 4 + 4 + 4 + 4;
        let shadows_w = idx - 1;
        let on = base(true, true);
        let off = base(false, false);
        let temporal_no_denoise = base(true, false);
        assert_eq!(on[idx], super::super::PT_TEMPORAL_MAX_FRAMES);
        assert_eq!(on[idx + 1], super::super::PT_TEMPORAL_DEPTH_THRESHOLD);
        assert_eq!(on[idx + 2], super::super::PT_TEMPORAL_VELOCITY_PX);
        assert_eq!(on[idx + 3], super::super::PT_TEMPORAL_OUTLIER_K);
        assert_eq!(on[shadows_w], 1.0, "денойз вкл → флаг в shadows.w");
        // Детектор активен ТОЛЬКО с денойзом (измерение фазы 5g).
        assert_eq!(
            temporal_no_denoise[idx + 3],
            0.0,
            "temporal без денойза → σ-детектор выключен"
        );
        assert_eq!(temporal_no_denoise[shadows_w], 0.0);
        assert_eq!(off[idx], 0.0, "temporal выкл → кап истории 0");
        assert_eq!(off[idx + 3], 0.0, "temporal выкл → σ-тест выключен");
        assert_eq!(off[idx + 1], 0.0);
    }

    #[test]
    fn ssr_distance_uses_validated_frame_value_and_invalidates_only_reflection_history() {
        let mut s = snap_with_cube(Mat4::IDENTITY);
        let key = |s: &RenderSnapshot| super::super::ssr_acc_scene_key(s, true, (96, 64));
        let baseline = key(&s);
        for (raw, expected) in [
            (0.0, 0.0),
            (-1.0, 0.0),
            (f32::NAN, 0.0),
            (1.25, 1.25),
            (10001.0, 10000.0),
        ] {
            s.ssr_ray_distance = raw;
            let u = super::super::build_frame_uniform(
                &s,
                &[],
                0,
                1.0,
                &s.camera.view_proj,
                &s.camera.inv_view_proj,
                &s.camera.view_proj,
                1.0,
                (96, 64),
                (96, 64),
                true,
                false,
                0,
                false,
                false,
                false,
                false,
                false,
                false,
                false,
                None,
            );
            assert_eq!(u[4 * 16 + 3], expected, "frame trace distance: {raw}");
            assert_eq!(key(&s) == baseline, expected == 0.0);
        }
    }

    /// output.z — порог SSR/BVH-трассировки; существующий резерв uniform
    /// используется без смены размера Frame, NaN возвращает дефолт 0.5.
    #[test]
    fn frame_uniform_ssr_roughness_threshold() {
        let snap = snap_with_cube(Mat4::IDENTITY);
        let csm = crate::csm::fit_cascades(
            &snap.camera,
            Vec3::Y,
            &crate::snapshot::ShadowSettings::default()
                .validated()
                .split_distances(),
            2.0,
            crate::snapshot::ShadowSettings::default().tile_size(),
        );
        for (raw, expected) in [
            (0.37, 0.37),
            (-0.5, 0.0),
            (1.5, 1.0),
            (f32::NAN, super::super::DEFAULT_SSR_ROUGHNESS_THRESHOLD),
        ] {
            let mut s = snap_with_cube(Mat4::IDENTITY);
            s.ssr_roughness_threshold = raw;
            let u = super::super::build_frame_uniform(
                &s,
                &csm,
                0,
                1.0,
                &s.camera.view_proj,
                &s.camera.inv_view_proj,
                &s.camera.view_proj,
                1.0,
                (64, 64),
                (64, 64),
                true,
                false,
                0,
                false,
                false,
                false,
                false,
                false,
                false,
                false,
                None,
            );
            let output_z = (crate::resources::FRAME_BASE_UNIFORM_SIZE / 4 - 2) as usize;
            assert_eq!(u[output_z], expected, "output.z для {raw}");
        }
    }

    /// gi_accum — последний vec4 uniform (после sky): x = вкл (SSRTGI
    /// активен И тогл накопления), y = сброс; не зависит от webray-флагов.
    #[test]
    fn ambient_cube_routing_is_independent_and_proxy_only() {
        let mut s = snap_with_cube(Mat4::IDENTITY);
        s.gi_enabled = true;
        s.indirect_enabled = false;
        s.directional_gi_enabled = false;
        s.probe_gi = false;
        s.ray_backend = crate::raytracing::RayTracingBackend::Proxy;
        s.ssrtgi.world_cascade = false;
        s.ssrtgi.ambient_cube = true;
        s.ssrtgi.proxy_fallback = true;
        assert!(s.ambient_cube_active() && !s.world_cascade_active());
        s.ssrtgi_ycocg_enabled = true;
        assert!(s.ambient_cube_active());
        s.ssrtgi.proxy_fallback = false;
        assert!(!s.ambient_cube_active());
        s.ssrtgi.proxy_fallback = true;
        s.directional_gi_enabled = true;
        assert!(!s.ambient_cube_active());
        s.directional_gi_enabled = false;
        s.probe_gi = true;
        assert!(!s.ambient_cube_active());
        s.probe_gi = false;
        s.ray_backend = crate::raytracing::RayTracingBackend::SoftwareTriangles;
        assert!(!s.ambient_cube_active());
    }

    #[test]
    fn ssrtgi_trace_only_history_invalidation_and_sanitization() {
        use super::super::{gi_scene_key, gi_sh_scene_key};
        use crate::snapshot::SsrtgiSettings;

        let mut s = snap_with_cube(Mat4::IDENTITY);
        s.gi_enabled = true;
        s.indirect_enabled = false;
        s.directional_gi_enabled = false;
        s.probe_gi = false;
        assert!(s.ssrtgi_rgb_active());
        let d = s.ssrtgi;
        let base_key = gi_scene_key(&s);
        let sh_key = gi_sh_scene_key(&s);
        let original = (s.camera.view, s.camera.proj);
        s.camera.view = Mat4::from_translation(Vec3::new(0.25, 0.0, 0.0));
        assert_eq!(
            gi_scene_key(&s),
            base_key,
            "RGB velocity + guide handles pan"
        );
        s.camera.proj *= Mat4::from_scale(Vec3::splat(1.2));
        assert_ne!(gi_scene_key(&s), base_key, "projection changes reset RGB");
        (s.camera.view, s.camera.proj) = original;
        assert!(!d.world_cascade);
        // Old settings must be backwards compatible: opt-in, finite units, no implicit proxy enable.
        assert!(!d.ambient_cube);
        assert_eq!(d.ambient_cube_near, 3.0);
        let invalid = crate::snapshot::SsrtgiSettings {
            ambient_cube_near: f32::NAN,
            ..d
        };
        assert_eq!(invalid.sanitized().ambient_cube_near, 3.0);
        for quality in [
            SsrtgiSettings {
                world_cascade: true,
                ..d
            },
            SsrtgiSettings {
                resolution_divisor: 2,
                ..d
            },
            SsrtgiSettings {
                rays_per_texel: 4,
                ..d
            },
            SsrtgiSettings {
                march_steps: 21,
                ..d
            },
            SsrtgiSettings {
                refinement_steps: 0,
                ..d
            },
            SsrtgiSettings {
                screen_distance: 3.0,
                ..d
            },
            SsrtgiSettings {
                surface_thickness: 1.0,
                ..d
            },
            SsrtgiSettings {
                proxy_fallback: false,
                ..d
            },
            SsrtgiSettings {
                proxy_trace_distance: Some(5.0),
                ..d
            },
        ] {
            s.ssrtgi = quality;
            assert_ne!(gi_scene_key(&s), base_key, "{quality:?}");
            assert_eq!(gi_sh_scene_key(&s), sh_key);
        }
        s.ssrtgi = SsrtgiSettings {
            intensity: 0.0,
            filter_radius: 0.0,
            depth_tolerance: 1.0,
            normal_sensitivity: 8.0,
            ..d
        };
        assert_eq!(gi_scene_key(&s), base_key);
        s.ssrtgi.proxy_fallback = false;
        let off = gi_scene_key(&s);
        s.ssrtgi.proxy_trace_distance = Some(8.0);
        assert_eq!(
            gi_scene_key(&s),
            off,
            "disabled fallback has no distance effect"
        );

        s.directional_gi_enabled = true;
        let sh = gi_sh_scene_key(&s);
        let sh_rgb_key = gi_scene_key(&s);
        s.ssrtgi = SsrtgiSettings::default();
        assert_eq!(gi_sh_scene_key(&s), sh);
        assert_eq!(gi_scene_key(&s), sh_rgb_key);

        let bad = SsrtgiSettings {
            resolution_divisor: 3,
            rays_per_texel: 0,
            march_steps: 0,
            refinement_steps: u32::MAX,
            screen_distance: f32::NAN,
            surface_thickness: -1.0,
            proxy_trace_distance: Some(f32::INFINITY),
            intensity: 90.0,
            filter_radius: -1.0,
            depth_tolerance: -1.0,
            normal_sensitivity: f32::INFINITY,
            ..d
        }
        .sanitized();
        assert_eq!(
            (
                bad.resolution_divisor,
                bad.rays_per_texel,
                bad.march_steps,
                bad.refinement_steps
            ),
            (4, 1, 4, 8)
        );
        assert_eq!(bad.screen_distance.to_bits(), d.screen_distance.to_bits());
        assert_eq!(bad.surface_thickness, 0.0);
        assert_eq!(
            bad.fallback_limit(),
            SsrtgiSettings::DEFAULT_LIMITED_PROXY_DISTANCE
        );
        assert_eq!(
            (
                bad.intensity,
                bad.filter_radius,
                bad.depth_tolerance,
                bad.normal_sensitivity
            ),
            (8.0, 0.0, 0.01, 2.0)
        );
    }

    #[test]
    fn frame_uniform_gi_accum_reflects_flags() {
        let snap = snap_with_cube(Mat4::IDENTITY);
        let csm = crate::csm::fit_cascades(
            &snap.camera,
            Vec3::Y,
            &crate::snapshot::ShadowSettings::default()
                .validated()
                .split_distances(),
            2.0,
            crate::snapshot::ShadowSettings::default().tile_size(),
        );
        let base = |gi_enabled: bool, accum: bool, reset: bool| {
            let mut s = snap_with_cube(Mat4::IDENTITY);
            s.gi_enabled = gi_enabled;
            s.gi_accum_enabled = accum;
            super::super::build_frame_uniform(
                &s,
                &csm,
                0,
                1.0,
                &s.camera.view_proj,
                &s.camera.inv_view_proj,
                &s.camera.view_proj,
                1.0,
                (64, 64),
                (64, 64),
                true,
                false,
                0,
                false,
                false,
                false,
                reset,
                false,
                false,
                false,
                None,
            )
        };
        // Смещение gi_accum: pt_temporal (196) + sky (200) → 204.
        let idx = 4 * 16 + 9 * 4 + 4 * 16 + 16 + 4 + 4 + 4 + 4 + 4 + 4;
        let on = base(true, true, false);
        assert_eq!(on[idx], 1.0, "SSRTGI + тогл → накопление включено");
        assert_eq!(on[idx + 1], 0.0, "ключ стабилен → без сброса");
        let reset = base(true, true, true);
        assert_eq!(reset[idx + 1], 1.0, "смена ключа → флаг сброса");
        let no_ssrtgi = base(false, true, false);
        assert_eq!(
            no_ssrtgi[idx], 0.0,
            "webray-режим (gi_enabled=false) → накопление выключено"
        );
        let toggled_off = base(true, false, false);
        assert_eq!(
            toggled_off[idx], 0.0,
            "тогл выключен → накопление выключено"
        );
    }

    /// gtao — последний vec4 uniform (после shadow_params): настройки SSAO
    /// узла «Мир» доходят до шейдера как есть (дефолт = прежние константы
    /// gtao.wgsl: 0.5 м / сила 4 / степень 2.2).
    #[test]
    fn frame_uniform_gtao_reflects_settings() {
        let mut snap = snap_with_cube(Mat4::IDENTITY);
        let csm = crate::csm::fit_cascades(
            &snap.camera,
            Vec3::Y,
            &crate::snapshot::ShadowSettings::default()
                .validated()
                .split_distances(),
            2.0,
            crate::snapshot::ShadowSettings::default().tile_size(),
        );
        let uniform_of = |s: &mut crate::snapshot::RenderSnapshot| {
            super::super::build_frame_uniform(
                s,
                &csm,
                0,
                1.0,
                &s.camera.view_proj,
                &s.camera.inv_view_proj,
                &s.camera.view_proj,
                1.0,
                (64, 64),
                (64, 64),
                true,
                false,
                0,
                false,
                false,
                false,
                false,
                false,
                false,
                false,
                None,
            )
        };
        // Смещение gtao: gi_accum (204) + shadow_params (208) → 212.
        let idx = 4 * 16 + 9 * 4 + 4 * 16 + 16 + 4 + 4 + 4 + 4 + 4 + 4 + 4 + 4;
        let on = uniform_of(&mut snap);
        assert_eq!(
            (on[idx], on[idx + 1], on[idx + 2], on[idx + 3]),
            (1.0, 0.5, 4.0, 2.2)
        );
        snap.ssao = crate::snapshot::SsaoSettings {
            enabled: false,
            radius: 1.5,
            intensity: 2.0,
            power: 1.0,
        };
        let off = uniform_of(&mut snap);
        assert_eq!(
            (off[idx], off[idx + 1], off[idx + 2], off[idx + 3]),
            (0.0, 1.5, 2.0, 1.0)
        );
    }

    /// params.y собранного Frame-uniform равен `DebugView::mode()` — это
    /// контракт с ветками composite/gi/pathtrace (номер приходит ТОЛЬКО из
    /// debug_view.rs; раньше дублировался таблицей в stage.rs).
    #[test]
    fn frame_uniform_params_y_is_debug_mode() {
        use crate::debug_view::DebugView;
        // Смещение params: 4 mat4 (64 f32) + camera_pos (4) → params at 68,
        // params.y = 69-й флоат.
        let params_y = 4 * 16 + 4 + 1;
        for view in DebugView::ALL {
            let mut snap = snap_with_cube(Mat4::IDENTITY);
            snap.debug_view = view;
            let csm = crate::csm::fit_cascades(
                &snap.camera,
                Vec3::Y,
                &crate::snapshot::ShadowSettings::default()
                    .validated()
                    .split_distances(),
                2.0,
                crate::snapshot::ShadowSettings::default().tile_size(),
            );
            let u = super::super::build_frame_uniform(
                &snap,
                &csm,
                0,
                1.0,
                &snap.camera.view_proj,
                &snap.camera.inv_view_proj,
                &snap.camera.view_proj,
                1.0,
                (64, 64),
                (64, 64),
                true,
                false,
                0,
                false,
                true,
                true,
                false,
                false,
                false,
                false,
                None,
            );
            assert_eq!(
                u[params_y] as u32,
                if view.category() == crate::debug_view::DebugCategory::Transparency {
                    0 // This view captures the normal shaded scene at an earlier pass boundary.
                } else {
                    view.mode()
                },
                "{}: wrong scene shading mode",
                view.as_str()
            );
        }
    }

    /// При max_distance < camera.far последний split остаётся 40 м для любого
    /// числа каскадов; хвостовые компоненты повторяют его для безопасного клампа.
    #[test]
    fn frame_uniform_csm_splits_respect_shadow_max_distance() {
        for count in 1..=4u32 {
            let mut snap = snap_with_cube(Mat4::IDENTITY);
            snap.shadows.cascades = count;
            snap.shadows.max_distance = 40.0;
            snap.shadows.splits = [4.0, 8.6, 18.4];
            snap.shadows = snap.shadows.validated();
            let splits = snap.shadows.split_distances_for(40.0);
            let csm = crate::csm::fit_cascades(
                &snap.camera,
                Vec3::Y,
                &splits,
                snap.shadows.near_pad,
                snap.shadows.tile_size(),
            );
            let u = super::super::build_frame_uniform(
                &snap,
                &csm,
                0,
                1.0,
                &snap.camera.view_proj,
                &snap.camera.inv_view_proj,
                &snap.camera.view_proj,
                1.0,
                (64, 64),
                (64, 64),
                true,
                false,
                0,
                false,
                true,
                true,
                false,
                false,
                false,
                false,
                None,
            );
            assert_eq!(u[73], 100.0, "far камеры не должен подменять split");
            for k in 0..count as usize {
                assert_eq!(u[92 + k], splits[k], "count={count}, split {k}");
            }
            for k in count as usize..4 {
                assert_eq!(u[92 + k], 40.0, "count={count}, хвост {k}");
            }
        }
    }

    /// AABB куба в BVH обязан содержать реальный куб в мире: центр (0,0.8,0),

    /// полуразмер 0.8. Луч сверху вниз в куб не должен промахиваться по узлу.
    #[test]
    fn cube_proxy_aabb_contains_actual_cube() {
        let model =
            Mat4::from_translation(Vec3::new(0.0, 0.8, 0.0)) * Mat4::from_scale(Vec3::splat(1.6));
        let scene = super::super::build_gi_scene(&snap_with_cube(model));
        // Заголовок: ns=0, nb=1 (бокс), nodes≥1, mat_base.
        let mat_base = scene[3] as usize;
        assert_eq!(scene[1], 1.0, "nb = 1 бокс");
        // Первый узел — корень (лист): v0 = [min, -1], v1 = [max, count].
        // scene — плоский f32; слот k = f32 [k*4 .. k*4+4).
        let node_base = 1 + 0 + 4;
        let s0 = node_base * 4;
        let s1 = (node_base + 1) * 4;
        let min = [scene[s0], scene[s0 + 1], scene[s0 + 2]];
        let max = [scene[s1], scene[s1 + 1], scene[s1 + 2]];
        // Куб: x,z ∈ [−0.8, 0.8], y ∈ [0, 1.6] — AABB обязан совпасть.
        let expect_min = [-0.8, 0.0, -0.8];
        let expect_max = [0.8, 1.6, 0.8];
        for a in 0..3 {
            assert!(
                (min[a] - expect_min[a]).abs() < 1e-4,
                "axis {a}: min {} ≠ {}",
                min[a],
                expect_min[a]
            );
            assert!(
                (max[a] - expect_max[a]).abs() < 1e-4,
                "axis {a}: max {} ≠ {}",
                max[a],
                expect_max[a]
            );
        }
        // Раскладка точна: 1 слот заголовка + 0 сфер + 4 слота бокса +
        // 1 лист (4 слота) = mat_base 9; материалы — 1 тройка = 12 f32 в хвосте.
        assert_eq!(mat_base, 9, "база материалов в vec4-слотах");
        assert_eq!(
            scene.len(),
            mat_base * 4 + 12,
            "3 мат. vec4 = 12 f32 в хвосте"
        );
    }

    /// Процедурная плоскость (AABB нулевой толщины по y) больше не
    /// пропускается прокси-проходом: она идёт обычным OBB-прокси с
    /// эпсилон-толщиной — иначе scale_y = 0 дала бы сингулярную
    #[test]
    fn pass_only_instance_has_no_gi_proxy() {
        let mut snap = snap_with_cube(Mat4::IDENTITY);
        snap.instances[0].material.base_pass = false;
        let scene = super::super::build_gi_scene(&snap);
        assert_eq!((scene[0], scene[1]), (0.0, 0.0));
    }

    /// proxy_model и inf/NaN в буфере (трассировка мертва). Неявной
    /// плоскости y=0 в шейдерах нет — земля покрывается своим инстансом.
    #[test]
    fn plane_proxy_uses_epsilon_thickness() {
        // Пол 20×20 на y = −1 (бывший «фантомный пол» на y=0 ломал такой GI).
        let model = Mat4::from_scale(Vec3::new(20.0, 1.0, 20.0))
            * Mat4::from_translation(Vec3::new(0.0, -1.0, 0.0));
        let scene = super::super::build_gi_scene(&snap_with(
            std::sync::Arc::new(crate::mesh::MeshLibrary::procedural()),
            crate::mesh::MeshId::PLANE,
            model,
        ));
        assert_eq!(scene[0], 0.0, "ns = 0 сфер");
        assert_eq!(scene[1], 1.0, "nb = 1 бокс (плоскость — в прокси)");
        // Бокс: 4 vec4 инверсии proxy_model (f32 4..20) — всё конечно.
        for (k, v) in scene[4..20].iter().enumerate() {
            assert!(
                v.is_finite(),
                "инверсия proxy_model: inf/NaN в f32[{}]",
                k + 4
            );
        }
        // Раскладка: заголовок 1 + бокс 4 + лист 4 = mat_base 9; + 12 f32 мат.
        let mat_base = scene[3] as usize;
        assert_eq!(mat_base, 9, "база материалов в vec4-слотах");
        assert_eq!(
            scene.len(),
            mat_base * 4 + 12,
            "3 мат. vec4 = 12 f32 в хвосте"
        );
        // Лист-корень за боксом: слэб ±0.5 мм вокруг y = −1, x/z ∈ [−10, 10].
        let s0 = (1 + 4) * 4;
        let s1 = (1 + 4 + 1) * 4;
        assert!((scene[s0] - -10.0).abs() < 1e-4, "min.x = −10");
        assert!((scene[s0 + 1] - -1.0005).abs() < 1e-3, "min.y = −1−0.5 мм");
        assert!((scene[s1] - 10.0).abs() < 1e-4, "max.x = 10");
        assert!((scene[s1 + 1] - -0.9995).abs() < 1e-3, "max.y = −1+0.5 мм");
    }

    /// k-OBB: файловый меш с TriBvh (здесь — сфера 16×16, 512 треуг. → k=3
    /// по K_TRIS_PER_BOX) разворачивается в 3 бокса; заголовок считает все,
    /// материальная тройка идёт на КАЖДУЮ коробку, повторный прогон идентичен.
    /// Процедурная сфера отдельно (MeshId::SPHERE уходит в сферный проход),
    /// поэтому меш пушится под своим id.
    #[test]
    fn k_obb_proxy_scene_layout() {
        let cpu = crate::mesh::sphere(16, 16);
        let tri_count = cpu.indices.len() / 3;
        assert_eq!(tri_count, 512, "предусловие теста: 512 треугольников");
        let bvh = crate::tri_bvh::TriBvh::build(&cpu);
        let mut lib = crate::mesh::MeshLibrary::procedural();
        let id = lib.push("kobb".into(), cpu.clone());
        lib.replace_full(
            id,
            cpu,
            None,
            None,
            Some(bvh),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );
        assert_eq!(
            lib.asset(id).obb_k.len(),
            3,
            "k = tri_count/K_TRIS_PER_BOX + 1 = 3 коробки"
        );

        let model = Mat4::from_translation(Vec3::new(0.0, 1.0, 0.0));
        let scene = super::super::build_gi_scene(&snap_with(std::sync::Arc::new(lib), id, model));
        let mat_base = scene[3] as usize;
        assert_eq!(scene[0], 0.0, "ns = 0 сфер");
        assert_eq!(scene[1], 3.0, "nb = 3 бокса (k-OBB)");
        // Хвост — материалы: 3 vec4 на каждый бокс, порядок = порядок боксов.
        assert_eq!(
            scene.len(),
            mat_base * 4 + 3 * 12,
            "материалы = nb × 3 vec4 = 36 f32"
        );
        // Детерминизм: повторный прогон побайтово тот же буфер.
        let lib2 = {
            let cpu = crate::mesh::sphere(16, 16);
            let bvh = crate::tri_bvh::TriBvh::build(&cpu);
            let mut lib = crate::mesh::MeshLibrary::procedural();
            let id = lib.push("kobb".into(), cpu.clone());
            lib.replace_full(
                id,
                cpu,
                None,
                None,
                Some(bvh),
                Vec::new(),
                Vec::new(),
                Vec::new(),
            );
            (lib, id)
        };
        let scene2 =
            super::super::build_gi_scene(&snap_with(std::sync::Arc::new(lib2.0), lib2.1, model));
        assert_eq!(scene, scene2, "детерминизм прокси-сцены");
    }

    /// Э6 (v2 forward_lit): листва (render_path=Forward) идёт в GI-прокси
    /// bounds-сферой (сферная секция proxies.wgsl), а не k-OBB/AABB: SSR её
    /// всё равно не видит (masked fill пишет глубину без цвета), сфера —
    /// дешёвое присутствие кроны для GI/PT-лучей. Смешанный кадр: сфера —
    /// в ns-секции раньше боксов, материальная тройка — по порядку геометрии.
    #[test]
    fn forward_foliage_proxy_is_bounding_sphere() {
        let mut snap = snap_with_cube(Mat4::from_translation(Vec3::new(5.0, 0.0, 0.0)));
        let mut foliage = snap.instances[0].clone();
        foliage.material.forward = true;
        foliage.model = Mat4::from_translation(Vec3::new(0.0, 2.0, 0.0));
        foliage.prev_model = foliage.model;
        snap.instances.insert(0, foliage);
        let scene = super::super::build_gi_scene(&snap);
        assert_eq!(scene[0], 1.0, "ns = 1 сфера (forward-листва)");
        assert_eq!(scene[1], 1.0, "nb = 1 бокс (обычный куб)");
        // Сфера: центр = трансляция (AABB-центр куба — локальное начало),
        // r = полудиагональ AABB × макс. масштаб (куб ±0.5 → √3/2 ≈ 0.866).
        let s0 = 4;
        assert!((scene[s0] - 0.0).abs() < 1e-4, "центр.x = 0");
        assert!((scene[s0 + 1] - 2.0).abs() < 1e-4, "центр.y = 2");
        assert!((scene[s0 + 2] - 0.0).abs() < 1e-4, "центр.z = 0");
        assert!(
            (scene[s0 + 3] - 0.866_025_4).abs() < 1e-4,
            "r = полудиагональ куба, got {}",
            scene[s0 + 3]
        );
        // Материалы: (1 сфера + 1 бокс) × 3 vec4 за BVH; первая тройка —
        // сферная (albedo = 1, metal = 0 у клона дефолта).
        let mat_base = scene[3] as usize;
        assert_eq!(
            scene.len(),
            mat_base * 4 + 24,
            "2 прокси × 3 мат. vec4 = 24 f32 в хвосте"
        );
        let m0 = mat_base * 4;
        assert_eq!(
            &scene[m0..m0 + 4],
            &[1.0, 1.0, 1.0, 0.0],
            "первая мат. тройка — сфера листвы (albedo=1, metal=0)"
        );
    }

    #[test]
    fn gi_proxy_predicate_covers_all_consumers() {
        let mut snap = snap_with_cube(Mat4::IDENTITY);
        snap.gi_enabled = false;
        snap.indirect_enabled = false;
        snap.ssr_enabled = false;
        snap.probe_gi = false;
        snap.debug_view = crate::debug_view::DebugView::Final;
        assert!(!super::super::needs_gi_proxies(&snap));

        for view in [
            crate::debug_view::DebugView::Gi,
            crate::debug_view::DebugView::GiHits,
            crate::debug_view::DebugView::GiRays,
            crate::debug_view::DebugView::GiScene,
            crate::debug_view::DebugView::GiProxy,
            crate::debug_view::DebugView::RtTlasHeat,
            crate::debug_view::DebugView::RtBlasHeat,
            crate::debug_view::DebugView::RtTriangleHeat,
            crate::debug_view::DebugView::RtTlasBounds,
            crate::debug_view::DebugView::RtBlasBounds,
            crate::debug_view::DebugView::Indirect,
            crate::debug_view::DebugView::PathTrace,
        ] {
            snap.debug_view = view;
            assert!(super::super::needs_gi_proxies(&snap), "{view:?}");
        }
        snap.debug_view = crate::debug_view::DebugView::Final;
        snap.gi_enabled = true;
        assert!(super::super::needs_gi_proxies(&snap));
        snap.probe_gi = true;
        assert!(
            !super::super::needs_gi_proxies(&snap),
            "ProbeVolume не читает proxy-BVH"
        );
        snap.gi_enabled = false;
        snap.ssr_enabled = true;
        assert!(super::super::needs_gi_proxies(&snap));
        snap.ssr_enabled = false;
        snap.indirect_enabled = true;
        assert!(super::super::needs_gi_proxies(&snap));
    }

    #[test]
    fn gi_proxy_key_tracks_actual_content_not_scene_version() {
        let base = snap_with_cube(Mat4::IDENTITY);
        let mut same = snap_with_cube(Mat4::IDENTITY);
        same.scene_serial = base.scene_serial;
        same.meshes = base.meshes.clone();
        assert_eq!(
            super::super::gi_proxy_key(&base),
            super::super::gi_proxy_key(&same)
        );

        let mut moved = snap_with_cube(Mat4::from_translation(Vec3::X));
        moved.scene_serial = base.scene_serial;
        moved.meshes = base.meshes.clone();
        assert_ne!(
            super::super::gi_proxy_key(&base),
            super::super::gi_proxy_key(&moved),
            "Play-motion меняет model без scene_version"
        );
        let mut material = snap_with_cube(Mat4::IDENTITY);
        material.scene_serial = base.scene_serial;
        material.meshes = base.meshes.clone();
        material.instances[0].material.roughness = 0.25;
        assert_ne!(
            super::super::gi_proxy_key(&base),
            super::super::gi_proxy_key(&material)
        );

        let mut mesh = snap_with_cube(Mat4::IDENTITY);
        mesh.scene_serial = base.scene_serial;
        let mut library = crate::mesh::MeshLibrary::procedural();
        let cpu = library.asset(crate::mesh::MeshId::CUBE).cpu.clone();
        library.replace_full(
            crate::mesh::MeshId::CUBE,
            cpu,
            None,
            None,
            None,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );
        mesh.meshes = std::sync::Arc::new(library);
        assert_ne!(
            super::super::gi_proxy_key(&base),
            super::super::gi_proxy_key(&mesh),
            "generation ловит реимпорт на том же MeshId"
        );

        let mut velocity_only = snap_with_cube(Mat4::IDENTITY);
        velocity_only.scene_serial = base.scene_serial;
        velocity_only.meshes = base.meshes.clone();
        velocity_only.instances[0].prev_model = Mat4::from_translation(Vec3::X);
        velocity_only.instances[0].object_id = 999;
        assert_eq!(
            super::super::gi_proxy_key(&base),
            super::super::gi_proxy_key(&velocity_only),
            "prev_model/object_id не входят в proxy"
        );
    }
}

#[cfg(test)]
mod tests_41c {
    use super::super::*;

    /// 42a: блоки кастомных параметров — built-in (object_id, surface_index,
    /// instance, material_slot) + упакованные по типу слова дефолты, хвост
    /// блока — паддинг; порядок блоков = порядок инстансов.
    #[test]
    fn surface_param_blocks_pack_layout_words() {
        use crate::shader_graph::{SgCustomKind, SgCustomParam, SgCustomParams};
        let frame = crate::snapshot::SgCustomParamsFrame {
            layout: SgCustomParams {
                surface: vec![
                    SgCustomParam {
                        name: "wipe".into(),
                        kind: SgCustomKind::F32,
                    },
                    SgCustomParam {
                        name: "count".into(),
                        kind: SgCustomKind::I32,
                    },
                ],
                material: vec![SgCustomParam {
                    name: "mat_g".into(),
                    kind: SgCustomKind::F32,
                }],
                global: Vec::new(),
            },
            surface_defaults: vec![0.75, -3.0],
            material_defaults: vec![0.6],
            // 42c: оверрайд wipe первого снапшота; count — дефолт.
            surface_values: vec![0.9f32.to_bits()],
            // 42d: оверрайд mat_g первого снапшота; второй — дефолт.
            material_values: vec![0.95f32.to_bits()],
            global_words: Vec::new(),
        };
        let plain = || InstanceSnapshot {
            mesh: crate::mesh::MeshId::CUBE,
            model: Mat4::IDENTITY,
            prev_model: Mat4::IDENTITY,
            material: crate::snapshot::MaterialSnapshot::default(),
            transparent: false,
            cast_shadows: true,
            skin_base: 0,
            section: 0,
            sectioned: false,
            object_id: 0,
            lod_override: None,
            lod_fade: 0.,
            morph_weights: Vec::new(),
            refl_probe: 0,
        };
        let mut second = plain();
        second.section = 2;
        let instances = vec![second, plain()];
        let mut words = Vec::new();
        write_custom_param_blocks(&instances, &frame, 2, true, &mut words);
        // Блок: 4 built-in + 2 параметра → 6 слов → 2 строки vec4 → 8 слов.
        assert_eq!(words.len(), 16);
        assert_eq!(
            &words[0..8],
            &[
                0,                       // object_id (придёт с per-surface, 42c)
                2,                       // surface_index = section
                0,                       // instance = obj
                2,                       // material_slot = section
                0.9f32.to_bits(),        // 42c: оверрайд из surface_values
                (-3.0f32 as i32) as u32, // i32 — усечение (дефолт)
                0,
                0, // паддинг до кратности 16 Б
            ]
        );
        assert_eq!(
            &words[8..12],
            &[0, 0, 1, 0],
            "второй блок: section 0, obj 1"
        );
        assert_eq!(
            words[12],
            0.75f32.to_bits(),
            "второй инстанс без оверрайда — дефолт"
        );
        // Материальный набор (42b): те же built-in, слова — из material;
        // 42d: первый инстанс — оверрайд из material_values, второй — дефолт.
        let mut mat = Vec::new();
        write_custom_param_blocks(&instances, &frame, 2, false, &mut mat);
        assert_eq!(mat.len(), 16, "5 слов → 2 строки vec4 → 8 слов на блок");
        assert_eq!(
            &mat[0..6],
            &[
                0,
                2,
                0,
                2,
                0.95f32.to_bits(), // 42d: оверрайд из material_values
                0,                 // паддинг
            ]
        );
        assert_eq!(
            mat[8 + 4],
            0.6f32.to_bits(),
            "второй инстанс без значения — материальный дефолт"
        );
        // Нет инстансов — нет записи в буфер (быстрый путь).
        let mut empty = vec![u32::MAX];
        write_custom_param_blocks(&instances, &frame, 0, true, &mut empty);
        assert!(empty.is_empty());
        write_custom_param_blocks(&instances, &frame, 0, false, &mut empty);
        assert!(empty.is_empty());
    }

    /// Секции (41c): params2.z — «рисуется из CPU-бакетов» — взводится и
    /// шейдер-графом, и секционностью; раскладка записи не изменилась.
    /// params5.w — СТРОГО флаг графа (SG): cs_shadow_cull им отсекает SG от
    /// теневых списков; секционированный не-SG обязан остаться 0 — иначе
    /// выпадет и из списков, и из бакетов (теней нет совсем).
    #[test]
    fn sectioned_instance_flags_custom_draw_path() {
        let library = MeshLibrary::procedural();
        let material = crate::snapshot::MaterialSnapshot::default();
        let inst = |shader, sectioned| crate::snapshot::InstanceSnapshot {
            mesh: crate::mesh::MeshId::CUBE,
            model: Mat4::IDENTITY,
            prev_model: Mat4::IDENTITY,
            material: crate::snapshot::MaterialSnapshot { shader, ..material },
            transparent: false,
            cast_shadows: true,
            skin_base: 0,
            section: 0,
            sectioned,
            object_id: 0,
            lod_override: None,
            lod_fade: 0.,
            morph_weights: Vec::new(),
            refl_probe: 0,
        };
        let read_params2_z = |r: &[f32]| r[48 + 4 + 4 + 2]; // 3×mat4 + albedo + params → z
        let read_params5_w = |r: &[f32]| r[48 + 4 * 7 + 3]; // … + params2/bounds/info/3..5 → w
        let build = |i: crate::snapshot::InstanceSnapshot| {
            let mut record = vec![0.0; crate::resources::INSTANCE_RECORD_SIZE as usize / 4];
            write_instance_record(&i, &library, 0, false, false, 0.0, false, &mut record);
            record
        };
        for cull in [
            crate::shader_graph::SgCull::Back,
            crate::shader_graph::SgCull::Front,
        ] {
            for sectioned in [false, true] {
                let mut i = inst(0, sectioned);
                i.material.cull = cull;
                let mut record = build(i.clone());
                assert_eq!((read_params2_z(&record), read_params5_w(&record)), (1., 1.));
                crate::stage::use_legacy_pbr_routing(&i, &mut record);
                assert_eq!(
                    (read_params2_z(&record), read_params5_w(&record)),
                    (u32::from(sectioned) as f32, 0.)
                );
                let template = crate::procedural_scatter::pack_object_template(&i, &library);
                assert_eq!(template.as_slice(), record);
            }
        }
        assert_eq!(read_params2_z(&build(inst(0, false))), 0.0);
        assert_eq!(read_params2_z(&build(inst(7, false))), 1.0);
        assert_eq!(read_params2_z(&build(inst(0, true))), 1.0);
        // params5.w: только граф. Секционированность не-SG его не взводит.
        assert_eq!(read_params5_w(&build(inst(0, false))), 0.0);
        assert_eq!(read_params5_w(&build(inst(7, false))), 1.0);
        assert_eq!(read_params5_w(&build(inst(0, true))), 0.0);
    }

    #[test]
    fn base_pass_false_excludes_indirect_and_shadow_lists() {
        let library = MeshLibrary::procedural();
        let instance = crate::snapshot::InstanceSnapshot {
            mesh: crate::mesh::MeshId::CUBE,
            model: Mat4::IDENTITY,
            prev_model: Mat4::IDENTITY,
            material: crate::snapshot::MaterialSnapshot {
                base_pass: false,
                ..Default::default()
            },
            transparent: false,
            cast_shadows: true,
            skin_base: 0,
            section: 0,
            sectioned: false,
            object_id: 0,
            lod_override: None,
            lod_fade: 0.,
            morph_weights: Vec::new(),
            refl_probe: 0,
        };
        let mut record = vec![0.0; crate::resources::INSTANCE_RECORD_SIZE as usize / 4];
        write_instance_record(
            &instance,
            &library,
            0,
            false,
            false,
            0.0,
            false,
            &mut record,
        );
        // params2.z исключает indirect color/depth, params2.w — shadow cull.
        assert_eq!(record[48 + 4 + 4 + 2], 1.0);
        assert_eq!(record[48 + 4 + 4 + 3], 0.0);
    }

    /// Сила просвета: params2.x = «Пропускание» × «Сила просвета» (маска
    /// SSS); webray-стекло не задето — снапшот transmission не меняется.
    #[test]
    fn sss_gain_folds_into_translucency_mask() {
        let library = MeshLibrary::procedural();
        let base = crate::snapshot::MaterialSnapshot::default();
        let inst = |transmission, sss_gain| crate::snapshot::InstanceSnapshot {
            mesh: crate::mesh::MeshId::CUBE,
            model: Mat4::IDENTITY,
            prev_model: Mat4::IDENTITY,
            material: crate::snapshot::MaterialSnapshot {
                transmission,
                sss_gain,
                ..base
            },
            transparent: false,
            cast_shadows: true,
            skin_base: 0,
            section: 0,
            sectioned: false,
            object_id: 0,
            lod_override: None,
            lod_fade: 0.,
            morph_weights: Vec::new(),
            refl_probe: 0,
        };
        let read_params2_x = |r: &[f32]| r[48 + 4 + 4]; // 3×mat4 + albedo + params → x
        let build = |i: crate::snapshot::InstanceSnapshot| {
            let mut record = vec![0.0; crate::resources::INSTANCE_RECORD_SIZE as usize / 4];
            write_instance_record(&i, &library, 0, false, false, 0.0, false, &mut record);
            record
        };
        // Дефолт силы 1.0 — маска равна «Пропусканию» (прежний вид).
        assert_eq!(read_params2_x(&build(inst(0.4, 1.0))), 0.4);
        assert_eq!(read_params2_x(&build(inst(0.4, 0.5))), 0.2);
        assert_eq!(read_params2_x(&build(inst(0.0, 1.0))), 0.0);
    }

    /// 49c: выбор уровня по экранному радиусу — пороги, гистерезис, bias,
    /// одноуровневые ассеты; prev сверх числа уровней игнорируется.
    #[test]
    fn lod_selection_thresholds_and_hysteresis() {
        // count = 4: пороги 0.35 / 0.15 / 0.06.
        assert_eq!(select_lod_level(1.0, 4, 0.0, 0), 0);
        assert_eq!(select_lod_level(0.4, 4, 0.0, 0), 0);
        assert_eq!(select_lod_level(0.3, 4, 0.0, 0), 1);
        assert_eq!(select_lod_level(0.1, 4, 0.0, 0), 2);
        assert_eq!(select_lod_level(0.05, 4, 0.0, 0), 3);
        // Гистерезис: возврат наверх только за порогом ×1.15 (0.15 → 0.1725).
        assert_eq!(select_lod_level(0.16, 4, 0.0, 2), 2);
        assert_eq!(select_lod_level(0.18, 4, 0.0, 2), 1);
        // Одноуровневый ассет — всегда 0; bias +1 — детальнее (порог 0.175).
        assert_eq!(select_lod_level(0.1, 1, 0.0, 0), 0);
        assert_eq!(select_lod_level(0.3, 4, 1.0, 0), 0);
        assert_eq!(select_lod_level(0.17, 4, 1.0, 0), 1);
        // prev сверх числа уровней (ассет подменён) — не мешает выбору.
        assert_eq!(select_lod_level(0.01, 2, 0.0, 5), 1);
    }

    /// Ключ значений PBR-материала (41c): одинаковые материалы — один ключ
    /// (бакет сливается), отличие в любом поле — разные.
    #[test]
    fn pbr_bucket_key_groups_identical_materials() {
        let mut a = crate::snapshot::MaterialSnapshot::default();
        let b = a;
        assert_eq!(pbr_bucket_key(&a), pbr_bucket_key(&b));
        a.albedo.x += 0.1;
        assert_ne!(pbr_bucket_key(&a), pbr_bucket_key(&b));
        let mut c = b;
        c.texture = 3;
        assert_ne!(pbr_bucket_key(&c), pbr_bucket_key(&b));
    }

    /// DLAA в PostParams (порт GShade DLAA.fx): сила гейтится extract'ом
    /// (world.dlaa_enabled → 0, debug → −1); дефолт силы = 1.0 (полная при
    /// включении тогглом). lambda/epsilon/порог — константы дефолтов GShade
    /// в обоих состояниях (шейдер читает их безусловно).
    #[test]
    fn post_params_dlaa_strength_gate_and_constants() {
        use crate::snapshot::{DEFAULT_DLAA_EPSILON, DEFAULT_DLAA_LAMBDA, DEFAULT_DLAA_THRESHOLD};
        let words = |u: &[f32]| [u[56], u[57], u[58], u[59]];
        let expected = [
            0.0,
            DEFAULT_DLAA_LAMBDA,
            DEFAULT_DLAA_EPSILON,
            DEFAULT_DLAA_THRESHOLD,
        ];
        assert_eq!(
            crate::snapshot::PostSettingsSnapshot::default().dlaa_strength,
            1.0,
            "дефолт силы — полная (нейтральность держит гейт extract)"
        );
        let mut post = crate::snapshot::PostSettingsSnapshot::default();
        post.dlaa_strength = 0.0; // выкл (extract при !dlaa_enabled)
        let off = super::super::build_post_params(&post, 0.016, 0);
        assert_eq!(off.len() * 4, crate::resources::POST_PARAMS_SIZE as usize);
        assert_eq!(words(&off), expected, "выкл: сила 0, константы на месте");
        post.dlaa_strength = 1.0;
        let on = super::super::build_post_params(&post, 0.016, 0);
        let mut expected_on = expected;
        expected_on[0] = 1.0;
        assert_eq!(words(&on), expected_on, "вкл: сила 1, константы те же");
        post.dlaa_strength = 0.3;
        let partial = super::super::build_post_params(&post, 0.016, 0);
        assert_eq!(
            words(&partial)[0],
            0.3,
            "слайдер едет в uniform без клиппинга"
        );
    }

    /// SMAA в PostParams (порт SMAA.h v2.8): слова 60–63 — порог (гейтится
    /// extract'ом: world.smaa_enabled → 0, debug → −1), corner rounding
    /// (константа 25, как #define SMAA_CORNER_ROUNDING), не-каноническая
    /// сила бленда (1.0 = каноника; гейтит проход только порог). Порядок:
    /// после DLAA (56–59), до него не вставлять.
    #[test]
    fn post_params_smaa_threshold_gate_and_constants() {
        use crate::snapshot::{
            DEFAULT_SMAA_CORNER_ROUNDING, DEFAULT_SMAA_STRENGTH, DEFAULT_SMAA_THRESHOLD,
        };
        let words = |u: &[f32]| [u[60], u[61], u[62], u[63]];
        assert_eq!(
            crate::snapshot::PostSettingsSnapshot::default().smaa_threshold,
            DEFAULT_SMAA_THRESHOLD,
            "дефолт порога — пресет Ultra"
        );
        assert_eq!(
            crate::snapshot::PostSettingsSnapshot::default().smaa_strength,
            DEFAULT_SMAA_STRENGTH,
            "дефолт силы — канонический SMAA"
        );
        let mut post = crate::snapshot::PostSettingsSnapshot::default();
        post.smaa_threshold = 0.0; // выкл (extract при !smaa_enabled)
        let off = super::super::build_post_params(&post, 0.016, 0);
        assert_eq!(
            words(&off),
            [
                0.0,
                DEFAULT_SMAA_CORNER_ROUNDING,
                DEFAULT_SMAA_STRENGTH,
                0.0
            ],
            "выкл: порог 0, corner rounding и сила на месте"
        );
        post.smaa_threshold = -DEFAULT_SMAA_THRESHOLD; // debug (smaa_debug)
        let debug = super::super::build_post_params(&post, 0.016, 0);
        assert_eq!(
            words(&debug)[0],
            -DEFAULT_SMAA_THRESHOLD,
            "знак порога несёт debug-режим (паритет DLAA)"
        );
        post.smaa_strength = 1.7;
        let strong = super::super::build_post_params(&post, 0.016, 0);
        assert_eq!(
            words(&strong)[2],
            1.7,
            "слайдер силы едет в uniform без клиппинга (кламп в шейдере)"
        );
    }

    /// Пакетная запись сохраняет исходный порядок и полностью перезаписывает
    /// переиспользуемые буферы; уменьшение набора отсекает старый хвост.
    #[test]
    fn instance_record_batches_cover_reused_buffers() {
        let library = MeshLibrary::procedural();
        let instances: Vec<_> = (0..17)
            .map(|i| {
                let model = Mat4::from_scale_rotation_translation(
                    Vec3::new(0.5 + (i % 3) as f32, 1.0, 1.5),
                    glam::Quat::from_rotation_y(i as f32 * 0.01),
                    Vec3::new(i as f32 * 0.25, (i % 11) as f32, -(i as f32)),
                );
                InstanceSnapshot {
                    mesh: crate::mesh::MeshId::CUBE,
                    model,
                    prev_model: Mat4::from_translation(model.w_axis.truncate() - Vec3::X),
                    material: crate::snapshot::MaterialSnapshot {
                        shader: (i % 3) as u64,
                        ..Default::default()
                    },
                    transparent: i % 5 == 0,
                    cast_shadows: i % 7 != 0,
                    skin_base: 0,
                    section: (i % 7) as u32,
                    sectioned: i % 2 == 0,
                    object_id: (i * 17 + 3) as u64,
                    lod_override: None,
                    lod_fade: 0.,
                    morph_weights: Vec::new(),
                    refl_probe: 0,
                }
            })
            .collect();
        let inputs: Vec<_> = (0..instances.len())
            .map(|i| InstanceRecordInput {
                planar_slot: ((i + 1) % 5) as u32,
                lod: (i % 3) as u8,
                forced: i % 4 == 0,
                moved: i % 5 == 0,
                bounds_inflate: (i % 3) as f32 * 0.1,
                tess_stage2: i % 6 == 0,
                camera_rejected: false,
                disable_sided_pbr: false,
            })
            .collect();
        use super::super::frame_data::PLANAR_SLOT_WORD;
        assert_eq!(InstanceRecordInput::default().planar_slot, 1);
        let record_floats = crate::resources::INSTANCE_RECORD_SIZE as usize / 4;
        let mut expected_records = vec![f32::NAN; instances.len() * record_floats];
        let mut expected_bounds = vec![[f32::NAN; 4]; instances.len()];
        for (i, (instance, input)) in instances.iter().zip(&inputs).enumerate() {
            expected_bounds[i] = write_instance_record(
                instance,
                &library,
                input.lod,
                input.forced,
                input.moved,
                input.bounds_inflate,
                input.tess_stage2,
                &mut expected_records[i * record_floats..(i + 1) * record_floats],
            );
            let selector = &mut expected_records[i * record_floats + PLANAR_SLOT_WORD];
            assert_eq!(selector.to_bits(), 1.0f32.to_bits(), "scalar default must be exact");
            *selector = input.planar_slot as f32;
        }
        let mut records = vec![f32::NAN; instances.len() * record_floats];
        let mut bounds = vec![[f32::NAN; 4]; instances.len()];
        write_instance_records(&instances, &library, &inputs, &mut records, &mut bounds);
        assert!(records
            .iter()
            .zip(&expected_records)
            .all(|(a, b)| a.to_bits() == b.to_bits()));
        assert_eq!(bounds, expected_bounds);

        write_instance_records(
            &instances[..1],
            &library,
            &inputs[..1],
            &mut records,
            &mut bounds,
        );
        assert_eq!(records, expected_records[..record_floats]);
        assert_eq!(bounds, expected_bounds[..1]);

        // Main-camera-only cluster culling must not change shadow casts
        // or the ABI size of a GPU object record.
        let mut rejected = inputs[1];
        rejected.camera_rejected = true;
        write_instance_records(
            &instances[1..2],
            &library,
            &[rejected],
            &mut records,
            &mut bounds,
        );
        assert_eq!(records.len(), record_floats);
        assert_eq!(
            records[3 * 16 + 7 * 4],
            -1.0,
            "params5.x rejects camera draw"
        );
        assert_eq!(
            records[3 * 16 + 2 * 4 + 3],
            1.0,
            "params2.w preserves shadow cast"
        );
        write_instance_records(
            &instances[1..2],
            &library,
            &inputs[1..2],
            &mut records,
            &mut bounds,
        );
        assert_eq!(
            records[3 * 16 + 7 * 4],
            if inputs[1].moved { 1.0 } else { 0.0 },
            "the reused GPU record must clear camera rejection next frame"
        );
        // Identical immutable instances bypass normal-matrix recomputation.
        let generation = library.asset(instances[1].mesh).generation;
        let mut optimized = records.clone();
        let mut optimized_bounds = Vec::new();
        let mut optimized_dirty = Vec::new();
        let repacked = write_instance_records_incremental(
            &instances[1..2],
            &library,
            &inputs[1..2],
            &[true],
            &instances[1..2],
            &inputs[1..2],
            &[generation],
            &mut optimized,
            &mut optimized_bounds,
            &mut optimized_dirty,
        );
        assert_eq!(repacked, 0);
        assert!(optimized
            .iter()
            .zip(&records)
            .all(|(a, b)| a.to_bits() == b.to_bits()));

        // A changed plane binding invalidates an otherwise identical record.
        let mut rebound = inputs[1];
        rebound.planar_slot = 4;
        let repacked = write_instance_records_incremental(
            &instances[1..2],
            &library,
            &[rebound],
            &[true],
            &instances[1..2],
            &inputs[1..2],
            &[generation],
            &mut optimized,
            &mut optimized_bounds,
            &mut optimized_dirty,
        );
        assert_eq!(repacked, 1);
        assert_eq!(optimized[PLANAR_SLOT_WORD], 4.0);
        assert_eq!(optimized.iter().enumerate().filter(|(i, v)| **v != records[*i]).map(|(i, _)| i).collect::<Vec<_>>(), vec![PLANAR_SLOT_WORD]);

        // Camera visibility, mesh generation, and transform invalidate records.
        let mut rejected = inputs[1];
        rejected.camera_rejected = true;
        let repacked = write_instance_records_incremental(
            &instances[1..2],
            &library,
            &[rejected],
            &[true],
            &instances[1..2],
            &inputs[1..2],
            &[generation],
            &mut optimized,
            &mut optimized_bounds,
            &mut optimized_dirty,
        );
        assert_eq!(repacked, 1);
        assert_eq!(optimized[3 * 16 + 7 * 4], -1.0);

        let repacked = write_instance_records_incremental(
            &instances[1..2],
            &library,
            &inputs[1..2],
            &[true],
            &instances[1..2],
            &inputs[1..2],
            &[generation.wrapping_add(1)],
            &mut optimized,
            &mut optimized_bounds,
            &mut optimized_dirty,
        );
        assert_eq!(repacked, 1);
    }
}

#[cfg(test)]
mod skin_history_tests {
    use super::pt_scene_tests::snap_with;
    use crate::anim::{LocalTransform, Skeleton};
    use crate::mesh::{MeshLibrary, SkinAsset};
    use crate::stage::renderer_prepare::resolve_previous_skin_palette;
    use glam::{Mat4, Vec3};
    use std::sync::Arc;

    fn skinned_snapshot() -> crate::snapshot::RenderSnapshot {
        skinned_snapshot_with(1)
    }

    fn skinned_snapshot_with(joints: usize) -> crate::snapshot::RenderSnapshot {
        let mut meshes = MeshLibrary::procedural();
        let cpu = crate::mesh::cube();
        let skin = SkinAsset {
            joints: vec![[0; 4]; cpu.vertices.len()],
            weights: vec![[1.0, 0.0, 0.0, 0.0]; cpu.vertices.len()],
            skeleton: Arc::new(Skeleton {
                name: "test".into(),
                parents: (0..joints).map(|i| i as i32 - 1).collect(),
                names: (0..joints).map(|i| format!("joint{i}")).collect(),
                rest_local: vec![LocalTransform::default(); joints],
                inverse_binds: vec![Mat4::IDENTITY; joints],
            }),
            clips: Arc::new(Vec::new()),
            modifiers: Vec::new(),
            blend_spaces: Vec::new(),
            sections: Vec::new(),
            clip_tags: Vec::new(),
        };
        let mesh = meshes.push_skinned("skinned".into(), cpu, skin);
        let mut snapshot = snap_with(Arc::new(meshes), mesh, Mat4::IDENTITY);
        snapshot.instances[0].object_id = 77;
        snapshot
    }

    include!("tests/compact_skin_history.rs");

    #[test]
    fn current_skin_bounds_follow_pose_and_cover_morph_expansion() {
        let mut snapshot = skinned_snapshot();
        let pose = Mat4::from_translation(Vec3::new(8.0, 2.0, -3.0));
        snapshot.skin_palette = vec![pose];
        let inst = &snapshot.instances[0];
        let asset = snapshot.meshes.asset(inst.mesh);
        let b = super::super::frame_data::skinned_world_sphere(
            asset,
            inst,
            &snapshot.skin_palette,
            0.5,
            0.25,
        )
        .expect("valid pose");
        let center = Vec3::new(b[0], b[1], b[2]);
        let lo = Vec3::from(asset.aabb_min) - Vec3::splat(0.5);
        let hi = Vec3::from(asset.aabb_max) + Vec3::splat(0.5);
        for corner in 0..8 {
            let p = Vec3::new(
                if corner & 1 == 0 { lo.x } else { hi.x },
                if corner & 2 == 0 { lo.y } else { hi.y },
                if corner & 4 == 0 { lo.z } else { hi.z },
            );
            assert!((pose.transform_point3(p) - center).length() + 0.25 <= b[3] + 1e-4);
        }
        assert!(
            super::super::frame_data::skinned_world_sphere(asset, inst, &[], 0.0, 0.0).is_none()
        );
    }

    #[test]
    fn previous_skin_palette_tracks_pose_and_stops_with_it() {
        let mut snapshot = skinned_snapshot();
        let pose_a = Mat4::IDENTITY;
        let pose_b = Mat4::from_translation(Vec3::X);
        snapshot.skin_palette = vec![pose_a];
        let mut history = std::collections::HashMap::new();

        let first = resolve_previous_skin_palette(&snapshot, false, &mut history);
        assert_eq!(first, vec![pose_a], "первый кадр: нулевая velocity");

        snapshot.skin_palette = vec![pose_b];
        let moving = resolve_previous_skin_palette(&snapshot, true, &mut history);
        assert_eq!(
            moving,
            vec![pose_a],
            "движение сравнивается с прошлой позой"
        );
        assert_eq!(
            history[&77].block,
            vec![pose_b],
            "текущая поза стала историей"
        );

        let stopped = resolve_previous_skin_palette(&snapshot, true, &mut history);
        assert_eq!(
            stopped,
            vec![pose_b],
            "после остановки velocity снова нулевая"
        );

        snapshot.skin_palette = vec![pose_a];
        let reset = resolve_previous_skin_palette(&snapshot, false, &mut history);
        assert_eq!(reset, vec![pose_a], "сброс истории не тянет старую позу");
    }

    #[test]
    fn previous_skin_block_length_ignores_hidden_palette_entries() {
        let mut snapshot = skinned_snapshot();
        let pose_a = Mat4::IDENTITY;
        let pose_b = Mat4::from_translation(Vec3::X);
        let hidden = Mat4::from_translation(Vec3::Y);
        // В extract палитра включает скрытый скин, а instances — нет.
        snapshot.skin_palette = vec![pose_a, hidden];
        let mut history = std::collections::HashMap::new();
        resolve_previous_skin_palette(&snapshot, false, &mut history);

        // На следующем кадре бывший скрытый объект стал видимым. Его появление
        // не должно менять длину уже существующего блока A и гасить его velocity.
        let mut appeared = snapshot.instances[0].clone();
        appeared.object_id = 78;
        appeared.skin_base = 1;
        snapshot.instances.push(appeared);
        snapshot.skin_palette = vec![pose_b, pose_b];
        let resolved = resolve_previous_skin_palette(&snapshot, true, &mut history);
        assert_eq!(resolved, vec![pose_a, pose_b]);
    }
}

mod time_of_day;
