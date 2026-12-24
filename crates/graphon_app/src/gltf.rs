//! Загрузка glTF-мешей (этап 7, ассеты): позиции + нормали + индексы →
//! [`CpuMesh`]. Минимум для статичной геометрии — UV и текстуры следующая
//! ступень ассет-пайплайна. Крейт `gltf` читает документ и бинарные буферы
//! (.bin и data:-URI), конверсия в формат движка — здесь.
//!
//! Отсутствующие нормали генерируются плоскими (по треугольникам, вершины
//! дублируются) — flat-shading, честный фолбэк для нетекстурированных моделей.

use std::path::Path;

use glam::{Mat4, Quat, Vec3, Vec4};
use graphon_render::anim::{
    Channel, ChannelTarget, ChannelValues, Clip, Interpolation, LocalTransform, Skeleton,
    MAX_JOINTS,
};
use graphon_render::mesh::{
    compute_tangents, smooth_normals, CpuMesh, MeshSurface, MorphTargets, SkinAsset,
};

/// Декодирование PNG в RGBA8 (текстуры материалов, этап 7b). Кодеков —
/// минимум: PNG покрывает ассеты движка, JPG/TGA/EXR — импорт текстур
/// (`texture_import`).
pub fn load_png_rgba(path: &str) -> Result<(Vec<u8>, u32, u32), String> {
    let file = std::fs::File::open(path).map_err(|e| format!("текстура {path}: {e}"))?;
    decode_png_rgba_bytes_reader(std::io::BufReader::new(file))
        .map_err(|e| format!("текстура {path}: {e}"))
}

/// Декод PNG-байтов в RGBA8 (jpeg-кэш импорта, внутренние PNG).
pub fn decode_png_rgba_bytes(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
    decode_png_rgba_bytes_reader(std::io::Cursor::new(bytes))
}

fn decode_png_rgba_bytes_reader<R: std::io::BufRead + std::io::Seek>(
    reader: R,
) -> Result<(Vec<u8>, u32, u32), String> {
    let mut decoder = png::Decoder::new(reader);
    // Декодер распаковывает индексы построчно и применяет PLTE/tRNS;
    // без записи альфы в tRNS цвет непрозрачен.
    let header = decoder.read_header_info().map_err(|e| e.to_string())?;
    if header.color_type == png::ColorType::Indexed {
        decoder.set_transformations(png::Transformations::ALPHA);
    }
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0; reader.output_buffer_size().ok_or("слишком большой PNG")?];
    let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let (w, h) = (info.width, info.height);
    buf.truncate(info.buffer_size());
    let bytes = buf.as_slice();
    match (info.color_type, info.bit_depth) {
        (png::ColorType::Rgba, png::BitDepth::Eight) => Ok((buf, w, h)),
        // Unity-паки сплошь RGB-альбедо и 16-бит карты — расширяем до
        // RGBA8 (альфа 255; у 16-бит берётся старший байт — PNG хранит
        // сэмплы big-endian).
        (png::ColorType::Rgb, png::BitDepth::Eight) => {
            let n = (w * h) as usize;
            let mut out = vec![255u8; n * 4];
            for i in 0..n {
                out[i * 4..i * 4 + 3].copy_from_slice(&bytes[i * 3..i * 3 + 3]);
            }
            Ok((out, w, h))
        }
        (png::ColorType::Rgb, png::BitDepth::Sixteen) => {
            let n = (w * h) as usize;
            let mut out = vec![255u8; n * 4];
            for i in 0..n {
                out[i * 4] = bytes[i * 6];
                out[i * 4 + 1] = bytes[i * 6 + 2];
                out[i * 4 + 2] = bytes[i * 6 + 4];
            }
            Ok((out, w, h))
        }
        (png::ColorType::Grayscale, depth) => {
            let step = if depth == png::BitDepth::Sixteen {
                2
            } else {
                1
            };
            let n = (w * h) as usize;
            let mut out = vec![255u8; n * 4];
            for i in 0..n {
                let g = bytes[i * step];
                out[i * 4..i * 4 + 3].copy_from_slice(&[g, g, g]);
            }
            Ok((out, w, h))
        }
        (png::ColorType::GrayscaleAlpha, depth) => {
            let step = if depth == png::BitDepth::Sixteen {
                4
            } else {
                2
            };
            let n = (w * h) as usize;
            let mut out = vec![255u8; n * 4];
            for i in 0..n {
                let g = bytes[i * step];
                let a = bytes[i * step + step / 2];
                out[i * 4..i * 4 + 3].copy_from_slice(&[g, g, g]);
                out[i * 4 + 3] = a;
            }
            Ok((out, w, h))
        }
        (ct, bd) => Err(format!(
            "нужен RGBA8 (или RGB/Grayscale 8/16-бит), получен {:?}/{:?}",
            ct, bd
        )),
    }
}

