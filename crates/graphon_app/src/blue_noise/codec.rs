//! Single-channel lossless export and import for PNG and KTX2.
use super::{BitDepth, Parameters, Texture};
use std::io::Cursor;
use std::path::Path;

pub fn encode_png_frame(texture: &Texture, frame: usize) -> Result<Vec<u8>, String> {
    let side = texture.width();
    if frame >= texture.layers() {
        return Err("Invalid noise frame".into());
    }
    let mut result = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut result, side as u32, side as u32);
        encoder.set_color(png::ColorType::Grayscale);
        encoder.set_depth(match texture.parameters.bit_depth {
            BitDepth::R8 => png::BitDepth::Eight,
            BitDepth::R16 => png::BitDepth::Sixteen,
        });
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        let source = &texture.pixels[frame * side * side..(frame + 1) * side * side];
        let bytes: Vec<u8> = match texture.parameters.bit_depth {
            BitDepth::R8 => source
                .iter()
                .map(|&v| ((v as u32 * 255 + 32767) / 65535) as u8)
                .collect(),
            BitDepth::R16 => source.iter().flat_map(|v| v.to_be_bytes()).collect(),
        };
        writer.write_image_data(&bytes).map_err(|e| e.to_string())?;
    }
    Ok(result)
}

pub fn decode_png(bytes: &[u8]) -> Result<Texture, String> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::IDENTITY);
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let size = reader.output_buffer_size().ok_or("PNG output too large")?;
    let mut raw = vec![0u8; size];
    let frame = reader.next_frame(&mut raw).map_err(|e| e.to_string())?;
    if frame.width != frame.height
        || ![16, 32, 64, 128, 256, 512].contains(&frame.width)
        || frame.color_type != png::ColorType::Grayscale
    {
        return Err("PNG must be a supported square grayscale mask".into());
    }
    let depth = match frame.bit_depth {
        png::BitDepth::Eight => BitDepth::R8,
        png::BitDepth::Sixteen => BitDepth::R16,
        _ => return Err("PNG must be 8-bit or 16-bit grayscale".into()),
    };
    let samples = match depth {
        BitDepth::R8 => raw[..frame.buffer_size()]
            .iter()
            .map(|v| *v as u16 * 257)
            .collect(),
        BitDepth::R16 => raw[..frame.buffer_size()]
            .chunks_exact(2)
            .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
            .collect(),
    };
    let parameters = Parameters {
        size: frame.width,
        bit_depth: depth,
        ..Parameters::default()
    };
    Ok(Texture {
        parameters,
        pixels: samples,
    })
}

const KTX2_MAGIC: [u8; 12] = [
    0xAB, 0x4B, 0x54, 0x58, 0x20, 0x32, 0x30, 0xBB, 0x0D, 0x0A, 0x1A, 0x0A,
];
const VK_FORMAT_R8_UNORM: u32 = 9;
const VK_FORMAT_R16_UNORM: u32 = 70;
fn push32(target: &mut Vec<u8>, n: u32) {
    target.extend_from_slice(&n.to_le_bytes());
}
fn push64(target: &mut Vec<u8>, n: u64) {
    target.extend_from_slice(&n.to_le_bytes());
}
fn align4(n: usize) -> usize {
    (n + 3) & !3
}

/// Vulkan-defined single-component, linear, uncompressed 2D image or 2D array.
/// DFD: 4-byte total size, 24-byte basic descriptor, 16-byte R sample.
pub fn encode_ktx2(texture: &Texture) -> Result<Vec<u8>, String> {
    texture.parameters.validate()?;
    let layers = texture.layers();
    encode_scalar_ktx2(
        texture.parameters.size,
        texture.parameters.size,
        if layers == 1 { 0 } else { layers as u32 },
        texture.parameters.bit_depth.bytes(),
        &texture.quantized(),
    )
}

