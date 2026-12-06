// Live triangle arena and optional raster vertex lookup, published after the
// existing RT payload. No second vertex buffer or GPU -> CPU transfer.
@group(1) @binding(30) var<storage, read> sg_shared_vertices: array<vec4f>;

struct SgSharedVertex {
    position: vec3f,
    normal: vec3f,
    tangent: vec3f,
    previous: vec3f,
    valid: bool,
}

fn sg_shared_vertex(oi: u32, vi: u32, lod: u32) -> SgSharedVertex {
    var result = SgSharedVertex(vec3f(0.0), vec3f(0.0), vec3f(0.0), vec3f(0.0), false);
    let len = arrayLength(&sg_shared_vertices);
    if len == 0u { return result; }
    let h = sg_shared_vertices[0];
    let spheres = u32(h.x);
    let boxes = u32(h.y);
    let prefix = u32(h.w);
    if spheres > len || boxes > len || prefix >= len { return result; }
    if spheres + boxes > (len - prefix) / 3u { return result; }
    let base = prefix + 3u * (spheres + boxes);
    if base >= len { return result; }
    let rt = bitcast<vec4u>(sg_shared_vertices[base]);
    if rt.x != 0x47525434u || rt.z == 0u || rt.z >= len - base { return result; }
    var map = base + rt.z;
    let wide = bitcast<vec4u>(sg_shared_vertices[map]);
    if wide.x == 0x47525739u {
        if wide.w==0u || wide.w>=len-map {return result;}
        map+=wide.w;
    }
    let header = bitcast<vec4u>(sg_shared_vertices[map]);
    if header.x != 0x47564431u || oi >= header.y || header.y >= len - map {
        return result;
    }
    let v = bitcast<vec4u>(sg_shared_vertices[map + 1u + oi]);
    if v.x == 0u || v.x >= rt.z || vi >= v.y || v.z != lod {
        return result;
    }
    if v.y > (rt.z - v.x) / 4u { return result; }
    let slot = base + v.x + vi * 4u;
    result.position = sg_shared_vertices[slot].xyz;
    result.normal = sg_shared_vertices[slot + 1u].xyz;
    result.tangent = sg_shared_vertices[slot + 2u].xyz;
    result.previous = result.position;
    if header.w != 0u && v.w > rt.z && v.w < len - base {
        let previous = base + v.w;
        if previous > map + header.y && v.y <= (len - previous) / 4u {
            result.previous = sg_shared_vertices[previous + vi * 4u].xyz;
        }
    }
    result.valid = true;
    return result;
}
