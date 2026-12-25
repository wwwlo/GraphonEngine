// Optional entry point appended to bloom.wgsl at pipeline creation. All legacy
// entry points stay untouched. Work is one extra mask fetch in the final upsample.
@group(2) @binding(0) var dirt_mask: texture_2d<f32>;
@group(2) @binding(1) var<uniform> dirt_params: vec4f;

@fragment
fn fs_bloom_up_dirt(in: VsOut) -> @location(0) vec4f {
    let light = bloom_upsample(in.uv);
    let dst_size = vec2f(textureDimensions(add));
    let mask_size = vec2f(textureDimensions(dirt_mask));
    // Cover crop: no stretched circular specks on wide or portrait targets.
    let aspect = (dst_size.x / dst_size.y) / (mask_size.x / mask_size.y);
    let mask_uv = (in.uv - vec2f(0.5)) * min(vec2f(1.),vec2f(aspect,1./aspect)) + vec2f(0.5);
    let scatter = textureSampleLevel(dirt_mask,lin,mask_uv,0.).r * dirt_params.x;
    return vec4f(min(light + max(light,vec3f(0.))*scatter,dirt_params.yzw),1.);
}