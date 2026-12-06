from pathlib import Path
R="crates/graphon_render/src/"
A="crates/graphon_app/src/"
def edit(path,fn):
 p=Path(path);s=p.read_text(encoding="utf-8");t=fn(s);assert t!=s,path;p.write_text(t,encoding="utf-8")
def rep(s,a,b):
 assert a in s,a
 return s.replace(a,b,1)
def E(p,a,b):edit(p,lambda s:rep(s,a,b))
E(R+"stage/renderer_prepare.rs","        // Декали (50a): один storage-буфер на весь массив (44 слова = 176 Б","        // Декали: один storage-буфер на весь массив (60 слов = 240 Б")
E(R+"snapshot.rs","при 176 Б на","при 240 Б на")
# Tests on actual graph WGSL for standard texture, parameter transform, explicit modes.
def hosts(s):
 a=s.index("#[test]\nfn decal_domain_storage_layout_matches_wgsl")
 return s[:a]+'''#[test]
fn decal_domain_texture_mip_replay_validates() {
    for mip in [SgMipMode::Standard, SgMipMode::Lod, SgMipMode::Grad] {
        let mut g = ShaderGraph::new_decal("mip");
        g.params.push(SgParam {
            name: "tex".into(), default: SgParamValue::Texture(SgTexture::default()),
            is_static: false, exposed: true, options: None, range: None,
            desc: None, sampler: None, count: None, array_defaults: Vec::new(),
        });
        g.nodes.push(n(2, 0.0, 0.0, SgNodeKind::ParamTexture {
            name: "tex".into(), clamp: false, mip,
        }));
        g.edges.push(e(2, 0, 1, 0));
        let src = fragment_source(template_for(SgKind::Decal).unwrap().0, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        if mip == SgMipMode::Standard {
            assert!(src.contains("decal_sample(1u,"));
            assert!(src.contains("decal_graph_1_body(in_x,"));
            assert!(src.contains("decal_graph_1_body(in_y,"));
        } else {
            assert!(!src.contains("let replay_x ="));
        }
    }
}

'''+s[a:]
edit(R+"shader_graph/tests/hosts.rs",hosts)
def motion_test(s):
 a=s.index("    #[test]\n    fn decal_override_pages_and_variants")
 return s[:a]+'''    #[test]
    fn decal_motion_history_uses_id_not_order_and_rejects_stale_frames() {
        let mut d = decal(Mat4::IDENTITY);
        d.id = 42;
        let old = Mat4::from_translation(Vec3::X);
        let history = [(42, old), (43, Mat4::from_translation(Vec3::Y))].into_iter().collect();
        assert_eq!(previous_decal_model(&d, &history, true), old);
        assert_eq!(previous_decal_model(&d, &history, false), Mat4::ZERO);
        d.model = old;
        assert_eq!(previous_decal_model(&d, &history, true), Mat4::ZERO);
        d.id = 99;
        assert_eq!(previous_decal_model(&d, &history, true), Mat4::ZERO);
        d.id = 0;
        assert_eq!(previous_decal_model(&d, &history, true), Mat4::ZERO);
    }

'''+s[a:]
edit(R+"passes/decals.rs",motion_test)
# Append velocity to readback without disturbing existing channel tests.
E(A+"bin/decal_smoke.rs","size: bytes_per_target * 3,","size: bytes_per_target * 4,")
E(A+"bin/decal_smoke.rs",'["gbuffer0", "gbuffer1", "gbuffer2"].iter()','["gbuffer0", "gbuffer1", "gbuffer2", "velocity"].iter()')
def gpu(s):
 a=s.index("fn main() {")
 s=s[:a]+'''/// Deliberately color-code mip 0 red and every coarser mip blue.
fn check_decal_mip_and_motion(
    device: &wgpu::Device, queue: &wgpu::Queue, renderer: &mut Renderer,
    target_view: &wgpu::TextureView,
) {
    use graphon_render::shader_graph::{
        params_page, SgEdge, SgNode, SgNodeKind, SgParam, SgParamValue, SgTexture, SgMipMode, ShaderGraph,
    };
    use graphon_render::snapshot::{decal_blend, SgFrameGraph};
    use graphon_render::textures::TEXTURE_SIZE;
    let world = World::new();
    let mut snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
    snapshot.taa_enabled = false;
    snapshot.normals_mode = graphon_render::passes::gbuffer::NormalsMode::Rg16Oct;
    let projectors = std::mem::take(&mut snapshot.decals);
    let base = capture_gbuffers(renderer, device, queue, &snapshot, target_view);
    assert!(!projectors.is_empty());

    let mips: Vec<_> = (1..=TEXTURE_SIZE.ilog2()).map(|level| {
        let n = TEXTURE_SIZE >> level;
        (n, n, [0u8, 0, 255, 255].repeat((n*n) as usize))
    }).collect();
    let layer = std::sync::Arc::make_mut(&mut snapshot.textures).push_mips(
        "procedural:decal_mip_test".into(), &[255, 0, 0, 255], 1, 1, &mips);
    let entry = |mip, uid| {
        let mut graph = ShaderGraph::new_decal("mip test");
        graph.params.push(SgParam {
            name: "tex".into(), default: SgParamValue::Texture(SgTexture {
                path: "procedural:decal_mip_test".into(), tiling: [128.0; 2], offset: [0.0; 2],
            }), is_static: false, exposed: true, options: None, range: None,
            desc: None, sampler: None, count: None, array_defaults: Vec::new(),
        });
        graph.nodes.push(SgNode::new(2, [0.0, 0.0], SgNodeKind::ParamTexture {
            name: "tex".into(), clamp: false, mip,
        }));
        graph.edges.push(SgEdge { from_node: 2, from_port: 0, to_node: 1, to_port: 0 });
        let (params_page, _, params_key) = params_page(&graph, &mut |_| Some((layer, false)), &Default::default());
        SgFrameGraph { uid, graph, params_key, params_page, statics: Default::default(), identity_hash: uid, code: None }
    };
    let standard = entry(SgMipMode::Standard, 0xDECA101);
    let lod = entry(SgMipMode::Lod, 0xDECA102);
    let mut projectors = projectors;
    for (i,d) in projectors.iter_mut().enumerate() {
        d.id = 0xDECA200 + i as u64;
        d.color = glam::Vec3::ONE;
        d.alpha = 1.0;
        d.blend = decal_blend::ALBEDO;
        d.shader = lod.uid;
        d.sg_identity_hash = lod.identity_hash;
        d.sg_params_key = lod.params_key;
    }
    snapshot.surface_graphs.extend([lod, standard.clone()]);
    snapshot.decals = projectors;
    let lod0 = capture_gbuffers(renderer, device, queue, &snapshot, target_view);
    for d in &mut snapshot.decals {
        d.shader = standard.uid;
        d.sg_identity_hash = standard.identity_hash;
        d.sg_params_key = standard.params_key;
    }
    let automatic = capture_gbuffers(renderer, device, queue, &snapshot, target_view);
    let stride = WIDTH as usize * HEIGHT as usize * 4;
    let mut red_pixels = 0;
    let mut mip_pixels = 0;
    for i in (0..stride).step_by(4) {
        if lod0[i] > 230 && lod0[i+2] < 25 && base[i].abs_diff(lod0[i]) > 25 {
            red_pixels += 1;
            if automatic[i] < 25 && automatic[i+2] > 230 { mip_pixels += 1; }
        }
    }
    assert!(red_pixels > 100 && mip_pixels * 10 > red_pixels * 9,
        "Expected automatic blue coarser mip, got {mip_pixels}/{red_pixels}");
    println!("decal_mip: OK ({mip_pixels}/{red_pixels} automatic mip pixels)");

    // Stationary and moving projectors on unchanged scene. Translation is in
    // camera-right direction so the expected x component is positive.
    let stationary = capture_gbuffers(renderer, device, queue, &snapshot, target_view);
    assert_eq!(&stationary[3*stride..], &automatic[3*stride..], "static velocity changed");
    let right = snapshot.camera.view.inverse().x_axis.truncate().normalize();
    for d in &mut snapshot.decals {
        d.model = glam::Mat4::from_translation(right * 0.25) * d.model;
        d.inv_model = d.model.inverse();
    }
    let moved = capture_gbuffers(renderer, device, queue, &snapshot, target_view);
    let mut motion_pixels = 0;
    let mut positive_x = 0;
    for i in (3*stride..4*stride).step_by(4) {
        let x = u16::from_le_bytes([moved[i], moved[i+1]]);
        let old = u16::from_le_bytes([stationary[i], stationary[i+1]]);
        // RG16Float x: finite positive and appreciably different from the
        // stationary frame (half 0x1400 ~= 0.001).
        if x != old && (x & 0x7fff) > 0x1400 && (x & 0x7c00) != 0x7c00 {
            motion_pixels += 1;
            if x & 0x8000 == 0 { positive_x += 1; }
        }
    }
    assert!(motion_pixels > 100 && positive_x * 10 > motion_pixels * 9,
        "Expected positive decal velocity: {positive_x}/{motion_pixels}");
    let settled = capture_gbuffers(renderer, device, queue, &snapshot, target_view);
    assert_eq!(&settled[3*stride..], &stationary[3*stride..], "static geometry velocity not restored");
    println!("decal_motion: OK ({positive_x}/{motion_pixels} moving pixels)");
}

'''+s[a:]
 return rep(s,"    check_decal_graph(&device, &queue, &mut renderer, &target_view);","    check_decal_graph(&device, &queue, &mut renderer, &target_view);\n    check_decal_mip_and_motion(&device, &queue, &mut renderer, &target_view);")
edit(A+"bin/decal_smoke.rs",gpu)
print("motion/mip tests added")
