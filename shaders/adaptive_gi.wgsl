// Opt-in WebRay diffuse estimator. Three vec4s per pixel per bank:
// [world.xyz, opaque receiver ID24], [irradiance RGB mean, effective fresh count],
// [oct normal, E[luminance^2], stamp+1]. Spatially borrowed values NEVER publish.
// Both lanes independently plan from the same previous, immutable bank.
struct AgiReceiver { p: vec3f, n: vec3f, id: u32 }
struct AgiHistory { p: vec3f, n: vec3f, rgb: vec3f, count: f32, square: f32 }
fn agi_addr(dims: vec2u, px: vec2u, stamp: u32) -> u32 {
    let count = dims.x * dims.y;
    return count + 1u + 3u * ((stamp & 1u) * count + px.y * dims.x + px.x);
}
fn agi_id(px: vec2u) -> u32 {
    let mask = textureLoad(g_mask, vec2i(px), 0).x;
    if (mask & (MASK_BIT_FORWARD | MASK_BIT_ALPHA_HASH | 1u)) != 0u { return 0u; }
    return (mask >> 1u) & 0x00ffffffu;
}
fn agi_luma(c: vec3f) -> f32 { return dot(c, vec3f(0.2126, 0.7152, 0.0722)); }
fn agi_receiver(px: vec2u, dims: vec2u) -> AgiReceiver {
    var r: AgiReceiver;
    if any(px >= dims) { return r; }
    let depth = textureLoad(g_depth, vec2i(px), 0);
    if !(depth < 1.0) { return r; }
    r.id = agi_id(px);
    if r.id != 0u {
        r.p = world_pos((vec2f(px) + 0.5) / vec2f(dims), depth);
        r.n = g1_normal_world(textureLoad(g_normal_rough, vec2i(px), 0));
    }
    return r;
}
fn agi_radius(r: AgiReceiver, dims: vec2u) -> f32 {
    // Limit world-space leakage even at a grazing angle or huge distances.
    let z = abs((frame.view * vec4f(r.p, 1.0)).z);
    let proj = frame.view_proj * frame.inv_view;
    return clamp(3.0 * z / max(1.0, abs(proj[1].y) * f32(dims.y)), 0.002, 0.12);
}
fn agi_prior(r: AgiReceiver, dims: vec2u, previous: u32, enabled: bool) -> AgiHistory {
    var h: AgiHistory;
    if !enabled || r.id == 0u { return h; }
    let clip = frame.prev_view_proj * vec4f(r.p, 1.0);
    if !(clip.w > 0.0 && clip.z >= 0.0 && clip.z <= clip.w) { return h; }
    let uv = (clip.xy / clip.w) * vec2f(0.5, -0.5) + 0.5;
    if !all(uv >= vec2f(0.0)) || !all(uv < vec2f(1.0)) { return h; }
    let i = agi_addr(dims, vec2u(uv * vec2f(dims)), previous);
    let geom = pt_sample[i];
    let stat = pt_sample[i + 2u];
    if geom.w != f32(r.id) || stat.w != f32(previous + 1u) { return h; }
    let delta = geom.xyz - r.p;
    let radius = agi_radius(r, dims);
    let n = oct_decode(stat.xy);
    if !(dot(delta, delta) <= radius * radius && dot(n, r.n) >= 0.995
        && abs(dot(delta, r.n)) <= radius * 0.06 + 0.0001) { return h; }
    let val = pt_sample[i + 1u];
    if !(val.w >= 1.0 && val.w <= 32.0 && stat.z >= 0.0 && stat.z < 1e28)
        || !all(abs(val.rgb) < vec3f(1e14)) { return h; }
    h.p = geom.xyz; h.n = n; h.rgb = val.rgb; h.count = val.w; h.square = stat.z;
    return h;
}
fn agi_stable(h: AgiHistory) -> bool {
    if h.count < 12.0 { return false; }
    let mu = agi_luma(h.rgb);
    let var_y = max(0.0, h.square - mu * mu);
    let tol = 0.12 * max(mu, 0.10);
    return var_y <= tol * tol * h.count;
}
// A rejected receiver cannot consume spatial history or a donated ray. Both
// receiver/prior lookups are pure reads; skipping them does not publish state.
fn agi_needs_neighbor(h: AgiHistory) -> bool { return h.count > 0.0; }
fn agi_budget(a: AgiHistory, b: AgiHistory) -> u32 {
    // Invalid/revealed/cold remains full-rate. Stable lanes lend only their own
    // three rays. A mature high-variance partner may spend them; odd edges
    // receive an invalid partner. In all cases a pair spends at most 2*4.
    if agi_stable(a) { return 1u; }
    if a.count >= 12.0 && agi_stable(b) { return 7u; }
    return PT_INDIRECT_RAYS;
}

