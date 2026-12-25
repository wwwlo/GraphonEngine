use super::*;

#[test]
fn settings_and_wgsl_contract() {
    let mut s = MotionBlurSettings::default();
    assert!(!s.active());
    s.enabled = true;
    assert!(s.active());
    s.shutter_angle = f32::NAN;
    assert!(!s.active());
    let module = naga::front::wgsl::parse_str(SOURCE).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .expect("motion blur shader");
    assert_eq!(size_of::<MotionParams>(), 112);
}

fn map_bytes(d: &Device, b: &Buffer) -> Vec<u8> {
    let (tx, rx) = std::sync::mpsc::channel();
    b.slice(..)
        .map_async(MapMode::Read, move |r| tx.send(r).unwrap());
    d.poll(PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let v = b.slice(..).get_mapped_range().unwrap().to_vec();
    b.unmap();
    v
}

fn gpu() -> (Device, Queue) {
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
    println!("adapter: {}", adapter.get_info().name);
    pollster::block_on(adapter.request_device(&DeviceDescriptor {
        required_features: adapter.features() & Features::TIMESTAMP_QUERY,
        ..Default::default()
    }))
    .unwrap()
}

fn tex(d: &Device, sz: (u32, u32), fmt: TextureFormat, usage: TextureUsages) -> Texture {
    d.create_texture(&TextureDescriptor {
        label: None,
        size: Extent3d {
            width: sz.0,
            height: sz.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: fmt,
        usage,
        view_formats: &[],
    })
}
fn set(q: &Queue, t: &Texture, data: &[u8], bpp: u32) {
    q.write_texture(
        t.as_image_copy(),
        data,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(t.width() * bpp),
            rows_per_image: None,
        },
        t.size(),
    );
}
fn depth_fill(
    d: &Device,
    q: &Queue,
    view: &TextureView,
    sz: (u32, u32),
    base: f32,
    rect: (u32, u32, f32),
) {
    let wgsl=format!("@vertex fn vs(@builtin(vertex_index)i:u32)->@builtin(position) vec4f {{return vec4f(vec2f(f32((i<<1u)&2u),f32(i&2u))*2.0-1.0,0,1);}} @fragment fn fs()->@builtin(frag_depth) f32 {{return {:.9};}}",rect.2);
    let module = d.create_shader_module(ShaderModuleDescriptor {
        label: None,
        source: ShaderSource::Wgsl(wgsl.into()),
    });
    let pipe = d.create_render_pipeline(&RenderPipelineDescriptor {
        label: None,
        layout: None,
        vertex: VertexState {
            module: &module,
            entry_point: Some("vs"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(FragmentState {
            module: &module,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[],
        }),
        primitive: Default::default(),
        depth_stencil: Some(DepthStencilState {
            format: TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(CompareFunction::Always),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    });
    let mut e = d.create_command_encoder(&Default::default());
    {
        let mut r = e.begin_render_pass(&RenderPassDescriptor {
            label: None,
            color_attachments: &[],
            depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                view,
                depth_ops: Some(Operations {
                    load: LoadOp::Clear(base),
                    store: StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if rect.1 > 0 {
            r.set_scissor_rect(rect.0, 0, rect.1, sz.1);
            r.set_pipeline(&pipe);
            r.draw(0..3, 0..1);
        }
    }
    q.submit([e.finish()]);
}
fn read_rgba(d: &Device, q: &Queue, t: &Texture) -> Vec<u8> {
    assert_eq!(t.width() * 4 % 256, 0);
    let b = d.create_buffer(&BufferDescriptor {
        label: None,
        size: u64::from(t.width() * 4 * t.height()),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut e = d.create_command_encoder(&Default::default());
    e.copy_texture_to_buffer(
        t.as_image_copy(),
        TexelCopyBufferInfo {
            buffer: &b,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(t.width() * 4),
                rows_per_image: None,
            },
        },
        t.size(),
    );
    q.submit([e.finish()]);
    map_bytes(d, &b)
}
// All test values are normal, exactly representable binary16 numbers or zero.
fn half(v: f32) -> u16 {
    if v == 0.0 {
        0
    } else {
        let u = v.to_bits();
        (((u >> 16) & 0x8000) | ((((u >> 23) & 255) - 112) << 10) | ((u >> 13) & 1023)) as u16
    }
}
fn fixture_params() -> MotionParams {
    MotionParams {
        sky_reproject: Mat4::IDENTITY.to_cols_array_2d(),
        jitter: [0.0; 4],
        lens: [1.0, 32.0, 15.0, 0.0],
        depth: [0.1, 10.0, 0.0, 0.0],
    }
}

#[test]
#[ignore = "requires hardware Vulkan adapter"]
fn reconstruct_motion_gpu() {
    let (d, q) = gpu();
    let (w, h) = (64, 17);
    let sampled = TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST;
    let src = tex(&d, (w, h), TextureFormat::Rgba8Unorm, sampled);
    let vel = tex(&d, (w, h), TextureFormat::Rg16Float, sampled);
    let trans = tex(&d, (w, h), TextureFormat::Rgba16Float, sampled);
    let depth = tex(
        &d,
        (w, h),
        TextureFormat::Depth32Float,
        TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
    );
    let merged = tex(&d, (w, h), TextureFormat::Depth32Float, depth.usage());
    let dst = tex(
        &d,
        (w, h),
        TextureFormat::Rgba8Unorm,
        TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
    );
    let v = |t: &Texture| t.create_view(&Default::default());
    let (sv, vv, tv, dv, mv, out) = (v(&src), v(&vel), v(&trans), v(&depth), v(&merged), v(&dst));
    let fx = MotionBlurGpu::from_views(
        &d,
        (w, h),
        TextureFormat::Rgba8Unorm,
        [&sv; 4],
        &vv,
        &dv,
        &tv,
        &mv,
    );
    let rgba = (0..w * h)
        .flat_map(|i| {
            if (28..36).contains(&(i % w)) {
                [240, 30, 20, 123]
            } else {
                [20, 40, 180, 123]
            }
        })
        .collect::<Vec<_>>();
    set(&q, &src, &rgba, 4);
    let run = |p: &MotionParams| {
        q.write_buffer(&fx.params, 0, bytemuck::bytes_of(p));
        let mut e = d.create_command_encoder(&Default::default());
        fx.record(&mut e, 0, &out, None, None);
        q.submit([e.finish()]);
        read_rgba(&d, &q, &dst)
    };
    let mut p = fixture_params();
    depth_fill(&d, &q, &dv, (w, h), 0.7, (28, 8, 0.2));
    depth_fill(&d, &q, &mv, (w, h), 0.7, (28, 8, 0.2));
    let zeros = vec![0u8; (w * h * 8) as usize];
    set(&q, &trans, &zeros, 8);
    let field = |all: bool, x: f32, y: f32| {
        (0..w * h)
            .flat_map(|i| {
                if all || (28..36).contains(&(i % w)) {
                    [half(x), half(y)]
                } else {
                    [0, 0]
                }
            })
            .collect::<Vec<_>>()
    };
    set(&q, &vel, bytemuck::cast_slice(&field(true, 0.0, 0.0)), 4);
    assert_eq!(run(&p), rgba, "stationary must be identity on odd tile");
    set(
        &q,
        &vel,
        bytemuck::cast_slice(&field(true, 1.0 / 64.0, -1.0 / 64.0)),
        4,
    );
    p.jitter = [0.0, 0.0, 1.0 / 64.0, -1.0 / 64.0];
    assert_eq!(run(&p), rgba, "remove actual TAA raster jitter");
    p.jitter = [0.0; 4];
    set(&q, &vel, bytemuck::cast_slice(&field(false, 0.5, 0.0)), 4);
    let blur = run(&p);
    let r = |bits: &[u8], x: u32| bits[((8 * w + x) * 4) as usize];
    assert!(
        r(&blur, 24) > 20 && r(&blur, 39) > 20,
        "moving closer silhouette must cover background on both sides"
    );
    let original_energy: i32 = (0..w).map(|x| i32::from(r(&rgba, x)) - 20).sum();
    let blurred_energy: i32 = (0..w).map(|x| i32::from(r(&blur, x)) - 20).sum();
    assert!(
        (original_energy - blurred_energy).abs() <= 8,
        "preserve energy of translating silhouette: {original_energy} vs {blurred_energy}"
    );
    assert_eq!(r(&blur, 14), 20);
    assert_eq!(r(&blur, 51), 20);
    assert!(blur.chunks_exact(4).all(|c| c[3] == 123), "preserve alpha");
    let touched = blur
        .chunks_exact(4)
        .zip(rgba.chunks_exact(4))
        .filter(|(a, b)| a != b)
        .count();
    println!(
        "opaque moving strip: {} changed/{} pixels, center/exterior x24,28,35,39 = {:?}",
        touched,
        w * h,
        [24, 28, 35, 39].map(|x| r(&blur, x))
    );
    p.lens[0] = 0.0;
    assert_eq!(run(&p), rgba, "camera cut, first frame or invalid history");
    p.lens[0] = 1.0;
    // Far-moving screen content cannot blur through a static, nearer occluder.
    let bg = (0..w * h)
        .flat_map(|i| {
            if !(28..36).contains(&(i % w)) {
                [half(0.5), 0]
            } else {
                [0, 0]
            }
        })
        .collect::<Vec<_>>();
    set(&q, &vel, bytemuck::cast_slice(&bg), 4);
    let blocked = run(&p);
    for x in 28..36 {
        assert_eq!(r(&blocked, x), 240);
    }
    // Over sky, RG16F is not valid for the uncovered background: use existing
    // premultiplied transparent motion. Zero coverage is the negative control.
    depth_fill(&d, &q, &dv, (w, h), 1.0, (0, 0, 1.0));
    depth_fill(&d, &q, &mv, (w, h), 1.0, (28, 8, 0.2));
    set(&q, &vel, bytemuck::cast_slice(&field(true, 0.5, 0.0)), 4);
    assert_eq!(run(&p), rgba, "don't reuse covered RG16F motion over sky");
    let tm = (0..w * h)
        .flat_map(|i| {
            if (28..36).contains(&(i % w)) {
                [half(0.25), 0, 0, half(0.5)]
            } else {
                [0; 4]
            }
        })
        .collect::<Vec<_>>();
    set(&q, &trans, bytemuck::cast_slice(&tm), 8);
    let glass = run(&p);
    assert!(r(&glass, 26) > 20 && r(&glass, 37) > 20);
    assert_eq!(r(&glass, 21), 20);
    println!(
        "glass/sky 50% coverage exterior x21,26,37 = {:?}",
        [21, 26, 37].map(|x| r(&glass, x))
    );
    // Pure perspective camera rotation blurs the sky; pure translation, even
    // far from the origin, leaves its image unchanged.
    let proj = glam::camera::rh::proj::directx::perspective(1.0, 1.0, 0.1, 1000.0);
    let far = Mat4::from_translation(glam::vec3(240000., 150000., -300000.));
    p.lens[3] = 1.0;
    set(&q, &trans, &zeros, 8);
    depth_fill(&d, &q, &mv, (w, h), 1.0, (0, 0, 1.0));
    p.sky_reproject = MotionParams::sky_transform(proj * far, far, proj).to_cols_array_2d();
    assert_eq!(run(&p), rgba, "translation cannot produce sky parallax");
    p.sky_reproject =
        MotionParams::sky_transform(proj * Mat4::from_rotation_y(0.20) * far, far, proj)
            .to_cols_array_2d();
    let rotated = run(&p);
    assert_ne!(rotated, rgba, "camera-only sky rotation should blur");
    let changed = rotated
        .chunks_exact(4)
        .zip(rgba.chunks_exact(4))
        .filter(|(a, b)| a != b)
        .count();
    println!(
        "sky rotation changed {changed}/{}; pure translation exact",
        w * h
    );
    // NDC +Y is screen -Y: impulse trail must land on the / diagonal.
    p = fixture_params();
    depth_fill(&d, &q, &dv, (w, h), 0.4, (0, 0, 0.4));
    depth_fill(&d, &q, &mv, (w, h), 0.4, (0, 0, 0.4));
    let mut impulse = [0, 0, 0, 255].repeat((w * h) as usize);
    impulse[((8 * w + 32) * 4) as usize] = 240;
    set(&q, &src, &impulse, 4);
    set(&q, &vel, bytemuck::cast_slice(&field(true, 0.25, 0.25)), 4);
    let diag = run(&p);
    let get = |x: u32, y: u32| diag[((y * w + x) * 4) as usize];
    assert!(get(29, 9) > 0 && get(35, 7) > 0);
    assert_eq!((get(29, 7), get(35, 9)), (0, 0));
    // No energy or alpha drift in a uniformly lit HDR layer with nonzero motion.
    let flat = [130, 191, 255, 86].repeat((w * h) as usize);
    set(&q, &src, &flat, 4);
    assert_eq!(run(&p), flat);
}

#[test]
#[ignore = "hardware timestamp microbenchmark; no Present or scene FPS"]
fn qhd1440_gpu_budget() {
    let (d, q) = gpu();
    assert!(d.features().contains(Features::TIMESTAMP_QUERY));
    let sz = (2560, 1440);
    let n = (sz.0 * sz.1) as usize;
    let sampled = TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST;
    let src = tex(&d, sz, TextureFormat::Rgba16Float, sampled);
    let dst = tex(
        &d,
        sz,
        TextureFormat::Rgba16Float,
        TextureUsages::RENDER_ATTACHMENT,
    );
    let vel = tex(&d, sz, TextureFormat::Rg16Float, sampled);
    let trans = tex(&d, sz, TextureFormat::Rgba16Float, sampled);
    let depth = tex(
        &d,
        sz,
        TextureFormat::Depth32Float,
        TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
    );
    let v = |t: &Texture| t.create_view(&Default::default());
    let (sv, vv, tv, dv, out) = (v(&src), v(&vel), v(&trans), v(&depth), v(&dst));
    depth_fill(&d, &q, &dv, sz, 0.5, (0, 0, 1.0));
    let mut random = 0xf53f_c221u32;
    let pixels = (0..n)
        .flat_map(|_| {
            random = random.wrapping_mul(1664525).wrapping_add(1013904223);
            [
                0x3800 | ((random >> 7) & 1023) as u16,
                0x3900 | ((random >> 17) & 1023) as u16,
                0x3c00,
                0x3c00,
            ]
        })
        .collect::<Vec<_>>();
    set(&q, &src, bytemuck::cast_slice(&pixels), 8);
    drop(pixels);
    let fx = MotionBlurGpu::from_views(
        &d,
        sz,
        TextureFormat::Rgba16Float,
        [&sv; 4],
        &vv,
        &dv,
        &tv,
        &dv,
    );
    q.write_buffer(&fx.params, 0, bytemuck::bytes_of(&fixture_params()));
    let frames = 40u32;
    let warm = 8;
    let queries = d.create_query_set(&QuerySetDescriptor {
        label: None,
        count: 4 * frames,
        ty: QueryType::Timestamp,
    });
    let size = u64::from(frames) * 32;
    let buffer = |usage| {
        d.create_buffer(&BufferDescriptor {
            label: None,
            size,
            usage,
            mapped_at_creation: false,
        })
    };
    let resolve = buffer(BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC);
    let read = buffer(BufferUsages::COPY_DST | BufferUsages::MAP_READ);
    for mode in ["stationary", "quarter_moving", "all_moving"] {
        // Full shutter trail 16px at 1440p (15 taps). Realistic immutable
        // velocity precision; mixed case uses 128px wide moving stripes.
        let field = (0..n)
            .flat_map(|i| {
                if mode == "all_moving"
                    || (mode == "quarter_moving" && (i % sz.0 as usize) / 128 % 4 == 0)
                {
                    [half(16.0 * 2.0 / sz.0 as f32), 0]
                } else {
                    [0, 0]
                }
            })
            .collect::<Vec<_>>();
        set(&q, &vel, bytemuck::cast_slice(&field), 4);
        drop(field);
        let mut e = d.create_command_encoder(&Default::default());
        for i in 0..frames {
            fx.record(
                &mut e,
                0,
                &out,
                Some(ComputePassTimestampWrites {
                    query_set: &queries,
                    beginning_of_pass_write_index: Some(i * 4),
                    end_of_pass_write_index: Some(i * 4 + 1),
                }),
                Some(RenderPassTimestampWrites {
                    query_set: &queries,
                    beginning_of_pass_write_index: Some(i * 4 + 2),
                    end_of_pass_write_index: Some(i * 4 + 3),
                }),
            );
        }
        e.resolve_query_set(&queries, 0..4 * frames, &resolve, 0);
        e.copy_buffer_to_buffer(&resolve, 0, &read, 0, size);
        q.submit([e.finish()]);
        let bytes = map_bytes(&d, &read);
        let vals = bytes
            .chunks_exact(8)
            .map(|p| u64::from_le_bytes(p.try_into().unwrap()))
            .collect::<Vec<_>>();
        let mut tile = Vec::new();
        let mut gather = Vec::new();
        let mut combined = Vec::new();
        for row in vals.chunks_exact(4).skip(warm) {
            let to_ms = |a, b| ((b - a) as f64) * f64::from(q.get_timestamp_period()) / 1e6;
            tile.push(to_ms(row[0], row[1]));
            gather.push(to_ms(row[2], row[3]));
            combined.push(to_ms(row[0], row[3]));
        }
        let quantiles = |v: &mut [f64]| {
            v.sort_by(f64::total_cmp);
            [v[v.len() / 2], v[(v.len() * 95).div_ceil(100) - 1]]
        };
        println!("2560x1440 {mode} N={} gpu_ms p50/p95 tile={:.4?} gather={:.4?} combined={:.4?} incremental_bytes={}",
            combined.len(),quantiles(&mut tile),quantiles(&mut gather),quantiles(&mut combined),
            u64::from(fx.tiles.0*fx.tiles.1)*8+size_of::<MotionParams>() as u64);
    }
}
