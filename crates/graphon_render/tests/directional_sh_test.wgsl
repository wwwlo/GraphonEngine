// Test-only compute entry point; no engine frame bindings.
@group(0) @binding(0) var<storage, read_write> results: array<vec4f, 14>;

fn write_result(i: u32, v: vec3f) {
    results[i] = vec4f(v, 0.0);
}

@compute @workgroup_size(1)
fn cs_test() {
    let axes = array<vec3f, 6>(
        vec3f(1,0,0), vec3f(-1,0,0), vec3f(0,1,0),
        vec3f(0,-1,0), vec3f(0,0,1), vec3f(0,0,-1),
    );
    let color = vec3f(1.0, 0.5, 2.0);
    var constant: ShL1Radiance;
    var linear: ShL1Radiance;
    for (var k = 0u; k < 6u; k++) {
        let d = axes[k];
        let a = sh_l1_project(color, d, 1.0 / SH_FOUR_PI);
        let b = sh_l1_project(color * (1.0 + dot(d, vec3f(0.2, 0.3, 0.4))), d, 1.0 / SH_FOUR_PI);
        for (var i = 0u; i < 4u; i++) {
            constant.coeff[i] += a.coeff[i] / 6.0;
            linear.coeff[i] += b.coeff[i] / 6.0;
        }
    }
    let e_constant = sh_l1_convolve_cosine(constant);
    let e_linear = sh_l1_convolve_cosine(linear);
    write_result(0u, sh_l1_evaluate(e_constant, normalize(vec3f(1,2,3))));
    write_result(1u, sh_l1_evaluate(e_linear, axes[0]));
    write_result(2u, sh_l1_evaluate(e_linear, axes[3]));
    write_result(3u, sh_l1_evaluate(e_linear, axes[4]));
    // Projection of a negative X direction must preserve signed X coefficient.
    write_result(4u, sh_l1_project(color, axes[1], 1.0 / (2.0 * SH_PI)).coeff[3]);
    write_result(5u, sh_l1_project(color, axes[0], 0.0).coeff[0]);
    var legacy: array<vec3f, 9>;
    for (var i = 0u; i < 9u; i++) {
        legacy[i] = color * (f32(i) - 3.0) * 0.03;
    }
    let apv = sh_l2_from_apv(legacy);
    let normal = normalize(vec3f(1,2,3));
    write_result(6u, sh_l2_evaluate(apv, normal));
    let apv_l1 = sh_l2_to_l1(apv);
    write_result(7u, sh_l1_evaluate(apv_l1, normal));
    write_result(8u, sh_l1_evaluate(sh_l1_lerp(e_constant, apv_l1, 0.25), normal));
    // No early clamping: negative reconstructed values are valid intermediates.
    var negative: ShL1Irradiance;
    negative.coeff[0] = -color;
    write_result(9u, sh_l1_evaluate(negative, normal));

    // GPU evaluation of the actual mixed sampler. Midpoint stratification
    // provides deterministic quadrature over its CDF, not random tolerance.
    var moments = vec3f(0.0);
    var hemi_sh: ShL1Radiance;
    var errors = vec3f(0.0);
    let hemisphere_normal = vec3f(0.0, 0.0, -1.0);
    for (var k = 0u; k < 1024u; k++) {
        let u = (f32(k) + 0.5) / 1024.0;
        let phi = 2.399963 * f32(k);
        let ray = gi_sh_hemisphere(hemisphere_normal, u, phi);
        let z = dot(hemisphere_normal, ray.direction);
        moments += vec3f(1.0, z, z * z) / (SH_PI * ray.pdf * 1024.0);
        let projected = sh_l1_project(color, ray.direction, ray.pdf);
        for (var i = 0u; i < 4u; i++) {
            hemi_sh.coeff[i] += projected.coeff[i] / 1024.0;
        }
        // Include all six axial normals to exercise tangent basis poles.
        for (var i = 0u; i < 6u; i++) {
            let r = gi_sh_hemisphere(axes[i], u, phi);
            let cosine = dot(axes[i], r.direction);
            errors = max(errors, vec3f(abs(length(r.direction) - 1.0),
                max(-cosine, 0.0), abs(r.pdf * SH_PI - (0.25 + 0.5 * cosine))));
        }
    }
    write_result(10u, moments);
    write_result(11u, errors);
    let hemi_e = sh_l1_convolve_cosine(hemi_sh);
    write_result(12u, sh_l1_evaluate(hemi_e, hemisphere_normal) / SH_PI);
    write_result(13u, sh_l1_evaluate(hemi_e, -hemisphere_normal) / SH_PI);
}