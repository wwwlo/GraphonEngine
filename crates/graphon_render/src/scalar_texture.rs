//! Lossless linear data textures used by Shader Graph, separate from RGBA material previews.
use std::sync::Mutex;
use wgpu::{Device, Queue, Texture, TextureFormat, TextureView, TextureViewDimension};

pub const KTX2: &[u8; 12] = b"\xABKTX 20\xBB\r\n\x1A\n";
pub struct ScalarTexture {
    pub width: u32,
    pub height: u32,
    pub layers: u32,
    pub array: bool,
    pub format: TextureFormat,
    pub levels: Vec<Vec<u8>>,
    resident: Mutex<Option<(Device, Texture, TextureView)>>,
}
impl ScalarTexture {
    /// A native, single-layer R16_UNORM mip chain. No RGBA materialization.
    pub fn from_r16_levels(width: u32, height: u32, levels: Vec<Vec<u8>>) -> Result<Self, String> {
        if width == 0
            || height == 0
            || levels.is_empty()
            || levels.len() > (u32::BITS - width.max(height).leading_zeros()) as usize
        {
            return Err("invalid R16 mip chain".into());
        }
        for (i, b) in levels.iter().enumerate() {
            if u64::from((width >> i).max(1))
                .checked_mul(u64::from((height >> i).max(1)))
                .and_then(|n| n.checked_mul(2))
                != Some(b.len() as u64)
            {
                return Err("invalid R16 mip size".into());
            }
        }
        Ok(Self {
            width,
            height,
            layers: 1,
            array: false,
            format: TextureFormat::R16Unorm,
            levels,
            resident: Default::default(),
        })
    }
    /// Uncompressed KTX2 UNORM R8/R16 (one image or a 2D array, any complete or partial mip chain).
    pub fn from_ktx2(b: &[u8]) -> Result<Self, String> {
        fn u32at(b: &[u8], i: usize) -> Result<u32, String> {
            b.get(i..i + 4)
                .ok_or("short KTX2 header".into())
                .map(|x| u32::from_le_bytes(x.try_into().unwrap()))
        }
        fn u64at(b: &[u8], i: usize) -> Result<u64, String> {
            b.get(i..i + 8)
                .ok_or("short KTX2 level index".into())
                .map(|x| u64::from_le_bytes(x.try_into().unwrap()))
        }
        if b.get(..12) != Some(KTX2) {
            return Err("invalid KTX2 signature".into());
        }
        let (format, bpp) = match u32at(b, 12)? {
            9 => (TextureFormat::R8Unorm, 1u32),
            70 => (TextureFormat::R16Unorm, 2),
            _ => return Err("expected VK_FORMAT_R8_UNORM or R16_UNORM".into()),
        };
        let (width, height, layer_count, n) =
            (u32at(b, 20)?, u32at(b, 24)?, u32at(b, 32)?, u32at(b, 40)?);
        if width == 0
            || height == 0
            || n == 0
            || n > 32 - width.max(height).leading_zeros()
            || u32at(b, 16)? != bpp
            || u32at(b, 28)? != 0
            || u32at(b, 36)? != 1
            || u32at(b, 44)? != 0
        {
            return Err("unsupported KTX2 dimensions, mips or compression".into());
        }
        let layers = layer_count.max(1);
        let mut levels = Vec::new();
        let mut ranges = vec![(0u64, 104 + (n as u64 - 1) * 24)];
        let dfd_start = u32at(b, 48)? as usize;
        let dfd_len = u32at(b, 52)? as usize;
        let dfd = b
            .get(dfd_start..dfd_start.checked_add(dfd_len).ok_or("KTX2 DFD overflow")?)
            .ok_or("invalid KTX2 DFD")?;
        if dfd.len() < 44
            || u32at(dfd, 0)? as usize != dfd_len
            // The first block must be a Khronos basic R_UNORM descriptor.
            // Additional descriptor blocks are permitted after its single sample.
            || dfd[4..8] != [0; 4]
            || dfd[10..12] != 40u16.to_le_bytes()
            || dfd[12] != 1
            || dfd[14] != 1
            || dfd[16..20] != [0; 4]
            || dfd[20] != bpp as u8
            || dfd[21..28] != [0; 7]
            || dfd[28..30] != [0; 2]
            || dfd[31] != 0 // red, unqualified UNORM
            || dfd[30] != (8 * bpp - 1) as u8
        {
            return Err("invalid KTX2 scalar DFD".into());
        }
        ranges.push((dfd_start as u64, (dfd_start + dfd_len) as u64));
        let kv = u32at(b, 56)? as u64;
        let kvlen = u32at(b, 60)? as u64;
        if kvlen > 0 {
            ranges.push((kv, kv + kvlen))
        }
        if u64at(b, 64)? != 0 || u64at(b, 72)? != 0 {
            return Err("Unexpected global data for uncompressed KTX2".into());
        }
        let mut slices = Vec::new();
        let mut previous_start = b.len() as u64;
        for m in 0..n {
            let at = 80 + (m as usize) * 24;
            let start = u64at(b, at)?;
            let len = u64at(b, at + 8)?;
            let expected = u64::from((width >> m).max(1))
                .checked_mul(u64::from((height >> m).max(1)))
                .and_then(|v| v.checked_mul(layers as u64))
                .and_then(|v| v.checked_mul(bpp as u64))
                .ok_or("KTX2 length overflow")?;
            let end = start.checked_add(len).ok_or("KTX2 level overflow")?;
            if len != expected
                || len != u64at(b, at + 16)?
                || start % 4 != 0
                || end > previous_start
            {
                return Err("invalid KTX2 level range/length".into());
            }
            previous_start = start;
            ranges.push((start, end));
            slices.push(start as usize..end as usize);
        }
        ranges.sort_unstable();
        if ranges.windows(2).any(|p| p[0].1 > p[1].0) || ranges.last().unwrap().1 > b.len() as u64 {
            return Err("overlapping or truncated KTX2 sections".into());
        }
        for range in slices {
            levels.push(b[range].to_vec())
        }
        Ok(Self {
            width,
            height,
            layers,
            array: layer_count != 0,
            format,
            levels,
            resident: Default::default(),
        })
    }
    pub fn bytes_per_sample(&self) -> usize {
        if self.format == TextureFormat::R16Unorm {
            2
        } else {
            1
        }
    }
    fn resident(&self, d: &Device, q: &Queue) -> Result<(Texture, TextureView), String> {
        let lim = d.limits();
        if self.width.max(self.height) > lim.max_texture_dimension_2d
            || self.layers > lim.max_texture_array_layers
        {
            return Err("scalar texture exceeds device limits".into());
        }
        if self.format == TextureFormat::R16Unorm
            && !d
                .features()
                .contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM)
        {
            return Err(
                "R16Unorm is not enabled on this device; refusing lossy RGBA8 conversion".into(),
            );
        }
        let mut cache = self.resident.lock().map_err(|_| "scalar cache poisoned")?;
        if let Some((device, texture, view)) = cache.as_ref() {
            if device == d {
                return Ok((texture.clone(), view.clone()));
            }
        }
        let size = wgpu::Extent3d {
            width: self.width,
            height: self.height,
            depth_or_array_layers: self.layers,
        };
        let tex = d.create_texture(&wgpu::TextureDescriptor {
            label: Some("native scalar texture array"),
            size,
            mip_level_count: self.levels.len() as u32,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        for (m, bytes) in self.levels.iter().enumerate() {
            let width = (self.width >> m).max(1);
            let height = (self.height >> m).max(1);
            q.write_texture(
                wgpu::TexelCopyTextureInfo {
                    mip_level: m as u32,
                    ..tex.as_image_copy()
                },
                bytes,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(width * self.bytes_per_sample() as u32),
                    rows_per_image: Some(height),
                },
                wgpu::Extent3d {
                    width,
                    height,
                    ..size
                },
            );
        }
        let dim = if self.array {
            TextureViewDimension::D2Array
        } else {
            TextureViewDimension::D2
        };
        let view = tex.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(dim),
            ..Default::default()
        });
        *cache = Some((d.clone(), tex.clone(), view.clone()));
        Ok((tex, view))
    }
    pub fn upload(&self, d: &Device, q: &Queue) -> Result<Texture, String> {
        self.resident(d, q).map(|p| p.0)
    }
    pub fn view(
        &self,
        d: &Device,
        q: &Queue,
        dim: TextureViewDimension,
    ) -> Result<TextureView, String> {
        if dim
            != if self.array {
                TextureViewDimension::D2Array
            } else {
                TextureViewDimension::D2
            }
        {
            return Err("scalar texture requires a matching 2D/2D array binding".into());
        }
        self.resident(d, q).map(|p| p.1)
    }
    pub fn missing_view(d: &Device, q: &Queue, dim: TextureViewDimension) -> TextureView {
        let extent = wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        };
        let tex = d.create_texture(&wgpu::TextureDescriptor {
            label: Some("missing scalar source"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        q.write_texture(
            tex.as_image_copy(),
            &[0],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: None,
                rows_per_image: None,
            },
            extent,
        );
        tex.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(dim),
            ..Default::default()
        })
    }
    /// Only UI thumbnails and ordinary color-material compatibility request this derivative.
    pub fn preview_rgba8(&self) -> Vec<u8> {
        let n = self.width as usize * self.height as usize;
        self.levels[0]
            .chunks_exact(self.bytes_per_sample())
            .take(n)
            .flat_map(|p| {
                let v = if p.len() == 2 {
                    ((u16::from_le_bytes([p[0], p[1]]) as u32 + 128) / 257) as u8
                } else {
                    p[0]
                };
                [v, v, v, 255]
            })
            .collect()
    }
}

impl ScalarTexture {
    /// Resolve a single Shader Graph resource by asset name before ordinary RGBA/image-list fallback.
    pub fn shader_view(
        device: &Device,
        queue: &Queue,
        name: &str,
        dim: TextureViewDimension,
        library: &crate::textures::TextureLibrary,
        data_library: &crate::textures::TextureLibrary,
    ) -> Option<TextureView> {
        if !matches!(
            dim,
            TextureViewDimension::D2 | TextureViewDimension::D2Array
        ) {
            return None;
        }
        let name = name.trim();
        let asset = [library, data_library]
            .into_iter()
            .find_map(|lib| lib.id_of(name).map(|id| lib.asset(id as usize)))?;
        let scalar = asset.scalar.as_ref()?;
        Some(scalar.view(device, queue, dim).unwrap_or_else(|error| {
            log::warn!("Scalar texture {name}: {error}");
            Self::missing_view(device, queue, dim)
        }))
    }
}
