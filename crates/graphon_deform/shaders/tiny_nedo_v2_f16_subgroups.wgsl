// ============================================================================
// Tiny-NeDO v2 (2-Level V-Cycle) — `shader-f16` + `subgroups` + Workgroup SRAM
//
// Uses hardware subgroup reductions (`subgroupMax` / `subgroupAdd`) in BOTH
// `nedo_reduce` (2 barriers instead of 12) and `nedo_update` (zero pool-tile
// shared-memory waves -> 13.4 KB total SRAM!), while keeping ALL activations,
// LayerNorms, and dot accumulators in full `f32`.
// ============================================================================
enable f16;
// GraphonEngine: subgroup builtins are enabled by the wgpu device feature.

override FUSE_RESTRICT: bool = false;
override FUSE_PROLONG: bool = false;
override FUSE_SUPER_CLEAR: bool = false;
override FUSE_SUPER_RESTRICT: bool = false;
const W: u32 = 32u;
const HIDDEN: u32 = 64u;
const WG_SIZE: u32 = 64u;
const NORM_EPS: f32 = 1.0e-5;
const TINY_F32: f32 = 1.17549435e-38;
const MIN_LOG_SCALE: f32 = -11.5;
const MAX_LOG_SCALE: f32 = 0.5;
const POOL_SCALE: f32 = 4096.0;

const OFF_W1: u32     = 0u;
const OFF_B1: u32     = 384u;
const OFF_W2: u32     = 416u;
const OFF_B2: u32     = 1440u;
const OFF_GAMMA1: u32 = 1472u;
const OFF_BETA1: u32  = 1504u;
const S3_BASE: u32    = 1536u;
const S3_COUNT: u32   = 6436u;
const OFF_PROJ_W: u32 = 0u;
const OFF_PROJ_B: u32 = 1024u;
const OFF_W3: u32     = 1056u;
const OFF_B3: u32     = 3104u;
const OFF_W4: u32     = 3168u;
const OFF_B4: u32     = 5216u;
const OFF_D1_W: u32   = 5248u;
const OFF_D1_B: u32   = 6272u;
const OFF_D2_W: u32   = 6304u;
const OFF_D2_B: u32   = 6432u;
const OFF_S1_W: u32   = 7972u;
const OFF_S1_B: u32   = 8996u;
const OFF_S2_W: u32   = 9028u;
const OFF_S2_B: u32   = 9156u;
const OFF_WC1_W: u32  = 9160u;
const OFF_WC1_B: u32  = 10184u;
const OFF_WC2_W: u32  = 10216u;
const OFF_WC2_B: u32  = 11240u;

struct NedoUniforms {
    num_verts: u32,
    num_reduce_parts: u32,
    num_clusters: u32,
    _pad0: u32,
};

@group(0) @binding(0) var<uniform> u_nedo: NedoUniforms;
@group(0) @binding(1) var<storage, read> weights: array<vec4<f16>>;
@group(0) @binding(2) var<storage, read> csr_row_ptr: array<u32>;
@group(0) @binding(3) var<storage, read> csr_neighbors: array<u32>;
@group(0) @binding(4) var<storage, read> cluster_id: array<u32>;
@group(0) @binding(5) var<storage, read> cluster_inv_size: array<f32>;
@group(0) @binding(6) var<storage, read> coarse_row_ptr: array<u32>;
@group(0) @binding(7) var<storage, read> coarse_neighbors: array<u32>;
@group(0) @binding(8) var<storage, read> super_id: array<u32>;

@group(1) @binding(0) var<storage, read> grad_in: array<vec4<f32>>;
@group(1) @binding(1) var<storage, read_write> raw_grad: array<vec4<f32>>;
@group(1) @binding(2) var<storage, read> last_grad: array<vec4<f32>>;
@group(1) @binding(3) var<storage, read> last_update: array<vec4<f32>>;
@group(1) @binding(4) var<storage, read_write> log_scale: array<vec4<f32>>;
@group(1) @binding(5) var<storage, read_write> update_out: array<vec4<f32>>;

