//! Смоук импортёра SpeedTree raw XML: staging-«ассеты» в temp (assets/ не
//! грязним) → `import_speedtree_source` (.gem с LOD-блоками + .gtex + .gmat)
//! → загрузка сцены реальным пайплайном (`file:`-ссылки на .gem, inline-
//! материал с ключами импортированных PNG) → headless-рендер → ассерты
//! (зелёное покрытие = альбедо-атлас доехал) → PNG в artifacts/.
//!
//! Дефолтный прогон рисует встроенный fixture (карточка травы с градиентом
//! по V — флип UV виден глазом). Прогон на реальном экспорте:
//! `SPEEDTREE_XML=D:\Destop\Grass\Grass_export.xml cargo run -p graphon_app --bin speedtree_smoke`
//! (PNG-атласы копируются из папки xml).
//!
//! Прогон: `cargo run -p graphon_app --bin speedtree_smoke` из корня репо.
//!
//! Форс-реимпорт существующего ассета (в обход хэш-гварда вотчера — нужен
//! после правок самого конвертера, когда контент .xml не менялся):
//! `SPEEDTREE_REIMPORT=assets/Grass/Grass_export.xml cargo run -p graphon_app --bin speedtree_smoke`

use std::path::{Path, PathBuf};

use graphon_app::scene::{new_scene_id, SceneData, SceneMaterial, SceneObject};
use graphon_app::world::World;
use graphon_render::Renderer;

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 600.0;

/// Карточка травы 1×1 фут (2 треугольника) + LOD1 поменьше; UV: v=0 снизу,
/// v=1 сверху — градиент атласа покажет флип. Имена карт — как у SpeedTree
/// (`_Color`/`_Normal`), чтобы сработал путь явных настроек из .meta.
const FIXTURE_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<SpeedTreeRaw VersionMajor="10" VersionMinor="0">
  <Materials Count="1">
    <Material ID="7" Name="Smoke_Mat" TwoSided="1">
      <Map Index="0" File="speedtree_smoke_Color.png" />
      <Map Index="1" File="speedtree_smoke_Normal.png" />
    </Material>
  </Materials>
  <Wind Version="7"><Options Preset="Palm" /></Wind>
  <Objects Count="4">
    <Object ID="1" Name="LOD0" />
    <Object ID="2" ParentID="1" Name="Leaves">
      <Points Count="4"><X>-0.5 0.5 0.5 -0.5</X><Y>0 0 1 1</Y><Z>0 0 0 0</Z></Points>
      <Vertices Count="4">
        <NormalX>0 0 0 0</NormalX><NormalY>0 0 0 0</NormalY><NormalZ>1 1 1 1</NormalZ>
        <TexcoordU>0 1 1 0</TexcoordU><TexcoordV>0 0 1 1</TexcoordV>
      </Vertices>
      <Triangles Material="7" Count="2"><PointIndices>0 1 2 0 2 3</PointIndices><VertexIndices>0 1 2 0 2 3</VertexIndices></Triangles>
    </Object>
    <Object ID="3" Name="LOD1" />
    <Object ID="4" ParentID="3" Name="Leaves">
      <Points Count="4"><X>-0.4 0.4 0.4 -0.4</X><Y>0 0 0.8 0.8</Y><Z>0 0 0 0</Z></Points>
      <Vertices Count="4">
        <NormalX>0 0 0 0</NormalX><NormalY>0 0 0 0</NormalY><NormalZ>1 1 1 1</NormalZ>
        <TexcoordU>0 1 1 0</TexcoordU><TexcoordV>0 0 1 1</TexcoordV>
      </Vertices>
      <Triangles Material="7" Count="2"><PointIndices>0 1 2 0 2 3</PointIndices><VertexIndices>0 1 2 0 2 3</VertexIndices></Triangles>
    </Object>
  </Objects>
