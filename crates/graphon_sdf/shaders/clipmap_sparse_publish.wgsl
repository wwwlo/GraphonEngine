struct SparsePageWrite { slot_descriptor: vec4u, world_generation: vec4u }
@group(0) @binding(0) var<storage, read> updates: array<SparsePageWrite>;
@group(0) @binding(1) var<storage, read_write> tags: array<vec4u>;
@group(0) @binding(2) var<storage, read_write> epochs_and_pages: array<u32>;
@compute @workgroup_size(64)
fn publish(@builtin(global_invocation_id) id: vec3u) {
    if id.x >= arrayLength(&updates) { return; }
    let job = updates[id.x];
    let i = job.slot_descriptor.x;
    epochs_and_pages[12288u + i] = job.slot_descriptor.y;
    tags[i] = job.world_generation;
}