@group(2) @binding(0) var<storage, read_write> reduce_stats: array<vec4<f32>>;
@group(2) @binding(1) var<storage, read_write> h0_buf: array<f32>;
@group(2) @binding(2) var<storage, read_write> v_buf: array<f32>;
@group(2) @binding(3) var<storage, read_write> dir_buf: array<vec4<f32>>;
@group(2) @binding(4) var<storage, read_write> pool_acc: array<atomic<i32>, 32>;
@group(2) @binding(5) var<storage, read_write> coarse_acc: array<atomic<i32>>;
@group(2) @binding(6) var<storage, read_write> coarse_h: array<f32>;
@group(2) @binding(7) var<storage, read_write> coarse_out: array<f32>;
@group(2) @binding(8) var<storage, read_write> super_acc: array<atomic<i32>>;

fn safe_tanh(x: f32) -> f32 { return tanh(clamp(x, -15.0, 15.0)); }
fn soft_clip(x: f32) -> f32 { return 10.0 * safe_tanh(x * 0.1); }
fn silu(x: f32) -> f32 { return x / (1.0 + exp(-clamp(x, -20.0, 20.0))); }

fn approx_erf(x: f32) -> f32 {
    let s = select(-1.0, 1.0, x >= 0.0);
    let ax = abs(x);
    let t = 1.0 / (1.0 + 0.3275911 * ax);
    let poly = (((((1.061405429 * t - 1.453152027) * t) + 1.421413741) * t - 0.284496736) * t + 0.254829592) * t;
    return s * (1.0 - poly * exp(-ax * ax));
}
fn gelu(x: f32) -> f32 { return 0.5 * x * (1.0 + approx_erf(x * 0.7071067811865476)); }

// Keep the original accumulation order for normalization.
fn nedo_sum4_ordered(s: f32, v: vec4<f32>) -> f32 {
    return (((s + v.x) + v.y) + v.z) + v.w;
}

fn nedo_silu4(v: vec4<f32>) -> vec4<f32> {
    return v / (vec4<f32>(1.0) + exp(-clamp(v, vec4<f32>(-20.0), vec4<f32>(20.0))));
}


fn nedo_weight_scalar(i: u32) -> f16 { return weights[i / 4u][i % 4u]; }
fn encode_weight4(i: u32) -> vec4<f32> { return vec4<f32>(wg_stage1_w[i / 4u]); }
fn update_weight4(i: u32) -> vec4<f32> { return vec4<f32>(wg_s3_w[i / 4u]); }

fn nedo_global_weight4(i: u32) -> vec4<f32> { return vec4<f32>(weights[i / 4u]); }

// STAGE 1: nedo_reduce — Hardware subgroupMax / subgroupAdd (2 barriers total!)
// Supports any subgroup_size >= 4 (up to 16 subgroups per 64-thread workgroup)
var<workgroup> wg_sg_peak: array<f32, 16>;
var<workgroup> wg_sg_free: array<f32, 16>;
var<workgroup> wg_sg_sq: array<f32, 16>;
var<workgroup> wg_block_peak: f32;

@compute @workgroup_size(64)
fn nedo_reduce(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(workgroup_id) wid: vec3<u32>,
    @builtin(subgroup_invocation_id) sg_lane: u32,
    @builtin(subgroup_size) sg_size: u32,
) {
    let i = gid.x;
    let tid = lid.x;
    let sg_id = tid / sg_size;
    let num_sg = (WG_SIZE + sg_size - 1u) / sg_size;

    if (wid.x == 0u && tid < W) {
        atomicStore(&pool_acc[tid], 0);
    }
    let c_total = u_nedo.num_clusters * W;
    let stride = max(u_nedo.num_reduce_parts * WG_SIZE, WG_SIZE);
    for (var ci: u32 = i; ci < c_total; ci += stride) {
        atomicStore(&coarse_acc[ci], 0);
    }
    if (FUSE_SUPER_CLEAR) {
        for (var si = i; si < arrayLength(&super_acc); si += stride) { atomicStore(&super_acc[si], 0); }
    }

    var g = vec3<f32>(0.0);
    var is_free = 0.0;
    if (i < u_nedo.num_verts) {
        let g4 = grad_in[i];
        if (g4.w < 0.5) {
            g = g4.xyz;
            is_free = 1.0;
        }
        raw_grad[i] = vec4<f32>(g, g4.w);
    }

    let ag = abs(g);
    let sg_p = subgroupMax(max(ag.x, max(ag.y, ag.z)));
    let sg_f = subgroupAdd(is_free);
    if (sg_lane == 0u) {
        wg_sg_peak[sg_id] = sg_p;
        wg_sg_free[sg_id] = sg_f;
    }
    workgroupBarrier();

    if (tid == 0u) {
        var bp = 0.0;
        for (var s: u32 = 0u; s < num_sg; s++) { bp = max(bp, wg_sg_peak[s]); }
        wg_block_peak = bp;
    }
    workgroupBarrier();

    let block_peak = wg_block_peak;
    let inv_p = select(1.0, 1.0 / block_peak, block_peak > 0.0);
    let gs = g * inv_p;
    let sg_sq = subgroupAdd(dot(gs, gs));
    if (sg_lane == 0u) {
        wg_sg_sq[sg_id] = sg_sq;
    }
    workgroupBarrier();

    if (tid == 0u) {
        var tot_sq = 0.0;
        var tot_free = 0.0;
        for (var s: u32 = 0u; s < num_sg; s++) {
            tot_sq += wg_sg_sq[s];
            tot_free += wg_sg_free[s];
        }
        reduce_stats[wid.x] = vec4<f32>(block_peak, tot_sq, tot_free, 0.0);
    }
}

