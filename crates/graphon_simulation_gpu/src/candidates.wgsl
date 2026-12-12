// u32 storage avoids implicit vec3 padding; input header 24 words, entity 12 words.
@group(0) @binding(0) var<storage, read> input: array<u32>;
@group(0) @binding(1) var<storage, read_write> buckets: array<atomic<u32>>;
@group(0) @binding(2) var<storage, read_write> links: array<u32>;
@group(0) @binding(3) var<storage, read_write> output: array<u32>;

fn position(i: u32) -> vec3<f32> {
    let b = 24u + i * 12u;
    return vec3<f32>(bitcast<f32>(input[b+4u]), bitcast<f32>(input[b+5u]), bitcast<f32>(input[b+6u]));
}
fn cell(i: u32) -> vec3<i32> {
    return vec3<i32>(floor(position(i) / bitcast<f32>(input[2])));
}
fn hash(c: vec3<i32>) -> u32 {
    return ((bitcast<u32>(c.x)*73856093u) ^ (bitcast<u32>(c.y)*19349663u) ^ (bitcast<u32>(c.z)*83492791u)) % input[1];
}
@compute @workgroup_size(8,8)
fn clear(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x * 8u + id.y;
    if i < input[1] { atomicStore(&buckets[i], 0xffffffffu); }
}
@compute @workgroup_size(8,8)
fn build(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x * 8u + id.y;
    if i >= input[0] { return; }
    links[i] = atomicExchange(&buckets[hash(cell(i))], i);
}
@compute @workgroup_size(8,8)
fn query(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x * 8u + id.y;
    if i >= input[0] { return; }
    let limit = input[3];
    let stride = 12u + limit * 2u;
    let b = i * stride;
    let source = 24u + i * 12u;
    for (var k = 0u; k < 4u; k++) { output[b+k] = input[source+k]; }
    let p = position(i);
    let c = cell(i);
    output[b+5u] = bitcast<u32>(c.x);
    output[b+6u] = bitcast<u32>(c.y);
    output[b+7u] = bitcast<u32>(c.z);
    let eye = vec3<f32>(bitcast<f32>(input[4]),bitcast<f32>(input[5]),bitcast<f32>(input[6]));
    let d = p-eye;
    let distance = (d.x*d.x + d.y*d.y) + d.z*d.z;
    var band = 3u;
    if distance <= bitcast<f32>(input[9]) { band = 2u; }
    if distance <= bitcast<f32>(input[8]) { band = 1u; }
    if distance <= bitcast<f32>(input[7]) { band = 0u; }
    output[b+4u] = band;
    var neighbors = 0u;
    var broadphase = 0u;
    var overflow = 0u;
    // One guard cell: f32 subtraction may round a just-over-radius pair onto
    // the inclusive boundary (e.g. -1e-8 and 1). The CPU oracle includes it.
    for (var z = -2; z <= 2; z++) {
        for (var y = -2; y <= 2; y++) {
            for (var x = -2; x <= 2; x++) {
                let target_cell = c + vec3<i32>(x,y,z);
                var j = atomicLoad(&buckets[hash(target_cell)]);
                // Exact-cell check prevents both false matches and duplicates on hash collisions.
                for (var visited = 0u; j != 0xffffffffu && visited < input[0]; visited++) {
                    if j != i && all(cell(j) == target_cell) {
                        let delta = p-position(j);
                        let distance2 = (delta.x*delta.x + delta.y*delta.y) + delta.z*delta.z;
                        let radius = bitcast<f32>(input[source+7u]) + bitcast<f32>(input[24u+j*12u+7u]);
                        if distance2 <= bitcast<f32>(input[10]) {
                            if neighbors < limit { output[b+12u+neighbors] = j; } else { overflow = 1u; }
                            neighbors++;
                        }
                        if distance2 <= radius*radius {
                            if broadphase < limit { output[b+12u+limit+broadphase] = j; } else { overflow = 1u; }
                            broadphase++;
                        }
                    }
                    j = links[j];
                }
            }
        }
    }
    output[b+8u] = min(neighbors,limit);
    output[b+9u] = min(broadphase,limit);
    output[b+10u] = overflow;
    output[b+11u] = hash(c);
}
