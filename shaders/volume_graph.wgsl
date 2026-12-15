#import "common.wgsl"

struct VolumeParams {
    world_to_local: mat4x4f,
    tint_density: vec4f,
    settings: vec4f, // x steps, y shape: 0 sphere / 1 box, z/w atlas info (reserved)
}
struct VolumeIn { pos: vec4f, uv: vec2f, world: vec3f, local: vec3f, normal: vec3f, }
struct VolumeSample { density: f32, albedo: vec3f, emission: vec3f, anisotropy: f32, }
struct VolumeOut { @location(0) color: vec4f, @location(1) mask: f32, }

@group(1) @binding(0) var g_depth: texture_depth_2d;
@group(1) @binding(1) var volume_tex: texture_3d<f32>;
@group(1) @binding(2) var volume_sampler: sampler;
@group(1) @binding(3) var<uniform> volume_params: VolumeParams;

fn volume_graph(in: VolumeIn) -> VolumeSample {
    //%SG_BEGIN%
    let sg_density = textureSampleLevel(volume_tex, volume_sampler, clamp(in.local * 0.5 + vec3f(0.5), vec3f(0.0), vec3f(1.0)), 0.0).r;
    let sg_albedo = vec3f(1.0);
    let sg_emission = vec3f(0.0);
    let sg_anisotropy = 0.0;
    //%SG_END%
    return VolumeSample(max(sg_density, 0.0), max(sg_albedo, vec3f(0.0)), max(sg_emission, vec3f(0.0)), clamp(sg_anisotropy, -0.9, 0.9));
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
    let safe = select(select(vec3f(-1e-6), vec3f(1e-6), rd >= vec3f(0.0)), rd, abs(rd) >= vec3f(1e-6));
    let inv = vec3f(1.0) / safe;
    let a = (vec3f(-1.0) - ro) * inv;
    let b = (vec3f(1.0) - ro) * inv;
    let lo = min(a, b);
    let hi = max(a, b);
    return vec2f(max(max(lo.x, lo.y), lo.z), min(min(hi.x, hi.y), hi.z));
}

fn volume_hash(p: vec2f) -> f32 { return fract(52.9829189 * fract(dot(p, vec2f(0.06711056, 0.00583715)))); }
fn hg_phase(ct: f32, g: f32) -> f32 {
    let gg=g*g; let d=max(1.0+gg-2.0*g*ct,1e-3);
    return (1.0-gg)/(12.5663706*d*sqrt(d));
}

@fragment
fn fs_volume(in: VsOut) -> VolumeOut {
    let dims=textureDimensions(g_depth);
    let pix=vec2i(clamp(in.uv*vec2f(dims),vec2f(0.0),vec2f(dims)-vec2f(1.0)));
    let depth=textureLoad(g_depth,pix,0);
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
    var t0=max(hit.x,max(frame.misc.x*ray_scale,0.0));
    var t1=min(hit.y,frame.misc.y*ray_scale);
    if (depth < 1.0) {
        t1=min(t1,linear_depth(depth)*ray_scale);
    }
    if (t1 <= t0) { return VolumeOut(vec4f(0.0),0.0); }

    let steps=clamp(i32(volume_params.settings.x+0.5),4,64);
    let step_len=(t1-t0)/f32(steps);
    // Keep the jitter deterministic until local-volume motion-aware history is in place.
    let jitter=volume_hash(vec2f(pix));
    var trans=1.0;
    var radiance=vec3f(0.0);
    // Frame.sun_dir is the direction TO the sun, as in the global froxel shader.
    let l=normalize(frame.sun_dir.xyz);
    let ct=dot(-rd,l);
    for (var i=0; i<64; i++) {
        if (i>=steps || trans<0.01) { break; }
        let t=t0+(f32(i)+jitter)*step_len;
        let p=ro+rd*t;
        let local=(volume_params.world_to_local*vec4f(p,1.0)).xyz;
        let v=volume_graph(VolumeIn(in.pos,in.uv,p,local,-rd));
        let extinction=max(v.density*volume_params.tint_density.w,0.0);
        let step_trans=exp(-extinction*step_len);
        // Integral of transmittance over this segment. The zero-extinction
        // limit is step_len; emission remains visible in a non-absorbing medium.
        let integral=(1.0-step_trans)/max(extinction,1e-6);
        let weight=select(step_len,integral,extinction>1e-6);
        let ambient=0.5*(max(frame.ambient_sky.rgb,vec3f(0.0))+max(frame.ambient_ground.rgb,vec3f(0.0)));
        let lighting=ambient+max(frame.sun_color.rgb,vec3f(0.0))*max(frame.sun_dir.w,0.0)*hg_phase(ct,v.anisotropy);
        let scattering=extinction*v.albedo*volume_params.tint_density.rgb*lighting;
        radiance += trans*(scattering+v.emission)*weight;
        trans *= step_trans;
    }
    let opacity=clamp(1.0-trans,0.0,1.0);
    return VolumeOut(vec4f(radiance,opacity),opacity);
}
