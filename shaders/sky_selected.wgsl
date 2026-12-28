// Only consumers of environment misses bind this pair. Do not put these
// resources in the global frame layout or in an authored Sky Graph pipeline.
#import "celestial_sky.wgsl"
@group(1) @binding(82) var selected_sky_tex: texture_2d<f32>;
@group(1) @binding(83) var selected_sky_sampler: sampler;
fn selected_sky_radiance(dir: vec3f, disk_weight: f32) -> vec3f {
    return celestial_resolved_sky(selected_sky_tex, selected_sky_sampler, dir, disk_weight, 0.001);
}
