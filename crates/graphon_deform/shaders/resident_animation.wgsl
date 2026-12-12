// Material-space targets are uploaded once per animation sample. The live
// topology owns the lineage, so newly split vertices never need host remaps.
@group(0) @binding(0) var<storage, read> state: array<u32>;
@group(0) @binding(1) var<storage, read> material_targets: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read_write> pins: array<vec4<f32>>;
@group(0) @binding(3) var<storage, read_write> visual_targets: array<vec4<f32>>;
@compute @workgroup_size(64)
fn expand_targets(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= state[0]) { return; }
    let source = state[12u + i * 20u + 17u];
    var desired = vec4<f32>(0.);
    if (source < arrayLength(&material_targets)) { desired = material_targets[source]; }
    pins[i] = select(vec4<f32>(0.), desired, desired.w >= 1.);
    visual_targets[i] = desired;
}
