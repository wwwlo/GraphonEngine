// Directional GI: real orthonormal SH, world-space unit directions.
// APV order: [1, y, z, x, xy, yz, 3z²-1, xz, x²-y²].
// Coefficients are signed, linear HDR RGB. No albedo, AO or 1/pi here.
// Radiance: integral L(w) Y(w) dw. Irradiance: cosine-convolved radiance.
// Keep the types distinct so the cosine kernel cannot be applied twice.
const SH_PI: f32 = 3.141592653589793;
const SH_FOUR_PI: f32 = 4.0 * SH_PI;
const SH_Y00: f32 = 0.282095;
const SH_Y1: f32 = 0.488603;
const SH_Y2_CROSS: f32 = 1.092548;
const SH_Y20: f32 = 0.315392;
const SH_Y22: f32 = 0.546274;

struct ShL1Radiance {
    coeff: array<vec3f, 4>,
}

struct ShL1Irradiance {
    coeff: array<vec3f, 4>,
}

struct ShL2Irradiance {
    coeff: array<vec3f, 9>,
}

fn sh_l1_basis(direction: vec3f) -> vec4f {
    return vec4f(SH_Y00, SH_Y1 * direction.yzx);
}

fn sh_l2_basis(direction: vec3f) -> array<f32, 9> {
    let l1 = sh_l1_basis(direction);
    let x = direction.x;
    let y = direction.y;
    let z = direction.z;
    return array<f32, 9>(
        l1.x, l1.y, l1.z, l1.w,
        SH_Y2_CROSS * x * y,
        SH_Y2_CROSS * y * z,
        SH_Y20 * (3.0 * z * z - 1.0),
        SH_Y2_CROSS * x * z,
        SH_Y22 * (x * x - y * y),
    );
}

// One Monte Carlo sample, NOT the final average. PDF is per steradian.
// For hemisphere sampling this estimates the field extended by zero to the
// unsampled hemisphere; no knowledge of the hidden hemisphere is implied.
// Inputs are finite radiance and unit direction. Reject invalid PDF/reciprocal.
fn sh_l1_project(radiance: vec3f, direction: vec3f, pdf: f32) -> ShL1Radiance {
    var result: ShL1Radiance;
    if !(pdf > 0.0 && pdf <= 3.402823e38) {
        return result;
    }
    let inv_pdf = 1.0 / pdf;
    if !(inv_pdf <= 3.402823e38) {
        return result;
    }
    let basis = sh_l1_basis(direction);
    for (var i = 0u; i < 4u; i++) {
        result.coeff[i] = radiance * (basis[i] * inv_pdf);
    }
    return result;
}

// Lambertian cosine convolution, unnormalized irradiance E (not E/pi).
fn sh_l1_convolve_cosine(sh: ShL1Radiance) -> ShL1Irradiance {
    var result: ShL1Irradiance;
    result.coeff[0] = sh.coeff[0] * SH_PI;
    for (var i = 1u; i < 4u; i++) {
        result.coeff[i] = sh.coeff[i] * (2.0 * SH_PI / 3.0);
    }
    return result;
}

// Linear, unclamped evaluation: clamp reconstructed E only at final lighting
// resolve, after interpolation, then multiply by diffuse reflectance / pi.
fn sh_l1_evaluate(sh: ShL1Irradiance, normal: vec3f) -> vec3f {
    let basis = sh_l1_basis(normal);
    var result = vec3f(0.0);
    for (var i = 0u; i < 4u; i++) {
        result += sh.coeff[i] * basis[i];
    }
    return result;
}

fn sh_l2_evaluate(sh: ShL2Irradiance, normal: vec3f) -> vec3f {
    let basis = sh_l2_basis(normal);
    var result = vec3f(0.0);
    for (var i = 0u; i < 9u; i++) {
        result += sh.coeff[i] * basis[i];
    }
    return result;
}

// Legacy APV bake stores mean(L * Y * cosine kernel), i.e. E coefficients
// divided by 4*pi. Its existing evaluation multiplies by 4*pi. Convert once
// at the boundary; never convolve APV a second time.
fn sh_l2_from_apv(legacy: array<vec3f, 9>) -> ShL2Irradiance {
    var result: ShL2Irradiance;
    for (var i = 0u; i < 9u; i++) {
        result.coeff[i] = legacy[i] * SH_FOUR_PI;
    }
    return result;
}

fn sh_l2_to_l1(sh: ShL2Irradiance) -> ShL1Irradiance {
    var result: ShL1Irradiance;
    for (var i = 0u; i < 4u; i++) {
        result.coeff[i] = sh.coeff[i];
    }
    return result;
}

// Blend irradiance coefficients, not evaluated/clamped colors. Weight in [0,1].
fn sh_l1_lerp(a: ShL1Irradiance, b: ShL1Irradiance, weight: f32) -> ShL1Irradiance {
    var result: ShL1Irradiance;
    for (var i = 0u; i < 4u; i++) {
        result.coeff[i] = mix(a.coeff[i], b.coeff[i], weight);
    }
    return result;
}