// STAGE 2: nedo_encode (3.0 KB f16 SRAM cache)
var<workgroup> wg_stage1_w: array<vec4<f16>, 384>;
var<workgroup> wg_rms: f32;
var<workgroup> wg_encode_features: array<vec4<f32>, 64>;

@compute @workgroup_size(64)
fn nedo_encode(
    @builtin(workgroup_id) wid: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
) {
    let tid = lid.x;

    for (var idx: u32 = tid; idx < 384u; idx += WG_SIZE) {
        wg_stage1_w[idx] = weights[idx];
    }

    if (tid == 0u) {
        var g_peak = 0.0;
        var total_free = 0.0;
        for (var p: u32 = 0u; p < u_nedo.num_reduce_parts; p++) {
            let st = reduce_stats[p];
            g_peak = max(g_peak, st.x);
            total_free += st.z;
        }
        let inv_gp = select(1.0, 1.0 / g_peak, g_peak > 0.0);
        var sq_sum = 0.0;
        for (var p: u32 = 0u; p < u_nedo.num_reduce_parts; p++) {
            let st = reduce_stats[p];
            let r = st.x * inv_gp;
            sq_sum += st.y * (r * r);
        }
        let mean_sq = sq_sum / max(3.0 * total_free, 1.0);
        wg_rms = max(g_peak * sqrt(max(mean_sq, TINY_F32)), TINY_F32);
    }
    workgroupBarrier();


    let tile = tid / 8u;
    let lane = tid % 8u;
    let o = lane * 4u;
    let inv_rms = 1.0 / wg_rms;
    let inv_scale = 1.0 / max(exp(log_scale[0].xyz), vec3<f32>(TINY_F32));

    for (var first = wid.x * 8u; first < u_nedo.num_verts; first += groups.x * 8u) {
        let i = first + tile;
        let active_vertex = i < u_nedo.num_verts;
        var hidden = vec4<f32>(0.0);
        if (active_vertex) {
            let rg = raw_grad[i];
            let is_free = rg.w < 0.5;
            let lg = select(vec3<f32>(0.0), last_grad[i].xyz, is_free);
            let lu = select(vec3<f32>(0.0), last_update[i].xyz, is_free);
            var f: array<f32, 9>;
            f[0] = soft_clip(rg.x * inv_rms); f[1] = soft_clip(rg.y * inv_rms); f[2] = soft_clip(rg.z * inv_rms);
            f[3] = soft_clip(lg.x * inv_rms); f[4] = soft_clip(lg.y * inv_rms); f[5] = soft_clip(lg.z * inv_rms);
            f[6] = soft_clip(lu.x * inv_scale.x); f[7] = soft_clip(lu.y * inv_scale.y); f[8] = soft_clip(lu.z * inv_scale.z);
            var acc = encode_weight4(OFF_B1 + o);
            for (var k = 0u; k < 9u; k++) { acc += f[k] * encode_weight4(OFF_W1 + k * W + o); }
            hidden = nedo_silu4(acc);
        }
        wg_encode_features[tid] = hidden;
        workgroupBarrier();

        var val = vec4<f32>(0.0);
        if (active_vertex) {
            val = encode_weight4(OFF_B2 + o);
            for (var k = 0u; k < 8u; k++) {
                let x = wg_encode_features[tile * 8u + k];
                let row = OFF_W2 + k * 128u + o;
                val += x.x * encode_weight4(row);
                val += x.y * encode_weight4(row + 32u);
                val += x.z * encode_weight4(row + 64u);
                val += x.w * encode_weight4(row + 96u);
            }
        }
        workgroupBarrier();
        wg_encode_features[tid] = val;
        workgroupBarrier();

        if (active_vertex) {
            var mean = 0.0;
            for (var k = 0u; k < 8u; k++) { mean = nedo_sum4_ordered(mean, wg_encode_features[tile * 8u + k]); }
            mean *= (1.0 / 32.0);
            var var_sum = 0.0;
            for (var k = 0u; k < 8u; k++) {
                let d = wg_encode_features[tile * 8u + k] - vec4<f32>(mean);
                var_sum = nedo_sum4_ordered(var_sum, d*d);
            }
            let inv_std = inverseSqrt(var_sum * (1.0 / 32.0) + NORM_EPS);
            let normalized = (val - vec4<f32>(mean)) * inv_std * encode_weight4(OFF_GAMMA1 + o) + encode_weight4(OFF_BETA1 + o);
            let base = i * W + o;
            for (var c = 0u; c < 4u; c++) {
                h0_buf[base + c] = val[c];
                v_buf[base + c] = normalized[c];
                if (FUSE_RESTRICT) { atomicAdd(&coarse_acc[cluster_id[i] * W + o + c], i32(round(normalized[c] * POOL_SCALE))); }
            }
        }
        workgroupBarrier();
    }
}


