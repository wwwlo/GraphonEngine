// Contact visibility: merge screen and RT before independent per-light
// temporal statistics and variance/penumbra-guided a-trous filtering.
#import "common.wgsl"
#import "contact_sampling.wgsl"
#import "denoise_common.wgsl"

@group(0) @binding(1) var<uniform> cv_lights: array<PointLight, 32>;
@group(1) @binding(0) var cv_depth: texture_depth_2d;
@group(1) @binding(1) var cv_normal: texture_2d<f32>;
@group(1) @binding(2) var cv_mask: texture_2d<u32>;
@group(1) @binding(3) var cv_velocity: texture_2d<f32>;
@group(1) @binding(4) var cv_sun: texture_2d<u32>;
@group(1) @binding(5) var cv_local: texture_2d<u32>;
@group(1) @binding(6) var cv_rt: texture_2d_array<u32>;
@group(1) @binding(7) var cv_old_m: texture_2d_array<f32>;
@group(1) @binding(8) var cv_old_g: texture_2d_array<u32>;
@group(1) @binding(9) var cv_m: texture_storage_2d_array<rgba32float, write>;
@group(1) @binding(10) var cv_g: texture_storage_2d_array<rgba32uint, write>;
@group(1) @binding(11) var<uniform> cv_frame: vec4f;
@group(1) @binding(12) var<uniform> cv_settings: vec4u; // history, layers, emitter radius bits, penumbra
@group(1) @binding(13) var cv_input: texture_2d_array<f32>;
@group(1) @binding(14) var cv_guide: texture_2d_array<u32>;
@group(1) @binding(15) var cv_filtered: texture_storage_2d_array<rgba16float, write>;
@group(1) @binding(16) var<uniform> cv_iteration: vec4u; // stride, first, variance, normal
@group(1) @binding(17) var cv_out_sun: texture_storage_2d<r32uint, write>;
@group(1) @binding(18) var cv_out_local: texture_storage_2d<rgba32uint, write>;
@group(1) @binding(19) var<storage, read> cv_tiles: array<vec4u>;

fn cv_inside(p: vec2i, dims: vec2i) -> bool {
    return all(p >= vec2i(0)) && all(p < dims);
}
fn cv_receiver(p: vec2i, dims: vec2i) -> vec2i {
    let full = vec2i(textureDimensions(cv_depth));
    return min(vec2i((vec2f(p) + 0.5) * vec2f(full) / vec2f(dims)), full - vec2i(1));
}
fn cv_uv(p: vec2i, dims: vec2i) -> vec2f {
    return (vec2f(p) + 0.5) / vec2f(dims);
}
fn cv_entry(p: vec2i, layer: u32) -> u32 {
    if layer == 0u {
        let v = textureLoad(cv_sun, p, 0).r;
        if (v & 65535u) == 256u || (v & 0x80000000u) != 0u { return textureLoad(cv_rt, p, 0, 0).r; }
        return v;
    }
    let v = textureLoad(cv_local, p, 0)[layer - 1u];
    if (v & 0x80008000u) != 0u {
        return (v & 32512u) | (textureLoad(cv_rt, p, i32(layer), 0).r & 0xffff00ffu);
    }
    return v;
}
fn cv_id(entry: u32, layer: u32) -> u32 {
    return select((entry >> 8u) & 127u, 63u, layer == 0u);
}
fn cv_raw_for_id(p: vec2i, id: u32) -> u32 {
    if id == 63u { return cv_entry(p, 0u); }
    for (var k = 1u; k < cv_settings.y; k++) {
        let entry = cv_entry(p, k);
        if cv_id(entry, k) == id { return entry; }
    }
    return 0u;
}
fn cv_visibility(entry: u32) -> f32 { return f32(entry & 255u) / 255.0; }
fn cv_g_id(g: vec4u) -> u32 { return g.w & 63u; }
fn cv_g_vis(g: vec4u) -> f32 { return f32((g.w >> 6u) & 1023u) / 1023.0; }
fn cv_var(m: vec2f) -> f32 { return max(m.y - m.x * m.x, 0.0); }

