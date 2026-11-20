//! Кастомный курсор игры (OS-уровень, winit `CustomCursor`): декод PNG/.gtex
//! в RGBA + кеш CustomCursor + применение к окну. Меню «как в Сталкере»
//! (гэп-анализ 11-20): картинка — настройка проекта (project.gproj) и/или
//! нода ui-set-cursor; показ в Play — нода ui-cursor-captured (иначе курсор
//! захвачен и скрыт). Спрайт поверх кадра не делаем — OS-курсор скейлится
//! системой и виден поверх всего без перерисовки.
//!
//! Курсором пишут двое (App — grab/visible, egui-winit — иконки панелей),
//! поэтому apply зовётся в конце App::frame после editor.build — иначе egui
//! перезапишет кастомную иконку своей.

use std::collections::HashMap;
use std::path::Path;

use winit::event_loop::ActiveEventLoop;
use winit::window::{Cursor, CursorIcon, CustomCursor, Window};

/// winit отказывается от курсоров больше 2048px (MAX_CURSOR_SIZE, cursor.rs).
pub const MAX_CURSOR: u32 = 2048;

/// Желаемый курсор: rel-путь ассета (PNG или .gtex) + хот-спот в пикселях
/// картинки. Пустой path — системный курсор.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct CursorSpec {
    pub path: String,
    pub hotspot: (u16, u16),
}

/// Путь rel на диске — как у UI-загрузок (world/ui.rs on_disk): читатели
/// дают assets/-префикс, корень — ui_assets_root (в тестах абсолютный, чтобы
/// не зависеть от чужого chdir).
fn on_disk(rel: &str) -> std::path::PathBuf {
    crate::world::ui::ui_assets_root().join(rel.strip_prefix("assets/").unwrap_or(rel))
}

/// Декодировать курсорную картинку в RGBA8. PNG — decode_png_rgba_bytes,
/// .gtex — read_gtex + decode_level_rgba8 (уровень 0, BC/16f → байты).
/// Больше 2048px — ресайз с пропорцией (иначе winit вернёт Err).
pub fn decode_cursor_rgba(rel: &str) -> Option<(Vec<u8>, u16, u16)> {
    let path = on_disk(rel);
    let (mut rgba, mut w, mut h) = if rel.ends_with(".gtex") {
        let img = crate::tex_codec::read_gtex(&path)?;
        let level = img.levels.first()?;
        (
            crate::texture_import::decode_level_rgba8(img.format, level),
            img.width,
            img.height,
        )
    } else {
        let bytes = std::fs::read(&path).ok()?;
        crate::gltf::decode_png_rgba_bytes(&bytes).ok()?
    };
    if w.max(h) > MAX_CURSOR {
        let k = MAX_CURSOR as f32 / w.max(h) as f32;
        let dw = ((w as f32 * k).round() as u32).max(1);
        let dh = ((h as f32 * k).round() as u32).max(1);
        rgba = crate::tex_codec::resize_rgba(&rgba, w, h, dw, dh, true);
        log::info!("курсор {rel}: {w}×{h} → {dw}×{dh} (лимит {MAX_CURSOR})");
        w = dw;
        h = dh;
    }
    Some((rgba, w as u16, h as u16))
}

/// Состояние кастомного курсора приложения. desired — последнее желаемое
/// (нода/настройка проекта), cache — готовые CustomCursor (создание требует
/// ActiveEventLoop, поэтому отложенное: pending добивается в window_event),
/// applied — что реально стоит на окне (None — системный курсор).
#[derive(Default)]
pub struct CursorManager {
    desired: Option<CursorSpec>,
    pending: Vec<CursorSpec>,
    cache: HashMap<CursorSpec, CustomCursor>,
    applied: Option<CursorSpec>,
}

impl CursorManager {
    /// Новое желаемое состояние (пустой path внутри spec = системный курсор,
    /// подаётся как None).
    pub fn request(&mut self, spec: Option<CursorSpec>) {
        let spec = spec.filter(|s| !s.path.is_empty());
        if self.desired == spec {
            return;
        }
        self.desired = spec;
        if let Some(s) = &self.desired {
            if !self.cache.contains_key(s) && !self.pending.contains(s) {
                self.pending.push(s.clone());
            }
        }
    }

    /// Добить отложенные: декод + create_custom_cursor. Зовётся там, где есть
    /// ActiveEventLoop (resumed, RedrawRequested в window_event).
    pub fn ensure(&mut self, event_loop: &ActiveEventLoop) {
        let pending = std::mem::take(&mut self.pending);
        for spec in pending {
            if self.cache.contains_key(&spec) {
                continue;
            }
            match decode_cursor_rgba(&spec.path) {
                Some((rgba, w, h)) => match CustomCursor::from_rgba(
                    rgba,
                    w,
                    h,
                    spec.hotspot.0.min(w - 1),
                    spec.hotspot.1.min(h - 1),
                ) {
                    Ok(source) => {
                        self.cache
                            .insert(spec, event_loop.create_custom_cursor(source));
                    }
                    Err(e) => log::warn!("курсор {}: {e}", spec.path),
                },
                None => log::warn!("курсор {}: не декодировался", spec.path),
            }
        }
    }

