//! Exercise the actual final entry points; do not compare against another copy of the shader.
use wgpu::{util::DeviceExt, *};

const BLIT: &str = include_str!("../../../../shaders/blit.wgsl");
const CAS: &str = include_str!("../../../../shaders/cas.wgsl");

fn device(timed: bool) -> (Device, Queue) {
    let i = Instance::new(InstanceDescriptor {
        backends: Backends::VULKAN,
        ..InstanceDescriptor::new_without_display_handle()
    });
    let a = pollster::block_on(i.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    let info = a.get_info();
    assert_ne!(info.device_type, DeviceType::Cpu);
    eprintln!(
        "hardware GPU={} {} {:?}",
        info.name, info.driver_info, info.backend
    );
    pollster::block_on(a.request_device(&DeviceDescriptor {
        required_features: if timed {
            Features::TIMESTAMP_QUERY
        } else {
            Features::empty()
        },
        ..Default::default()
    }))
    .unwrap()
}

// Reflect the actual frame ABI so this fixture does not hardcode offsets deep in Frame.
fn uniform(module: &naga::Module, name: &str, values: &[(&str, [f32; 4])]) -> Vec<f32> {
    let ty = module
        .types
        .iter()
        .find(|(_, t)| t.name.as_deref() == Some(name))
        .unwrap()
        .1;
    let naga::TypeInner::Struct { members, span } = &ty.inner else {
        panic!("expected struct")
    };
    let mut data = vec![0.; *span as usize / 4];
    for (field, value) in values {
        if let Some(member) = members.iter().find(|m| m.name.as_deref() == Some(field)) {
            let at = member.offset as usize / 4;
            data[at..at + 4].copy_from_slice(value);
        }
    }
    data
}
fn texture(d: &Device, w: u32, h: u32, fmt: TextureFormat) -> Texture {
    d.create_texture(&TextureDescriptor {
        label: None,
        size: Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: fmt,
        usage: TextureUsages::TEXTURE_BINDING
            | TextureUsages::COPY_DST
            | TextureUsages::RENDER_ATTACHMENT
            | TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}
fn write(q: &Queue, t: &Texture, raw: &[u8]) {
    q.write_texture(
        t.as_image_copy(),
        raw,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(t.width() * 4),
            rows_per_image: None,
        },
        t.size(),
    );
}
fn read(d: &Device, b: &Buffer) -> Vec<u8> {
    let (tx, rx) = std::sync::mpsc::channel();
    b.slice(..)
        .map_async(MapMode::Read, move |r| tx.send(r).unwrap());
    d.poll(PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let data = b.slice(..).get_mapped_range().unwrap().to_vec();
    b.unmap();
    data
}

struct Draw {
    pipeline: RenderPipeline,
    frame_group: BindGroup,
    image_group: BindGroup,
}
impl Draw {
    fn new(
        d: &Device,
        src: &Texture,
        overlay: &Texture,
        entry: &str,
        settings: [f32; 4],
        debug: f32,
        show_ui: bool,
    ) -> Self {
        let source = if entry == "fs_cas" { CAS } else { BLIT };
        let source = crate::resources::resolve_imports(source);
        let parsed = naga::front::wgsl::parse_str(&source)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
        let module = d.create_shader_module(ShaderModuleDescriptor {
            label: None,
            source: ShaderSource::Wgsl(source.into()),
        });
        let buf = |data: Vec<f32>| {
            d.create_buffer_init(&util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::cast_slice(&data),
                usage: BufferUsages::UNIFORM,
            })
        };
        let frame = buf(uniform(
            &parsed,
            "Frame",
            &[
                ("params", [0., debug, 1., 0.]),
                ("post", [0.6, 0., 0., 0.2]),
                ("output", [1., if show_ui { 0. } else { 1. }, 0., 0.]),
            ],
        ));
        let post = buf(uniform(
            &parsed,
            "PostParams",
            &[("sharpen_deblur", settings)],
        ));
        let bgl = |entries: &[BindGroupLayoutEntry]| {
            d.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: None,
                entries,
            })
        };
        let binding = |binding, ty| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::VERTEX_FRAGMENT,
            ty,
            count: None,
        };
        let ub = || BindingType::Buffer {
            ty: BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        };
        let image = || BindingType::Texture {
            sample_type: TextureSampleType::Float { filterable: true },
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
        };
        let global = bgl(&[binding(0, ub()), binding(5, ub())]);
        let images = bgl(&[
            binding(0, image()),
            binding(1, BindingType::Sampler(SamplerBindingType::Filtering)),
            binding(2, image()),
            binding(3, image()),
        ]);
        let layout = d.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&global), Some(&images)],
            immediate_size: 0,
        });
        let pipeline = d.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("restore acceptance"),
            layout: Some(&layout),
            vertex: VertexState {
                module: &module,
                entry_point: Some("vs_fullscreen"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &module,
                entry_point: Some(entry),
                targets: &[Some(TextureFormat::Rgba8Unorm.into())],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let frame_group = d.create_bind_group(&BindGroupDescriptor {
            label: None,
            layout: &global,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: frame.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: post.as_entire_binding(),
                },
            ],
        });
        let sampler = d.create_sampler(&SamplerDescriptor {
            min_filter: FilterMode::Linear,
            mag_filter: FilterMode::Linear,
            ..Default::default()
        });
        let v = src.create_view(&Default::default());
        let ov = overlay.create_view(&Default::default());
        let image_group = d.create_bind_group(&BindGroupDescriptor {
            label: None,
            layout: &images,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&v),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(&sampler),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::TextureView(&ov),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::TextureView(&ov),
                },
            ],
        });
        Self {
            pipeline,
            frame_group,
            image_group,
        }
    }
    fn encode(
        &self,
        e: &mut CommandEncoder,
        out: &TextureView,
        stamp: Option<RenderPassTimestampWrites<'_>>,
    ) {
        let mut p = e.begin_render_pass(&RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(RenderPassColorAttachment {
                view: out,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::BLACK),
                    store: StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            occlusion_query_set: None,
            timestamp_writes: stamp,
            multiview_mask: None,
        });
        p.set_pipeline(&self.pipeline);
        p.set_bind_group(0, &self.frame_group, &[]);
        p.set_bind_group(1, &self.image_group, &[]);
        p.draw(0..3, 0..1);
    }
}
const OFF: [f32; 4] = [1., 0.5, 1., 2. / 255.];
const SHARP: [f32; 4] = [2., 1., 1., 2. / 255.];
const DEBLUR: [f32; 4] = [3., 1., 1., 2. / 255.];
fn evaluate(
    d: &Device,
    q: &Queue,
    size: (u32, u32),
    raw: &[u8],
    entry: &str,
    params: [f32; 4],
    debug: f32,
    overlay: Option<[u8; 4]>,
) -> Vec<u8> {
    let (w, h) = size;
    let src = texture(d, w, h, TextureFormat::Rgba8Unorm);
    write(q, &src, raw);
    let ov = texture(d, 1, 1, TextureFormat::Rgba8Unorm);
    write(q, &ov, &overlay.unwrap_or([0; 4]));
    let dst = texture(d, w, h, TextureFormat::Rgba8Unorm);
    let view = dst.create_view(&Default::default());
    let pitch = (w * 4).div_ceil(256) * 256;
    let b = d.create_buffer(&BufferDescriptor {
        label: None,
        size: u64::from(pitch * h),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let draw = Draw::new(d, &src, &ov, entry, params, debug, overlay.is_some());
    let mut e = d.create_command_encoder(&Default::default());
    draw.encode(&mut e, &view, None);
    e.copy_texture_to_buffer(
        dst.as_image_copy(),
        TexelCopyBufferInfo {
            buffer: &b,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(pitch),
                rows_per_image: None,
            },
        },
        dst.size(),
    );
    q.submit([e.finish()]);
    read(d, &b)
        .chunks_exact(pitch as usize)
        .flat_map(|row| row[..(w * 4) as usize].iter().copied())
        .collect()
}
fn fixture(w: u32, h: u32) -> Vec<u8> {
    (0..h)
        .flat_map(|y| {
            (0..w).flat_map(move |x| {
                let v = match y % 5 {
                    0 => {
                        if x < w / 2 {
                            32
                        } else {
                            224
                        }
                    } // Hard step: no bright or dark halo.
                    1 => {
                        if x % 2 == 0 {
                            127
                        } else {
                            129
                        }
                    } // Flat grain: do not amplify.
                    2 => 32u8.saturating_add(((x as f32 / w as f32) * 120.) as u8),
                    _ => [
                        48, 48, 55, 80, 113, 143, 170, 184, 184, 170, 143, 113, 80, 55, 48, 48,
                    ][(x % 16) as usize],
                };
                [v, v, v, 255]
            })
        })
        .collect()
}
#[test]
#[ignore = "requires physical Vulkan GPU"]
fn display_restore_native_scaled_and_no_double_sharpen() {
    let (d, q) = device(false);
    let (w, h) = (97u32, 15u32);
    let raw = fixture(w, h);
    let test = |entry: &str, cfg: [f32; 4]| evaluate(&d, &q, (w, h), &raw, entry, cfg, 0., None);
    let off = test("fs_blit", OFF);
    let native = test("fs_blit", DEBLUR);
    assert_eq!(off, raw, "explicit off should preserve display codes");
    assert_ne!(
        native, raw,
        "explicit Deblur changed no pixel in native presentation"
    );
    assert_eq!(
        test("fs_rcas", OFF),
        raw,
        "explicit Off must not silently run legacy RCAS at zero stops"
    );
    assert_eq!(
        test("fs_rcas", DEBLUR),
        native,
        "scaled final resolve uses the same restoration kernel"
    );
    assert_eq!(
        test("fs_cas", DEBLUR),
        raw,
        "must bypass native CAS before display restore"
    );
    let sharp = test("fs_blit", SHARP);
    assert_ne!(native, sharp, "Deblur is not a second label for Sharpen");
    assert_ne!(sharp, raw);
    for mode in [2., 3.] {
        assert_eq!(test("fs_blit", [mode, 0., 1., 0.]), raw);
    }
    for entry in ["fs_blit", "fs_rcas", "fs_cas"] {
        let a = evaluate(&d, &q, (w, h), &raw, entry, [0.; 4], 1., None);
        let b = evaluate(&d, &q, (w, h), &raw, entry, DEBLUR, 1., None);
        assert_eq!(a, b, "diagnostic {entry}");
    }
    for wh in [(1, 1), (3, 1), (1, 7), (99, 31)] {
        let raw: Vec<u8> = (0..wh.0 * wh.1)
            .flat_map(|i| {
                [
                    127 + (i % 2) as u8,
                    129 - (i % 2) as u8,
                    41,
                    20 + (i % 213) as u8,
                ]
            })
            .collect();
        let cas = evaluate(&d, &q, wh, &raw, "fs_cas", DEBLUR, 0., None);
        assert_eq!(cas, raw, "exact RGB + nontrivial alpha before EASU");
        let opaque: Vec<u8> = raw
            .chunks_exact(4)
            .flat_map(|c| [c[0], c[1], c[2], 255])
            .collect();
        assert_eq!(
            evaluate(&d, &q, wh, &raw, "fs_blit", DEBLUR, 0., None),
            opaque
        );
    }
    let overlay = Some([17, 0, 94, 255]);
    assert_eq!(
        evaluate(&d, &q, (w, h), &raw, "fs_blit", OFF, 0., overlay),
        evaluate(&d, &q, (w, h), &raw, "fs_blit", DEBLUR, 0., overlay)
    );
}

#[test]
#[ignore = "requires physical Vulkan GPU"]
fn display_restore_blur_model_edges_and_noise() {
    let (d, q) = device(false);
    let (w, h) = (191u32, 15u32);
    let sharp_edge = |x: i32| if (x / 16) % 2 == 0 { 40. } else { 212. };
    let weights = [1., 4., 6., 4., 1.];
    let row: Vec<u8> = (0..w)
        .map(|x| {
            let y = weights
                .iter()
                .enumerate()
                .map(|(i, a)| a * sharp_edge((x as i32 + i as i32 - 2).clamp(0, w as i32 - 1)))
                .sum::<f64>()
                / 16.;
            y.round() as u8
        })
        .collect();
    let make = |row: &[u8]| {
        (0..h)
            .flat_map(|_| row.iter().flat_map(|&y| [y, y, y, 255]))
            .collect::<Vec<_>>()
    };
    let raw = make(&row);
    let error = |c: &[u8]| -> f32 {
        (4..w - 4)
            .map(|x| (c[(x * 4) as usize] as f64 - sharp_edge(x as i32)).abs())
            .sum::<f64>() as f32
            / (w - 8) as f32
    };
    let before = error(&raw);
    for cfg in [SHARP, DEBLUR] {
        let out = evaluate(&d, &q, (w, h), &raw, "fs_blit", cfg, 0., None);
        let after = error(&out);
        let m = (out[16 * 4] as i16 - out[15 * 4] as i16) as f32
            / (row[16] as i16 - row[15] as i16) as f32;
        println!(
            "restore mode={} blurred_bar_MAE={before:.3}->{after:.3} edge_slope_gain={m:.3}",
            cfg[0]
        );
        assert!(after < before * 0.93 && m > 1.05);
        assert!(out.chunks_exact(4).all(|c| (40..=212).contains(&c[0])));
    }
    for row in [
        (0..w)
            .map(|x| sharp_edge(x as i32) as u8)
            .collect::<Vec<_>>(),
        (0..w).map(|x| 127 + (x % 3) as u8).collect::<Vec<_>>(),
    ] {
        let raw = make(&row);
        for cfg in [SHARP, DEBLUR] {
            assert_eq!(
                evaluate(&d, &q, (w, h), &raw, "fs_blit", cfg, 0., None),
                raw,
                "halo/noise guard"
            );
        }
    }
}

#[test]
#[ignore = "requires physical Vulkan GPU with timestamp queries"]
fn display_restore_gpu_1440p() {
    let (d, q) = device(true);
    let (w, h) = (2560, 1440);
    let src = texture(&d, w, h, TextureFormat::Rgba8Unorm);
    let raw: Vec<u8> = (0..h)
        .flat_map(|y| {
            (0..w).flat_map(move |x| {
                let v = ((x / 8 + y / 12) * 7) % 238;
                [v as u8, (v + 5) as u8, (v + 15) as u8, 255]
            })
        })
        .collect();
    write(&q, &src, &raw);
    let dst = texture(&d, w, h, TextureFormat::Rgba8Unorm);
    let v = dst.create_view(&Default::default());
    let ov = texture(&d, 1, 1, TextureFormat::Rgba8Unorm);
    write(&q, &ov, &[0; 4]);
    const N: u32 = 72;
    let qs = d.create_query_set(&QuerySetDescriptor {
        label: None,
        ty: QueryType::Timestamp,
        count: N * 2,
    });
    let alloc = |usage| {
        d.create_buffer(&BufferDescriptor {
            label: None,
            size: u64::from(N * 16),
            usage,
            mapped_at_creation: false,
        })
    };
    let res = alloc(BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC);
    let rd = alloc(BufferUsages::MAP_READ | BufferUsages::COPY_DST);
    for cfg in [OFF, SHARP, DEBLUR] {
        let draw = Draw::new(&d, &src, &ov, "fs_blit", cfg, 0., false);
        let mut e = d.create_command_encoder(&Default::default());
        for i in 0..N {
            draw.encode(
                &mut e,
                &v,
                Some(RenderPassTimestampWrites {
                    query_set: &qs,
                    beginning_of_pass_write_index: Some(i * 2),
                    end_of_pass_write_index: Some(i * 2 + 1),
                }),
            );
        }
        e.resolve_query_set(&qs, 0..N * 2, &res, 0);
        e.copy_buffer_to_buffer(&res, 0, &rd, 0, u64::from(N * 16));
        q.submit([e.finish()]);
        let data = read(&d, &rd);
        let mut ms: Vec<f64> = data
            .chunks_exact(16)
            .skip(8)
            .map(|z| {
                let a = u64::from_le_bytes(z[..8].try_into().unwrap());
                let b = u64::from_le_bytes(z[8..].try_into().unwrap());
                assert!(b > a);
                (b - a) as f64 * q.get_timestamp_period() as f64 * 1e-6
            })
            .collect();
        ms.sort_by(f64::total_cmp);
        eprintln!("2560x1440 presentation mode={} n=64 p50/p95/p99 {:.5}/{:.5}/{:.5} ms; includes final blit, excludes UI samples",cfg[0],ms[31],ms[60],ms[63]);
    }
}
#[test]
fn sharpen_settings_modes_and_real_shader_contract() {
    use super::{SharpenDeblurMode as Mode, SharpenDeblurSettings as S};
    assert_eq!(S::default().uniform()[0], 0.0);
    for (mode, code) in [
        (Mode::Legacy, 0.0),
        (Mode::Off, 1.0),
        (Mode::Sharpen, 2.0),
        (Mode::Deblur, 3.0),
    ] {
        let p = S {
            mode,
            strength: f32::NAN,
            radius_px: -1.0,
            noise_floor: 0.4,
        }
        .uniform();
        assert_eq!(p, [code, 0.0, 0.5, 0.1]);
    }
    let p = S {
        mode: Mode::Deblur,
        strength: 1.9,
        radius_px: f32::INFINITY,
        noise_floor: -1.0,
    }
    .uniform();
    assert_eq!(p, [3.0, 1.0, 1.0, 0.0]);
    for source in [CAS, BLIT] {
        let wgsl = crate::resources::resolve_imports(source);
        let module = naga::front::wgsl::parse_str(&wgsl).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
        let data = uniform(&module, "PostParams", &[("sharpen_deblur", p)]);
        assert!(
            data.windows(4).any(|w| w == p),
            "actual PostParams must contain the authored settings"
        );
    }
}
