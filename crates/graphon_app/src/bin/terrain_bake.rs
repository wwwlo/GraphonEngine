//! Нарезчик тайлового меш-терраина: heightmap (PNG 16-бит / EXR) → тайлы
//! `.gem` + скелет сцены `.ges` (группа с дочерними меш-узлами-тайлами).
//!
//! Запуск (DEBUG, из корня репозитория):
//!   cargo run -p graphon_app --bin terrain_bake -- \
//!     assets/terrains/src/hills.png --name demo_hills --span 512
//!
//! PNG: яркость → высота (0..65535 · height_scale). EXR: канал R как
//! высота в метрах (как есть). Скелет `<out>/<name>_terrain.ges` мержится
//! в сцену аддитивно (вкладка «Сцены»), тайлы сразу с физикой
//! (static + mesh-коллайдер из грубейшего LOD).

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use graphon_app::scene::{
    new_scene_id, GesColliderKind, GesPhysics, SceneData, SceneGroup, SceneMaterial, SceneObject,
};
use graphon_render::terrain::{build_tile, write_tile_gem, HeightGrid, TileDesc};

fn main() -> ExitCode {
    match run() {
        Ok(msg) => {
            println!("{msg}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("terrain_bake: {e}");
            eprintln!(
                "usage: terrain_bake <heightmap.png|exr> [--name N] [--out DIR] [--span M]\n\
                 \x20 [--tile M] [--res N] [--lods N] [--skirt M] [--height-scale M]\n\
                 \x20 [--uv-per-tile N] [--no-physics] [--world-min X,Z]"
            );
            ExitCode::FAILURE
        }
    }
}

struct Args {
    heightmap: PathBuf,
    name: String,
    out: PathBuf,
    /// Размер покрываемой карты в метрах (по большей оси сетки).
    span: f32,
    tile: f32,
    res: usize,
    lods: usize,
    skirt: f32,
    /// Метров высоты на полный диапазон PNG (0..65535).
    height_scale: f32,
    /// Сколько UV-единиц на тайл (макро-тайлинг текстур).
    uv_per_tile: f32,
    physics: bool,
    world_min: Option<[f32; 2]>,
}

fn parse_args() -> Result<Args, String> {
    let mut it = std::env::args().skip(1);
    let heightmap = PathBuf::from(it.next().ok_or("нет heightmap-файла")?);
    let stem = heightmap
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("terrain")
        .to_string();
    let mut a = Args {
        heightmap,
        name: stem,
        out: PathBuf::new(),
        span: 0.0,
        tile: 64.0,
        res: 129,
        lods: 2,
        skirt: -1.0, // эффективный дефолт: tile / 10
        height_scale: 100.0,
        uv_per_tile: 8.0,
        physics: true,
        world_min: None,
    };
    while let Some(flag) = it.next() {
        let mut val = |what: &str| {
            it.next()
                .ok_or_else(|| format!("{flag}: нет значения ({what})"))
        };
        match flag.as_str() {
            "--name" => a.name = val("имя")?,
            "--out" => a.out = PathBuf::from(val("папка")?),
            "--span" => a.span = val("метры")?.parse().map_err(|_| "--span: число")?,
            "--tile" => a.tile = val("метры")?.parse().map_err(|_| "--tile: число")?,
            "--res" => a.res = val("вершин")?.parse().map_err(|_| "--res: число")?,
            "--lods" => a.lods = val("уровней")?.parse().map_err(|_| "--lods: число")?,
            "--skirt" => a.skirt = val("метры")?.parse().map_err(|_| "--skirt: число")?,
            "--height-scale" => {
                a.height_scale = val("метры")?.parse().map_err(|_| "--height-scale: число")?
            }
            "--uv-per-tile" => {
                a.uv_per_tile = val("единиц")?.parse().map_err(|_| "--uv-per-tile: число")?
            }
            "--no-physics" => a.physics = false,
            "--world-min" => {
                let s = val("X,Z")?;
                let (x, z) = s.split_once(',').ok_or("--world-min: формат X,Z")?;
                a.world_min = Some([
                    x.trim().parse().map_err(|_| "--world-min: X не число")?,
                    z.trim().parse().map_err(|_| "--world-min: Z не число")?,
                ]);
            }
            other => return Err(format!("неизвестный флаг {other}")),
        }
    }
    if a.out.as_os_str().is_empty() {
        a.out = PathBuf::from(format!("assets/terrains/{}", a.name));
    }
    Ok(a)
}

/// Heightmap → (nx, nz, высоты в метрах). PNG: лума → 0..height_scale;
/// EXR: канал R как есть (уже метры).
fn load_heightmap(path: &Path, height_scale: f32) -> Result<(usize, usize, Vec<f32>), String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "tif" | "tiff" | "bmp" => {
            let img = image::open(path).map_err(|e| format!("{path:?}: {e}"))?;
            let luma = img.to_luma16();
            let (w, h) = (luma.width() as usize, luma.height() as usize);
            let heights: Vec<f32> = luma
                .pixels()
                .map(|p| p.0[0] as f32 / 65535.0 * height_scale)
                .collect();
            Ok((w, h, heights))
        }
        "exr" => {
            use exr::prelude::*;
            let image = exr::prelude::read()
                .no_deep_data()
                .largest_resolution_level()
                .rgba_channels(
                    |resolution, _: &RgbaChannels| -> Vec<Vec<[f16; 4]>> {
                        vec![vec![[f16::ZERO; 4]; resolution.width()]; resolution.height()]
                    },
                    |pixels, position, (r, _, _, _): (f32, f32, f32, f32)| {
                        pixels[position.y()][position.x()] =
                            [f16::from_f32(r), f16::ZERO, f16::ZERO, f16::ONE];
                    },
                )
                .first_valid_layer()
                .all_attributes()
                .from_file(path)
                .map_err(|e| format!("{path:?}: {e}"))?;
            let rows = image.layer_data.channel_data.pixels;
            let nz = rows.len();
            let nx = rows.first().map_or(0, |r| r.len());
            if nx < 2 || nz < 2 {
                return Err(format!("{path:?}: пустой слой .exr"));
            }
            // EXR хранит строки снизу вверх; heightmap читаем сверху вниз
            // (строка 0 — север, максимальный z).
            let mut heights = Vec::with_capacity(nx * nz);
            for row in rows.iter().rev() {
                for px in row {
                    heights.push(px[0].to_f32());
                }
            }
            Ok((nx, nz, heights))
        }
        other => Err(format!("{path:?}: не heightmap-расширение ({other})")),
    }
}

