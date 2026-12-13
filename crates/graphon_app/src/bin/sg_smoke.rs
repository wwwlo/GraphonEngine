//! Headless-смоук шейдер-графов (SG7): финальный кадр демо-сцены + превью
//! материал-шара в PNG. Env-хуки кадра читает `World::new`
//! (GRAPHON_SHADER_GRAPH — surface-граф всем инстансам, GRAPHON_POST_GRAPH —
//! пост-цепочка, GRAPHON_POST=0 — гасит); свой хук один:
//! `GRAPHON_SG_TAG=имя` — суффикс файлов в artifacts/ (A/B-прогоны).
//!
//! Прогон: `cargo run -p graphon_app --bin sg_smoke` из корня репо.

use std::sync::mpsc;

use graphon_app::world::World;
use graphon_render::Renderer;

const WIDTH: u32 = 1280; // bytes_per_row = 5120, кратно 256 (требование COPY)
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;

/// Демо-граф «боковая цель» (1b): textureStore в ПОЛЬЗОВАТЕЛЬСКУЮ
/// storage-текстуру — пасс создаёт её сам. Кадр не меняет (никто не
/// читает): смок гонит его первым шагом стека — если биндинг user-цели
/// не собирается, ensure убивает весь стек и A/B-ассерт flat_ao падает.
/// (Бывший метод World — вынос: production-рантайм её не использует.)
fn load_user_storage_demo(world: &mut World) {
    let src = r#"
#import "common.wgsl"

@group(1) @binding(0) var side_out: texture_storage_2d<rgba8unorm, write>;

@compute @workgroup_size(8, 8, 1)
fn cs_main(@builtin(global_invocation_id) gid: vec3u) {
    textureStore(side_out, vec2<i32>(gid.xy), vec4f(0.0, 0.5, 0.0, 1.0));
}
"#;
    match graphon_render::shader_graph_universal::wgsl_to_free_graph(src, "user_storage") {
        Ok((graph, fns)) => {
            log::info!(
                "свободный compute: +«user_storage» ({} нод)",
                graph.nodes.len()
            );
            world
                .free_compute
                .push(graphon_render::snapshot::FreeGraphSnapshot { graph, fns });
        }
        Err(e) => log::error!("user_storage: импорт не сошёлся: {e}"),
    }
}

/// Демо-материал из свободного графа (SG21e): красная поверхность одним
/// FreeOutput — значения задаются дефолтами пинов контракта, нод нет.
/// uid — SG21e-метка в старшем полубайте (с ассетскими fnv1a-uid не
/// пересекается). Бывший метод World.
fn register_red_surface_demo(world: &mut World) -> u64 {
    use graphon_render::shader_graph::{SgFnPin, SgKind, SgNode, SgNodeKind, SG_VERSION};
    let pin = |name: &str, ty: &str, default: &str| SgFnPin {
        name: name.into(),
        ty: ty.into(),
        default: default.into(),
    };
    let graph = graphon_render::ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Free,
        name: "red-surface".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![SgNode::new(
            1,
            [0.0, 0.0],
            SgNodeKind::FreeOutput {
                outputs: vec![
                    pin("sg_albedo", "vec3f", "vec3f(0.75, 0.08, 0.08)"),
                    pin("sg_rough", "f32", "0.6"),
                    pin("sg_metal", "f32", "0.0"),
                    pin("sg_emissive", "vec3f", "vec3f(0.0)"),
                    pin("sg_normal", "vec3f", "vec3f(0.0, 0.0, 1.0)"),
                ],
            },
        )],
        edges: Vec::new(),
        resources: Vec::new(),
        entry: String::new(),
        entry_param_ty: String::new(),
        entry_result_ty: String::new(),
        imports: Vec::new(),
        entry_workgroup: [0; 3],
        entry_args: Vec::new(),
        structs: Vec::new(),
        subgraphs: Vec::new(),
        render_state: graphon_render::shader_graph::SgRenderState::default(),
        probe: None,
    };
    let uid = 0xF21E_0000_0000_0001;
    world.shader_graphs.insert(uid, graph);
    uid
}

/// Демо-материал unlit-пресета: [`ShaderGraph::new_unlit`] с Tint на
/// отличимую магниту — пиксельный ассерт смока (A/B по свету, яркость
/// обязана не меняться). Бывший метод World.
fn register_unlit_demo(world: &mut World) -> u64 {
    use graphon_render::shader_graph::SgParamValue;
    let mut graph = graphon_render::ShaderGraph::new_unlit("unlit-demo");
    if let Some(p) = graph.params.iter_mut().find(|p| p.name == "Tint") {
        p.default = SgParamValue::Color([0.9, 0.1, 0.9, 1.0]);
    }
    let uid = 0xF21E_0000_0000_0002;
    world.shader_graphs.insert(uid, graph);
    uid
}

/// Цели для назначения демо-шейдеров: дальние кубы по имени (тот же
/// таргетинг, что у секций 42d/43/44b) — порядок instances демо-сцены
/// менялся, и «первые N» переставали быть видимыми кубами (SG21e/Unlit
/// молча зеленели: красных/магнитных пикселей не набиралось). Фолбэк —
/// первые n инстансов.
fn pick_cube_targets(world: &World, n: usize) -> Vec<usize> {
    let mut idx: Vec<usize> = world
        .instances
        .iter()
        .enumerate()
        .filter(|(_, o)| o.name.starts_with("Дальний куб"))
        .map(|(i, _)| i)
        .take(n)
        .collect();
    if idx.is_empty() {
        idx = (0..world.instances.len().min(n)).collect();
    }
    idx
}

/// Назначение SG-шейдера объекту: с 41b поверхностные слоты
/// главенствуют — секционный меш (вся демо-сцена материализована
/// при загрузке) игнорирует объектный material.shader; лить надо и в
/// surface_mats.
fn assign_object_shader(o: &mut graphon_app::world::WorldObject, uid: u64) {
    o.instance.material.shader = uid;
    for sm in o.instance.surface_mats.values_mut() {
        sm.material.shader = uid;
    }
}

/// 9 кадров (8 прогрев + сохраняемый): последний копируется в readback —
/// общая ступень кадра и A/B-фазы SG21c.
fn render_frames(
    world: &mut World,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target_view: &wgpu::TextureView,
    target: &wgpu::Texture,
    readback: &wgpu::Buffer,
) {
    for i in 0..9 {
        let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        let commands = renderer.render(
            device,
            queue,
            &snapshot,
            target_view,
            (WIDTH, HEIGHT),
            false,
        );
        if i + 1 < 9 {
            queue.submit([commands]);
            continue;
        }
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: readback,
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
        queue.submit([commands, encoder.finish()]);
    }
}

