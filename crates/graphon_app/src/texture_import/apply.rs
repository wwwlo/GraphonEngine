use super::*;
use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_TRANSACTION: AtomicU64 = AtomicU64::new(0);

/// Bake a draft before changing either file. Only a successful cook may update
/// the runtime path and .meta. Unlike material registration this is explicit UI work.
pub(crate) fn apply_import_settings(
    path: &Path,
    key: &str,
    settings: &TextureSettings,
) -> Result<TextureAsset, String> {
    apply_import_settings_with_finalizer(path, key, settings, || Ok(()))
}

fn apply_import_settings_with_finalizer(
    path: &Path,
    key: &str,
    settings: &TextureSettings,
    before_finalize: impl FnOnce() -> Result<(), String>,
) -> Result<TextureAsset, String> {
    let settings = settings.clone().normalized();
    if !texture_import_editable(path, &settings) || !path.is_file() {
        return Err("Настройки доступны только для источников GTEX".into());
    }
    let hash = asset_ids::content_hash(path).ok_or("Источник не читается")?;
    let image = build_gtex(path, &settings)?;
    let asset = asset_from_image(key, image.clone())?;
    if asset_ids::content_hash(path) != Some(hash) {
        return Err("Источник изменился во время импорта; повторите операцию".into());
    }

    let suffix = format!(
        "{}-{}",
        std::process::id(),
        NEXT_TRANSACTION.fetch_add(1, Ordering::Relaxed)
    );
    let meta = asset_ids::meta_path_of(path);
    let meta_backup = meta.with_extension(format!("texture-import-{suffix}.bak"));
    let had_meta = snapshot(&meta, &meta_backup).map_err(|e| e.to_string())?;
    let mut files = None;

    let done = (|| {
        let rec = asset_ids::refresh_meta_hashed(path, asset_ids::MetaKind::Texture, Some(hash))
            .ok_or("Не удалось обновить .meta")?
            .record;
        let runtime = runtime_gtex_path(path, rec.uid);
        let stage = runtime.with_extension(format!("texture-import-{suffix}.tmp"));
        let backup = runtime.with_extension(format!("texture-import-{suffix}.bak"));
        fs::create_dir_all(runtime.parent().unwrap()).map_err(|e| e.to_string())?;
        let had_runtime = snapshot(&runtime, &backup).map_err(|e| e.to_string())?;
        let files = files.insert((runtime, stage, backup, had_runtime, false));
        tex_codec::write_gtex(&files.1, &image)?;
        if !asset_ids::set_tex_settings(path, &settings) {
            return Err("Не удалось записать настройки .meta".into());
        }
        fs::rename(&files.1, &files.0).map_err(|e| e.to_string())?;
        files.4 = true;
        before_finalize()?;
        if !asset_ids::set_tex_runtime(
            path,
            hash,
            tex_settings_fingerprint(&settings),
            CONV_TEX_VERSION,
        ) {
            return Err("Не удалось записать отпечаток импортированной текстуры".into());
        }
        Ok(())
    })();

    if let Err(e) = done {
        let mut errors = Vec::new();
        if let Some((runtime, stage, backup, had_runtime, replaced)) = &files {
            if *replaced {
                if let Err(restore) = rollback(runtime, backup, *had_runtime) {
                    errors.push(format!("{}: {restore}", runtime.display()));
                }
            } else {
                let _ = fs::remove_file(backup);
            }
            let _ = fs::remove_file(stage);
        }
        if let Err(restore) = rollback(&meta, &meta_backup, had_meta) {
            errors.push(format!("{}: {restore}", meta.display()));
        }
        return if errors.is_empty() {
            Err(e)
        } else {
            Err(format!(
                "{e}; не удалось восстановить: {}",
                errors.join(", ")
            ))
        };
    }

    if let Some((_, _, backup, _, _)) = files {
        let _ = fs::remove_file(backup);
    }
    let _ = fs::remove_file(meta_backup);
    Ok(asset)
}

fn snapshot(path: &Path, backup: &Path) -> std::io::Result<bool> {
    match fs::copy(path, backup) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !path.exists() => Ok(false),
        Err(e) => {
            let _ = fs::remove_file(backup);
            Err(e)
        }
    }
}

fn rollback(path: &Path, backup: &Path, existed: bool) -> std::io::Result<()> {
    if existed {
        fs::rename(backup, path)
    } else {
        match fs::remove_file(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rollback_restores_previous_runtime_and_meta_after_late_error() {
        let dir =
            std::env::temp_dir().join(format!("texture-import-rollback-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("fixture.png");
        let mut png = png::Encoder::new(fs::File::create(&source).unwrap(), 4, 4);
        png.set_color(png::ColorType::Rgba);
        png.set_depth(png::BitDepth::Eight);
        png.write_header()
            .unwrap()
            .write_image_data(&[25, 60, 90, 90].repeat(16))
            .unwrap();
        let original = TextureSettings::default();
        apply_import_settings(&source, "fixture", &original).unwrap();
        let record = asset_ids::read_meta(&source).unwrap();
        let runtime = runtime_gtex_path(&source, record.uid);
        let meta = asset_ids::meta_path_of(&source);
        let files = [&source, &runtime, &meta];
        let before = files.map(|p| fs::read(p).unwrap());
        let draft = TextureSettings {
            discard_alpha: true,
            ..original
        };
        assert_eq!(
            apply_import_settings_with_finalizer(&source, "fixture", &draft, || Err(
                "simulated failure".into()
            ))
            .err()
            .unwrap(),
            "simulated failure"
        );
        assert_eq!(files.map(|p| fs::read(p).unwrap()), before);
        fs::remove_dir_all(dir).unwrap();
    }
}