// STAGE 2b: nedo_restrict
@compute @workgroup_size(64)
fn nedo_restrict(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= u_nedo.num_verts) { return; }
    let cid = cluster_id[i];
    let v_base = i * W;
    let c_base = cid * W;
    for (var o: u32 = 0u; o < W; o++) {
        atomicAdd(&coarse_acc[c_base + o], i32(round(v_buf[v_base + o] * POOL_SCALE)));
    }
}

// STAGE 2c: cooperative coarse hop 1
var<workgroup> wg_coarse1_msg: array<vec4<f32>, 64>;

// Eight lanes per cluster; each lane gathers and produces four channels.
// All lanes participate in barriers, including partial workgroups.
@compute @workgroup_size(64)
fn nedo_coarse1(
    @builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(workgroup_id) wid: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
) {
    let tid = lid.x;
    let tile = tid / 8u;
    let lane = tid % 8u;
    let o = lane * 4u;
    for (var first = wid.x * 8u; first < u_nedo.num_clusters; first += groups.x * 8u) {
        let c = first + tile;
        let active_cluster = c < u_nedo.num_clusters;
        var msg = vec4<f32>(0.0);
        if (active_cluster) {
            let start = coarse_row_ptr[c];
            let end = coarse_row_ptr[c + 1u];
            let inv_deg = 1.0 / f32(max(end - start, 1u));
            for (var e = start; e < end; e++) {
                let nb = coarse_neighbors[e];
                let b = nb * W + o;
                msg += vec4<f32>(f32(atomicLoad(&coarse_acc[b])), f32(atomicLoad(&coarse_acc[b + 1u])), f32(atomicLoad(&coarse_acc[b + 2u])), f32(atomicLoad(&coarse_acc[b + 3u]))) * (cluster_inv_size[nb] / POOL_SCALE);
            }
            msg *= inv_deg;
        }
        wg_coarse1_msg[tid] = msg;
        workgroupBarrier();

        if (active_cluster) {
            var acc = nedo_global_weight4(OFF_WC1_B + o);
            for (var k = 0u; k < 8u; k++) {
                let x = wg_coarse1_msg[tile * 8u + k];
                let r = OFF_WC1_W + k * 128u + o;
                acc += x.x * nedo_global_weight4(r);
                acc += x.y * nedo_global_weight4(r + 32u);
                acc += x.z * nedo_global_weight4(r + 64u);
                acc += x.w * nedo_global_weight4(r + 96u);
            }
            acc = nedo_silu4(acc);
            let b = c * W + o;
            coarse_h[b] = acc.x;
            coarse_h[b + 1u] = acc.y;
            coarse_h[b + 2u] = acc.z;
            coarse_h[b + 3u] = acc.w;
            if (FUSE_SUPER_RESTRICT) {
                let sb = super_id[c] * W + o;
                for (var ch = 0u; ch < 4u; ch++) { atomicAdd(&super_acc[sb + ch], i32(round(acc[ch] * POOL_SCALE))); }
            }
        }
        // Only needed when a dispatch is capped by the device dimension limit.
        workgroupBarrier();
    }
}


