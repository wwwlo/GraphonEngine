//! Actual pass output on an odd grid, including a one-texel minority surface.
use super::*;
use wgpu::util::DeviceExt;

fn frame_uniform(reset: bool, accum: bool) -> Vec<u8> {
    let source = super::super::resolve_imports("#import \"common.wgsl\"");
    let module = naga::front::wgsl::parse_str(&source).unwrap();
    let frame = module
        .types
        .iter()
        .find(|(_, t)| t.name.as_deref() == Some("Frame"))
        .unwrap()
        .1;
    let naga::TypeInner::Struct { members, span } = &frame.inner else {
        unreachable!()
    };
    let mut bytes = vec![0; *span as usize];
    let mut put = |name: &str, values: &[f32]| {
        let start = members
            .iter()
            .find(|m| m.name.as_deref() == Some(name))
            .unwrap()
            .offset as usize;
        for (i, v) in values.iter().enumerate() {
            bytes[start + i * 4..start + i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
    };
    for name in [
        "view",
        "inv_view",
        "view_proj",
        "inv_view_proj",
        "prev_view_proj",
    ] {
        put(name, &glam::Mat4::IDENTITY.to_cols_array());
    }
    put("misc", &[0.1, 100.0]);
    put(
        "gi_accum",
        &[accum as u8 as f32, reset as u8 as f32, 0., 0.],
    );
    put("ssrtgi_quality", &[1., 0., 1., 1.]);
    put("ssrtgi_filter", &[0.1, 2., 3., 0.]);
    bytes
}

#[test]
#[ignore = "requires hardware GPU"]
fn ycocg_hdr_chroma_edges_motion_and_reset_gpu() {
    let instance = Instance::new(InstanceDescriptor {
        backends: Backends::VULKAN,
        ..InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(adapter.get_info().device_type, DeviceType::Cpu);
    eprintln!("hardware_gpu=true {:?}", adapter.get_info());
    let (d, q) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    let (w, h) = (17u32, 9u32);
    let extent = Extent3d {
        width: w,
        height: h,
        depth_or_array_layers: 1,
    };
    let (out, ov) = rt_texture(
        &d,
        "test trace",
        TextureFormat::Rgba16Float,
        (w, h),
        TextureUsages::COPY_SRC | TextureUsages::COPY_DST,
    );
    let (_, dv) = rt_texture(
        &d,
        "test depth",
        TextureFormat::Depth32Float,
        (w, h),
        TextureUsages::empty(),
    );
    let (normal, nv) = rt_texture(
        &d,
        "test N",
        TextureFormat::Rgba8Unorm,
        (w, h),
        TextureUsages::COPY_DST,
    );
    let (mask, mv) = rt_texture(
        &d,
        "test ID",
        TextureFormat::R32Uint,
        (w, h),
        TextureUsages::COPY_DST,
    );
    let (vel, vv) = rt_texture(
        &d,
        "test MV",
        TextureFormat::Rg16Float,
        (w, h),
        TextureUsages::COPY_DST,
    );
    let buf = d.create_buffer_init(&util::BufferInitDescriptor {
        label: None,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        contents: &frame_uniform(true, true),
    });
    let r = YcocgHistory::with_inputs(&d, &buf, (w, h), out.format(), [&ov, &dv, &nv, &mv, &vv]);
    let read = d.create_buffer(&BufferDescriptor {
        label: None,
        size: u64::from(256 * h),
        usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let write = |tex: &Texture, bytes: &[u8], bpp: u32| {
        q.write_texture(
            tex.as_image_copy(),
            bytes,
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * bpp),
                rows_per_image: Some(h),
            },
            extent,
        )
    };
    write(&normal, &[128u8, 128, 0, 255].repeat((w * h) as usize), 4);
    for frame in 0..41 {
        let stochastic = frame >= 7;
        let reset = frame == 0 || frame == 2 || frame == 7;
        let accum = frame != 3;
        let moving = frame == 4;
        let depth = if frame == 6 { 0.99 } else { 0.5 };
        q.write_buffer(&buf, 0, &frame_uniform(reset, accum));
        let base_mask = if frame >= 5 { 537u32 } else { 213u32 };
        let mut identity = Vec::new();
        write(
            &vel,
            &[if moving { 0x4000u16 } else { 0 }, 0]
                .iter()
                .flat_map(|u| u.to_le_bytes())
                .collect::<Vec<_>>()
                .repeat((w * h) as usize),
            4,
        );
        let mut pixels = Vec::new();
        let mut expected = Vec::new();
        for y in 0..h {
            for x in 0..w {
                // Alternating saturated colours at the finest spacing; last row is
                // nearly black, and the final corner deliberately has no receiver.
                let rgb: [u16; 3] = if stochastic {
                    if (x + y + frame as u32) % 2 == 0 {
                        [0x4400, 0, 0]
                    } else {
                        [0, 0, 0x4400]
                    }
                } else if y == h - 1 {
                    [0x1c00, 0x1800, 0x1400]
                } else if (x == 7 || x % 4 == 1) ^ (frame >= 2) {
                    [0, 0x4000, 0]
                } else if x >= 12 {
                    [0, 0, 0x4800]
                } else {
                    [0x4400, 0, 0]
                };
                let material = if stochastic {
                    0
                } else if y == h - 1 {
                    3
                } else if rgb[1] != 0 {
                    2
                } else if rgb[0] != 0 {
                    1
                } else {
                    0
                };
                identity.extend((base_mask + (material << 16)).to_le_bytes());
                let valid = x != w - 1 || y != h - 1;
                expected.push(if !valid {
                    [0; 3]
                } else if stochastic {
                    [0x4000, 0, 0x4000]
                } else {
                    rgb
                });
                for v in [rgb[0], rgb[1], rgb[2], if valid { 0x3c00 } else { 0 }] {
                    pixels.extend(v.to_le_bytes());
                }
            }
        }
        write(&mask, &identity, 4);
        write(&out, &pixels, 8);
        let mut enc = d.create_command_encoder(&Default::default());
        {
            let _clear = enc.begin_render_pass(&RenderPassDescriptor {
                depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                    view: &dv,
                    depth_ops: Some(Operations {
                        load: LoadOp::Clear(depth),
                        store: StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
        }
        r.resolve(&mut enc, &ov, frame % 2, None, None);
        enc.copy_texture_to_buffer(
            out.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &read,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: Some(h),
                },
            },
            extent,
        );
        q.submit([enc.finish()]);
        let slice = read.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(MapMode::Read, move |x| tx.send(x).unwrap());
        d.poll(PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let mapped = slice.get_mapped_range().unwrap();
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) as usize;
                let offset = (y * 256 + x * 8) as usize;
                let rgba: [u16; 4] = std::array::from_fn(|c| {
                    u16::from_le_bytes(
                        mapped[offset + c * 2..offset + c * 2 + 2]
                            .try_into()
                            .unwrap(),
                    )
                });
                for c in 0..3 {
                    // Odd-size final cells legitimately contain fewer stochastic samples.
                    if stochastic && (x >= w - 2 || y >= h - 2) {
                        continue;
                    }
                    // Dark multi-channel edge escapes use five chroma bits.
                    let e = expected[i][c];
                    let tol = if y == h - 1 && e != 0 { 160 } else { 2 };
                    assert!(
                        rgba[c].abs_diff(e) <= tol,
                        "frame={frame} pixel=({x},{y}) got={rgba:?} expected={:?}",
                        expected[i]
                    );
                }
                let mass = if x == w - 1 && y == h - 1 {
                    0
                } else if stochastic {
                    // The single-ray red/blue noise is not a geometry edge. Confidence reaches 32.
                    let mass = ((frame - 6) as u16).min(32);
                    let exponent = 15 - mass.leading_zeros() as u16;
                    ((exponent + 15) << 10) | ((mass - (1 << exponent)) << (10 - exponent))
                } else if frame == 1 {
                    0x4000
                } else {
                    0x3c00
                };
                assert_eq!(
                    rgba[3], mass,
                    "invalid history acceptance frame={frame} pixel=({x},{y})"
                );
            }
        }
        drop(mapped);
        read.unmap();
    }
}