@compute @workgroup_size(8, 8)
fn cs_contact_temporal(@builtin(global_invocation_id) gid: vec3u) {
    let dims = vec2i(textureDimensions(cv_sun));
    let p = vec2i(gid.xy);
    let layer = gid.z;
    if !cv_inside(p, dims) || layer >= cv_settings.y { return; }
    let r = cv_receiver(p, dims);
    let z = textureLoad(cv_depth, r, 0);
    let id = textureLoad(cv_mask, r, 0).r;
    let n = g1_normal_world(textureLoad(cv_normal, r, 0));
    let entry = cv_entry(p, layer);
    let light = cv_id(entry, layer);
    if light == 0u || !(z >= 0.0 && z < 1.0) || !all(abs(n) <= vec3f(1.01)) {
        textureStore(cv_m, p, i32(layer), vec4f(1.0, 1.0, 0.0, 0.0));
        textureStore(cv_g, p, i32(layer), vec4u(0u));
        return;
    }
    let v = cv_visibility(entry);
    let full = vec2i(textureDimensions(cv_depth));
    let uv = cv_uv(r, full);
    let world = world_pos(uv, z);
    var sum = vec2f(v, v*v);
    var taps = 1.0;
    var low = v;
    var high = v;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let q = p + vec2i(x,y);
            if (x == 0 && y == 0) || !cv_inside(q,dims) { continue; }
            let rr = cv_receiver(q,dims);
            let d = textureLoad(cv_depth,rr,0);
            if d >= 1.0 || textureLoad(cv_mask,rr,0).r != id { continue; }
            let nn = g1_normal_world(textureLoad(cv_normal,rr,0));
            if dot(n,nn) < 0.9 || abs(dot(world_pos(cv_uv(rr,full),d)-world,n)) > max(0.01,linear_depth(z)*0.005) { continue; }
            let e = cv_raw_for_id(q,light);
            if light != 63u && e == 0u { continue; }
            let s = cv_visibility(e);
            sum += vec2f(s,s*s); taps += 1.0;
            low = min(low,s); high = max(high,s);
        }
    }
    let local = sum/taps;
    let local_var = cv_var(local);
    var m = vec2f(v,v*v);
    var count = 1.0;
    var resolved = v;
    var strict_previous = v;
    var strict_pixel = vec2i(-1);
    let stamp = u32(cv_frame.w);
    let old_stamp = select(stamp-1u,65535u,stamp==1u);
    var gap = contact_hit_distance(entry);
    if cv_frame.y > 0.5 && cv_frame.z < 0.5 && id != 0u && cv_settings.x > 1u {
        let vel = textureLoad(cv_velocity,r,0).xy;
        let old_uv = uv-vel*vec2f(0.5,-0.5);
        let clip = frame.prev_view_proj * vec4f(world,1.0);
        if all(abs(vel)<vec2f(4.0)) && all(old_uv>=vec2f(0.0)) && all(old_uv<vec2f(1.0)) && clip.w>1e-8 {
            let predicted = clip.z/clip.w;
            let position = old_uv*vec2f(dims)-0.5;
            let base = vec2i(floor(position));
            var best = -1.0;
            var old_m = vec4f(0.0);
            var old_g = vec4u(0u);
            var old_pixel = vec2i(-1);
            for (var y=0;y<2;y++) {
                for (var x=0;x<2;x++) {
                    let q=base+vec2i(x,y);
                    if !cv_inside(q,dims) || predicted<0.0 || predicted>=1.0 { continue; }
                    for (var k=0u;k<cv_settings.y;k++) {
                        let g=textureLoad(cv_old_g,q,i32(k),0);
                        let om=textureLoad(cv_old_m,q,i32(k),0);
                        let packed=u32(om.w);
                        let d=bitcast<f32>(g.x);
                        if cv_g_id(g)!=light || g.z!=id || packed/128u!=old_stamp || packed%128u==0u || d<0.0 || d>=1.0 { continue; }
                        let dz=abs(linear_depth(d)-linear_depth(predicted));
                        let tol=max(0.02,linear_depth(predicted)*0.015);
                        let agreement=dot(oct_decode(unpack2x16unorm(g.y)),n);
                        if dz>tol || agreement<0.9 { continue; }
                        let offset=abs(vec2f(q)-position);
                        let score=max(0.0,1.0-offset.x)*max(0.0,1.0-offset.y)*agreement*(1.0-0.5*dz/tol);
                        if score>best { best=score; old_m=om; old_g=g; old_pixel=q; }
                    }
                }
            }
            if best>0.0 {
                let reactive=(u32(cv_frame.x)&4u)!=0u;
                let old_v=cv_g_vis(old_g);
                if cv_settings.x == 2u {
                    // The second lane is the raw sample in strict mode.
                    let previous_raw = old_m.y;
                    if !(reactive && high-low<0.08 && abs(previous_raw-v)>0.25) {
                        count = 2.0;
                        resolved = 0.5 * (v + previous_raw);
                        strict_previous = previous_raw;
                        strict_pixel = old_pixel;
                    }
                    // Do not carry a previously reconstructed blocker gap.
                } else if !(reactive && high-low<0.08 && abs(old_v-v)>0.25) {
                    let speed=length(vel*vec2f(dims)*0.5);
                    let cap=min(f32(cv_settings.x),max(1.0,floor(f32(cv_settings.x)/(1.0+speed*0.12))));
                    count=min(f32(u32(old_m.w)%128u)+1.0,select(cap,min(cap,4.0),reactive));
                    let alpha=max(1.0/count,select(0.0,0.35,reactive));
                    m=mix(old_m.xy,m,alpha);
                    let margin=max(0.015,0.5*sqrt(max(old_m.z,0.0)));
                    let radius=max(2.0*sqrt(local_var),margin);
                    resolved=mix(clamp(old_v,max(0.0,max(low-margin,local.x-radius)),min(1.0,min(high+margin,local.x+radius))),v,alpha);
                    // A miss has no distance; carry a previous valid blocker only
                    // while its reprojected temporal signal remains shadowed.
                    if gap<=0.0 && resolved<0.995 { gap=contact_hit_distance(old_g.w); }
                }
            }
        }
    }
    var noise=max(cv_var(m),local_var*max(0.0,4.0-count)/3.0);
    if cv_settings.x == 2u {
        noise = local_var / count;
        if count == 2.0 {
            var pairs=denoise_pair_add(DenoisePairStats(vec2f(0.0),vec2f(0.0),0.0,0.0),vec2f(v,strict_previous));
            for(var y=-1;y<=1;y++){
                for(var x=-1;x<=1;x++){
                    if x==0 && y==0 {continue;}
                    let q=p+vec2i(x,y);
                    let oq=strict_pixel+vec2i(x,y);
                    if !cv_inside(q,dims) || !cv_inside(oq,dims) {continue;}
                    let rr=cv_receiver(q,dims);
                    let d=textureLoad(cv_depth,rr,0);
                    if d>=1.0 || textureLoad(cv_mask,rr,0).r!=id {continue;}
                    let nn=g1_normal_world(textureLoad(cv_normal,rr,0));
                    let qw=world_pos(cv_uv(rr,full),d);
                    if dot(n,nn)<0.9 || abs(dot(qw-world,n))>max(0.01,linear_depth(z)*0.005) {continue;}
                    let e=cv_raw_for_id(q,light);
                    if light!=63u && e==0u {continue;}
                    let prev_uv=cv_uv(rr,full)-textureLoad(cv_velocity,rr,0).xy*vec2f(0.5,-0.5);
                    if length(prev_uv*vec2f(dims)-vec2f(oq)-0.5)>1.0 {continue;}
                    let clip=frame.prev_view_proj*vec4f(qw,1.0);
                    if clip.w<=1e-8 {continue;}
                    let pd=clip.z/clip.w;
                    if pd<0.0 || pd>=1.0 {continue;}
                    for(var k=0u;k<cv_settings.y;k++){
                        let g=textureLoad(cv_old_g,oq,i32(k),0);
                        let om=textureLoad(cv_old_m,oq,i32(k),0);
                        let packed=u32(om.w);
                        let od=bitcast<f32>(g.x);
                        if cv_g_id(g)!=light || g.z!=id || packed/128u!=old_stamp || packed%128u==0u || od<0.0 || od>=1.0 {continue;}
                        if dot(oct_decode(unpack2x16unorm(g.y)),nn)<0.9 || abs(linear_depth(od)-linear_depth(pd))>max(0.02,linear_depth(pd)*0.015) {continue;}
                        pairs=denoise_pair_add(pairs,vec2f(cv_visibility(e),om.y));
                        break;
                    }
                }
            }
            noise=denoise_pair_estimate(pairs,noise);
        }
        m = vec2f(resolved, v);
    }
    let packed=light|(u32(round(clamp(resolved,0.0,1.0)*1023.0))<<6u)|(pack2x16float(vec2f(gap,0.0))<<16u);
    textureStore(cv_m,p,i32(layer),vec4f(m,noise,f32(stamp*128u+u32(count))));
    textureStore(cv_g,p,i32(layer),vec4u(bitcast<u32>(z),pack2x16unorm(oct_encode(n)),id,packed));
}

