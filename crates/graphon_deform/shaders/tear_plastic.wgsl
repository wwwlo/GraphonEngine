// ============================================================================
// Tiny-NeDO v3 Live Cloth Tearing & Elastoplastic Yield.
//
// Upstream: wrong-nebula/tinyNeDO d191873e9884e951caafde9fc64914d63d9a00c0
// Apache-2.0. Modified for GraphonEngine:
//   * explicit element-deactivation vs dynamic-vertex-split modes
//   * progressive edge weakening before fracture
//   * edge fracture events and bounded GPU event queue
//   * time-scaled plastic/weakening rates for fixed-step/substep invariance
// ============================================================================

struct TearParams {
    num_faces: u32,
    num_hinges: u32,
    num_edges: u32,
    mode: u32, // 0 = element deactivation, 1 = dynamic vertex split
    enable_tear: u32,
    enable_plastic: u32,
    max_events: u32,
    streaming_structural_events: u32,
    yield_thresh: f32,
    yield_rate: f32,
    tear_thresh: f32,
    min_dm_scale: f32,
    weakening_start: f32,
    weakening_rate: f32,
    min_strength: f32,
    dt: f32,
};

@group(0) @binding(0) var<uniform> tp: TearParams;
@group(0) @binding(1) var<storage, read> pos_curr: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read_write> faces: array<vec4<u32>>;
@group(0) @binding(3) var<storage, read_write> face_dm_area: array<vec4<f32>>;
@group(0) @binding(4) var<storage, read_write> face_area: array<f32>;
@group(0) @binding(5) var<storage, read> hinges: array<vec4<u32>>;
@group(0) @binding(6) var<storage, read_write> hinge_weight: array<f32>;

// Per-edge topology:
// edge_meta = [v0, v1, incident_face0, incident_face1] (u32::MAX for boundary face1)
// edge_data = [rest_length, accumulated_damage, current_effective_strength, undamaged_hinge_weight]
// edge_aux  = [hinge_index_or_u32_MAX, fracture_state]
@group(0) @binding(7) var<storage, read> edge_meta: array<vec4<u32>>;
@group(0) @binding(8) var<storage, read_write> edge_data: array<vec4<f32>>;
@group(0) @binding(9) var<storage, read_write> edge_aux: array<vec2<u32>>;

// Damage event buffer. Header: count, overflow, generation, reserved.
// Each event is 8 u32 words:
// kind, index, a, b, payload0, payload1, payload2, payload3.
@group(0) @binding(10) var<storage, read_write> damage_events: array<atomic<u32>>;
@group(0) @binding(11) var<storage, read_write> live_edges: array<vec2<u32>>;

const EVENT_FACE_DISABLED: u32 = 1u;
const EVENT_EDGE_BROKEN: u32 = 2u;
const EVENT_HINGE_DISABLED: u32 = 3u;
const EVENT_PLASTIC_UPDATE: u32 = 4u;
const INVALID_INDEX: u32 = 0xffffffffu;
const EVENT_HEADER_WORDS: u32 = 4u;
const EVENT_WORDS: u32 = 8u;

fn emit_event(
    kind: u32,
    index: u32,
    a: u32,
    b: u32,
    payload: vec4<u32>,
) {
    // Streaming runtime snapshots plastic state only on structural change.
    // Avoid unbounded plastic notifications in the persistent event stream.
    if (tp.streaming_structural_events != 0u && kind == EVENT_PLASTIC_UPDATE) {
        return;
    }
    let slot = atomicAdd(&damage_events[0], 1u);
    if (slot >= tp.max_events) {
        atomicStore(&damage_events[1], 1u);
        return;
    }
    let base = EVENT_HEADER_WORDS + slot * EVENT_WORDS;
    atomicStore(&damage_events[base + 0u], kind);
    atomicStore(&damage_events[base + 1u], index);
    atomicStore(&damage_events[base + 2u], a);
    atomicStore(&damage_events[base + 3u], b);
    atomicStore(&damage_events[base + 4u], payload.x);
    atomicStore(&damage_events[base + 5u], payload.y);
    atomicStore(&damage_events[base + 6u], payload.z);
    atomicStore(&damage_events[base + 7u], payload.w);
}

fn disable_face(fi: u32) {
    if (fi == INVALID_INDEX || fi >= tp.num_faces) { return; }
    if (face_area[fi] > 0.0) {
        face_area[fi] = 0.0;
        faces[fi].w = 1u;
        let f = faces[fi];
        emit_event(
            EVENT_FACE_DISABLED,
            fi,
            f.x,
            f.y,
            vec4<u32>(f.z, 0u, 0u, 0u)
        );
    }
}

