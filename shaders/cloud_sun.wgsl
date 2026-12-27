#import "cloud_shadow_lib.wgsl"
@group(0) @binding(3) var cloud_shadow_map: texture_2d<f32>;
// Shared lighting buffer, separate 16-byte range after the 32 public lights.
@group(0) @binding(6) var<uniform> cloud_projection: vec4f;
fn cloud_sun(p: vec3f) -> f32 {
    if frame.sky.x < 2.5 || cloud_projection.w < 0.5 { return 1.; }
    return cloud_shadow_sample(cloud_shadow_map,p,frame.sun_dir.xyz,cloud_projection.xy);
}
