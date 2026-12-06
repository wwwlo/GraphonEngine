// A 50/50 mixture of uniform and cosine hemisphere sampling. Invert the
// mixture CDF F(z) = (z + z*z)/2, z=cos(theta). Its PDF is bounded away
// from zero, including grazing directions; one ray estimates all bands.
// Input directions are unit world-space vectors, u in [0,1].
struct GiShRay {
    direction: vec3f,
    pdf: f32,
}

fn gi_sh_hemisphere(n: vec3f, u: f32, phi: f32) -> GiShRay {
    let z = 0.5 * (sqrt(1.0 + 8.0 * clamp(u, 0.0, 1.0)) - 1.0);
    let r = sqrt(max(0.0, 1.0 - z * z));
    let up = select(vec3f(0.0, 0.0, 1.0), vec3f(1.0, 0.0, 0.0), abs(n.z) > 0.9);
    let tangent = normalize(cross(up, n));
    let bitangent = cross(n, tangent);
    let direction = normalize(tangent * (r * cos(phi)) + bitangent * (r * sin(phi)) + n * z);
    return GiShRay(direction, (0.25 + 0.5 * z) / SH_PI);
}