@compute @workgroup_size(64)
fn cloth_plastic_and_tear(@builtin(global_invocation_id) gid: vec3<u32>) {
    let fi = gid.x;
    if (fi >= tp.num_faces) { return; }
    let area = face_area[fi];
    if (area <= 0.0) { return; }

    let f = faces[fi];
    let x0 = pos_curr[f.x].xyz;
    let a = pos_curr[f.y].xyz - x0;
    let b = pos_curr[f.z].xyz - x0;
    let dm = face_dm_area[fi];
    let f0 = a * dm.x + b * dm.y;
    let f1 = a * dm.z + b * dm.w;
    let max_stretch = max(length(f0), length(f1));

    // Upstream element-deactivation behavior is kept as a distinct mode.
    // DynamicVertexSplit deliberately leaves the triangles alive: the CPU
    // topology pass duplicates vertices along the broken edge instead.
    if (
        tp.mode == 0u
        && tp.enable_tear != 0u
        && max_stretch > tp.tear_thresh
    ) {
        disable_face(fi);
        return;
    }

    // Elastoplastic yield. GraphonEngine interprets yield_rate as 1/second,
    // making the residual deformation independent of configured substeps.
    if (tp.enable_plastic != 0u && max_stretch > tp.yield_thresh) {
        let excess = max_stretch - tp.yield_thresh;
        let relax = 1.0 / (1.0 + tp.yield_rate * excess * tp.dt);
        let dm_next = dm * relax;
        if (
            length(dm_next.xy) > tp.min_dm_scale
            && length(dm_next.zw) > tp.min_dm_scale
        ) {
            face_dm_area[fi] = dm_next;
            emit_event(
                EVENT_PLASTIC_UPDATE,
                fi,
                f.x,
                f.y,
                vec4<u32>(
                    bitcast<u32>(dm_next.x),
                    bitcast<u32>(dm_next.y),
                    bitcast<u32>(dm_next.z),
                    bitcast<u32>(dm_next.w)
                )
            );
        }
    }
}

// Progressive edge weakening and fracture. Only interior edges are structural
// tear candidates; boundary edges already have no material on the other side.
@compute @workgroup_size(64)
fn cloth_damage_edges(@builtin(global_invocation_id) gid: vec3<u32>) {
    let ei = gid.x;
    if (tp.enable_tear == 0u || ei >= tp.num_edges) { return; }

    let metadata = edge_meta[ei];
    if (metadata.w == INVALID_INDEX) { return; }
    var aux = edge_aux[ei];
    if (aux.y != 0u) { return; }

    var data = edge_data[ei];
    let rest_length = max(data.x, 1.0e-7);
    let current_length =
        length(pos_curr[metadata.y].xyz - pos_curr[metadata.x].xyz);
    let stretch = current_length / rest_length;

    if (stretch > tp.weakening_start) {
        let excess = stretch - tp.weakening_start;
        data.y = clamp(
            data.y + excess * tp.weakening_rate * tp.dt,
            0.0,
            1.0
        );
    }

    // Damage lowers the fracture threshold but never below min_strength.
    let effective_threshold = max(
        tp.min_strength,
        tp.tear_thresh * (1.0 - 0.65 * data.y)
    );
    data.z = effective_threshold;
    edge_data[ei] = data;

    // Progressive physical weakening before fracture. data.w stores the
    // undamaged hinge weight generated with the topology. Use min so a hinge
    // independently failed by cloth_tear_hinges can never be resurrected.
    if (aux.x != INVALID_INDEX && aux.x < tp.num_hinges && data.w > 0.0) {
        let weakened_weight = data.w * max(1.0 - 0.85 * data.y, 0.0);
        hinge_weight[aux.x] = min(hinge_weight[aux.x], weakened_weight);
    }

    if (stretch <= effective_threshold && data.y < 1.0) { return; }

    aux.y = 1u;
    edge_aux[ei] = aux;
    // Remove the fractured segment from subsequent EE broadphase passes.
    // CPU topology keeps its own copy until a safe DynamicVertexSplit rebuild.
    live_edges[ei] = vec2<u32>(INVALID_INDEX, INVALID_INDEX);

    if (aux.x != INVALID_INDEX && aux.x < tp.num_hinges) {
        if (hinge_weight[aux.x] > 0.0) {
            hinge_weight[aux.x] = 0.0;
            emit_event(
                EVENT_HINGE_DISABLED,
                aux.x,
                metadata.x,
                metadata.y,
                vec4<u32>(ei, 0u, 0u, 0u)
            );
        }
    }

    // ElementDeactivation face removal is handled by cloth_plastic_and_tear,
    // where exactly one invocation owns each face. Avoid cross-edge write races.

    emit_event(
        EVENT_EDGE_BROKEN,
        ei,
        metadata.x,
        metadata.y,
        vec4<u32>(
            bitcast<u32>(data.y),
            bitcast<u32>(stretch),
            bitcast<u32>(effective_threshold),
            tp.mode
        )
    );
}

// Upstream hinge failure criterion is retained for bending-only failure that
// may occur before an edge reaches its axial fracture threshold.
@compute @workgroup_size(64)
fn cloth_tear_hinges(@builtin(global_invocation_id) gid: vec3<u32>) {
    let hi = gid.x;
    if (tp.enable_tear == 0u || hi >= tp.num_hinges) { return; }
    if (hinge_weight[hi] <= 0.0) { return; }

    let h = hinges[hi];
    let e_len = length(pos_curr[h.w].xyz - pos_curr[h.z].xyz);
    let opp_len = length(pos_curr[h.y].xyz - pos_curr[h.x].xyz);
    if (opp_len > e_len * 2.8) {
        hinge_weight[hi] = 0.0;
        emit_event(
            EVENT_HINGE_DISABLED,
            hi,
            h.z,
            h.w,
            vec4<u32>(
                bitcast<u32>(opp_len),
                bitcast<u32>(e_len),
                0u,
                0u
            )
        );
    }
}
