// Native renderer stages appended *only* to an engine-owned Glass template.
// Group 2 must agree with resources::hybrid_kbuffer::material_layout.
@group(2) @binding(0) var<storage, read_write> graphon_hybrid_counts: array<atomic<u32>>;
@group(2) @binding(1) var<storage, read_write> graphon_hybrid_slots: array<atomic<u32>>;
@group(2) @binding(2) var<uniform> graphon_hybrid_draw: vec4u; // primitive base, width, draw index, K
@group(2) @binding(3) var<uniform> graphon_hybrid_rank: vec4u;

const GRAPHON_HYBRID_HEADER_WORDS: u32 = 4u;

fn graphon_hybrid_pixel(pos: vec4f) -> u32 {
    return u32(pos.y) * graphon_hybrid_draw.y + u32(pos.x);
}

fn graphon_hybrid_key(pos: vec4f, primitive: u32) -> vec2u {
    return vec2u(bitcast<u32>(pos.z), graphon_hybrid_draw.x + primitive);
}

@fragment
fn fs_hybrid_gather(in: GlassVsOut, @builtin(primitive_index) primitive: u32) {
    // Late depth tests do not undo storage writes. Match stock glass's strict LESS explicitly.
    if (!(in.pos.z < textureLoad(g_depth, vec2i(in.pos.xy), 0))) { return; }
    let pixel = graphon_hybrid_pixel(in.pos);
    let k = graphon_hybrid_draw.w;
    // Do not run screen-dependent material discard yet: its input must be the previous
    // resolved depth layer, not the opaque scene. Extra candidates can only force Sorted.
    let slot = atomicAdd(&graphon_hybrid_counts[GRAPHON_HYBRID_HEADER_WORDS + pixel], 1u);
    if (slot < k) {
        graphon_slot_write(pixel, slot, k, graphon_hybrid_rank.z, graphon_hybrid_key(in.pos, primitive));
    }
}

fn graphon_hybrid_selected(pos: vec4f, primitive: u32) -> bool {
    let pixel = graphon_hybrid_pixel(pos);
    let k = graphon_hybrid_draw.w;
    let rank = graphon_hybrid_rank.x;
    let count = atomicLoad(&graphon_hybrid_counts[GRAPHON_HYBRID_HEADER_WORDS + pixel]);
    // Logical ranks remain right-aligned (nearest always K-1), but physical valid
    // records are a dense prefix. Unused and stale slots are never read.
    if (count > k || rank >= k || k - rank > count) { return false; }
    return all(graphon_slot_read(pixel, rank - (k - count), k, graphon_hybrid_rank.z) == graphon_hybrid_key(pos, primitive));
}

struct GraphonHybridOutput {
    @location(0) color: vec4f,
    @location(1) motion: vec4f,
};

fn graphon_hybrid_output(in: GlassVsOut, shaded: vec4f) -> GraphonHybridOutput {
    return GraphonHybridOutput(shaded, glass_motion_value(in, clamp(shaded.a, 0.0, 1.0)));
}

// The built-in glass shader uses explicit LOD/load only.
@fragment
fn fs_hybrid_stock(in: GlassVsOut, @builtin(front_facing) ff: bool,
                   @builtin(primitive_index) primitive: u32) -> GraphonHybridOutput {
    if (!graphon_hybrid_selected(in.pos, primitive)) { discard; }
    return graphon_hybrid_output(in, shade_glass(in, ff));
}

// A generated material may use ddx/ddy or implicit LOD. Evaluate with the same active
// quad as the original shader; a non-uniform layer test before shading is not equivalent.
@fragment
fn fs_hybrid_graph(in: GlassVsOut, @builtin(front_facing) ff: bool,
                   @builtin(primitive_index) primitive: u32) -> GraphonHybridOutput {
    let shaded = shade_glass(in, ff);
    if (!graphon_hybrid_selected(in.pos, primitive)) { discard; }
    return graphon_hybrid_output(in, shaded);
}

// GRAPHON_OPTIONAL_VERTEX_GATE
// Separate optional shader module: these vertex bindings never constrain the
// baseline Hybrid or original Sorted/OIT pipeline on lower-limit devices.
@group(2) @binding(4) var<uniform> graphon_hybrid_schedule: array<vec4u, 9>;
@group(2) @binding(5) var<storage, read> graphon_hybrid_source_args: array<u32>;

fn graphon_hybrid_draw_visible(ii: u32) -> bool {
    let bank = graphon_hybrid_rank.y;
    let draw = graphon_hybrid_draw.z;
    return graphon_hybrid_schedule[bank].y != 0u && ii < graphon_hybrid_source_args[draw * 5u + 1u];
}

fn graphon_hybrid_hidden_vertex() -> GlassVsOut {
    var out: GlassVsOut;
    out.pos = vec4f(2.0, 2.0, 0.0, 1.0);
    return out;
}

@vertex
fn vs_gate_rigid(in: VsIn, @builtin(instance_index) ii: u32, @builtin(vertex_index) vi: u32) -> GlassVsOut {
    if !graphon_hybrid_draw_visible(ii) { return graphon_hybrid_hidden_vertex(); }
    return glass_vertex(in, ii, vi, in.pos);
}
