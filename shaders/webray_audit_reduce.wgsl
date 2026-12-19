// Diagnostic ONLY. Each decoded pixel is an exact integer from the fused
// trace, not radiance. The binding ends at the prefix, excluding cache tails.
// Aggregate with pairs of 32-bit words. 2^32 pixels times (2^24-1) fits u64.
override WORK_PAGE: bool = true;
@group(0) @binding(0) var<storage, read> pixels: array<vec4f>;
@group(0) @binding(1) var<storage, read_write> totals: array<atomic<u32>,20>;
var<workgroup> partial: array<atomic<u32>,20>;

@compute @workgroup_size(64)
fn reduce(@builtin(global_invocation_id) id: vec3u,
          @builtin(local_invocation_index) lane: u32,
          @builtin(num_workgroups) groups: vec3u) {
    var sums: array<vec2u,10>;
    let count = arrayLength(&pixels);
    let stride = groups.x * 64u;
    for (var index = id.x; index < count; index += stride) {
        let v = pixels[index];
        // Reject NaNs, infinities, negative/fractional values, lost precision,
        // and impossible bits in the depth pack, rather than reporting fake 0s.
        // Integer classification also rejects non-finites on finite-math GPU backends.
        let bits = bitcast<vec4u>(v);
        let valid = all(bits <= vec4u(0x4b7fffffu)) &&
                    all(v == floor(v)) && (!WORK_PAGE || v.x < 1048576.);
        var row: array<u32,10>;
        if valid {
            let n = vec4u(v);
            if WORK_PAGE {
                row[0] = select(0u,1u,(n.x & 15u) != 0u);
                for (var depth=0u; depth<5u; depth++) {
                    row[1u+depth] = (n.x >> (4u * depth)) & 15u;
                }
                row[6] = n.y; row[7] = n.z; row[8] = n.w;
            } else {
                row[0] = n.x; row[1] = n.y; row[2] = n.z; row[3] = n.w;
            }
        } else { row[9] = 1u; }
        for (var k=0u; k<10u; k++) {
            let lo = sums[k].x + row[k];
            sums[k] = vec2u(lo, sums[k].y + select(0u,1u,lo < sums[k].x));
        }
    }
    for (var k=0u; k<10u; k++) {
        let add = sums[k];
        let old = atomicAdd(&partial[2u*k], add.x);
        atomicAdd(&partial[2u*k+1u], add.y + select(0u,1u,(old + add.x) < old));
    }
    workgroupBarrier();
    if lane < 10u {
        let lo = atomicLoad(&partial[2u*lane]);
        let hi = atomicLoad(&partial[2u*lane+1u]);
        let old = atomicAdd(&totals[2u*lane], lo);
        atomicAdd(&totals[2u*lane+1u], hi + select(0u,1u,(old + lo) < old));
    }
}
