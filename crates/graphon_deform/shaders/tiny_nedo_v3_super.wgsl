// ============================================================================
// Tiny-NeDO v3 — Level-2 Ultra-Coarse Super-Cluster V-Cycle Extension (WGSL)
// ============================================================================
// Slots cleanly between `nedo_coarse1` and `nedo_coarse2`, reading offsets
// 11272..13383 from `tiny_nedo_v3_w32.{f16,f32}.bin` (+4.2 KB FP16!).
// Works identically on BOTH `shader-f16` (is_f16 = 1, `unpack2x16float`) and
// portable `f32` (is_f16 = 0, `bitcast<f32>`) devices with <= 6 storage buffers.
// ============================================================================

const W: u32 = 32u;
const WG_SIZE: u32 = 64u;
const POOL_SCALE: f32 = 4096.0;
const OFF_WS1_W: u32 = 11272u;
const OFF_WS2_W: u32 = 12328u;

struct SuperParams {
    num_clusters: u32,
    num_supers: u32,
    is_f16: u32,
    _pad0: u32,
};

@group(0) @binding(0) var<uniform> sp: SuperParams;
@group(0) @binding(1) var<storage, read> weights_u32: array<vec2<u32>>;
@group(0) @binding(2) var<storage, read> super_id: array<u32>;         // [C1] -> super index in [0, C2)
@group(0) @binding(3) var<storage, read> super_inv_size: array<f32>;   // [C2]
@group(0) @binding(4) var<storage, read> super_row_ptr: array<u32>;    // [C2 + 1]
@group(0) @binding(5) var<storage, read> super_neighbors: array<u32>;

@group(1) @binding(0) var<storage, read_write> coarse_h: array<f32>;         // [C1 * 32]
@group(1) @binding(1) var<storage, read_write> super_acc: array<atomic<i32>>;// [C2 * 32]
@group(1) @binding(2) var<storage, read_write> super_h: array<f32>;          // [C2 * 32]
@group(1) @binding(3) var<storage, read_write> super_out: array<f32>;        // [C2 * 32]

// Four adjacent channels: FP16 loads/unpacks two words once; FP32 uses four words.
fn super_weight4(idx: u32) -> vec4<f32> {
    if (sp.is_f16 != 0u) {
        let packed = weights_u32[idx / 4u];
        return vec4<f32>(unpack2x16float(packed.x), unpack2x16float(packed.y));
    }
    let lo = weights_u32[idx / 2u];
    let hi = weights_u32[idx / 2u + 1u];
    return bitcast<vec4<f32>>(vec4<u32>(lo, hi));
}

fn super_silu4(v: vec4<f32>) -> vec4<f32> {
    return v / (vec4<f32>(1.0) + exp(-clamp(v, vec4<f32>(-20.0), vec4<f32>(20.0))));
}


@compute @workgroup_size(64)
fn super_clear(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i < sp.num_supers * W) {
        atomicStore(&super_acc[i], 0);
    }
}

@compute @workgroup_size(64)
fn super_restrict(@builtin(global_invocation_id) gid: vec3<u32>) {
    let c = gid.x;
    if (c >= sp.num_clusters) { return; }
    let sid = super_id[c];
    let cb = c * W;
    let sb = sid * W;
    for (var o: u32 = 0u; o < W; o++) {
        atomicAdd(&super_acc[sb + o], i32(round(coarse_h[cb + o] * POOL_SCALE)));
    }
}

var<workgroup> wg_super1_msg: array<vec4<f32>, 64>;