// STAGE 2d: cooperative coarse hop 2
var<workgroup> wg_coarse2_msg: array<vec4<f32>, 64>;

// Eight lanes per cluster; each lane gathers and produces four channels.
// All lanes participate in barriers, including partial workgroups.
@compute @workgroup_size(64)
fn nedo_coarse2(
    @builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(workgroup_id) wid: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
) {
    let tid = lid.x;
    let tile = tid / 8u;
    let lane = tid % 8u;
    let o = lane * 4u;
    for (var first = wid.x * 8u; first < u_nedo.num_clusters; first += groups.x * 8u) {
        let c = first + tile;
        let active_cluster = c < u_nedo.num_clusters;
        var msg = vec4<f32>(0.0);
        if (active_cluster) {
            let start = coarse_row_ptr[c];
            let end = coarse_row_ptr[c + 1u];
            let inv_deg = 1.0 / f32(max(end - start, 1u));
            for (var e = start; e < end; e++) {
                let nb = coarse_neighbors[e];
                let b = nb * W + o;
                msg += vec4<f32>(coarse_h[b], coarse_h[b + 1u], coarse_h[b + 2u], coarse_h[b + 3u]);
            }
            msg *= inv_deg;
        }
        wg_coarse2_msg[tid] = msg;
        workgroupBarrier();

        if (active_cluster) {
            var acc = nedo_global_weight4(OFF_WC2_B + o);
            for (var k = 0u; k < 8u; k++) {
                let x = wg_coarse2_msg[tile * 8u + k];
                let r = OFF_WC2_W + k * 128u + o;
                acc += x.x * nedo_global_weight4(r);
                acc += x.y * nedo_global_weight4(r + 32u);
                acc += x.z * nedo_global_weight4(r + 64u);
                acc += x.w * nedo_global_weight4(r + 96u);
            }

            let b = c * W + o;
            coarse_out[b] = acc.x;
            coarse_out[b + 1u] = acc.y;
            coarse_out[b + 2u] = acc.z;
            coarse_out[b + 3u] = acc.w;
        }
        // Only needed when a dispatch is capped by the device dimension limit.
        workgroupBarrier();
    }
}


// STAGE 2e: nedo_prolong
@compute @workgroup_size(64)
fn nedo_prolong(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= u_nedo.num_verts) { return; }
    let v_base = i * W;
    let c_base = cluster_id[i] * W;
    for (var o: u32 = 0u; o < W; o++) {
        h0_buf[v_base + o] += coarse_out[c_base + o];
    }
}

// STAGE 3: nedo_update — 12.8 KB f16 SRAM + subgroupAdd global pool (0 pool barriers!)
var<workgroup> wg_s3_w: array<vec4<f16>, 1609>;


var<workgroup> wg_update_features: array<vec4<f32>, 64>;
var<workgroup> wg_update_mid: array<vec4<f32>, 128>;

// Preserve the channel order of the scalar normalization. All lanes in a
// vertex tile read the same values; caller synchronizes before overwriting.
fn update_normalize(tile: u32, value: vec4<f32>) -> vec4<f32> {
    var mean = 0.0;
    for (var k = 0u; k < 8u; k++) {
        mean = nedo_sum4_ordered(mean, wg_update_features[tile * 8u + k]);
    }
    mean *= (1.0 / 32.0);
    var variance = 0.0;
    for (var k = 0u; k < 8u; k++) {
        let d = wg_update_features[tile * 8u + k] - vec4<f32>(mean);
        variance = nedo_sum4_ordered(variance, d * d);
    }
    return (value - vec4<f32>(mean)) * inverseSqrt(variance * (1.0 / 32.0) + NORM_EPS);
}