// Conservative overlap of a CLOSED segment with an expanded AABB. No "near"
// clipping: blockers inside either endpoint or parallel to a slab are retained.
fn agi_box(a: vec3f, d: vec3f, lo: vec3f, hi: vec3f) -> bool {
    var t0 = 0.0; var t1 = 1.0;
    for (var k = 0u; k < 3u; k++) {
        let low = lo[k] - 0.00001; let high = hi[k] + 0.00001;
        if abs(d[k]) < 1e-8 {
            if (max(a[k], a[k] + d[k]) < low || min(a[k], a[k] + d[k]) > high) { return false; }
        } else {
            let l = (low - a[k]) / d[k]; let h = (high - a[k]) / d[k];
            t0 = max(t0, min(l, h)); t1 = min(t1, max(l, h));
            if t0 > t1 { return false; }
        }
    }
    return true;
}
fn agi_proxy_blocked(a: vec3f, b: vec3f) -> bool {
    let h = vec3u(proxies[0].xyz);
    if h.z == 0u { return false; }
    let base = 1u + h.x + 4u * h.y;
    let d = b - a;
    var stack: array<u32, 48>; stack[0] = 0u; var sp = 1u;
    while sp > 0u {
        sp--; let node = stack[sp];
        if node >= h.z { return true; }
        let lo = proxies[base + node * 2u]; let hi = proxies[base + node * 2u + 1u];
        let intersects=agi_box(a,d,lo.xyz,hi.xyz);
        // Classification is closed at both endpoints. A donor already inside a terrain
        // heightfield is unsafe even when its horizontal chord never crosses the surface.
        let check_columns=proxy_has_terrain(proxies[0]) &&
            ((all(a.xz>=lo.xz)&&all(a.xz<=hi.xz)&&a.y<=hi.y)
             || (all(b.xz>=lo.xz)&&all(b.xz<=hi.xz)&&b.y<=hi.y));
        if !intersects && !check_columns {continue;}
        if lo.w >= 0.0 {
            if sp + 2u > 48u { return true; }
            stack[sp] = proxy_left_child(node, lo.w); stack[sp+1u] = u32(hi.w); sp += 2u;
        } else {
            let ids = proxies[base + node * 2u + 2u];
            for (var k=0u; k<u32(hi.w); k++) {
                let id = u32(ids[k]);
                if id < h.x {
                    let s = proxies[1u+id];
                    let t = clamp(dot(s.xyz-a,d)/max(dot(d,d),1e-20),0.0,1.0);
                    if distance(a+t*d,s.xyz) <= s.w+0.00001 { return true; }
                } else {
                    if id >= h.x+h.y { return true; }
                    let o=1u+h.x+4u*(id-h.x);
                    let tile=proxy_terrain_tile(o);
                    if tile!=0u {
                        let length_d=length(d);
                        if terrain_reuse_blocked(tile,a) || terrain_reuse_blocked(tile,b) || terrain_near(tile,a,0.00001)
                            || terrain_near(tile,b,0.00001) {return true;}
                        if length_d>0.0 && terrain_occluded(tile,a,d/length_d,0.0,length_d) {return true;}
                        continue;
                    }
                    let inv=mat4x4f(proxies[o],proxies[o+1u],proxies[o+2u],proxies[o+3u]);
                    if intersects && agi_box((inv*vec4f(a,1.0)).xyz,(inv*vec4f(d,0.0)).xyz,
                               vec3f(-0.5),vec3f(0.5)) { return true; }
                }
            }
        }
    }
    return false;
}
fn agi_connected(a: AgiReceiver, other: AgiReceiver, h: AgiHistory, dims: vec2u) -> bool {
    if a.id == 0u || a.id != other.id || h.count < 12.0 || dot(a.n,h.n) < 0.998 { return false; }
    let delta = h.p - a.p;
    let radius = agi_radius(a, dims);
    let len = length(delta);
    if !(len > 0.0002 && len <= radius && abs(dot(a.n,delta)) <= 0.0001+radius*0.03) { return false; }
    let src = a.p + 0.01 * a.n; let dst = h.p + 0.01 * h.n;
    if rt_enabled() {
        let chord = dst-src; let dist = length(chord);
        if dist <= 2.0 * RT_MIN_T { return false; }
        // Extend endpoints so the numerical ray start epsilon cannot hide a blocker.
        let dir = chord / dist;
        return !trace_any(Ray(src-dir*RT_MIN_T,dir,RT_MIN_T,dist+2.0*RT_MIN_T,RT_GEOMETRY_MASK,0.0,0.0));
    }
    return !agi_proxy_blocked(src, dst);
}
fn agi_indirect(px: vec2u, dims: vec2u, p: vec3f, n: vec3f, albedo: vec3f,
                state: ptr<function,u32>, config: vec4f) -> vec4f {
    let stamp = u32(config.x); let prev = (stamp + 0xfffffu) & 0xfffffu;
    let r = AgiReceiver(p, n, agi_id(px));
    let h = agi_prior(r,dims,prev,config.y > 0.0);
    var other: AgiReceiver;
    var neighbor: AgiHistory;
    if agi_needs_neighbor(h) {
        other = agi_receiver(vec2u(px.x ^ 1u, px.y),dims);
        neighbor = agi_prior(other,dims,prev,true);
    }
    let rays = agi_budget(h,neighbor);
    var sum = vec3f(0.0); var ss = 0.0;
    for (var i=0u; i<rays; i++) {
        let dir = cosine_hemisphere(n,state);
        let sample = trace_path_budget(p+n*0.01,dir,state,max(MAX_BOUNCES,1u)-1u);
        sum += sample;
        let y=agi_luma(sample); ss += y*y;
    }
    let addr = agi_addr(dims,px,stamp);
    let weight = f32(rays);
    var keep = min(h.count,32.0-weight);
    if !all(abs(sum)<vec3f(1e14)) || !(ss < 1e28) {
        pt_sample[addr+2u]=vec4f(0.0);
        return vec4f(0.0,0.0,0.0,16.0+weight);
    }
    let total = keep+weight;
    let mean = (sum+h.rgb*keep)/total;
    let square=(ss+h.square*keep)/total;
    pt_sample[addr] = vec4f(p,f32(r.id));
    pt_sample[addr+1u] = vec4f(mean,total);
    pt_sample[addr+2u] = vec4f(oct_encode(n),square,f32(stamp+1u));
    var estimate=mean;
    var code=16u+rays+select(0u,16u,keep>0.0);
    // One neighboring sample-equivalent, never counted in next-frame moments.
    // Agreement + exact short-chord visibility restrict transport across
    // discontinuities; incoming radiance is still a local approximation.
    if keep>0.0 && neighbor.count>=12.0
       && all(abs(h.rgb-neighbor.rgb) <= vec3f(0.04)+0.25*max(h.rgb,neighbor.rgb))
       && agi_connected(r,other,neighbor,dims) {
        estimate=(mean*total+neighbor.rgb)/(total+1.0);
        code+=32u;
    }
    return vec4f(albedo*estimate,f32(code));
}
