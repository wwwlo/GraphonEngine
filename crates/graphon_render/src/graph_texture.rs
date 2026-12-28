//! Image bindings for free shader graphs. KTX2 assets keep their real shape and scalar type;
//! depth and multisampling are properties of the actual render attachment, not conversions.
use std::sync::Mutex;
use wgpu::{
    Device, Extent3d, Queue, TextureDimension as TD, TextureFormat as F, TextureSampleType as ST,
    TextureView, TextureViewDimension as VD,
};
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct GraphImageBinding {
    pub dimension: VD,
    pub sample: ST,
    pub multisampled: bool,
}
impl GraphImageBinding {
    pub fn parse(ty: &str) -> Option<Self> {
        let compact: String = ty.chars().filter(|c| !c.is_whitespace()).collect();
        let body = compact.strip_prefix("texture_")?;
        let (body, depth) = body
            .strip_prefix("depth_")
            .map_or((body, false), |s| (s, true));
        let (body, ms) = body
            .strip_prefix("multisampled_")
            .map_or((body, false), |s| (s, true));
        let (dim, sample) = if depth {
            (body, ST::Depth)
        } else {
            let (dim, scalar) = body.strip_suffix('>')?.split_once('<')?;
            let st = match scalar {
                "f32" => ST::Float { filterable: !ms },
                "i32" => ST::Sint,
                "u32" => ST::Uint,
                _ => return None,
            };
            (dim, st)
        };
        let dimension = match dim {
            "1d" => VD::D1,
            "2d" => VD::D2,
            "2d_array" => VD::D2Array,
            "3d" => VD::D3,
            "cube" => VD::Cube,
            "cube_array" => VD::CubeArray,
            _ => return None,
        };
        if ms && dimension != VD::D2 || depth && matches!(dimension, VD::D1 | VD::D3) {
            return None;
        }
        Some(Self {
            dimension,
            sample,
            multisampled: ms,
        })
    }
    pub fn from_resource(r: &crate::shader_graph::SgResource) -> Option<Self> {
        let mut b = Self::parse(&r.ty)?;
        if r.texture.starts_with("load:") {
            if !matches!(b.sample, ST::Float { .. }) {
                return None;
            }
            b.sample = ST::Float { filterable: false };
        }
        Some(b)
    }
    pub fn key(s: &str) -> &str {
        s.strip_prefix("load:").unwrap_or(s)
    }
    pub fn is_depth(self) -> bool {
        self.sample == ST::Depth
    }
    pub fn needs_attachment(self) -> bool {
        self.multisampled || self.is_depth()
    }
    pub fn needs_typed_asset(self) -> bool {
        self.needs_attachment()
            || matches!(self.dimension, VD::D1 | VD::D3)
            || matches!(self.sample, ST::Uint | ST::Sint)
    }
    pub fn check(
        self,
        format: F,
        dim: VD,
        samples: u32,
        features: wgpu::Features,
    ) -> Result<(), String> {
        if !features.contains(format.required_features()) {
            return Err(format!("missing feature for {format:?}"));
        }
        let actual = format.sample_type(
            self.is_depth().then_some(wgpu::TextureAspect::DepthOnly),
            Some(features),
        );
        let matches = actual == Some(self.sample)
            || matches!(
                (actual, self.sample),
                (
                    Some(ST::Float { filterable: true }),
                    ST::Float { filterable: false }
                )
            );
        if !matches!(samples, 1 | 2 | 4 | 8 | 16)
            || self.dimension != dim
            || (samples > 1) != self.multisampled
            || !matches
        {
            return Err(format!(
                "expected {self:?}, source is {format:?}/{dim:?} with {samples} sample(s)"
            ));
        }
        Ok(())
    }
}
pub fn parse_target_key(s: &str) -> Result<(u64, &str), String> {
    let (owner, name) = s
        .strip_prefix("target:")
        .and_then(|s| s.split_once(':'))
        .ok_or("expected target:<material_uid>:<name>")?;
    let owner = owner
        .parse::<u64>()
        .map_err(|_| "invalid material uid in target assignment")?;
    if owner == 0 || name.is_empty() {
        return Err("empty material target name or UID".into());
    }
    Ok((owner, name))
}

