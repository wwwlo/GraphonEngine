#import "common.wgsl"

struct VolumeParams {
    world_to_local: mat4x4f,
    tint_density: vec4f,
    settings: vec4f, // x camera-ray steps, y shape (0 sphere / 1 box), z self-shadow samples, w self-shadow metres
}
struct VolumeIn { pos: vec4f, uv: vec2f, world: vec3f, local: vec3f, normal: vec3f, }
struct VolumeSample { density: f32, albedo: vec3f, emission: vec3f, anisotropy: f32, }
struct VolumeOut { @location(0) color: vec4f, @location(1) mask: f32, }

@group(1) @binding(0) var g_depth: texture_depth_2d;
@group(1) @binding(1) var volume_tex: texture_3d<f32>;
@group(1) @binding(2) var volume_sampler: sampler;
@group(1) @binding(3) var<uniform> volume_params: VolumeParams;
// Share the exact light buffer, CSM atlas and point/spot shadow atlas used by
// the global froxel fog. These are not volume-specific copies of the lights.
@group(0) @binding(1) var<uniform> point_lights: array<PointLight, 32>;
@group(1) @binding(5) var sun_shadow_atlas: texture_depth_2d;
@group(1) @binding(6) var volume_shadow_sampler: sampler_comparison;
@group(1) @binding(7) var point_shadow_atlas: texture_depth_2d;

fn volume_graph(in: VolumeIn) -> VolumeSample {
    //%SG_BEGIN%
    let sg_density = textureSampleLevel(volume_tex, volume_sampler, clamp(in.local * 0.5 + vec3f(0.5), vec3f(0.0), vec3f(1.0)), 0.0).r;
    let sg_albedo = vec3f(1.0);
    let sg_emission = vec3f(0.0);
    let sg_anisotropy = 0.0;
    //%SG_END%
    return VolumeSample(max(sg_density, 0.0), clamp(sg_albedo, vec3f(0.0), vec3f(1.0)), max(sg_emission, vec3f(0.0)), clamp(sg_anisotropy, -0.9, 0.9));
}

fn volume_ray_sphere_local(ro: vec3f, rd: vec3f) -> vec2f {
    let a = dot(rd, rd);
    let b = dot(ro, rd);
    let c = dot(ro, ro) - 1.0;
    let h = b*b - a*c;
    if (h <= 0.0 || a <= 1e-10) { return vec2f(1.0, -1.0); }
    let q = sqrt(h);
    return vec2f((-b-q)/a, (-b+q)/a);
}

fn volume_ray_box_local(ro: vec3f, rd: vec3f) -> vec2f {
    // A ray parallel to a slab outside that slab can never intersect the box.
    if ((abs(rd.x) < 1e-6 && abs(ro.x) > 1.0) ||
        (abs(rd.y) < 1e-6 && abs(ro.y) > 1.0) ||
        (abs(rd.z) < 1e-6 && abs(ro.z) > 1.0)) {
        return vec2f(1.0, -1.0);
    }
    let safe = select(select(vec3f(-1e-6), vec3f(1e-6), rd >= vec3f(0.0)), rd, abs(rd) >= vec3f(1e-6));
    let inv = vec3f(1.0) / safe;
    let a = (vec3f(-1.0) - ro) * inv;
    let b = (vec3f(1.0) - ro) * inv;
    let lo = min(a, b);
    let hi = max(a, b);
    return vec2f(max(max(lo.x, lo.y), lo.z), min(min(hi.x, hi.y), hi.z));
}

// Secondary Beer-Lambert integration over the SAME volume graph and bounds.
// A fixed small sample budget avoids a full light-ray march for every light.
fn volume_light_transmittance(
    world: vec3f, to_light: vec3f, max_distance: f32, samples: i32,
    frag_pos: vec4f, frag_uv: vec2f
) -> f32 {
    if (samples <= 0 || max_distance <= 0.0) { return 1.0; }
    let ro_local = (volume_params.world_to_local * vec4f(world, 1.0)).xyz;
    let rd_local = (volume_params.world_to_local * vec4f(to_light, 0.0)).xyz;
    var hit = volume_ray_sphere_local(ro_local, rd_local);
    if (volume_params.settings.y > 0.5) {
        hit = volume_ray_box_local(ro_local, rd_local);
    }
    let start = max(hit.x, 0.0);
    let finish = min(hit.y, max_distance);
    if (finish <= start) { return 1.0; }
    let steps = clamp(samples, 1, 8);
    let ds = (finish - start) / f32(steps);
    var optical_depth = 0.0;
    for (var j = 0; j < 8; j++) {
        if (j >= steps || optical_depth >= 7.0) { break; }
        let p = world + to_light * (start + (f32(j) + 0.5) * ds);
        let local = (volume_params.world_to_local * vec4f(p, 1.0)).xyz;
        let v = volume_graph(VolumeIn(frag_pos, frag_uv, p, local, -to_light));
        optical_depth += max(v.density * volume_params.tint_density.w, 0.0) * ds;
    }
    return exp(-optical_depth);
}

