from pathlib import Path
import re
R="crates/graphon_render/src/"
A="crates/graphon_app/src/"
def edit(path,fn):
 p=Path(path);s=p.read_text(encoding="utf-8");t=fn(s);assert t!=s,path;p.write_text(t,encoding="utf-8")
def rep(s,a,b):
 assert a in s,a
 return s.replace(a,b,1)
def E(p,a,b):edit(p,lambda s:rep(s,a,b))
# Identity belongs to the extract snapshot, not serialized scene material.
#E(R+"snapshot.rs","pub struct DecalSnapshot {\n","pub struct DecalSnapshot {\n    /// Stable scene entity ID; zero denotes an anonymous transient projector.\n    pub id: u64,\n")
for p in [R+"passes/decals.rs",A+"scene/author.rs",A+"world.rs"]:
 edit(p,lambda s:re.sub(r'(DecalSnapshot \{\n)(\s*)shader: 0,',r'\1\2id: 0,\n\2shader: 0,',s))
E(A+"world/extract.rs","                        let mut snap = d.snapshot.clone();","                        let mut snap = d.snapshot.clone();\n                        snap.id = d.id;")
E(R+"stage/renderer_service.rs","    pub(crate) prev_models: std::collections::HashMap<u64, Mat4>,","    pub(crate) prev_models: std::collections::HashMap<u64, Mat4>,\n    /// Visible projectors in the last encoded frame, independent of sort order.\n    pub(crate) prev_decal_models: std::collections::HashMap<u64, Mat4>,")
E(R+"stage/renderer_service.rs","            prev_models: std::collections::HashMap::new(),","            prev_models: std::collections::HashMap::new(),\n            prev_decal_models: std::collections::HashMap::new(),")
E(R+"stage/renderer_service.rs","        self.prev_view_proj = Some(view_proj);","""        self.prev_decal_models.clear();
        self.prev_decal_models.extend(snapshot.decals.iter()
            .take(crate::snapshot::MAX_DECALS)
            .filter(|d| d.id != 0 && d.alpha > 0.0 && d.blend != 0)
            .map(|d| (d.id, d.model)));
        self.prev_view_proj = Some(view_proj);""")
# Zero matrix sentinel: no valid previous transform or static projector.
E(R+"passes/decals.rs","/// A stable page table shared by shader dispatch and buffer upload.",'''/// Preserve receiving geometry velocity unless a known projector moved.
pub(crate) fn previous_decal_model(
    d: &DecalSnapshot,
    previous: &std::collections::HashMap<u64, Mat4>,
    history_valid: bool,
) -> Mat4 {
    if history_valid && d.id != 0 {
        if let Some(model) = previous.get(&d.id).filter(|m| m.is_finite() && **m != d.model) {
            return *model;
        }
    }
    Mat4::ZERO
}

/// A stable page table shared by shader dispatch and buffer upload.''')
E(R+"resources/layout.rs","pub const DECAL_RECORD_SIZE: u64 = 176;","pub const DECAL_RECORD_SIZE: u64 = 240;")
E(R+"resources/layout.rs","/// Декаль (50a): model + inv_model + color_alpha + params + layers.","/// Декаль: model + inv_model + color_alpha + params + layers + prev_model.")
E(R+"stage/renderer_prepare.rs","            let record_words = crate::snapshot::MAX_DECALS * 44;","            let record_words = crate::snapshot::MAX_DECALS * (resources::DECAL_RECORD_SIZE as usize / 4);")
E(R+"stage/renderer_prepare.rs","                data.push(f32::from_bits(decal.blend));","""                data.push(f32::from_bits(decal.blend));
                let prev = crate::passes::decals::previous_decal_model(
                    decal, &self.prev_decal_models, self.prev_view_proj.is_some());
                data.extend_from_slice(&prev.to_cols_array());""")
# Read/write velocity via copy, preserve source attachment contents outside covered fragments.
E(R+"resources/render_targets.rs","    pub decal_copies: [(Texture, TextureView); 4],","    pub decal_copies: [(Texture, TextureView); 5],")
E(R+"resources/render_targets.rs","let decal_copies = [0, 1, 2, 3].map","let decal_copies = [0, 1, 2, 3, 4].map")
E(R+"resources/render_targets.rs","                    TextureFormat::R32Uint\n                } else {\n                    gbuf_formats[i]","                    TextureFormat::R32Uint\n                } else if i == 4 {\n                    gbuffer_spec::VELOCITY_FORMAT\n                } else {\n                    gbuf_formats[i]")
E(R+"resources/render_targets.rs","    pub velocity: TextureView,","    pub velocity: TextureView,\n    pub velocity_tex: Texture,")
E(R+"resources/render_targets.rs",'        let velocity = make("velocity", gbuffer_spec::VELOCITY_FORMAT);','''        let (velocity_tex, velocity) = rt_texture(
            device, "velocity", gbuffer_spec::VELOCITY_FORMAT, internal, TextureUsages::COPY_SRC,
        );
        readback_cell.borrow_mut().push(("velocity".into(), velocity_tex.clone(), gbuffer_spec::VELOCITY_FORMAT, internal));''')