pub struct GraphTexture {
    pub size: Extent3d,
    pub dimension: VD,
    pub format: F,
    pub levels: Vec<Vec<u8>>,
    resident: Mutex<Option<(Device, TextureView)>>,
}
fn u32_at(b: &[u8], i: usize) -> Result<u32, String> {
    b.get(i..i + 4)
        .ok_or("short KTX2 data")
        .map(|v| u32::from_le_bytes(v.try_into().unwrap()))
        .map_err(str::to_owned)
}
fn u64_at(b: &[u8], i: usize) -> Result<u64, String> {
    b.get(i..i + 8)
        .ok_or("short KTX2 index")
        .map(|v| u64::from_le_bytes(v.try_into().unwrap()))
        .map_err(str::to_owned)
}
/// Uncompressed Vulkan formats representable directly by wgpu. Missing 3-component
/// formats are deliberately rejected rather than repacked behind the graph's back.
fn format(vk: u32) -> Option<(F, u32, u32)> {
    Some(match vk {
        9 => (F::R8Unorm, 1, 1),
        13 => (F::R8Uint, 1, 1),
        14 => (F::R8Sint, 1, 1),
        16 => (F::Rg8Unorm, 1, 2),
        20 => (F::Rg8Uint, 1, 2),
        21 => (F::Rg8Sint, 1, 2),
        37 => (F::Rgba8Unorm, 1, 4),
        41 => (F::Rgba8Uint, 1, 4),
        42 => (F::Rgba8Sint, 1, 4),
        43 => (F::Rgba8UnormSrgb, 1, 4),
        70 => (F::R16Unorm, 2, 1),
        74 => (F::R16Uint, 2, 1),
        75 => (F::R16Sint, 2, 1),
        76 => (F::R16Float, 2, 1),
        77 => (F::Rg16Unorm, 2, 2),
        81 => (F::Rg16Uint, 2, 2),
        82 => (F::Rg16Sint, 2, 2),
        83 => (F::Rg16Float, 2, 2),
        91 => (F::Rgba16Unorm, 2, 4),
        95 => (F::Rgba16Uint, 2, 4),
        96 => (F::Rgba16Sint, 2, 4),
        97 => (F::Rgba16Float, 2, 4),
        98 => (F::R32Uint, 4, 1),
        99 => (F::R32Sint, 4, 1),
        100 => (F::R32Float, 4, 1),
        101 => (F::Rg32Uint, 4, 2),
        102 => (F::Rg32Sint, 4, 2),
        103 => (F::Rg32Float, 4, 2),
        107 => (F::Rgba32Uint, 4, 4),
        108 => (F::Rgba32Sint, 4, 4),
        109 => (F::Rgba32Float, 4, 4),
        _ => return None,
    })
}
fn descriptor_matches(dfd: &[u8], format: F, component: u32, channels: u32) -> bool {
    let bpp = component * channels;
    if dfd.len() != 28 + 16 * channels as usize
        || u32_at(dfd, 0) != Ok(dfd.len() as u32)
        || dfd[12] != 1
        || dfd[14] != if format.is_srgb() { 2 } else { 1 }
        || dfd[16..20] != [0; 4]
        || dfd[20] != bpp as u8
    {
        return false;
    }
    for c in 0..channels as usize {
        let at = 28 + 16 * c;
        if u16::from_le_bytes([dfd[at], dfd[at + 1]]) != c as u16 * 8 * component as u16
            || dfd[at + 2] != (8 * component - 1) as u8
            || dfd[at + 3] & 15 != if c == 3 { 15 } else { c as u8 }
        {
            return false;
        }
    }
    true
}
struct Ktx2Header {
    format: F,
    component: u32,
    channels: u32,
    w: u32,
    h: u32,
    d: u32,
    n: u32,
    dimension: VD,
    size: Extent3d,
}