    /// Применить к окну. active — кастомный курсор уместен сейчас (игра/Play,
    /// курсор не захвачен); иначе одноразово возвращаем системный курсор.
    /// Set только при смене — set_cursor каждый кадр дороже, чем сравнение.
    pub fn apply(&mut self, window: &Window, active: bool) {
        let want: Option<&CursorSpec> = if active { self.desired.as_ref() } else { None };
        let want_cached = want.filter(|s| self.cache.contains_key(*s));
        match (want_cached, &self.applied) {
            (Some(s), applied) if applied.as_ref() == Some(s) => {}
            (Some(s), _) => {
                let cursor = self.cache.get(s).expect("отфильтровано выше").clone();
                window.set_cursor(Cursor::Custom(cursor));
                self.applied = Some(s.clone());
            }
            (None, Some(_)) => {
                window.set_cursor(CursorIcon::Default);
                self.applied = None;
            }
            (None, None) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PNG (любой малый RGBA) пишем кодировщиком `image` — рукописные байты
    /// легко оказываются битыми. Каталог — временный под assets (как у gtex-
    /// теста): on_disk смотрит в ui_assets_root.
    fn write_png(dir: &str, name: &str, w: u32, h: u32) {
        let root = crate::world::ui::ui_assets_root();
        let dir = root.join(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(name);
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for px in rgba.chunks_exact_mut(4) {
            px[0] = 255;
            px[3] = 255;
        }
        image::save_buffer(&file, &rgba, w, h, image::ColorType::Rgba8).unwrap();
    }

    #[test]
    fn decodes_png_rgba() {
        write_png("cursor_test_tmp", "c.png", 3, 2);
        let (rgba, w, h) = decode_cursor_rgba("cursor_test_tmp/c.png").expect("PNG декод");
        assert_eq!((w, h), (3, 2));
        assert_eq!(rgba.len(), 3 * 2 * 4);
        assert_eq!(rgba[0..4], [255, 0, 0, 255]);
        std::fs::remove_dir_all(crate::world::ui::ui_assets_root().join("cursor_test_tmp")).ok();
    }

    #[test]
    fn spec_empty_path_is_default_cursor() {
        let mut m = CursorManager::default();
        // Пустой path — то же, что «курсор не задан»: pending не растёт.
        m.request(Some(CursorSpec {
            path: String::new(),
            hotspot: (0, 0),
        }));
        assert!(m.pending.is_empty());
        assert!(m.desired.is_none());
        m.request(Some(CursorSpec {
            path: "ui/cursor.png".into(),
            hotspot: (2, 3),
        }));
        assert_eq!(m.pending.len(), 1);
        // Тот же spec повторно — dedup.
        m.request(Some(CursorSpec {
            path: "ui/cursor.png".into(),
            hotspot: (2, 3),
        }));
        assert_eq!(m.pending.len(), 1);
        // Смена хот-спота — другой ключ.
        m.request(Some(CursorSpec {
            path: "ui/cursor.png".into(),
            hotspot: (0, 0),
        }));
        assert_eq!(m.pending.len(), 2);
    }

    /// gtex-ветка decode: пишем минимальный .gtex (Rgba8 2×1) во временный
    /// файл под assets (ui_assets_root в тестах — реальный каталог репо).
    /// Каталог свой: тесты ходят параллельно (общий cursor_test_tmp с PNG-
    /// тестом гонялся бы за удалением).
    #[test]
    fn decodes_gtex_level0() {
        let root = crate::world::ui::ui_assets_root();
        let dir = root.join("cursor_test_tmp_gtex");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("c.gtex");
        let img = crate::tex_codec::GtexImage {
            format: crate::tex_codec::GtexFormat::Rgba8,
            srgb: true,
            invert_g: false,
            width: 2,
            height: 1,
            levels: vec![crate::tex_codec::GtexLevel {
                width: 2,
                height: 1,
                data: vec![255, 0, 0, 255, 0, 255, 0, 128],
            }],
        };
        crate::tex_codec::write_gtex(&file, &img).unwrap();
        let (rgba, w, h) = decode_cursor_rgba("cursor_test_tmp_gtex/c.gtex").expect("gtex декод");
        assert_eq!((w, h), (2, 1));
        assert_eq!(rgba, vec![255, 0, 0, 255, 0, 255, 0, 128]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn clamps_oversize() {
        // 4×2 → лимит 2: ресайз с пропорцией 2×1.
        let src = vec![255u8; 4 * 2 * 4];
        let out = crate::tex_codec::resize_rgba(&src, 4, 2, 2, 1, true);
        assert_eq!(out.len(), 2 * 1 * 4);
    }
}