/// Linear R8/R16 UNORM; layer_count==0 means ordinary D2 even for a single image.
pub(crate) fn encode_scalar_ktx2(
    width: u32,
    height: u32,
    layer_count: u32,
    bpp: usize,
    image: &[u8],
) -> Result<Vec<u8>, String> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(layer_count.max(1) as usize))
        .and_then(|n| n.checked_mul(bpp));
    if width == 0 || height == 0 || !matches!(bpp, 1 | 2) || expected != Some(image.len()) {
        return Err("Invalid scalar texture extent or data size".into());
    }
    const DFD_SIZE: usize = 44;
    const HEADER_SIZE: usize = 80;
    const LEVEL_INDEX_SIZE: usize = 24;
    let dfd_offset = HEADER_SIZE + LEVEL_INDEX_SIZE;
    let kvd_offset = dfd_offset + DFD_SIZE;
    let writer = b"KTXwriter\0GraphonEngine Blue Noise\0";
    let kvd_length = 4 + align4(writer.len());
    let data_offset = kvd_offset + kvd_length;
    let mut result = Vec::with_capacity(data_offset + image.len());
    result.extend_from_slice(&KTX2_MAGIC);
    push32(
        &mut result,
        if bpp == 1 {
            VK_FORMAT_R8_UNORM
        } else {
            VK_FORMAT_R16_UNORM
        },
    );
    push32(&mut result, bpp as u32); // typeSize
    push32(&mut result, width);
    push32(&mut result, height);
    push32(&mut result, 0); // pixelDepth (2D)
    push32(&mut result, layer_count);
    push32(&mut result, 1); // faceCount
    push32(&mut result, 1); // levelCount
    push32(&mut result, 0); // no supercompression
    push32(&mut result, dfd_offset as u32);
    push32(&mut result, DFD_SIZE as u32);
    push32(&mut result, kvd_offset as u32); // kvdOffset
    push32(&mut result, kvd_length as u32); // kvdLength
    push64(&mut result, 0); // sgdOffset
    push64(&mut result, 0); // sgdLength
    assert_eq!(result.len(), HEADER_SIZE);
    push64(&mut result, data_offset as u64);
    push64(&mut result, image.len() as u64);
    push64(&mut result, image.len() as u64);
    assert_eq!(result.len(), dfd_offset);
    // Khronos Data Format Descriptor (KHR_DF_MODEL_RGBSDA, linear transfer).
    push32(&mut result, DFD_SIZE as u32);
    result.extend_from_slice(&0u16.to_le_bytes()); // KHR_DF_VENDORID_KHRONOS
    result.extend_from_slice(&0u16.to_le_bytes()); // KHR_DF_KHR_DESCRIPTORTYPE_BASICFORMAT
    result.extend_from_slice(&2u16.to_le_bytes()); // KHR_DF_VERSIONNUMBER_LATEST
    result.extend_from_slice(&40u16.to_le_bytes()); // descriptorBlockSize
    result.extend_from_slice(&[1, 1, 1, 0]); // model RGBSDA, primaries BT709, transfer linear, flags
    result.extend_from_slice(&[0, 0, 0, 0]); // texel block dimensions minus 1
    result.extend_from_slice(&[bpp as u8, 0, 0, 0, 0, 0, 0, 0]); // bytes per plane
    result.extend_from_slice(&0u16.to_le_bytes()); // sample bit offset
    result.push((bpp * 8 - 1) as u8); // bitLength
    result.push(0); // red channel
    result.extend_from_slice(&[0, 0, 0, 0]); // sample positions
    push32(&mut result, 0);
    push32(&mut result, if bpp == 1 { 255 } else { 65535 });
    assert_eq!(result.len(), dfd_offset + DFD_SIZE);
    push32(&mut result, writer.len() as u32);
    result.extend_from_slice(writer);
    result.resize(data_offset, 0);
    result.extend_from_slice(image);
    Ok(result)
}