fn volume_hash(p: vec2f) -> f32 { return fract(52.9829189 * fract(dot(p, vec2f(0.06711056, 0.00583715)))); }
fn hg_phase(ct: f32, g: f32) -> f32 {
    let gg=g*g; let d=max(1.0+gg-2.0*g*ct,1e-3);
    return (1.0-gg)/(12.5663706*d*sqrt(d));
}

// Small, bounded CSM PCF for raymarched local media. Clamp taps inside the
// selected cascade tile to avoid leaking depth from an adjacent cascade.
fn volume_sun_shadow(world: vec3f) -> f32 {
    if (frame.shadows.x < 0.5) { return 1.0; }
    let view_dist = max(-(frame.view * vec4f(world, 1.0)).z, 0.0);
    let idx = cascade_index(view_dist);
    let pos = frame.csm[idx] * vec4f(world, 1.0);
    let tile = cascade_tile(idx);
    let uv = vec2f(pos.x * 0.5 + 0.5, 0.5 - pos.y * 0.5) * 0.5 + tile;
    let texel = 1.0 / vec2f(textureDimensions(sun_shadow_atlas));
    let lo = tile + 0.5 * texel;
    let hi = tile + vec2f(0.5) - 0.5 * texel;
    var visibility = 0.0;
    for (var y = 0; y < 2; y++) {
        for (var x = 0; x < 2; x++) {
            let offset = (vec2f(f32(x), f32(y)) - vec2f(0.5)) * texel;
            visibility += textureSampleCompareLevel(
                sun_shadow_atlas, volume_shadow_sampler,
                clamp(uv + offset, lo, hi), pos.z + 0.0015,
            );
        }
    }
    return visibility * 0.25;
}

// Common PointLight, attenuation, spot cone and point-shadow helpers come from
// common.wgsl; use the same physical-light inputs as fog_scatter.wgsl.
fn volume_lighting(world: vec3f, rd: vec3f, g: f32, frag_pos: vec4f, frag_uv: vec2f) -> vec3f {
    var lighting = 0.5 * (
        max(frame.ambient_sky.rgb, vec3f(0.0)) +
        max(frame.ambient_ground.rgb, vec3f(0.0))
    );
    // Incident and outgoing propagation directions are -l and -rd.
    if (frame.sun_dir.w > 0.0) {
        let l = normalize(frame.sun_dir.xyz);
        let self_shadow = volume_light_transmittance(
            world, l, volume_params.settings.w,
            i32(volume_params.settings.z + 0.5), frag_pos, frag_uv
        );
        lighting += max(frame.sun_color.rgb, vec3f(0.0))
            * frame.sun_dir.w * hg_phase(dot(rd, l), g)
            * volume_sun_shadow(world) * self_shadow;
    }
    let count = clamp(i32(frame.params.w + 0.5), 0, 32);
    for (var i = 0; i < count; i++) {
        let pl = point_lights[i];
        let to_light = pl.pos_radius.xyz - world;
        let dist = length(to_light);
        if (dist >= pl.pos_radius.w || dist <= 1e-4) { continue; }
        let l = to_light / dist;
        let attenuation = point_light_falloff(dist, pl.pos_radius.w)
            * spot_factor(pl, l) / (3.14159265 * dist * dist);
        if (attenuation <= 1e-7) { continue; }
        let shadow = point_shadow_factor(
            world, vec3f(0.0), pl, point_shadow_atlas, volume_shadow_sampler
        );
        // Local lights use at most two secondary samples, independently of
        // the sun budget, to bound work for clustered/multiple light sources.
        let self_shadow = volume_light_transmittance(
            world, l, min(dist, volume_params.settings.w),
            min(i32(volume_params.settings.z + 0.5), 2), frag_pos, frag_uv
        );
        lighting += max(pl.color.rgb, vec3f(0.0))
            * attenuation * hg_phase(dot(rd, l), g) * shadow * self_shadow;
    }
    return lighting;
}

