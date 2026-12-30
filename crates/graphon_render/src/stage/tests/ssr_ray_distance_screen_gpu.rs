//! Numeric oracle for the production SSR ray marcher. The depth buffer and its
//! min/max pyramid describe a frontoparallel target at a known ray parameter.
//! Feeding a known ray avoids conflating the allowed range with GGX sampling.
use crate::mesh::{MeshId, MeshLibrary};
use glam::Mat4;
use wgpu::{util::DeviceExt, *};

#[test]
#[ignore = "requires hardware Vulkan"]
fn ssr_ray_distance_screen_gpu() {
    let instance = Instance::new(InstanceDescriptor {
        backends: Backends::VULKAN,
        ..InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(adapter.get_info().device_type, DeviceType::Cpu);
    let (d, q) = pollster::block_on(adapter.request_device(&DeviceDescriptor::default())).unwrap();
    const N: u32 = 32;
    let size = Extent3d {
        width: N,
        height: N,
        depth_or_array_layers: 1,
    };
    let texture = |format, levels, usage| {
        d.create_texture(&TextureDescriptor {
            label: None,
            size,
            format,
            usage,
            dimension: TextureDimension::D2,
            mip_level_count: levels,
            sample_count: 1,
            view_formats: &[],
        })
    };
    let depth = texture(
        TextureFormat::Depth32Float,
        1,
        TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
    );
    // Use RG16Float? No: it would quantize metre thresholds at the far end of this fixture.
    let pyr = texture(
        TextureFormat::Rg32Float,
        6,
        TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
    );
    let dv = depth.create_view(&Default::default());
    let pv = pyr.create_view(&Default::default());
    let out = d.create_buffer(&BufferDescriptor {
        label: None,
        size: 8,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let read = d.create_buffer(&BufferDescriptor {
        label: None,
        size: 8,
        usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut snap = super::pt_scene_tests::snap_with(
        MeshLibrary::procedural().into(),
        MeshId::CUBE,
        Mat4::IDENTITY,
    );
    snap.camera.proj = Mat4::perspective_rh(90f32.to_radians(), 1., 0.1, 100.);
    let ssr = crate::resources::resolve_imports(include_str!("../../../../../shaders/ssr.wgsl"));
    let entry = r#"
@group(2) @binding(0) var<storage, read_write> witness: vec2f;
@compute @workgroup_size(1)
fn probe_range() {
    // Keep the oracle bind layout identical even if the driver folds SSR_HIZ=false.
    if (any(textureDimensions(depth_pyramid) != textureDimensions(g_depth))) {
        witness = vec2f(-2.); return;
    }
    witness = ssr_screen_hit(vec3f(0.,0.,-2.),vec3f(0.6,0.,-0.8),0.045,textureDimensions(g_depth));
}
"#;
    for hiz in [false, true] {
        let src = if hiz {
            ssr.clone()
        } else {
            ssr.replace(
                "const SSR_HIZ: bool = true;",
                "const SSR_HIZ: bool = false;",
            )
        };
        let m = d.create_shader_module(ShaderModuleDescriptor {
            label: Some("SSR range oracle, production marcher"),
            source: ShaderSource::Wgsl((src + entry).into()),
        });
        let pipe = d.create_compute_pipeline(&ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &m,
            entry_point: Some("probe_range"),
            compilation_options: Default::default(),
            cache: None,
        });
        let group = |n, entries: &[BindGroupEntry<'_>]| {
            d.create_bind_group(&BindGroupDescriptor {
                label: None,
                layout: &pipe.get_bind_group_layout(n),
                entries,
            })
        };
        let g1 = group(
            1,
            &[
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&dv),
                },
                BindGroupEntry {
                    binding: 7,
                    resource: BindingResource::TextureView(&pv),
                },
            ],
        );
        let g2 = group(
            2,
            &[BindGroupEntry {
                binding: 0,
                resource: out.as_entire_binding(),
            }],
        );
        for target in [3.75f32, 13., 46., 70.] {
            let z = 2. + 0.8 * target;
            let (n, f) = (snap.camera.near, snap.camera.far);
            let sd = (f - n * f / z) / (f - n);
            let mut enc = d.create_command_encoder(&Default::default());
            drop(enc.begin_render_pass(&RenderPassDescriptor {
                label: None,
                color_attachments: &[],
                depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                    view: &dv,
                    depth_ops: Some(Operations {
                        load: LoadOp::Clear(sd),
                        store: StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            }));
            q.submit([enc.finish()]);
            for mip in 0..6 {
                let w = N >> mip;
                let data = sd.to_le_bytes().repeat((w * w * 2) as usize);
                q.write_texture(
                    TexelCopyTextureInfo {
                        mip_level: mip,
                        ..pyr.as_image_copy()
                    },
                    &data,
                    TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(8 * w),
                        rows_per_image: Some(w),
                    },
                    Extent3d {
                        width: w,
                        height: w,
                        depth_or_array_layers: 1,
                    },
                );
            }
            let mut legacy = None;
            for cap in [0., 10000., 0.001, target - 0.20, target + 0.20] {
                snap.ssr_ray_distance = cap;
                let u = crate::stage::build_frame_uniform(
                    &snap,
                    &[],
                    0,
                    1.,
                    &snap.camera.proj,
                    &snap.camera.proj.inverse(),
                    &snap.camera.proj,
                    1.,
                    (N, N),
                    (N, N),
                    false,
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
                let uniform = d.create_buffer_init(&util::BufferInitDescriptor {
                    label: None,
                    contents: crate::stage::frame_uniform_as_bytes(&u),
                    usage: BufferUsages::UNIFORM,
                });
                let g0 = group(
                    0,
                    &[BindGroupEntry {
                        binding: 0,
                        resource: uniform.as_entire_binding(),
                    }],
                );
                let mut enc = d.create_command_encoder(&Default::default());
                {
                    let mut pass = enc.begin_compute_pass(&Default::default());
                    pass.set_pipeline(&pipe);
                    pass.set_bind_group(0, &g0, &[]);
                    pass.set_bind_group(1, &g1, &[]);
                    pass.set_bind_group(2, &g2, &[]);
                    pass.dispatch_workgroups(1, 1, 1);
                }
                enc.copy_buffer_to_buffer(&out, 0, &read, 0, 8);
                q.submit([enc.finish()]);
                let (tx, rx) = std::sync::mpsc::channel();
                read.slice(..)
                    .map_async(MapMode::Read, move |r| tx.send(r).unwrap());
                d.poll(PollType::wait_indefinitely()).unwrap();
                rx.recv().unwrap().unwrap();
                let words: [u8; 8] = read.slice(..).get_mapped_range().unwrap()[..]
                    .try_into()
                    .unwrap();
                read.unmap();
                let u = f32::from_le_bytes(words[..4].try_into().unwrap());
                let horizon = if hiz { 64. } else { 40.96 };
                let expected = target < horizon && (cap == 0. || target <= cap);
                assert_eq!(
                    u >= 0.,
                    expected,
                    "HiZ={hiz}, target={target}, cap={cap}, hit_u={u}"
                );
                if expected {
                    let oracle_u = 0.5 + 0.3 * target / z;
                    assert!(
                        (u - oracle_u).abs() < 0.01,
                        "HiZ={hiz}, target={target}, {u} vs {oracle_u}"
                    );
                }
                if cap == 0. {
                    legacy = Some(words);
                }
                if cap == 10000. {
                    assert_eq!(
                        legacy,
                        Some(words),
                        "unchanged horizon, HiZ={hiz}, t={target}"
                    );
                }
            }
        }
    }
}