/// Загрузка по сценовой ссылке "file:путь#имя". Возвращает (имя для
/// библиотеки — полная ссылка, геометрия): round-trip сохранения сцены
/// стабильный, имя в библиотеке = ключ в RON.
pub fn load_gltf_ref(r#ref: &str) -> Result<(String, CpuMesh), String> {
    let rest = r#ref
        .strip_prefix("file:")
        .ok_or_else(|| format!("«{}»: не file-ссылка", r#ref))?;
    let (path, name) = match rest.split_once('#') {
        Some((p, n)) => (p, Some(n)),
        None => (rest, None),
    };
    // Морфы здесь не нужны: ссылки тянутся через диспетчер/конвертер (16g).
    let (cpu, _surfaces, _morphs) = load_gltf_mesh(path, name)?;
    Ok((r#ref.to_string(), cpu))
}

// ─── Открытый source (П1: парс один раз, извлечение — многократно) ────────

/// Открытый glTF/GLB: документ + бинарные буферы. П.full парсинг файла
/// дорог (JSON + чтение .bin/GLB-чанка), а convert_all извлекает все
/// меши файла — source открывается один раз, извлечение идёт по ссылке.
pub struct GltfSource {
    pub document: gltf::Document,
    pub buffers: Vec<gltf::buffer::Data>,
}

/// Открыть glTF/GLB по уже разрешённому пути: полный парс документа и
/// буферов (.bin и data:-URI).
pub fn open_gltf_source(resolved: &Path) -> Result<GltfSource, String> {
    let (document, buffers, _images) = gltf::import(resolved.to_str().unwrap_or_default())
        .map_err(|e| format!("glTF {}: {e}", resolved.display()))?;
    Ok(GltfSource { document, buffers })
}

// ─── Настройки импорта (этап 18a) ─────────────────────────────────────────

/// Применить настройки импорта к статичному мешу: масштаб позиций (и дельт
/// морфов — они тоже позиции), переворот V UV. Дефолтные настройки — no-op.
pub fn apply_import_settings(
    cpu: &mut CpuMesh,
    morphs: &mut Option<MorphTargets>,
    s: &crate::asset_ids::ImportSettings,
) {
    if s.is_default() {
        return;
    }
    let (sc, flip) = (s.scale, s.flip_uv_v);
    for v in &mut cpu.vertices {
        v[0] *= sc;
        v[1] *= sc;
        v[2] *= sc;
        if flip {
            v[7] = 1.0 - v[7];
            // V' = 1 - V preserves dP/dU and negates dP/dV.
            v[11] = -v[11];
        }
    }
    // Сглаживание (48): усреднить нормали по позициям и пересчитать тангенты
    // — старые ортонормализованы к прежним (по-граневым) нормалям.
    if s.smooth_normals {
        smooth_normals(&mut cpu.vertices);
        compute_tangents(&mut cpu.vertices, &cpu.indices);
    }
    if let Some(morphs) = morphs {
        for deltas in &mut morphs.deltas {
            for (_, d) in deltas {
                *d = [d[0] * sc, d[1] * sc, d[2] * sc];
            }
        }
    }
}

/// Применить настройки к скин-ассету: геометрия масштабируется как
/// статичная, вместе с ней — скелет (rest-переносы и переводы inverse
/// биндов: p' = s·p ⇒ M' = S·M·S⁻¹ — линейные части не меняются) и
/// трансляционные каналы клипов. Джойнты/веса вершин не трогаются.
pub fn apply_import_settings_skin(skin: &mut SkinAsset, s: &crate::asset_ids::ImportSettings) {
    if s.is_default() {
        return;
    }
    let sc = s.scale;
    let skeleton = std::sync::Arc::make_mut(&mut skin.skeleton);
    for rest in &mut skeleton.rest_local {
        rest.t *= sc;
    }
    for m in &mut skeleton.inverse_binds {
        // Трансляция матрицы — 4-й столбец (w_axis), «столбцовый» glam.
        m.w_axis.x *= sc;
        m.w_axis.y *= sc;
        m.w_axis.z *= sc;
    }
    let clips = std::sync::Arc::make_mut(&mut skin.clips);
    for clip in clips.iter_mut() {
        for ch in &mut clip.channels {
            // Масштабируются только трансляции: M' = S·M·S⁻¹ оставляет
            // локальный масштаб S' = S, ротации не трогаются.
            if ch.target == ChannelTarget::Translation {
                if let ChannelValues::Vec3(values) = &mut ch.values {
                    for t in values {
                        *t *= sc;
                    }
                }
            }
        }
    }
}

/// Загрузка меша с настройками импорта (этап 18a).
pub fn load_gltf_mesh_s(
    path: &str,
    name: Option<&str>,
    s: &crate::asset_ids::ImportSettings,
) -> Result<(CpuMesh, Vec<MeshSurface>, Option<MorphTargets>), String> {
    let (mut cpu, surfaces, mut morphs) = load_gltf_mesh(path, name)?;
    apply_import_settings(&mut cpu, &mut morphs, s);
    Ok((cpu, surfaces, morphs))
}

/// Загрузка скин-меша с настройками импорта (этап 18a).
pub fn load_gltf_skin_s(
    path: &str,
    name: Option<&str>,
    s: &crate::asset_ids::ImportSettings,
) -> Result<(CpuMesh, SkinAsset, Vec<MeshSurface>, Option<MorphTargets>), String> {
    let (mut cpu, mut skin, surfaces, mut morphs) = load_gltf_skin(path, name)?;
    apply_import_settings(&mut cpu, &mut morphs, s);
    apply_import_settings_skin(&mut skin, s);
    Ok((cpu, skin, surfaces, morphs))
}

/// Путь ассета → существующий файл: как задан, иначе относительно корня
/// ассетов «assets/». Ссылки Content Browser и сохранённых сцен живут
/// относительно корня («meshes/x.glb»), загрузка идёт от CWD процесса —
/// без резолвинга перезагрузка сцены с импортированными мешами ловила
/// куб-заглушку. Несуществующий путь резолвится под корень — писатели
/// (сохранение .gui/.geb панелями) обязаны попасть в дерево ассетов,
/// а не в CWD процесса.
pub fn resolve_asset_path(path: &str) -> std::path::PathBuf {
    // Loose-моды: победитель мода важнее базового файла, поэтому таблица
    // монтирования проверяется до обычного is_file().
    if let Some(p) = crate::asset_mounts::resolve_asset(path) {
        return p;
    }
    let resolved = resolve_asset_path_in(Path::new(crate::content_browser::ROOT), path);
    // Cargo unit tests use the crate directory as CWD. Only test binaries
    // fall back to the checked-in assets directory in the workspace.
    #[cfg(test)]
    if !resolved.is_file() && path.starts_with("assets/") {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("workspace root");
        let fixture = repo.join(path);
        if fixture.is_file() {
            return fixture;
        }
    }
    resolved
}
/// Чистая версия для тестов: корень ассетов — параметр.
pub(crate) fn resolve_asset_path_in(root: &Path, path: &str) -> std::path::PathBuf {
    let p = Path::new(path);
    if p.is_file() {
        return p.to_path_buf();
    }
    let from_root = root.join(p);
    from_root
}

// ─── Материалы источника (BL3) ────────────────────────────────────────────

/// Материал одной поверхности (41a — один glTF-примитив): PBR-факторы +
/// базовая текстура, без привязки к мешу.
#[derive(Clone, Debug)]
pub struct SurfaceMaterialInfo {
    /// Имя материала glTF (для слота поверхности), иначе surface_N.
    pub name: String,
    pub albedo: [f32; 3],
    pub roughness: f32,
    pub metalness: f32,
    pub emissive: f32,
    pub transparent: bool,
    /// Порог среза альфы (листва) из glTF (alphaCutoff / alphaMode MASK|BLEND);
    /// 0 — источником не задан.
    pub alpha_cutoff: f32,
    /// У примитива был материал в документе (без него — дефолт движка).
    pub has_material: bool,
    /// Базовая текстура: ключ в библиотеке мира («assets/…») + uid .meta.
    pub texture: Option<(String, u64)>,
    /// Карты (44b): нормали / металл-шероховатость / emissive — тот же
    /// формат (ключ + uid); извлекаются в отдельные файлы <base>_normal и пр.
    pub texture_normal: Option<(String, u64)>,
    pub texture_mr: Option<(String, u64)>,
    pub texture_emissive: Option<(String, u64)>,
    /// Рендер-путь импортированного материала (false — deferred).
    pub forward: bool,
    /// Hashed alpha test в forward-пути (Wyman'17).
    pub alpha_hashed: bool,
}

/// Материал меша из источника: верхнеуровневые поля — первый примитив
/// (исторически, спавн по одному материалу), `surfaces` — все примитивы
/// по порядку (этап 41a).
#[derive(Clone, Debug)]
pub struct MeshMaterialInfo {
    pub mesh: String,
    pub mesh_index: usize,
    pub albedo: [f32; 3],
    pub roughness: f32,
    pub metalness: f32,
    pub emissive: f32,
    pub transparent: bool,
    /// Порог среза альфы первого примитива (см. SurfaceMaterialInfo).
    pub alpha_cutoff: f32,
    /// У меша был материал в документе (без него — дефолт движка, не автора).
    pub has_material: bool,
    /// Базовая текстура: ключ в библиотеке мира («assets/…») + uid .meta.
    /// Карты normal/MR/emissive (44b) — в surface-записях.
    pub texture: Option<(String, u64)>,
    /// Карты первого примитива (44b) — для спавна одномешевого материала.
    pub texture_normal: Option<(String, u64)>,
    pub texture_mr: Option<(String, u64)>,
    pub texture_emissive: Option<(String, u64)>,
    /// Рендер-путь импортированного материала (false — deferred).
    pub forward: bool,
    /// Hashed alpha test в forward-пути (Wyman'17).
    pub alpha_hashed: bool,
    /// Поверхности (41a): материал каждого примитива, в порядке примитивов.
    pub surfaces: Vec<SurfaceMaterialInfo>,
}

/// Материал одного примитива → SurfaceMaterialInfo.
fn primitive_material(
    pi: usize,
    prim: &gltf::Primitive,
    buffers: &[gltf::buffer::Data],
    gltf_path: &Path,
    source_stem: &str,
) -> SurfaceMaterialInfo {
    let mat = prim.material();
    let has_material = mat.index().is_some();
    let (
        albedo,
        roughness,
        metalness,
        emissive,
        transparent,
        alpha_cutoff,
        texture,
        texture_normal,
        texture_mr,
        texture_emissive,
    ) = match mat.index() {
        None => (
            [1.0, 1.0, 1.0],
            1.0,
            0.0,
            0.0,
            false,
            0.0,
            None,
            None,
            None,
            None,
        ),
        Some(_) => {
            let pbr = mat.pbr_metallic_roughness();
            let base = pbr.base_color_factor();
            let emissive = mat.emissive_factor().into_iter().fold(0.0f32, f32::max);
            let alpha_mode = mat.alpha_mode();
            // Ветка forward — только alpha BLEND. MASK — cutout в GBuffer
            // по alpha_cutoff (конвенция листвы): флаг transparent
            // отправляет ВСЕ секции ноды в стеклянную ветку — флаг на
            // мульти-material меше убивает отрисовку архитектуры.
            let transparent = matches!(alpha_mode, gltf::material::AlphaMode::Blend);
            // Порог среза (листва): glTF alphaCutoff; без явного значения
            // MASK/BLEND дают дефолт спецификации 0.5 — оверрайд прозрачности
            // на непрозрачную ветку сразу получает рабочий cutout.
            let alpha_cutoff = match alpha_mode {
                gltf::material::AlphaMode::Opaque => mat.alpha_cutoff().unwrap_or(0.0),
                _ => mat.alpha_cutoff().unwrap_or(0.5),
            };
            let texture = pbr.base_color_texture().and_then(|info| {
                extract_image_png(
                    &info.texture().source(),
                    buffers,
                    gltf_path,
                    source_stem,
                    mat.name(),
                    "",
                )
            });
            // Карты (44b): normal / metallicRoughness (G=rough, B=metal) /
            // emissive — извлекаются рядом с альбедо с суффиксом роли.
            let texture_normal = mat.normal_texture().and_then(|nt| {
                extract_image_png(
                    &nt.texture().source(),
                    buffers,
                    gltf_path,
                    source_stem,
                    mat.name(),
                    "_normal",
                )
            });
            let texture_mr = pbr.metallic_roughness_texture().and_then(|info| {
                extract_image_png(
                    &info.texture().source(),
                    buffers,
                    gltf_path,
                    source_stem,
                    mat.name(),
                    "_mr",
                )
            });
            let texture_emissive = mat.emissive_texture().and_then(|info| {
                extract_image_png(
                    &info.texture().source(),
                    buffers,
                    gltf_path,
                    source_stem,
                    mat.name(),
                    "_emissive",
                )
            });
            (
                [base[0], base[1], base[2]],
                pbr.roughness_factor(),
                pbr.metallic_factor(),
                emissive,
                transparent,
                alpha_cutoff,
                texture,
                texture_normal,
                texture_mr,
                texture_emissive,
            )
        }
    };
    SurfaceMaterialInfo {
        name: mat
            .name()
            .map(str::to_string)
            .unwrap_or_else(|| format!("surface_{pi}")),
        albedo,
        roughness,
        metalness,
        emissive,
        transparent,
        alpha_cutoff,
        has_material,
        texture,
        texture_normal,
        texture_mr,
        texture_emissive,
        forward: false,
        alpha_hashed: false,
    }
}

/// Материалы всех мешей glTF/GLB (для .blend — runtime-GLB). Встроенные
/// PNG-изображения извлекаются в `assets/textures/<stem>/` (файл пишется
/// только если отсутствует — чтобы не будить вотчер), внешние URI
/// резолвятся рядом с файлом. Не-PNG и недоступные текстуры — warn, материал
/// без текстуры. Ошибка чтения файла — пустой список (материалы опциональны).
pub fn mesh_materials(gltf_path: &Path, source_stem: &str) -> Vec<MeshMaterialInfo> {
    let Ok((document, buffers, _images)) = gltf::import(gltf_path.to_str().unwrap_or_default())
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for mesh in document.meshes() {
        let surfaces: Vec<SurfaceMaterialInfo> = mesh
            .primitives()
            .enumerate()
            .map(|(pi, prim)| primitive_material(pi, &prim, &buffers, gltf_path, source_stem))
            .collect();
        // Верхнеуровневые поля — первый примитив (обратная совместимость
        // спавна с одним материалом).
        let Some(first) = surfaces.first() else {
            continue;
        };
        let name = mesh
            .name()
            .map(str::to_string)
            .unwrap_or_else(|| format!("mesh_{}", mesh.index()));
        out.push(MeshMaterialInfo {
            mesh: name,
            mesh_index: mesh.index(),
            albedo: first.albedo,
            roughness: first.roughness,
            metalness: first.metalness,
            emissive: first.emissive,
            transparent: first.transparent,
            alpha_cutoff: first.alpha_cutoff,
            has_material: first.has_material,
            texture: first.texture.clone(),
            texture_normal: first.texture_normal.clone(),
            texture_mr: first.texture_mr.clone(),
            texture_emissive: first.texture_emissive.clone(),
            forward: false,
            alpha_hashed: false,
            surfaces,
        });
    }
    out
}

/// Текстура материала → (ключ «assets/…», uid). Встроенное изображение
/// (PNG как есть, JPEG декодируется в PNG — кэш текстур движка PNG-only)
/// извлекается в assets/textures/<stem>/<материал><суффикс>.png (файл
/// пишется только если отсутствует — чтобы не будить вотчер; альбедо —
/// без суффикса, карты 44b — _normal/_mr/_emissive), внешний URI
/// резолвится рядом с файлом (для runtime-GLB в .runtimes соседей нет —
/// пропускается).
fn extract_image_png(
    image: &gltf::image::Image,
    buffers: &[gltf::buffer::Data],
    gltf_path: &Path,
    source_stem: &str,
    material_name: Option<&str>,
    suffix: &str,
) -> Option<(String, u64)> {
    let png_bytes: Vec<u8> = match image.source() {
        gltf::image::Source::View {
            view, mime_type, ..
        } => {
            let data = buffers.get(view.buffer().index()).map(|b| b.0.as_slice())?;
            let raw = data[view.offset()..view.offset() + view.length()].to_vec();
            if mime_type.contains("png") {
                raw
            } else if mime_type.contains("jpeg") || mime_type.contains("jpg") {
                jpeg_to_png(&raw, material_name)?
            } else {
                log::warn!(
                    "текстура материала {:?}: {mime_type} не поддерживается (PNG/JPEG)",
                    material_name
                );
                return None;
            }
        }
        gltf::image::Source::Uri { uri, .. } => {
            if uri.starts_with("data:") {
                log::warn!(
                    "текстура материала {:?}: data-URI не поддерживается",
                    material_name
                );
                return None;
            }
            let p = gltf_path.parent()?.join(uri);
            if !p.is_file() {
                log::warn!(
                    "текстура материала {:?}: файл {} недоступен (runtime-GLB без соседей?)",
                    material_name,
                    p.display()
                );
                return None;
            }
            let raw = std::fs::read(&p).ok()?;
            // Формат по магическим байтам (mime встречается неверный):
            // PNG — как есть, JPEG — перекодируется, остальное отсеивается.
            if raw.starts_with(b"\x89PNG") {
                raw
            } else if raw.starts_with(&[0xFF, 0xD8, 0xFF]) {
                jpeg_to_png(&raw, material_name)?
            } else {
                log::warn!(
                    "текстура материала {:?}: не PNG/JPEG — пропущена",
                    material_name
                );
                return None;
            }
        }
    };
    // Имя файла из имени материала, иначе texture_N.
    let base = material_name
        .filter(|s| !s.is_empty())
        .map(crate::gem_convert::sanitize_file_part)
        .unwrap_or_else(|| format!("texture_{}", image.index()));
    let dir = Path::new(crate::asset_ids::ASSETS_ROOT)
        .join("textures")
        .join(crate::gem_convert::sanitize_file_part(source_stem));
    std::fs::create_dir_all(&dir).ok()?;
    let file = dir.join(format!("{base}{suffix}.png"));
    if !file.is_file() {
        std::fs::write(&file, &png_bytes).ok()?;
    }
    let uid = crate::asset_ids::ensure_uid(&file, crate::asset_ids::MetaKind::Texture)?;
    let rel = file
        .strip_prefix(crate::asset_ids::ASSETS_ROOT)
        .ok()?
        .to_string_lossy()
        .replace('\\', "/");
    Some((format!("{}/{rel}", crate::asset_ids::ASSETS_ROOT), uid))
}

/// JPEG → PNG-байты RGBA8 (zune-jpeg → png-энкодер): кэш текстур движка
/// PNG-only ([`load_png_rgba`]), так что JPEG перекодируется один раз —
/// при импорте, в общий кэш assets/textures.
pub(crate) fn jpeg_to_png(jpg: &[u8], material_name: Option<&str>) -> Option<Vec<u8>> {
    let options = zune_jpeg::zune_core::options::DecoderOptions::new_fast()
        .jpeg_set_out_colorspace(zune_jpeg::zune_core::colorspace::ColorSpace::RGBA);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(
        zune_jpeg::zune_core::bytestream::ZCursor::new(jpg),
        options,
    );
    let pixels = match decoder.decode() {
        Ok(p) => p,
        Err(e) => {
            log::warn!(
                "текстура материала {:?}: jpeg не декодирован ({e:?})",
                material_name
            );
            return None;
        }
    };
    let Some(info) = decoder.info() else {
        log::warn!("текстура материала {:?}: jpeg без размеров", material_name);
        return None;
    };
    let (w, h) = (u32::from(info.width), u32::from(info.height));
    let mut out = std::io::Cursor::new(Vec::new());
    let mut enc = png::Encoder::new(&mut out, w as u32, h as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    // Writer финализирует PNG в Drop — область заканчивается до into_inner.
    {
        let Ok(mut writer) = enc.write_header() else {
            log::warn!(
                "текстура материала {:?}: png-заголовок не записан",
                material_name
            );
            return None;
        };
        if writer.write_image_data(&pixels).is_err() {
            log::warn!(
                "текстура материала {:?}: png-данные не записаны",
                material_name
            );
            return None;
        }
    }
    Some(out.into_inner())
}

// ─── Поворот/масштаб узла для прямой ссылки (BL2, пивот в нуле) ───────────

/// Запечь матрицу в геометрию: позиции — трансформ, нормали —
/// инверс-транспонированная 3×3 с ренормализацией (честно при неравномерном
/// масштабе). Вызывается в ПРЯМОМ пути ссылок: геометрия в библиотеках
/// хранится локальной, поворот и масштаб автора компонуются сюда, позиция
/// берётся из трансформа сцены.
pub fn bake_world_matrix(cpu: &mut CpuMesh, m: &Mat4) {
    if m.abs_diff_eq(Mat4::IDENTITY, 1e-9) {
        return;
    }
    let normal_mat = glam::Mat3::from_mat4(*m).inverse().transpose();
    for v in &mut cpu.vertices {
        let p = *m * Vec4::new(v[0], v[1], v[2], 1.0);
        v[0] = p.x;
        v[1] = p.y;
        v[2] = p.z;
        let n = normal_mat * Vec3::new(v[3], v[4], v[5]);
        let len = n.length();
        if len > 1e-9 {
            v[3] = n.x / len;
            v[4] = n.y / len;
            v[5] = n.z / len;
        }
    }
}

/// Трансформ узла меша (поворот+масштаб, БЕЗ позиции) для ПРЯМОЙ ссылки
/// «file:путь#имя» (BL2): геометрия в библиотеке локальная и стоит пивотом
/// в нуле — расстановка объектов целиком дело трансформов сцены/спавна.
/// У скинned-мешей берётся матрица корня иерархии (арматуры): вершины живут
/// в пространстве скелета, палитру двигают кости. .gem — первоклассный
/// ассет без узлового контекста → None. Любая неудача чтения — None
/// (identity): загрузка не роняется.
pub fn node_rot_scale_of_ref(r#ref: &str) -> Option<Mat4> {
    let rest = r#ref.strip_prefix("file:")?;
    let (path_str, name) = match rest.split_once('#') {
        Some((p, n)) => (p, Some(n)),
        None => (rest, None),
    };
    if path_str.to_ascii_lowercase().ends_with(".gem") {
        return None;
    }
    let resolved = resolve_asset_path(path_str);
    let resolved = if resolved
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("blend"))
        .unwrap_or(false)
    {
        crate::blend::ensure_glb(&resolved).ok()?
    } else {
        resolved
    };
    let (document, _buffers, _images) = gltf::import(resolved.to_str()?).ok()?;
    let nodes: Vec<gltf::Node> = document.nodes().collect();
    let mesh_node = name.map_or_else(
        || nodes.iter().find(|n| n.mesh().is_some()),
        |n| {
            nodes
                .iter()
                .find(|node| node.mesh().and_then(|m| m.name()) == Some(n))
        },
    )?;
    // Родитель-карта для подъёма по цепочке.
    let mut parent_of: Vec<Option<usize>> = vec![None; nodes.len()];
    for n in &nodes {
        for c in n.children() {
            let i = c.index();
            if i < parent_of.len() {
                parent_of[i] = Some(n.index());
            }
        }
    }
    let local = |i: usize| -> Mat4 {
        let cols = nodes[i].transform().matrix();
        Mat4::from_cols_array_2d(&cols)
    };
    // Скинned: матрица КОРНЯ цепочки (арматура двигает скин целиком);
    // статика: матрица самого узла меша.
    let mut cur = mesh_node.index();
    let skin = mesh_node.skin().is_some();
    while let Some(p) = parent_of[cur] {
        if !skin {
            break;
        }
        cur = p;
    }
    let mut world = local(cur);
    let mut walk = cur;
    while let Some(p) = parent_of[walk] {
        world = local(p) * world;
        walk = p;
    }
    // Позиция узла (вместе с родительской цепочкой) сбрасывается: пивот
    // объекта в библиотеке всегда в нуле.
    world.w_axis = Vec4::W;
    Some(world)
}

// ─── Коллизии из source (П3, конвенция UE) ────────────────────────────────

/// Вид коллизионного префикса (П3): UCX_ — выпуклая оболочка, UBX_ — бокс
/// по габаритам куска, USP_ — сфера по габаритам куска.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollisionPrefix {
    Hull,
    Box,
    Sphere,
}

/// Префикс коллизионного субмеша в имени (П3): «UCX_Ствол» → Some(Hull).
/// Префикс без учёта регистра (как суффикс _LODk). Прочие имена — None.
pub fn collision_prefix_of(name: &str) -> Option<CollisionPrefix> {
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("ucx_") {
        Some(CollisionPrefix::Hull)
    } else if lower.starts_with("ubx_") {
        Some(CollisionPrefix::Box)
    } else if lower.starts_with("usp_") {
        Some(CollisionPrefix::Sphere)
    } else {
        None
    }
}

/// Нода/меш — отдельный источник геометрии для запекания навмеша.
/// Регистр не важен; `_LODk` может следовать после `_walk`.
pub fn walk_source_of(name: &str) -> bool {
    let without_lod = crate::world::parse_lod_suffix(name).map(|(base, _)| base);
    let base = without_lod.as_deref().unwrap_or(name);
    base.len() > "_walk".len() && base.to_ascii_lowercase().ends_with("_walk")
}

/// Коллизионные формы базового меша `base` из ОТКРЫТОГО source (П3):
/// субмеши с UCX_/UBX_/USP_-префиксом, чей хвост равен `base` — сначала
/// точное совпадение, иначе хвост без «_NN»-номера куска (конвенция UE для
/// нескольких прокси одного меша). Геометрия куска переносится в систему
/// координат ноды base-меша (inv(world(base))·world(куска); нода base не
/// найдена — матрица единичная с warn). Пустые куски пропускаются; у
/// hull-кусков больше 256 точек — warn и пропуск (прокси обязан быть
/// простым). Формы — в локале меша, как его хранит .gem.
pub fn collision_shapes_from(
    src: &GltfSource,
    path: &str,
    base: &str,
) -> Vec<graphon_render::gem::CollisionShape> {
    use graphon_render::gem::CollisionShape;
    let nodes: Vec<gltf::Node> = src.document.nodes().collect();
    let mut parent_of: Vec<Option<usize>> = vec![None; nodes.len()];
    for n in &nodes {
        for c in n.children() {
            let i = c.index();
            if i < parent_of.len() {
                parent_of[i] = Some(n.index());
            }
        }
    }
    let local = |i: usize| -> Mat4 {
        let cols = nodes[i].transform().matrix();
        Mat4::from_cols_array_2d(&cols)
    };
    let world_of = |i: usize| -> Mat4 {
        let mut m = local(i);
        let mut cur = i;
        while let Some(p) = parent_of[cur] {
            m = local(p) * m;
            cur = p;
        }
        m
    };
    let world_base = match nodes
        .iter()
        .find(|n| n.mesh().and_then(|m| m.name()) == Some(base))
    {
        Some(n) => world_of(n.index()),
        None => {
            log::warn!("glTF {path}: у коллизий «{base}» нет ноды — формы без переноса");
            Mat4::IDENTITY
        }
    };
    let mut out = Vec::new();
    for node in &nodes {
        let Some(mesh) = node.mesh() else { continue };
        let Some(name) = mesh.name() else { continue };
        let Some(kind) = collision_prefix_of(name) else {
            continue;
        };
        let rest = &name[4..]; // «UCX_», «UBX_», «USP_» — все по 4 символа
        let pieceless = match rest.rsplit_once('_') {
            Some((b, digits))
                if !b.is_empty()
                    && !digits.is_empty()
                    && digits.bytes().all(|c| c.is_ascii_digit()) =>
            {
                Some(b)
            }
            _ => None,
        };
        if rest != base && pieceless != Some(base) {
            continue; // чужой прокси
        }
        let mut pts: Vec<[f32; 3]> = Vec::new();
        for prim in mesh.primitives() {
            let reader = prim.reader(|b| src.buffers.get(b.index()).map(|d| d.0.as_slice()));
            if let Some(it) = reader.read_positions() {
                pts.extend(it);
            }
        }
        if pts.is_empty() {
            log::warn!("glTF {path}: коллизия «{name}» без геометрии — пропущена");
            continue;
        }
        let rel = world_base.inverse() * world_of(node.index());
        let pts: Vec<[f32; 3]> = pts
            .iter()
            .map(|p| {
                (rel * Vec4::new(p[0], p[1], p[2], 1.0))
                    .truncate()
                    .to_array()
            })
            .collect();
        let shape = match kind {
            CollisionPrefix::Box | CollisionPrefix::Sphere => {
                let (mut mn, mut mx) = (pts[0], pts[0]);
                for p in &pts {
                    for a in 0..3 {
                        mn[a] = mn[a].min(p[a]);
                        mx[a] = mx[a].max(p[a]);
                    }
                }
                let center = [
                    (mn[0] + mx[0]) * 0.5,
                    (mn[1] + mx[1]) * 0.5,
                    (mn[2] + mx[2]) * 0.5,
                ];
                if kind == CollisionPrefix::Box {
                    CollisionShape::Box {
                        center,
                        half: [
                            ((mx[0] - mn[0]) * 0.5).max(1e-6),
                            ((mx[1] - mn[1]) * 0.5).max(1e-6),
                            ((mx[2] - mn[2]) * 0.5).max(1e-6),
                        ],
                    }
                } else {
                    let radius = pts
                        .iter()
                        .map(|p| {
                            let d = [p[0] - center[0], p[1] - center[1], p[2] - center[2]];
                            (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
                        })
                        .fold(0.0f32, f32::max)
                        .max(1e-6);
                    CollisionShape::Sphere { center, radius }
                }
            }
            CollisionPrefix::Hull => {
                if pts.len() > 256 {
                    log::warn!(
                        "glTF {path}: коллизия «{name}» — {} точек (кап 256), кусок пропущен",
                        pts.len()
                    );
                    continue;
                }
                CollisionShape::Hull(pts)
            }
        };
        out.push(shape);
    }
    out
}

/// Масштаб коллизионных форм настройками импорта (18a): центры, радиусы,
/// полуразмеры и точки × scale; переворот V коллизии не касается.
pub fn apply_import_settings_cols(
    cols: &mut [graphon_render::gem::CollisionShape],
    s: &crate::asset_ids::ImportSettings,
) {
    if s.is_default() {
        return;
    }
    let sc = s.scale;
    for c in cols {
        match c {
            graphon_render::gem::CollisionShape::Box { center, half } => {
                *center = [center[0] * sc, center[1] * sc, center[2] * sc];
                *half = [half[0] * sc, half[1] * sc, half[2] * sc];
            }
            graphon_render::gem::CollisionShape::Sphere { center, radius } => {
                *center = [center[0] * sc, center[1] * sc, center[2] * sc];
                *radius *= sc;
            }
            graphon_render::gem::CollisionShape::Hull(points) => {
                for p in points.iter_mut() {
                    *p = [p[0] * sc, p[1] * sc, p[2] * sc];
                }
            }
        }
    }
}

/// Выбор меша файла: по имени; `mesh_N` (синтетика read_mesh_names для
/// безымянных) — по индексу, только если меш и правда безымянный.
/// `None` — первый меш.
fn pick_mesh<'a>(
    path: &str,
    meshes: &'a [gltf::Mesh<'a>],
    name: Option<&str>,
) -> Result<gltf::Mesh<'a>, String> {
    match name {
        None => meshes
            .first()
            .cloned()
            .ok_or_else(|| format!("glTF {path}: мешей нет")),
        Some(n) => {
            if let Some(m) = meshes.iter().find(|m| m.name() == Some(n)) {
                return Ok(m.clone());
            }
            if let Some(idx) = n
                .strip_prefix("mesh_")
                .and_then(|s| s.parse::<usize>().ok())
            {
                if let Some(m) = meshes.get(idx) {
                    if m.name().is_none() {
                        return Ok(m.clone());
                    }
                }
            }
            let available: Vec<&str> = meshes.iter().map(|m| m.name().unwrap_or("?")).collect();
            Err(format!(
                "glTF {path}: меш «{n}» не найден, есть: {available:?}"
            ))
        }
    }
}

/// Flatten glTF morph channels into sparse lists using primitive vertex bases.
fn collect_morphs(
    path: &str,
    mesh: &gltf::Mesh,
    buffers: &[gltf::buffer::Data],
    bases: &[u32],
) -> Option<MorphTargets> {
    let mut morphs = MorphTargets::default();
    for (pi, primitive) in mesh.primitives().enumerate() {
        let base = bases.get(pi).copied().unwrap_or(0);
        let reader = primitive.reader(|buffer| buffers.get(buffer.index()).map(|d| d.0.as_slice()));
        for (ti, (pos, normals, tangents)) in reader.read_morph_targets().enumerate() {
            if morphs.deltas.len() <= ti {
                morphs.deltas.resize_with(ti + 1, Vec::new);
                morphs.normal_deltas.resize_with(ti + 1, Vec::new);
                morphs.tangent_deltas.resize_with(ti + 1, Vec::new);
            }
            if let Some(iter) = pos {
                morphs.deltas[ti].extend(
                    iter.enumerate()
                        .filter(|(_, d)| *d != [0.0; 3])
                        .map(|(i, d)| (base + i as u32, d)),
                );
            }
            if let Some(iter) = normals {
                morphs.normal_deltas[ti].extend(
                    iter.enumerate()
                        .filter(|(_, d)| *d != [0.0; 3])
                        .map(|(i, d)| (base + i as u32, d)),
                );
            }
            if let Some(iter) = tangents {
                morphs.tangent_deltas[ti].extend(
                    iter.enumerate()
                        .filter(|(_, d)| *d != [0.0; 3])
                        .map(|(i, d)| (base + i as u32, d)),
                );
            }
        }
    }
    if morphs.deltas.is_empty() {
        return None;
    }
    morphs.names = (0..morphs.deltas.len())
        .map(|i| format!("morph_{i}"))
        .collect();
    log::info!("glTF {path}: морф-таргетов {}", morphs.deltas.len());
    Some(morphs)
}

/// Загрузка меша из glTF-файла. `name = None` — первый меш файла.
/// Возвращает ещё морф-таргеты (этап 16g) и поверхности (41a) — диапазон
/// индексов на каждый примитив; один примитив даёт пустой список
/// («весь меш — одна поверхность»).
pub fn load_gltf_mesh(
    path: &str,
    name: Option<&str>,
) -> Result<(CpuMesh, Vec<MeshSurface>, Option<MorphTargets>), String> {
    let resolved = resolve_asset_path(path);
    let path = resolved.to_str().unwrap_or(path);
    let src = open_gltf_source(&resolved)?;
    extract_mesh_from(&src, path, name)
}

/// Извлечение меша из ОТКРЫТОГО source (П1): без повторного парсинга
/// документа — convert_all зовёт её на каждый меш файла.
pub fn extract_mesh_from(
    src: &GltfSource,
    path: &str,
    name: Option<&str>,
) -> Result<(CpuMesh, Vec<MeshSurface>, Option<MorphTargets>), String> {
    let buffers = &src.buffers;
    let meshes: Vec<_> = src.document.meshes().collect();
    let mesh = pick_mesh(path, &meshes, name)?;

    let mut positions: Vec<[f32; 3]> = Vec::new();
    let mut normals: Vec<[f32; 3]> = Vec::new();
    let mut uvs: Vec<[f32; 2]> = Vec::new();
    let mut tangents: Vec<[f32; 4]> = Vec::new();
    let mut colors: Vec<[f32; 4]> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();
    let mut bases: Vec<u32> = Vec::new();
    let mut surfaces: Vec<MeshSurface> = Vec::new();
    let mut has_normals = true;
    let mut has_tangents = true;
    for (pi, primitive) in mesh.primitives().enumerate() {
        let reader = primitive.reader(|buffer| buffers.get(buffer.index()).map(|d| d.0.as_slice()));
        let base = positions.len() as u32;
        bases.push(base);
        let prim_positions: Vec<[f32; 3]> = reader
            .read_positions()
            .ok_or_else(|| format!("glTF {path}: примитив без позиций"))?
            .collect();
        positions.extend(prim_positions.iter().copied());
        // Цвет вершин (П4 vertex paint): COLOR_0, RGB/RGBA в f32/u16/u8;
        // без атрибута — белый (умножение no-op).
        match reader.read_colors(0) {
            Some(c) => colors.extend(c.into_rgba_u8().map(|rgba| {
                [
                    rgba[0] as f32 / 255.0,
                    rgba[1] as f32 / 255.0,
                    rgba[2] as f32 / 255.0,
                    rgba[3] as f32 / 255.0,
                ]
            })),
            None => colors.extend(
                std::iter::repeat(graphon_render::mesh::VERTEX_COLOR_WHITE)
                    .take(prim_positions.len()),
            ),
        }
        match reader.read_normals() {
            Some(n) => normals.extend(n),
            None => {
                has_normals = false;
                normals.extend(std::iter::repeat([0.0, 1.0, 0.0]).take(prim_positions.len()));
            }
        }
        // UV: TEXCOORD_0; отсутствие — (0,0) (текстура стянется в точку).
        match reader.read_tex_coords(0) {
            Some(t) => uvs.extend(t.into_f32()),
            None => uvs.extend(std::iter::repeat([0.0, 0.0]).take(prim_positions.len())),
        }
        // Тангенты (SG18a): атрибут TANGENT целиком — xyz и w, знак
        // битангента (шейдер выводит битангент как w·cross(n, t); на
        // зеркальных UV-островах знак −1). Нет ни у одного примитива —
        // расчёт по геометрии (MikkTSpace) после сборки.
        match reader.read_tangents() {
            Some(t) => tangents.extend(t.map(|v| [v[0], v[1], v[2], v[3]])),
            None => {
                has_tangents = false;
                tangents.extend(std::iter::repeat([0.0, 0.0, 0.0, 1.0]).take(prim_positions.len()));
            }
        }
        // Поверхность (41a): диапазон индексов этого примитива. Имя — имя
        // материала glTF, иначе surface_N. flat_shade ниже дублирует вершины,
        // но сохраняет число и порядок индексов — диапазоны остаются верны.
        let first_index = indices.len() as u32;
        match reader.read_indices() {
            Some(idx) => indices.extend(idx.into_u32().map(|i| i + base)),
            None => indices.extend(base..base + prim_positions.len() as u32),
        }
        let index_count = indices.len() as u32 - first_index;
        if index_count > 0 {
            surfaces.push(MeshSurface {
                name: primitive
                    .material()
                    .name()
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("surface_{pi}")),
                first_index,
                index_count,
            });
        }
    }
    if positions.is_empty() || indices.is_empty() {
        return Err(format!("glTF {path}: пустая геометрия"));
    }
    let total_indices = indices.len() as u32;

    let mut cpu = CpuMesh {
        vertices: positions
            .iter()
            .zip(&normals)
            .zip(&uvs)
            .zip(&tangents)
            .zip(&colors)
            .map(|((((p, n), t), tan), c)| {
                [
                    p[0], p[1], p[2], n[0], n[1], n[2], t[0], t[1], tan[0], tan[1], tan[2], tan[3],
                    c[0], c[1], c[2], c[3],
                ]
            })
            .collect(),
        indices,
    };
    if !has_normals {
        cpu = flat_shade(&cpu);
    }
    if !has_tangents {
        compute_tangents(&mut cpu.vertices, &cpu.indices);
    }
    // Морфы индексируются вершинами единого массива — после flat_shade
    // вершины дублированы и индексы дельт невалидны: без нормалей морфы
    // не читаем (морфные файлы нормали носят всегда).
    let morphs = if has_normals {
        collect_morphs(path, &mesh, &buffers, &bases)
    } else {
        None
    };
    // Один примитив, покрывающий весь буфер, = отсутствие списка поверхностей
    // (как у процедурных). Частичный одиночный диапазон (сосед пуст) честно
    // сохраняется.
    let surfaces = if surfaces.len() == 1
        && surfaces[0].first_index == 0
        && surfaces[0].index_count == total_indices
    {
        Vec::new()
    } else {
        surfaces
    };
    Ok((cpu, surfaces, morphs))
}