@compute @workgroup_size(64)
fn nedo_update(
    @builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(workgroup_id) wid: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
) {
    let tid = lid.x;
    let tile = tid / 8u;
    let lane = tid % 8u;
    let o = lane * 4u;
    for (var idx = tid; idx < S3_COUNT / 4u; idx += WG_SIZE) {
        wg_s3_w[idx] = weights[S3_BASE / 4u + idx];
    }
    workgroupBarrier();
    // Eight lanes per vertex, four channels per lane. All lanes execute
    // identical barriers even for a partial tile or a capped dispatch.
    for (var first = wid.x * 8u; first < u_nedo.num_verts; first += groups.x * 8u) {
        let i = first + tile;
        let active_vertex = i < u_nedo.num_verts;
        var msg = vec4<f32>(0.0);
        if (active_vertex) {
            let start = csr_row_ptr[i];
            let end = csr_row_ptr[i + 1u];
            for (var e = start; e < end; e++) {
                let b = csr_neighbors[e] * W + o;
                msg += vec4<f32>(v_buf[b], v_buf[b + 1u], v_buf[b + 2u], v_buf[b + 3u]);
            }
            msg *= 1.0 / f32(max(end - start, 1u));
        }
        wg_update_features[tid] = msg;
        workgroupBarrier();

        var r = vec4<f32>(0.0);
        if (active_vertex) {
            let b = i * W + o;
            var fine = vec4<f32>(h0_buf[b], h0_buf[b + 1u], h0_buf[b + 2u], h0_buf[b + 3u]);
            if (FUSE_PROLONG) {
                let cb = cluster_id[i] * W + o;
                fine += vec4<f32>(coarse_out[cb], coarse_out[cb + 1u], coarse_out[cb + 2u], coarse_out[cb + 3u]);
                // Preserve intermediate h0 for debug/readback callers.
                h0_buf[b] = fine.x;
                h0_buf[b + 1u] = fine.y;
                h0_buf[b + 2u] = fine.z;
                h0_buf[b + 3u] = fine.w;
            }
            r = fine + update_weight4(OFF_PROJ_B + o);
            for (var k = 0u; k < 8u; k++) {
                let x = wg_update_features[tile * 8u + k];
                let row = OFF_PROJ_W + k * 128u + o;
                r += x.x * update_weight4(row);
                r += x.y * update_weight4(row + 32u);
                r += x.z * update_weight4(row + 64u);
                r += x.w * update_weight4(row + 96u);
            }
        }
        workgroupBarrier();
        wg_update_features[tid] = r;
        workgroupBarrier();
        let m = update_normalize(tile, r);
        workgroupBarrier();
        wg_update_features[tid] = m;
        workgroupBarrier();

        // Two groups of four expansion channels per lane (32 -> 64).
        for (var part = 0u; part < 2u; part++) {
            let h = o + part * 32u;
            var acc = vec4<f32>(0.0);
            if (active_vertex) {
                acc = update_weight4(OFF_B3 + h);
                for (var k = 0u; k < 8u; k++) {
                    let x = wg_update_features[tile * 8u + k];
                    let row = OFF_W3 + k * 256u + h;
                    acc += x.x * update_weight4(row);
                    acc += x.y * update_weight4(row + 64u);
                    acc += x.z * update_weight4(row + 128u);
                    acc += x.w * update_weight4(row + 192u);
                }
                acc = vec4<f32>(gelu(acc.x), gelu(acc.y), gelu(acc.z), gelu(acc.w));
            }
            wg_update_mid[tile * 16u + part * 8u + lane] = acc;
        }
        workgroupBarrier();

        if (active_vertex) {
            r += update_weight4(OFF_B4 + o);
            for (var k = 0u; k < 16u; k++) {
                let x = wg_update_mid[tile * 16u + k];
                let row = OFF_W4 + k * 128u + o;
                r += x.x * update_weight4(row);
                r += x.y * update_weight4(row + 32u);
                r += x.z * update_weight4(row + 64u);
                r += x.w * update_weight4(row + 96u);
            }
        }
        wg_update_features[tid] = r;
        workgroupBarrier();
        let h_ln = update_normalize(tile, r);
        workgroupBarrier();
        wg_update_features[tid] = h_ln;
        workgroupBarrier();

        var dh = vec4<f32>(0.0);
        if (active_vertex) {
            var acc = update_weight4(OFF_D1_B + o);
            for (var k = 0u; k < 8u; k++) {
                let x = wg_update_features[tile * 8u + k];
                let row = OFF_D1_W + k * 128u + o;
                acc += x.x * update_weight4(row);
                acc += x.y * update_weight4(row + 32u);
                acc += x.z * update_weight4(row + 64u);
                acc += x.w * update_weight4(row + 96u);
            }
            dh = nedo_silu4(acc);
        }
        wg_update_mid[tid] = dh;
        workgroupBarrier();

        // Retain the original FP32 D2 accumulation order.
        if (active_vertex && lane == 0u) {
            var d3 = update_weight4(OFF_D2_B).xyz;
            for (var k = 0u; k < 8u; k++) {
                let x = wg_update_mid[tile * 8u + k];
                let row = OFF_D2_W + k * 16u;
                d3 += x.x * update_weight4(row).xyz;
                d3 += x.y * update_weight4(row + 4u).xyz;
                d3 += x.z * update_weight4(row + 8u).xyz;
                d3 += x.w * update_weight4(row + 12u).xyz;
            }
            dir_buf[i] = vec4<f32>(safe_tanh(d3.x), safe_tanh(d3.y), safe_tanh(d3.z), 1.0);
        }
        // Inactive vertices normalize zero to zero. Pool eight vertices
        // locally before the fixed-point atomic add for each channel.
        if (tid < W) {
            var sum = 0.0;
            for (var v = 0u; v < 8u; v++) {
                sum += wg_update_features[v * 8u + tid / 4u][tid % 4u];
            }
            atomicAdd(&pool_acc[tid], i32(round(sum * POOL_SCALE)));
        }
        workgroupBarrier();
    }
}