/// Прогрев + кадр + readback в байты (тем же маршем, что render_frames —
/// для фаз, сравнивающих два состояния освещения).
fn render_frame_bytes(
    world: &mut World,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target_view: &wgpu::TextureView,
    target: &wgpu::Texture,
    readback: &wgpu::Buffer,
) -> Vec<u8> {
    render_frames(
        world,
        device,
        queue,
        renderer,
        target_view,
        target,
        readback,
    );
    let (tx, rx) = mpsc::channel();
    readback
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            tx.send(result).expect("приёмник жив");
        });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    rx.recv().expect("map callback").expect("map failed");
    let data = readback.slice(..).get_mapped_range().expect("map failed");
    let bytes = data.to_vec();
    drop(data);
    readback.unmap();
    bytes
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("sg smoke device"),
        // 5-MRT GBuffer — см. комментарий в graphon_gfx::Gfx::new.
        // Лимиты — desktop_limits() (5-MRT GBuffer + текстуры композита).
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");

    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);

    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("sg smoke target"),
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
    let target_view = target.create_view(&Default::default());
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("sg smoke readback"),
        size: (WIDTH * HEIGHT * 4) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let tag = std::env::var("GRAPHON_SG_TAG").unwrap_or_else(|_| "base".to_string());
    let out_dir = std::path::Path::new("artifacts");
    std::fs::create_dir_all(out_dir).expect("artifacts/");

    // SG21a: BGL ресурсной таблицы свободного графа строится на реальном
    // устройстве (юнит-тесты Device не создают; несоответствие классов
    // текстур/размеров wgpu отверг бы именно здесь).
    {
        let src = include_str!("../../../../shaders/light.wgsl");
        let (graph, _fns) =
            graphon_render::shader_graph_universal::wgsl_to_free_graph(src, "light")
                .expect("импорт light.wgsl для SG21a");
        let entries =
            graphon_render::sg_runtime::bgl_entries(&graph.resources, wgpu::ShaderStages::FRAGMENT);
        let mut cache = graphon_render::sg_runtime::SgBglCache::new();
        let bgls = cache.bgl_map(&device, &graph.resources, wgpu::ShaderStages::FRAGMENT);
        assert_eq!(bgls.len(), entries.len(), "созданы BGL всех групп");
        // Повторный запрос той же таблицы — бейтов из кэша, новых BGL нет.
        let again = cache.bgl_map(&device, &graph.resources, wgpu::ShaderStages::FRAGMENT);
        assert_eq!(cache.len(), entries.len(), "кэш: одна запись на группу");
        assert_eq!(again.len(), bgls.len());
        // Пайплайн-лейаут из сгенерированных групп принимается wgpu
        // (дырки групп — None: номера @group не обязаны быть плотными).
        let max_group = *bgls.keys().last().expect("есть группы") as usize;
        let slots: Vec<Option<&wgpu::BindGroupLayout>> =
            (0..=max_group).map(|g| bgls.get(&(g as u32))).collect();
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("sg21a free graph layout"),
            bind_group_layouts: &slots,
            immediate_size: 0,
        });
        drop(layout);
        for (group, group_entries) in &entries {
            log::info!(
                "sg21a: BGL группы {group}: {} биндингов",
                group_entries.len()
            );
        }
        // SG21b: каждый ресурс таблицы ложится на слот движка.
        let resolved = graphon_render::sg_runtime::resolve_resources(&graph.resources)
            .expect("ресурсы light.wgsl сходятся с реестром движка");
        for r in &resolved {
            log::info!(
                "sg21b: {} @g{}b{} → {:?}",
                r.resource.name,
                r.resource.group,
                r.resource.binding,
                r.source
            );
        }
    }

    // Мир с env-хуками (графы, пост-цепочка). Фиксированный момент демо —
    // как в screenshot.rs; сеттл — огни/прыгун доходят до стеди-стейта.
    let mut world = World::new();
    world.set_demo_time(1.15);
    for _ in 0..60 {
        world.update(1.0 / 60.0);
    }
    world.update(1.0 / 60.0);

    // Sky-граф (класс Sky): GRAPHON_SG_SKY=1 — бейк демо-неба. A/B против
    // процедурного: кадр обязан измениться, верх кадра (небо) — не чёрный.
    // Секция в начале main: дальше — секции SG21 (свободные графы: light/compute/surface)
    // независимо от неба (см. память smоука).
    if std::env::var("GRAPHON_SG_SKY").as_deref() == Ok("1") {
        const SKY_REL: &str = "assets/shader_graphs/sky_demo.gsg";
        let uid = world
            .load_shader_graph(SKY_REL)
            .expect("демо-граф неба грузится");
        let before = render_frame_bytes(
            &mut world,
            &device,
            &queue,
            &mut renderer,
            &target_view,
            &target,
            &readback,
        );
        world.sky_mode = graphon_app::world::SkyMode::Graph;
        world.sky_graph = Some(graphon_app::world::SkyGraphState {
            rel: SKY_REL.into(),
            uid,
        });
        let after = render_frame_bytes(
            &mut world,
            &device,
            &queue,
            &mut renderer,
            &target_view,
            &target,
            &readback,
        );
        assert_ne!(
            before, after,
            "sky-граф не изменил кадр — бейк не в конвейере"
        );
        write_png(
            &out_dir.join(format!("sg7_{tag}_sky_graph.png")),
            &after,
            WIDTH,
            HEIGHT,
            true,
        );
        // Верхняя восьмая кадра по центру — небо (глубина far → sky-пасс).
        let px = |bytes: &[u8], x: usize, y: usize| {
            let o = (y * WIDTH as usize + x) * 4;
            [bytes[o], bytes[o + 1], bytes[o + 2]]
        };
        let top = px(&after, WIDTH as usize / 2, HEIGHT as usize / 8);
        assert!(
            top.iter().any(|&c| c > 8),
            "верх кадра чёрный — бейк неба не попал в картинку: {top:?}"
        );
        log::info!("sky-бейк: верх кадра {top:?} — ок");
        world.sky_mode = graphon_app::world::SkyMode::Procedural;
        world.sky_graph = None;
    }

    // Секции (41c): GRAPHON_SG_SECTIONS=1 — программный двухсекционный меш
    // + объект с материалами поверхностей (красная/синяя половины). Смоук
    // A/B секционного пути: кадр обязан собраться без фолбэков, половины —
    // своими цветами.
    if std::env::var("GRAPHON_SG_SECTIONS").as_deref() == Ok("1") {
        use graphon_render::mesh::{CpuMesh, LoadedMesh, MeshSurface};
        let cpu = CpuMesh {
            // Плита 4×0.1×2 в двух половинах по X (поquad'у на секцию).
            vertices: [[
                [-0.25, 0.0, -0.125],
                [-0.25, 0.0, 0.125],
                [0.0, 0.0, 0.125],
                [0.0, 0.0, -0.125],
                [0.0, 0.0, -0.125],
                [0.0, 0.0, 0.125],
                [0.25, 0.0, 0.125],
                [0.25, 0.0, -0.125],
            ]
            .iter()
            .map(|p| {
                graphon_render::mesh::with_color(
                    [p[0], p[1], p[2], 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0],
                    graphon_render::mesh::VERTEX_COLOR_WHITE,
                )
            })
            .collect::<Vec<[f32; 16]>>()][0]
                .to_vec(),
            indices: vec![0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7],
        };
        let surfaces = vec![
            MeshSurface {
                name: "левая".into(),
                first_index: 0,
                index_count: 6,
            },
            MeshSurface {
                name: "правая".into(),
                first_index: 6,
                index_count: 6,
            },
        ];
        // GRAPHON_SG_SOLO=1 — пустая сцена: только секционная плита.
        if std::env::var("GRAPHON_SG_SOLO").as_deref() == Ok("1") {
            world.instances.clear();
            world.decals.clear();
            world.lights.clear();
            world.particles.clear();
            world.emitters.clear();
            world.fog_volume_nodes.clear();
        }
        let mesh_id = std::sync::Arc::make_mut(&mut world.meshes).push_full(
            "smoke_sections".into(),
            LoadedMesh {
                cpu,
                skin: None,
                morphs: None,
                bvh: None,
                surfaces,
                lods: Vec::new(),
                cols: Vec::new(),
            },
        );
        let mut red = graphon_render::snapshot::MaterialSnapshot {
            albedo: glam::Vec3::new(0.9, 0.1, 0.1),
            ..Default::default()
        };
        let mut blue = graphon_render::snapshot::MaterialSnapshot {
            albedo: glam::Vec3::new(0.1, 0.1, 0.9),
            ..Default::default()
        };
        // GRAPHON_SG_SURF=1 — секциям назначается живой SG-путь (диагностика
        // ветки по умолчанию: если с графом плита рисуется, сломана именно
        // default-ветка, а не диапазоны/секции).
        if std::env::var("GRAPHON_SG_SURF").as_deref() == Ok("1") {
            // SURFVAL (42c): поверхностям — demo_params (граф с wipe),
            // чтобы per-surface значения были видны цветом половин.
            let surf_graph = if std::env::var("GRAPHON_SG_SURFVAL").as_deref() == Ok("1") {
                "shader_graphs/demo_params.gsg"
            } else {
                "shader_graphs/demo.gsg"
            };
            if let Ok(uid) = world.load_shader_graph(surf_graph) {
                red.shader = uid;
                blue.shader = uid;
            }
        }
        // GRAPHON_SG_SECTIONS=2 — тот же меш БЕЗ оверрайдов (indirect-путь):
        // контроль, что геометрия/материал объекта рисуются сами по себе.
        let single = std::env::var("GRAPHON_SG_SECTIONS").as_deref() == Ok("2");
        world.instances.push(graphon_app::world::WorldObject {
            gameplay: Default::default(),
            nav_source: false,
            sound_surfaces: Default::default(),
            footsteps: None,
            interactable: None,
            grass: None,
            scatter: None,
            id: graphon_app::scene::new_scene_id(),
            name: "Секционный смок".into(),
            parent: None,
            tags: Vec::new(),
            layer: 0,
            local: glam::Mat4::IDENTITY,
            instance: graphon_app::world::MeshInstance {
                reflection_probes: Default::default(),
                reflection_probe_anchor: 0,
                lod_override: None,
                mesh: mesh_id,
                transform: glam::Mat4::from_translation(glam::Vec3::new(0.0, 0.02, 0.0)),
                prev_transform: glam::Mat4::from_translation(glam::Vec3::new(0.0, 0.02, 0.0)),
                material: if single { red } else { Default::default() },
                transparent: false,
                cast_shadows: std::env::var("GRAPHON_SG_NOSHADOW").is_err(),
                sg_params: Default::default(),
                material_params: Default::default(),
                material_asset: 0,
                surface_mats: if single {
                    Default::default()
                } else {
                    [
                        (
                            0,
                            graphon_app::world::SurfaceMat {
                                material: red,
                                sg_params: Default::default(),
                                material_asset: 0,
                                material_params: Default::default(),
                                transparent: false,
                            },
                        ),
                        (
                            1,
                            graphon_app::world::SurfaceMat {
                                material: blue,
                                sg_params: Default::default(),
                                material_asset: 0,
                                material_params: Default::default(),
                                transparent: false,
                            },
                        ),
                    ]
                    .into_iter()
                    .collect()
                },
                // Per-surface значения (42c): GRAPHON_SG_SURFVAL=1 — wipe
                // левой/правой половины 0.9/0.3 (смок различимости половин).
                surface_params: if std::env::var("GRAPHON_SG_SURFVAL").as_deref() == Ok("1")
                    && !single
                {
                    [
                        (0, [("wipe".to_string(), 0.9f32)].into_iter().collect()),
                        (1, [("wipe".to_string(), 0.3f32)].into_iter().collect()),
                    ]
                    .into_iter()
                    .collect()
                } else {
                    Default::default()
                },
                morph_weights: Vec::new(),
            },
            physics: None,
            ragdoll: false,
            behavior_graph: Vec::new(),
            script_params: Default::default(),
            enabled: true,

            canvas: None,
        });
        log::info!("секционный смок: двухсекционный меш + 2 оверрайда");
    }
    // Кастомные параметры (42a): GRAPHON_SG_CUSTOM=1 — layout проекта
    // («Мир → Кастомные параметры»: wipe 0.75, grit 0.35) + demo_params.gsg
    // всем инстансам (альбедо = wipe × красный, roughness = grit). Смоук
    // пути буфера блоков: вариант с нодой «Параметры поверхности» обязан
    // собраться без фолбэка (ошибка кодогена/валидации = warn в лог).
    //
    // GRAPHON_SG_CUSTOM=2 — материальный набор (42b): mat_g 0.6 +
    // demo_params_mat.gsg (альбедо = vec3(mat_g), зелёный) — симметричная
    // проверка буфера b10.
    if std::env::var("GRAPHON_SG_CUSTOM").as_deref() == Ok("2") {
        use graphon_app::world::{CustomParam, ParamKind};
        world.custom_params.material = vec![CustomParam {
            name: "mat_g".into(),
            kind: ParamKind::F32,
            default: 0.6,
        }];
        match world.load_shader_graph("shader_graphs/demo_params_mat.gsg") {
            Ok(uid) => {
                for o in &mut world.instances {
                    o.instance.material.shader = uid;
                }
                log::info!(
                    "материальные параметры: demo_params_mat.gsg (uid {uid}) на {} инстансах",
                    world.instances.len()
                );
            }
            Err(e) => panic!("demo_params_mat.gsg: {e}"),
        }
        // Значения материального набора (42d): GRAPHON_SG_MATVAL=1 — двум
        // дальним кубам оверрайды mat_g 0.95/0.1 поверх дефолта 0.6; в
        // Unlit-виде это два зелёных кластера разной яркости.
        if std::env::var("GRAPHON_SG_MATVAL").as_deref() == Ok("1") {
            let paint = |world: &mut World, name: &str, value: f32| {
                let mut hit = false;
                for o in &mut world.instances {
                    if o.name == name {
                        o.instance
                            .material_params
                            .insert("mat_g".to_string(), value);
                        hit = true;
                    }
                }
                assert!(hit, "объект «{name}» не найден в демо-сцене");
            };
            paint(&mut world, "Дальний куб (запад)", 0.95);
            paint(&mut world, "Дальний куб (восток)", 0.1);
            log::info!("материальные значения: mat_g 0.95/0.1 на дальних кубах");
        }
    }
    if std::env::var("GRAPHON_SG_CUSTOM").as_deref() == Ok("1") {
        use graphon_app::world::{CustomParam, ParamKind};
        world.custom_params.surface = vec![
            CustomParam {
                name: "wipe".into(),
                kind: ParamKind::F32,
                default: 0.75,
            },
            CustomParam {
                name: "grit".into(),
                kind: ParamKind::F32,
                default: 0.35,
            },
        ];
        match world.load_shader_graph("shader_graphs/demo_params.gsg") {
            Ok(uid) => {
                for o in &mut world.instances {
                    o.instance.material.shader = uid;
                }
                log::info!(
                    "кастомные параметры: demo_params.gsg (uid {uid}) на {} инстансах",
                    world.instances.len()
                );
            }
            Err(e) => panic!("demo_params.gsg: {e}"),
        }
    }
    // Материал-ассет (43): GRAPHON_SG_MAT=1 — два .gmat пишутся на лету во
    // временный каталог (без шейдера — дефолтная PBR-поверхность, альбедо
    // маджента/циан) и назначаются дальним кубам; в Unlit-виде кубы красятся
    // альбедо ассета (путь файл→лоадер→extract→кадр).
    if std::env::var("GRAPHON_SG_MAT").as_deref() == Ok("1") {
        let write_gmat = |name: &str, albedo: [f32; 3]| -> String {
            let mut mat = graphon_app::graphon_material::GraphonMaterial::new(name);
            mat.albedo = albedo;
            let path = std::env::temp_dir().join(format!("graphon_smoke_{name}.gmat"));
            std::fs::write(&path, mat.to_gmat_string().unwrap()).unwrap();
            path.to_string_lossy().replace('\\', "/")
        };
        let magenta = write_gmat("маджента", [0.95, 0.1, 0.95]);
        let cyan = write_gmat("циан", [0.1, 0.95, 0.95]);
        let assign = |world: &mut World, cube: &str, rel: &str| {
            let uid = world
                .load_material_asset(rel)
                .unwrap_or_else(|e| panic!("материал {rel}: {e}"));
            for o in &mut world.instances {
                if o.name == cube {
                    o.instance.material_asset = uid;
                }
            }
        };
        assign(&mut world, "Дальний куб (запад)", &magenta);
        assign(&mut world, "Дальний куб (восток)", &cyan);
        log::info!("материалы-ассеты: .gmat назначены дальним кубам");
    }
    // Карты материала (44b): GRAPHON_SG_MAT=2 — .gmat с текстурами:
    // альбедо (маджента/циан), MR, normal и emissive — PNG на лету.
    // Альбедо/emissive едут цветным sRGB-массивом, MR/normal — линейным
    // data-массивом (bgl_frame b6); params3 в 288-байтной записи.
    if std::env::var("GRAPHON_SG_MAT").as_deref() == Ok("2") {
        // 2×2 PNG сплошного цвета: nearest-ресайз библиотеки заливает слой
        // целиком — цвет кластера предсказуем.
        let write_map = |name: &str, rgba: [u8; 4]| -> String {
            let path = std::env::temp_dir().join(format!("graphon_smoke_{name}.png"));
            write_png(&path, &rgba.repeat(4), 2, 2, false);
            path.to_string_lossy().replace('\\', "/")
        };
        // Файлы ассетов: load_material_asset грузит по ключу
        // «assets/textures/…» относительно CWD — копируем в assets проекта.
        let stage = |src: &str, name: &str| -> String {
            let dir = std::path::Path::new("assets/textures");
            std::fs::create_dir_all(dir).unwrap();
            let dst = dir.join(format!("{name}.png"));
            std::fs::copy(src, &dst).unwrap();
            name.to_string()
        };
        let clean = |name: &str| {
            let _ = std::fs::remove_file(format!("assets/textures/{name}.png"));
            let _ = std::fs::remove_file(format!("assets/textures/{name}.png.meta"));
        };
        for n in [
            "smoke_alb_m",
            "smoke_alb_c",
            "smoke_mr",
            "smoke_nrm",
            "smoke_emi",
        ] {
            clean(n);
        }
        let alb_m = stage(
            &write_map("smoke_alb_m", [230, 25, 230, 255]),
            "smoke_alb_m",
        );
        let alb_c = stage(
            &write_map("smoke_alb_c", [25, 230, 230, 255]),
            "smoke_alb_c",
        );
        let mr = stage(&write_map("smoke_mr", [0, 255, 255, 255]), "smoke_mr");
        let nrm = stage(&write_map("smoke_nrm", [128, 128, 255, 255]), "smoke_nrm");
        let emi = stage(&write_map("smoke_emi", [0, 255, 0, 255]), "smoke_emi");
        let write_gmat = |name: &str, alb: &str| -> String {
            let mut mat = graphon_app::graphon_material::GraphonMaterial::new(name);
            // Альбедо скаляра тёмный — свечение emissive-карты доминирует.
            mat.albedo = [0.08, 0.08, 0.08];
            mat.emissive = 6.0;
            let ref_of = |p: String| graphon_app::scene::GesRef { uid: 0, path: p };
            mat.texture = Some(ref_of(format!("textures/{alb}.png")));
            mat.texture_normal = Some(ref_of(format!("textures/{nrm}.png")));
            mat.texture_mr = Some(ref_of(format!("textures/{mr}.png")));
            mat.texture_emissive = Some(ref_of(format!("textures/{emi}.png")));
            let path = std::env::temp_dir().join(format!("graphon_smoke_{name}.gmat"));
            std::fs::write(&path, mat.to_gmat_string().unwrap()).unwrap();
            path.to_string_lossy().replace('\\', "/")
        };
        let magenta = write_gmat("маджента_карты", &alb_m);
        let cyan = write_gmat("циан_карты", &alb_c);
        let assign = |world: &mut World, cube: &str, rel: &str| {
            let uid = world
                .load_material_asset(rel)
                .unwrap_or_else(|e| panic!("материал {rel}: {e}"));
            for o in &mut world.instances {
                if o.name == cube {
                    o.instance.material_asset = uid;
                }
            }
        };
        assign(&mut world, "Дальний куб (запад)", &magenta);
        assign(&mut world, "Дальний куб (восток)", &cyan);
        log::info!(
            "материалы-ассеты: .gmat с картами (albedo/MR/emissive/normal) назначены дальним кубам"
        );
    }
    // Сэмплер-пресеты (SamplerState): GRAPHON_SG_MAT=3 — чекер 2×2 ч/б.
    // Западный куб — .gsg с нодой SamplerState (Point/Repeat) на образце
    // текстуры; восточный — дефолтный шейдер с тем же чекером. Свой
    // A/B-рендер (как unlit-секция): кадр A с пресетом, кадр B с
    // восстановленными материалами — разница среднего по кадру доказывает,
    // что вариант с пресетом собрался и отрисовался (при молчаливом
    // фолбэке на дефолтный вариант разницы не было бы). Контраст point vs
    // trilinear на мипах — глазами по PNG.
    if std::env::var("GRAPHON_SG_MAT").as_deref() == Ok("3") {
        let checker_path = std::env::temp_dir().join("graphon_smoke_checker.png");
        // 2×2 шахматный порядок пикселей.
        write_png(
            &checker_path,
            &[
                0, 0, 0, 255, 255, 255, 255, 255, 255, 255, 255, 255, 0, 0, 0, 255,
            ],
            2,
            2,
            false,
        );
        let dir = std::path::Path::new("assets/textures");
        std::fs::create_dir_all(dir).unwrap();
        std::fs::copy(&checker_path, dir.join("smoke_checker.png")).unwrap();
        // Граф: uv → Образец текстуры (сэмплер — пресет point/repeat) →
        // base_color. Каноничность формата проверена тестом раунд-трипа.
        std::fs::create_dir_all("assets/shader_graphs").unwrap();
        std::fs::write(
            "assets/shader_graphs/smoke_sampler_state.gsg",
            "version: 2\nkind: surface\nname: 'смоук: сэмплер-пресет'\nnodes:\n\
             - id: 1\n  pos: [40.0, 120.0]\n  kind: uv\n\
             - id: 2\n  pos: [240.0, 120.0]\n  kind: sample-texture\n\
             - id: 3\n  pos: [440.0, 120.0]\n  kind: sampler-state\n  filter: point\n  wrap: repeat\n  aniso: none\n\
             - id: 4\n  pos: [140.0, 300.0]\n  kind: surface-output\n\
             edges:\n\
             - from_node: 1\n  from_port: 0\n  to_node: 2\n  to_port: 0\n\
             - from_node: 3\n  from_port: 0\n  to_node: 2\n  to_port: 1\n\
             - from_node: 2\n  from_port: 0\n  to_node: 4\n  to_port: 0\n",
        )
        .unwrap();
        let ref_of = |p: String| graphon_app::scene::GesRef { uid: 0, path: p };
        let write_gmat = |name: &str, shader: Option<String>| -> String {
            let mut mat = graphon_app::graphon_material::GraphonMaterial::new(name);
            mat.texture = Some(ref_of("textures/smoke_checker.png".into()));
            mat.shader = shader.map(ref_of);
            let path = std::env::temp_dir().join(format!("graphon_smoke_{name}.gmat"));
            std::fs::write(&path, mat.to_gmat_string().unwrap()).unwrap();
            path.to_string_lossy().replace('\\', "/")
        };
        let preset = write_gmat(
            "сэмплер_пресет",
            Some("shader_graphs/smoke_sampler_state.gsg".into()),
        );
        let plain = write_gmat("сэмплер_дефолт", None);
        let targets = pick_cube_targets(&world, 2);
        assert_eq!(targets.len(), 2, "сценарий сэмплера ждёт два дальних куба");
        // Снимок материалов (объектный + поверхностные слоты главенствуют,
        // 41b) — секции ниже (SG21e/unlit) ждут кубы в исходном виде.
        let saved: Vec<(u64, Vec<u64>)> = targets
            .iter()
            .map(|i| {
                let o = &world.instances[*i];
                (
                    o.instance.material_asset,
                    o.instance
                        .surface_mats
                        .values()
                        .map(|s| s.material_asset)
                        .collect(),
                )
            })
            .collect();
        let assign = |world: &mut World, cube_idx: usize, rel: &str| {
            let uid = world
                .load_material_asset(rel)
                .unwrap_or_else(|e| panic!("материал {rel}: {e}"));
            let o = &mut world.instances[cube_idx];
            o.instance.material_asset = uid;
            for sm in o.instance.surface_mats.values_mut() {
                sm.material_asset = uid;
            }
        };
        assign(&mut world, targets[0], &preset);
        assign(&mut world, targets[1], &plain);
        let with_preset = render_frame_bytes(
            &mut world,
            &device,
            &queue,
            &mut renderer,
            &target_view,
            &target,
            &readback,
        );
        write_png(
            &out_dir.join(format!("sg_sampler_{tag}_preset.png")),
            &with_preset,
            WIDTH,
            HEIGHT,
            true,
        );
        // Восстановление — кадр B сравнивается с A, дальнейшие секции
        // продолжают с чистыми кубами.
        for (slot, (obj_asset, surf_assets)) in targets.iter().zip(saved) {
            let o = &mut world.instances[*slot];
            o.instance.material_asset = obj_asset;
            for (sm, was) in o.instance.surface_mats.values_mut().zip(surf_assets) {
                sm.material_asset = was;
            }
        }
        let baseline = render_frame_bytes(
            &mut world,
            &device,
            &queue,
            &mut renderer,
            &target_view,
            &target,
            &readback,
        );
        write_png(
            &out_dir.join(format!("sg_sampler_{tag}_baseline.png")),
            &baseline,
            WIDTH,
            HEIGHT,
            true,
        );
        let channels = (WIDTH * HEIGHT * 4) as f64;
        let mean = with_preset
            .iter()
            .zip(baseline.iter())
            .map(|(a, b)| (*a as i64 - *b as i64).unsigned_abs() as f64)
            .sum::<f64>()
            / channels;
        log::info!("сэмплер-пресеты: A/B mean={mean:.3} (Point/Repeat vs дефолт)");
        assert!(
            mean > 0.3,
            "пресет не повлиял на кадр (mean={mean}) — вариант с SamplerState не собрался/не применился"
        );
    }
    if std::env::var("GRAPHON_SHADOWS").as_deref() == Ok("0") {
        world.shadows_enabled = false;
    }
    if std::env::var("GRAPHON_DECALS").as_deref() == Ok("0") {
        world.decals.clear();
    }
    if std::env::var("GRAPHON_PARTICLES").as_deref() == Ok("0") {
        world.particles_enabled = false;
    }
    if std::env::var("GRAPHON_GLASS").as_deref() == Ok("0") {
        world.glass_enabled = false;
    }
    if std::env::var("GRAPHON_LIGHTS").as_deref() == Ok("0") {
        world.lights.clear();
    }
    // Диагностика (41c): GRAPHON_GI=0 / GRAPHON_SSR=0 / GRAPHON_FOG=0 —
    // бисекция пост-цепочки в поиске источника чёрных патчей.
    if std::env::var("GRAPHON_GI").as_deref() == Ok("0") {
        world.gi_mode = graphon_app::world::GiMode::Off;
    }
    if std::env::var("GRAPHON_SSR").as_deref() == Ok("0") {
        world.ssr_enabled = false;
    }
    if std::env::var("GRAPHON_FOG").as_deref() == Ok("0") {
        world.fog_enabled = false;
    }
    // Диагностика: GRAPHON_TAA=0 — гасит TAA (поиск источника чёрных патчей).
    if std::env::var("GRAPHON_TAA").as_deref() == Ok("0") {
        world.taa_enabled = false;
    }
    // Диагностика: GRAPHON_SHADOW_DEBUG=1|2|3 — LightBuffer = карта теней.
    if let Ok(level) = std::env::var("GRAPHON_SHADOW_DEBUG") {
        world.shadow_debug = true;
        if let Ok(level) = level.parse::<f32>() {
            world.shadow_debug_level = level;
        }
    }
    // Диагностика: GRAPHON_SG_VIEW=N — debug-вид по индексу DebugView::ALL
    // (Unlit=1 показывает сырой альбедо — проверка записи материалов секций).
    if let Ok(n) = std::env::var("GRAPHON_SG_VIEW") {
        if let Ok(n) = n.parse::<usize>() {
            if let Some(v) = graphon_render::DebugView::ALL.get(n) {
                world.debug_view = *v;
                log::info!("debug-вид {n}");
            }
        }
    }

    // Кадр: 8 прогревочных (TAA/тени на стеди-стейт) + сохраняемый.
    render_frames(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &target_view,
        &target,
        &readback,
    );
    let (tx, rx) = mpsc::channel();
    readback
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            tx.send(result).expect("приёмник жив");
        });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    rx.recv().expect("map callback").expect("map failed");
    let data = readback.slice(..).get_mapped_range().expect("map failed");
    write_png(
        &out_dir.join(format!("sg7_{tag}.png")),
        &data,
        WIDTH,
        HEIGHT,
        true,
    );
    // Кастомные параметры (42a/42b): в Unlit-виде хоть один пиксель обязан
    // нести альбедо графа — режим 1 красный (wipe, в Bgra8-риде R по
    // смещению 2), режим 2 зелёный (mat_g, смещение 1). Провал = фолбэк
    // варианта (дефолтный PBR серый/текстурный — каналы близки).
    let view_unlit = std::env::var("GRAPHON_SG_VIEW").as_deref() == Ok("1");
    if view_unlit && std::env::var("GRAPHON_SG_CUSTOM").is_ok() {
        let mode = std::env::var("GRAPHON_SG_CUSTOM").unwrap_or_default();
        // (канал в Bgra8-риде, имя для лога/ошибки).
        let (channel, what) = match mode.as_str() {
            "1" => (2usize, "красного от wipe"),
            "2" => (1usize, "зелёного от mat_g"),
            _ => (0usize, ""),
        };
        if channel != 0 {
            let best = data
                .chunks_exact(4)
                .map(|px| match channel {
                    2 => px[2] as i32 - px[0].max(px[1]) as i32,
                    _ => px[1] as i32 - px[0].max(px[2]) as i32,
                })
                .max()
                .unwrap_or(0);
            log::info!("кастомные параметры ({mode}): max отрыв канала = {best}");
            // Порог 60: wipe 0.75 даёт отрыв ~128, mat_g 0.6 — ~153; фолбэк
            // на дефолтный PBR давал бы ~0–20 (у демо-сцены есть оранжевые
            // пиксели с отрывом ~64 — порог не должен пробиваться ими).
            assert!(
                best > 60,
                "{what} нет — вариант с кастомными параметрами сфолбэкал"
            );
            // 42c: per-surface значения — GRAPHON_SG_SURFVAL=1 (с SECTIONS=1
            // SURF=1 SOLO=1: в полной сцене плита в центре перекрыта сферой).
            // Половины плиты с wipe 0.9/0.3 дают два разных красных кластера
            // (sRGB R ≈ 243 и ≈ 147).
            if std::env::var("GRAPHON_SG_SURFVAL").as_deref() == Ok("1")
                && std::env::var("GRAPHON_SG_SOLO").as_deref() == Ok("1")
            {
                let mut bright = 0usize;
                let mut dim = 0usize;
                for px in data.chunks_exact(4) {
                    let (b, g, r) = (px[0] as i32, px[1] as i32, px[2] as i32);
                    if r - g.max(b) > 60 {
                        if r > 200 {
                            bright += 1;
                        }
                        if (120..190).contains(&r) {
                            dim += 1;
                        }
                    }
                }
                log::info!("surfaces значения: ярких {bright}, тусклых {dim}");
                assert!(
                    bright > 30 && dim > 30,
                    "двух красных кластеров нет — surface_params не доехали до буфера"
                );
            }
            // 42d: per-instance материальные значения — GRAPHON_SG_MATVAL=1
            // (с CUSTOM=2): дальние кубы с mat_g 0.95/0.1 дают зелёные
            // кластеры яркости ≥240 и ≤120; дефолт 0.6 — зелёный ≈203, мимо
            // обоих бакетов (фон Unlit чёрный, туман в виде не участвует).
            if std::env::var("GRAPHON_SG_MATVAL").as_deref() == Ok("1")
                && std::env::var("GRAPHON_SG_CUSTOM").as_deref() == Ok("2")
            {
                let mut bright = 0usize;
                let mut dim = 0usize;
                for px in data.chunks_exact(4) {
                    let (b, g, r) = (px[0] as i32, px[1] as i32, px[2] as i32);
                    let offset = g - r.max(b);
                    if offset > 60 && g >= 240 {
                        bright += 1;
                    }
                    if offset > 15 && g <= 120 {
                        dim += 1;
                    }
                }
                log::info!("material значения: ярких {bright}, тусклых {dim}");
                assert!(
                    bright > 30 && dim > 30,
                    "двух зелёных кластеров нет — material_params не доехали до буфера"
                );
            }
        }
    }
    // 43: материал-ассет — GRAPHON_SG_MAT=1 (VIEW=1): дальние кубы несут
    // .gmat (маджента/циан, дефолтная PBR-поверхность); в Unlit два
    // цветовых кластера (серые фон/пол мимо обоих фильтров). Вне блока
    // CUSTOM — материал работает без кастомных параметров.
    if view_unlit && std::env::var("GRAPHON_SG_MAT").as_deref() == Ok("1") {
        let mut magenta = 0usize;
        let mut cyan = 0usize;
        for px in data.chunks_exact(4) {
            let (b, g, r) = (px[0] as i32, px[1] as i32, px[2] as i32);
            if r > 200 && b > 200 && g < 100 {
                magenta += 1;
            }
            if g > 200 && b > 200 && r < 100 {
                cyan += 1;
            }
        }
        log::info!("материал-ассет: маджента {magenta}, циан {cyan}");
        assert!(
            magenta > 30 && cyan > 30,
            "кластеров .gmat нет — материал-ассет не доехал до кадра"
        );
    }
    // 44b: карты — GRAPHON_SG_MAT=2 (Final): emissive-карта (зелёная) × 6
    // зажигает дальние кубы — свечение = emissive-слой из material-массива;
    // MR/normal едут data-массивом (b6) — паника валидации уронила бы кадр.
    if std::env::var("GRAPHON_SG_MAT").as_deref() == Ok("2") {
        let mut glow = 0usize;
        for px in data.chunks_exact(4) {
            let (b, g, r) = (px[0] as i32, px[1] as i32, px[2] as i32);
            if g - r.max(b) > 60 && g > 150 {
                glow += 1;
            }
        }
        log::info!("материал-ассет с картами: зелёного свечения {glow}");
        assert!(
            glow > 30,
            "зеленого свечения нет — emissive-карта не доехала (material массив/params3)"
        );
        // Файлы ассетов смока больше не нужны (вместе с .meta от ensure_uid).
        for n in [
            "smoke_alb_m",
            "smoke_alb_c",
            "smoke_mr",
            "smoke_nrm",
            "smoke_emi",
        ] {
            let _ = std::fs::remove_file(format!("assets/textures/{n}.png"));
            let _ = std::fs::remove_file(format!("assets/textures/{n}.png.meta"));
        }
    }
    // Байты базового кадра (встроенный свет) — эталон A/B SG21c.
    let base_frame = data.to_vec();
    drop(data);
    readback.unmap();
    log::info!("кадр: artifacts/sg7_{tag}.png");
    // Исходное освещение демо-сцены: фазы SG21d/21e его меняют и
    // восстанавливают.
    let sun_was = world.sun.intensity;
    let sky_was = world.ambient_sky;
    let ground_was = world.ambient_ground;

    // ── SG21c: A/B — deferred light из свободного графа против встроенного.
    // Кадр импортирует shaders/light.wgsl целиком (кодоген + реестр + BGL);
    // расхождение допустимо в пределах допуска (TAA-джиттер фаз и порядок
    // float-операций кодогена, но не «другая картинка»).
    // GRAPHON_SG_FREELIGHT=0 — пропуск фазы (бисекция: без неё паника
    // отсекает все последующие, в т.ч. SG21e).
    if std::env::var("GRAPHON_SG_FREELIGHT").as_deref() == Ok("0") {
        log::warn!("SG21c: пропуск по GRAPHON_SG_FREELIGHT=0");
    } else {
        // GRAPHON_SG_NOLIGHTS=1 — сцена без точечных огней (бисекция цикла
        // кластеров: солнце+ambient против точечных источников).
        if std::env::var("GRAPHON_SG_NOLIGHTS").as_deref() == Ok("1") {
            world.lights.clear();
        }
        let src = include_str!("../../../../shaders/light.wgsl");
        let (graph, fns) = graphon_render::shader_graph_universal::wgsl_to_free_graph(src, "light")
            .expect("импорт light.wgsl для SG21c");
        // GRAPHON_SG_DUMP=1 — исходник свободного пасса в artifacts/.
        if std::env::var("GRAPHON_SG_DUMP").as_deref() == Ok("1") {
            std::fs::write(
                out_dir.join("free_light_src.wgsl"),
                graphon_render::shader_graph_universal::free_source(&graph, &fns).expect("кодоген"),
            )
            .expect("дамп free light");
        }
        world.free_light = Some(graphon_render::snapshot::FreeGraphSnapshot { graph, fns });
        render_frames(
            &mut world,
            &device,
            &queue,
            &mut renderer,
            &target_view,
            &target,
            &readback,
        );
        let (tx, rx) = mpsc::channel();
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                tx.send(result).expect("приёмник жив");
            });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        rx.recv().expect("map callback").expect("map failed");
        let data = readback.slice(..).get_mapped_range().expect("map failed");
        write_png(
            &out_dir.join(format!("sg7_{tag}_freelight.png")),
            &data,
            WIDTH,
            HEIGHT,
            true,
        );
        let mut max_diff = 0i64;
        let mut sum_diff = 0u64;
        for (a, b) in base_frame.chunks_exact(4).zip(data.chunks_exact(4)) {
            for (x, y) in a.iter().zip(b.iter()) {
                let d = (*x as i64 - *y as i64).abs();
                max_diff = max_diff.max(d);
                sum_diff += d as u64;
            }
        }
        let pixels = (WIDTH * HEIGHT) as u64;
        let mean = sum_diff as f64 / (pixels * 4) as f64;
        log::info!("SG21c A/B: max={max_diff}, mean={mean:.4} (на канал, 0..255)");
        // Калибровка 2026-10-06: идентичные кадры давали max=32, mean=0.68 —
        // фазы A/B сняты на разных кадрах TAA-джиттера (краевой шум ≤32 на
        // границах геометрии). Перекалибровка 2026-11-16: шумовой пол FP-
        // реассоциации кодогена вырос до max≈93/mean≈1.3 (с TAA) и
        // max≈87/mean≈1.5 (GRAPHON_TAA=0) — генерация free light стала
        // давать иную форму модуля (naga по-разному режет FMA), и бисект
        // показал одинаковые значения на 3d480c4 и HEAD: это не семантика,
        // а предел точности двух разных шейдеров. Реальные расхождения
        // (потерянный цикл огней: max=155/mean=16; сломанные тени/AO)
        // пробивают новый допуск с запасом ≥5×.
        assert!(
            max_diff <= 128 && mean <= 3.0,
            "импортированный light.wgsl разошёлся со встроенным светом: max={max_diff}, mean={mean}"
        );
        drop(data);
        readback.unmap();
    }

    // ── SG21d: свободный compute-стек — «плоский AO 0.5» из собственного
    // uniform-буфера, textureStore в chain_out (последний шаг → rt.ssao).
    // Кадр обязан СУЩЕСТВЕННО отличаться от базового (GTAO): иначе стек
    // молча не отработал. Автоэкспозиция гасится — она компенсирует общее
    // затемнение AO, и эффект становится невидим в финальном кадре.
    // Не-чёрный: upload значений собственного uniform дошёл до GPU
    // (уровень 0 дал бы чёрный AO).
    {
        world.post.auto_exposure = 0.0;
        // Сцена = чистый ambient (AO красит именно ambient; при слабом
        // ambient демо-сцены эффект 0.5 тонет в солнечном свете). Исходное
        // освещение восстанавливает фаза SG21e.
        world.sun.intensity = 0.0;
        world.ambient_sky = glam::Vec3::ONE;
        world.ambient_ground = glam::Vec3::ONE;
        world.free_compute.clear();
        render_frames(
            &mut world,
            &device,
            &queue,
            &mut renderer,
            &target_view,
            &target,
            &readback,
        );
        let (tx, rx) = mpsc::channel();
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                tx.send(result).expect("приёмник жив");
            });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        rx.recv().expect("map callback").expect("map failed");
        let manual_base = {
            let m = readback.slice(..).get_mapped_range().expect("map failed");
            m.to_vec()
        };
        readback.unmap();

        // 1b: «боковая цель» — первым шагом (пользовательская storage-текстура,
        // кадр не меняет, но её биндинг обязан собраться: иначе ensure убьёт
        // весь стек и A/B ниже поймает откат на built-in GTAO).
        load_user_storage_demo(&mut world);
        world.load_flat_ao_compute();
        assert!(!world.free_compute.is_empty(), "flat_ao не загрузился");
        render_frames(
            &mut world,
            &device,
            &queue,
            &mut renderer,
            &target_view,
            &target,
            &readback,
        );
        let (tx, rx) = mpsc::channel();
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                tx.send(result).expect("приёмник жив");
            });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        rx.recv().expect("map callback").expect("map failed");
        let data = readback.slice(..).get_mapped_range().expect("map failed");
        write_png(
            &out_dir.join(format!("sg7_{tag}_freecompute.png")),
            &data,
            WIDTH,
            HEIGHT,
            true,
        );
        let mut sum = 0u64;
        let mut brightness = 0u64;
        for (a, b) in manual_base.chunks_exact(4).zip(data.chunks_exact(4)) {
            for (x, y) in a.iter().zip(b.iter()) {
                sum += (*x as i64 - *y as i64).unsigned_abs() as u64;
                brightness += *y as u64;
            }
        }
        let channels = (WIDTH * HEIGHT * 4) as f64;
        let mean = sum as f64 / channels;
        let bright = brightness as f64 / channels;
        log::info!("SG21d A/B: mean={mean:.3}, яркость свободного кадра={bright:.2}");
        // Калибровка 2026-10-06: живой стек с AO 0.5 (сцена=ambient, солнце
        // выключено) давал mean=13; мёртвый — 0.2 (кадр = built-in GTAO).
        // Перекалибровка 2026-11-18: рендер-ядро за 11-16…11-18 (SAO v2,
        // forward_lit v2/shading.wgsl, дефолт нормалей GBuffer1 RG16Oct,
        // ручной sRGB-EOTF) сдвинуло средний выход GTAO ближе к плоскому
        // 0.5 — дельта упала до 7.86 (мёртвый стек по-прежнему 0.2). Порог
        // с запасом 20× к мёртвому значению; реальные отвалы стека
        // (пайплайн не собрался → откат на GTAO) дают ровно 0.2.
        assert!(
            mean > 4.0,
            "свободный compute-стек не повлиял на кадр (mean={mean}) — textureStore/chain не доехали"
        );
        assert!(
            bright > 10.0,
            "свободный compute выдал чёрный AO (яркость {bright}) — собственный uniform не залился"
        );
        drop(data);
        readback.unmap();
        world.free_compute.clear();
    }

    // ── SG21e: свободный граф-материал на объектах. Демо-граф «красная
    // поверхность» (FreeOutput с пинами контракта, дефолты = значения)
    // назначается первым объектам: их пиксели обязаны покраснеть.
    {
        world.sun.intensity = sun_was;
        world.ambient_sky = sky_was;
        world.ambient_ground = ground_was;
        let uid = register_red_surface_demo(&mut world);
        let targets = pick_cube_targets(&world, 4);
        for i in &targets {
            assign_object_shader(&mut world.instances[*i], uid);
        }
        render_frames(
            &mut world,
            &device,
            &queue,
            &mut renderer,
            &target_view,
            &target,
            &readback,
        );
        let (tx, rx) = mpsc::channel();
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                tx.send(result).expect("приёмник жив");
            });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        rx.recv().expect("map callback").expect("map failed");
        let data = readback.slice(..).get_mapped_range().expect("map failed");
        write_png(
            &out_dir.join(format!("sg7_{tag}_freesurface.png")),
            &data,
            WIDTH,
            HEIGHT,
            true,
        );
        // Красные пиксели: R заметно доминирует над G/B.
        let red = data
            .chunks_exact(4)
            .filter(|px| {
                let (b, g, r) = (px[0] as i32, px[1] as i32, px[2] as i32);
                r > 90 && r - g.max(b) > 60
            })
            .count();
        log::info!(
            "SG21e: красных пикселей {red} (назначено объектов: {})",
            targets.len()
        );
        assert!(
            red > 300,
            "свободный surface-граф не покрасил объекты (красных {red}) — вариант не собрался/не применился"
        );
        drop(data);
        readback.unmap();
    }

    // ── Unlit-пресет (SG12): материал new_unlit не зависит от света.
    // A/B: кадр A с светом сцены, кадр B с загашенным солнцем/ambient/огнями
    // — яркость unlit-пикселей обязана стоять на месте, а кадр в целом
    // потемнеть (иначе смена света не состоялась и тест ничего не мерит).
    // Автоэкспозиция гасится здесь (фаза SG21d её раньше гасила — она за гейтом). Магнита Tint — цвет, которого
    // нет в демо-сцене (красное демо SG21e и трава земли магниту не дают).
    {
        world.post.auto_exposure = 0.0;
        let uid = register_unlit_demo(&mut world);
        let targets = pick_cube_targets(&world, 2);
        let saved: Vec<(u64, Vec<(u32, u64)>)> = targets
            .iter()
            .map(|i| {
                let o = &world.instances[*i];
                (
                    o.instance.material.shader,
                    o.instance
                        .surface_mats
                        .iter()
                        .map(|(k, v)| (*k, v.material.shader))
                        .collect(),
                )
            })
            .collect();
        for i in &targets {
            assign_object_shader(&mut world.instances[*i], uid);
        }
        let sun_now = world.sun.intensity;
        let sky_now = world.ambient_sky;
        let ground_now = world.ambient_ground;
        let lights_was = world.lights.clone();

        let lit = render_frame_bytes(
            &mut world,
            &device,
            &queue,
            &mut renderer,
            &target_view,
            &target,
            &readback,
        );
        world.sun.intensity = 0.0;
        world.ambient_sky = glam::Vec3::ZERO;
        world.ambient_ground = glam::Vec3::ZERO;
        world.lights.clear();
        let dark = render_frame_bytes(
            &mut world,
            &device,
            &queue,
            &mut renderer,
            &target_view,
            &target,
            &readback,
        );
        write_png(
            &out_dir.join(format!("sg_unlit_{tag}.png")),
            &dark,
            WIDTH,
            HEIGHT,
            true,
        );

        // Магнитные пиксели (BGRA): R и B доминируют над G — в демо-сцене
        // такой оттенок даёт только unlit-material.
        let magenta = |data: &[u8]| -> (usize, f64, f64) {
            let mut count = 0usize;
            let mut unlit_sum = 0f64;
            let mut rest_sum = 0f64;
            for px in data.chunks_exact(4) {
                let (b, g, r) = (px[0] as i32, px[1] as i32, px[2] as i32);
                let lum = (r + g + b) as f64;
                if r > 90 && b > 90 && r - g > 60 && b - g > 60 {
                    count += 1;
                    unlit_sum += lum;
                } else {
                    rest_sum += lum;
                }
            }
            let n = data.len() as f64 / 4.0;
            (
                count,
                if count > 0 {
                    unlit_sum / (count as f64 * 3.0)
                } else {
                    0.0
                },
                rest_sum / n.max(1.0) / 3.0,
            )
        };
        let (count_lit, lum_lit, rest_lit) = magenta(&lit);
        let (count_dark, lum_dark, rest_dark) = magenta(&dark);
        log::info!(
            "Unlit: пикселей {count_lit}/{count_dark}, яркость unlit {lum_lit:.1}/{lum_dark:.1}, фон {rest_lit:.1}/{rest_dark:.1}"
        );
        assert!(
            count_lit > 200,
            "unlit-материал не покрасил объекты (магнитных {count_lit}) — вариант не собрался/не применился"
        );
        assert!(
            (lum_lit - lum_dark).abs() <= 0.1 * lum_lit,
            "unlit реагирует на свет: яркость {lum_lit:.1} → {lum_dark:.1} — режим custom_lighting=2 не дошёл до light-пасса"
        );
        assert!(
            rest_dark < rest_lit,
            "гашение света не изменило кадр (фон {rest_lit:.1} → {rest_dark:.1}) — тест ничего не мерит"
        );

        for (i, (shader, sms)) in targets.iter().zip(saved) {
            let o = &mut world.instances[*i];
            o.instance.material.shader = shader;
            for (k, s) in sms {
                if let Some(sm) = o.instance.surface_mats.get_mut(&k) {
                    sm.material.shader = s;
                }
            }
        }
        world.sun.intensity = sun_now;
        world.ambient_sky = sky_now;
        world.ambient_ground = ground_now;
        world.lights = lights_was;
    }

    // Превью материал-шара (SG7d): тот же Renderer, мини-конвейер 128².
    // Граф — GRAPHON_SG_PREVIEW (rel), дефолт — demo.gsg; клон запекается
    // как в extract (ConstantTexture → BakedTexture).
    let rel = std::env::var("GRAPHON_SG_PREVIEW")
        .unwrap_or_else(|_| "assets/shader_graphs/demo.gsg".to_string());
    match world.load_shader_graph(&rel) {
        Ok(uid) => {
            let mut graph = world.shader_graphs[&uid].clone();
            let textures = world.textures.clone();
            let textures_data = world.textures_data.clone();
            graphon_render::shader_graph::bake_textures(
                &mut graph,
                &mut |p| textures.id_of(p),
                &mut |p| textures_data.id_of(p),
                &mut |p| world.sg_envs.borrow_mut().ensure(p),
            );
            match renderer.render_material_preview(
                &device,
                &queue,
                uid,
                &graph,
                &world.textures,
                &world.textures_data,
                &mut |p| {
                    // Слой + data-флаг (44b): линейные карты — data-массив.
                    let data = graphon_app::texture_import::is_data_map(p);
                    let layer = if data {
                        world.textures_data.id_of(p)
                    } else {
                        world.textures.id_of(p)
                    }?;
                    Some((layer, data))
                },
                &std::collections::BTreeMap::new(),
                graphon_render::mesh::MeshId::SPHERE,
            ) {
                Some(rgba) => {
                    // Мини-таргет Rgba8UnormSrgb — байты уже RGBA.
                    write_png(
                        &out_dir.join(format!("sg7_preview_{tag}.png")),
                        &rgba,
                        graphon_render::preview::PREVIEW_SIZE,
                        graphon_render::preview::PREVIEW_SIZE,
                        false,
                    );
                    log::info!("превью: artifacts/sg7_preview_{tag}.png (uid {uid})");
                }
                None => panic!("превью материал-шара не отрендерилось"),
            }
        }
        Err(e) => panic!("граф «{rel}»: {e}"),
    }

    // Превью compute-графа (П.2): градиент через FreeStore в chain_out —
    // dispatch в 256², блит в sRGB, readback. GRAPHON_COMPUTE_PREVIEW=0
    // гасит секцию.
    if std::env::var("GRAPHON_COMPUTE_PREVIEW").as_deref() != Ok("0") {
        use graphon_render::shader_graph::{
            SgEdge, SgKind, SgNode, SgNodeKind, SgResource, SgResourceClass,
        };
        let mut g = graphon_render::ShaderGraph::code_shell(SgKind::Free);
        g.name = "preview_gradient".into();
        g.entry = "cs_main".into();
        g.entry_workgroup = [8, 8, 1];
        g.entry_args = vec![graphon_render::shader_graph::SgEntryArg {
            attr: "@builtin(global_invocation_id)".into(),
            name: "gid".into(),
            ty: "vec3<u32>".into(),
        }];
        g.resources = vec![SgResource {
            name: "chain_out".into(),
            class: SgResourceClass::StorageTexture,
            ty: "texture_storage_2d<rgba8unorm, write>".into(),
            group: 1,
            binding: 0,
            min_size: 0,
            values: Vec::new(),
            texture: String::new(),
            imported: false,
        }];
        for (id, kind) in [
            (1, SgNodeKind::PixelCoord),
            (2, SgNodeKind::SplitVec2),
            (3, SgNodeKind::ConstantScalar { value: 256.0 }),
            (4, SgNodeKind::ConstantScalar { value: 256.0 }),
            (5, SgNodeKind::Divide),
            (6, SgNodeKind::Divide),
            (7, SgNodeKind::ConstantScalar { value: 0.5 }),
            (11, SgNodeKind::ConstantScalar { value: 1.0 }),
            (8, SgNodeKind::CombineVec4),
            // textureStore ждёт vec2i-координату — явный Cast.
            (10, SgNodeKind::Cast { ty: "vec2i".into() }),
            (
                9,
                SgNodeKind::FreeStore {
                    path: "chain_out".into(),
                    texture: true,
                },
            ),
        ] {
            g.nodes.push(SgNode::new(id, [0.0, 0.0], kind));
        }
        for (f, fp, t, tp) in [
            (1u64, 0u32, 2u64, 0u32), // пиксель → сплит
            (2, 0, 5, 0),
            (3, 0, 5, 1), // x / 256
            (2, 1, 6, 0),
            (4, 0, 6, 1), // y / 256
            (5, 0, 8, 0),
            (6, 0, 8, 1),
            (7, 0, 8, 2),
            (11, 0, 8, 3), // градиент rgba
            (1, 0, 10, 0),
            (10, 0, 9, 0),
            (8, 0, 9, 1), // textureStore(coord, value)
        ] {
            g.edges.push(SgEdge {
                from_node: f,
                from_port: fp,
                to_node: t,
                to_port: tp,
            });
        }
        match renderer.render_compute_preview(
            &device,
            &queue,
            &g,
            &world.textures,
            &world.textures_data,
        ) {
            Ok(rgba) => {
                let n = graphon_render::compute_preview::COMPUTE_PREVIEW_SIZE;
                write_png(
                    &out_dir.join(format!("sg_compute_preview_{tag}.png")),
                    &rgba,
                    n,
                    n,
                    false,
                );
                // Градиент: пиксель (0,0) почти чёрный, (255,255) — яркий
                // бирюзовый; средняя яркость заметно выше нуля.
                let bright = rgba
                    .chunks_exact(4)
                    .filter(|px| u16::from(px[0]) + u16::from(px[1]) > 90)
                    .count();
                log::info!(
                    "превью compute: artifacts/sg_compute_preview_{tag}.png (ярких пикселей {bright})"
                );
                assert!(bright > 30_000, "превью compute тёмное ({bright})");
            }
            Err(reason) => panic!("превью compute: {reason}"),
        }
    }
}

/// Readback → PNG. `bgra` — свап B/R (таргеты свопчейнного формата);
/// превью рендерится в Rgba8UnormSrgb — там байты уже RGBA.
fn write_png(path: &std::path::Path, bytes: &[u8], w: u32, h: u32, bgra: bool) {
    let mut rgba = bytes.to_vec();
    if bgra {
        for px in rgba.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
    }
    let file = std::fs::File::create(path).expect("создать файл");
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().expect("png header");
    writer.write_image_data(&rgba).expect("png данные");
}
