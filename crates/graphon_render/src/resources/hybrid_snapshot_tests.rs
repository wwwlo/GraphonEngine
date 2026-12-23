use ::naga::{self, AddressSpace, Binding, BuiltIn};

#[test]
fn gate_abi_selects_the_gpu_written_bank_by_direct_draw_instance() {
    let source = include_str!("../../../../shaders/hybrid_snapshot.wgsl");
    let module = naga::front::wgsl::parse_str(source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap();
    let vs = module
        .entry_points
        .iter()
        .find(|e| e.stage == naga::ShaderStage::Vertex)
        .unwrap();
    assert!(
        vs.function
            .arguments
            .iter()
            .any(|a| a.binding == Some(Binding::BuiltIn(BuiltIn::InstanceIndex))),
        "the GPU command bank must select active/inactive full-screen triangles"
    );
    assert!(module.global_variables.iter().any(|(_, v)| {
        v.space == AddressSpace::Uniform
            && v.binding
                .as_ref()
                .is_some_and(|b| b.group == 0 && b.binding == 2)
    }));
    assert!(module.entry_points.iter().any(|e| e.name == "fs_copy"));
    assert!(module.entry_points.iter().any(|e| e.name == "fs_mip"));
}

use super::SnapshotCopy;
use wgpu::*;

fn mapped(d: &Device, buffer: &Buffer) -> Vec<u8> {
    let (tx, rx) = std::sync::mpsc::channel();
    buffer
        .slice(..)
        .map_async(MapMode::Read, move |r| tx.send(r).unwrap());
    d.poll(PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let data = buffer.slice(..).get_mapped_range().unwrap().to_vec();
    buffer.unmap();
    data
}

fn read_mips(d: &Device, q: &Queue, t: &Texture) -> Vec<Vec<u8>> {
    let bytes = t.format().block_copy_size(None).unwrap();
    let mut total = 0u64;
    let levels: Vec<_> = (0..t.mip_level_count())
        .map(|l| {
            let w = (t.width() >> l).max(1);
            let h = (t.height() >> l).max(1);
            let stride =
                (w * bytes).div_ceil(COPY_BYTES_PER_ROW_ALIGNMENT) * COPY_BYTES_PER_ROW_ALIGNMENT;
            let at = total;
            total += u64::from(stride) * u64::from(h);
            (w, h, stride, at)
        })
        .collect();
    let read = d.create_buffer(&BufferDescriptor {
        label: None,
        size: total,
        usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut enc = d.create_command_encoder(&Default::default());
    for (mip, &(w, h, pitch, offset)) in levels.iter().enumerate() {
        let mut src = t.as_image_copy();
        src.mip_level = mip as u32;
        enc.copy_texture_to_buffer(
            src,
            TexelCopyBufferInfo {
                buffer: &read,
                layout: TexelCopyBufferLayout {
                    offset,
                    bytes_per_row: Some(pitch),
                    rows_per_image: None,
                },
            },
            Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
    }
    q.submit([enc.finish()]);
    let rows = mapped(d, &read);
    levels
        .into_iter()
        .map(|(w, h, stride, at)| {
            (0..h)
                .flat_map(|y| {
                    let at = at as usize + (y * stride) as usize;
                    rows[at..at + (w * bytes) as usize].iter().copied()
                })
                .collect()
        })
        .collect()
}

fn pattern(q: &Queue, t: &Texture, flat: bool) {
    let mut data = Vec::new();
    for y in 0..t.height() {
        for x in 0..t.width() {
            let v = if flat {
                10
            } else {
                (x * 19 + y * 67 + x * y * 7) % 512
            };
            match t.format() {
                TextureFormat::Rgba16Float => {
                    for c in [0x3c00 + v, 0x3800 + v * 2, 0x3400 + (511 - v), 0x3c00] {
                        data.extend_from_slice(&(c as u16).to_le_bytes());
                    }
                }
                TextureFormat::Rg11b10Ufloat => {
                    let r = (15 << 6) | (v & 63);
                    let g = (13 << 6) | ((v >> 2) & 63);
                    let b = (12 << 5) | ((511 - v) & 31);
                    data.extend_from_slice(&(r | (g << 11) | (b << 22)).to_le_bytes());
                }
                f => panic!("unrecognized scene HDR format: {f:?}"),
            }
        }
    }
    let bytes = t.width() * t.format().block_copy_size(None).unwrap();
    q.write_texture(
        t.as_image_copy(),
        &data,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(bytes),
            rows_per_image: None,
        },
        t.size(),
    );
}

#[test]
#[ignore = "physical Vulkan adapter; no software fallback"]
fn active_copy_and_odd_mips_match_sorted_and_inactive_gates_cover_no_samples() {
    let i = Instance::new(InstanceDescriptor {
        backends: Backends::VULKAN,
        ..InstanceDescriptor::new_without_display_handle()
    });
    let a = pollster::block_on(i.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(a.get_info().device_type, DeviceType::Cpu);
    let (d, q) = pollster::block_on(a.request_device(&DeviceDescriptor {
        required_features: a.features() & Features::RG11B10UFLOAT_RENDERABLE,
        ..Default::default()
    }))
    .unwrap();
    let format = crate::passes::gbuffer::light_buffer_format();
    let size = (37, 23);
    let img = |name| {
        crate::resources::render_targets::rt_texture_mips(
            &d,
            name,
            format,
            size,
            TextureUsages::COPY_SRC | TextureUsages::COPY_DST,
        )
    };
    let (source, _, sv) = img("gate fixture source");
    let (reference, _, rv) = img("legacy odd mips");
    let (output, _, ov) = img("direct gate odd mips");
    let n = rv.len() as u32;
    let sampler = d.create_sampler(&SamplerDescriptor {
        min_filter: FilterMode::Linear,
        mag_filter: FilterMode::Linear,
        mipmap_filter: MipmapFilterMode::Linear,
        ..Default::default()
    });
    let flags = d.create_buffer(&BufferDescriptor {
        label: None,
        size: super::super::hybrid_kbuffer::GATE_BYTES,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    // Cover both fallback (bank 0) and the far end of K8 (bank 8), with inactive bank 1 between them.
    let mut words = [0u32; 36];
    words[1] = 1;
    words[8 * 4 + 1] = 1;
    let flag_bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
    q.write_buffer(&flags, 0, &flag_bytes);
    let gated = SnapshotCopy::new(&d, &sv[0], &ov, &sampler, &flags);
    let sm = d.create_shader_module(ShaderModuleDescriptor {
        label: Some("original mip_blit"),
        source: ShaderSource::Wgsl(
            crate::resources::resolve_imports(include_str!("../../../../shaders/blit.wgsl")).into(),
        ),
    });
    let original = d.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("legacy fullscreen mip reference"),
        layout: None,
        vertex: VertexState {
            module: &sm,
            entry_point: Some("vs_fullscreen"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        fragment: Some(FragmentState {
            module: &sm,
            entry_point: Some("fs_blit_linear"),
            targets: &[Some(ColorTargetState {
                format,
                blend: None,
                write_mask: ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    });
    let empty = d.create_bind_group(&BindGroupDescriptor {
        label: None,
        layout: &original.get_bind_group_layout(0),
        entries: &[],
    });
    let legacy_groups: Vec<_> = rv
        .iter()
        .take(rv.len() - 1)
        .map(|view| {
            d.create_bind_group(&BindGroupDescriptor {
                label: None,
                layout: &original.get_bind_group_layout(1),
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::TextureView(view),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::Sampler(&sampler),
                    },
                ],
            })
        })
        .collect();
    let qs = d.create_query_set(&QuerySetDescriptor {
        label: None,
        ty: QueryType::Occlusion,
        count: 3 * n,
    });
    let mut previous = None;
    for (iteration, (bank, flat, active)) in
        [(8u32, false, true), (1, true, false), (0, true, true)]
            .into_iter()
            .enumerate()
    {
        pattern(&q, &source, flat);
        let mut e = d.create_command_encoder(&Default::default());
        if active {
            e.copy_texture_to_texture(
                source.as_image_copy(),
                reference.as_image_copy(),
                source.size(),
            );
            for l in 1..n as usize {
                let mut p = e.begin_render_pass(&RenderPassDescriptor {
                    label: None,
                    color_attachments: &[Some(RenderPassColorAttachment {
                        view: &rv[l],
                        resolve_target: None,
                        depth_slice: None,
                        ops: Operations {
                            load: LoadOp::Clear(Color::BLACK),
                            store: StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                p.set_pipeline(&original);
                p.set_bind_group(0, &empty, &[]);
                p.set_bind_group(1, &legacy_groups[l - 1], &[]);
                p.draw(0..3, 0..1);
            }
        }
        for l in 0..n as usize {
            let mut p = e.begin_render_pass(&RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &ov[l],
                    resolve_target: None,
                    depth_slice: None,
                    ops: Operations {
                        load: LoadOp::Load,
                        store: StoreOp::Store,
                    },
                })],
                occlusion_query_set: Some(&qs),
                ..Default::default()
            });
            p.begin_occlusion_query(iteration as u32 * n + l as u32);
            if l == 0 {
                p.set_pipeline(&gated.copy_pipeline);
                p.set_bind_group(0, &gated.copy_group, &[]);
            } else {
                p.set_pipeline(&gated.mip_pipeline);
                p.set_bind_group(0, &gated.mip_groups[l - 1], &[]);
            }
            p.draw(0..3, bank..bank + 1);
            p.end_occlusion_query();
        }
        q.submit([e.finish()]);
        let got = read_mips(&d, &q, &output);
        if active {
            let want = read_mips(&d, &q, &reference);
            for (l, (x, y)) in got.iter().zip(want.iter()).enumerate() {
                assert!(
                    x == y,
                    "exact gate reference mismatch at mip {l}, bank {bank}, flat={flat}"
                );
            }
            if let Some(old) = previous.as_ref() {
                assert_ne!(old, &got, "flat control must differ from the gradient");
            }
            previous = Some(got);
        } else {
            assert!(
                previous.as_ref() == Some(&got),
                "inactive gate touched previous render target"
            );
        }
    }
    let bytes = u64::from(3 * n) * 8;
    let buf = |usage| {
        d.create_buffer(&BufferDescriptor {
            label: None,
            size: bytes,
            usage,
            mapped_at_creation: false,
        })
    };
    let resolve = buf(BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC);
    let read = buf(BufferUsages::COPY_DST | BufferUsages::MAP_READ);
    let mut e = d.create_command_encoder(&Default::default());
    e.resolve_query_set(&qs, 0..3 * n, &resolve, 0);
    e.copy_buffer_to_buffer(&resolve, 0, &read, 0, bytes);
    q.submit([e.finish()]);
    let samples: Vec<_> = mapped(&d, &read)
        .chunks_exact(8)
        .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
        .collect();
    assert!(samples[..n as usize].iter().all(|v| *v != 0));
    assert!(
        samples[n as usize..(2 * n) as usize]
            .iter()
            .all(|v| *v == 0)
    );
    assert!(samples[(2 * n) as usize..].iter().all(|v| *v != 0));
    println!(
        "{}: {size:?} {format:?}, {n} levels, flat+gradient exact; occlusion samples by bank 8/1/0: {samples:?}",
        a.get_info().name
    );
}
