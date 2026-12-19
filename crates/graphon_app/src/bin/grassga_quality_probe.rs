//! Compare production grass codecs, not nominal format limits. Run from the repository root.
#[path = "grassga_quality/metrics.rs"]
mod metrics;
use graphon_app::grass_ga::{cook, decoded_mips, reference_mips, GrassFormat};
use metrics::{measure, Score};
use std::fmt::Write as _;
use std::path::PathBuf;
const CUTOFF: f32 = 0.25;
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let input = PathBuf::from(
        args.next()
            .unwrap_or_else(|| "assets/Grass/Grass_export_Color.png".into()),
    );
    let output = PathBuf::from(
        args.next()
            .unwrap_or_else(|| "docs/grassga_acceptance/atlas-quality.csv".into()),
    );
    if args.next().is_some() {
        return Err("usage: grassga_quality_probe [input_rgba_png [output_csv]]".into());
    }
    let image = image::open(&input)?;
    if image.color() != image::ColorType::Rgba8 {
        return Err("expected 8-bit RGBA input".into());
    }
    let pixels = image.into_rgba8();
    let reference = reference_mips(&pixels, pixels.width(), pixels.height(), CUTOFF)?;
    let mut csv = format!(
        "format,mip,width,height,{},primary_bc7_blocks,changed_vs_bc7_blocks\n",
        Score::COLUMNS
    );
    let mut baseline_blocks: Vec<Vec<u8>> = Vec::new();
    let mut baseline_rba: Vec<Vec<[u8; 3]>> = Vec::new();
    for (format, label) in [
        (GrassFormat::Bc7, "BC7"),
        (GrassFormat::GrassGA12, "GrassGA12"),
        (GrassFormat::GrassGA24, "GrassGA24"),
    ] {
        let encoded = cook(label, format, &reference)?;
        let decoded = decoded_mips(&encoded)?;
        if reference.len() != decoded.len() {
            return Err(format!("{label}: decoded mip count mismatch").into());
        }
        let mut total = Score::default();
        let (mut total_blocks, mut total_changes) = (0, 0);
        let primary = encoded.native.as_ref().ok_or("no encoded primary plane")?;
        for (mip, (src, dst)) in reference.iter().zip(&decoded).enumerate() {
            if (src.width, src.height) != (dst.width, dst.height) {
                return Err(format!("{label}: mip {mip} dimension mismatch").into());
            }
            let (mut nb, mut nc) = (0usize, 0usize);
            if format != GrassFormat::GrassGA12 {
                let blocks = &primary.mips[mip].bytes;
                nb = blocks.len() / 16;
                if nb != (src.width.div_ceil(4) * src.height.div_ceil(4)) as usize
                    || blocks.len() % 16 != 0
                {
                    return Err(format!("{label}: invalid BC7 byte count at mip {mip}").into());
                }
                if format == GrassFormat::Bc7 {
                    baseline_blocks.push(blocks.to_vec());
                    baseline_rba.push(
                        dst.rgba
                            .chunks_exact(4)
                            .map(|p| [p[0], p[2], p[3]])
                            .collect(),
                    );
                } else {
                    let control = &baseline_blocks[mip];
                    nc = control
                        .chunks_exact(16)
                        .zip(blocks.chunks_exact(16))
                        .filter(|(a, b)| a != b)
                        .count();
                    for (i, (d, s)) in dst
                        .rgba
                        .chunks_exact(4)
                        .zip(src.rgba.chunks_exact(4))
                        .enumerate()
                    {
                        let c = baseline_rba[mip][i];
                        for (ch, orig) in [(0, c[0]), (2, c[1]), (3, c[2])] {
                            if !(s[ch].min(orig)..=s[ch].max(orig)).contains(&d[ch]) {
                                return Err(format!("GA24 mip {mip} texel {i}: channel {ch} is outside source-to-control range").into());
                            }
                        }
                    }
                    if dst
                        .green_linear
                        .iter()
                        .zip(&src.green_linear)
                        .any(|(d, s)| (d - s).abs() > 0.5 / 65535.0 + 1e-7)
                    {
                        return Err(format!("GA24 G exceeds half an R16 step at mip {mip}").into());
                    }
                }
            }
            total_blocks += nb;
            total_changes += nc;
            let block_stats = if format == GrassFormat::GrassGA12 {
                ",".to_owned()
            } else {
                format!("{nb},{nc}")
            };
            let row = measure(
                (src.width, src.height),
                (&src.rgba, &src.green_linear),
                (&dst.rgba, &dst.green_linear),
                CUTOFF,
            )?;
            writeln!(
                csv,
                "{label},{mip},{},{},{},{block_stats}",
                src.width,
                src.height,
                row.values()
            )?;
            total.merge(row);
        }
        let block_stats = if format == GrassFormat::GrassGA12 {
            ",".to_owned()
        } else {
            format!("{total_blocks},{total_changes}")
        };
        writeln!(csv, "{label},ALL,,,{},{block_stats}", total.values())?;
        eprintln!(
            "{label}: {} mips; FN={} FP={} of {} texels",
            reference.len(),
            total.fn_,
            total.fp,
            total.pixels
        );
    }
    if let Some(dir) = output.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&output, csv)?;
    println!("{} -> {}", input.display(), output.display());
    Ok(())
}