/// Плоские нормали: вершины дублируются по треугольникам, нормаль = нормаль
/// грани. Используется, когда в файле нормалей нет. UV переносятся с
/// исходных вершин.
fn flat_shade(cpu: &CpuMesh) -> CpuMesh {
    let mut vertices = Vec::with_capacity(cpu.indices.len());
    let mut indices = Vec::with_capacity(cpu.indices.len());
    for tri in cpu.indices.chunks_exact(3) {
        let a = cpu.vertices[tri[0] as usize];
        let b = cpu.vertices[tri[1] as usize];
        let c = cpu.vertices[tri[2] as usize];
        let e1 = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let e2 = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let mut n = [
            e1[1] * e2[2] - e1[2] * e2[1],
            e1[2] * e2[0] - e1[0] * e2[2],
            e1[0] * e2[1] - e1[1] * e2[0],
        ];
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-9);
        n = [n[0] / len, n[1] / len, n[2] / len];
        let base = vertices.len() as u32;
        for v in [a, b, c] {
            vertices.push([
                v[0], v[1], v[2], n[0], n[1], n[2], v[6], v[7], v[8], v[9], v[10], v[11], v[12],
                v[13], v[14], v[15],
            ]);
        }
        indices.extend_from_slice(&[base, base + 1, base + 2]);
    }
    CpuMesh { vertices, indices }
}

