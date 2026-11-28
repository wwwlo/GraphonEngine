//! Файловый хвост фотографий: owned RGBA → PNG вне рендер-потока.

use std::path::{Path, PathBuf};

pub struct PngWriter {
    executor: crate::background::BackgroundExecutor,
    next_generation: u64,
}

impl PngWriter {
    pub fn new() -> Self {
        Self {
            executor: crate::background::BackgroundExecutor::new(1, 64),
            next_generation: 0,
        }
    }

    pub fn submit(&mut self, path: PathBuf, width: u32, height: u32, rgba: Vec<u8>) {
        // Завершённые ответы освобождают ключи; ошибки уже залогированы worker'ом.
        self.executor.drain_ready();
        let generation = self.next_generation;
        self.next_generation = self.next_generation.wrapping_add(1);
        let key = crate::background::TaskKey::new("photo", path.to_string_lossy(), generation);
        if let Err(error) = self.executor.try_submit(key, move |_| {
            match write_png_file(&path, width, height, &rgba) {
                Ok(()) => log::info!("фото: {}", path.display()),
                Err(error) => log::error!("фото {}: {error}", path.display()),
            }
        }) {
            log::error!("очередь записи фото: {error:?}");
        }
    }
}

impl Default for PngWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for PngWriter {
    fn drop(&mut self) {
        self.executor.shutdown();
    }
}

pub fn write_png_file(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let file = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .map_err(|e| format!("{}: {e}", path.display()))?
        .write_image_data(rgba)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_png_writer_flushes_fifo_on_drop() {
        let dir = std::env::temp_dir().join(format!(
            "graphon_photo_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("nested/photo.png");
        let mut writer = PngWriter::new();
        for rgba in [[255u8, 0, 0, 255], [0, 255, 0, 255]] {
            writer.submit(path.clone(), 1, 1, rgba.to_vec());
        }
        drop(writer);
        let (rgba, w, h) = crate::gltf::load_png_rgba(&path.to_string_lossy()).unwrap();
        assert_eq!((w, h), (1, 1));
        assert_eq!(rgba, [0, 255, 0, 255]);
        let _ = std::fs::remove_dir_all(dir);
    }
}
