use super::*;

fn key() -> LensKey {
    LensKey {
        settings: BokehDofSettings {
            enabled: true,
            focus_distance_m: 2.,
            focal_length_mm: 200.,
            f_number: 1.,
            max_radius_px: 24.,
            samples: 64,
            blade_count: 3,
            blade_curvature: 0.,
            ..Default::default()
        },
        near: 1.,
        far: 21.,
        ortho: true,
    }
}
#[test]
fn thin_lens_units_focus_and_aperture() {
    // At 1920 px, 50mm f/2 on 36mm sensor focused to 2m. Radius at 1m/4m, same optics.
    let mut k = key();
    k.settings.focal_length_mm = 50.;
    k.settings.f_number = 2.;
    let u = LensUniform::new(k, 1920, 3);
    let at = |z: f32| u.optics[0] * (1. - u.optics[1] / z);
    assert!((at(1.) + 17.094017).abs() < 2e-5);
    assert_eq!(at(2.), 0.);
    assert!((at(4.) - 8.547009).abs() < 2e-5);
    k.settings.f_number = 4.;
    assert!((2. * LensUniform::new(k, 1920, 3).optics[0] - u.optics[0]).abs() < 1e-5);
    k.settings.blade_curvature = 1.;
    let taps = LensUniform::new(k, 1920, 3).taps;
    for t in taps {
        assert!((t[0].hypot(t[1]) - t[2]).abs() < 1e-5);
    }
    assert!(!BokehDofSettings::default().active());
    for r in [0., -1., f32::NAN, f32::INFINITY] {
        k.settings.max_radius_px = r;
        assert!(!k.settings.active());
    }
}
#[test]
fn bokeh_shader_validates() {
    let m =
        naga::front::wgsl::parse_str(WGSL).unwrap_or_else(|e| panic!("{}", e.emit_to_string(WGSL)));
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&m)
    .unwrap();
}

struct Gpu {
    d: Device,
    q: Queue,
}
impl Gpu {
    fn new(timestamps: bool) -> Self {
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
        println!(
            "bokeh adapter={} ({}) {:?}",
            info.name, info.driver_info, info.backend
        );
        let features = if timestamps {
            Features::TIMESTAMP_QUERY
        } else {
            Features::empty()
        };
        let (d, q) = pollster::block_on(a.request_device(&DeviceDescriptor {
            required_features: features,
            ..Default::default()
        }))
        .unwrap();
        Self { d, q }
    }
    fn buffer(&self, size: u64, usage: BufferUsages) -> Buffer {
        self.d.create_buffer(&BufferDescriptor {
            label: None,
            size,
            usage,
            mapped_at_creation: false,
        })
    }
    fn read(&self, b: &Buffer) -> Vec<u8> {
        let (send, recv) = std::sync::mpsc::channel();
        b.slice(..)
            .map_async(MapMode::Read, move |r| send.send(r).unwrap());
        self.d.poll(PollType::wait_indefinitely()).unwrap();
        recv.recv().unwrap().unwrap();
        b.slice(..).get_mapped_range().unwrap().to_vec()
    }
    fn pixels(&self, t: &Texture) -> Vec<[f32; 4]> {
        let row = (t.width() * 8).div_ceil(256) * 256;
        let buf = self.buffer(
            u64::from(row) * u64::from(t.height()),
            BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        );
        let mut e = self.d.create_command_encoder(&Default::default());
        e.copy_texture_to_buffer(
            t.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &buf,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            t.size(),
        );
        self.q.submit([e.finish()]);
        self.read(&buf)
            .chunks_exact(row as usize)
            .flat_map(|r| {
                r[..t.width() as usize * 8].chunks_exact(8).map(|p| {
                    std::array::from_fn(|i| {
                        let h = u16::from_le_bytes([p[2 * i], p[2 * i + 1]]);
                        assert!(
                            h >> 15 == 0 && ((h >> 10) & 31) < 31,
                            "unexpected nonfinite/negative HDR {h:x}"
                        );
                        let exp = (h >> 10) & 31;
                        let mant = f32::from(h & 1023);
                        if exp == 0 {
                            mant * 2f32.powi(-24)
                        } else {
                            (1. + mant / 1024.) * 2f32.powi(i32::from(exp) - 15)
                        }
                    })
                })
            })
            .collect()
    }
}

