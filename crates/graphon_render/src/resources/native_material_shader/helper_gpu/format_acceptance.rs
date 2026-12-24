//! Native material sampling conformance: legal BC blocks, independently
//! decoded HDR endpoints, color/data role transfer, filtering and hot reload.
use super::{
    sample_on_pipeline_with_params, sample_pipeline, FrameResources, TextureLibrary, TextureRole,
};
use crate::textures::{
    NativeTextureFormat as F, NativeTextureMip, NativeTexturePayload, TextureAsset,
};
use wgpu::*;

type Pixel = [f32; 4];
#[derive(Clone)]
struct Case {
    name: &'static str,
    format: F,
    srgb: bool,
    code: u32,
    data_code: u32,
    blocks: [Vec<u8>; 2],
    extent: [u32; 2],
    decoded: [Pixel; 2],
}
fn unorm(rgba: [u8; 4]) -> Pixel {
    rgba.map(|v| v as f32 / 255.)
}
fn srgb(p: Pixel) -> Pixel {
    let cv = |x: f32| {
        if x <= 0.04045 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        }
    };
    [cv(p[0]), cv(p[1]), cv(p[2]), p[3]]
}
fn bc_color(r: u16, g: u16, b: u16) -> Vec<u8> {
    let endpoint = (r << 11) | (g << 5) | b;
    let [lo, hi] = endpoint.to_le_bytes();
    vec![lo, hi, 0, 0, 0, 0, 0, 0]
}
fn bc_alpha(a: u8) -> Vec<u8> {
    vec![a, a, 0, 0, 0, 0, 0, 0]
}
fn bc7(rgba: [u8; 4]) -> Vec<u8> {
    // Mode 6, identical endpoints, P bits zero, all indices zero.
    let mut bits = 1u128 << 6;
    let mut shift = 7;
    for v in rgba {
        assert_eq!(v % 2, 0);
        for _ in 0..2 {
            bits |= u128::from(v / 2) << shift;
            shift += 7;
        }
    }
    bits.to_le_bytes().to_vec()
}
fn cases() -> Vec<Case> {
    let mut cases = Vec::new();
    let mut push = |name, format, srgb, code, data_code, blocks, decoded| {
        cases.push(Case {
            name,
            format,
            srgb,
            code,
            data_code,
            blocks,
            extent: [4, 4],
            decoded,
        })
    };
    let color0 = bc_color(20, 31, 7);
    let color1 = bc_color(7, 43, 24);
    let bc3_0 = [bc_alpha(128), color0.clone()].concat();
    let bc3_1 = [bc_alpha(64), color1.clone()].concat();
    let opaque0 = unorm([165, 125, 57, 255]);
    let opaque1 = unorm([57, 174, 198, 255]);
    let rgba0 = [151, 73, 202, 113];
    let rgba1 = [36, 201, 97, 157];
    let bc7_0 = [160, 64, 200, 128];
    let bc7_1 = [32, 192, 64, 80];
    for srgb in [false, true] {
        let c = if srgb { 1 } else { 0 };
        push(
            if srgb { "BC1 sRGB" } else { "BC1 linear" },
            F::Bc1,
            srgb,
            4 + c,
            4,
            [color0.clone(), vec![0, 0, 255, 255, 255, 255, 255, 255]],
            [opaque0, [0., 0., 0., 0.]],
        );
        push(
            if srgb { "BC3 sRGB" } else { "BC3 linear" },
            F::Bc3,
            srgb,
            6 + c,
            6,
            [bc3_0.clone(), bc3_1.clone()],
            [
                [opaque0[0], opaque0[1], opaque0[2], 128. / 255.],
                [opaque1[0], opaque1[1], opaque1[2], 64. / 255.],
            ],
        );
        push(
            if srgb { "BC7 sRGB" } else { "BC7 linear" },
            F::Bc7,
            srgb,
            12 + c,
            12,
            [bc7(bc7_0), bc7(bc7_1)],
            [unorm(bc7_0), unorm(bc7_1)],
        );
        push(
            if srgb { "RGBA8 sRGB" } else { "RGBA8 linear" },
            F::Rgba8,
            srgb,
            1 + c,
            1,
            [rgba0.repeat(16), rgba1.repeat(4)],
            [unorm(rgba0), unorm(rgba1)],
        );
    }
    push(
        "BC4 UNORM",
        F::Bc4,
        false,
        8,
        8,
        [bc_alpha(51), bc_alpha(179)],
        [unorm([51, 0, 0, 255]), unorm([179, 0, 0, 255])],
    );
    push(
        "BC5 UNORM raw RG",
        F::Bc5,
        false,
        9,
        9,
        [
            [bc_alpha(191), bc_alpha(64)].concat(),
            [bc_alpha(40), bc_alpha(231)].concat(),
        ],
        [unorm([191, 64, 0, 255]), unorm([40, 231, 0, 255])],
    );
    // Legal BC6H blocks generated offline by rustbcx 0.4.0 encode_bc6hu/hs,
    // with CPU unpack_bc6h_float independently confirming all 16 decoded texels.
    push(
        "BC6H UFLOAT",
        F::Bc6hUfloat,
        false,
        10,
        10,
        [
            vec![
                39, 132, 49, 56, 207, 95, 255, 3, 18, 17, 17, 17, 17, 17, 17, 17,
            ],
            vec![
                75, 169, 222, 99, 244, 15, 65, 1, 19, 17, 17, 17, 17, 17, 17, 17,
            ],
        ],
        [[2., 4., 0.5, 1.], [8., 1., 0.125, 1.]],
    );
    push(
        "BC6H SFLOAT",
        F::Bc6hFloat,
        false,
        11,
        11,
        [
            vec![7, 190, 24, 157, 3, 48, 0, 0, 18, 17, 17, 17, 17, 17, 17, 17],
            vec![
                3, 162, 136, 83, 130, 40, 98, 147, 18, 17, 17, 17, 17, 17, 17, 17,
            ],
        ],
        [
            [-1.9990234375, 4., 0.50048828125, 1.],
            [2.998046875, -0.75048828125, 8.0078125, 1.],
        ],
    );
    let half = |v: [u16; 4], count: usize| {
        v.into_iter()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>()
            .repeat(count)
    };
    push(
        "RGBA16Float",
        F::Rgba16Float,
        false,
        3,
        3,
        [
            half([0xb800, 0x4000, 0x3e00, 0x3400], 16),
            half([0x4400, 0xc000, 0x3000, 0x3a00], 4),
        ],
        [[-0.5, 2., 1.5, 0.25], [4., -2., 0.125, 0.75]],
    );
    cases.push(Case {
        name: "BC1 aligned rectangular 12x20",
        format: F::Bc1,
        srgb: false,
        code: 4,
        data_code: 4,
        blocks: [color0.repeat(15), color1.repeat(6)],
        extent: [12, 20],
        decoded: [opaque0, opaque1],
    });
    cases
}
impl Case {
    fn payload(&self) -> NativeTexturePayload {
        NativeTexturePayload {
            format: self.format,
            srgb: self.srgb,
            mips: self
                .blocks
                .iter()
                .cloned()
                .zip([self.extent, [self.extent[0] / 2, self.extent[1] / 2]])
                .map(|(bytes, [w, h])| NativeTextureMip {
                    width: w,
                    height: h,
                    bytes,
                })
                .collect(),
        }
    }
    fn asset(&self) -> TextureAsset {
        TextureAsset::encoded("format-matrix-live".into(), self.payload(), |_| {
            panic!("resident native asset unexpectedly expanded RGBA")
        })
        .unwrap()
    }
    fn expected(&self, role: TextureRole) -> [Pixel; 2] {
        if role == TextureRole::Color && self.srgb {
            self.decoded.map(srgb)
        } else {
            self.decoded
        }
    }
    fn tolerance(&self, role: TextureRole, channel: usize) -> f32 {
        // Fixed-function hardware sRGB transfer is allowed a tiny approximation
        // to the ideal independent IEC transfer oracle. Alpha and Data/linear
        // RGB still have the tighter numeric bound; HDR permits one half ULP
        // at the largest fixture values. Diagnostic pixels remain exact.
        if channel < 3 && role == TextureRole::Color && self.srgb {
            0.003
        } else if channel < 3 && matches!(self.format, F::Bc6hUfloat | F::Bc6hFloat) {
            0.008
        } else {
            2e-5
        }
    }
}

