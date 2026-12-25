// Optional entry point appended to bloom.wgsl at pipeline creation. All legacy
// entry points stay untouched. Work is one extra mask fetch in the final upsample.
@group(2) @binding(0) var dirt_mask: texture_2d<f32>;
struct DirtParams { controls:vec4f, weights:vec4f }
@group(2) @binding(1) var<uniform> dirt_params: DirtParams;
@group(2) @binding(2) var mask1:texture_2d<f32>;
@group(2) @binding(3) var mask2:texture_2d<f32>;
@group(2) @binding(4) var mask3:texture_2d<f32>;

fn optical_sample(mask: texture_2d<f32>, uv:vec2f, dst_size:vec2f)->f32 {
    let mask_size = vec2f(textureDimensions(mask));
    // Cover crop: no stretched circular specks on wide or portrait targets.
    let aspect = (dst_size.x / dst_size.y) / (mask_size.x / mask_size.y);
    let mask_uv = (uv - vec2f(0.5)) * min(vec2f(1.),vec2f(aspect,1./aspect)) + vec2f(0.5);
    return textureSampleLevel(mask,lin,mask_uv,0.).r;
}
@fragment fn fs_bloom_up_dirt(in: VsOut) -> @location(0) vec4f {
    let light = bloom_upsample(in.uv);
    let dst=vec2f(textureDimensions(add));
    let w=dirt_params.weights;
    var amount=w.x*optical_sample(dirt_mask,in.uv,dst);
    if w.y>0. { amount+=w.y*optical_sample(mask1,in.uv,dst); }
    if w.z>0. { amount+=w.z*optical_sample(mask2,in.uv,dst); }
    if w.w>0. { amount+=w.w*optical_sample(mask3,in.uv,dst); }
    let scatter=amount*dirt_params.controls.x;
    return vec4f(min(light + max(light,vec3f(0.))*scatter,dirt_params.controls.yzw),1.);
}