E(R+"resources/render_targets.rs","            velocity,\n            mask,","            velocity,\n            velocity_tex,\n            mask,")
E(R+"resources/bgl_specs.rs","        uint_tex_entry(5),\n    ]\n}\n/// \`bgl fog scatter\`","""        uint_tex_entry(5),
        BindGroupLayoutEntry {
            binding: 6,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
    ]
}
/// \`bgl fog scatter\`""".replace("\\\`","\`"))
E(R+"resources/bgl_specs.rs",'("bgl_decal", 6)','("bgl_decal", 7)')
E(R+"resources/groups.rs","                    resource: tex(&rt.decal_copies[3].1),\n                },","""                    resource: tex(&rt.decal_copies[3].1),
                },
                BindGroupEntry {
                    binding: 6,
                    resource: tex(&rt.decal_copies[4].1),
                },""")
E(R+"passes/decals.rs","let copies: [(&wgpu::Texture, &wgpu::Texture); 4]","let copies: [(&wgpu::Texture, &wgpu::Texture); 5]")
E(R+"passes/decals.rs","        (&rt.mask_tex, &rt.decal_copies[3].0),","        (&rt.mask_tex, &rt.decal_copies[3].0),\n        (&rt.velocity_tex, &rt.decal_copies[4].0),")
E(R+"resources/decal_graph.rs","                    format: gbuffer_spec::VELOCITY_FORMAT,\n                    blend: None,\n                    write_mask: ColorWrites::empty(),","                    format: gbuffer_spec::VELOCITY_FORMAT,\n                    blend: None,\n                    write_mask: ColorWrites::ALL,")
# Shader host: finite differences of the actual graph sample coordinates.
def shader(s):
 s=rep(s,"    layers: vec4u,\n}","    layers: vec4u,\n    prev_model: mat4x4f,\n}")
 s=rep(s,"@group(1) @binding(5) var mask_copy: texture_2d<u32>;","@group(1) @binding(5) var mask_copy: texture_2d<u32>;\n@group(1) @binding(6) var velocity_copy: texture_2d<f32>;")
 a=s.index("// Tile iteration is divergent:")
 b=s.index("//%DECAL_GRAPH_FUNCTIONS%",a)
 s=s[:a]+'''// A divergent graph cannot use native implicit derivatives. Replay its
// inputs one screen pixel along X/Y to measure the actual transformed UVs.
// Replay samples use the projector footprint; the final samples use the
// measured coordinates. Match both call site and execution index (branches).
const DECAL_REPLAY_CAP: u32 = 64u;
struct DecalReplayUv { site_x: u32, site_y: u32, uv_x: vec2f, uv_y: vec2f, }
var<private> decal_replay: array<DecalReplayUv, DECAL_REPLAY_CAP>;
var<private> decal_phase: u32;
var<private> decal_cursor: u32;
var<private> decal_count_x: u32;
var<private> decal_count_y: u32;
var<private> decal_fallback_dx: vec2f;
var<private> decal_fallback_dy: vec2f;

fn decal_sample(site: u32, tex: texture_2d_array<f32>, smp: sampler,
                uv: vec2f, layer: i32) -> vec4f {
    let slot = decal_cursor;
    decal_cursor += 1u;
    var dx = decal_fallback_dx;
    var dy = decal_fallback_dy;
    if (slot < DECAL_REPLAY_CAP) {
        if (decal_phase == 0u) {
            decal_replay[slot].site_x = site;
            decal_replay[slot].uv_x = uv;
        } else if (decal_phase == 1u) {
            decal_replay[slot].site_y = site;
            decal_replay[slot].uv_y = uv;
        } else {
            if (slot < decal_count_x && decal_replay[slot].site_x == site) {
                dx = decal_replay[slot].uv_x - uv;
            }
            if (slot < decal_count_y && decal_replay[slot].site_y == site) {
                dy = decal_replay[slot].uv_y - uv;
            }
        }
    }
    return textureSampleGrad(tex, smp, uv, layer, dx, dy);
}

'''+s[b:]
 s=rep(s,"fn evaluate_decal_graph(id: u32, in: DecalIn, sg_params: SgParams, object: DecalObject)","fn evaluate_decal_graph(id: u32, in: DecalIn, in_x: DecalIn, in_y: DecalIn, sg_params: SgParams, object: DecalObject)")
 s=rep(s,"@location(4) unused4: vec4f,","@location(4) velocity: vec4f,")
 s=rep(s,"    applied: bool,\n}","    applied: bool,\n    velocity: vec2f,\n    receiver_velocity: vec2f,\n}")
 a=s.index("fn apply_decal(")
 s=s[:a]+'''// Same projector-local point in the previous frame, using the exact
// jittered view-projection matrices (NDC current minus previous).
fn decal_motion(decal: Decal, local: vec3f, receiver: vec2f) -> vec2f {
    if (decal.prev_model[3].w == 0.0) { return receiver; }
    let current = frame.view_proj * decal.model * vec4f(local, 1.0);
    let previous = frame.prev_view_proj * decal.prev_model * vec4f(local, 1.0);
    if (current.w <= 1e-6 || previous.w <= 1e-6) { return receiver; }
    return current.xy / current.w - previous.xy / previous.w;
}

struct DecalDerivatives {
    world_dx: vec3f, world_dy: vec3f,
    normal_dx: vec3f, normal_dy: vec3f,
    depth_dx: f32, depth_dy: f32,
}

'''+s[a:]
 s=rep(s,"fn apply_decal(decal: Decal, world: vec3f, world_dx: vec3f, world_dy: vec3f,","fn apply_decal(decal: Decal, world: vec3f, deriv: DecalDerivatives,")
 s=rep(s,"    let uv_dx = (decal.inv_model * vec4f(world_dx, 0.0)).xz;\n    let uv_dy = (decal.inv_model * vec4f(world_dy, 0.0)).xz;","""    let local_dx = (decal.inv_model * vec4f(deriv.world_dx, 0.0)).xyz;
    let local_dy = (decal.inv_model * vec4f(deriv.world_dy, 0.0)).xyz;
    let uv_dx = local_dx.xz;
    let uv_dy = local_dy.xz;""")
 s=rep(s,"            DecalIn(screen_pos, uv, world, local, receiver_normal),\n            decal_frame.pages","""            DecalIn(screen_pos, uv, world, local, receiver_normal),
            DecalIn(screen_pos + vec4f(1.0, 0.0, deriv.depth_dx, 0.0),
                uv + uv_dx, world + deriv.world_dx, local + local_dx, receiver_normal + deriv.normal_dx),
            DecalIn(screen_pos + vec4f(0.0, 1.0, deriv.depth_dy, 0.0),
                uv + uv_dy, world + deriv.world_dy, local + local_dy, receiver_normal + deriv.normal_dy),
            decal_frame.pages""")
 # Source-over on velocity with the same coverage as material contribution.
 s=s.replace("    acc.applied = true;\n    return acc;","    acc.velocity = mix(acc.velocity, decal_motion(decal, local, acc.receiver_velocity), opacity);\n    acc.applied = true;\n    return acc;")
 s=rep(s,"    let world_dx = dpdx(world);\n    let world_dy = dpdy(world);","""    let orig1 = textureLoad(g1_copy, pix, 0);
    let receiver_normal = g1_normal_world(orig1);
    let deriv = DecalDerivatives(dpdx(world), dpdy(world),
        dpdx(receiver_normal), dpdy(receiver_normal), dpdx(depth), dpdy(depth));""")
 s=rep(s,"    let orig1 = textureLoad(g1_copy, pix, 0);\n    let orig2 = textureLoad(g2_copy, pix, 0);\n    let receiver_normal = g1_normal_world(orig1);","    let orig2 = textureLoad(g2_copy, pix, 0);")
 s=rep(s,"    var acc = SurfaceAccum(orig0.rgb, receiver_normal, rough_src, orig2.r, false, false);","""    let receiver_velocity = textureLoad(velocity_copy, pix, 0).xy;
    var acc = SurfaceAccum(orig0.rgb, receiver_normal, rough_src, orig2.r, false, false,
        receiver_velocity, receiver_velocity);""")
 s=rep(s,"decal_frame.records[index], world, world_dx, world_dy, receiver_normal","decal_frame.records[index], world, deriv, receiver_normal")
 s=rep(s,"    out.mask = vec4u(","    out.velocity = vec4f(acc.velocity, 0.0, 1.0);\n    out.mask = vec4u(")
 return s
