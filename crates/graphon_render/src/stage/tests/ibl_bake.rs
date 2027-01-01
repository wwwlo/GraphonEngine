//! Same-frame IBL regression at the renderer's public submission boundary.
use super::pt_scene_tests::snap_with;
use crate::{
    mesh::{MeshId, MeshLibrary},
    shader_graph::{SgEdge, SgNode, SgNodeKind as K, ShaderGraph},
    snapshot::{RenderSnapshot, SgFrameGraph, SkyEnvSnapshot},
    Renderer,
};
use glam::{Mat4, Vec3};
use wgpu::*;

fn decode_half(w: u16) -> f32 {
    let sign = if w & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = i32::from((w >> 10) & 31);
    let frac = f32::from(w & 1023) / 1024.0;
    match exp {
        0 => sign * frac * 2.0_f32.powi(-14),
        31 if frac == 0.0 => sign * f32::INFINITY,
        31 => f32::NAN,
        _ => sign * (1.0 + frac) * 2.0_f32.powi(exp - 15),
    }
}

fn graph(kind: K, identity: u64) -> SgFrameGraph {
    let mut g = ShaderGraph::new_sky("IBL test");
    if matches!(kind, K::ParamScalar { .. }) {
        g.params
            .push(serde_yaml_ng::from_str("{name: gain, default: 0.0}").unwrap());
    }
    g.nodes.push(SgNode::new(2, [0.0; 2], kind));
    g.edges.push(SgEdge {
        from_node: 2,
        from_port: 0,
        to_node: 1,
        to_port: 0,
    });
    let (page, _, key) = crate::shader_graph::params_page(&g, &mut |_| None, &Default::default());
    SgFrameGraph {
        uid: 421,
        graph: g,
        params_page: page,
        params_storage_rows: None,
        params_key: key,
        statics: Default::default(),
        identity_hash: identity,
        code: None,
    }
}

fn static_switch(on: bool) -> SgFrameGraph {
    use crate::shader_graph::SgParamValue;
    let mut fg = graph(
        K::StaticSwitch {
            name: "warm".into(),
        },
        91,
    );
    fg.graph
        .params
        .push(serde_yaml_ng::from_str("{name: warm, default: false, is_static: true}").unwrap());
    for (id, value) in [(3, 0.125), (4, 0.875)] {
        fg.graph
            .nodes
            .push(SgNode::new(id, [0.0; 2], K::ConstantScalar { value }));
        fg.graph.edges.push(SgEdge {
            from_node: id,
            from_port: 0,
            to_node: 2,
            to_port: (id - 3) as u32,
        });
    }
    fg.statics.insert("warm".into(), SgParamValue::Bool(on));
    (fg.params_page, _, fg.params_key) =
        crate::shader_graph::params_page(&fg.graph, &mut |_| None, &Default::default());
    fg
}

struct Harness {
    d: Device,
    q: Queue,
    r: Renderer,
    target: TextureView,
}

impl Harness {
    fn new() -> Self {
        Self::with_native_hdr(false)
    }