/// Загрузка скин-меша из glTF (этап 13a): геометрия + JOINTS_0/WEIGHTS_0 +
/// скелет (первый skin файла) + все анимации как клипы. Возвращает пару,
/// готовую к `MeshLibrary::push_skinned`.
///
/// Отличия от статичного `load_gltf_mesh`: все примитивы обязаны нести
/// JOINTS_0/WEIGHTS_0; CUBICSPLINE-клипы пропускаются с warn (MVP —
/// Step/Linear); вершины без нормалей получают flat-shade с расширением
/// скин-данных по индексам (выравнивание массивов сохраняется).
pub fn load_gltf_skin(
    path: &str,
    name: Option<&str>,
) -> Result<(CpuMesh, SkinAsset, Vec<MeshSurface>, Option<MorphTargets>), String> {
    let resolved = resolve_asset_path(path);
    let path = resolved.to_str().unwrap_or(path);
    let src = open_gltf_source(&resolved)?;
    extract_skin_from(&src, path, name)
}

/// Извлечение скин-меша из ОТКРЫТОГО source (П1): без повторного парсинга.
pub fn extract_skin_from(
    src: &GltfSource,
    path: &str,
    name: Option<&str>,
) -> Result<(CpuMesh, SkinAsset, Vec<MeshSurface>, Option<MorphTargets>), String> {
    let read_buffer = |buffer: gltf::Buffer| -> &[u8] {
        src.buffers
            .get(buffer.index())
            .map(|d| d.0.as_slice())
            .unwrap_or(&[])
    };

    // --- Скелет: joints скина в топологическом порядке (родитель раньше
    // ребёнка — DFS от skin.skeleton). Индексы вершин/каналов glTF ссылаются
    // на позиции в skin.joints, палитра движка — на топо-порядок: remap.
    let skin = src
        .document
        .skins()
        .next()
        .ok_or_else(|| format!("glTF {path}: скинов нет"))?;
    let nodes: Vec<gltf::Node> = src.document.nodes().collect();
    let joint_nodes: Vec<usize> = skin.joints().map(|n| n.index()).collect();
    if joint_nodes.is_empty() || joint_nodes.len() > MAX_JOINTS {
        return Err(format!(
            "glTF {path}: джойнтов {} (лимит {MAX_JOINTS})",
            joint_nodes.len()
        ));
    }
    // DFS от корня скина. Корень может быть не один (BL1: в .blend кости
    // запросто несвязны, а поле skin.skeleton в glTF опционально): обходим
    // ЛЕС — все джойнты, чей родитель вне скина, в порядке skin.joints.
    // Скелет движка — лес по модели (parents[i] = −1 у любого корня).
    let parent_of: Vec<usize> = nodes
        .iter()
        .flat_map(|n| n.children().map(|c| c.index()).map(|c| (c, n.index())))
        .collect::<Vec<(usize, usize)>>()
        .into_iter()
        .fold(vec![usize::MAX; nodes.len()], |mut acc, (child, parent)| {
            acc[child] = parent;
            acc
        });
    let joint_set: std::collections::HashSet<usize> = joint_nodes.iter().copied().collect();
    let skin_skeleton_root = skin.skeleton().map(|n| n.index());
    let mut order: Vec<usize> = Vec::new();
    let mut stack = Vec::new();
    let push_subtree = |start: usize, order: &mut Vec<usize>, stack: &mut Vec<usize>| {
        stack.clear();
        stack.push(start);
        while let Some(n) = stack.pop() {
            if joint_set.contains(&n) {
                order.push(n);
            }
            // Ходим по всему поддереву: джойнты могут лежать ниже не-джойнтов.
            for child in nodes[n]
                .children()
                .map(|c| c.index())
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
            {
                stack.push(child);
            }
        }
    };
    if let Some(root) = skin_skeleton_root {
        push_subtree(root, &mut order, &mut stack);
    }
    if order.len() < joint_nodes.len() {
        // Поддерево skin.skeleton не накрыло все джойнты (поля нет или риг
        // распадается на несколько корней) — достраиваем из прочих корней.
        for &j in joint_nodes.iter() {
            if !joint_set.contains(&parent_of[j]) && !order.contains(&j) {
                push_subtree(j, &mut order, &mut stack);
            }
        }
    }
    if order.len() != joint_nodes.len() {
        return Err(format!(
            "glTF {path}: DFS собрал {} из {} джойнтов — иерархия не связная",
            order.len(),
            joint_nodes.len()
        ));
    }
    let topo: std::collections::HashMap<usize, u16> = order
        .iter()
        .enumerate()
        .map(|(i, &n)| (n, i as u16))
        .collect();

    let parents: Vec<i32> = order
        .iter()
        .map(|&n| topo.get(&parent_of[n]).map(|&p| p as i32).unwrap_or(-1))
        .collect();
    let names: Vec<String> = order
        .iter()
        .map(|&n| nodes[n].name().unwrap_or("джойнт").to_string())
        .collect();
    let rest_local: Vec<LocalTransform> = order
        .iter()
        .map(|&n| {
            let node = &nodes[n];
            let (t, r, s) = node.transform().decomposed();
            LocalTransform {
                t: Vec3::from_array(t),
                r: Quat::from_array(r),
                s: Vec3::from_array(s),
            }
        })
        .collect();

    // Обратные бинд-матрицы: glTF хранит их ПОЗИЦИЯМИ в skin.joints —
    // переставляем в топо-порядок. glTF-матрица столбцовая, как glam.
    // Смещение чтения — позиция в skin.joints (BL1: не топо-индекс — у
    // файлов с joints не в топо-порядке инверсы перепутывались молча).
    let mut inverse_binds = vec![Mat4::IDENTITY; order.len()];
    if let Some(acc) = skin.inverse_bind_matrices() {
        let view = acc
            .view()
            .ok_or_else(|| format!("glTF {path}: IBM без bufferView"))?;
        let data = read_buffer(view.buffer());
        let base = view.offset() + acc.offset();
        for (pos, &node) in joint_nodes.iter().enumerate() {
            let topo_i = topo[&node] as usize;
            let off = base + pos * 64;
            if off + 64 > data.len() {
                return Err(format!("glTF {path}: IBM обрезан"));
            }
            let cols: [f32; 16] = bytemuck_16(&data[off..off + 64]);
            inverse_binds[topo_i] = Mat4::from_cols_array(&cols);
        }
    } else {
        log::warn!("glTF {path}: скин без inverseBindMatrices — палитра единичная");
    }

    let skeleton = Skeleton {
        name: skin.name().unwrap_or("скелет").to_string(),
        parents,
        names,
        rest_local,
        inverse_binds,
    };
    // Позиция в skin.joints → топо-индекс (для JOINTS_0 вершин).
    let joint_remap: Vec<u32> = joint_nodes.iter().map(|&n| topo[&n] as u32).collect();

    // --- Геометрия + скин-данные вершин (первый меш с примитивами со
    // скелетными атрибутами; имя ищется как в load_gltf_mesh).
    let meshes: Vec<_> = src.document.meshes().collect();
    let mesh = pick_mesh(path, &meshes, name)?;
    let mut positions: Vec<[f32; 3]> = Vec::new();
    let mut normals: Vec<[f32; 3]> = Vec::new();
    let mut uvs: Vec<[f32; 2]> = Vec::new();
    let mut tangents: Vec<[f32; 4]> = Vec::new();
    let mut colors: Vec<[f32; 4]> = Vec::new();
    let mut joints: Vec<[u32; 4]> = Vec::new();
    let mut weights: Vec<[f32; 4]> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();
    let mut bases: Vec<u32> = Vec::new();
    let mut surfaces: Vec<MeshSurface> = Vec::new();
    let mut has_normals = true;
    let mut has_tangents = true;
    for (pi, primitive) in mesh.primitives().enumerate() {
        let reader = primitive.reader(|b| Some(read_buffer(b)));
        let base = positions.len() as u32;
        bases.push(base);
        let prim_pos: Vec<[f32; 3]> = reader
            .read_positions()
            .ok_or_else(|| format!("glTF {path}: примитив без позиций"))?
            .collect();
        let count = prim_pos.len();
        // Цвет вершин (П4): COLOR_0 или белый.
        match reader.read_colors(0) {
            Some(c) => colors.extend(c.into_rgba_u8().map(|rgba| {
                [
                    rgba[0] as f32 / 255.0,
                    rgba[1] as f32 / 255.0,
                    rgba[2] as f32 / 255.0,
                    rgba[3] as f32 / 255.0,
                ]
            })),
            None => colors
                .extend(std::iter::repeat(graphon_render::mesh::VERTEX_COLOR_WHITE).take(count)),
        }
        match reader.read_normals() {
            Some(n) => normals.extend(n),
            None => {
                has_normals = false;
                normals.extend(std::iter::repeat([0.0, 1.0, 0.0]).take(count));
            }
        }
        match reader.read_tex_coords(0) {
            Some(t) => uvs.extend(t.into_f32()),
            None => uvs.extend(std::iter::repeat([0.0, 0.0]).take(count)),
        }
        // Тангенты (SG18a) — как в статичном пути: TANGENT целиком (xyz + w
        // знака) или расчёт.
        match reader.read_tangents() {
            Some(t) => tangents.extend(t.map(|v| [v[0], v[1], v[2], v[3]])),
            None => {
                has_tangents = false;
                tangents.extend(std::iter::repeat([0.0, 0.0, 0.0, 1.0]).take(count));
            }
        }
        // JOINTS_0 обязательны: значения — позиции в skin.joints → remap
        // в топо-порядок скелета движка.
        let remap4 = |j: [u32; 4]| -> [u32; 4] {
            let m = |v: u32| *joint_remap.get(v as usize).unwrap_or(&0);
            [m(j[0]), m(j[1]), m(j[2]), m(j[3])]
        };
        let prim_joints: Vec<[u32; 4]> = match reader.read_joints(0) {
            Some(gltf::mesh::util::ReadJoints::U8(it)) => it
                .map(|j| remap4([j[0] as u32, j[1] as u32, j[2] as u32, j[3] as u32]))
                .collect(),
            Some(gltf::mesh::util::ReadJoints::U16(it)) => it
                .map(|j| remap4([j[0] as u32, j[1] as u32, j[2] as u32, j[3] as u32]))
                .collect(),
            None => {
                return Err(format!("glTF {path}: примитив без JOINTS_0 (меш не скин)"));
            }
        };
        let prim_weights: Vec<[f32; 4]> = reader
            .read_weights(0)
            .map(|w| w.into_f32().collect::<Vec<_>>())
            .ok_or_else(|| format!("glTF {path}: примитив без WEIGHTS_0"))?;
        if prim_joints.len() != count || prim_weights.len() != count {
            return Err(format!(
                "glTF {path}: JOINTS/WEIGHTS не сходятся с позициями"
            ));
        }
        positions.extend(prim_pos);
        joints.extend(prim_joints);
        weights.extend(prim_weights);
        // Поверхность (41a) — как в статичном пути: диапазон на примитив.
        let first_index = indices.len() as u32;
        match reader.read_indices() {
            Some(idx) => indices.extend(idx.into_u32().map(|i| i + base)),
            None => indices.extend(base..base + count as u32),
        }
        let index_count = indices.len() as u32 - first_index;
        if index_count > 0 {
            surfaces.push(MeshSurface {
                name: primitive
                    .material()
                    .name()
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("surface_{pi}")),
                first_index,
                index_count,
            });
        }
    }
    if positions.is_empty() || indices.is_empty() {
        return Err(format!("glTF {path}: пустая геометрия"));
    }

    let mut cpu = CpuMesh {
        vertices: positions
            .iter()
            .zip(&normals)
            .zip(&uvs)
            .zip(&tangents)
            .zip(&colors)
            .map(|((((p, n), t), tan), c)| {
                [
                    p[0], p[1], p[2], n[0], n[1], n[2], t[0], t[1], tan[0], tan[1], tan[2], tan[3],
                    c[0], c[1], c[2], c[3],
                ]
            })
            .collect(),
        indices,
    };
    if !has_normals {
        // flat-shade дублирует вершины — скин-данные расширяются по индексам.
        let expanded_j: Vec<[u32; 4]> = cpu.indices.iter().map(|&i| joints[i as usize]).collect();
        let expanded_w: Vec<[f32; 4]> = cpu.indices.iter().map(|&i| weights[i as usize]).collect();
        cpu = flat_shade(&cpu);
        joints = expanded_j;
        weights = expanded_w;
    }
    if !has_tangents {
        compute_tangents(&mut cpu.vertices, &cpu.indices);
    }
    // Морфы (16g) индексируются вершинами единого массива — после
    // flat-shade индексы дельт невалидны, так же как со скином.
    let morphs = if has_normals {
        collect_morphs(path, &mesh, &src.buffers, &bases)
    } else {
        None
    };

    // --- Клипы: все анимации файла (CUBICSPLINE — пропуск с warn).
    let mut clips: Vec<Clip> = Vec::new();
    for anim in src.document.animations() {
        let anim_name = anim.name().unwrap_or("клип").to_string();
        let mut channels: Vec<Channel> = Vec::new();
        let mut duration = 0.0f32;
        let mut spline_skipped = false;
        for ch in anim.channels() {
            let node = ch.target().node().index();
            let Some(&joint) = topo.get(&node) else {
                continue; // канал не на джойнт скина — вне MVP
            };
            let property = ch.target().property();
            let target = match property {
                gltf::animation::Property::Translation => ChannelTarget::Translation,
                gltf::animation::Property::Rotation => ChannelTarget::Rotation,
                gltf::animation::Property::Scale => ChannelTarget::Scale,
                // Морф-веса (51d): канал на ноду меша — раньше выбрасывался.
                gltf::animation::Property::MorphTargetWeights => ChannelTarget::MorphWeights,
            };
            let sampler = ch.sampler();
            if sampler.interpolation() == gltf::animation::Interpolation::CubicSpline {
                spline_skipped = true;
                continue;
            }
            let interp = match sampler.interpolation() {
                gltf::animation::Interpolation::Step => Interpolation::Step,
                _ => Interpolation::Linear,
            };
            let reader = ch.reader(|b| Some(read_buffer(b)));
            let Some(times) = reader.read_inputs() else {
                continue;
            };
            let times: Vec<f32> = times.collect();
            if times.is_empty() {
                continue;
            }
            duration = duration.max(times[times.len() - 1]);
            let Some(outputs) = reader.read_outputs() else {
                continue;
            };
            // Морф-веса (51d): ключ канала — массив весов длиной в число
            // морфов меша ноды; glTF хранит их плоским списком.
            let morph_count = if target == ChannelTarget::MorphWeights {
                ch.target()
                    .node()
                    .mesh()
                    .and_then(|m| m.primitives().next().map(|p| p.morph_targets().count()))
                    .unwrap_or(0)
            } else {
                0
            };
            let values = match (outputs, target) {
                (gltf::animation::util::ReadOutputs::Translations(t), _) => {
                    ChannelValues::Vec3(t.map(Vec3::from_array).collect())
                }
                (gltf::animation::util::ReadOutputs::Scales(s), _) => {
                    ChannelValues::Vec3(s.map(Vec3::from_array).collect())
                }
                (gltf::animation::util::ReadOutputs::Rotations(r), _) => {
                    ChannelValues::Quat(r.into_f32().map(Quat::from_array).collect())
                }
                // Морф-веса (51d): ключ — список весов всех морфов меша.
                (
                    gltf::animation::util::ReadOutputs::MorphTargetWeights(w),
                    ChannelTarget::MorphWeights,
                ) if morph_count > 0 => {
                    let flat: Vec<f32> = w.into_f32().collect();
                    ChannelValues::Weights(
                        flat.chunks_exact(morph_count).map(|c| c.to_vec()).collect(),
                    )
                }
                _ => continue,
            };
            channels.push(Channel {
                joint,
                target,
                interp,
                times,
                values,
            });
        }
        if spline_skipped {
            log::warn!(
                "glTF {path}: «{anim_name}» — каналы CUBICSPLINE пропущены (MVP: Step/Linear)"
            );
        }
        if !channels.is_empty() {
            // События glTF не содержит — их добавляет gem_convert из
            // sidecar `.anim.yaml` (этап 31b) при записи .gesk. Флаг
            // root_motion (32c) — тоже из sidecar.
            clips.push(Clip {
                name: anim_name,
                duration,
                channels,
                events: Vec::new(),
                root_motion: false,
                curves: Vec::new(),
                sync_group: None,
            });
        }
    }

    // Модификаторы (32a), секции (51a) и теги (51b) приходят из sidecar
    // через gem_convert — прямой glTF-путь их не имеет.
    let skin = SkinAsset {
        joints,
        weights,
        skeleton: std::sync::Arc::new(skeleton),
        clips: std::sync::Arc::new(clips),
        modifiers: Vec::new(),
        blend_spaces: Vec::new(),
        sections: Vec::new(),
        clip_tags: Vec::new(),
    };
    // Нормализация поверхностей — как в статичном пути.
    let surfaces = if surfaces.len() == 1
        && surfaces[0].first_index == 0
        && surfaces[0].index_count == cpu.indices.len() as u32
    {
        Vec::new()
    } else {
        surfaces
    };
    Ok((cpu, skin, surfaces, morphs))
}