edit("shaders/decal.wgsl",shader)
# Codegen: only graphs with implicit samples replay; explicit LOD and Grad unchanged.
def codegen(s):
 s=rep(s,'fn decal_graph_{index}(in: DecalIn, sg_params: SgParams, object: DecalObject)', 'fn decal_graph_{index}_body(in: DecalIn, sg_params: SgParams, object: DecalObject)')
 a=s.index("    // Implicit derivatives are not legal in the non-uniform decal loop.")
 b=s.index("\n}\n",a)
 s=s[:a]+'''    // Number call sites so a divergent branch cannot borrow another sample's
    // coordinates during the finite-difference replay. The order and all
    // explicit LOD/Grad operations remain unchanged.
    let mut parts = source.split("textureSample(");
    let mut rewritten = parts.next().unwrap_or_default().to_owned();
    let mut sites = 0u32;
    for part in parts {
        sites += 1;
        rewritten.push_str(&format!("decal_sample({sites}u, "));
        rewritten.push_str(part);
    }
    rewritten.push_str(&format!("fn decal_graph_{index}(in: DecalIn, in_x: DecalIn, in_y: DecalIn, sg_params: SgParams, object: DecalObject) -> DecalGraphSample {{\\\\n"));
    if sites > 0 {
        rewritten.push_str(&format!("decal_fallback_dx = in_x.uv - in.uv;\\\\ndecal_fallback_dy = in_y.uv - in.uv;\\\\ndecal_phase = 0u; decal_cursor = 0u;\\\\nlet replay_x = decal_graph_{index}_body(in_x, sg_params, object);\\\\ndecal_count_x = decal_cursor;\\\\ndecal_phase = 1u; decal_cursor = 0u;\\\\nlet replay_y = decal_graph_{index}_body(in_y, sg_params, object);\\\\ndecal_count_y = decal_cursor;\\\\ndecal_phase = 2u; decal_cursor = 0u;\\\\n"));
    }
    rewritten.push_str(&format!("return decal_graph_{index}_body(in, sg_params, object);\\\\n}}\\\\n"));
    Ok(rewritten)'''.replace(r"\\n",r"\n")+s[b:]
 s=rep(s,"return decal_graph_{index}(in, sg_params, object);","return decal_graph_{index}(in, in_x, in_y, sg_params, object);")
 return s
