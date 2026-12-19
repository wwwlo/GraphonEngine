//! Usage: grass_ga_cook source.png output.ggrass 12|24 material_alpha_cutoff
use graphon_app::grass_ga::{cook, reference_mips, to_bytes, GrassFormat};
use std::{io::Write, path::Path};

/// The file watcher must never observe a primary without its entire companion.
fn publish(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let file = path
        .file_name()
        .ok_or("missing output file name")?
        .to_string_lossy();
    let tmp = path.with_file_name(format!(".{file}.{}.tmp", std::process::id()));
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(|e| e.to_string())?;
    let result = f.write_all(bytes).and_then(|_| f.sync_all());
    drop(f);
    if let Err(e) = result.and_then(|_| std::fs::rename(&tmp, path)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("{}: {e}", path.display()));
    }
    Ok(())
}

fn main() -> Result<(), String> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() != 4 {
        return Err(
            "usage: grass_ga_cook source.png output.ggrass 12|24 material_alpha_cutoff".into(),
        );
    }
    let output = Path::new(&args[1]);
    if !output
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("ggrass"))
    {
        return Err("output must use .ggrass; refusing to overwrite the source image".into());
    }
    let mode = match args[2].to_str() {
        Some("12") => GrassFormat::GrassGA12,
        Some("24") => GrassFormat::GrassGA24,
        _ => return Err("format must be 12 or 24".into()),
    };
    let cutoff = args[3]
        .to_str()
        .and_then(|s| s.parse::<f32>().ok())
        .ok_or("invalid cutoff")?;
    let src = image::open(&args[0]).map_err(|e| e.to_string())?.to_rgba8();
    let (w, h) = src.dimensions();
    let mips = reference_mips(&src, w, h, cutoff)?;
    let asset = cook(&args[1].to_string_lossy(), mode, &mips)?;
    let bytes = to_bytes(&asset)?;
    publish(output, &bytes)?;
    println!(
        "{mode:?}: {w}x{h}, {} levels, {} bytes -> {}",
        mips.len(),
        bytes.len(),
        args[1].to_string_lossy()
    );
    Ok(())
}