// STAGE 4: nedo_finish (6 storage buffers; cooperative scale decoder)
var<workgroup> wg_next_scale: vec3<f32>;
var<workgroup> wg_finish_pool: array<vec4<f32>, 8>;
var<workgroup> wg_finish_hidden: array<vec4<f32>, 8>;

@compute @workgroup_size(64)
fn nedo_finish(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(workgroup_id) wid: vec3<u32>,
) {
    let tid = lid.x;
    let i = gid.x;

    if (tid < 8u) {
        let c = tid * 4u;
        let inv_n = 1.0 / (POOL_SCALE * f32(max(u_nedo.num_verts, 1u)));
        wg_finish_pool[tid] = vec4<f32>(
            f32(atomicLoad(&pool_acc[c])), f32(atomicLoad(&pool_acc[c + 1u])),
            f32(atomicLoad(&pool_acc[c + 2u])), f32(atomicLoad(&pool_acc[c + 3u]))
        ) * inv_n;
    }
    workgroupBarrier();

    if (tid < 8u) {
        let o = tid * 4u;
        var acc = nedo_global_weight4(OFF_S1_B + o);
        for (var k = 0u; k < 8u; k++) {
            let x = wg_finish_pool[k];
            let r = OFF_S1_W + k * 128u + o;
            acc += x.x * nedo_global_weight4(r);
            acc += x.y * nedo_global_weight4(r + 32u);
            acc += x.z * nedo_global_weight4(r + 64u);
            acc += x.w * nedo_global_weight4(r + 96u);
        }
        wg_finish_hidden[tid] = nedo_silu4(acc);
    }
    workgroupBarrier();

    if (tid == 0u) {
        var z = nedo_global_weight4(OFF_S2_B).xyz;
        for (var k = 0u; k < 8u; k++) {
            let x = wg_finish_hidden[k];
            let r = OFF_S2_W + k * 16u;
            z += x.x * nedo_global_weight4(r).xyz;
            z += x.y * nedo_global_weight4(r + 4u).xyz;
            z += x.z * nedo_global_weight4(r + 8u).xyz;
            z += x.w * nedo_global_weight4(r + 12u).xyz;
        }
        let ctrl = vec3<f32>(
            2.0 * safe_tanh(z.x * 0.5) - 1.0,
            2.0 * safe_tanh(z.y * 0.5) - 1.0,
            2.0 * safe_tanh(z.z * 0.5) - 1.0
        );
        let next_ls = clamp(log_scale[0].xyz + ctrl, vec3<f32>(MIN_LOG_SCALE), vec3<f32>(MAX_LOG_SCALE));
        if (wid.x == 0u) {
            log_scale[1] = vec4<f32>(next_ls, 0.0);
        }
        wg_next_scale = exp(next_ls);
    }
    workgroupBarrier();

    if (i < u_nedo.num_verts) {
        let free_mask = select(0.0, 1.0, raw_grad[i].w < 0.5);
        let d = dir_buf[i];
        update_out[i] = vec4<f32>(wg_next_scale * d.xyz * free_mask, free_mask);
    }
}