fn ktx2_header(b: &[u8]) -> Result<Ktx2Header, String> {
    if b.get(..12) != Some(crate::scalar_texture::KTX2) {
        return Err("invalid KTX2 signature".into());
    }
    let (format, component, channels) = format(u32_at(b, 12)?)
        .ok_or("unsupported typed KTX2 format (expected uncompressed R/RG/RGBA)")?;
    let (w, h, d, array, faces, n) = (
        u32_at(b, 20)?,
        u32_at(b, 24)?,
        u32_at(b, 28)?,
        u32_at(b, 32)?,
        u32_at(b, 36)?,
        u32_at(b, 40)?,
    );
    if w == 0
        || !matches!(faces, 1 | 6)
        || n == 0
        || n > 32 - w.max(h).max(d).leading_zeros()
        || u32_at(b, 16)? != component
        || u32_at(b, 44)? != 0
        || u64_at(b, 64)? != 0
        || u64_at(b, 72)? != 0
    {
        return Err("invalid/unsupported typed KTX2 header or supercompression".into());
    }
    let dimension = if d != 0 {
        if h == 0 || array != 0 || faces != 1 {
            return Err("volume array/cubemap is invalid".into());
        }
        VD::D3
    } else if faces == 6 {
        if h != w {
            return Err("cube faces must be square".into());
        }
        if array != 0 {
            VD::CubeArray
        } else {
            VD::Cube
        }
    } else if h == 0 {
        if array != 0 || n != 1 {
            return Err("1D arrays/mipmapped 1D are not supported".into());
        }
        VD::D1
    } else if array != 0 {
        VD::D2Array
    } else {
        VD::D2
    };
    let size = Extent3d {
        width: w,
        height: h.max(1),
        depth_or_array_layers: if d != 0 {
            d
        } else {
            array
                .max(1)
                .checked_mul(faces)
                .ok_or("layer count overflow")?
        },
    };
    Ok(Ktx2Header {
        format,
        component,
        channels,
        w,
        h,
        d,
        n,
        dimension,
        size,
    })
}

impl GraphTexture {
    pub fn uses_typed_provider(b: &[u8]) -> bool {
        b.get(..12) == Some(crate::scalar_texture::KTX2)
            && (u32_at(b, 24) == Ok(0)
                || u32_at(b, 28).is_ok_and(|v| v > 0)
                || u32_at(b, 36) == Ok(6)
                || u32_at(b, 12).is_ok_and(|v| !matches!(v, 9 | 70)))
    }
    /// Header-only format and shape for authoring pickers. Full DFD and
    /// level validation still runs when the selected asset is loaded.
    pub fn ktx2_shape(b: &[u8]) -> Result<(F, VD), String> {
        let header = ktx2_header(b)?;
        Ok((header.format, header.dimension))
    }