fn cv_signal(p: vec2i, layer: i32, g: vec4u) -> vec2f {
    let s=textureLoad(cv_input,p,layer,0);
    if cv_iteration.y!=0u { return vec2f(cv_g_vis(g),s.z); }
    return s.xy;
}
fn cv_penumbra(g: vec4u, uv: vec2f, dims: vec2i) -> f32 {
    let gap=contact_hit_distance(g.w);
    if gap<=0.0 { return 0.0; }
    let z=bitcast<f32>(g.x);
    let id=cv_g_id(g);
    var radius=gap*contact_sun_angle();
    if id!=63u {
        let dist=length(cv_lights[id-1u].pos_radius.xyz-world_pos(uv,z));
        radius=bitcast<f32>(cv_settings.z)*gap/max(dist-gap,0.001);
    }
    let half_height=frame.fog.z*select(linear_depth(z),1.0,frame.gi_accum.w>0.5);
    return clamp(radius*f32(dims.y)/max(2.0*half_height,0.0001),0.0,32.0);
}
fn cv_filter_pixel(gid: vec3u) {
    let dims=vec2i(textureDimensions(cv_guide));
    let p=vec2i(gid.xy);
    let layer=i32(gid.z);
    if !cv_inside(p,dims) || gid.z>=cv_settings.y { return; }
    let g=textureLoad(cv_guide,p,layer,0);
    let id=cv_g_id(g);
    let center=cv_signal(p,layer,g);
    let uv=cv_uv(p,dims);
    let radius=cv_penumbra(g,uv,dims);
    let guided=cv_settings.w!=0u;
    let stride=i32(cv_iteration.x);
    if id==0u || (guided && radius<0.75) {
        textureStore(cv_filtered,p,layer,vec4f(center,0.0,0.0)); return;
    }
    let n=oct_decode(unpack2x16unorm(g.y));
    let z=bitcast<f32>(g.x);
    let world=world_pos(uv,z);
    var sum=center.x*36.0;
    var variance=center.y*36.0*36.0;
    var weight=36.0;
    for(var y=-2;y<=2;y++) {
        for(var x=-2;x<=2;x++) {
            if x==0 && y==0 { continue; }
            let delta=vec2i(x,y)*stride;
            let q=p+delta;
            if !cv_inside(q,dims) { continue; }
            for(var k=0u;k<cv_settings.y;k++) {
                let ng=textureLoad(cv_guide,q,i32(k),0);
                if cv_g_id(ng)!=id || ng.z!=g.z { continue; }
                let nn=oct_decode(unpack2x16unorm(ng.y));
                let nd=bitcast<f32>(ng.x);
                let angle=dot(n,nn);
                let quv=cv_uv(q,dims);
                let plane=abs(dot(world_pos(quv,nd)-world,n));
                let tolerance=max(0.01,linear_depth(z)*0.005);
                if angle<0.85 || plane>tolerance { continue; }
                if guided && length(vec2f(delta))>min(radius,cv_penumbra(ng,quv,dims))+0.5 { continue; }
                let s=cv_signal(q,i32(k),ng);
                let sigma=max(0.02,sqrt(max(center.y+s.y,0.0))*bitcast<f32>(cv_iteration.z));
                var w=denoise_kernel(x,y)*denoise_normal_weight(angle,bitcast<f32>(cv_iteration.w))*exp(-plane/tolerance-abs(s.x-center.x)/sigma);
                if guided { w*=exp(-abs(contact_hit_distance(g.w)-contact_hit_distance(ng.w))/max(0.02,contact_hit_distance(g.w)*0.25)); }
                sum+=s.x*w; variance+=s.y*w*w; weight+=w;
                break;
            }
        }
    }
    textureStore(cv_filtered,p,layer,vec4f(sum/weight,variance/(weight*weight),0.0,0.0));
}
@compute @workgroup_size(8,8)
fn cs_contact_atrous(@builtin(global_invocation_id) gid: vec3u) {
    cv_filter_pixel(gid);
}
@compute @workgroup_size(8,8)
fn cs_contact_copy(@builtin(global_invocation_id) gid: vec3u) {
    if any(gid.xy >= textureDimensions(cv_guide)) || gid.z >= cv_settings.y { return; }
    let p = vec2i(gid.xy);
    let layer = i32(gid.z);
    let g = textureLoad(cv_guide, p, layer, 0);
    textureStore(cv_filtered, p, layer, vec4f(cv_signal(p, layer, g), 0.0, 0.0));
}
@compute @workgroup_size(8,8)
fn cs_contact_sparse(@builtin(workgroup_id) group: vec3u, @builtin(local_invocation_id) lane: vec3u) {
    let index = group.x + group.y * 256u;
    if index >= cv_tiles[0].x { return; }
    cv_filter_pixel(cv_tiles[index + 1u].xyz * vec3u(8u, 8u, 1u) + lane);
}
@compute @workgroup_size(8,8)
fn cs_contact_pack(@builtin(global_invocation_id) gid: vec3u) {
    let dims=textureDimensions(cv_guide);
    if any(gid.xy>=dims) { return; }
    let p=vec2i(gid.xy);
    var sun=255u;
    var local=vec4u(0u);
    for(var k=0u;k<cv_settings.y;k++) {
        let g=textureLoad(cv_guide,p,i32(k),0);
        let id=cv_g_id(g);
        if id==0u { continue; }
        let v=cv_signal(p,i32(k),g).x;
        let packed=(g.w&0xffff0000u)|u32(round(clamp(v,0.0,1.0)*255.0));
        if k==0u { sun=packed; } else { local[k-1u]=packed|(id<<8u); }
    }
    textureStore(cv_out_sun,p,vec4u(sun,0u,0u,0u));
    textureStore(cv_out_local,p,local);
}