/// 64 байта → 16 f32 (обратные бинд-матрицы из буфера glTF).
fn bytemuck_16(bytes: &[u8]) -> [f32; 16] {
    let mut out = [0.0f32; 16];
    for (i, chunk) in bytes.chunks_exact(4).take(16).enumerate() {
        out[i] = f32::from_le_bytes(chunk.try_into().expect("4 байта"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use graphon_render::mesh::MeshLibrary;
    use std::path::{Path, PathBuf};

    /// Путь до ассета от корня репозитория (CWD тестов = crates/graphon_app).
    fn repo_path(rel: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .join(rel)
    }

    /// Тестовый ассет (генерируется бином glbin): октаэдр с плоскими
    /// нормалями — 24 вершины / 8 граней / 24 индекса, bounds вокруг центра.
    #[test]
    fn crystal_gltf_loads() {
        let path = repo_path("assets/meshes/crystal.gltf");
        let (cpu, surfaces, morphs) =
            load_gltf_mesh(path.to_str().unwrap(), Some("Crystal")).expect("кристалл грузится");
        assert!(morphs.is_none(), "у кристалла нет морфов");
        assert!(
            surfaces.is_empty(),
            "один примитив = одна поверхность без списка"
        );
        assert_eq!(cpu.indices.len(), 24, "8 граней × 3");
        assert_eq!(
            cpu.vertices.len(),
            24,
            "плоское затенение дублирует вершины"
        );
        assert!(cpu.vertices.iter().all(|v| v.iter().all(|c| c.is_finite())));
        // Нормали единичные.
        for v in &cpu.vertices {
            let len = (v[3] * v[3] + v[4] * v[4] + v[5] * v[5]).sqrt();
            assert!((len - 1.0).abs() < 1e-4, "нормаль {len}");
        }
        // Границы библиотеки считаются от геометрии (radius ≈ полудиагональ).
        let mut lib = MeshLibrary::procedural();
        let id = lib.push("crystal".into(), cpu);
        let asset = lib.asset(id);
        assert!(
            asset.bounds_radius > 0.9 && asset.bounds_radius < 1.1,
            "{}",
            asset.bounds_radius
        );
        // Явное имя опционально: без "#имя" берётся первый меш файла.
        let (cpu_first, _, _) = load_gltf_mesh(path.to_str().unwrap(), None).expect("первый меш");
        assert_eq!(cpu_first.indices.len(), 24);
    }

    /// Конвенция прозрачности импорта: MASK — cutout (transparent=false,
    /// alpha_cutoff из glTF), forward-флаг только у BLEND — transparent на
    /// ноде отправляет все секции в стеклянную ветку (Sponza-регрессия).
    #[test]
    fn mask_is_cutout_not_blend() {
        let dir = std::env::temp_dir().join(format!("ge_mask_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let body = r#"{
  "asset": {"version": "2.0"},
  "scene": 0,
  "scenes": [{"nodes": [0]}],
  "nodes": [{"mesh": 0, "name": "Tri"}],
  "meshes": [{"name": "Tri", "primitives": [
    {"attributes": {"POSITION": 0}, "material": 0, "mode": 4},
    {"attributes": {"POSITION": 0}, "material": 1, "mode": 4}
  ]}],
  "materials": [
    {"alphaMode": "MASK", "alphaCutoff": 0.4},
    {"alphaMode": "BLEND"}
  ],
  "buffers": [{"uri": "data:application/octet-stream;base64,AAAAAAAAAAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAAAAAAgD8AAAAA", "byteLength": 36}],
  "bufferViews": [{"buffer": 0, "byteOffset": 0, "byteLength": 36, "target": 34962}],
  "accessors": [{"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0,0,0], "max": [1,1,0]}]
}"#;
        let path = dir.join("mask.gltf");
        std::fs::write(&path, body).unwrap();
        let mats = mesh_materials(&path, "mask");
        assert_eq!(mats.len(), 1, "один меш");
        assert_eq!(mats[0].surfaces.len(), 2, "по поверхности на примитив");
        let (mask, blend) = (&mats[0].surfaces[0], &mats[0].surfaces[1]);
        assert!(!mask.transparent, "MASK — cutout в GBuffer, не forward");
        assert!((mask.alpha_cutoff - 0.4).abs() < 1e-5, "cutoff из glTF");
        assert!(blend.transparent, "BLEND — forward-ветка");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Этап 41a: два glTF-примитива → две поверхности с корректными
    /// диапазонами (подряд, без наложений) и материалами по примитивам.
    #[test]
    fn two_prims_import_two_surfaces() {
        let path = repo_path("assets/meshes/two_prims.gltf");
        if !path.is_file() {
            return;
        }
        let (cpu, surfaces, _morphs) =
            load_gltf_mesh(path.to_str().unwrap(), Some("TwoPrims")).expect("фикстура грузится");
        assert_eq!(cpu.indices.len(), 12, "2 квада × 2 треугольника × 3");
        assert_eq!(surfaces.len(), 2, "по поверхности на примитив");
        assert_eq!(surfaces[0].first_index, 0);
        assert_eq!(surfaces[0].index_count, 6);
        assert_eq!(surfaces[1].first_index, 6);
        assert_eq!(surfaces[1].index_count, 6);
        assert_eq!(
            surfaces[0].name, "Красный",
            "имя материала glTF — имя поверхности"
        );
        assert_eq!(surfaces[1].name, "Синий");
        // Диапазоны в границах буфера и без наложений — как требует .gem.
        let mut cursor = 0u32;
        for s in &surfaces {
            assert_eq!(s.first_index, cursor);
            cursor += s.index_count;
        }
        assert_eq!(cursor, cpu.indices.len() as u32);

        // Материалы: верхнеуровневые поля = первый примитив, surfaces — оба.
        let mats = mesh_materials(&path, "two_prims");
        assert_eq!(mats.len(), 1);
        let m = &mats[0];
        assert_eq!(m.surfaces.len(), 2);
        assert!(
            (m.albedo[0] - 0.8).abs() < 1e-4,
            "первый примитив — красный"
        );
        assert!(
            (m.surfaces[1].albedo[2] - 0.8).abs() < 1e-4,
            "второй — синий"
        );
        assert!((m.surfaces[1].metalness - 0.5).abs() < 1e-4);
        assert!(m.surfaces.iter().all(|s| s.has_material));
    }

    /// Этап 41a: поверхности переживают .gem round-trip (SURF-блок).
    #[test]
    fn two_prims_gem_round_trip_keeps_surfaces() {
        let path = repo_path("assets/meshes/two_prims.gltf");
        if !path.is_file() {
            return;
        }
        let (cpu, surfaces, _) =
            load_gltf_mesh(path.to_str().unwrap(), Some("TwoPrims")).expect("фикстура грузится");
        let bytes = graphon_render::gem::write_mesh_bytes("TwoPrims", &cpu, &surfaces, None, None)
            .expect(".gem пишется");
        let read = graphon_render::gem::read_mesh_bytes(&bytes).expect(".gem читается");
        assert_eq!(read.surfaces, surfaces);
        // Прямой glTF-путь и runtime-.gem согласованы по индексам.
        assert_eq!(read.cpu.indices, cpu.indices);
    }

    /// Скин-загрузка (этап 13a): фикстура stick.gltf — 2 джойнта в
    /// топо-порядке, 2 клипа, единичные инверсы (бинд-поза = identity).
    #[test]
    fn stick_gltf_skin_loads() {
        let path = repo_path("assets/meshes/stick.gltf");
        let (cpu, skin, _, _morphs) =
            load_gltf_skin(path.to_str().unwrap(), Some("Panel")).expect("скин грузится");
        assert_eq!(skin.skeleton.num_joints(), 2);
        assert_eq!(skin.skeleton.names, vec!["Root", "Tip"]);
        // Скин-данные по вершинам: у корня джойнт 0, над изломом — 1.
        assert_eq!(cpu.vertices.len(), skin.joints.len());
        assert_eq!(skin.joints[0], [0, 0, 0, 0]);
        assert_eq!(skin.joints[2], [1, 0, 0, 0]);
        // Клипы glTF: Wave (ротация, 1 c), Shift (перенос, 2 c).
        assert_eq!(skin.clips.len(), 2);
        let wave = skin.clips.iter().find(|c| c.name == "Wave").unwrap();
        assert!((wave.duration - 1.0).abs() < 1e-5);
        // Палитра в бинд-позе единичная (инверсы identity).
        let rest = skin.skeleton.rest_local.clone();
        let skin_mats = skin.skeleton.skin_matrices(&rest);
        assert!(
            skin_mats
                .iter()
                .all(|m| m.abs_diff_eq(glam::Mat4::IDENTITY, 1e-5)),
            "палитра бинд-позы не единичная: rest={:?} ib={:?} skin={:?}",
            skin.skeleton.rest_local,
            skin.skeleton.inverse_binds,
            skin_mats
        );
        // Сэмпл клипа на середине: поворот кончика 45° вокруг Z.
        let mut pose = rest;
        wave.sample(0.5, &mut pose);
        let tip = pose[1].r.to_euler(glam::EulerRot::ZYX).0;
        assert!((tip - std::f32::consts::FRAC_PI_4).abs() < 1e-3, "{tip}");
    }

    /// Fox.glb (Khronos, этап 13d): реальный ассет — 24 джойнта, 3 клипа,
    /// неединичные инверсы. Файл лежит в репо; отсутствует — пропуск.
    #[test]
    fn fox_glb_skin_loads() {
        let path = repo_path("assets/meshes/fox.glb");
        if !path.is_file() {
            return;
        }
        let (cpu, skin, _, _morphs) =
            load_gltf_skin(path.to_str().unwrap(), Some("fox1")).expect("fox грузится");
        assert_eq!(skin.skeleton.num_joints(), 24);
        assert_eq!(skin.clips.len(), 3, "Survey/Walk/Run");
        assert_eq!(cpu.vertices.len(), skin.joints.len());
        assert!(
            skin.skeleton
                .inverse_binds
                .iter()
                .any(|m| !m.abs_diff_eq(glam::Mat4::IDENTITY, 1e-4)),
            "у Fox иерархия с переносами — инверсы неединичные"
        );
    }

    /// Настройки импорта (18a): масштаб позиций и переворот V; скин
    /// масштабируется согласованно — rest-переносы, переводы inverse биндов
    /// и трансляции клипов, джойнты/веса вершин не трогаются.
    #[test]
    fn import_settings_scale_static_and_skin() {
        let path = repo_path("assets/meshes/crystal.gltf");
        let s = crate::asset_ids::ImportSettings {
            scale: 2.0,
            flip_uv_v: true,
            smooth_normals: false,
        };
        let (plain, _, _) = load_gltf_mesh(path.to_str().unwrap(), Some("Crystal")).unwrap();
        let (scaled, _, _) = load_gltf_mesh_s(path.to_str().unwrap(), Some("Crystal"), &s).unwrap();
        assert_eq!(scaled.indices, plain.indices, "топология не меняется");
        for (a, b) in scaled.vertices.iter().zip(&plain.vertices) {
            assert!((a[0] - b[0] * 2.0).abs() < 1e-5);
            assert!((a[7] - (1.0 - b[7])).abs() < 1e-6, "V перевёрнут");
            assert_eq!(a[8..11], b[8..11], "V flip preserves T");
            assert_eq!(a[11], -b[11], "V flip reverses bitangent sign");
        }

        let fox = repo_path("assets/meshes/fox.glb");
        if !fox.is_file() {
            return;
        }
        let (cpu, skin, _, _) = load_gltf_skin(fox.to_str().unwrap(), Some("fox1")).unwrap();
        let (cpu2, skin2, _, _) =
            load_gltf_skin_s(fox.to_str().unwrap(), Some("fox1"), &s).unwrap();
        assert_eq!(cpu2.vertices.len(), cpu.vertices.len());
        assert_eq!(skin2.joints, skin.joints, "джойнты вершин не тронуты");
        for (a, b) in cpu2.vertices.iter().zip(&cpu.vertices) {
            assert!((a[1] - b[1] * 2.0).abs() < 1e-4);
            assert_eq!(a[11], -b[11], "skinned mesh flips B as well");
        }
        for (rest2, rest) in skin2
            .skeleton
            .rest_local
            .iter()
            .zip(&skin.skeleton.rest_local)
        {
            assert!((rest2.t - rest.t * 2.0).abs().max_element() < 1e-4);
        }
        for (m2, m) in skin2
            .skeleton
            .inverse_binds
            .iter()
            .zip(&skin.skeleton.inverse_binds)
        {
            // Перевод — четвёртая СТРОКА (w-компоненты базисных осей),
            // w_axis.w остаётся единицей.
            assert!((m2.w_axis.truncate() - m.w_axis.truncate() * 2.0)
                .abs_diff_eq(glam::Vec3::ZERO, 1e-4));
            assert_eq!(m2.w_axis.w, 1.0);
        }
        // Кадр клипа: трансляции масштабированы, ротации бит-в-бит.
        let clip = &skin.clips[0];
        let clip2 = skin2.clips.iter().find(|c| c.name == clip.name).unwrap();
        for (ch2, ch) in clip2.channels.iter().zip(&clip.channels) {
            match (&ch2.values, &ch.values) {
                (ChannelValues::Vec3(a), ChannelValues::Vec3(b)) => {
                    for (v2, v) in a.iter().zip(b) {
                        assert!((v2 - v * 2.0).abs().max_element() < 1e-4);
                    }
                }
                (ChannelValues::Quat(a), ChannelValues::Quat(b)) => {
                    assert!(a.iter().zip(b).all(|(q2, q)| q2 == q));
                }
                _ => unreachable!("каналы одного типа"),
            }
        }
    }

    /// Морф-таргеты glTF (этап 16g): фиксура morph_quad.gltf — 2 таргета
    /// с дельтами позиций; нулевые дельты отброшены, применение веса
    /// поднимает вершину.
    #[test]
    fn morph_quad_gltf_loads() {
        let path = repo_path("assets/meshes/morph_quad.gltf");
        if !path.is_file() {
            return;
        }
        let (cpu, _, morphs) =
            load_gltf_mesh(path.to_str().unwrap(), Some("MorphQuad")).expect("квад грузится");
        let morphs = morphs.expect("морфы читаются");
        assert_eq!(morphs.names, vec!["morph_0", "morph_1"]);
        assert_eq!(
            morphs.deltas[0],
            vec![(0, [0.0, 1.5, 0.0])],
            "нули отброшены"
        );
        assert_eq!(morphs.deltas[1].len(), 2);
        let baked = morphs.apply(&cpu, &[1.0, 0.0]);
        assert!((baked.vertices[0][1] - 1.5).abs() < 1e-6, "спайк вершины 0");
        assert!(baked.vertices[1][1].abs() < 1e-6, "вершина 1 не тронута");
    }

    // ─── Коллизии из source (П3) ──────────────────────────────────────────

    /// Префиксы: регистр свободен, не-прокси — None.
    #[test]
    fn collision_prefix_parse() {
        assert_eq!(collision_prefix_of("UCX_Tree"), Some(CollisionPrefix::Hull));
        assert_eq!(collision_prefix_of("ubx_ящик"), Some(CollisionPrefix::Box));
        assert_eq!(
            collision_prefix_of("Usp_Шар"),
            Some(CollisionPrefix::Sphere)
        );
        assert_eq!(collision_prefix_of("Box"), None);
        assert_eq!(collision_prefix_of("ucx"), None, "без хвоста — не прокси");
    }

    #[test]
    fn walk_suffix_parse() {
        assert!(walk_source_of("Terrain_walk"));
        assert!(walk_source_of("Terrain_WALK_LOD0"));
        assert!(!walk_source_of("_walk"), "нужна непустая база");
        assert!(!walk_source_of("walkway"));
        assert!(!walk_source_of("Terrain_walk_detail"));
    }

    /// Фикстура-генератор: визуальный Box + UCX_/UBX_/USP_-прокси; UBX-нода
    /// несёт перенос (10,0,0) — форма обязана доехать через inv(world(base)).
    fn write_collide_fixture(dir: &Path) -> PathBuf {
        struct Quad([f32; 3], [f32; 3]);
        let quads = [
            Quad([-1.0, 0.0, -1.0], [1.0, 0.0, 1.0]), // Box
            Quad([-0.5, 0.0, -0.5], [0.5, 0.0, 0.5]), // UCX_Box
            Quad([-0.5, 0.0, -0.5], [0.5, 0.0, 0.5]), // UBX_Box (нода +10 X)
            Quad([-2.0, 0.0, -2.0], [2.0, 0.0, 2.0]), // USP_Box
        ];
        let mut bin: Vec<u8> = Vec::new();
        let mut views = String::new();
        let mut accessors = String::new();
        for (i, q) in quads.iter().enumerate() {
            let pos_off = bin.len() as u32;
            for p in [
                [q.0[0], q.0[1], q.0[2]],
                [q.1[0], q.0[1], q.0[2]],
                [q.1[0], q.1[1], q.1[2]],
                [q.0[0], q.1[1], q.1[2]],
            ] {
                bin.extend_from_slice(&p[0].to_le_bytes());
                bin.extend_from_slice(&p[1].to_le_bytes());
                bin.extend_from_slice(&p[2].to_le_bytes());
            }
            let idx_off = bin.len() as u32;
            for idx in [0u32, 1, 2, 0, 2, 3] {
                bin.extend_from_slice(&idx.to_le_bytes());
            }
            views.push_str(&format!(
                r#"{{"buffer":0,"byteOffset":{pos_off},"byteLength":48}},{{"buffer":0,"byteOffset":{idx_off},"byteLength":24}},"#
            ));
            accessors.push_str(&format!(
                r#"{{"bufferView":{},"componentType":5126,"count":4,"type":"VEC3","min":[{:.1},{:.1},{:.1}],"max":[{:.1},{:.1},{:.1}]}},{{"bufferView":{},"componentType":5125,"count":6,"type":"SCALAR"}},"#,
                i * 2, q.0[0], q.0[1], q.0[2], q.1[0], q.1[1], q.1[2], i * 2 + 1
            ));
        }
        views.pop();
        accessors.pop();
        let json = format!(
            r#"{{
  "asset": {{"version": "2.0", "generator": "graphon П3 fixture"}},
  "scene": 0,
  "scenes": [{{"nodes": [0, 1, 2, 3]}}],
  "nodes": [
    {{"mesh": 0, "name": "Box"}},
    {{"mesh": 1, "name": "UCX_Box"}},
    {{"mesh": 2, "name": "UBX_Box", "translation": [10, 0, 0]}},
    {{"mesh": 3, "name": "USP_Box"}}
  ],
  "meshes": [
    {{"name": "Box", "primitives": [{{"attributes": {{"POSITION": 0}}, "indices": 1, "mode": 4}}]}},
    {{"name": "UCX_Box", "primitives": [{{"attributes": {{"POSITION": 2}}, "indices": 3, "mode": 4}}]}},
    {{"name": "UBX_Box", "primitives": [{{"attributes": {{"POSITION": 4}}, "indices": 5, "mode": 4}}]}},
    {{"name": "USP_Box", "primitives": [{{"attributes": {{"POSITION": 6}}, "indices": 7, "mode": 4}}]}}
  ],
  "buffers": [{{"uri": "collide.bin", "byteLength": {}}}],
  "bufferViews": [{}],
  "accessors": [{}]
}}"#,
            bin.len(),
            views,
            accessors
        );
        std::fs::write(dir.join("collide.gltf"), json).unwrap();
        std::fs::write(dir.join("collide.bin"), &bin).unwrap();
        dir.join("collide.gltf")
    }

    /// Полный тракт (П3): прокси скрыты из визуальных имён, convert_all
    /// печёт COLS в runtime-.gem, формы в локале base-меша (UBX доехал на
    /// +10 X через матрицу ноды), round-trip через файл сохраняет формы.
    #[test]
    fn collision_shapes_baked_into_gem() {
        let dir = std::env::temp_dir().join(format!("ge_cols_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let source = write_collide_fixture(&dir);

        // Прокси не в визуальном списке, но в сыром (позиции = индексы).
        assert_eq!(
            crate::content_browser::read_visual_mesh_names(&source),
            vec!["Box".to_string()]
        );
        assert_eq!(crate::content_browser::read_mesh_names(&source).len(), 4);

        // Конверсия: COLS в runtime-.gem, у Box — три формы.
        let lm =
            crate::gem_convert::load_via_gem(&source, &source, Some("Box")).expect("конверсия");
        assert_eq!(lm.cols.len(), 3, "{:?}", lm.cols);
        let hull = lm
            .cols
            .iter()
            .find(|c| matches!(c, graphon_render::gem::CollisionShape::Hull(_)))
            .unwrap();
        let pts = match hull {
            graphon_render::gem::CollisionShape::Hull(p) => p,
            _ => unreachable!(),
        };
        assert_eq!(pts.len(), 4);
        assert!(
            pts.iter()
                .all(|p| p[0].abs() <= 0.5 + 1e-5 && p[1].abs() <= 1e-5),
            "hull в локале base: {pts:?}"
        );
        let bx = lm
            .cols
            .iter()
            .find_map(|c| match c {
                graphon_render::gem::CollisionShape::Box { center, half } => Some((*center, *half)),
                _ => None,
            })
            .expect("UBX-бокс");
        assert!(
            (bx.0[0] - 10.0).abs() < 1e-5,
            "перенос ноды доехал: {:?}",
            bx.0
        );
        assert!((bx.1[0] - 0.5).abs() < 1e-5 && bx.1[1] < 1e-5, "{:?}", bx.1);
        let sp = lm
            .cols
            .iter()
            .find_map(|c| match c {
                graphon_render::gem::CollisionShape::Sphere { center, radius } => {
                    Some((*center, *radius))
                }
                _ => None,
            })
            .expect("USP-сфера");
        assert!((sp.1 - 8.0f32.sqrt()).abs() < 1e-4, "{sp:?}");

        // Round-trip: свежий .gem читается с диска вместе с формами.
        let gem_path =
            crate::gem_convert::fresh_gem_path(&source, &source, "Box").expect("gem свежий");
        let read = crate::gem_convert::load_gem_full(&gem_path).expect("читается");
        assert_eq!(read.cols, lm.cols, "формы пережили файл");

        // Прокси сами по себе не конвертируются как визуальные меши.
        assert!(crate::gem_convert::load_via_gem(&source, &source, Some("UCX_Box")).is_err());

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Vertex paint (П4): COLOR_0 (u8 RGBA, normalized) доезжает до
    /// вершин в [12..16]; примитив без атрибута — белый.
    #[test]
    fn vertex_colors_loaded_from_color_0() {
        // Квад из двух примитивов? Нет — один меш, два примитива нельзя
        // (разные поверхности), поэтому два меша: покрашенный и чистый.
        let mut bin: Vec<u8> = Vec::new();
        // 4 позиции (12 Б × 4) + 4 цвета u8×4 (4 Б × 4)
        for p in [
            [-1.0f32, 0.0, -1.0],
            [1.0, 0.0, -1.0],
            [1.0, 0.0, 1.0],
            [-1.0, 0.0, 1.0],
        ] {
            bin.extend_from_slice(&p[0].to_le_bytes());
            bin.extend_from_slice(&p[1].to_le_bytes());
            bin.extend_from_slice(&p[2].to_le_bytes());
        }
        let normal_off = bin.len() as u32;
        for _ in 0..4 {
            bin.extend_from_slice(&0.0f32.to_le_bytes());
            bin.extend_from_slice(&1.0f32.to_le_bytes());
            bin.extend_from_slice(&0.0f32.to_le_bytes());
        }
        let color_off = bin.len() as u32;
        for rgba in [
            [255u8, 0u8, 0u8, 255u8],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [255, 255, 0, 128],
        ] {
            bin.extend_from_slice(&rgba);
        }
        let idx_off = bin.len() as u32;
        for idx in [0u32, 1, 2, 0, 2, 3] {
            bin.extend_from_slice(&idx.to_le_bytes());
        }
        let json = format!(
            r#"{{
  "asset": {{"version": "2.0"}},
  "scene": 0,
  "scenes": [{{"nodes": [0]}}],
  "nodes": [{{"mesh": 0, "name": "Painted"}}],
  "meshes": [{{"name": "Painted", "primitives": [{{"attributes": {{"POSITION": 0, "NORMAL": 3, "COLOR_0": 2}}, "indices": 1, "mode": 4}}]}}],
  "buffers": [{{"uri": "paint.bin", "byteLength": {}}}],
  "bufferViews": [
    {{"buffer": 0, "byteOffset": 0, "byteLength": 48}},
    {{"buffer": 0, "byteOffset": {idx_off}, "byteLength": 24}},
    {{"buffer": 0, "byteOffset": {color_off}, "byteLength": 16}},
    {{"buffer": 0, "byteOffset": {normal_off}, "byteLength": 48}}
  ],
  "accessors": [
    {{"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3", "min": [-1.0, 0.0, -1.0], "max": [1.0, 0.0, 1.0]}},
    {{"bufferView": 1, "componentType": 5125, "count": 6, "type": "SCALAR"}},
    {{"bufferView": 2, "componentType": 5121, "count": 4, "type": "VEC4", "normalized": true}},
    {{"bufferView": 3, "componentType": 5126, "count": 4, "type": "VEC3"}}
  ]
}}"#,
            bin.len()
        );
        let dir = std::env::temp_dir().join(format!("ge_paint_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("paint.gltf"), json).unwrap();
        std::fs::write(dir.join("paint.bin"), &bin).unwrap();

        let (cpu, _, _) =
            load_gltf_mesh(dir.join("paint.gltf").to_str().unwrap(), None).expect("грузится");
        let want = [
            [1.0, 0.0, 0.0, 1.0],
            [0.0, 1.0, 0.0, 1.0],
            [0.0, 0.0, 1.0, 1.0],
            [1.0, 1.0, 0.0, 128.0 / 255.0],
        ];
        for (v, w) in cpu.vertices.iter().zip(&want) {
            for a in 0..4 {
                assert!(
                    (v[12 + a] - w[a]).abs() < 1.0 / 255.0,
                    "{:?} vs {w:?}",
                    &v[12..16]
                );
            }
        }

        // Round-trip через runtime-.gem: краска живёт в COLV-блоке.
        let lm = crate::gem_convert::load_via_gem(
            &dir.join("paint.gltf"),
            &dir.join("paint.gltf"),
            None,
        )
        .expect("конверсия");
        assert!((lm.cpu.vertices[3][15] - 128.0 / 255.0).abs() < 1.0 / 255.0);

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Масштаб настроек импорта доехал до форм (18a × П3).
    #[test]
    fn collision_shapes_scaled_by_import_settings() {
        let s = crate::asset_ids::ImportSettings {
            scale: 2.0,
            flip_uv_v: true,
            smooth_normals: false,
        };
        let mut cols = vec![graphon_render::gem::CollisionShape::Sphere {
            center: [1.0, 2.0, 3.0],
            radius: 0.5,
        }];
        apply_import_settings_cols(&mut cols, &s);
        match &cols[0] {
            graphon_render::gem::CollisionShape::Sphere { center, radius } => {
                assert_eq!(*center, [2.0, 4.0, 6.0]);
                assert!((radius - 1.0).abs() < 1e-6);
            }
            _ => unreachable!(),
        }
    }

    /// Этап 16a: fox glTF → .gem + .gesk → чтение даёт тот же контент,
    /// что прямой glTF-импорт: геометрия бит-в-бит, скин-данные равны,
    /// скелет и клипы на месте, палитра rest-позы совпадает.
    #[test]
    fn fox_glb_gem_round_trip() {
        let path = repo_path("assets/meshes/fox.glb");
        if !path.is_file() {
            return;
        }
        let (cpu, skin, _, morphs) =
            load_gltf_skin(path.to_str().unwrap(), Some("fox1")).expect("fox грузится");
        assert!(morphs.is_none(), "у fox морфов нет");

        let dir = std::env::temp_dir().join(format!("ge_gem_fox_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let gem_path = dir.join("fox.gem");
        let gesk_path = dir.join("fox.gesk");
        graphon_render::gem::write_skeleton(&gesk_path, &skin.skeleton, &skin.clips).unwrap();
        graphon_render::gem::write_mesh(
            &gem_path,
            "fox1",
            &cpu,
            &[],
            Some(&graphon_render::gem::GemSkinSource {
                joints: &skin.joints,
                weights: &skin.weights,
                skeleton_uid: 0,
                skeleton_path: "fox.gesk".into(),
            }),
            morphs.as_ref(),
        )
        .unwrap();

        let mesh = graphon_render::gem::read_mesh(&gem_path).expect(".gem читается");
        assert_eq!(mesh.name, "fox1");
        assert_eq!(mesh.cpu.indices, cpu.indices);
        assert_eq!(mesh.cpu.vertices.len(), cpu.vertices.len());
        // Позиции/UV бит-в-бит; нормали — в допуске октэдрального SNORM16.
        for (a, b) in mesh.cpu.vertices.iter().zip(&cpu.vertices) {
            for i in [0, 1, 2, 6, 7] {
                assert_eq!(a[i].to_bits(), b[i].to_bits(), "pos/uv {a:?}");
            }
            let dot = a[3] * b[3] + a[4] * b[4] + a[5] * b[5];
            assert!(dot > 1.0 - 1e-5, "нормаль {a:?} vs {b:?}, dot={dot}");
        }
        let parts = mesh.skin.expect("скин в .gem");
        assert_eq!(parts.joints, skin.joints);
        assert_eq!(parts.skeleton_path, "fox.gesk");

        let (skel, clips) = graphon_render::gem::read_skeleton(&gesk_path).expect(".gesk читается");
        assert_eq!(skel.num_joints(), skin.skeleton.num_joints());
        assert_eq!(skel.names, skin.skeleton.names);
        assert_eq!(skel.parents, skin.skeleton.parents);
        assert_eq!(clips.len(), skin.clips.len());
        for (a, b) in clips.iter().zip(skin.clips.iter()) {
            assert_eq!(a.name, b.name);
            assert_eq!(a.channels.len(), b.channels.len());
        }
        // Палитра rest-позы из восстановленного скелета совпадает с glTF-ным.
        let pal_a = skel.skin_matrices(&skel.rest_local.clone());
        let pal_b = skin
            .skeleton
            .skin_matrices(&skin.skeleton.rest_local.clone());
        assert!(pal_a
            .iter()
            .zip(&pal_b)
            .all(|(m1, m2)| m1.abs_diff_eq(*m2, 1e-5)));

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Резолв путей ассетов: существующий файл берётся как задан или под
    /// корнем, НОВЫЙ файл обязан резолвиться под корень — иначе сохранение
    /// панелей (свежий .gui/.geb) пишет в CWD процесса мимо assets/
    /// (регрессия: «Сохранить» дизайнера интерфейса «не писал файл»).
    #[test]
    fn resolve_asset_path_new_file_goes_under_root() {
        let dir = std::env::temp_dir().join(format!("ge_resolve_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("assets");
        std::fs::create_dir_all(root.join("ui")).unwrap();
        // Существующий под корнем — находится.
        std::fs::write(root.join("ui/exist.gui"), "x").unwrap();
        assert_eq!(
            resolve_asset_path_in(&root, "ui/exist.gui"),
            root.join("ui/exist.gui")
        );
        // Новый — строго под корень, не от CWD.
        assert_eq!(
            resolve_asset_path_in(&root, "ui/new.gui"),
            root.join("ui/new.gui"),
            "новый файл обязан резолвиться под корень ассетов"
        );
        // Абсолютный существующий — как задан.
        let abs = dir.join("ui/exist.gui");
        assert_eq!(resolve_asset_path_in(&root, abs.to_str().unwrap()), abs);
        std::fs::remove_dir_all(&dir).ok();
    }
}