// Eight lanes per cluster; each lane gathers and produces four channels.
// All lanes participate in barriers, including partial workgroups.
@compute @workgroup_size(64)
fn super_hop1(
    @builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(workgroup_id) wid: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
) {
    let tid = lid.x;
    let tile = tid / 8u;
    let lane = tid % 8u;
    let o = lane * 4u;
    for (var first = wid.x * 8u; first < sp.num_supers; first += groups.x * 8u) {
        let c = first + tile;
        let active_cluster = c < sp.num_supers;
        var msg = vec4<f32>(0.0);
        if (active_cluster) {
            let start = super_row_ptr[c];
            let end = super_row_ptr[c + 1u];
            let inv_deg = 1.0 / f32(max(end - start, 1u));
            for (var e = start; e < end; e++) {
                let nb = super_neighbors[e];
                let b = nb * W + o;
                msg += vec4<f32>(f32(atomicLoad(&super_acc[b])), f32(atomicLoad(&super_acc[b + 1u])), f32(atomicLoad(&super_acc[b + 2u])), f32(atomicLoad(&super_acc[b + 3u]))) * (super_inv_size[nb] / POOL_SCALE);
            }
            msg *= inv_deg;
        }
        wg_super1_msg[tid] = msg;
        workgroupBarrier();

        if (active_cluster) {
            var acc = super_weight4(OFF_WS1_W + 1024u + o);
            for (var k = 0u; k < 8u; k++) {
                let x = wg_super1_msg[tile * 8u + k];
                let r = OFF_WS1_W + k * 128u + o;
                acc += x.x * super_weight4(r);
                acc += x.y * super_weight4(r + 32u);
                acc += x.z * super_weight4(r + 64u);
                acc += x.w * super_weight4(r + 96u);
            }
            acc = super_silu4(acc);
            let b = c * W + o;
            super_h[b] = acc.x;
            super_h[b + 1u] = acc.y;
            super_h[b + 2u] = acc.z;
            super_h[b + 3u] = acc.w;
        }
        // Only needed when a dispatch is capped by the device dimension limit.
        workgroupBarrier();
    }
}


var<workgroup> wg_super2_msg: array<vec4<f32>, 64>;

// Eight lanes per cluster; each lane gathers and produces four channels.
// All lanes participate in barriers, including partial workgroups.
@compute @workgroup_size(64)
fn super_hop2(
    @builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(workgroup_id) wid: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
) {
    let tid = lid.x;
    let tile = tid / 8u;
    let lane = tid % 8u;
    let o = lane * 4u;
    for (var first = wid.x * 8u; first < sp.num_supers; first += groups.x * 8u) {
        let c = first + tile;
        let active_cluster = c < sp.num_supers;
        var msg = vec4<f32>(0.0);
        if (active_cluster) {
            let start = super_row_ptr[c];
            let end = super_row_ptr[c + 1u];
            let inv_deg = 1.0 / f32(max(end - start, 1u));
            for (var e = start; e < end; e++) {
                let nb = super_neighbors[e];
                let b = nb * W + o;
                msg += vec4<f32>(super_h[b], super_h[b + 1u], super_h[b + 2u], super_h[b + 3u]);
            }
            msg *= inv_deg;
        }
        wg_super2_msg[tid] = msg;
        workgroupBarrier();

        if (active_cluster) {
            var acc = super_weight4(OFF_WS2_W + 1024u + o);
            for (var k = 0u; k < 8u; k++) {
                let x = wg_super2_msg[tile * 8u + k];
                let r = OFF_WS2_W + k * 128u + o;
                acc += x.x * super_weight4(r);
                acc += x.y * super_weight4(r + 32u);
                acc += x.z * super_weight4(r + 64u);
                acc += x.w * super_weight4(r + 96u);
            }

            let b = c * W + o;
            super_out[b] = acc.x;
            super_out[b + 1u] = acc.y;
            super_out[b + 2u] = acc.z;
            super_out[b + 3u] = acc.w;
        }
        // Only needed when a dispatch is capped by the device dimension limit.
        workgroupBarrier();
    }
}


@compute @workgroup_size(64)
fn super_prolong(@builtin(global_invocation_id) gid: vec3<u32>) {
    let c = gid.x;
    if (c >= sp.num_clusters) { return; }
    let cb = c * W;
    let sb = super_id[c] * W;
    for (var o: u32 = 0u; o < W; o++) {
        coarse_h[cb + o] += super_out[sb + o];
    }
}
