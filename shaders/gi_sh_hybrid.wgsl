// Hybrid diffuse GI: a convex blend in physical irradiance units E.
// APV L2 is evaluated at the same final world normal as dynamic SH L1.
#import "probe_sampling.wgsl"
#import "gi_sh_resolve.wgsl"

@group(3) @binding(0) var<uniform> probe_table: ProbeTable;
@group(3) @binding(1) var<storage, read> probe_sh: array<f32>;

struct HybridProbeSample {
    irradiance: vec3f,
    coverage: f32,
}

// Reuse the legacy trilinear SH L2 evaluation. Unlike probe_irradiance,
// retain absolute edge coverage after normalizing overlapping volumes.
fn hybrid_probe_sample(world: vec3f, n: vec3f) -> HybridProbeSample {
    var sum = vec3f(0.0);
    var total = 0.0;
    var coverage = 0.0;
    let count = min(probe_volume_count(), PROBE_MAX_ENTRIES);
    let atlas_count = arrayLength(&probe_sh) / 27u;
    for (var i = 0u; i < count; i++) {
        let m = probe_table.items[i];
        // Validate metadata before division, integer conversion or indexing.
        if !(m.dims.w > 0.5 && all(m.dims.xyz >= vec3f(2.0))
            && all(m.dims.xyz <= vec3f(f32(atlas_count)))
            && all(m.spacing.xyz > vec3f(0.0))
            && all(m.spacing.xyz < vec3f(1e20))
            && all(abs(m.origin.xyz) < vec3f(1e20))
            && m.sh_offset.x >= 0.0 && m.sh_offset.x < f32(atlas_count)) { continue; }
        let dims = vec3u(m.dims.xyz);
        let first = u32(m.sh_offset.x);
        let remaining = atlas_count - first;
        // Division guards against integer multiplication overflow.
        if dims.x > remaining / dims.y / dims.z { continue; }
        let g = (world - m.origin.xyz) / m.spacing.xyz;
        if !(all(g >= vec3f(0.0)) && all(g <= m.dims.xyz - 1.0)) { continue; }
        let inside = min(g, m.dims.xyz - 1.0 - g) * m.spacing.xyz;
        let w = clamp(min(inside.x, min(inside.y, inside.z)) / PROBE_FADE, 0.0, 1.0);
        if w <= 0.0 { continue; }
        let e = volume_irradiance(m, world, n);
        if !all(abs(e) < vec3f(1e20)) { continue; }
        sum += e * w;
        total += w;
        coverage = max(coverage, w);
    }
    if total > 0.0 {
        return HybridProbeSample(sum / total, coverage);
    }
    return HybridProbeSample(vec3f(0.0), 0.0);
}

// A valid black sample remains valid. Confidence measures convergence, not
// brightness. At full dynamic confidence APV is never added; outside APV,
// preserve the existing dynamic/proxy/sky estimate even at low confidence.
fn gi_sh_hybrid_mix(dynamic: GiShResolve, apv: HybridProbeSample, fallback: vec3f) -> vec3f {
    let base = select(fallback, dynamic.irradiance, dynamic.valid);
    let confidence = select(0.0, clamp(dynamic.confidence, 0.0, 1.0), dynamic.valid);
    let apv_weight = clamp(apv.coverage, 0.0, 1.0) * (1.0 - confidence);
    return mix(base, apv.irradiance, apv_weight);
}

fn gi_sh_hybrid(dynamic: GiShResolve, world: vec3f, n: vec3f, fallback: vec3f) -> vec3f {
    // Converged pixels and scenes without APV skip all volume/atlas reads.
    if dynamic.valid && dynamic.confidence >= 1.0 { return dynamic.irradiance; }
    if !probe_has_volume() { return select(fallback, dynamic.irradiance, dynamic.valid); }
    return gi_sh_hybrid_mix(dynamic, hybrid_probe_sample(world, n), fallback);
}