    pub fn from_ktx2(b: &[u8]) -> Result<Self, String> {
        let Ktx2Header {
            format,
            component,
            channels,
            w,
            h,
            d,
            n,
            dimension,
            size,
        } = ktx2_header(b)?;
        let bpp = component * channels;
        let index_end = 80 + n as usize * 24;
        let mut ranges = vec![(0u64, index_end as u64)];
        let off = u32_at(b, 48)? as usize;
        let len = u32_at(b, 52)? as usize;
        let dfd = b
            .get(off..off.checked_add(len).ok_or("DFD overflow")?)
            .ok_or("truncated KTX2 DFD")?;
        if !descriptor_matches(dfd, format, component, channels) {
            return Err("invalid typed KTX2 DFD".into());
        }
        ranges.push((off as u64, (off + len) as u64));
        let kv = u32_at(b, 56)? as u64;
        let kvlen = u32_at(b, 60)? as u64;
        if kvlen > 0 {
            ranges.push((kv, kv + kvlen))
        }
        let mut slices = Vec::new();
        let mut previous = b.len() as u64;
        for i in 0..n {
            let a = 80 + i as usize * 24;
            let start = u64_at(b, a)?;
            let len = u64_at(b, a + 8)?;
            let depth = if d != 0 {
                (d >> i).max(1)
            } else {
                size.depth_or_array_layers
            };
            let expected = u64::from((w >> i).max(1))
                .checked_mul(u64::from((h >> i).max(1)))
                .and_then(|v| v.checked_mul(depth.into()))
                .and_then(|v| v.checked_mul(bpp.into()))
                .ok_or("level size overflow")?;
            let end = start.checked_add(len).ok_or("level range overflow")?;
            if len != expected || u64_at(b, a + 16)? != len || start % 4 != 0 || end > previous {
                return Err("invalid typed KTX2 mip size/order".into());
            }
            previous = start;
            ranges.push((start, end));
            slices.push(start as usize..end as usize);
        }
        ranges.sort_unstable();
        if ranges.windows(2).any(|p| p[0].1 > p[1].0) || ranges.last().unwrap().1 > b.len() as u64 {
            return Err("overlapping or truncated KTX2 sections".into());
        }
        Ok(Self {
            size,
            dimension,
            format,
            levels: slices.into_iter().map(|r| b[r].to_vec()).collect(),
            resident: Default::default(),
        })
    }
    pub fn view(
        &self,
        device: &Device,
        queue: &Queue,
        binding: GraphImageBinding,
    ) -> Result<TextureView, String> {
        binding.check(self.format, self.dimension, 1, device.features())?;
        let dim = match self.dimension {
            VD::D1 => TD::D1,
            VD::D3 => TD::D3,
            _ => TD::D2,
        };
        let lim = device.limits();
        let max = match dim {
            TD::D1 => lim.max_texture_dimension_1d,
            TD::D2 => lim.max_texture_dimension_2d,
            TD::D3 => lim.max_texture_dimension_3d,
        };
        if self.size.width > max
            || self.size.height > max
            || self.size.depth_or_array_layers
                > if dim == TD::D3 {
                    max
                } else {
                    lim.max_texture_array_layers
                }
        {
            return Err("graph texture exceeds GPU limits".into());
        }
        let mut cache = self
            .resident
            .lock()
            .map_err(|_| "typed texture cache poisoned")?;
        if let Some((cached, v)) = &*cache {
            if cached == device {
                return Ok(v.clone());
            }
        }
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("typed Free Graph KTX2"),
            size: self.size,
            mip_level_count: self.levels.len() as u32,
            sample_count: 1,
            dimension: dim,
            format: self.format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        for (i, data) in self.levels.iter().enumerate() {
            let extent = tex.size().mip_level_size(i as u32, dim);
            let bpp = self
                .format
                .block_copy_size(None)
                .ok_or("invalid typed texel width")?;
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    mip_level: i as u32,
                    ..tex.as_image_copy()
                },
                data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(extent.width * bpp),
                    rows_per_image: Some(extent.height),
                },
                extent,
            );
        }
        let view = tex.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(self.dimension),
            ..Default::default()
        });
        *cache = Some((device.clone(), view.clone()));
        Ok(view)
    }
    /// Editor thumbnail only; never used as the source for typed graph bindings.
    pub fn preview_rgba8(&self) -> Vec<u8> {
        let bpp = self.format.block_copy_size(None).unwrap_or(1) as usize;
        let (_, component, channels) = (1..=109)
            .filter_map(format)
            .find(|(f, _, _)| *f == self.format)
            .expect("parsed format");
        let preview = |x: &[u8]| -> u8 {
            let last = *x.last().unwrap();
            match self.format {
                F::R8Sint
                | F::Rg8Sint
                | F::Rgba8Sint
                | F::R16Sint
                | F::Rg16Sint
                | F::Rgba16Sint
                | F::R32Sint
                | F::Rg32Sint
                | F::Rgba32Sint => last ^ 128,
                F::R16Float | F::Rg16Float | F::Rgba16Float => {
                    let h = u16::from_le_bytes(x.try_into().unwrap());
                    let exp = (h >> 10) & 31;
                    let fraction = (h & 1023) as f32 / 1024.;
                    let val = if h & 0x8000 != 0 {
                        0.
                    } else if exp == 0 {
                        fraction * 2f32.powi(-14)
                    } else if exp == 31 {
                        if fraction == 0. {
                            1.
                        } else {
                            0.
                        }
                    } else {
                        (1. + fraction) * 2f32.powi(i32::from(exp) - 15)
                    };
                    (val.clamp(0., 1.) * 255.).round() as u8
                }
                F::R32Float | F::Rg32Float | F::Rgba32Float => {
                    (f32::from_le_bytes(x.try_into().unwrap()).clamp(0., 1.) * 255.).round() as u8
                }
                _ => last,
            }
        };
        self.levels[0]
            .chunks_exact(bpp)
            .take(self.size.width as usize * self.size.height as usize)
            .flat_map(|x| {
                let mut out = [0, 0, 0, 255];
                for (i, v) in x.chunks_exact(component as usize).enumerate() {
                    out[i] = preview(v)
                }
                if channels == 1 {
                    out[1] = out[0];
                    out[2] = out[0]
                }
                out
            })
            .collect()
    }
}