edit(R+"shader_graph/codegen.rs",codegen)
# Reject history across moving/new decal coverage boundaries (mask bit 0).
E("shaders/taa.wgsl","    let hashed_here = (textureLoad(g_mask, pix, 0).x & MASK_BIT_ALPHA_HASH) != 0u;\n    let hashed_prev = (textureLoad(taa_id_hist, prev_px, 0).x & MASK_BIT_ALPHA_HASH) != 0u;","""    let mask_here = textureLoad(g_mask, pix, 0).x;
    let mask_prev = textureLoad(taa_id_hist, prev_px, 0).x;
    // Decal coverage changed: don't drag old material color beyond its edge.
    if (((mask_here ^ mask_prev) & 1u) != 0u) { return cur; }
    let hashed_here = (mask_here & MASK_BIT_ALPHA_HASH) != 0u;
    let hashed_prev = (mask_prev & MASK_BIT_ALPHA_HASH) != 0u;""")
# Documentation.
E("docs/SHADER_GRAPH.md","Ограничения: нет AO, Emissive, displacement и записи velocity; implicit\ntexture sampling использует LOD 0 (явные LOD/Grad поддерживаются).","""Standard texture sampling использует textureSampleGrad: два дополнительных
вычисления графа со смещёнными на пиксель входами дают градиенты фактических
UV (включая Tiling/Offset). В расходящихся ветвях, после 64 выборок или при
несовпадении вызовов используется градиент проектора; UV, зависящие от
текстурных выборок, имеют приближённые производные. Явные LOD/Grad неизменны.
Графы без Standard-выборок не повторно вычисляются.
Velocity движущихся проекторов смешивается по покрытию; неподвижные и новые
декали наследуют velocity поверхности. Ограничения: нет AO, Emissive,
displacement и отдельных motion vectors для анимированного содержимого графа.""")
E("docs/RENDER_PIPELINE.md","Записи едут одним storage-буфером: 256 записей по 176 Б, далее по\n256-битной маске","Записи едут одним storage-буфером: 256 записей по 240 Б, страницы параметров,\nдалее по 256-битной маске")
E("docs/RENDER_PIPELINE.md","через страницы storage-буфера. Ограничения: velocity, AO и emissive декали\nне пишут; отдельный рендер-проход для графа не создаётся.","""через страницы storage-буфера. Velocity копируется вместе с GBuffer;
движение проектора вычисляется по предыдущей матрице стабильного ID и
смешивается по alpha в порядке декалей. Первый кадр, статичные и вновь
появившиеся декали наследуют velocity принимающей геометрии. TAA отклоняет
историю при изменении бита покрытия декалью. AO и emissive декали не пишут;
отдельный рендер-проход для графа не создаётся.""")
print("motion and gradient replay implemented")