/// The generator edits only mip zero. Validation, all array planes and mip ranges
/// use the same decoder as cooked textures and native renderer bindings.
fn open_ktx2(bytes: &[u8]) -> Result<(Texture, bool), String> {
    use graphon_render::scalar_texture::ScalarTexture;
    let scalar = ScalarTexture::from_ktx2(bytes)?;
    let side = scalar.width;
    if side != scalar.height || ![16, 32, 64, 128, 256, 512].contains(&side) {
        return Err("Unsupported generator dimensions (the renderer accepts other sizes)".into());
    }
    let frames = scalar.layers;
    if frames > 1 && ![8, 16, 32, 64].contains(&frames) {
        return Err("Unsupported generator frame count (the renderer accepts other arrays)".into());
    }
    // A one-plane array is not equivalent to a D2 view, even with no mip tail.
    // Only the exact layout produced by our own encoder is safe to regenerate
    // in place. Authored KVD, DFD variants, padding, mips and a one-layer array
    // are not representable by Texture and must never be silently discarded.
    let preserve_container = scalar.levels.len() > 1
        || (scalar.array && frames == 1)
        || encode_scalar_ktx2(
            side,
            side,
            if scalar.array { frames } else { 0 },
            scalar.bytes_per_sample(),
            &scalar.levels[0],
        )?
        .as_slice()
            != bytes;
    let data = &scalar.levels[0];
    let (bit_depth, pixels) = if scalar.bytes_per_sample() == 1 {
        (
            BitDepth::R8,
            data.iter().map(|&v| u16::from(v) * 257).collect(),
        )
    } else {
        (
            BitDepth::R16,
            data.chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .collect(),
        )
    };
    let parameters = Parameters {
        size: side,
        layers: frames,
        bit_depth,
        algorithm: if frames > 1 {
            super::Algorithm::Spatiotemporal
        } else {
            super::Algorithm::Classic
        },
        ..Parameters::default()
    };
    Ok((Texture { parameters, pixels }, preserve_container))
}

pub fn decode_ktx2(bytes: &[u8]) -> Result<Texture, String> {
    open_ktx2(bytes).map(|(texture, _)| texture)
}

/// Preserve every authored mip, KVD entry and the array shape when the base
/// matches. A regenerated base cannot inherit stale mips or unknown metadata:
/// only a canonical generator-owned source can be overwritten after editing.
pub(super) fn export_authored_ktx2(
    texture: &Texture,
    source: &Path,
    destination: &Path,
) -> Result<(), String> {
    use std::io::Write;
    let original = std::fs::read(source).map_err(|e| e.to_string())?;
    let (base, protected) = open_ktx2(&original)?;
    let unchanged = base.parameters.bit_depth == texture.parameters.bit_depth
        && base.width() == texture.width()
        && base.layers() == texture.layers()
        && base.quantized() == texture.quantized();
    if source == destination {
        return if unchanged {
            Ok(())
        } else if protected {
            Err("Cannot overwrite authored KTX2 metadata, mip levels or array shape. Set a new export path and export the edited base only.".into())
        } else {
            // This is our canonical, single-level container, so regenerating
            // it in place preserves the established editable-asset workflow.
            std::fs::write(destination, encode_ktx2(texture)?).map_err(|e| e.to_string())
        };
    }
    let bytes = if unchanged {
        original
    } else {
        encode_ktx2(texture)?
    };
    // create_new also protects aliases, hard links and concurrent creators.
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)
        .and_then(|mut file| file.write_all(&bytes))
        .map_err(|e| e.to_string())
}