</SpeedTreeRaw>"#;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let repo_artifacts = std::env::current_dir()
        .expect("cwd")
        .join("artifacts")
        .canonicalize()
        .unwrap_or_else(|_| std::env::current_dir().unwrap().join("artifacts"));

    // Staging — прямо в assets/ репо: рендер в temp-CWD не воспроизводит
    // боевой путь (проверено: штатный screenshot-смок с repo-CWD рисует
    // текстуры, temp-CWD — нет), а assets/ после прогона чистим (Cleanup).
    // Прогон на реальном экспорте:
    // `SPEEDTREE_XML=D:\Destop\Grass\Grass_export.xml cargo run -p graphon_app --bin speedtree_smoke`
    // Форс-реимпорт in-place (см. шапку): без staging/рендера, сразу выход.
    if let Some(p) = std::env::var("SPEEDTREE_REIMPORT").ok().map(PathBuf::from) {
        let stats = graphon_app::speedtree::import_speedtree_source(&p).expect("реимпорт");
        println!("реимпорт ок: {stats:?}");
        return;
    }

    let real = std::env::var("SPEEDTREE_XML").ok().map(PathBuf::from);
    let tag: String = if real.is_some() {
        "real".into()
    } else {
        "fixture".into()
    };
    let meshes_dir = PathBuf::from("assets/meshes");
    std::fs::create_dir_all(&meshes_dir).expect("assets/meshes");

    let (xml_path, expect_lods, orbit, cam_h, target_y) = match &real {
        Some(src) => {
            let name = src
                .file_name()
                .expect("имя xml")
                .to_string_lossy()
                .into_owned();
            std::fs::copy(src, meshes_dir.join(&name)).expect("копия xml");
            for p in sibling_pngs(src) {
                let n = p.file_name().unwrap().to_string_lossy().into_owned();
                std::fs::copy(&p, meshes_dir.join(n)).expect("копия png");
            }
            (meshes_dir.join(name), 3, 3.5f32, 1.0, 0.25) // куст ~2.8×0.6×2.8 м (футы×0.3048), 3 LOD
        }
        None => {
            write_gradient_png(&meshes_dir.join("speedtree_smoke_Color.png"));
            write_flat_normal_png(&meshes_dir.join("speedtree_smoke_Normal.png"));
            let p = meshes_dir.join("speedtree_smoke.xml");
            std::fs::write(&p, FIXTURE_XML).expect("запись fixture xml");
            (p, 2, 1.0f32, 0.35, 0.15) // карточка 0.3×0.3 м после фут→м
        }
    };
    let stem = xml_path.file_stem().unwrap().to_string_lossy().into_owned();
    let cleanup = Cleanup::new(&stem);
    log::info!("шаг 1 ок: staging assets/meshes ({tag}), cleanup-armed");

    // ── Шаг 2: импорт — .gem + .gtex + .gmat. ──
    let stats = graphon_app::speedtree::import_speedtree_source(&xml_path).expect("импорт");
    // .gmat падает рядом со staged xml — в чистку по имени материала.
    let mut cleanup = cleanup;
    cleanup.add(format!("assets/meshes/{}.gmat", stats.materials[0]));
    cleanup.add(format!("assets/meshes/{}.gmat.meta", stats.materials[0]));
    assert_eq!(stats.lods, expect_lods, "LOD-уровней в .gem");
    assert!(stats.vertices > 0);
    assert!(
        xml_path.with_extension("gem").is_file(),
        ".gem записан рядом с xml"
    );
    assert!(
        Path::new(&stats.textures[0]).is_file(),
        "албедо скопирована"
    );
    log::info!("шаг 2 ок: импорт {stats:?}");
    let gem_rel = format!("assets/meshes/{stem}.gem"); // ключ сцены — относительный

    // ── Шаг 3: сцена реальным пайплайном + inline-материал с ключами PNG. ──
    let mut scene = SceneData::demo();
    scene.name = format!("speedtree_smoke_{tag}");
    scene.objects.clear();
    scene.lights.clear();
    scene.decals.clear();
    scene.particles.clear();
    scene.instances.clear();
    scene.groups.clear();
    scene.cameras.clear();
    // Материал объекта — через импортированный .gmat. Импортёр пишет его
    // рядом с xml (как extract glTF-импорта), путь — относительно корня ассетов.
    let gmat_name = format!("{}.gmat", stats.materials[0]);
    let gmat_rel = xml_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(&gmat_name)
        .to_string_lossy()
        .replace('\\', "/");
    let gmat_rel = gmat_rel
        .strip_prefix("assets/")
        .unwrap_or(&gmat_rel)
        .to_string();
    let material_path = Some(gmat_rel.clone());
    scene.objects.push(SceneObject {
        component_metadata: Default::default(),
        gameplay: Default::default(),
        nav_source: false,
        sound_surfaces: Default::default(),
        footsteps: None,
        interactable: None,
        grass: None,
        scatter: None,
        id: new_scene_id(),
        name: format!("{stem}_obj"),
        mesh: format!("file:{gem_rel}#{stem}"),
        pos: [0.0, 0.0, 0.0],
        rot_x: 0.0,
        rot_y: 0.0,
        rot_z: 0.0,
        scale: [1.0; 3],
        material: SceneMaterial {
            albedo: [1.0, 1.0, 1.0],
            texture: None,
            texture_normal: None,
            material: material_path,
            alpha_cutoff: 0.5,
            forward: false,
            alpha_hashed: false,
            ..clone_default_material()
        },
        transparent: false,
        physics: None,
        ragdoll: false,
        behavior_graph: Vec::new(),
        script_params: Default::default(),
        enabled: true,
        cast_shadows: true,
        lod_override: None,
        refl_probes: String::new(),
        refl_probe_anchor: None,
        animation: None,
        animation_nla: None,
        animation_machine: None,
        skeleton: None,
        parent: None,
        tags: Vec::new(),
        surfaces: Vec::new(),
        layer: 0,

        canvas: None,
    });
    if real.is_none() {
        // Fixture — тонкая карточка: крестом видна с любого азимута камеры.
        let mut crossed = scene.objects[0].clone();
        crossed.id = new_scene_id();
        crossed.name = format!("{stem}_obj_cross");
        crossed.rot_y = std::f32::consts::FRAC_PI_2;
        scene.objects.push(crossed);
    }
    scene.camera.orbit_radius = orbit;
    scene.camera.height = cam_h;
    scene.camera.target = [0.0, target_y, 0.0];

    let mut world = World::from_scene(&scene);
    let mesh_id = world
        .meshes
        .id_of(&format!("file:{gem_rel}#{stem}"))
        .unwrap_or_else(|| panic!("меш {stem} не загружен в библиотеку"));
    let asset = world.meshes.asset(mesh_id);
    assert_eq!(asset.lods.len() + 1, expect_lods, "LOD-уровни в библиотеке");
    assert!(asset.bvh.is_some(), "TriBvh запечён");
    log::info!(
        "шаг 3 ок: вершина 0: pos={:?} nrm={:?} uv={:?} tan={:?} col={:?}",
        &asset.cpu.vertices[0][0..3],
        &asset.cpu.vertices[0][3..6],
        &asset.cpu.vertices[0][6..8],
        &asset.cpu.vertices[0][8..12],
        &asset.cpu.vertices[0][12..16],
    );
    for (i, inst) in world.instances.iter().take(3).enumerate() {
        log::info!(
            "инстанс {i}: tex={} tex_n={} shader={} albedo={:?}",
            inst.instance.material.texture,
            inst.instance.material.texture_normal,
            inst.instance.material.shader,
            inst.instance.material.albedo
        );
    }
    // .gmat обязан зарезолвиться в material_asset (боевой путь 43).
    assert!(
        world.instances[0].instance.material_asset != 0,
        ".gmat не зарезолвился в material_asset (путь {gmat_rel})"
    );
    // Проба библиотеки: байты слоёв на CPU — зелёные или белые?
    {
        let lib = &world.textures;
        for layer in 0..lib.len() {
            let a = lib.asset(layer);
            let mid = &a.rgba[(256 * 512 + 256) * 4..(256 * 512 + 256) * 4 + 4];
            let top = &a.rgba[(8 * 512 + 256) * 4..(8 * 512 + 256) * 4 + 4];
            log::info!("слой {layer} «{}»: центр={mid:?} верх={top:?}", a.name);
        }
        let dlib = &world.textures_data;
        for layer in 0..dlib.len() {
            let a = dlib.asset(layer);
            let mid = &a.rgba[(256 * 512 + 256) * 4..(256 * 512 + 256) * 4 + 4];
            log::info!("data-слой {layer} «{}»: центр={mid:?}", a.name);
        }
    }
    log::info!("шаг 3 ок: меш в библиотеке, LOD+BVH на месте");

    // ── Шаг 4: headless-рендер двух кадров. ──
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("speedtree_smoke device"),
        required_features: wgpu::Features::empty(),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("speedtree_smoke target"),
        size: wgpu::Extent3d {
            width: WIDTH,
            height: HEIGHT,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    for _ in 0..2 {
        world.update(1.0 / 60.0);
        let commands = renderer.render(
            &device,
            &queue,
            &world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR),
            &view,
            (WIDTH, HEIGHT),
            false,
        );
        queue.submit([commands]);
    }
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");

    // ── Шаг 4b: debug-вью — где обрыв: альбедо (unlit), нормали, UV. ──
    use graphon_render::debug_view::DebugView;
    for (dv, suffix) in [
        (DebugView::Unlit, "unlit"),
        (DebugView::NormalWorld, "normals"),
        (DebugView::Texcoord0, "uv"),
        (DebugView::ShadowVis, "shadowvis"),
        (DebugView::LightBuffer, "lightbuffer"),
        (DebugView::WorldPos, "worldpos"),
        (DebugView::MaterialMask, "matmask"),
        (DebugView::PixelValidation, "pixval"),
        (DebugView::Roughness, "rough"),
    ] {
        world.debug_view = dv;
        let commands = renderer.render(
            &device,
            &queue,
            &world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR),
            &view,
            (WIDTH, HEIGHT),
            false,
        );
        queue.submit([commands]);
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        let rgba = read_rgba(&device, &queue, &target);
        let out = repo_artifacts.join(format!("speedtree_smoke_{tag}_{suffix}.png"));
        save_png(&out, &rgba);
    }
    world.debug_view = DebugView::Final;
    for _ in 0..2 {
        world.update(1.0 / 60.0);
        let commands = renderer.render(
            &device,
            &queue,
            &world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR),
            &view,
            (WIDTH, HEIGHT),
            false,
        );
        queue.submit([commands]);
    }
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");

    // ── Шаг 5: readback — кадр не пустой, атлас доехал (покрытие/хрома), PNG. ──
    // Fixture — ярко-зелёный градиент: ассерт на зелёное доминирование.
    // Реальный атлас SpeedTree — тёмно-оливковые лезвия (r≈g): ассерт на
    // цветность (хрому) — лезвия окрашены, фон (небо/граунд) нейтрален.
    let check_green = real.is_none();
    let rgba = read_rgba(&device, &queue, &target);
    let mut lit = 0usize;
    let mut green = 0usize;
    let mut dark_chroma = 0usize;
    for px in rgba.chunks_exact(4) {
        let (r, g, b) = (px[0] as i32, px[1] as i32, px[2] as i32);
        if r + g + b > 60 {
            lit += 1;
        }
        if g > r + 8 && g > b + 8 {
            green += 1;
        }
        // Лезвия атласа — тёмные (sum<500) и окрашенные (хрома>10);
        // небо/граунд яркие или нейтральные — в счёт не идут.
        if r + g + b < 500 && r.max(g).max(b) - r.min(g).min(b) > 10 {
            dark_chroma += 1;
        }
    }
    let out = repo_artifacts.join(format!("speedtree_smoke_{tag}.png"));
    save_png(&out, &rgba);
    assert!(lit > 5_000, "кадр не пустой: освещённых {lit}");
    if check_green {
        assert!(
            green > 1_500,
            "атлас альбедо не доехал: зелёных {green} из {lit}"
        );
    } else {
        assert!(
            dark_chroma > 30_000,
            "атлас альбедо не доехал: тёмных цветных {dark_chroma}"
        );
    }
    log::info!(
        "шаг 5 ок: {}, освещённых {lit}, зелёных {green}, тёмных цветных {dark_chroma}",
        out.display()
    );
}

