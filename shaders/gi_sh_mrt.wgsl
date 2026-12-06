// SH MRT contract: APV order L00, Y, Z, X; cosine-convolved E (not E/pi).
// RGBA16Float, signed linear HDR RGB. Alpha: L00 sample count (0=invalid),
// Y confidence [0,1], Z/X reserved zero.
#import "spherical_harmonics.wgsl"

struct GiShMrt {
    @location(0) l00: vec4f,
    @location(1) l1_y: vec4f,
    @location(2) l1_z: vec4f,
    @location(3) l1_x: vec4f,
}

fn gi_sh_pack(sh: ShL1Irradiance, sample_count: f32, confidence: f32) -> GiShMrt {
    return GiShMrt(
        vec4f(sh.coeff[0], sample_count),
        vec4f(sh.coeff[1], confidence),
        vec4f(sh.coeff[2], 0.0),
        vec4f(sh.coeff[3], 0.0),
    );
}

fn gi_sh_unpack(packed: GiShMrt) -> ShL1Irradiance {
    return ShL1Irradiance(array<vec3f, 4>(
        packed.l00.rgb, packed.l1_y.rgb, packed.l1_z.rgb, packed.l1_x.rgb,
    ));
}

// Shared finite-value and metadata guard for temporal/spatial SH consumers.
const SH_HISTORY_MAX: f32 = 32.0;

fn gi_sh_l00_valid(l00: vec4f) -> bool {
    return l00.a >= 1.0 && l00.a <= SH_HISTORY_MAX && all(abs(l00) <= vec4f(65504.0));
}

fn gi_sh_valid(s: GiShMrt) -> bool {
    return gi_sh_l00_valid(s.l00)
        && all(abs(s.l1_y) <= vec4f(65504.0))
        && all(abs(s.l1_z) <= vec4f(65504.0))
        && all(abs(s.l1_x) <= vec4f(65504.0))
        && s.l1_y.a >= 0.0 && s.l1_y.a <= 1.0;
}
