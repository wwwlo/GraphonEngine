//! Filtered sampling of a native, independently bound image (Free graph or .gsf input).
use super::{SgImageType, SgMipMode, SgPortVal, SgType};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SgSampleView {
    D2,
    D2Array,
    D3,
    Cube,
    CubeArray,
}

impl SgSampleView {
    pub const ALL: [Self; 5] = [
        Self::D2,
        Self::D2Array,
        Self::D3,
        Self::Cube,
        Self::CubeArray,
    ];

    pub fn resource_type(self) -> SgType {
        match self {
            Self::D2 => SgType::Image(SgImageType::D2F32),
            Self::D2Array => SgType::Texture2DArray,
            Self::D3 => SgType::Image(SgImageType::D3F32),
            Self::Cube => SgType::Image(SgImageType::CubeF32),
            Self::CubeArray => SgType::Image(SgImageType::CubeArrayF32),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::D2 => "Texture 2D",
            Self::D2Array => "Texture 2D Array",
            Self::D3 => "Texture 3D",
            Self::Cube => "Texture Cube",
            Self::CubeArray => "Texture Cube Array",
        }
    }

    pub(super) fn ports(self, mip: SgMipMode) -> Vec<SgPortVal> {
        let port = |name: &str, ty, default: &str| SgPortVal {
            name: name.into(),
            ty,
            default: default.into(),
        };
        let (coord, ty, default) = match self {
            Self::D2 | Self::D2Array => ("uv", SgType::Vec2, "vec2f(0.0)"),
            Self::D3 => ("uvw", SgType::Vec3, "vec3f(0.0)"),
            Self::Cube | Self::CubeArray => ("direction", SgType::Vec3, "vec3f(0.0, 0.0, 1.0)"),
        };
        let mut ports = vec![
            port("texture", self.resource_type(), ""),
            port("sampler", SgType::SamplerState, ""),
            port(coord, ty, default),
        ];
        if matches!(self, Self::D2Array | Self::CubeArray) {
            ports.push(port("index", SgType::Scalar, "0.0"));
        }
        match mip {
            SgMipMode::Standard => (),
            SgMipMode::Lod => ports.push(port("lod", SgType::Scalar, "0.0")),
            SgMipMode::Bias => ports.push(port("bias", SgType::Scalar, "0.0")),
            SgMipMode::Gradient => {
                let zero = if ty == SgType::Vec2 {
                    "vec2f(0.0)"
                } else {
                    "vec3f(0.0)"
                };
                ports.push(port("ddx", ty, zero));
                ports.push(port("ddy", ty, zero));
            }
        }
        ports
    }

    pub(super) fn expression(self, mip: SgMipMode, ins: &[String]) -> String {
        let op = match mip {
            SgMipMode::Standard => "textureSample",
            SgMipMode::Lod => "textureSampleLevel",
            SgMipMode::Bias => "textureSampleBias",
            SgMipMode::Gradient => "textureSampleGrad",
        };
        let mut args = ins.to_vec();
        if matches!(self, Self::D2Array | Self::CubeArray) {
            // Check the float before converting (negative fractions must not become
            // layer zero). WGSL textureNumLayers returns cubes, NOT faces, for a
            // cube array. Sample unconditionally to keep automatic derivatives valid.
            let ix = format!("f32({})", args[3]);
            let finite = format!("((bitcast<u32>({ix}) & 0x7f800000u) != 0x7f800000u)");
            let ok = format!(
                "({finite} && {ix} >= 0.0 && {ix} < f32(textureNumLayers({})))",
                args[0]
            );
            args[3] = format!("i32(select(0.0, {ix}, {ok}))");
            let sampled = format!("{op}({})", args.join(", "));
            return format!("select(vec4f(1.0, 0.0, 1.0, 1.0), {sampled}, {ok})");
        }
        format!("{op}({})", args.join(", "))
    }
}