#[test]
#[ignore = "hardware GPU with BC, native material slots"]
fn p1_native_format_shader_sample_matrix_gpu() {
    let adapter = pollster::block_on(Instance::default().request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .unwrap();
    let info = adapter.get_info();
    assert_ne!(info.device_type, DeviceType::Cpu);
    eprintln!(
        "hardware GPU {} {:?} driver {} {} limits {:?}",
        info.name,
        info.backend,
        info.driver,
        info.driver_info,
        graphon_gfx::desktop_limits(&adapter).max_sampled_textures_per_shader_stage
    );
    let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
        required_limits: graphon_gfx::desktop_limits(&adapter),
        required_features: Features::TEXTURE_COMPRESSION_BC,
        ..Default::default()
    }))
    .unwrap();
    assert!(super::super::supports_native_material_sampling(&device));
    let mut res = FrameResources::new(
        &device,
        TextureFormat::Bgra8UnormSrgb,
        (32, 32),
        (32, 32),
        Default::default(),
    );
    let mut colors = TextureLibrary::with_white_layer();
    let mut data = TextureLibrary::with_white_layer();
    let matrix = cases();
    let id = colors.push_asset(matrix[0].asset());
    assert_eq!(id, data.push_asset(matrix[0].asset()));
    let shader = format!(
        "{}\n{}",
        include_str!("../../../../../../shaders/sg_texture_ref.wgsl"),
        r#"
@group(0) @binding(3) var material_tex:texture_2d_array<f32>;
@group(0) @binding(6) var material_data_tex:texture_2d_array<f32>;
@group(0) @binding(4) var sm:sampler;
@group(1) @binding(0) var<storage,read_write> output:array<vec4f,17>;
@group(1) @binding(2) var<uniform> refs:array<vec4u,4>;
@compute @workgroup_size(1) fn cs(){
    let c=refs[0]; let d=refs[1]; let uv=vec2f(.375);
    output[0]=sg_resource_sample_level(c,sm,uv,0.);
    output[1]=sg_resource_sample_level(c,sm,uv,1.);
    output[2]=sg_resource_sample_grad(c,sm,uv,vec2f(.5,0),vec2f(0,.5));
    output[3]=textureLoad(material_tex,vec2i(1),i32(c.x),0);
    output[4]=textureLoad(material_tex,vec2i(0),i32(c.x),1);
    output[5]=sg_resource_sample_level(d,sm,uv,0.);
    output[6]=sg_resource_sample_level(d,sm,uv,1.);
    output[7]=sg_resource_sample_grad(d,sm,uv,vec2f(.5,0),vec2f(0,.5));
    output[8]=textureLoad(material_data_tex,vec2i(1),i32(d.x),0);
    output[9]=textureLoad(material_data_tex,vec2i(0),i32(d.x),1);
    output[10]=sg_resource_sample_level(vec4u(c.x,1u,c.zw),sm,uv,0.);
    output[11]=sg_resource_sample_level(refs[2],sm,uv,0.);
    output[12]=sg_resource_sample_level(refs[3],sm,uv,0.);
    output[13]=sg_resource_array_level(c,sm,uv,0,0.);
    output[14]=sg_resource_sample_level(vec4u(0xffffffffu,c.y,c.zw),sm,uv,0.);
    output[15]=sg_resource_sample_level(c,sm,uv,0.5);
    output[16]=sg_resource_sample_level(d,sm,uv,0.5);
}
"#
    );
    let pipeline = sample_pipeline(&device, shader);
    let sampler = device.create_sampler(&SamplerDescriptor {
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        mipmap_filter: MipmapFilterMode::Linear,
        ..Default::default()
    });
    let uniform = device.create_buffer(&BufferDescriptor {
        label: Some("native format captured references"),
        size: 64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let make_ref = |role: u32, gen: u64| [id, role, gen as u32, (gen >> 32) as u32];
    let mut previous = [[0u32; 4]; 2];
    let mut max_error = 0f32;
    let mut failures = Vec::new();
    for (i, case) in matrix.iter().enumerate() {
        if i == 0 {
            res.ensure_textures(&device, &queue, &colors, &data);
        } else {
            assert!(colors.replace_asset(id as usize, case.asset()));
            assert!(data.replace_asset(id as usize, case.asset()));
            res.upload_texture_layers_subset(
                &device,
                &queue,
                &colors,
                &data,
                &[id as usize],
                &[id as usize],
            );
        }
        let cg = colors.generation(id as usize);
        let dg = data.generation(id as usize);
        for (role, generation, code, lib) in [
            (TextureRole::Color, cg, case.code, &colors),
            (TextureRole::Data, dg, case.data_code, &data),
        ] {
            let d = res
                .checked_texture_descriptor(role, id, generation)
                .unwrap();
            assert_eq!(d.format_code(), code, "wrong native format: {}", case.name);
            assert_eq!(d.mips, 2);
            assert_ne!(
                d.slot_plus_one, 0,
                "unexpected indexed fallback: {}",
                case.name
            );
            assert!(
                !lib.asset(id as usize).has_cpu_pixels(),
                "unexpected CPU expansion"
            );
            assert!(res
                .physical_texture_pools
                .sampled_layer_view(role, id, TextureViewDimension::D2)
                .is_some());
            assert!(res
                .physical_texture_pools
                .sampled_layer_view(role, id, TextureViewDimension::D3)
                .is_none());
        }
        let mem = res.material_texture_memory();
        assert_eq!(
            mem.compatibility_duplicate_bytes, 0,
            "duplicate native RGBA allocation"
        );
        let refs = [make_ref(0, cg), make_ref(1, dg), previous[0], previous[1]];
        queue.write_buffer(&uniform, 0, bytemuck::cast_slice(&refs));
        let got = sample_on_pipeline_with_params(
            &device,
            &queue,
            &res,
            &sampler,
            None,
            Some(&uniform),
            &pipeline,
            17,
        );
        let c = case.expected(TextureRole::Color);
        let d = case.expected(TextureRole::Data);
        let mix = |a: Pixel, b: Pixel| std::array::from_fn(|j| (a[j] + b[j]) * 0.5);
        let bad = [1., 0., 1., 1.];
        let expected = [
            c[0],
            c[1],
            c[1],
            c[0],
            c[1],
            d[0],
            d[1],
            d[1],
            d[0],
            d[1],
            bad,
            bad,
            bad,
            bad,
            bad,
            mix(c[0], c[1]),
            mix(d[0], d[1]),
        ];
        let mut err = 0f32;
        let mut transfer_err = 0f32;
        let mut alpha_linear_err = 0f32;
        for (j, (actual, expected)) in got.chunks_exact(4).zip(expected).enumerate() {
            let delta = actual
                .iter()
                .zip(expected)
                .map(|(a, b)| (*a - b).abs())
                .fold(0., f32::max);
            assert!(
                actual.iter().all(|v| v.is_finite()),
                "{} nonfinite pixel {j}",
                case.name
            );
            let role = if j < 5 || j == 15 {
                TextureRole::Color
            } else {
                TextureRole::Data
            };
            for (channel, (a, b)) in actual.iter().zip(expected).enumerate() {
                let error = (*a - b).abs();
                let tol = if (10..15).contains(&j) {
                    0.
                } else {
                    case.tolerance(role, channel)
                };
                if !(10..15).contains(&j) && role == TextureRole::Color && case.srgb && channel < 3
                {
                    transfer_err = transfer_err.max(error);
                } else {
                    alpha_linear_err = alpha_linear_err.max(error);
                }
                if error > tol {
                    failures.push(format!("{} case {j} channel {channel}: actual={a}, expected={b}, abs_error={error}, tol={tol}",case.name));
                }
            }
            err = err.max(delta);
        }
        max_error = max_error.max(err);
        eprintln!("{}: code Color/Data={}/{} gens={cg}/{dg}, payload={}B, native_reserved={}B duplicate={}B, mips C={:?}/{:?}, D={:?}/{:?}, blend={:?}, max_error={err} sRGB_RGB_error={transfer_err} alpha_linear_or_HDR_error={alpha_linear_err}",case.name,case.code,case.data_code,case.payload().encoded_bytes(),mem.native_reserved_bytes,mem.compatibility_duplicate_bytes,&got[0..4],&got[4..8],&got[20..24],&got[24..28],&got[60..64]);
        previous = [refs[0], refs[1]];
    }
    eprintln!(
        "{} validated hardware format cases, {} pixel observations, max_abs_error={max_error}",
        matrix.len(),
        matrix.len() * 17
    );
    assert!(
        failures.is_empty(),
        "{} sample deviations:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
