//! Device readback at the public frame boundary; fixtures use only stock Shader Graph nodes.
use super::pt_scene_tests::snap_with;
use crate::{
    debug_view::DebugView,
    mesh::{MeshId, MeshLibrary},
    shader_graph::{SgEdge, SgKind, SgNode, SgNodeKind as K, ShaderGraph},
    snapshot::{RenderSnapshot, SgFrameGraph},
    Renderer,
};
use glam::{Mat4, Vec3};
use wgpu::*;

type Size = (u32, u32);
const SIZE: Size = (96, 64);
const DISPLAY: TextureFormat = TextureFormat::Rgba8UnormSrgb;

struct Gpu {
    d: Device,
    q: Queue,
}
impl Gpu {
    fn new() -> Self {
        let inst = Instance::new(InstanceDescriptor {
            backends: Backends::VULKAN,
            ..InstanceDescriptor::new_without_display_handle()
        });
        let ad = pollster::block_on(inst.request_adapter(&RequestAdapterOptions {
            power_preference: PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .expect("hardware Vulkan adapter");
        let info = ad.get_info();
        assert_ne!(info.device_type, DeviceType::Cpu);
        println!(
            "post fixture adapter={} driver={} backend={:?}",
            info.name, info.driver_info, info.backend
        );
        let (d, q) = pollster::block_on(ad.request_device(&DeviceDescriptor {
            required_limits: graphon_gfx::desktop_limits(&ad),
            ..Default::default()
        }))
        .unwrap();
        Self { d, q }
    }

    fn image(&self, tex: &Texture) -> Image {
        let pixel = tex.format().block_copy_size(None).unwrap() as usize;
        let row = tex.width() as usize * pixel;
        let pitch =
            (row as u32).div_ceil(COPY_BYTES_PER_ROW_ALIGNMENT) * COPY_BYTES_PER_ROW_ALIGNMENT;
        let staging = self.d.create_buffer(&BufferDescriptor {
            label: Some("post chain oracle staging"),
            size: u64::from(pitch) * u64::from(tex.height()),
            usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut enc = self.d.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            tex.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &staging,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(pitch),
                    rows_per_image: None,
                },
            },
            tex.size(),
        );
        self.q.submit([enc.finish()]);
        let (send, recv) = std::sync::mpsc::channel();
        staging
            .slice(..)
            .map_async(MapMode::Read, move |r| send.send(r).unwrap());
        self.d.poll(PollType::wait_indefinitely()).unwrap();
        recv.recv().unwrap().unwrap();
        let data = staging
            .slice(..)
            .get_mapped_range()
            .unwrap()
            .chunks_exact(pitch as usize)
            .flat_map(|r| r[..row].iter().copied())
            .collect();
        Image {
            format: tex.format(),
            size: (tex.width(), tex.height()),
            pixel,
            data,
        }
    }
}

struct Image {
    format: TextureFormat,
    size: Size,
    pixel: usize,
    data: Vec<u8>,
}
impl Image {
    fn diff(&self, other: &Self) -> usize {
        assert_eq!(
            (self.format, self.size, self.pixel),
            (other.format, other.size, other.pixel)
        );
        self.data
            .chunks_exact(self.pixel)
            .zip(other.data.chunks_exact(other.pixel))
            .filter(|(a, b)| a != b)
            .count()
    }
}

struct Run {
    r: Renderer,
    display: Texture,
}
impl Run {
    fn target(g: &Gpu, size: Size) -> Texture {
        g.d.create_texture(&TextureDescriptor {
            label: Some("post chain display"),
            size: Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: DISPLAY,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            view_formats: &[],
        })
    }
    fn new(g: &Gpu, size: Size) -> Self {
        Self {
            r: Renderer::new(&g.d, DISPLAY, size, 1.),
            display: Self::target(g, size),
        }
    }
    fn frame(&mut self, g: &Gpu, s: &RenderSnapshot, split: bool) -> usize {
        let size = (self.display.width(), self.display.height());
        let target = self.display.create_view(&Default::default());
        let commands = if split {
            self.r
                .render_batched_split(&g.d, &g.q, s, &target, size, false)
                .into_command_buffers()
        } else {
            vec![self.r.render(&g.d, &g.q, s, &target, size, false)]
        };
        let count = commands.len();
        g.q.submit(commands);
        g.d.poll(PollType::wait_indefinitely()).unwrap();
        count
    }
    fn rt(&self, g: &Gpu, label: &str) -> Image {
        g.image(
            &self
                .r
                .readback_source(label)
                .unwrap_or_else(|| panic!("missing readback: {label}"))
                .0,
        )
    }
}

fn snapshot() -> RenderSnapshot {
    let mut s = snap_with(
        std::sync::Arc::new(MeshLibrary::procedural()),
        MeshId::CUBE,
        Mat4::from_scale_rotation_translation(
            Vec3::splat(0.7),
            glam::Quat::IDENTITY,
            Vec3::new(0.0, 0.0, 0.5),
        ),
    );
    s.ambient_sky = Vec3::new(0.4, 0.8, 0.3);
    s.ambient_ground = Vec3::new(0.15, 0.1, 0.5);
    s.shadows_enabled = false;
    s.ssr_enabled = false;
    s.gi_enabled = false;
    s.env_spec_enabled = false;
    s.indirect_enabled = false;
    s.cas_enabled = false;
    s.taa_enabled = true;
    s.post.bloom_intensity = 0.;
    s.post.dof_max_coc = 0.;
    s.post.auto_exposure = 0.;
    s.post.dlaa_strength = 0.;
    s.post.smaa_threshold = 0.;
    s
}

fn graph(uid: u64, kind: K) -> SgFrameGraph {
    let mut graph = ShaderGraph::new_surface("post chain witness");
    graph.kind = SgKind::Post;
    graph.nodes[0].kind = K::PostOutput;
    graph.nodes.push(SgNode::new(2, [0.; 2], kind));
    graph.edges.push(SgEdge {
        from_node: 2,
        from_port: 0,
        to_node: 1,
        to_port: 0,
    });
    let (params_page, _, params_key) =
        crate::shader_graph::params_page(&graph, &mut |_| None, &Default::default());
    SgFrameGraph {
        uid,
        graph,
        params_page,
        params_storage_rows: None,
        params_key,
        statics: Default::default(),
        identity_hash: uid,
        code: None,
    }
}
fn tint() -> SgFrameGraph {
    graph(
        701,
        K::ConstantColor {
            value: [2., 0.125, 0.5],
        },
    )
}

#[test]
#[ignore = "requires hardware Vulkan adapter"]
fn post_chain_history_and_display_gpu() {
    let g = Gpu::new();
    let mut clean = Run::new(&g, SIZE);
    let mut fx = Run::new(&g, SIZE);
    let mut s = snapshot();
    let mut invalid = tint();
    invalid.uid = 709;
    invalid.identity_hash = 709;
    invalid.graph.nodes[0].kind = K::SkyOutput;
    // Split and serial use the same frame cadence. Compare both actual history banks,
    // including the one consumed as the next frame's temporal input (not a clamped display).
    for (i, (graphs, dof)) in [
        (vec![], false),
        (vec![tint()], false),
        (vec![tint(), graph(702, K::SceneColor)], true),
        (
            vec![
                tint(),
                invalid.clone(),
                graph(702, K::SceneColor),
                graph(703, K::SceneColor),
            ],
            false,
        ),
        (vec![invalid], true),
        (vec![], false),
        (vec![tint()], true),
        (vec![], false),
        // Enter strict two-frame dither, keep it through both parities, return to TAA.
        (vec![tint()], true),
        (vec![tint()], false),
        (vec![], false),
        (vec![], false),
    ]
    .into_iter()
    .enumerate()
    {
        s.post_graphs.clear();
        s.post.dof_max_coc = 0.;
        let strict = (8..11).contains(&i);
        s.shadows.dithering.complementary_alpha = strict;
        s.shadows.dithering.camera_two_frame = strict;
        let split = i % 2 == 0;
        let reference_cbs = clean.frame(&g, &s, split);
        let valid = graphs.iter().filter(|v| v.uid != 709).count();
        s.post_graphs = graphs;
        s.post.dof_max_coc = if dof { 1. } else { 0. };
        s.post.dof_focus_dist = 0.;
        s.post.dof_radius = 8.;
        s.post.dof_range = 0.01;
        let actual_cbs = fx.frame(&g, &s, split);
        assert_eq!(fx.r.resources.rt.dither_camera.is_some(), strict);
        let report = fx.r.take_frame_report().unwrap();
        let draws = report
            .stages
            .iter()
            .flat_map(|stage| &stage.sub_passes)
            .filter(|name| name.starts_with("shader post "))
            .count();
        assert_eq!(draws, valid, "only the valid graph variants must execute");
        let a = clean.rt(&g, "taa a").diff(&fx.rt(&g, "taa a"));
        let b = clean.rt(&g, "taa b").diff(&fx.rt(&g, "taa b"));
        let display = g.image(&clean.display).diff(&g.image(&fx.display));
        println!("frame={i} valid={valid} dof={dof} history_diff=[{a},{b}] display_diff={display} cb={reference_cbs}/{actual_cbs}");
        assert_eq!(
            [a, b],
            [0, 0],
            "post-processing modified temporal history, frame {i}"
        );
        if valid > 0 || dof {
            assert!(display > 0, "effect did not reach display: invalid witness");
        } else if !dof {
            assert_eq!(display, 0, "post-disabled frame retained effects");
        }
        if split {
            assert!(actual_cbs > 1, "segmented path unexpectedly fell back");
        }
    }
}
fn checker() -> SgFrameGraph {
    let mut g = graph(712, K::Checkerboard);
    g.graph
        .nodes
        .push(SgNode::new(3, [0.; 2], K::ConstantVec2 { value: [8., 8.] }));
    g.graph.edges.push(SgEdge {
        from_node: 3,
        from_port: 0,
        to_node: 2,
        to_port: 3,
    });
    (g.params_page, _, g.params_key) =
        crate::shader_graph::params_page(&g.graph, &mut |_| None, &Default::default());
    g
}

#[test]
#[ignore = "requires hardware Vulkan adapter"]
fn post_chain_filter_order_and_hdr_taps_gpu() {
    use crate::snapshot::{PostEffect::*, PostEffectOrder};
    let g = Gpu::new();
    let mut early = Run::new(&g, SIZE);
    let mut late = Run::new(&g, SIZE);
    let mut s = snapshot();
    // Move one effect at a time across the graph; no unrelated tap can mask a routing error.
    for effect in [DepthOfField, Bloom, Exposure, LensFlares] {
        s.post_graphs = vec![if effect == DepthOfField {
            checker()
        } else {
            tint()
        }];
        s.post.dof_max_coc = if effect == DepthOfField { 1. } else { 0. };
        s.post.dof_focus_dist = 0.;
        s.post.dof_radius = 8.;
        s.post.dof_range = 0.01;
        s.post.bloom_intensity = if effect == Bloom { 1. } else { 0. };
        s.post.bloom_threshold = 0.25;
        s.post.bloom_knee = 0.1;
        s.post.anamorphic_intensity = if effect == LensFlares { 1. } else { 0. };
        s.post.auto_exposure = if effect == Exposure { 1. } else { 0. };
        s.post.exposure_key = 0.3;
        s.post.exposure_min = 0.01;
        s.post.exposure_max = 8.;
        s.post.adapt_speed_up = 1e6;
        s.post.adapt_speed_down = 1e6;
        s.post.order = PostEffectOrder::from_effects([effect, ShaderGraphs]);
        early.frame(&g, &s, true);
        s.post.order = PostEffectOrder::from_effects([ShaderGraphs, effect]);
        late.frame(&g, &s, true);
        let history_a = early.rt(&g, "taa a").diff(&late.rt(&g, "taa a"));
        let history_b = early.rt(&g, "taa b").diff(&late.rt(&g, "taa b"));
        let display = g.image(&early.display).diff(&g.image(&late.display));
        println!("move {effect:?} across graphs: display_diff={display} history_diff=[{history_a},{history_b}]");
        assert_eq!([history_a, history_b], [0, 0]);
        assert!(display > 0, "{effect:?} order did not reach actual display");
        if let Some(label) = match effect {
            Bloom => Some("bloom d0"),
            LensFlares => Some("lens flares"),
            _ => None,
        } {
            let tap = early.rt(&g, label).diff(&late.rt(&g, label));
            println!("physical tap {label}: {tap} changed");
            assert!(tap > 0, "tap sampled wrong HDR");
        }
    }
}

#[test]
#[ignore = "requires hardware Vulkan adapter"]
fn post_chain_sky_scene_switch_resize_and_debug_gpu() {
    let g = Gpu::new();
    let mut clean = Run::new(&g, SIZE);
    let mut fx = Run::new(&g, SIZE);
    let mut s = snapshot();
    s.sky_source = crate::snapshot::SkySource::Graph(Some(graph(
        714,
        K::ConstantColor {
            value: [0.5, 0.25, 1.],
        },
    )));
    for i in 0..6 {
        if i == 1 {
            s.sky_source = crate::snapshot::SkySource::Graph(Some(graph(715, K::SceneColor)));
        }
        let sky = s.sky_source.graph_mut().unwrap();
        sky.graph.kind = SgKind::Sky;
        sky.graph.nodes[0].kind = K::SkyOutput;
        if i == 2 {
            s.scene_serial += 1;
        }
        if i == 3 {
            for run in [&mut clean, &mut fx] {
                run.display = Run::target(&g, (72, 48));
            }
        }
        s.debug_view = match i {
            4 => DebugView::WorldPos,
            5 => DebugView::PathTrace,
            _ => DebugView::Final,
        };
        s.post_graphs.clear();
        clean.frame(&g, &s, i % 2 == 1);
        s.post_graphs = vec![tint()];
        fx.frame(&g, &s, i % 2 == 1);
        let bake = g.image(clean.r.resources.sky_bake_tex.as_ref().unwrap());
        let actual = g.image(fx.r.resources.sky_bake_tex.as_ref().unwrap());
        let different = bake.diff(&actual);
        let lit = bake
            .data
            .chunks_exact(8)
            .filter(|v| v[..6].iter().any(|b| *b != 0))
            .count();
        let a = clean.rt(&g, "taa a").diff(&fx.rt(&g, "taa a"));
        let b = clean.rt(&g, "taa b").diff(&fx.rt(&g, "taa b"));
        println!(
            "sky frame={i} debug={:?} different={different} nonblack={lit} history_diff=[{a},{b}]",
            s.debug_view
        );
        assert_eq!(different, 0, "sky sampled processed color");
        assert_eq!([a, b], [0, 0]);
        if i <= 1 {
            assert!(lit > 0, "sky fixture must distinguish history from black");
        }
        if i == 2 {
            assert_eq!(
                lit, 0,
                "first frame of new scene must not sample previous scene"
            );
        }
        if i >= 3 {
            assert_eq!(clean.rt(&g, "taa a").size, (72, 48));
        }
        if i >= 4 {
            assert_eq!(
                g.image(&clean.display).diff(&g.image(&fx.display)),
                0,
                "post chain changed diagnostic display"
            );
        }
    }
}

/// With no override this exercises a real on/off/on transition. The same test,
/// launched in a separate process with GRAPHON_SG_SKIP set to one of the tap
/// passes, poisons that exact GPU allocation and verifies the composite ignores it.
#[test]
#[ignore = "requires hardware Vulkan adapter"]
fn post_chain_disabled_taps_are_neutral_gpu() {
    let skip = std::env::var("GRAPHON_SG_SKIP").unwrap_or_default();
    assert!(matches!(
        skip.as_str(),
        "" | "bloom_down" | "bloom_up" | "lens_flares" | "exposure"
    ));
    let g = Gpu::new();
    let mut baseline = Run::new(&g, SIZE);
    let mut fx = Run::new(&g, SIZE);
    let mut s = snapshot();
    s.post_graphs = vec![tint()];
    s.post.bloom_threshold = 0.25;
    s.post.bloom_knee = 0.1;
    s.post.exposure_key = 0.3;
    s.post.exposure_min = 0.01;
    s.post.exposure_max = 8.;
    s.post.adapt_speed_up = 1e6;
    s.post.adapt_speed_down = 1e6;
    for (frame, on) in [true, false, true, false].into_iter().enumerate() {
        let bloom = skip.starts_with("bloom");
        if frame == 3 && bloom {
            s.debug_view = DebugView::Bloom;
        }
        s.post.anamorphic_intensity = 0.;
        s.post.bloom_intensity = 0.;
        s.post.auto_exposure = 0.;
        baseline.frame(&g, &s, true);
        if !skip.is_empty() {
            let rt = &fx.r.resources.rt;
            let mut enc = g.d.create_command_encoder(&Default::default());
            for view in rt.bloom_down.iter().chain(&rt.bloom_up).chain([&rt.flares]) {
                let _p = enc.begin_render_pass(&RenderPassDescriptor {
                    label: Some("sentinel: stale HDR tap"),
                    color_attachments: &[Some(RenderPassColorAttachment {
                        view,
                        resolve_target: None,
                        ops: Operations {
                            load: LoadOp::Clear(Color {
                                r: 4.,
                                g: 1.,
                                b: 2.,
                                a: 1.,
                            }),
                            store: StoreOp::Store,
                        },
                        depth_slice: None,
                    })],
                    ..Default::default()
                });
            }
            g.q.submit([enc.finish()]);
            g.q.write_buffer(&fx.r.resources.exposure_buffer, 0, &8.0f32.to_le_bytes());
        }
        let enabled = if on { 1. } else { 0. };
        if bloom {
            s.post.bloom_intensity = enabled;
        } else if skip == "exposure" {
            s.post.auto_exposure = enabled;
        } else {
            s.post.anamorphic_intensity = enabled;
        }
        fx.frame(&g, &s, true);
        let diff = g.image(&baseline.display).diff(&g.image(&fx.display));
        println!(
            "tap={skip:?} frame={frame} on={on} view={:?} difference={diff}",
            s.debug_view
        );
        if skip.is_empty() && on {
            assert!(diff > 0, "enabled flare witness ineffective");
        } else {
            assert_eq!(diff, 0, "disabled or skipped tap leaked a previous value");
        }
    }
}

#[test]
#[ignore = "requires hardware Vulkan adapter"]
fn post_chain_across_parallel_encoder_boundary_gpu() {
    // Configure the diagnostic backend in a child test process, never by
    // changing the process-wide environment of a concurrently running Rust test.
    if std::env::var("GRAPHON_POST_QA_PARALLEL").as_deref() != Ok("1") {
        let status=std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact","stage::tests::post_chain_acceptance::post_chain_across_parallel_encoder_boundary_gpu",
                "--ignored","--nocapture","--test-threads=1"])
            .env("GRAPHON_POST_QA_PARALLEL","1").env("GRAPHON_ENCODE_THREADS","5")
            .env("GRAPHON_PARALLEL_ENCODE","1").env_remove("GRAPHON_SG_SKIP").status().unwrap();
        assert!(status.success());
        return;
    }
    use crate::snapshot::{PostEffect::*, PostEffectOrder};
    let names = crate::default_stages();
    let first = names.iter().position(|v| v.name == "shader_post").unwrap();
    let last = names.iter().position(|v| v.name == "lens_flares").unwrap();
    let ranges = crate::stage::partition_stages(names.len(), 5);
    assert!(
        ranges.iter().any(|r| first < r.end && r.end <= last),
        "no boundary inside post chain: {ranges:?}"
    );
    let g = Gpu::new();
    let mut serial = Run::new(&g, SIZE);
    let mut parallel = Run::new(&g, SIZE);
    let mut s = snapshot();
    s.capture_frame_execution = true;
    s.post_graphs = vec![checker()];
    s.post.dof_max_coc = 1.;
    s.post.dof_focus_dist = 0.;
    s.post.dof_radius = 8.;
    s.post.dof_range = 0.01;
    s.post.bloom_intensity = 1.;
    s.post.bloom_threshold = 0.25;
    s.post.anamorphic_intensity = 1.;
    s.post.order =
        PostEffectOrder::from_effects([ShaderGraphs, Exposure, LensFlares, Bloom, DepthOfField]);
    for i in 0..3 {
        serial.frame(&g, &s, false);
        let view = parallel.display.create_view(&Default::default());
        let commands = parallel
            .r
            .render_batched(&g.d, &g.q, &s, &view, SIZE, false);
        let count = commands.len();
        assert!(count >= 5);
        g.q.submit(commands);
        g.d.poll(PollType::wait_indefinitely()).unwrap();
        let stats = parallel.r.encode_breakdown();
        assert!(stats.encode_parallel);
        assert_eq!(stats.encode_ranges, 5);
        let sr = serial.r.take_frame_report().unwrap();
        let pr = parallel.r.take_frame_report().unwrap();
        assert_eq!(pr.post_effect_order, s.post.order);
        // The profiler keeps stable stage IDs while the capture must reflect actual
        // encoded HDR slots, including a reorder across a command-buffer boundary.
        let post_execution = |report: &crate::render_graph::FrameReport| {
            report.execution.segments.iter().flat_map(|segment| &segment.visits)
                .filter(|visit| (first..=last).contains(&visit.stage))
                .map(|visit| visit.name)
                .collect::<Vec<_>>()
        };
        let observed = [
            "shader_post", "exposure", "lens_flares", "bloom_down", "bloom_up", "dof",
        ];
        assert_eq!(post_execution(&sr), observed);
        assert_eq!(post_execution(&pr), observed);
        assert_eq!(sr.execution.segments.len(), 1);
        assert_eq!(pr.execution.segments.len(), 5);

        for id in first..=last {
            let a = &sr.stages[id];
            let b = &pr.stages[id];
            assert_eq!(
                (a.ran, &a.skip, &a.sub_passes),
                (b.ran, &b.skip, &b.sub_passes),
                "wrong report ID {}",
                names[id].name
            );
        }
        let diff = g.image(&serial.display).diff(&g.image(&parallel.display));
        println!("parallel frame={i} hdr_slots={first}..={last} ranges={ranges:?} command_buffers={count} display_diff={diff}");
        assert_eq!(diff, 0);
        for label in ["taa a", "taa b", "bloom d0", "lens flares"] {
            assert_eq!(
                serial.rt(&g, label).diff(&parallel.rt(&g, label)),
                0,
                "parallel {label}"
            );
        }
    }
}

#[path = "global_post_stack_acceptance.rs"]
mod global_post_stack_acceptance;

#[path = "advanced_post_acceptance.rs"]
mod advanced_post_acceptance;

#[path = "advanced_lut_acceptance.rs"]
mod advanced_lut_acceptance;

#[path = "motion_scene_acceptance.rs"]
mod motion_scene_acceptance;

#[path = "lens_post_acceptance.rs"]
mod lens_post_acceptance;

// Uses the same public-frame Vulkan harness.
#[path = "planar_shadow_acceptance.rs"]
mod planar_shadow_acceptance;