struct VolumeRay { ro: vec3f, rd: vec3f, scale: f32, start: f32, limit: f32, }
fn volume_ray(in: VsOut) -> VolumeRay {
    // Reconstruct the pixel ray from the projection contract. In orthographic
    // mode each pixel has a different origin; the camera position is NOT the ray origin.
    let ray_view=frustum_ray_view(in.uv);
    let ro=frame.camera_pos.xyz+(frame.inv_view*vec4f(frustum_origin_view(in.uv),0.0)).xyz;
    let world_ray=(frame.inv_view*vec4f(ray_view,0.0)).xyz;
    let ray_scale=length(world_ray);
    let rd=world_ray/max(ray_scale,1e-8);

    let ro_local=(volume_params.world_to_local*vec4f(ro,1.0)).xyz;
    let rd_local=(volume_params.world_to_local*vec4f(rd,0.0)).xyz;
    var hit=volume_ray_sphere_local(ro_local,rd_local);
    if (volume_params.settings.y > 0.5) {
        hit=volume_ray_box_local(ro_local,rd_local);
    }

    // Linear depth is view-space Z distance, not length along a perspective ray.
    // Convert by the ray's (unnormalized) view-space length for both camera types.
    return VolumeRay(ro,rd,ray_scale,max(hit.x,max(frame.misc.x*ray_scale,0.0)),min(hit.y,frame.misc.y*ray_scale));
}

fn volume_clipped_end(limit: f32, ray_scale: f32, depth: f32) -> f32 {
    if (depth < 1.0) { return min(limit,linear_depth(depth)*ray_scale); }
    return limit;
}

fn volume_integrate(in: VsOut, pix: vec2i, depth: f32, ray: VolumeRay) -> VolumeOut {
    let ro=ray.ro;
    let rd=ray.rd;
    let t0=ray.start;
    let t1=volume_clipped_end(ray.limit,ray.scale,depth);
    if (t1 <= t0) { return VolumeOut(vec4f(0.0),0.0); }

    let steps=clamp(i32(volume_params.settings.x+0.5),4,64);
    let step_len=(t1-t0)/f32(steps);
    // Keep the jitter deterministic until local-volume motion-aware history is in place.
    let jitter=volume_hash(vec2f(pix));
    var trans=1.0;
    var radiance=vec3f(0.0);
    for (var i=0; i<64; i++) {
        if (i>=steps || trans<0.01) { break; }
        let t=t0+(f32(i)+jitter)*step_len;
        let p=ro+rd*t;
        let local=(volume_params.world_to_local*vec4f(p,1.0)).xyz;
        let v=volume_graph(VolumeIn(in.pos,in.uv,p,local,-rd));
        let extinction=max(v.density*volume_params.tint_density.w,0.0);
        if (extinction <= 1e-6 && all(v.emission <= vec3f(1e-6))) { continue; }
        let step_trans=exp(-extinction*step_len);
        // Integral of transmittance over this segment. The zero-extinction
        // limit is step_len; emission remains visible in a non-absorbing medium.
        let integral=(1.0-step_trans)/max(extinction,1e-6);
        let weight=select(step_len,integral,extinction>1e-6);
        let lighting=volume_lighting(p, rd, v.anisotropy, in.pos, in.uv);
        let scattering=extinction*v.albedo*volume_params.tint_density.rgb*lighting;
        radiance += trans*(scattering+v.emission)*weight;
        trans *= step_trans;
    }
    let opacity=clamp(1.0-trans,0.0,1.0);
    return VolumeOut(vec4f(radiance,opacity),opacity);
}

@fragment
fn fs_volume(in: VsOut) -> VolumeOut {
    let dims=textureDimensions(g_depth);
    let pix=vec2i(clamp(in.uv*vec2f(dims),vec2f(0.0),vec2f(dims)-vec2f(1.0)));
    return volume_integrate(in, pix, textureLoad(g_depth,pix,0),volume_ray(in));
}
