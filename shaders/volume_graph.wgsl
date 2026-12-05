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
    let ro=frame.camera_pos.xyz;
    let rd=normalize(world_pos(in.uv,1.0)-ro);

    let ro_local=(volume_params.world_to_local*vec4f(ro,1.0)).xyz;
    let rd_local=(volume_params.world_to_local*vec4f(rd,0.0)).xyz;
    var hit=volume_ray_sphere_local(ro_local,rd_local);
    if (volume_params.settings.y > 0.5) {
        hit=volume_ray_box_local(ro_local,rd_local);
    }

    var t0=max(hit.x,0.0); var t1=hit.y;
    if (depth < 1.0) {
        let scene_p=world_pos(in.uv,depth);
        t1=min(t1,max(dot(scene_p-ro,rd),0.0));
    }
    if (t1 <= t0) { return VolumeOut(vec4f(0.0),0.0); }

    let steps=clamp(i32(volume_params.settings.x+0.5),4,64);
    let step_len=(t1-t0)/f32(steps);
    t0 += volume_hash(vec2f(pix))*step_len;
    var trans=1.0;
    var radiance=vec3f(0.0);
    let l=normalize(-frame.sun_dir.xyz);
    let ct=dot(-rd,l);
    for (var i=0; i<64; i++) {
        if (i>=steps || trans<0.01) { break; }
        let t=min(t0+(f32(i)+0.5)*step_len,t1);
        let p=ro+rd*t;
        let local=(volume_params.world_to_local*vec4f(p,1.0)).xyz;
        let v=volume_graph(VolumeIn(in.pos,in.uv,p,local,-rd));
        let extinction=max(v.density*volume_params.tint_density.w,0.0);
        if (extinction<=1e-6) { continue; }
        let alpha=1.0-exp(-extinction*step_len);
        let ambient=0.5*(max(frame.ambient_sky.rgb,vec3f(0.0))+max(frame.ambient_ground.rgb,vec3f(0.0)));
        let lighting=ambient+max(frame.sun_color.rgb,vec3f(0.0))*max(frame.sun_dir.w,0.0)*hg_phase(ct,v.anisotropy);
        radiance += trans*(v.albedo*volume_params.tint_density.rgb*lighting+v.emission)*alpha;
        trans *= 1.0-alpha;
    }
    let opacity=clamp(1.0-trans,0.0,1.0);
    return VolumeOut(vec4f(radiance,opacity),opacity);
}
