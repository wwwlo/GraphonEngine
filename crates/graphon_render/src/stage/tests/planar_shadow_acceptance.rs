//! GPU shadow producer/consumer regression, including legacy and split frame encoding.
use super::*;

struct UniformProbe {
    pipe: ComputePipeline,
    group: BindGroup,
    out: Buffer,
    staging: Buffer,
}

impl UniformProbe {
    // Read the actual upload through its existing UNIFORM binding. No extra production usage.
    fn new(g: &Gpu, uniform: &Buffer) -> Self {
        let frame_fields = include_str!("../../../../../shaders/common.wgsl")
            .split_once("struct Frame {")
            .unwrap()
            .1
            .split_once('}')
            .unwrap()
            .0;
        let source = format!(
            r#"
            struct Frame {{ {frame_fields} }}
            @group(0) @binding(0) var<uniform> frame: Frame;
            @group(0) @binding(1) var<storage, read_write> flags: vec4f;
            @compute @workgroup_size(1) fn main() {{
                flags = vec4f(frame.shadows.x, frame.debug_extra.z, frame.shadow_params.x, 0.);
            }}"#
        );
        let module = g.d.create_shader_module(ShaderModuleDescriptor {
            label: Some("planar shadow flag witness"),
            source: ShaderSource::Wgsl(source.into()),
        });
        let pipe = g.d.create_compute_pipeline(&ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let make_buffer = |usage| {
            g.d.create_buffer(&BufferDescriptor {
                label: None,
                size: 16,
                usage,
                mapped_at_creation: false,
            })
        };
        let out = make_buffer(BufferUsages::STORAGE | BufferUsages::COPY_SRC);
        let staging = make_buffer(BufferUsages::MAP_READ | BufferUsages::COPY_DST);
        let group = g.d.create_bind_group(&BindGroupDescriptor {
            label: None,
            layout: &pipe.get_bind_group_layout(0),
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: out.as_entire_binding(),
                },
            ],
        });
        Self {
            pipe,
            group,
            out,
            staging,
        }
    }
    fn read(&self, g: &Gpu) -> [f32; 3] {
        let mut enc = g.d.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.pipe);
            pass.set_bind_group(0, &self.group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        enc.copy_buffer_to_buffer(&self.out, 0, &self.staging, 0, Some(16));
        g.q.submit([enc.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        self.staging
            .slice(..)
            .map_async(MapMode::Read, move |r| tx.send(r).unwrap());
        g.d.poll(PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let data = self.staging.slice(..).get_mapped_range().unwrap();
        let flags = std::array::from_fn(|i| {
            f32::from_le_bytes(data[i * 4..(i + 1) * 4].try_into().unwrap())
        });
        drop(data);
        self.staging.unmap();
        flags
    }
}
#[test]
#[ignore = "requires hardware Vulkan adapter"]
fn planar_p0_shadow_passes_follow_the_mirror_capture_gpu() {
    let g = Gpu::new();
    let mut fx = Run::new(&g, SIZE);
    let mut s = snapshot();
    let eye = Vec3::new(1.0, 2.0, 3.0);
    s.camera.position = eye;
    s.camera.view = glam::camera::rh::view::look_at_mat4(eye, Vec3::ZERO, Vec3::Y);
    s.camera.inv_view = s.camera.view.inverse();
    s.camera.proj = glam::camera::rh::proj::directx::perspective(
        0.9,
        SIZE.0 as f32 / SIZE.1 as f32,
        s.camera.near,
        s.camera.far,
    );
    s.camera.view_proj = s.camera.proj * s.camera.view;
    s.camera.inv_view_proj = s.camera.view_proj.inverse();
    let sun = crate::snapshot::DirectionalSnapshot {
        dir_to_light: Vec3::new(0.3, 0.9, 0.3).normalize(),
        color: Vec3::ONE,
        intensity: 1.0,
        sun_size: 0.0,
    };
    let shadow_index =
        fx.r.stages
            .iter()
            .position(|stage| stage.name == "planar_shadow")
            .unwrap();
    let mirror_index =
        fx.r.stages
            .iter()
            .position(|stage| stage.name == "planar_reflection")
            .unwrap();
    let mut observed = Vec::new();
    let mut uniform = Vec::new();
    for (enabled, shadows, has_sun, global_shadows, view, reversed, split) in [
        (true, true, true, true, DebugView::Final, false, false),
        (false, true, true, true, DebugView::Final, false, false),
        (true, false, true, true, DebugView::Final, false, false),
        (true, true, false, true, DebugView::Final, false, false),
        (
            true,
            true,
            true,
            true,
            DebugView::PlanarReflection,
            false,
            false,
        ),
        (true, true, true, false, DebugView::Final, false, false),
        (true, true, true, true, DebugView::Final, true, false),
        (true, true, true, true, DebugView::Final, false, true),
        (false, true, true, true, DebugView::Final, false, true),
    ] {
        s.planar.enabled = enabled;
        s.planar.shadows = shadows;
        s.shadows_enabled = global_shadows;
        s.sun = has_sun.then_some(sun);
        s.debug_view = view;
        if reversed {
            fx.r.stages.swap(shadow_index, mirror_index);
        }
        fx.frame(&g, &s, split);
        let report = fx.r.take_frame_report().unwrap();
        let cascades = report
            .stages
            .iter()
            .flat_map(|stage| &stage.sub_passes)
            .filter(|label| label.starts_with("planar shadow cascade "))
            .count();
        observed.push(cascades);
        if enabled {
            uniform.push(UniformProbe::new(&g, &fx.r.resources.planar_frame_buffer).read(&g));
        }
        if reversed {
            fx.r.stages.swap(shadow_index, mirror_index);
        }
    }
    println!("encoded cascade counts: {observed:?}; active mirror uniforms [strength, atlas, fitted count]: {uniform:?}");
    assert_eq!(
        uniform,
        [
            [1., 1., 2.],
            [0., 0., 1.],
            [0., 0., 1.],
            [1., 1., 2.],
            [0., 0., 1.],
            [0., 0., 1.],
            [1., 1., 2.]
        ]
    );
    assert_eq!(
        observed,
        [2, 0, 0, 0, 2, 0, 0, 2, 0],
        "actual encoded mirror-shadow cascades"
    );
    s.planar.enabled = true;
    s.planar.shadows = true;
    s.shadows_enabled = true;
    s.sun = Some(sun);
    for (requested, fitted) in [(1, 1usize), (2, 2), (4, 2)] {
        s.shadows.cascades = requested;
        fx.frame(&g, &s, false);
        let count =
            fx.r.take_frame_report()
                .unwrap()
                .stages
                .iter()
                .flat_map(|stage| &stage.sub_passes)
                .filter(|label| label.starts_with("planar shadow cascade "))
                .count();
        let flags = UniformProbe::new(&g, &fx.r.resources.planar_frame_buffer).read(&g);
        println!("requested={requested} encoded={count} mirror_uniform={flags:?}");
        assert_eq!(count, fitted);
        assert_eq!(flags, [1.0, 1.0, fitted as f32]);
    }
}

#[test]
fn planar_shadow_requires_an_available_ordered_producer_and_receiver() {
    let mut scene = snapshot();
    scene.planar.enabled = true;
    scene.planar.shadows = true;
    scene.shadows_enabled = true;
    scene.sun = Some(crate::snapshot::DirectionalSnapshot {
        dir_to_light: Vec3::Y,
        color: Vec3::ONE,
        intensity: 1.0,
        sun_size: 0.0,
    });
    let mut stages = crate::default_stages();
    stages.retain(|s| matches!(s.name, "planar_shadow" | "planar_reflection"));
    let names = stages.iter().map(|s| s.name).collect::<Vec<_>>();
    let mut plan = crate::stage::EncodePlan::new(&names, DebugView::Final, 1, false);
    plan.skips.fill(None);
    assert_eq!(plan.planar_shadow_light(&scene, &stages), Some(Vec3::Y));
    for skip in 0..2 {
        plan.skips[skip] = Some("diagnostic skip");
        assert_eq!(plan.planar_shadow_light(&scene, &stages), None);
        plan.skips[skip] = None;
    }
    assert_eq!(plan.planar_shadow_light(&scene, &stages[..1]), None);
    assert_eq!(plan.planar_shadow_light(&scene, &stages[1..]), None);
    scene.debug_view = DebugView::Wireframe;
    assert_eq!(plan.planar_shadow_light(&scene, &stages), None);
    scene.debug_view = DebugView::TransparentCoverage;
    assert_eq!(plan.planar_shadow_light(&scene, &stages), Some(Vec3::Y));
}