fn run() -> Result<String, String> {
    let a = parse_args()?;
    if a.span <= 0.0 {
        return Err("--span обязателен (покрываемый размер в метрах)".into());
    }
    let (nx, nz, heights) = load_heightmap(&a.heightmap, a.height_scale)?;
    // Шаг сетки: покрыть span по X; Z — тем же шагом (пиксели квадратные).
    let step = a.span / (nx - 1) as f32;
    let world_min = a
        .world_min
        .unwrap_or([-0.5 * a.span, -0.5 * (nz - 1) as f32 * step]);
    let grid = HeightGrid::new(nx, nz, world_min, step, heights)?;
    let skirt = if a.skirt >= 0.0 {
        a.skirt
    } else {
        a.tile / 10.0
    };
    let uv_scale = a.uv_per_tile / a.tile;

    // Ссылка из сцены — относительно assets/ (как у test_foliage).
    let out_str = a.out.to_string_lossy().replace('\\', "/");
    let rel_dir = out_str.strip_prefix("assets/").unwrap_or(&out_str);
    std::fs::create_dir_all(&a.out).map_err(|e| format!("папка {}: {e}", a.out.display()))?;

    // Раскладка тайлов: крайние неполные — clamp размера (сетка сэмплятся
    // непрерывно, стык по мировым координатам сохраняется).
    let tiles_x = (a.span / a.tile).ceil() as usize;
    let span_z = (nz - 1) as f32 * step;
    let tiles_z = (span_z / a.tile).ceil() as usize;

    let mut scene = SceneData::demo();
    scene.name = format!("Терраин «{}»", a.name);
    scene.objects.clear();
    scene.lights.clear();
    scene.decals.clear();
    scene.particles.clear();
    scene.instances.clear();
    scene.groups.clear();
    scene.cameras.clear();
    scene.probe_volumes.clear();
    scene.navmesh_rel = None;

    let group_id = new_scene_id();
    scene.groups.push(SceneGroup {
        tags: Vec::new(),
        id: group_id,
        name: format!("terrain_{}", a.name),
        pos: [0.0; 3],
        rot_x: 0.0,
        rot_y: 0.0,
        rot_z: 0.0,
        scale: [1.0; 3],
        parent: None,
        behavior_graph: Vec::new(),
        script_params: Default::default(),
        canvas: None,
        spline: None,
        reflection_plane: None,
    });

    let material = SceneMaterial {
        sg_params: Default::default(),
        params: Default::default(),
        material: None,
        alpha_cutoff: 0.0,
        forward: false,
        alpha_hashed: false,
        fade_distance: 0.0,
        albedo: [0.42, 0.40, 0.34],
        roughness: 0.95,
        metalness: 0.0,
        emissive: 0.0,
        checker: false,
        transmission: 0.0,
        sss_gain: 1.0,
        ior: 1.5,
        glass_depth: true,
        cull: Default::default(),
        texture: None,
        texture_normal: None,
        texture_mr: None,
        texture_emissive: None,
        texture_height: None,
        tess: None,
        shader: None,
    };

    let mut written = 0usize;
    for tz in 0..tiles_z {
        for tx in 0..tiles_x {
            let ox = world_min[0] + tx as f32 * a.tile;
            let oz = world_min[1] + tz as f32 * a.tile;
            let size_x = (world_min[0] + a.span).min(ox + a.tile) - ox;
            // Тайлы квадратные по возможности; неполный край по Z clamp'ится.
            let size = size_x.min((world_min[1] + span_z).min(oz + a.tile) - oz);
            if size <= 0.0 {
                continue;
            }
            // res берём от полного тайла; у неполного края плотность чуть
            // выше — не критично (shortcut: корректность стыков важнее).
            let tname = format!("{}_x{}_z{}", a.name, tx, tz);
            let desc = TileDesc {
                name: tname.clone(),
                origin: [ox, oz],
                size,
                res: a.res,
                skirt,
                uv_scale,
                lod_levels: a.lods,
            };
            let tile = build_tile(&grid, &desc)?;
            let file = format!("{tname}.gem");
            write_tile_gem(&a.out.join(&file), &tile)?;
            // Ссылка из сцены — относительно assets/ (как у test_foliage).
            let rel = format!("{rel_dir}/{file}");
            scene.objects.push(SceneObject {
                component_metadata: Default::default(),
                gameplay: Default::default(),
                nav_source: false,
                sound_surfaces: Default::default(),
                footsteps: None,
                interactable: None,
                refl_probes: String::new(),
                refl_probe_anchor: None,
                grass: None,
                scatter: None,
                id: new_scene_id(),
                name: tname.clone(),
                mesh: format!("file:{rel}#{tname}"),
                pos: [ox, 0.0, oz],
                rot_x: 0.0,
                rot_y: 0.0,
                rot_z: 0.0,
                scale: [1.0; 3],
                material: material.clone(),
                transparent: false,
                physics: a.physics.then(|| GesPhysics {
                    body: Default::default(), // GesBodyKind::Static
                    collider: GesColliderKind::Mesh,
                    ..Default::default()
                }),
                ragdoll: false,
                behavior_graph: Vec::new(),
                script_params: Default::default(),
                enabled: true,
                cast_shadows: true,
                lod_override: None,
                animation: None,
                animation_nla: None,
                animation_machine: None,
                skeleton: None,
                parent: Some(group_id),
                tags: Vec::new(),
                surfaces: Vec::new(),
                layer: 0,

                canvas: None,
            });
            written += 1;
        }
    }
    if written == 0 {
        return Err("не вышло ни одного тайла — проверьте --span/--tile".into());
    }

    // Камера обзора: над центром терраина.
    let center = [
        world_min[0] + a.span * 0.5,
        0.0,
        world_min[1] + span_z * 0.5,
    ];
    scene.camera.orbit_radius = a.span * 0.55;
    scene.camera.height = a.span * 0.3;
    scene.camera.target = center;

    let ges = scene.to_ges_string(None)?;
    let ges_path = a.out.join(format!("{}_terrain.ges", a.name));
    std::fs::write(&ges_path, &ges).map_err(|e| format!("запись {}: {e}", ges_path.display()))?;
    Ok(format!(
        "терраин «{}»: {} тайлов {}×{} м (res {}, {} LOD, юбка {} м) → {}\n\
         скелет сцены: {} (мерж аддитивом через вкладку «Сцены»)",
        a.name,
        written,
        a.tile,
        a.tile,
        a.res,
        a.lods,
        skirt,
        a.out.display(),
        ges_path.display(),
    ))
}