pub fn export(texture: &Texture, path: &Path) -> Result<(), String> {
    let ext = path
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let bytes = match ext.as_str() {
        "png" if texture.layers() == 1 => encode_png_frame(texture, 0)?,
        "png" => {
            return Err(
                "PNG stores one frame; select a frame explicitly or use KTX2 for a full array"
                    .into(),
            )
        }
        "ktx2" => encode_ktx2(texture)?,
        _ => return Err("Use .png or .ktx2".into()),
    };
    std::fs::write(path, bytes).map_err(|e| e.to_string())
}
pub fn import(path: &Path) -> Result<Texture, String> {
    import_for_editor(path).map(|(texture, _)| texture)
}
pub(super) fn import_for_editor(path: &Path) -> Result<(Texture, bool), String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    match path
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => decode_png(&bytes).map(|texture| (texture, false)),
        "ktx2" => open_ktx2(&bytes),
        _ => Err("Use .png or .ktx2".into()),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::blue_noise::{generate, Algorithm};
    /// Two mip levels; KTX2 level index is largest first, payload smallest first.
    fn layered_r16(width: u32, height: u32, planes: u32) -> Vec<u8> {
        let n = (width * height * planes) as usize;
        let base: Vec<_> = (0..n)
            .flat_map(|i| (32700 + (i % 173) as u16).to_le_bytes())
            .collect();
        let single = encode_scalar_ktx2(width, height, planes, 2, &base).unwrap();
        let tail: Vec<_> = (0..(width / 2).max(1) * (height / 2).max(1) * planes)
            .flat_map(|i| (45001 + (i % 97) as u16).to_le_bytes())
            .collect();
        let mut b = single[..80].to_vec();
        b[40..44].copy_from_slice(&2u32.to_le_bytes());
        b[48..52].copy_from_slice(&128u32.to_le_bytes());
        b[56..64].fill(0);
        let tail_at = 128 + 44;
        let base_at = align4(tail_at + tail.len());
        for v in [
            base_at,
            base.len(),
            base.len(),
            tail_at,
            tail.len(),
            tail.len(),
        ] {
            b.extend_from_slice(&(v as u64).to_le_bytes());
        }
        b.extend_from_slice(&single[104..148]);
        b.extend_from_slice(&tail);
        b.resize(base_at, 0);
        b.extend_from_slice(&base);
        b
    }

    #[test]
    fn generator_and_runtime_validate_all_r16_array_mips_and_dfd() {
        use graphon_render::scalar_texture::ScalarTexture;
        let odd = ScalarTexture::from_ktx2(&layered_r16(7, 3, 5)).unwrap();
        assert_eq!((odd.width, odd.height, odd.layers), (7, 3, 5));
        assert_eq!(odd.levels[1].len(), 3 * 5 * 2);
        for (i, pair) in odd.levels[1].chunks_exact(2).enumerate() {
            assert_eq!(u16::from_le_bytes([pair[0], pair[1]]), 45001 + i as u16);
        }
        let bytes = layered_r16(16, 16, 8);
        let (opened, protected) = open_ktx2(&bytes).unwrap();
        assert!(protected);
        assert_eq!(opened.layers(), 8);
        for (i, &v) in opened.pixels.iter().enumerate() {
            assert_eq!(v, 32700 + (i % 173) as u16);
        }
        for dfd_byte in [4, 10, 16, 24, 28, 31] {
            let mut bad = bytes.clone();
            bad[128 + dfd_byte] ^= 1;
            assert!(open_ktx2(&bad).is_err(), "bad DFD: {dfd_byte}");
        }
        let mut overlap = bytes;
        overlap[104..112].copy_from_slice(&128u64.to_le_bytes());
        assert!(open_ktx2(&overlap).is_err());
    }

    #[test]
    fn authored_r16_array_save_preserves_mips_and_never_replaces_on_regeneration() {
        let dir = std::env::temp_dir().join(format!(
            "graphon-ktx2-save-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        let source = dir.join("original.ktx2");
        let copy = dir.join("copy.ktx2");
        let edited = dir.join("edited.ktx2");
        let bytes = layered_r16(16, 16, 8);
        std::fs::write(&source, &bytes).unwrap();
        let (mut t, protected) = import_for_editor(&source).unwrap();
        assert!(protected);
        export_authored_ktx2(&t, &source, &source).unwrap();
        export_authored_ktx2(&t, &source, &copy).unwrap();
        assert_eq!(std::fs::read(&copy).unwrap(), bytes);
        t.pixels[112] += 1;
        assert!(export_authored_ktx2(&t, &source, &source).is_err());
        assert!(export_authored_ktx2(&t, &source, &copy).is_err());
        export_authored_ktx2(&t, &source, &edited).unwrap();
        assert_eq!(import_for_editor(&edited).unwrap().0.pixels, t.pixels);
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
        assert_eq!(std::fs::read(&copy).unwrap(), bytes);
        let single_array = encode_scalar_ktx2(16, 16, 1, 2, &vec![0; 512]).unwrap();
        assert!(open_ktx2(&single_array).unwrap().1);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn unchanged_single_mip_ktx2_preserves_authored_key_values() {
        let dir = std::env::temp_dir().join(format!(
            "graphon-ktx2-kvd-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        let source = dir.join("original.ktx2");
        let copy = dir.join("copy.ktx2");
        let canonical = encode_scalar_ktx2(16, 16, 0, 2, &vec![7; 512]).unwrap();
        let data = u64::from_le_bytes(canonical[80..88].try_into().unwrap()) as usize;
        let old_kvd_len = u32::from_le_bytes(canonical[60..64].try_into().unwrap());
        let kv = b"KTXorientation\0rd\0";
        let mut bytes = canonical[..data].to_vec();
        let extra = 4 + align4(kv.len());
        push32(&mut bytes, kv.len() as u32);
        bytes.extend_from_slice(kv);
        bytes.resize(data + extra, 0);
        bytes.extend_from_slice(&canonical[data..]);
        bytes[60..64].copy_from_slice(&(old_kvd_len + extra as u32).to_le_bytes());
        bytes[80..88].copy_from_slice(&((data + extra) as u64).to_le_bytes());
        std::fs::write(&source, &bytes).unwrap();
        let (mut t, protected) = import_for_editor(&source).unwrap();
        assert!(protected);
        export_authored_ktx2(&t, &source, &source).unwrap();
        export_authored_ktx2(&t, &source, &copy).unwrap();
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
        assert_eq!(std::fs::read(&copy).unwrap(), bytes);
        t.pixels[5] += 1;
        assert!(export_authored_ktx2(&t, &source, &source).is_err());
        assert_eq!(std::fs::read(&source).unwrap(), bytes);

        // Canonical files stay editable in place.
        let generated = dir.join("generated.ktx2");
        std::fs::write(&generated, &canonical).unwrap();
        assert!(!import_for_editor(&generated).unwrap().1);
        export_authored_ktx2(&t, &generated, &generated).unwrap();
        assert_eq!(import_for_editor(&generated).unwrap().0.pixels, t.pixels);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn png_ktx2_roundtrip_r8_r16_and_arrays() {
        for depth in [BitDepth::R8, BitDepth::R16] {
            for frames in [1, 8] {
                let p = Parameters {
                    algorithm: if frames == 1 {
                        Algorithm::Classic
                    } else {
                        Algorithm::Spatiotemporal
                    },
                    size: 16,
                    layers: frames.max(8),
                    bit_depth: depth,
                    ..Parameters::default()
                };
                let image = generate(&p, |_| {}, || false).unwrap();
                let ktx = decode_ktx2(&encode_ktx2(&image).unwrap()).unwrap();
                assert_eq!(ktx.quantized(), image.quantized());
                assert_eq!(ktx.layers(), image.layers());
                let again = decode_ktx2(&encode_ktx2(&ktx).unwrap()).unwrap();
                assert_eq!(again.quantized(), image.quantized());
                assert_eq!(ktx.parameters.size, p.size);
                assert_eq!(ktx.parameters.bit_depth, p.bit_depth);
                let png = decode_png(&encode_png_frame(&image, 0).unwrap()).unwrap();
                let plane = 16 * 16 * depth.bytes();
                assert_eq!(png.quantized(), image.quantized()[..plane]);
            }
        }
    }
}
