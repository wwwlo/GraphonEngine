#import "transport_hash.wgsl"
// Reuse a single diffuse-hemisphere contribution, never an accumulated output.
// One owner per 4x4 quadrant publishes its first *fresh* path. Readers only
// inspect the other bank and stamp; a queue-ordered frame boundary publishes
// links without atomics, divergent barriers or cross-workgroup spin locks.
struct TransportContact {
    candidate: u32, // accepted record; no geometry results are cached here
    dims: vec2u,
    stamp: u32,
    lookup: bool,
    direction: vec3f,
    albedo: vec3f,
    material: f32, // exactly representable packed backend/metallic/roughness
    cone: vec2f, // width and spread propagated to the outgoing bounce
    collect_contact: bool,
    used: bool,
    t: f32,
    identity: vec3u,
    normal: vec3f,
}

fn transport_bsdf(metallic: f32, roughness: f32, domain: u32) -> f32 {
    let q = vec2u(round(clamp(vec2f(metallic,roughness), vec2f(0.0), vec2f(1.0))*255.0));
    return f32((domain<<16u) | (q.y<<8u) | q.x);
}

// Called only after intersecting the current ray with the exact scene. The
// previous segment cannot hide a new foreground primitive. Only downstream
// diffuse radiance is approximated, never the first hit or ray visibility.
fn transport_confirm(contact: ptr<function, TransportContact>, endpoint: vec3f) -> bool {
    if !(*contact).lookup || !((*contact).t > 0.0) || !all(abs(endpoint) < vec3f(1e8)) { return false; }
    let dims = (*contact).dims;
    let grid = (dims + 7u) / 8u;
    let sources = grid.x * grid.y * 4u;
    let count = sources * 2u;
    let prev = ((*contact).stamp + 0xfffffu) & 0xfffffu;
    let bank = prev & 1u;
    let base = dims.x * dims.y + 1u;
    let buckets = (base + 2u * sources * 7u) * 4u;
    let cell = transport_cell(endpoint);
    let at = buckets + bank * count + transport_address(cell, (*contact).identity, count);
    let value = u32(pt_sample[at / 4u][at & 3u]);
    if value == 0u || value > sources { return false; }
    let rec = base + (bank * sources + value - 1u) * 7u;
    if pt_sample[rec].w != f32(prev+1u) { return false; }
    let low = pt_sample[rec + 4u];
    let high = pt_sample[rec + 5u];
    let identity = vec3u(low.xyz) | (vec3u(high.xyz) << vec3u(16u));
    if any(identity != (*contact).identity)
        || !(dot((*contact).normal, oct_decode(vec2f(low.w, high.w))) >= 0.995) { return false; }
    let source = pt_sample[rec].xyz + pt_sample[rec + 1u].xyz * 0.01;
    let previous_end = source + pt_sample[rec + 2u].xyz * pt_sample[rec + 3u].w;
    let bsdf = pt_sample[rec + 6u];
    let saved_cone = vec2f(pt_sample[rec+1u].w, pt_sample[rec+2u].w);
    let cone_tolerance = 1e-5 + 0.05 * min(saved_cone, (*contact).cone);
    if any(transport_cell(previous_end) != cell)
        || !(dot((*contact).direction, pt_sample[rec + 2u].xyz) >= 0.96)
        || !all(abs((*contact).albedo - bsdf.rgb) <= vec3f(0.015))
        || (*contact).material != bsdf.w
        || !all(abs((*contact).cone - saved_cone) <= cone_tolerance) { return false; }
    let delta = endpoint - previous_end;
    if !(dot(delta, delta) <= 0.01 && abs(dot(delta, (*contact).normal)) <= 0.008) { return false; }
    (*contact).candidate = rec;
    (*contact).used = true;
    return true;
}

fn transport_record(dims: vec2u, tile: vec2u, slot: u32, bank: u32) -> u32 {
    let grid = (dims + 7u) / 8u;
    return dims.x * dims.y + 1u
        + ((bank * grid.x * grid.y + tile.y * grid.x + tile.x) * 4u + slot) * 7u;
}

fn transport_indirect(px: vec2u, dims: vec2u, p: vec3f, n: vec3f, albedo: vec3f,
                      state: ptr<function, u32>, config: vec4f) -> vec4f {
    let mask = textureLoad(g_mask, vec2i(px), 0).x;
    let id = mask >> 1u;
    let identified = (id & 0x00ffffffu) != 0u && (mask & MASK_BIT_ALPHA_HASH) == 0u;
    let stamp = u32(config.x);
    let origin = p + n * 0.01;
    let budget = max(MAX_BOUNCES, 1u) - 1u;
    let owner = all((px & vec2u(3u)) == vec2u(0u));
    let lane = (px.x & 7u) / 4u + 2u * ((px.y & 7u) / 4u);
    var sum = vec3f(0.0);
    var status = select(3.0, 1.0, config.y > 0.0);
    for (var i = 0u; i < PT_INDIRECT_RAYS; i++) {
        let dir = cosine_hemisphere(n, state);
        var contact: TransportContact;
        contact.lookup = i == PT_INDIRECT_RAYS - 1u && config.y > 0.0 && identified;
        contact.dims = dims;
        contact.stamp = stamp;
        contact.direction = dir;
        contact.collect_contact = (owner && i == 0u) || contact.lookup;
        let sample = trace_path_link(origin, dir, state, budget, &contact);
        if contact.used { status = 2.0; }
        sum += sample;
        if i == 0u && owner {
            let rec = transport_record(dims, px / 8u, lane, stamp & 1u);
            let usable = identified && contact.t > 0.0 && all(abs(sample) < vec3f(1e20));
            pt_sample[rec] = vec4f(p, select(0.0, f32(stamp + 1u), usable));
            pt_sample[rec + 1u] = vec4f(n, contact.cone.x);
            pt_sample[rec + 2u] = vec4f(dir, contact.cone.y);
            pt_sample[rec + 3u] = vec4f(sample, contact.t);
            if usable {
                let enc = oct_encode(contact.normal);
                pt_sample[rec + 4u] = vec4f(vec3f(contact.identity & vec3u(0xffffu)), enc.x);
                pt_sample[rec + 5u] = vec4f(vec3f(contact.identity >> vec3u(16u)), enc.y);
                pt_sample[rec + 6u] = vec4f(contact.albedo, contact.material);
            }
        }
    }
    return vec4f(albedo * (sum / f32(PT_INDIRECT_RAYS)), status);
}