struct Fixture {
    fx: BokehDofGpu,
    dst: Texture,
    output: TextureView,
}
impl Fixture {
    fn new(g: &Gpu, size: (u32, u32), mode: u32) -> Self {
        let (w, h) = size;
        let make = |format, usage| {
            g.d.create_texture(&TextureDescriptor {
                label: None,
                size: Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let color = make(
            HDR,
            TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
        );
        let depth = make(
            TextureFormat::Depth32Float,
            TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
        );
        let cv = color.create_view(&Default::default());
        let dv = depth.create_view(&Default::default());
        let code = format!(
            r#"
            @vertex fn vs_main(@builtin(vertex_index) n:u32)->@builtin(position) vec4f {{
                return vec4f(vec2f(f32((n<<1u)&2u),f32(n&2u))*2.-1.,0.,1.); }}
            struct Output {{ @location(0) color:vec4f, @builtin(frag_depth) depth:f32 }}
            @fragment fn fs(@builtin(position) p:vec4f)->Output {{
                let x=u32(p.x); let y=u32(p.y);
                let stripe=select(0.25,4.,((x+y)&1u)==0u);
                var rgb=vec3f(0);var z=2.;
                if {mode}u==0u {{
                    if x<{w}u/3u {{rgb.r=stripe;z=1.;}}
                    else if x<{w}u*2u/3u {{rgb.g=stripe;}}
                    else {{rgb.b=stripe;z=21.;}}
                }} else if {mode}u==1u {{
                    z=21.; if all(abs(vec2i(vec2u(x,y))-vec2i({w}/2,{h}/2))<=vec2i(1)) {{rgb=vec3f(256.,64.,4.);}}
                }} else if {mode}u==3u {{ if all(abs(vec2i(vec2u(x,y))-vec2i({w}/2,{h}/2))<=vec2i(1)) {{ z=1.;rgb=vec3f(256.,64.,4.); }} }} else {{ rgb=vec3f(stripe,2.,4.); }}
                return Output(vec4f(rgb,1.),(z-1.)/20.); }}"#
        );
        let m = g.d.create_shader_module(ShaderModuleDescriptor {
            label: Some("bokeh oracle"),
            source: ShaderSource::Wgsl(code.into()),
        });
        let p = g.d.create_render_pipeline(&RenderPipelineDescriptor {
            label: None,
            layout: None,
            vertex: VertexState {
                module: &m,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &m,
                entry_point: Some("fs"),
                targets: &[Some(HDR.into())],
                compilation_options: Default::default(),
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
        let mut e = g.d.create_command_encoder(&Default::default());
        {
            let mut r = e.begin_render_pass(&RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &cv,
                    resolve_target: None,
                    depth_slice: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::BLACK),
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                    view: &dv,
                    depth_ops: Some(Operations {
                        load: LoadOp::Clear(1.),
                        store: StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            r.set_pipeline(&p);
            r.draw(0..3, 0..1);
        }
        g.q.submit([e.finish()]);
        let fx = BokehDofGpu::from_views(&g.d, size, HDR, [&cv; 4], &dv);
        let dst = make(
            HDR,
            TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        );
        let output = dst.create_view(&Default::default());
        Self { fx, dst, output }
    }
    fn run(&self, g: &Gpu, k: LensKey) -> Vec<[f32; 4]> {
        self.fx.upload(&g.q, k);
        let mut e = g.d.create_command_encoder(&Default::default());
        self.fx
            .encode_raw(&mut e, 0, &self.output, &mut Default::default());
        g.q.submit([e.finish()]);
        g.pixels(&self.dst)
    }
}
fn save_pfm(name: &str, size: (u32, u32), img: &[[f32; 4]]) {
    let Some(dir) = std::env::var_os("GRAPHON_BOKEH_QA_DIR") else {
        return;
    };
    let dir = std::path::Path::new(&dir);
    std::fs::create_dir_all(dir).unwrap();
    let mut bytes = format!("PF\n{} {}\n-1.0\n", size.0, size.1).into_bytes();
    for row in img.chunks_exact(size.0 as usize).rev() {
        for p in row {
            bytes.extend_from_slice(bytemuck::cast_slice(&p[..3]));
        }
    }
    std::fs::write(dir.join(name), bytes).unwrap();
}

#[test]
#[ignore = "requires hardware Vulkan adapter"]
fn bokeh_gpu_focus_occlusion_hdr_shape_resize() {
    let g = Gpu::new(false);
    let guard = g.d.push_error_scope(ErrorFilter::Validation);
    let (w, h) = (193, 129);
    let f = Fixture::new(&g, (w, h), 0);
    let k = key();
    let img = f.run(&g, k);
    assert_eq!(img, f.run(&g, k), "static output depends on frame history");
    save_pfm("plates.pfm", (w, h), &img);
    let at = |x: usize, y: usize| img[y * w as usize + x];
    for y in 5..120 {
        for x in 20..40 {
            let p = at(x, y);
            assert!(p[0] > 1.8 && p[0] < 2.5, "near blur {p:?}");
            assert_eq!((p[1], p[2]), (0., 0.));
            let p = at(x + 140, y);
            assert!(p[2] > 1.8 && p[2] < 2.5, "far blur {p:?}");
            assert_eq!((p[0], p[1]), (0., 0.));
        }
    }
    let mut focal_count = 0;
    for y in 0..h as usize {
        for x in 96..128 {
            let p = at(x, y);
            assert_eq!(
                p,
                [0., if (x + y) % 2 == 0 { 4. } else { 0.25 }, 0., 1.],
                "focus pixel {x},{y}"
            );
            focal_count += 1;
        }
    }
    assert!(
        at(66, 64)[0] > 0.05,
        "near layer failed to spill across silhouette"
    );
    println!(
        "bokeh exact focal pixels={focal_count}; foreground at x66={:?}, focus/far boundary={:?}",
        at(66, 64),
        at(127, 64)
    );
    let f = Fixture::new(&g, (w, h), 1);
    let stats = |img: &[[f32; 4]]| {
        let mut sum = 0.;
        let mut m = [0.; 2];
        let mut peak = 0f32;
        let mut outside = 0.;
        for (i, p) in img.iter().enumerate() {
            let v = p[0] as f64;
            let x = (i % (w as usize)) as f64 - (w / 2) as f64;
            let y = (i / (w as usize)) as f64 - (h / 2) as f64;
            let a = 3. * y.atan2(x);
            let r = x.hypot(y) / 24.;
            sum += v;
            m[0] += v * r.powi(3) * a.cos();
            m[1] += v * r.powi(3) * a.sin();
            peak = peak.max(p[0]);
            if r > 1.3 {
                outside += v;
            }
        }
        (sum, [m[0] / sum, m[1] / sum], peak, outside / sum)
    };
    let mut moments = vec![];
    for (name, angle, curve) in [
        ("triangle", 0., 0.),
        ("rotated", 60., 0.),
        ("round", 0., 1.),
    ] {
        let mut k = k;
        k.settings.blade_rotation_deg = angle;
        k.settings.blade_curvature = curve;
        let img = f.run(&g, k);
        save_pfm(&format!("{name}.pfm"), (w, h), &img);
        let (sum, m, peak, outside) = stats(&img);
        println!(
            "bokeh {name} energy={sum:.2}/2304, M3={m:?}, peak={peak:.3}, outside={outside:.5}"
        );
        assert!((sum / 2304. - 1.).abs() < 0.18 && peak > 1. && peak < 60. && outside < 0.015);
        moments.push(m);
    }
    // A small foreground emitter must not leave the original sharp 256x core.
    let near_highlight = Fixture::new(&g, (w, h), 3).run(&g, k);
    let (near_energy, _, near_peak, _) = stats(&near_highlight);
    save_pfm("near-highlight.pfm", (w, h), &near_highlight);
    println!("bokeh foreground highlight energy={near_energy:.2}/2304, peak={near_peak:.3}");
    assert!(
        near_peak < 30. && near_peak > 1.,
        "foreground retained its sharp emitter"
    );
    assert!(
        (near_energy / 2304. - 1.).abs() < 0.20,
        "foreground emission energy"
    );
    let a = moments[0];
    let b = moments[1];
    let c = moments[2];
    assert!(
        a[0] * b[0] + a[1] * b[1] < -0.002,
        "60 degrees must invert third aperture moment"
    );
    assert!(
        c[0].hypot(c[1]) < a[0].hypot(a[1]) * 0.6,
        "circular aperture retained triangle"
    );
    for (w, h) in [(1, 1), (1, 9), (11, 1), (17, 11)] {
        let f = Fixture::new(&g, (w, h), 2);
        let img = f.run(&g, k);
        for (i, p) in img.iter().enumerate() {
            let x = i % w as usize;
            let y = i / w as usize;
            assert_eq!(*p, [if (x + y) % 2 == 0 { 4. } else { 0.25 }, 2., 4., 1.]);
        }
    }
    assert!(pollster::block_on(guard.pop()).is_none());
}

#[test]
#[ignore = "requires hardware Vulkan timestamps; standalone effect, not frame FPS"]
fn bokeh_gpu_timestamp_1440p() {
    let g = Gpu::new(true);
    let f = Fixture::new(&g, (2560, 1440), 0);
    const FRAMES: u32 = 32;
    const SLOTS: u32 = 12;
    let set = g.d.create_query_set(&QuerySetDescriptor {
        label: Some("bokeh timings"),
        ty: QueryType::Timestamp,
        count: FRAMES * SLOTS,
    });
    let bytes = u64::from(FRAMES * SLOTS) * 8;
    let resolve = g.buffer(bytes, BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC);
    for samples in [16, 32, 64] {
        let mut k = key();
        k.settings.samples = samples;
        f.fx.upload(&g.q, k);
        let mut e = g.d.create_command_encoder(&Default::default());
        for _ in 0..4 {
            f.fx.encode_raw(&mut e, 0, &f.output, &mut Default::default());
        }
        g.q.submit([e.finish()]);
        g.d.poll(PollType::wait_indefinitely()).unwrap();
        let staging = g.buffer(bytes, BufferUsages::COPY_DST | BufferUsages::MAP_READ);
        let mut e = g.d.create_command_encoder(&Default::default());
        for frame in 0..FRAMES {
            let mut stamps = std::array::from_fn(|i| {
                let x = frame * SLOTS + 2 * i as u32;
                Some(RenderPassTimestampWrites {
                    query_set: &set,
                    beginning_of_pass_write_index: Some(x),
                    end_of_pass_write_index: Some(x + 1),
                })
            });
            f.fx.encode_raw(&mut e, 0, &f.output, &mut stamps);
        }
        e.resolve_query_set(&set, 0..FRAMES * SLOTS, &resolve, 0);
        e.copy_buffer_to_buffer(&resolve, 0, &staging, 0, Some(bytes));
        g.q.submit([e.finish()]);
        let data = g.read(&staging);
        let times: Vec<u64> = data
            .chunks_exact(8)
            .map(|s| u64::from_le_bytes(s.try_into().unwrap()))
            .collect();
        let us = f64::from(g.q.get_timestamp_period()) / 1e6;
        let mut ms: Vec<f64> = times
            .chunks_exact(12)
            .map(|t| (t[11] - t[0]) as f64 * us)
            .collect();
        let mut gather: Vec<f64> = times
            .chunks_exact(12)
            .map(|t| (t[9] - t[8]) as f64 * us)
            .collect();
        ms.sort_by(f64::total_cmp);
        gather.sort_by(f64::total_cmp);
        println!("bokeh isolated 2560x1440 {samples} taps/layer 32 frames total p50={:.4} p95={:.4} ms, aperture p50={:.4} ms",ms[15],ms[30],gather[15]);
        assert!(ms[0] > 0.);
    }
}