/// PNG-атласы рядом с xml (для реального прогона).
fn sibling_pngs(src: &Path) -> Vec<PathBuf> {
    let dir = src.parent().unwrap_or_else(|| Path::new("."));
    let stem = src
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.extension()
                        .map_or(false, |e| e.eq_ignore_ascii_case("png"))
                        && p.file_stem()
                            .and_then(|s| s.to_str())
                            .map_or(false, |s| s.starts_with(&stem))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Градиент по V: снизу тёмно-зелёный (v=0), сверху ярко-зелёный (v=1).
fn write_gradient_png(path: &Path) {
    let n = 64usize;
    let mut data = vec![0u8; n * n * 4];
    for y in 0..n {
        let t = y as f32 / (n - 1) as f32;
        for x in 0..n {
            let i = (y * n + x) * 4;
            data[i] = (30.0 + 20.0 * t) as u8;
            data[i + 1] = (120.0 + 120.0 * t) as u8;
            data[i + 2] = (30.0 + 20.0 * t) as u8;
            data[i + 3] = 255;
        }
    }
    write_png(path, &data, n as u32, n as u32);
}

/// Плоская нормаль (128,128,255).
fn write_flat_normal_png(path: &Path) {
    let n = 16usize;
    let mut data = vec![0u8; n * n * 4];
    for px in data.chunks_exact_mut(4) {
        px.copy_from_slice(&[128, 128, 255, 255]);
    }
    write_png(path, &data, n as u32, n as u32);
}

fn write_png(path: &Path, rgba: &[u8], w: u32, h: u32) {
    let file = std::fs::File::create(path).expect("png create");
    let mut enc = png::Encoder::new(file, w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().expect("png header");
    writer.write_image_data(rgba).expect("png data");
}

fn save_png(path: &Path, rgba: &[u8]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("artifacts/");
    }
    write_png(path, rgba, WIDTH, HEIGHT);
}

/// Материал по умолчанию — клон пресета demo (поля закрыты, конструктора нет).
fn clone_default_material() -> SceneMaterial {
    let demo = SceneData::demo();
    demo.objects[0].material.clone()
}

/// Readback target → RGBA (по образцу terrain_smoke).
fn read_rgba(device: &wgpu::Device, queue: &wgpu::Queue, target: &wgpu::Texture) -> Vec<u8> {
    use std::sync::mpsc;
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("speedtree_smoke readback"),
        size: (WIDTH * HEIGHT * 4) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: target,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(WIDTH * 4),
                rows_per_image: None,
            },
        },
        wgpu::Extent3d {
            width: WIDTH,
            height: HEIGHT,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    let (tx, rx) = mpsc::channel();
    readback.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        tx.send(r).expect("приёмник жив");
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    rx.recv().expect("map callback").expect("map");
    let mapped = readback.slice(..).get_mapped_range().expect("range");
    let mut out = vec![0u8; (WIDTH * HEIGHT * 4) as usize];
    for (dst, src) in out.chunks_exact_mut(4).zip(mapped.chunks_exact(4)) {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
        dst[3] = src[3];
    }
    out
}