    // Native HDR must be selected only in a fresh test process: the renderer
    // uses a process-wide OnceLock, not a per-device HDR configuration.
    fn with_native_hdr(native_hdr: bool) -> Self {
        let inst = Instance::new(InstanceDescriptor {
            backends: Backends::VULKAN,
            ..InstanceDescriptor::new_without_display_handle()
        });
        let ad = pollster::block_on(inst.request_adapter(&RequestAdapterOptions {
            power_preference: PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .unwrap();
        assert_ne!(ad.get_info().device_type, DeviceType::Cpu);
        println!("adapter {:?}", ad.get_info());
        let required_features = if native_hdr {
            let format = graphon_gfx::pick_light_buffer_format(&ad);
            crate::passes::gbuffer::init_light_buffer_format(format);
            println!("native planar HDR format={format:?}");
            ad.features() & Features::RG11B10UFLOAT_RENDERABLE
        } else {
            Features::empty()
        };
        let (d, q) = pollster::block_on(ad.request_device(&DeviceDescriptor {
            required_features,
            required_limits: graphon_gfx::desktop_limits(&ad),
            ..Default::default()
        }))
        .unwrap();
        Self::with_device(d, q)
    }

    fn with_device(d: Device, q: Queue) -> Self {
        let fmt = TextureFormat::Rgba8UnormSrgb;
        let r = Renderer::new(&d, fmt, (96, 64), 1.0);
        let target = d
            .create_texture(&TextureDescriptor {
                label: Some("IBL integration target"),
                size: Extent3d {
                    width: 96,
                    height: 64,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: fmt,
                usage: TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&Default::default());
        Self { d, q, r, target }
    }

    fn record(&mut self, s: &RenderSnapshot) -> Vec<CommandBuffer> {
        self.r
            .render_batched(&self.d, &self.q, s, &self.target, (96, 64), false)
    }

    fn frame(&mut self, s: &RenderSnapshot, sky: bool, cube: bool, lut: bool) {
        let c = self.record(s);
        let count = c.len();
        self.q.submit(c);
        self.d.poll(PollType::wait_indefinitely()).unwrap();
        let report = self.r.take_frame_report().unwrap();
        let labels: Vec<_> = report
            .stages
            .iter()
            .flat_map(|stage| stage.sub_passes.iter().map(String::as_str))
            .collect();
        for (wanted, name) in [
            (sky, "sky graph bake"),
            (cube, "env spec bake"),
            (lut, "env spec brdf lut"),
        ] {
            assert_eq!(
                labels.contains(&name),
                wanted,
                "{name}, serial {}",
                s.scene_serial
            );
        }
        println!(
            "serial={} command_buffers={count} sky={sky} cube={cube} lut={lut}",
            s.scene_serial
        );
    }

    /// The centre of every face on every mip, from the actual radiance cube.
    fn samples(&self) -> Vec<[f32; 3]> {
        let tex = &self.r.resources.env_spec_tex;
        let n = tex.mip_level_count() * 6;
        let staging = self.d.create_buffer(&BufferDescriptor {
            label: Some("IBL face samples"),
            size: u64::from(n) * 256,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = self.d.create_command_encoder(&Default::default());
        for mip in 0..tex.mip_level_count() {
            let mid = (tex.width() >> mip) / 2;
            for face in 0..6 {
                enc.copy_texture_to_buffer(
                    TexelCopyTextureInfo {
                        texture: tex,
                        mip_level: mip,
                        origin: Origin3d {
                            x: mid,
                            y: mid,
                            z: face,
                        },
                        aspect: TextureAspect::All,
                    },
                    TexelCopyBufferInfo {
                        buffer: &staging,
                        layout: TexelCopyBufferLayout {
                            offset: u64::from(6 * mip + face) * 256,
                            bytes_per_row: None,
                            rows_per_image: None,
                        },
                    },
                    Extent3d {
                        width: 1,
                        height: 1,
                        depth_or_array_layers: 1,
                    },
                );
            }
        }
        self.q.submit([enc.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        staging
            .slice(..)
            .map_async(MapMode::Read, move |r| tx.send(r).unwrap());
        self.d.poll(PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let mapped = staging.slice(..).get_mapped_range().unwrap();
        mapped
            .chunks_exact(256)
            .map(|p| {
                std::array::from_fn(|i| decode_half(u16::from_le_bytes([p[2 * i], p[2 * i + 1]])))
            })
            .collect()
    }
    fn seed_scene_color_history(&self) {
        let mut e = self.d.create_command_encoder(&Default::default());
        for v in [&self.r.resources.rt.taa_a, &self.r.resources.rt.taa_b] {
            let _clear = e.begin_render_pass(&RenderPassDescriptor {
                label: Some("IBL test seed previous scene"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: v,
                    resolve_target: None,
                    depth_slice: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color {
                            r: 0.25,
                            g: 0.5,
                            b: 0.75,
                            a: 1.0,
                        }),
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
        }
        self.q.submit([e.finish()]);
    }

    fn assert_color(&self, rgb: [f32; 3]) {
        for (i, p) in self.samples().iter().enumerate() {
            assert!(
                p.iter().zip(rgb).all(|(a, b)| (*a - b).abs() < 0.004),
                "face/mip {i}: {p:?} vs {rgb:?}"
            );
        }
    }
}

#[test]
#[ignore = "requires hardware Vulkan"]
fn ibl_switch_edit_and_aborted_commands_gpu() {
    let mut h = Harness::new();
    let mut s = snap_with(
        std::sync::Arc::new(MeshLibrary::procedural()),
        MeshId::CUBE,
        Mat4::from_translation(Vec3::new(0.0, 0.0, -3.0)),
    );
    s.env_spec_enabled = true;
    s.sky_env_intensity = 1.0;
    s.reset_history = false;
    s.sky_source = crate::snapshot::SkySource::Graph(Some(graph(K::SkyDir, 1)));
    h.frame(&s, true, true, true);
    let direction = h.samples();
    for axis in 0..3 {
        assert!(
            direction[axis * 2][axis] > 0.97 && direction[axis * 2 + 1][axis] < -0.97,
            "wrong sky direction, face axis {axis}: {:?}",
            &direction[..6]
        );
    }
    s.time_s += 1.;
    h.frame(&s, false, false, false); // static graph does not dispatch per frame
    s.scene_serial += 1;
    s.sky_source = crate::snapshot::SkySource::Hdri(Some(SkyEnvSnapshot {
        key: 43,
        width: 2,
        height: 1,
        rgba_f16: std::sync::Arc::new([0x00, 0x00, 0x00, 0x3c, 0x00, 0x00, 0x00, 0x3c].repeat(2)),
    }));
    h.frame(&s, false, true, false);
    h.assert_color([0., 1., 0.]);
    s.scene_serial += 1;
    s.sky_source = crate::snapshot::SkySource::Graph(Some(graph(K::SkyDir, 1)));
    h.frame(&s, true, true, false);
    assert_eq!(direction, h.samples(), "A→HDRI→A in first frame");
    // Actual graph source change, same UID and same scene.
    s.sky_source = crate::snapshot::SkySource::Graph(Some(graph(
        K::ConstantColor {
            value: [1., 0., 1.],
        },
        2,
    )));
    h.frame(&s, true, true, false);
    h.assert_color([1., 0., 1.]);
    s.sky_source = crate::snapshot::SkySource::Graph(Some(graph(
        K::ParamScalar {
            name: "gain".into(),
        },
        3,
    )));
    let g = s.sky_source.graph_mut().unwrap();
    g.params_key = 3;
    g.params_page[0] = 0.25;
    h.frame(&s, true, true, false);
    h.assert_color([0.25; 3]);
    let g = s.sky_source.graph_mut().unwrap();
    g.params_key = 4;
    g.params_page[0] = 0.75;
    let discard = h.record(&s);
    drop(discard);
    h.r.abort_frame();
    h.frame(&s, true, true, true);
    h.assert_color([0.75; 3]);
    // A guaranteed invalid graph must not leave the magenta/grey baked image.
    let mut bad = graph(K::SkyDir, 4);
    bad.graph.nodes[0].kind = K::PostOutput;
    s.sky_source = crate::snapshot::SkySource::Graph(Some(bad));
    h.frame(&s, true, true, false);
    h.assert_color([0.; 3]);
    h.frame(&s, false, false, false);
    s.sky_source = crate::snapshot::SkySource::Graph(Some(graph(K::SkyDir, 4)));
    s.sky_source.graph_mut().unwrap().identity_hash = 5;
    h.frame(&s, true, true, false);
    assert_eq!(direction, h.samples());
    s.sky_source = crate::snapshot::SkySource::Graph(Some(graph(K::Time, 6)));
    s.time_s = 0.25;
    h.frame(&s, true, true, false);
    h.assert_color([0.25; 3]);
    h.frame(&s, false, false, false);
    s.time_s = 0.5;
    h.frame(&s, true, true, false);
    h.assert_color([0.5; 3]);
    // Two compiled variants at one UID must select the matching static key, even on return.
    for (on, color) in [(true, 0.125), (false, 0.875), (true, 0.125)] {
        s.sky_source = crate::snapshot::SkySource::Graph(Some(static_switch(on)));
        h.frame(&s, true, true, false);
        h.assert_color([color; 3]);
    }
    s.sky_source = crate::snapshot::SkySource::Graph(Some(graph(K::SceneColor, 92)));
    s.scene_serial += 1;
    h.seed_scene_color_history();
    h.frame(&s, true, true, false);
    assert!(h.r.resources.sky_plan.scene_history);
    h.assert_color([0.; 3]);
    h.seed_scene_color_history();
    h.frame(&s, true, true, false);
    h.assert_color([0.25, 0.5, 0.75]);
    s.sky_source = crate::snapshot::SkySource::Procedural;
    h.frame(&s, false, true, false);
    assert_ne!(h.samples(), direction, "procedural source selected");
    h.frame(&s, false, false, false);
}

/// Read back one real GPU texture texel, including a specified cube face/mip.
fn texel(h: &Harness, src: &Texture, mip_level: u32, origin: Origin3d) -> [u8; 8] {
    let dst = h.d.create_buffer(&BufferDescriptor {
        label: Some("metal-rough oracle"),
        size: 256,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = h.d.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        TexelCopyTextureInfo {
            texture: src,
            mip_level,
            origin,
            aspect: if src.format() == TextureFormat::Depth32Float {
                TextureAspect::DepthOnly
            } else {
                TextureAspect::All
            },
        },
        TexelCopyBufferInfo {
            buffer: &dst,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: None,
                rows_per_image: None,
            },
        },
        Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    h.q.submit([enc.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    dst.slice(..)
        .map_async(MapMode::Read, move |r| tx.send(r).unwrap());
    h.d.poll(PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let bytes = dst.slice(..).get_mapped_range().unwrap();
    bytes[..8].try_into().unwrap()
}

fn center_bytes(h: &Harness, label: &str) -> [u8; 8] {
    let (src, _, (w, height)) = h.r.readback_source(label).unwrap();
    // WebGPU depth copies require a complete subresource.
    if src.format() == TextureFormat::Depth32Float {
        let pitch = (w * 4).div_ceil(256) * 256;
        let dst = h.d.create_buffer(&BufferDescriptor {
            label: Some("metal-rough depth oracle"),
            size: u64::from(pitch * height),
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = h.d.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            TexelCopyTextureInfo {
                texture: &src,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: TextureAspect::DepthOnly,
            },
            TexelCopyBufferInfo {
                buffer: &dst,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(pitch),
                    rows_per_image: Some(height),
                },
            },
            src.size(),
        );
        h.q.submit([enc.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        dst.slice(..)
            .map_async(MapMode::Read, move |r| tx.send(r).unwrap());
        h.d.poll(PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let data = dst.slice(..).get_mapped_range().unwrap();
        let offset = ((height / 2) * pitch + (w / 2) * 4) as usize;
        let mut out = [0; 8];
        out[..4].copy_from_slice(&data[offset..offset + 4]);
        return out;
    }
    texel(
        h,
        &src,
        0,
        Origin3d {
            x: w / 2,
            y: height / 2,
            z: 0,
        },
    )
}
fn center_hdr(h: &Harness, label: &str) -> f32 {
    let bytes = center_bytes(h, label);
    decode_half(u16::from_le_bytes([bytes[0], bytes[1]]))
}
fn lut_sample(h: &Harness) -> [u8; 8] {
    texel(
        h,
        &h.r.resources.brdf_lut_tex,
        0,
        Origin3d { x: 63, y: 60, z: 0 },
    )
}
fn describe_center(h: &Harness, label: &str) {
    println!(
        "{label}: reflect={} light={} g0={:?} g2={:?} depth={} lut={:?}",
        center_hdr(h, "reflect"),
        center_hdr(h, "light buffer"),
        &center_bytes(h, "gbuffer0")[..4],
        &center_bytes(h, "gbuffer2")[..4],
        f32::from_le_bytes(center_bytes(h, "depth")[..4].try_into().unwrap()),
        lut_sample(h)
    );
    println!(
        "AO={:?}, probe0 face0 mip7={:?}",
        &center_bytes(h, "ssao")[..4],
        texel(h, &h.r.resources.probe_cube_tex, 7, Origin3d::ZERO)
    );
}

// Independent normal-incidence GGX/Smith/Schlick quadrature over the angular
// variable H.z. At N=V azimuth integrates out, so no Hammersley/bake code
// is shared with the production integrator.
fn normal_incidence_spec(rough: f64, f0: f64) -> f64 {
    let a2 = rough.max(0.045).powi(4);
    let mut sum = 0.0;
    const N: usize = 65536;
    for i in 0..N {
        let u = (i as f64 + 0.5) / N as f64;
        let hz = ((1.0 - u) / (1.0 + (a2 - 1.0) * u)).sqrt();
        let nl = (2.0 * hz * hz - 1.0).max(0.0);
        let smith = 2.0 * nl / (nl + (a2 + (1.0 - a2) * nl * nl).sqrt());
        let fresnel = f0 + (1.0 - f0) * (1.0 - hz).powi(5);
        sum += smith * fresnel;
    }
    sum / N as f64
}

#[test]
#[ignore = "requires hardware Vulkan"]
fn metallic_roughness_white_environment_gpu() {
    let mut h = Harness::new();
    let mut s = snap_with(
        std::sync::Arc::new(MeshLibrary::procedural()),
        MeshId::CUBE,
        Mat4::from_translation(Vec3::new(0.0, 0.0, -3.0)),
    );
    s.camera.proj =
        glam::camera::rh::proj::directx::perspective(65f32.to_radians(), 1.5, 0.1, 100.0);
    s.camera.view_proj = s.camera.proj;
    s.camera.inv_view_proj = s.camera.proj.inverse();
    s.ssao.enabled = false;
    s.sao.enabled = false;
    s.taa_enabled = false;
    s.shadows_enabled = false;
    s.shadow_taa_enabled = false;
    s.gi_enabled = false;
    s.gi_accum_enabled = false;
    s.indirect_enabled = false;
    s.ssr_temporal_enabled = false;
    s.ssr_roughness_threshold = 0.01;
    s.sky_source = crate::snapshot::SkySource::Hdri(Some(SkyEnvSnapshot {
        key: 1983,
        width: 2,
        height: 1,
        rgba_f16: std::sync::Arc::new([0x00, 0x3c].repeat(8)),
    }));
    s.sky_env_intensity = 1.0;
    s.instances[0].material.albedo = Vec3::splat(0.6);
    s.instances[0].object_id = 1;

    let draw = |h: &mut Harness, s: &mut RenderSnapshot, label: &str| {
        s.scene_serial += 1;
        s.reset_history = true;
        let commands = h.record(s);
        h.q.submit(commands);
        h.d.poll(PollType::wait_indefinitely()).unwrap();
        center_hdr(h, label)
    };
    for (roughness, metalness) in [(0.05, 0.0), (0.95, 0.0), (0.05, 1.0), (0.95, 1.0)] {
        let material = &mut s.instances[0].material;
        material.roughness = roughness;
        material.metalness = metalness;
        let expected =
            normal_incidence_spec(roughness as f64, if metalness == 0.0 { 0.04 } else { 0.6 })
                as f32;
        for forward in [false, true] {
            s.instances[0].material.forward = forward;
            s.has_forward = forward;
            s.has_opaque = !forward;
            s.ssr_enabled = false;
            let ibl = draw(&mut h, &mut s, "light buffer");
            s.ssr_enabled = true;
            let ssr = draw(&mut h, &mut s, "reflect");
            println!("R={roughness} M={metalness} forward={forward}: IBL={ibl} SSR={ssr} expected={expected}");
            assert!(
                (ibl - expected).abs() < 0.006,
                "incorrect integrated Fresnel"
            );
            assert!(
                (ssr - ibl).abs() < 0.003,
                "SSR environment miss differs from IBL"
            );
        }
    }

    // Baked probes with constant white radiance: any overlapping blend must
    // reproduce the same environment radiance as white sky, not exceed it.
    s.instances[0].material.forward = false;
    s.has_forward = false;
    s.has_opaque = true;
    s.instances[0].material.roughness = 0.95;
    s.instances[0].material.metalness = 0.0;
    s.ssr_enabled = true;
    let sky_only = draw(&mut h, &mut s, "reflect");
    let mut bytes = Vec::new();
    for _ in 0..6 {
        for mip in 0..crate::resources::PROBE_CUBE_MIPS {
            let w = (crate::resources::PROBE_CUBE_SIZE >> mip).max(1);
            let row = (w * 8).div_ceil(256) * 256;
            bytes.extend([0x00, 0x3c].repeat((row * w / 2) as usize));
        }
    }
    let white = std::sync::Arc::new(bytes);
    let probe = crate::snapshot::ReflectionProbeSnapshot {
        radius: 5.0,
        blend_distance: 4.0,
        baked: Some(white.clone()),
        ..Default::default()
    };
    s.reflection_probes_enabled = true;
    s.reflection_probes = vec![probe.clone(), probe];
    let overlap = draw(&mut h, &mut s, "reflect");
    assert!(
        (sky_only - overlap).abs() < 0.003,
        "overlapping probes create energy {sky_only} != {overlap}"
    );
    s.instances[0].refl_probe = 1; // Off
    assert!((sky_only - draw(&mut h, &mut s, "reflect")).abs() < 0.003);
    s.instances[0].refl_probe = 2; // Simple slot 0
    assert!((sky_only - draw(&mut h, &mut s, "reflect")).abs() < 0.003);
    s.instances[0].refl_probe = 0;
    s.reflection_probes[0].radius = 10.0;
    s.reflection_probes[0].blend_distance = 1.0;
    s.env_spec_enabled = false;
    assert!(
        (sky_only - draw(&mut h, &mut s, "reflect")).abs() < 0.003,
        "local probes must remain independent of IBL"
    );
    s.reflection_probes_enabled = false;
    s.env_spec_enabled = true;
    // At low roughness the actual ray has no other geometry in this scene.
    // Exact world-space misses must not differ from the high-rough bypass.
    s.instances[0].material.roughness = 0.05;
    let threshold = draw(&mut h, &mut s, "reflect");
    s.ssr_roughness_threshold = 1.0;
    let exact = draw(&mut h, &mut s, "reflect");
    assert!(
        (threshold - exact).abs() < 0.003,
        "exact miss {exact} != bypass {threshold}"
    );
    // A large emissive receiver lies behind the camera: screen march
    // cannot see it, but the world fallback reflects its non-sky radiance.
    let mut receiver = s.instances[0].clone();
    receiver.object_id = 2;
    receiver.model = Mat4::from_scale_rotation_translation(
        Vec3::splat(3.0),
        glam::Quat::IDENTITY,
        Vec3::new(0.0, 0.0, 4.0),
    );
    receiver.prev_model = receiver.model;
    receiver.material.albedo = Vec3::ONE;
    receiver.material.emissive_intensity = 4.0;
    s.instances = vec![s.instances[0].clone(), receiver].into();
    let geometry = draw(&mut h, &mut s, "reflect");
    assert!(
        (geometry - exact).abs() > 0.025,
        "offscreen receiver was not reflected"
    );
    s.reflection_probes_enabled = true;
    let geometry_with_probes = draw(&mut h, &mut s, "reflect");
    assert!(
        (geometry_with_probes - geometry).abs() < 0.003,
        "local probes must not add to a geometric BVH hit"
    );
    // Per-shader SSR opt-out must affect the real receiver, not the reflected object.
    // Use the same UID and new identity generation to exercise hot reload.
    let source = "version: 3\nkind: surface\nname: SSR receiver\nnodes:\n- {id: 1, pos: [0,0], kind: surface-output}\nedges: []\n";
    for forward in [false, true] {
        s.instances[0].material.shader = 9881;
        s.instances[0].material.forward = forward;
        s.has_forward = forward;
        s.reflection_probes_enabled = false;
        let mut sg = super::transparency_debug::graph(9881, source);
        sg.identity_hash += 10 + u64::from(forward) * 3;
        s.surface_graphs = vec![sg.clone()];
        s.scene_asset_shader_revision += 1;
        let enabled = draw(&mut h, &mut s, "reflect");
        assert_eq!(center_bytes(&h, "gbuffer2")[1], 10);
        sg.graph.render_state.screen_space_reflections = false;
        sg.identity_hash += 1;
        s.surface_graphs = vec![sg];
        s.scene_asset_shader_revision += 1;
        let disabled = draw(&mut h, &mut s, "reflect");
        assert_eq!(center_bytes(&h, "gbuffer2")[1], 255);
        println!(
            "per-shader SSR forward={forward}: on={enabled} off={disabled} environment={exact}"
        );
        assert!(
            (enabled - disabled).abs() > 0.025,
            "toggle did not remove geometric reflection"
        );
        assert!((disabled - exact).abs() < 0.006, "IBL was lost or doubled");
        s.reflection_probes_enabled = true;
        let probe = draw(&mut h, &mut s, "reflect");
        assert!(
            (disabled - probe).abs() < 0.006,
            "white probe lost on disabled receiver"
        );
    }
    s.instances[0].material.shader = 0;
    s.instances[0].material.forward = false;
    s.surface_graphs.clear();
    s.scene_asset_shader_revision += 1;
    s.has_forward = false;
    s.instances = vec![s.instances[0].clone()].into();
    s.reflection_probes_enabled = false;
    s.ssr_roughness_threshold = 0.01;

    // Above-threshold SSR does not silently re-enable disabled sky IBL.
    s.env_spec_enabled = false;
    assert!(draw(&mut h, &mut s, "reflect").abs() < 0.001);
    s.ssr_enabled = false;
    s.ambient_sky = Vec3::ONE;
    s.ambient_ground = Vec3::ONE;
    for metalness in [0.0, 0.5, 1.0] {
        s.instances[0].material.metalness = metalness;
        let hdr = draw(&mut h, &mut s, "light buffer");
        let expected = 0.6 * 0.96 * (1.0 - metalness);
        assert!(
            (hdr - expected).abs() < 0.014,
            "hemi diffuse M={metalness}: {hdr} != {expected}"
        );
    }

    s.ambient_sky = Vec3::ZERO;
    s.ambient_ground = Vec3::ZERO;
    s.instances[0].material.roughness = 0.95;
    s.instances[0].material.metalness = 0.0;
    s.ssr_enabled = true;
    s.env_spec_enabled = false;
    s.reflection_probes_enabled = true;
    // A cold probe-only start records a LUT but no cube bake. Reproduce
    // the old invalid AO-neutral cache explicitly on the same initial state.
    let warm_lut = lut_sample(&h);
    {
        h.r = Renderer::new(&h.d, TextureFormat::Rgba8UnormSrgb, (96, 64), 1.0);
        h.r.resources
            .rt
            .ssao_neutralized
            .store(true, std::sync::atomic::Ordering::Relaxed);
        h.frame(&s, false, false, true);
        let ao = center_bytes(&h, "ssao")[0];
        let old_reflect = center_hdr(&h, "reflect");
        println!("stale-neutral flag RED: AO={ao}, reflect={old_reflect}");
        assert_eq!(
            ao, 0,
            "uninitialized disabled AO must expose the stale flag"
        );
        assert_eq!(old_reflect, 0.0);
    }
    {
        h.r = Renderer::new(&h.d, TextureFormat::Rgba8UnormSrgb, (96, 64), 1.0);
        h.frame(&s, false, false, true);
        describe_center(&h, "cold first submit");
        assert_eq!(lut_sample(&h), warm_lut);
        let cold_hdr = center_hdr(&h, "reflect");
        assert!(
            (sky_only - cold_hdr).abs() < 0.003,
            "cold probe {cold_hdr} != warm {sky_only}"
        );
        assert_eq!(center_bytes(&h, "ssao")[0], 255);
        h.frame(&s, false, false, false);
        assert!((sky_only - center_hdr(&h, "reflect")).abs() < 0.003);
    }
    {
        h.r = Renderer::new(&h.d, TextureFormat::Rgba8UnormSrgb, (96, 64), 1.0);
        let discarded = h.record(&s);
        drop(discarded);
        h.r.abort_frame();
        h.frame(&s, false, false, true);
        describe_center(&h, "cold abort retry");
        assert_eq!(lut_sample(&h), warm_lut, "aborted cold LUT not regenerated");
        assert_eq!(
            center_bytes(&h, "ssao")[0],
            255,
            "aborted AO clear not replayed"
        );
        assert!((sky_only - center_hdr(&h, "reflect")).abs() < 0.003);
    }
}
/// Renderer boundary: six realtime capture faces must follow the selected sky
/// on the same first submitted frame; a missing source cannot leak its predecessor.
#[test]
#[ignore = "requires hardware Vulkan"]
fn selected_sky_probe_and_solar_disk_gpu() {
    use crate::snapshot::{DirectionalSnapshot, ReflectionProbeSnapshot, SkySource};
    let mut h = Harness::new();
    let mut s = snap_with(
        std::sync::Arc::new(MeshLibrary::procedural()),
        MeshId::CUBE,
        Mat4::IDENTITY,
    );
    s.instances = Vec::new().into();
    s.reflection_probes_enabled = true;
    s.reflection_probes = vec![ReflectionProbeSnapshot::default()];
    s.env_spec_enabled = true;
    s.sky_env_intensity = 0.75;
    let face = |h: &Harness, z, offset: i32| {
        let t = &h.r.resources.probe_cube_tex;
        let x = (t.width() as i32 / 2 + offset) as u32;
        let bytes = texel(
            h,
            t,
            0,
            Origin3d {
                x,
                y: t.height() / 2,
                z,
            },
        );
        std::array::from_fn::<_, 3, _>(|i| {
            decode_half(u16::from_le_bytes([bytes[2 * i], bytes[2 * i + 1]]))
        })
    };
    s.sky_source = SkySource::Graph(Some(graph(K::SkyDir, 809)));
    let commands = h.record(&s);
    h.q.submit(commands);
    h.d.poll(PollType::wait_indefinitely()).unwrap();
    for axis in 0..3 {
        let positive = face(&h, 2 * axis as u32, 0);
        let negative = face(&h, 2 * axis as u32 + 1, 0);
        assert!(
            positive[axis] > 0.72 && negative[axis] < -0.72,
            "probe orientation axis {axis}: {positive:?}/{negative:?}"
        );
    }
    for (source, rgb, bake) in [
        (
            SkySource::Graph(Some(graph(
                K::ConstantColor {
                    value: [1., 0., 0.],
                },
                810,
            ))),
            [0.75, 0., 0.],
            true,
        ),
        (
            SkySource::Hdri(Some(SkyEnvSnapshot {
                key: 82,
                width: 1,
                height: 1,
                rgba_f16: std::sync::Arc::new(vec![0, 0, 0, 0x3c, 0, 0, 0, 0x3c]),
            })),
            [0., 0.75, 0.],
            false,
        ),
        (SkySource::Hdri(None), [0., 0., 0.], false),
        (SkySource::Graph(None), [0., 0., 0.], false),
    ] {
        s.sky_source = source;
        let submitted = h.record(&s);
        h.q.submit(submitted);
        h.d.poll(PollType::wait_indefinitely()).unwrap();
        h.assert_color(rgb);
        for z in 0..6 {
            let actual = face(&h, z, 0);
            assert!(
                actual.iter().zip(rgb).all(|(a, b)| (a - b).abs() < 0.004),
                "capture {z} = {actual:?}, expected {rgb:?}"
            );
        }
        println!("probe six-face color {rgb:?} graph={bake}");
    }
    s.debug_view = crate::debug_view::DebugView::PathTrace;
    for (id, rgb) in [(813, [1., 0., 0.]), (814, [0., 1., 0.])] {
        s.sky_source = SkySource::Graph(Some(graph(K::ConstantColor { value: rgb }, id)));
        let commands = h.record(&s);
        h.q.submit(commands);
        h.d.poll(PollType::wait_indefinitely()).unwrap();
        let data = center_bytes(&h, "pt display");
        let actual = std::array::from_fn::<_, 3, _>(|i| {
            decode_half(u16::from_le_bytes([data[2 * i], data[2 * i + 1]]))
        });
        let expected = rgb.map(|c| c * s.sky_env_intensity);
        assert!(
            actual
                .iter()
                .zip(expected)
                .all(|(a, b)| (a - b).abs() < 0.004),
            "PT miss {id}: {actual:?} != {expected:?}"
        );
        println!("PT miss {id}: {actual:?}");
    }
    s.debug_view = crate::debug_view::DebugView::Final;
    s.sky_source = SkySource::Procedural;
    let sun = DirectionalSnapshot {
        dir_to_light: Vec3::Y,
        color: Vec3::X,
        intensity: 0.,
        sun_size: 0.3,
    };
    s.sun = Some(sun);
    let sample = |h: &mut Harness, s: &RenderSnapshot| {
        let commands = h.record(s);
        h.q.submit(commands);
        h.d.poll(PollType::wait_indefinitely()).unwrap();
        [face(h, 2, 0)[0], face(h, 2, 4)[0]]
    };
    let off = sample(&mut h, &s);
    s.sun = Some(DirectionalSnapshot {
        intensity: 3.,
        sun_size: 0.,
        ..sun
    });
    assert_eq!(sample(&mut h, &s), off, "zero size still draws a disk");
    s.sun = Some(DirectionalSnapshot {
        intensity: 3.,
        sun_size: 0.03,
        ..sun
    });
    let small = sample(&mut h, &s);
    s.sun = Some(DirectionalSnapshot {
        intensity: 3.,
        ..sun
    });
    let large = sample(&mut h, &s);
    println!("probe disk center/edge: off {off:?}, small {small:?}, large {large:?}");
    assert!(large[0] > off[0] + 2.9 && large[1] > small[1] + 1.0);
    assert!(h.r.resources.sky_bake_tex.is_none());
    // Sky drawing leaves depth writable by foreground geometry in a probe face.
    let mut scene = snap_with(
        s.meshes.clone(),
        MeshId::CUBE,
        Mat4::from_translation(Vec3::Z * 2.5),
    );
    scene.instances[0].material.albedo = Vec3::ZERO;
    // The later sectioned draw must not overwrite nearer ordinary PBR.
    let mut far = scene.instances[0].clone();
    far.model = Mat4::from_translation(Vec3::Z * 5.0);
    far.prev_model = far.model;
    far.object_id = 1;
    far.material.emissive_intensity = 4.;
    far.material.albedo = Vec3::Y;
    far.sectioned = true;
    scene.instances = vec![scene.instances[0].clone(), far].into();
    scene.reflection_probes_enabled = true;
    scene.reflection_probes = vec![ReflectionProbeSnapshot::default()];
    scene.sky_source = SkySource::Graph(Some(graph(
        K::ConstantColor {
            value: [1., 0., 0.],
        },
        819,
    )));
    scene.sky_env_intensity = 0.75;
    let cmd = h.record(&scene);
    h.q.submit(cmd);
    h.d.poll(PollType::wait_indefinitely()).unwrap();
    let covered = face(&h, 4, 0);
    let clear = face(&h, 5, 0);
    assert!(
        covered[0] < 0.65 && covered[1] < 0.1 && (clear[0] - 0.75).abs() < 0.004,
        "probe depth: foreground={covered:?}, sky={clear:?}"
    );
    println!("probe depth foreground={covered:?}, unobstructed={clear:?}");
}

/// Use a real GBuffer receiver, not an empty raster target (sky pixels intentionally have no GI).
#[test]
#[ignore = "requires hardware Vulkan"]
fn ssrtgi_selected_sky_miss_colour_gpu() {
    let mut h = Harness::new();
    let mut s = snap_with(
        std::sync::Arc::new(MeshLibrary::procedural()),
        MeshId::CUBE,
        Mat4::from_scale_rotation_translation(
            Vec3::new(4., 4., 1.),
            glam::Quat::IDENTITY,
            Vec3::new(0., 0., -3.),
        ),
    );
    s.camera.proj =
        glam::camera::rh::proj::directx::perspective(65f32.to_radians(), 1.5, 0.1, 100.);
    s.camera.view_proj = s.camera.proj;
    s.camera.inv_view_proj = s.camera.proj.inverse();
    s.camera.position = Vec3::ZERO;
    s.gi_enabled = true;
    s.directional_gi_enabled = false;
    s.probe_gi = false;
    s.indirect_enabled = false;
    s.gi_accum_enabled = true;
    s.ssrtgi.proxy_fallback = false;
    s.ssrtgi.ambient_cube = false;
    s.taa_enabled = false;
    s.sun = None;
    s.sky_env_intensity = 0.75;
    for ycocg in [false, true] {
        s.ssrtgi_ycocg_enabled = ycocg;
        for (i, color) in [[1., 0., 0.], [0., 1., 0.]].into_iter().enumerate() {
            s.sky_source = crate::snapshot::SkySource::Graph(Some(graph(
                K::ConstantColor { value: color },
                920 + i as u64,
            )));
            let commands = h.record(&s);
            h.q.submit(commands);
            h.d.poll(PollType::wait_indefinitely()).unwrap();
            let t = &h.r.resources.rt.gi_tex;
            let b = texel(
                &h,
                t,
                0,
                Origin3d {
                    x: t.width() / 2,
                    y: t.height() / 2,
                    z: 0,
                },
            );
            let actual = std::array::from_fn::<_, 3, _>(|j| {
                decode_half(u16::from_le_bytes([b[j * 2], b[j * 2 + 1]]))
            });
            eprintln!(
                "SSRTGI {} {:?}: {:?}",
                if ycocg { "YCoCg" } else { "RGB" },
                color,
                actual
            );
            assert!(
                actual[i] > 0.1 && actual[1 - i].abs() < 0.03 && actual[2].abs() < 0.03,
                "unexpected GI {actual:?}"
            );
        }
    }
}

/// The current sky, rolling local probes and *previous-frame* WebRay indirect
/// are three independent sources in this composite. Switching any two alone
/// cannot guarantee the third did not leak a red contribution into green.
#[test]
#[ignore = "requires hardware Vulkan"]
fn rolling_probes_and_previous_indirect_do_not_mix_sky_sources_gpu() {
    let mut h = Harness::new();
    let mut s = snap_with(
        std::sync::Arc::new(MeshLibrary::procedural()),
        MeshId::CUBE,
        Mat4::from_translation(Vec3::new(0., 0., -3.)),
    );
    s.camera.proj =
        glam::camera::rh::proj::directx::perspective(65f32.to_radians(), 1.5, 0.1, 100.);
    s.camera.view_proj = s.camera.proj;
    s.camera.inv_view_proj = s.camera.proj.inverse();
    s.camera.position = Vec3::ZERO;
    s.sun = None;
    s.ambient_sky = Vec3::ZERO;
    s.ambient_ground = Vec3::ZERO;
    s.taa_enabled = false;
    s.ssao.enabled = false;
    s.sao.enabled = false;
    s.shadows_enabled = false;
    s.shadow_taa_enabled = false;
    s.gi_enabled = false;
    s.gi_accum_enabled = false;
    s.ssr_enabled = true;
    s.ssr_temporal_enabled = false;
    s.env_spec_enabled = true;
    s.ssr_roughness_threshold = 0.01;
    s.sky_env_intensity = 0.75;
    s.instances[0].material.albedo = Vec3::ONE;
    s.instances[0].material.metalness = 1.;
    s.instances[0].material.roughness = 0.05;
    s.reflection_probes_enabled = true;
    s.reflection_probes = [-8., 8.]
        .map(|x| crate::snapshot::ReflectionProbeSnapshot {
            position: Vec3::X * x,
            radius: 100.,
            blend_distance: 0.,
            ..Default::default()
        })
        .to_vec();
    for indirect in [false, true] {
        s.indirect_enabled = indirect;
        for (frame, i) in [0, 0, 1, 1, 0, 0].into_iter().enumerate() {
            let mut rgba = vec![0u8; 8];
            rgba[2 * i + 1] = 0x3c;
            rgba[7] = 0x3c;
            s.sky_source = crate::snapshot::SkySource::Hdri(Some(SkyEnvSnapshot {
                key: 500 + i as u64,
                width: 1,
                height: 1,
                rgba_f16: std::sync::Arc::new(rgba),
            }));
            let cmd = h.record(&s);
            h.q.submit(cmd);
            h.d.poll(PollType::wait_indefinitely()).unwrap();
            let b = center_bytes(&h, "reflect");
            let pixel = std::array::from_fn::<_, 3, _>(|j| {
                decode_half(u16::from_le_bytes([b[j * 2], b[j * 2 + 1]]))
            });
            let expected = if indirect && frame % 2 == 1 {
                1.5
            } else {
                0.75
            };
            assert!(
                (pixel[i] - expected).abs() < 0.015
                    && pixel[1 - i].abs() < 0.005
                    && pixel[2].abs() < 0.005,
                "frame {frame}, indirect {indirect}, channel {i}: {pixel:?}"
            );
        }
    }
}

#[test]
fn cloud_layer_modes() {
    use crate::atmosphere::{AtmosphereSnapshot, CloudMode};
    let mut s = snap_with(
        std::sync::Arc::new(MeshLibrary::procedural()),
        MeshId::CUBE,
        Mat4::IDENTITY,
    );
    let mut a = AtmosphereSnapshot::default();
    let clear = a.parameters(&s);
    a.clouds.mode = CloudMode::Static;
    a.clouds.coverage = 0.;
    assert_eq!(a.parameters(&s), clear);
    a.clouds.coverage = 0.5;
    let fixed = a.parameters(&s);
    s.time_s += 1.;
    assert_eq!(fixed, a.parameters(&s));
    a.clouds.mode = CloudMode::Dynamic2D;
    let wind = a.parameters(&s);
    s.time_s += 1.;
    assert_ne!(wind, a.parameters(&s));
    a.clouds.wind_mps = [0.; 2];
    let still = a.parameters(&s);
    s.time_s += 1.;
    assert_eq!(still, a.parameters(&s));
}

#[test]
#[ignore = "requires hardware Vulkan"]
fn atmosphere_ibl_cache_and_abort_gpu() {
    use crate::{
        atmosphere::AtmosphereSnapshot,
        snapshot::{DirectionalSnapshot, SkySource},
    };
    let mut h = Harness::new();
    let mut s = snap_with(
        std::sync::Arc::new(MeshLibrary::procedural()),
        MeshId::CUBE,
        Mat4::IDENTITY,
    );
    s.sun = Some(DirectionalSnapshot {
        dir_to_light: Vec3::Y,
        color: Vec3::ONE,
        intensity: 8.,
        sun_size: 0.01,
    });
    s.env_spec_enabled = true;
    s.sky_source = SkySource::Atmosphere(Default::default());
    h.frame(&s, false, true, true);
    let initial = h.samples();
    assert!(initial.iter().flatten().all(|v| v.is_finite()));
    assert!(initial[2][2] > 0.);
    let source = h.r.resources.sky_plan.source;
    s.time_s += 1.;
    h.frame(&s, false, false, false);
    s.camera.position.y += 100.;
    h.frame(&s, false, true, false);
    assert_eq!(source, h.r.resources.sky_plan.source);
    s.sky_source = SkySource::Atmosphere(AtmosphereSnapshot {
        mie: 4.,
        ..Default::default()
    });
    drop(h.record(&s));
    h.r.abort_frame();
    h.frame(&s, false, true, true);
    assert_ne!(initial, h.samples());

    s.instances = Vec::new().into();
    s.debug_view = crate::debug_view::DebugView::PathTrace;
    for energy in [8., 0.] {
        s.sun.as_mut().unwrap().intensity = energy;
        let commands = h.record(&s);
        h.q.submit(commands);
        h.d.poll(PollType::wait_indefinitely()).unwrap();
        let data = center_bytes(&h, "pt display");
        let value = decode_half(u16::from_le_bytes([data[0], data[1]]));
        assert!(value.is_finite());
        assert_eq!(value > 0.0001, energy > 0., "PT air {energy}: {value}");
    }
    s.debug_view = crate::debug_view::DebugView::Final;
    s.camera.position.y = 110_000.;
    s.sun.as_mut().unwrap().intensity = 8.;
    h.frame(&s, false, true, false);
    assert!(h.samples().iter().flatten().all(|v| v.is_finite()));
    s.sky_source = SkySource::Procedural;
    h.frame(&s, false, true, false);
    assert!(h.r.resources.atmosphere.is_none());
}

#[test]
fn aurora_capture_consistency() {
    use crate::atmosphere::{AtmosphereSnapshot, AuroraMode};
    let mut s = snap_with(
        std::sync::Arc::new(MeshLibrary::procedural()),
        MeshId::CUBE,
        Mat4::IDENTITY,
    );
    let mut a = AtmosphereSnapshot::default();
    a.aurora.mode = AuroraMode::Flat;
    s.sun = None;
    s.time_s = 2.;
    let fixed = a.parameters(&s);
    a.moisture = 1.;
    assert_eq!(a.parameters(&s), fixed);
    s.time_s = 2.25;
    assert_ne!(a.parameters(&s), fixed);
    assert_eq!(a.capture_inputs(&s, Some(2.)), fixed);
    a.aurora.speed_mps = 0.;
    assert_eq!(a.capture_inputs(&s, Some(2.)), a.parameters(&s));
}

#[test]
#[ignore = "requires hardware Vulkan"]
fn rainbow_visibility() {
    // Exercise the same spectral function used by fog_apply with controlled occlusion.
    let h = Harness::new();
    let shader = h.d.create_shader_module(ShaderModuleDescriptor {
        label: Some("rainbow visibility"),
        source: ShaderSource::Wgsl(
            concat!(
                include_str!("../../../../../shaders/rainbow.wgsl"),
                r#"
@group(0) @binding(0) var dst: texture_storage_2d<rgba16float, write>;
@compute @workgroup_size(8,8)
fn test(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy != vec2u(0)) { return; }
    let sun = vec3f(0.,sin(radians(12.)),cos(radians(12.)));
    let ray = vec3f(0.,sin(radians(30.)),-cos(radians(30.)));
    textureStore(dst,id.xy,vec4f(
        rainbow(ray,sun,1.,1.,1.,1000.).r,
        rainbow(ray,sun,0.,1.,1.,1000.).r,
        rainbow(ray,sun,1.,0.,1.,1000.).r,
        rainbow(ray,sun,1.,1.,0.,1000.).r));
}
"#
            )
            .into(),
        ),
    });
    let pipe = h.d.create_compute_pipeline(&ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &shader,
        entry_point: Some("test"),
        compilation_options: Default::default(),
        cache: None,
    });
    let tex = h.d.create_texture(&TextureDescriptor {
        label: None,
        size: Extent3d::default(),
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Rgba16Float,
        usage: TextureUsages::STORAGE_BINDING | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let group = h.d.create_bind_group(&BindGroupDescriptor {
        label: None,
        layout: &pipe.get_bind_group_layout(0),
        entries: &[BindGroupEntry {
            binding: 0,
            resource: BindingResource::TextureView(&tex.create_view(&Default::default())),
        }],
    });
    let mut encoder = h.d.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipe);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(1, 1, 1);
    }
    h.q.submit([encoder.finish()]);
    let p = texel(&h, &tex, 0, Origin3d::ZERO);
    assert!(decode_half(u16::from_le_bytes([p[0], p[1]])) > 0.);
    assert_eq!(&p[2..], &[0; 6]);
}

#[test]
fn cloud_capture_consistency() {
    use crate::atmosphere::{AtmosphereSnapshot, CloudMode};
    let mut s = snap_with(
        std::sync::Arc::new(MeshLibrary::procedural()),
        MeshId::CUBE,
        Mat4::IDENTITY,
    );
    let mut a = AtmosphereSnapshot::default();
    a.clouds.mode = CloudMode::Volumetric;
    a.clouds.wind_mps = [6., 1.];
    a.clouds.coverage = 0.6;
    s.time_s = 2.;
    let fixed = a.parameters(&s);
    s.time_s = 2.24;
    assert_eq!(a.parameters(&s), fixed);
    s.time_s = 2.25;
    assert_ne!(a.parameters(&s), fixed);
    assert_eq!(a.capture_inputs(&s, Some(2.)), fixed);
}

#[test]
#[ignore = "requires hardware Vulkan"]
fn cloud_shadow_transport() {
    use crate::{
        atmosphere::{AtmosphereSnapshot, CloudMode},
        snapshot::{DirectionalSnapshot, SkySource},
    };
    let mut h = Harness::new();
    let mut s = snap_with(
        std::sync::Arc::new(MeshLibrary::procedural()),
        MeshId::CUBE,
        Mat4::IDENTITY,
    );
    let mut a = AtmosphereSnapshot::default();
    a.clouds.mode = CloudMode::Dynamic2D;
    a.clouds.wind_mps = [100., 0.];
    a.clouds.coverage = 0.65;
    a.clouds.density = 3.;
    s.sun = Some(DirectionalSnapshot {
        dir_to_light: Vec3::Y,
        color: Vec3::ONE,
        intensity: 8.,
        sun_size: 0.01,
    });
    let mut sample = |air: AtmosphereSnapshot, t: f32, sun: Vec3| {
        s.time_s = t;
        s.sun.as_mut().unwrap().dir_to_light = sun;
        s.sky_source = SkySource::Atmosphere(air);
        let commands = h.record(&s);
        h.q.submit(commands);
        let tex = h.r.resources.cloud_shadow_view.texture();
        (0..12)
            .map(|i| {
                let p = texel(
                    &h,
                    tex,
                    0,
                    Origin3d {
                        x: 140 + i * 65,
                        y: 512,
                        z: 0,
                    },
                );
                decode_half(u16::from_le_bytes([p[0], p[1]]))
            })
            .collect::<Vec<_>>()
    };
    let lit = sample(a, 0., Vec3::Y);
    assert!(lit.iter().any(|&v| v < 0.9));
    assert_ne!(lit, sample(a, 17., Vec3::Y));
    assert_eq!(sample(a, 0., Vec3::NEG_Y), vec![1.; 12]);
    a.clouds.density = 0.000001;
    // A nonzero optical depth may round down by one FP16 step at 1.
    assert!(sample(a, 0., Vec3::Y)
        .iter()
        .all(|v| (1. - v).abs() <= 1. / 2048.));
}

#[path = "planar_projection_gpu.rs"]
mod planar_projection_gpu;
#[path = "planar_planes_gpu.rs"]
mod planar_planes_gpu;

#[path = "forward_p0_gpu.rs"]
mod forward_p0_gpu;

#[path = "cloud_thickness_map_gpu.rs"]
mod cloud_thickness_map_gpu;

#[path = "cloud_refresh_gpu.rs"]
mod cloud_refresh_gpu;

/// Linear HDR readback from the actual camera, convolved environment and all six
/// faces of a realtime capture. Synthetic enlarged disk makes its terminator
/// resolvable even in this 96x64 test; the real ephemeris radius is covered by
/// the high-resolution acceptance scenes.
#[test]
#[ignore = "requires hardware Vulkan"]
fn time_of_day_moon_camera_probe_and_ibl_gpu() {
    use crate::snapshot::{
        CelestialSnapshot, DirectionalSnapshot, ReflectionProbeSnapshot, SkySource,
    };
    let mut h = Harness::new();
    let mut s = snap_with(
        std::sync::Arc::new(MeshLibrary::procedural()),
        MeshId::CUBE,
        Mat4::IDENTITY,
    );
    s.instances = Vec::new().into();
    s.reflection_probes_enabled = true;
    s.reflection_probes = vec![ReflectionProbeSnapshot::default()];
    s.taa_enabled = false;
    s.sky_source = SkySource::Procedural;
    s.sun = Some(DirectionalSnapshot {
        dir_to_light: -Vec3::Y,
        color: Vec3::ONE,
        intensity: 0.,
        sun_size: 0.,
    });
    let view = Mat4::look_to_rh(Vec3::ZERO, Vec3::Y, Vec3::Z);
    let proj = Mat4::perspective_rh(0.7, 1.5, 0.1, 100.);
    s.camera.view = view;
    s.camera.inv_view = view.inverse();
    s.camera.proj = proj;
    s.camera.view_proj = proj * view;
    s.camera.inv_view_proj = s.camera.view_proj.inverse();
    s.celestial = CelestialSnapshot {
        automatic: true,
        moon_direction: [0., 1., 0.],
        moon_right: [1., 0., 0.],
        moon_up: [0., 0., 1.],
        sun_direction_disk: [0., 0., 1.],
        moon_radius_rad: 0.24,
        moon_radiance: 2.,
        star_axes: [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]],
        ..Default::default()
    };
    let read = |h: &mut Harness, s: &RenderSnapshot| {
        let cmd = h.record(s);
        h.q.submit(cmd);
        h.d.poll(PollType::wait_indefinitely()).unwrap();
        let texture = &h.r.resources.probe_cube_tex;
        let probe = |z, x: i32| {
            let p = texel(
                h,
                texture,
                0,
                Origin3d {
                    x: (texture.width() as i32 / 2 + x) as u32,
                    y: texture.height() / 2,
                    z,
                },
            );
            decode_half(u16::from_le_bytes([p[0], p[1]]))
        };
        let face = std::array::from_fn::<_, 6, _>(|i| probe(i as u32, 0));
        let dx = (texture.width() as f32 * 0.058).round() as i32;
        let env = h.samples()[2][0];
        (
            center_hdr(h, "light buffer"),
            env,
            face,
            [probe(2, -dx), probe(2, dx)],
        )
    };
    let full = read(&mut h, &s);
    s.celestial.sun_direction_disk = [0., 0., -1.];
    let new = read(&mut h, &s);
    println!("full/new camera, GGX +Y, 6 probe faces and terminator: {full:?} / {new:?}");
    assert!(full.0 > new.0 + 1.85 && full.1 > new.1 + 1.85 && full.2[2] > new.2[2] + 1.85);
    for face in [0, 1, 3, 4, 5] {
        assert_eq!(full.2[face], new.2[face]);
    }
    s.celestial.sun_direction_disk = [1., 0., 0.];
    let quarter = read(&mut h, &s);
    s.celestial.sun_direction_disk = [-1., 0., 0.];
    let waning = read(&mut h, &s);
    println!(
        "opposite quarter edge pairs: {:?} / {:?}",
        quarter.3, waning.3
    );
    assert!((quarter.3[0] - quarter.3[1]) * (waning.3[0] - waning.3[1]) < -0.3);
    // Tiny physical-time changes must not schedule a new GGX convolution or
    // evict existing rolling captures; a seek must invalidate both.
    let prev = h.r.resources.sky_plan;
    let before = s.celestial.moon_radius_rad;
    s.celestial.moon_radius_rad = before + 0.000001;
    let next = crate::passes::env_spec::SkyPlan::for_frame(&s, &h.r.resources, 75);
    assert_ne!(prev.key, next.key);
    assert_eq!(
        (prev.env_key, prev.probe_key),
        (next.env_key, next.probe_key)
    );
    s.celestial.discontinuity += 1;
    let cut = crate::passes::env_spec::SkyPlan::for_frame(&s, &h.r.resources, 76);
    assert_ne!(prev.probe_key, cut.probe_key);
    assert_ne!(prev.env_key, cut.env_key);
}

#[test]
#[ignore = "requires hardware Vulkan"]
fn time_of_day_ambient_cube_preserves_history_until_seek() {
    let mut h = Harness::new();
    let mut s = snap_with(
        std::sync::Arc::new(MeshLibrary::procedural()),
        MeshId::CUBE,
        Mat4::IDENTITY,
    );
    s.indirect_enabled = false;
    s.ssrtgi.proxy_fallback = true;
    s.ssrtgi.ambient_cube = true;
    s.celestial.automatic = true;
    s.sun = Some(crate::snapshot::DirectionalSnapshot {
        dir_to_light: Vec3::Y,
        color: Vec3::ONE,
        intensity: 1.,
        sun_size: 0.02,
    });
    let mut epoch = |s: &RenderSnapshot| {
        let commands = h.record(s);
        h.q.submit(commands);
        h.d.poll(PollType::wait_indefinitely()).unwrap();
        h.r.resources.rt.ambient_cube.header[0]
    };
    let initial = epoch(&s);
    assert_ne!(initial, 0);
    s.sun.as_mut().unwrap().dir_to_light = Vec3::new(0.0001, 1., 0.).normalize();
    assert_eq!(
        epoch(&s),
        initial,
        "a smooth tick must retain the probe table"
    );
    s.sun.as_mut().unwrap().dir_to_light = Vec3::X;
    let evening = epoch(&s);
    assert_ne!(evening, initial, "converged probes must follow the day");
    s.celestial.discontinuity += 1;
    assert_ne!(epoch(&s), evening, "seek must invalidate irradiance");
}

#[test]
#[ignore = "requires hardware Vulkan"]
fn time_of_day_override_below_horizon_skips_shadow_march() {
    let mut h = Harness::new();
    let mut s = snap_with(
        std::sync::Arc::new(MeshLibrary::procedural()),
        MeshId::CUBE,
        Mat4::IDENTITY,
    );
    s.sun = Some(crate::snapshot::DirectionalSnapshot {
        dir_to_light: -Vec3::Y,
        color: Vec3::ONE,
        intensity: 1.,
        sun_size: 0.02,
    });
    for automatic in [false, true] {
        s.celestial.automatic = automatic;
        let commands = h.record(&s);
        h.q.submit(commands);
        h.d.poll(PollType::wait_indefinitely()).unwrap();
        let report = h.r.take_frame_report().unwrap();
        let march = report
            .stages
            .iter()
            .flat_map(|stage| &stage.sub_passes)
            .any(|name| name.starts_with("shadow march"));
        assert_eq!(march, !automatic);
    }
}

#[path = "planar_publication_gpu.rs"]
mod planar_publication_gpu;
#[path = "planar_capture_p0.rs"]
mod planar_capture_p0;

#[path = "ssr_distance_geometry_gpu.rs"]
mod ssr_distance_geometry_gpu;
