
struct Config { vertices: u32, neighbors: u32, cluster_size: u32, _pad: u32 }
@group(0) @binding(0) var<uniform> cfg: Config;
@group(0) @binding(1) var<storage, read> src: array<u32>;
@group(0) @binding(2) var<storage, read_write> dst: array<u32>;
const INVALID: u32 = 0xffffffffu;
const ROW: u32 = 4u;
fn neighbor_offset() -> u32 { return ROW + cfg.vertices + 1u; }
fn ids_offset() -> u32 { return neighbor_offset() + cfg.neighbors; }
fn inv_offset() -> u32 { return ids_offset() + cfg.vertices; }
fn queue_offset() -> u32 { return inv_offset() + cfg.vertices; }
fn mark_offset() -> u32 { return queue_offset() + cfg.vertices; }
fn members_offset() -> u32 { return mark_offset() + cfg.vertices; }

// Deterministic reference GPU rebuild: bounded BFS and sorted quotient CSR.
// One invocation owns the transaction; no global barriers or host readback.
@compute @workgroup_size(1)
fn rebuild() {
    dst[0] = 0u; dst[1] = 0u; dst[2] = 1u; dst[3] = 0u;
    let n = src[0];
    let nnz = src[1];
    let nb = neighbor_offset();
    let ids = ids_offset();
    let inv = inv_offset();
    let q = queue_offset();
    let mark = mark_offset();
    let members = members_offset();
    if (src[2] != 0u || n == 0u || n > cfg.vertices || nnz > cfg.neighbors ||
        cfg.cluster_size == 0u || src[ROW] != 0u || src[ROW+n] != nnz) { return; }
    for (var i = 0u; i < n; i++) {
        let start = src[ROW+i];
        let end = src[ROW+i+1u];
        if (start >= end || end > nnz) { return; }
        var self_found = false;
        for (var j = start; j < end; j++) {
            let v = src[nb+j];
            if (v >= n) { return; }
            if (j > start) { if (src[nb+j-1u] >= v) { return; } }
            if (v == i) { self_found = true; }
            let a = src[ROW+v];
            let b = src[ROW+v+1u];
            if (a >= b || b > nnz) { return; }
            var lo = a;
            var hi = b;
            while (lo < hi) {
                let mid = lo + (hi-lo)/2u;
                if (src[nb+mid] < i) { lo = mid+1u; } else { hi = mid; }
            }
            if (lo == b) { return; }
            if (src[nb+lo] != i) { return; }
        }
        if (!self_found) { return; }
        dst[ids+i] = INVALID;
        dst[mark+i] = INVALID;
    }
    var clusters = 0u;
    var tail = 0u;
    for (var seed = 0u; seed < n; seed++) {
        if (dst[ids+seed] != INVALID) { continue; }
        let begin = tail;
        dst[members+clusters] = begin;
        dst[q+tail] = seed;
        tail++;
        dst[ids+seed] = clusters;
        var head = begin;
        while (head < tail && tail-begin < cfg.cluster_size) {
            let u = dst[q+head];
            head++;
            for (var j = src[ROW+u]; j < src[ROW+u+1u]; j++) {
                if (tail-begin >= cfg.cluster_size) { break; }
                let v = src[nb+j];
                if (dst[ids+v] == INVALID) {
                    dst[ids+v] = clusters;
                    dst[q+tail] = v;
                    tail++;
                }
            }
        }
        dst[inv+clusters] = bitcast<u32>(1.0 / f32(tail-begin));
        clusters++;
    }
    dst[members+clusters] = tail;
    var cursor = 0u;
    dst[ROW] = 0u;
    for (var c = 0u; c < clusters; c++) {
        let begin = cursor;
        for (var k = dst[members+c]; k < dst[members+c+1u]; k++) {
            let u = dst[q+k];
            for (var j = src[ROW+u]; j < src[ROW+u+1u]; j++) {
                let other = dst[ids+src[nb+j]];
                if (dst[mark+other] == c) { continue; }
                if (cursor >= cfg.neighbors) { dst[2] = 2u; return; }
                dst[mark+other] = c;
                dst[nb+cursor] = other;
                cursor++;
            }
        }
        // Sort each unique adjacency row, preserving the CPU CSR contract.
        for (var i = begin+1u; i < cursor; i++) {
            let value = dst[nb+i];
            var j = i;
            while (j > begin) {
                if (dst[nb+j-1u] <= value) { break; }
                dst[nb+j] = dst[nb+j-1u];
                j--;
            }
            dst[nb+j] = value;
        }
        dst[ROW+c+1u] = cursor;
    }
    dst[3] = n;
    dst[1] = cursor;
    dst[0] = clusters;
    dst[2] = 0u;
}