/// Удаление staged-файлов импорта при выходе (assets/ не грязним).
struct Cleanup {
    stem: String,
    extra: Vec<String>,
}
impl Cleanup {
    fn new(stem: &str) -> Self {
        Self {
            stem: stem.to_string(),
            extra: Vec::new(),
        }
    }
    /// Файлы, что появляются только после импорта (например .gmat материала
    /// рядом со staged xml) — имя заранее неизвестно, дописываем по ходу.
    fn add(&mut self, path: String) {
        self.extra.push(path);
    }
}
impl Drop for Cleanup {
    fn drop(&mut self) {
        let s = &self.stem;
        let mut paths = vec![
            format!("assets/meshes/{s}.xml"),
            format!("assets/meshes/{s}.gem"),
            format!("assets/meshes/{s}.gem.meta"),
        ];
        // Staged-копии атласов рядом с xml (имена из реального экспорта
        // SpeedTree: <stem>_Color/_Normal/_Extra/_Subsurface).
        for suf in ["Color", "Normal", "Extra", "Subsurface"] {
            paths.push(format!("assets/meshes/{s}_{suf}.png"));
        }
        paths.extend(self.extra.iter().cloned());
        for p in paths {
            let _ = std::fs::remove_file(p);
        }
        let _ = std::fs::remove_dir_all(format!("assets/textures/{s}"));
        let _ = std::fs::remove_dir_all(format!("assets/materials/{s}"));
    }
}
