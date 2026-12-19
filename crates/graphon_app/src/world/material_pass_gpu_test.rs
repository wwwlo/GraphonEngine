//! Actual (serialized .gmat + extracted draw list) producer -> Free Graph consumer.
use super::World;
use crate::graphon_material::*;
use graphon_render::shader_graph::SgNodeKind;
use wgpu::*;

#[test]
#[ignore = "real hardware: .gmat MSAA/depth pass and scheduled Free Graph"]
fn material_target_samples_full_frame_gpu() {
    const MAT: u64 = 47112;
    const SHADER: u64 = 47113;
    let mut world = World::from_scene(&crate::scene::SceneData::demo());
    let mut writer = graphon_render::ShaderGraph::new_material_pass("typed writer", 1, false);
    let SgNodeKind::MaterialPassOutput { outputs, .. } = &mut writer.nodes[0].kind else {
        unreachable!()
    };
    outputs[0].default = "vec4f(0.6,0.0,0.0,1.0)".into();
    world.shader_graphs.insert(SHADER, writer);
    let mut mat = GraphonMaterial::new("typed framebuffer");
    let named = |s: &str| MaterialPassTarget::Custom {
        custom: s.to_string(),
    };
    for (name, format) in [
        ("mscolor", MaterialPassFormat::Rgba8Unorm),
        ("msdepth", MaterialPassFormat::Depth32Float),
    ] {
        mat.targets.push(MaterialPassTargetSpec {
            name: name.into(),
            format,
            scale: 1.0,
            sample_count: 4,
        });
    }
    let mut write = GraphonMaterialPass::new("capture");
    write.phase = MaterialPassPhase::PreLighting;
    write.execution = MaterialPassExecution::Fullscreen;
    write.shader = Some(crate::scene::GesRef {
        uid: SHADER,
        path: "typed-writer.gsg".into(),
    });
    write.color.push(MaterialPassColorTarget {
        target: named("mscolor"),
        load: MaterialPassLoad::Clear,
        store: MaterialPassStore::Store,
        blend: MaterialPassBlend::Replace,
        write: Default::default(),
        clear: Some([0., 0., 0., 0.]),
    });
    write.depth = Some(MaterialPassDepth {
        target: Some(named("msdepth")),
        compare: MaterialPassCompare::Always,
        write: false,
        output: false,
        load: MaterialPassLoad::Clear,
        store: MaterialPassStore::Store,
        clear: 0.25,
        stencil: None,
    });
    mat.passes.push(write);
    world.materials.insert(
        MAT,
        GraphonMaterial::from_gmat_str(&mat.to_gmat_string().unwrap()).unwrap(),
    );
    for object in &mut world.instances {
        object.instance.material_asset = MAT;
        for sub in object.instance.surface_mats.values_mut() {
            sub.material_asset = MAT;
        }
    }
    let source = r#"
@group(1) @binding(0) var col: texture_multisampled_2d<f32>;
@group(1) @binding(1) var dep: texture_depth_multisampled_2d;
@group(1) @binding(2) var chain_out: texture_storage_2d<rgba8unorm, write>;
@compute @workgroup_size(8,8,1) fn cs_main(@builtin(global_invocation_id) id:vec3u){
    let xy=vec2i(id.xy); let sample=i32(id.x%4u);
    let color=textureLoad(col,xy,sample).r; let depth=textureLoad(dep,xy,sample);
    textureStore(chain_out,xy,vec4f(color,depth,1.0,1.0));
}"#;
    let (mut reader, fns) =
        graphon_render::shader_graph_universal::wgsl_to_free_graph(source, "read typed target")
            .unwrap();
    for (name, target) in [("col", "mscolor"), ("dep", "msdepth")] {
        reader
            .resources
            .iter_mut()
            .find(|r| r.name == name)
            .unwrap()
            .texture = format!("target:{MAT}:{target}");
    }
    world.free_compute = vec![graphon_render::snapshot::FreeGraphSnapshot { graph: reader, fns }];
    let snapshot = world.extract(1.0, 50.0, 0.1, 80.0);
    let p = &snapshot
        .material_pipelines
        .iter()
        .find(|p| p.uid == MAT)
        .unwrap()
        .passes[0];
    assert!(p.error.is_none(), "{:?}", p.error);
    assert_eq!(p.layout.samples.count(), 4);
    let a = pollster::block_on(Instance::default().request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(a.get_info().device_type, DeviceType::Cpu);
    eprintln!("material target hardware_gpu=true {:?}", a.get_info());
    let (d, q) = pollster::block_on(a.request_device(&DeviceDescriptor {
        required_limits: graphon_gfx::desktop_limits(&a),
        ..Default::default()
    }))
    .unwrap();
    let fmt = TextureFormat::Bgra8UnormSrgb;
    let dst = d.create_texture(&TextureDescriptor {
        label: None,
        size: Extent3d {
            width: 64,
            height: 64,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: fmt,
        usage: TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = dst.create_view(&Default::default());
    let mut renderer = graphon_render::Renderer::new(&d, fmt, (64, 64), 1.0);
    let commands = renderer.render(&d, &q, &snapshot, &view, (64, 64), false);
    q.submit([commands]);
    let (out, format, size) = renderer.readback_source("ssao").unwrap();
    assert_eq!((format, size), (TextureFormat::Rgba8Unorm, (64, 64)));
    let buffer = d.create_buffer(&BufferDescriptor {
        label: None,
        size: 64 * 256,
        usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut enc = d.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        out.as_image_copy(),
        TexelCopyBufferInfo {
            buffer: &buffer,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: Some(64),
            },
        },
        out.size(),
    );
    q.submit([enc.finish()]);
    let slice = buffer.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(MapMode::Read, move |r| tx.send(r).unwrap());
    d.poll(PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    {
        let bytes = slice.get_mapped_range().unwrap();
        for (i, px) in bytes.chunks_exact(4).enumerate() {
            assert!(
                px[0].abs_diff(153) <= 1 && px[1].abs_diff(64) <= 1 && px[2] == 255,
                "pixel {i}: {px:?}"
            );
        }
    }
    buffer.unmap();
    eprintln!(
        "material writer -> Free Compute: 4096 pixels, samples 0..3, color 153/255, depth 0.25"
    );
}
