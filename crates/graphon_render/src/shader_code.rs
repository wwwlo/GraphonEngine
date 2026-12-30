//! Договор рукописных .wgsl-шейдеров (SG16).
//!
//! Рукописный шейдер — ПОЛНЫЙ файл по контракту одного из четырёх классов
//! [`SgKind`] (surface/glass/post/compute): свои `#import`, свои декларации
//! биндов group(0)/group(1), entry-пойнты канонических имён. Прецеденты
//! формы — движковые bloom.wgsl/gtao.wgsl; стартеры-шаблоны — [`STARTER_SURFACE`]
//! и соседние. Проверки здесь ловят ошибки ДО `create_render_pipeline`
//! (wgpu на расхождение с лейаутом паникует): класс по entry-пойнтам,
//! бинды по таблицам `bgl_specs`, выходы фрагмента — таргетам пассов,
//! входы вершинки — vertex-буферам, размер воркгруппы compute.
//! Файлы с маркерами `%SG_BEGIN%` — экспорты шейдер-графа, сюда не входят
//! (их территория — обратный импорт SG14).

use crate::shader_graph::SgKind;
use naga::AddressSpace;

/// Стартер surface-класса (gbuffer-материал, 6 MRT).
pub const STARTER_SURFACE: &str = include_str!("../../../shaders/starter_surface.wgsl");
/// Стартер glass-класса (forward-прозрачный, color replace).
pub const STARTER_GLASS: &str = include_str!("../../../shaders/starter_glass.wgsl");
/// Стартер post-класса (fullscreen-пасс цепочки пост-стека).
pub const STARTER_POST: &str = include_str!("../../../shaders/starter_post.wgsl");
/// Стартер compute-класса (пасс полного экрана стека сцены).
pub const STARTER_COMPUTE: &str = include_str!("../../../shaders/starter_compute.wgsl");
/// Стартер MaterialPass-класса (v1: geometry-only, один color target, без reads).
pub const STARTER_MATERIAL_PASS: &str = include_str!("../../../shaders/starter_material_pass.wgsl");

/// Стартер под класс (создание ассета в браузере, SG16c).
pub fn starter(kind: SgKind) -> &'static str {
    match kind {
        SgKind::Surface => STARTER_SURFACE,
        SgKind::MaterialPass => STARTER_MATERIAL_PASS,
        SgKind::Glass => STARTER_GLASS,
        SgKind::Post => STARTER_POST,
        // Sky-стартера нет: небо — узловой граф (.gsg), рукописный класс
        // распознаётся по fs_sky_graph, но из браузера не создаётся.
        SgKind::Sky => unreachable!("starter(Sky): рукописного стартера неба нет"),
        SgKind::Compute => STARTER_COMPUTE,
        // Функция (SG19) рукописного стартера не имеет: .gsf — узловой граф.
        SgKind::Function => unreachable!("starter(Function): у функции нет рукописного шаблона"),
        // Свободный граф (SG20a) тоже: исходник — произвольный .wgsl,
        // стартера не требуется.
        SgKind::Free => unreachable!("starter(Free): у свободного графа нет рукописного шаблона"),
        SgKind::Particle => {
            unreachable!("starter(Particle): рукописный particle-класс не поддержан")
        }
        SgKind::Volume | SgKind::Decal => {
            unreachable!("starter(Volume/Decal): хост только узловой .gsg")
        }
    }
}

// ─── Проверка целого файла ────────────────────────────────────────────────

/// Полная проверка рукописного шейдера: форма (не экспорт графа), синтаксис
/// и типы (naga), класс по entry-пойнтам, конформность биндов и I/O. Возвращает
/// класс — единственное, что рантайму нужно знать поверх текста.
pub fn validate_shader_code(source: &str) -> Result<SgKind, String> {
    check_not_template(source)?;
    let module = parse_and_validate(source)?;
    let kind = detect_kind(&module)?;
    check_bindings(&module, kind)?;
    check_entry_io(&module, kind)?;
    Ok(kind)
}

/// Раскрыть `#import`, распарсить и провалидировать naga — общая ступень
/// [`crate::shader_graph::validate_wgsl`] и проверок этого модуля. Не-паникующий
/// импорт: неизвестный модуль в рукописном шейдере — ошибка, не crash.
pub fn parse_and_validate(source: &str) -> Result<naga::Module, String> {
    let resolved = crate::resources::try_resolve_imports(source)?;
    let module =
        naga::front::wgsl::parse_str(&resolved).map_err(|e| e.emit_to_string(&resolved))?;
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .map_err(|e| format!("{e:?}"))?;
    Ok(module)
}

/// Экспорт шейдер-графа (SG14) в raw не принимаем: это territory обратного
/// импорта, а неявная компиляция шаблона как статического шейдера путает
/// две модели (правка .gsg перестала бы влиять на назначенный материал).
fn check_not_template(source: &str) -> Result<(), String> {
    let templated = source.contains(crate::shader_graph::SG_BEGIN)
        || source.contains(crate::shader_graph::SG_END);
    if templated {
        return Err(
            "файл содержит маркеры //%SG_BEGIN%///%SG_END% — это экспорт шейдер-графа; \
             используйте действие «Импорт как граф»"
                .into(),
        );
    }
    Ok(())
}

// ─── Класс по entry-пойнтам ───────────────────────────────────────────────

/// Канонические entry-пойнты класса: (имя, стадия). vs_fullscreen приходит
/// из common.wgsl, поэтому у Post только фрагмент.
fn required_entries(kind: SgKind) -> &'static [(&'static str, naga::ShaderStage)] {
    use naga::ShaderStage::{Compute, Fragment, Vertex};
    match kind {
        SgKind::Surface => &[
            ("fs_gbuffer", Fragment),
            ("vs_mesh", Vertex),
            ("vs_mesh_skinned", Vertex),
        ],
        SgKind::MaterialPass => &[
            ("fs_material_pass", Fragment),
            ("vs_mesh", Vertex),
            ("vs_mesh_skinned", Vertex),
        ],
        SgKind::Glass => &[("fs_glass", Fragment), ("vs_glass", Vertex)],
        SgKind::Post => &[("fs_post", Fragment)],
        SgKind::Sky => &[("fs_sky_graph", Fragment)],
        SgKind::Compute => &[("cs_main", Compute)],
        SgKind::Function => &[], // .gsf — не рукописный шейдер, проверки нет
        SgKind::Free => &[],     // свободный граф (SG20a) — свои entry, проверок нет
        SgKind::Particle => &[], // particle host — только узловой .gsg
        SgKind::Volume | SgKind::Decal => &[], // volume/decal hosts — только узловые .gsg
    }
}

/// Класс шейдера — по набору entry-пойнттов: у каждого класса свой список
/// обязательных entry (смещение против опечатки: «почти surface» не класс).
fn detect_kind(module: &naga::Module) -> Result<SgKind, String> {
    let present: Vec<(&str, naga::ShaderStage)> = module
        .entry_points
        .iter()
        .map(|ep| (ep.name.as_str(), ep.stage))
        .collect();
    for kind in [
        SgKind::Surface,
        SgKind::MaterialPass,
        SgKind::Glass,
        SgKind::Post,
        SgKind::Sky,
        SgKind::Compute,
    ] {
        if required_entries(kind)
            .iter()
            .all(|(name, stage)| present.contains(&(*name, *stage)))
        {
            return Ok(kind);
        }
    }
    let missing: Vec<String> = [
        SgKind::Surface,
        SgKind::Glass,
        SgKind::Post,
        SgKind::Sky,
        SgKind::Compute,
    ]
    .iter()
    .map(|kind| {
        let absent: Vec<&str> = required_entries(*kind)
            .iter()
            .filter(|(name, stage)| !present.contains(&(*name, *stage)))
            .map(|(name, _)| *name)
            .collect();
        format!("{kind:?}: {}", absent.join(", "))
    })
    .collect();
    Err(format!(
        "класс шейдера не опознан — не хватает entry-пойнтов: {}",
        missing.join("; ")
    ))
}

// ─── Конформность биндов лейаутам ─────────────────────────────────────────

/// Класс ресурса, который ждёт лейаут от декларации в шейдере.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Slot {
    /// `var<uniform>`; у некоторых биндов лейаут требует минимум байт.
    Uniform(Option<u64>),
    /// `var<storage, read>`.
    StorageRead,
    Sampler,
    Tex2d,
    Tex2dArray,
    TexCubeArray,
    TexDepth,
    /// `texture_storage_2d<rgba8unorm, write>` (chain_out compute-класса).
    StorageTexWrite,
}

impl Slot {
    fn name(self) -> &'static str {
        match self {
            Slot::Uniform(_) => "var<uniform>",
            Slot::StorageRead => "var<storage, read>",
            Slot::Sampler => "sampler",
            Slot::Tex2d => "texture_2d<f32>",
            Slot::Tex2dArray => "texture_2d_array<f32>",
            Slot::TexCubeArray => "texture_cube_array<f32>",
            Slot::TexDepth => "texture_depth_2d",
            Slot::StorageTexWrite => "texture_storage_2d<rgba8unorm, write>",
        }
    }
}

/// Группа 0 — `bgl_frame` (surface/glass/post) или `bgl_frame_compute`
/// (compute); группа 1 — свой BGL класса. Таблицы зеркалят bgl_specs.rs;
/// тест `starter_binds_match_bgl_specs` страхует рассинхрон.
fn expected_binds(kind: SgKind) -> Vec<(u32, u32, Slot)> {
    let frame = |f0_vis: bool| -> Vec<(u32, u32, Slot)> {
        // compute-вариант bgl_frame_compute: без битмасок света и материала.
        if f0_vis {
            vec![
                (
                    0,
                    0,
                    Slot::Uniform(Some(crate::resources::FRAME_UNIFORM_SIZE)),
                ),
                (
                    0,
                    1,
                    Slot::Uniform(Some(crate::resources::LIGHTS_UNIFORM_SIZE)),
                ),
                (0, 2, Slot::StorageRead),
                (0, 3, Slot::Tex2dArray),
                (0, 4, Slot::Sampler),
                (
                    0,
                    5,
                    Slot::Uniform(Some(crate::resources::POST_PARAMS_SIZE)),
                ),
                // Data-массив карт (44b): normal/MR, bgl_frame b6.
                (0, 6, Slot::Tex2dArray),
                // Сэмплер ClampToEdge (SG26e): bgl_frame b7.
                (0, 7, Slot::Sampler),
            ]
        } else {
            vec![
                (
                    0,
                    0,
                    Slot::Uniform(Some(crate::resources::FRAME_UNIFORM_SIZE)),
                ),
                (
                    0,
                    1,
                    Slot::Uniform(Some(crate::resources::LIGHTS_UNIFORM_SIZE)),
                ),
                (
                    0,
                    5,
                    Slot::Uniform(Some(crate::resources::POST_PARAMS_SIZE)),
                ),
            ]
        }
    };
    let params = Slot::Uniform(Some(crate::shader_graph::SG_PARAMS_PAGE_FLOATS as u64 * 4));
    let mut all = frame(kind != SgKind::Compute);
    // Glass traces environment misses through sky_selected.wgsl.
    if kind == SgKind::Glass {
        all.push((
            0,
            crate::resources::CELESTIAL_BINDING,
            Slot::Uniform(Some(crate::resources::CELESTIAL_BYTES)),
        ));
    }
    let group1 = match kind {
        // bgl_geometry_sg. MaterialPass читает собственные цели из group(2);
        // layout-специфичная проверка — validate_material_pass_code.
        SgKind::Surface | SgKind::MaterialPass => vec![
            (1, 0, Slot::StorageRead),
            (1, 1, Slot::StorageRead),
            (1, 2, Slot::StorageRead),
            (1, 3, params),
            (
                1,
                4,
                Slot::Uniform(Some(crate::resources::PLANAR_TABLE_BYTES)),
            ),
            (1, 5, Slot::Tex2dArray),
            (1, 6, Slot::TexDepth),
            (1, 7, Slot::Sampler),
            // Атлас теней точечных (38d) — нода point-shadow-atten.
            (1, 24, Slot::TexDepth),
            // Палитра прошлого кадра — скелетный velocity в vs_mesh_skinned.
            (1, 25, Slot::StorageRead),
            // Ручной indirect: APV table/SH и reflection cube-array/params.
            (
                1,
                26,
                Slot::Uniform(Some(crate::probe::PROBE_TABLE_BYTES as u64)),
            ),
            (1, 27, Slot::StorageRead),
            (1, 28, Slot::TexCubeArray),
            (
                1,
                29,
                Slot::Uniform(Some(crate::snapshot::MAX_REFLECTION_PROBES as u64 * 112)),
            ),
            // Mesh blend (depth fade): копия prepass-глубины — группа 2
            // (bgl_fade) у surface gbuffer-пайплайнов; шаблон mesh.wgsl
            // объявляет её всегда (fs_gbuffer сэмплирует).
            (2, 0, Slot::TexDepth),
        ],
        // bgl_glass_sg (gi_applied на b6 общий с bgl_glass — Этап 4
        // плана отражений: отражённая проба шаблона читает его всегда;
        // planar на b7/b8 — Этап 9 доработки: нода «Планарное отражение»
        // разрешена в glass-графах, вода)
        SgKind::Glass => vec![
            (1, 0, Slot::StorageRead),
            (1, 1, Slot::StorageRead),
            (1, 2, Slot::Tex2d),
            (1, 3, Slot::TexDepth),
            (1, 4, Slot::Sampler),
            (1, 5, params),
            (1, 6, Slot::Tex2d),
            (
                1,
                7,
                Slot::Uniform(Some(crate::resources::PLANAR_TABLE_BYTES)),
            ),
            (1, 8, Slot::Tex2dArray),
            (1, 82, Slot::Tex2d),
            (1, 83, Slot::Sampler),
        ],
        // bgl_sg_post (sky-бейк делит лейаут с пост-графами)
        SgKind::Post | SgKind::Sky => vec![
            (1, 0, Slot::Tex2d),
            (1, 1, Slot::TexDepth),
            (1, 2, Slot::Sampler),
            (1, 3, Slot::Tex2dArray),
            (1, 4, params),
            // Линейный data-массив (44b): ParamTexture по знаку слоя.
            (1, 5, Slot::Tex2dArray),
            (1, 6, Slot::Tex2d), // reconstructed dither coverage
        ],
        // bgl_sg_compute
        SgKind::Compute => vec![
            (1, 0, Slot::TexDepth),
            (1, 1, Slot::Tex2d),
            (1, 2, Slot::Tex2d),
            (1, 3, Slot::Tex2d),
            (1, 4, Slot::StorageTexWrite),
            (1, 5, params),
        ],
        // .gsf (SG19) не проверяется как рукописный шейдер.
        SgKind::Function => vec![],
        // Свободный граф (SG20a): ресурсы — собственная таблица графа.
        SgKind::Free => vec![],
        // Рукописный particle host не поддержан.
        SgKind::Particle => vec![],
        SgKind::Volume | SgKind::Decal => vec![],
    };
    all.extend(group1);
    all
}

/// Каждая декларация бинда обязана лечь в слот лейаута своего класса с тем же
/// классом ресурса (и размером — для uniform): иначе wgpu паникует на
/// `create_render_pipeline`. Лишние слоты лейаута (не объявленные шейдером)
/// допустимы — naga требует покрытия, не 1:1.
fn check_bindings(module: &naga::Module, kind: SgKind) -> Result<(), String> {
    let table = expected_binds(kind);
    for (_h, gv) in module.global_variables.iter() {
        let Some(bind) = gv.binding else { continue };
        let Some(&(_, _, expected)) = table
            .iter()
            .find(|(g, b, _)| *g == bind.group && *b == bind.binding)
        else {
            return Err(format!(
                "бинд @group({})@binding({}) не входит в лейауты класса {:?} \
                 (см. слоты стартера)",
                bind.group, bind.binding, kind
            ));
        };
        let declared = classify_global(module, gv).ok_or_else(|| {
            format!(
                "@group({})@binding({}): тип «{}» не является ресурсом лейаутов движка",
                bind.group,
                bind.binding,
                gv.name.as_deref().unwrap_or("?")
            )
        })?;
        // Uniform — один класс независимо от min-размера (он в expected, а не
        // в декларации); остальные сравниваем напрямую.
        let class_matches = match (declared, expected) {
            (Slot::Uniform(_), Slot::Uniform(_)) => true,
            (declared, expected) => declared == expected,
        };
        if !class_matches {
            return Err(format!(
                "@group({})@binding({}): ожидался {}, объявлен {}",
                bind.group,
                bind.binding,
                expected.name(),
                declared.name()
            ));
        }
        if let Slot::Uniform(Some(min)) = expected {
            let size = uniform_size(module, gv.ty);
            if size > 0 && u64::from(size) < min {
                return Err(format!(
                    "@group({})@binding({}): буфер {} байт, лейауту нужно ≥ {min}",
                    bind.group, bind.binding, size
                ));
            }
        }
    }
    Ok(())
}

/// Класс ресурса по IR: address space + тип.
fn classify_global(module: &naga::Module, gv: &naga::GlobalVariable) -> Option<Slot> {
    match gv.space {
        AddressSpace::Uniform => Some(Slot::Uniform(None)),
        AddressSpace::Storage { access } if access == naga::StorageAccess::LOAD => {
            Some(Slot::StorageRead)
        }
        AddressSpace::Handle => match &module.types[gv.ty].inner {
            naga::TypeInner::Sampler { comparison: false } => Some(Slot::Sampler),
            naga::TypeInner::Image {
                dim,
                arrayed,
                class,
            } => match (dim, class) {
                (
                    naga::ImageDimension::D2,
                    naga::ImageClass::Sampled {
                        kind: naga::ScalarKind::Float,
                        multi: false,
                    },
                ) => Some(if *arrayed {
                    Slot::Tex2dArray
                } else {
                    Slot::Tex2d
                }),
                (
                    naga::ImageDimension::Cube,
                    naga::ImageClass::Sampled {
                        kind: naga::ScalarKind::Float,
                        multi: false,
                    },
                ) if *arrayed => Some(Slot::TexCubeArray),
                (naga::ImageDimension::D2, naga::ImageClass::Depth { multi: false }) => {
                    Some(Slot::TexDepth)
                }
                (
                    naga::ImageDimension::D2,
                    naga::ImageClass::Storage {
                        format: naga::StorageFormat::Rgba8Unorm,
                        access: naga::StorageAccess::STORE,
                    },
                ) => Some(Slot::StorageTexWrite),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    }
}

/// Размер uniform-типа в байтах (0 — не скаляр/вектор/структура).
fn uniform_size(module: &naga::Module, ty: naga::Handle<naga::Type>) -> u32 {
    match &module.types[ty].inner {
        naga::TypeInner::Struct { span, .. } => *span,
        naga::TypeInner::Scalar(scalar) => u32::from(scalar.width) / 8,
        naga::TypeInner::Vector { size, scalar } => {
            u32::from(scalar.width) / 8 * (*size as u32 + 1)
        }
        _ => 0,
    }
}

// ─── I/O entry-пойнтов против таргетов пассов ────────────────────────────

/// Ожидаемый вход вершинки: (location, «vecNf»/«vecNu») — подмножество
/// допустимого (скин-вход может не читать часть локаций; loc3 — тангент
/// SG18a, w знака битангента (MikkTSpace); скин-данные на 4/5; loc6 — цвет
/// вершины П4).
const MESH_VERTEX_INPUT: &[(u32, Scalar)] = &[
    (0, Scalar::Vec3F),
    (1, Scalar::Vec3F),
    (2, Scalar::Vec2F),
    (3, Scalar::Vec4F),
    (6, Scalar::Vec4F),
];
const SKIN_VERTEX_INPUT: &[(u32, Scalar)] = &[
    (0, Scalar::Vec3F),
    (1, Scalar::Vec3F),
    (2, Scalar::Vec2F),
    (3, Scalar::Vec4F),
    (4, Scalar::Vec4U),
    (5, Scalar::Vec4F),
    (6, Scalar::Vec4F),
];

/// Элементарный тип I/O-поля.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Scalar {
    Vec2F,
    Vec3F,
    Vec4F,
    Vec4U,
}

impl Scalar {
    fn name(self) -> &'static str {
        match self {
            Scalar::Vec2F => "vec2f",
            Scalar::Vec3F => "vec3f",
            Scalar::Vec4F => "vec4f",
            Scalar::Vec4U => "vec4u",
        }
    }
}

fn scalar_of(module: &naga::Module, ty: naga::Handle<naga::Type>) -> Option<Scalar> {
    let f32x = naga::Scalar {
        kind: naga::ScalarKind::Float,
        width: 4,
    };
    match &module.types[ty].inner {
        naga::TypeInner::Vector { size, scalar } if *scalar == f32x => match size {
            naga::VectorSize::Bi => Some(Scalar::Vec2F),
            naga::VectorSize::Tri => Some(Scalar::Vec3F),
            naga::VectorSize::Quad => Some(Scalar::Vec4F),
        },
        naga::TypeInner::Vector {
            size: naga::VectorSize::Quad,
            scalar:
                naga::Scalar {
                    kind: naga::ScalarKind::Uint,
                    width: 4,
                },
        } => Some(Scalar::Vec4U),
        _ => None,
    }
}

/// (location, тип) полей ввода/вывода entry: прямые биндинги аргументов/результата
/// либо поля структуры.
fn io_fields(
    module: &naga::Module,
    fields: impl Iterator<Item = (naga::Handle<naga::Type>, Option<naga::Binding>)>,
) -> Vec<(u32, Scalar)> {
    let mut out = Vec::new();
    for (ty, binding) in fields {
        match binding {
            Some(naga::Binding::Location { location, .. }) => {
                if let Some(s) = scalar_of(module, ty) {
                    out.push((location, s));
                }
            }
            _ => {
                if let naga::TypeInner::Struct { members, .. } = &module.types[ty].inner {
                    for member in members {
                        if let Some(naga::Binding::Location { location, .. }) = member.binding {
                            if let Some(s) = scalar_of(module, member.ty) {
                                out.push((location, s));
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

fn entry_by_name<'m>(module: &'m naga::Module, name: &str) -> Option<&'m naga::EntryPoint> {
    module.entry_points.iter().find(|ep| ep.name == name)
}

/// Вход вершинки — подмножество допустимых location'ов с точными типами
/// (vertex-буферы фиксированы: vertex_layout()/skin_layout()).
fn check_vertex_input(
    module: &naga::Module,
    ep: &naga::EntryPoint,
    allowed: &[(u32, Scalar)],
) -> Result<(), String> {
    let actual = io_fields(
        module,
        ep.function
            .arguments
            .iter()
            .map(|a| (a.ty, a.binding.clone())),
    );
    for (location, scalar) in actual {
        let Some(&(_, expected)) = allowed.iter().find(|(l, _)| *l == location) else {
            return Err(format!(
                "{}: вход @location({location}) вне vertex-раскладки",
                ep.name
            ));
        };
        if scalar != expected {
            return Err(format!(
                "{}: вход @location({location}) — ожидался {}, объявлен {}",
                ep.name,
                expected.name(),
                scalar.name()
            ));
        }
    }
    Ok(())
}

/// Выход фрагмента — точное соответствие таргетам пасса (MRT surface —
/// 6 location'ов, у стекла/поста один).
fn check_fragment_output(
    module: &naga::Module,
    ep: &naga::EntryPoint,
    expected: &[(u32, Scalar)],
) -> Result<(), String> {
    let Some(result) = &ep.function.result else {
        return Err(format!("{}: фрагмент обязан вернуть цвет", ep.name));
    };
    let actual = io_fields(module, std::iter::once((result.ty, result.binding.clone())));
    for (location, expected_scalar) in expected {
        match actual.iter().find(|(l, _)| l == location) {
            Some((_, s)) if s == expected_scalar => {}
            Some((_, s)) => {
                return Err(format!(
                    "{}: выход @location({location}) — ожидался {}, объявлен {}",
                    ep.name,
                    expected_scalar.name(),
                    s.name()
                ));
            }
            None => {
                return Err(format!("{}: нет выхода @location({location})", ep.name));
            }
        }
    }
    for (location, _) in &actual {
        if !expected.iter().any(|(l, _)| l == location) {
            return Err(format!(
                "{}: лишний выход @location({location}) — таргета пасса нет",
                ep.name
            ));
        }
    }
    Ok(())
}

/// I/O договор класса: входы вершинки в vertex-буфера, выходы фрагмента в
/// таргеты, воркгруппа compute — (8, 8, 1) (зафиксирована диспетчем стека).
fn check_entry_io(module: &naga::Module, kind: SgKind) -> Result<(), String> {
    const GBUFFER_TARGETS: [(u32, Scalar); 6] = [
        (0, Scalar::Vec4F),
        (1, Scalar::Vec4F),
        (2, Scalar::Vec4F),
        (3, Scalar::Vec4F),
        (4, Scalar::Vec4F),
        (5, Scalar::Vec4U),
    ];
    match kind {
        SgKind::Surface => {
            check_vertex_input(
                module,
                entry_by_name(module, "vs_mesh").expect("detect"),
                MESH_VERTEX_INPUT,
            )?;
            check_vertex_input(
                module,
                entry_by_name(module, "vs_mesh_skinned").expect("detect"),
                SKIN_VERTEX_INPUT,
            )?;
            let entry = entry_by_name(module, "fs_gbuffer").expect("detect");
            let mut targets = GBUFFER_TARGETS.to_vec();
            if let Some(result) = &entry.function.result {
                if io_fields(module, std::iter::once((result.ty, result.binding.clone())))
                    .iter()
                    .any(|(location, _)| *location == 6)
                {
                    targets.push((6, Scalar::Vec4U));
                }
            }
            check_fragment_output(module, entry, &targets)
        }
        SgKind::MaterialPass => {
            check_vertex_input(
                module,
                entry_by_name(module, "vs_mesh").expect("detect"),
                MESH_VERTEX_INPUT,
            )?;
            check_vertex_input(
                module,
                entry_by_name(module, "vs_mesh_skinned").expect("detect"),
                SKIN_VERTEX_INPUT,
            )?;
            // Выходы зависят от pass-layout; базовая проверка без layout
            // принимает один vec4 (превью/синтетический пасс).
            check_fragment_output(
                module,
                entry_by_name(module, "fs_material_pass").expect("detect"),
                &[(0, Scalar::Vec4F)],
            )
        }
        SgKind::Glass => {
            check_vertex_input(
                module,
                entry_by_name(module, "vs_glass").expect("detect"),
                MESH_VERTEX_INPUT,
            )?;
            check_fragment_output(
                module,
                entry_by_name(module, "fs_glass").expect("detect"),
                &[(0, Scalar::Vec4F)],
            )
        }
        SgKind::Post => check_fragment_output(
            module,
            entry_by_name(module, "fs_post").expect("detect"),
            &[(0, Scalar::Vec4F)],
        ),
        SgKind::Sky => check_fragment_output(
            module,
            entry_by_name(module, "fs_sky_graph").expect("detect"),
            &[(0, Scalar::Vec4F)],
        ),
        SgKind::Compute => {
            let ep = entry_by_name(module, "cs_main").expect("detect");
            if ep.workgroup_size != [8, 8, 1] {
                return Err(format!(
                    "cs_main: воркгруппа {:?} — движок диспетчит (8, 8, 1), менять нельзя",
                    ep.workgroup_size
                ));
            }
            Ok(())
        }
        // .gsf (SG19) рукописной проверке не подлежит.
        SgKind::Function => Ok(()),
        // Свободный граф (SG20a) — свои entry/ресурсы, не проверяется.
        SgKind::Free => Ok(()),
        SgKind::Particle => Ok(()),
        SgKind::Volume | SgKind::Decal => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Стартеры — эталоны договора: валидны и опознаются своим классом.
    #[test]
    fn starters_validate_to_their_kind() {
        assert_eq!(validate_shader_code(STARTER_SURFACE), Ok(SgKind::Surface));
        assert_eq!(validate_shader_code(STARTER_GLASS), Ok(SgKind::Glass));
        assert_eq!(validate_shader_code(STARTER_POST), Ok(SgKind::Post));
        assert_eq!(validate_shader_code(STARTER_COMPUTE), Ok(SgKind::Compute));
        assert_eq!(
            validate_shader_code(STARTER_MATERIAL_PASS),
            Ok(SgKind::MaterialPass)
        );
        assert_eq!(starter(SgKind::Glass), STARTER_GLASS);
    }

    /// Движковые шаблоны — эталоны настоящих BGL: их декларации и I/O обязаны
    /// проходить проверки договора (рассинхрон таблицы с лейаутом = битые
    /// raw-материалы). Маркеры им разрешены — проверяется только I/O-ступень.
    #[test]
    fn engine_templates_conform_to_contract() {
        for (kind, src) in [
            (SgKind::Surface, crate::shader_graph::MESH_WGSL),
            (SgKind::Glass, crate::shader_graph::GLASS_WGSL),
            (SgKind::Post, crate::shader_graph::POST_WGSL),
            (SgKind::Compute, crate::shader_graph::COMPUTE_WGSL),
        ] {
            let module = parse_and_validate(src)
                .unwrap_or_else(|e| panic!("{kind:?}: шаблон не парсится: {e}"));
            check_bindings(&module, kind)
                .unwrap_or_else(|e| panic!("{kind:?}: бинды шаблона: {e}"));
            check_entry_io(&module, kind).unwrap_or_else(|e| panic!("{kind:?}: I/O шаблона: {e}"));
        }
    }

    /// Экспорт шейдер-графа (шаблонная форма) в raw не принимается.
    #[test]
    fn template_export_is_rejected() {
        let err = validate_shader_code(crate::shader_graph::MESH_WGSL).unwrap_err();
        assert!(err.contains("Импорт как граф"), "{err}");
    }

    /// Не хватает entry — класс не опознан, ошибка называет недостающее.
    #[test]
    fn missing_entry_is_named() {
        let without_skin = STARTER_SURFACE.replace(
            "@vertex\nfn vs_mesh_skinned(in: VsIn, @builtin(instance_index) ii: u32) -> VsOutGBuffer {\n    return vertex_gbuffer(in, ii);\n}\n",
            "",
        );
        let err = validate_shader_code(&without_skin).unwrap_err();
        assert!(err.contains("vs_mesh_skinned"), "{err}");
    }

    /// Чужой класс бинда (световые битмаски как uniform) — ошибка с ожидаемым
    /// классом. Бинд неиспользуемый: naga-ошибки типов не мешают проверке.
    #[test]
    fn wrong_bind_class_is_reported() {
        let broken = STARTER_SURFACE.replace(
            "@group(0) @binding(4) var material_sampler: sampler;",
            "@group(0) @binding(4) var material_sampler: sampler;\nstruct LightMasks { data: array<vec4u, 4> }\n@group(0) @binding(2) var<uniform> light_masks: LightMasks;",
        );
        let err = validate_shader_code(&broken).unwrap_err();
        assert!(
            err.contains("@group(0)@binding(2)") && err.contains("var<storage, read>"),
            "{err}"
        );
    }

    /// Бинд вне лейаутов класса — ловим сами (wgpu на этом паникует).
    #[test]
    fn bind_outside_layout_is_reported() {
        let broken = STARTER_POST.replace(
            "@group(1) @binding(0) var scene_color: texture_2d<f32>;",
            "@group(1) @binding(9) var scene_color: texture_2d<f32>;",
        );
        let err = validate_shader_code(&broken).unwrap_err();
        assert!(err.contains("@group(1)@binding(9)"), "{err}");
    }

    /// Uniform меньше min_binding_size лейаута — не доходит до wgpu.
    #[test]
    fn undersized_uniform_is_reported() {
        let broken = STARTER_POST.replace(
            "@group(1) @binding(0) var scene_color: texture_2d<f32>;",
            "struct SmallParams { x: f32 }\n@group(1) @binding(4) var<uniform> sg_params: SmallParams;\n@group(1) @binding(0) var scene_color: texture_2d<f32>;",
        );
        let err = validate_shader_code(&broken).unwrap_err();
        assert!(err.contains("лейауту нужно"), "{err}");
    }

    /// Выход фрагмента обязан точно лечь в таргеты пасса (MRT surface).
    #[test]
    fn wrong_fragment_output_is_reported() {
        let broken = STARTER_SURFACE
            .replace(
                "    @location(2) gbuffer1: vec4f,   // нормаль(view, кодировка по режиму) + rough",
                "    @location(2) gbuffer1: vec3f,   // нормаль(view, кодировка по режиму) + rough",
            )
            .replace(
                "out.gbuffer1 = pack_gbuffer1(n_view, rough, in.pos.xy);",
                "out.gbuffer1 = vec3f(0.5);",
            );
        let err = validate_shader_code(&broken).unwrap_err();
        assert!(err.contains("@location(2)"), "{err}");
    }

    /// Воркгруппа compute зафиксирована диспетчем (8, 8, 1).
    #[test]
    fn wrong_workgroup_size_is_reported() {
        let broken =
            STARTER_COMPUTE.replace("@workgroup_size(8, 8, 1)", "@workgroup_size(4, 4, 1)");
        let err = validate_shader_code(&broken).unwrap_err();
        assert!(err.contains("воркгруппа"), "{err}");
    }

    /// Движковый пасс (bloom/composite и т.п.) — не материал: свой entry,
    /// свой набор биндов — класс не опознан.
    #[test]
    fn engine_pass_is_not_a_material() {
        assert!(validate_shader_code(include_str!("../../../shaders/composite.wgsl")).is_err());
    }

    /// Примеры архитектуры (assets/shader_graphs/examples) — рабочие эталоны:
    /// каждый валиден и класс в имени файла совпадает с опознанным. Падение
    /// теста = сломан договор рукописных шейдеров или сам пример.
    #[test]
    fn repo_examples_validate() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .join("assets/shader_graphs/examples");
        let read =
            std::fs::read_dir(&root).unwrap_or_else(|e| panic!("нет {}: {e}", root.display()));
        let mut checked = 0;
        for entry in read.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("wgsl") {
                continue;
            }
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            let expected = if name.contains("_surface") {
                SgKind::Surface
            } else if name.contains("_glass") {
                SgKind::Glass
            } else if name.contains("_post") {
                SgKind::Post
            } else if name.contains("_compute") {
                SgKind::Compute
            } else {
                panic!("{name}: класс не закодирован в имени файла");
            };
            let src = std::fs::read_to_string(&path).unwrap();
            let kind = validate_shader_code(&src).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(kind, expected, "{name}: класс не совпал");
            checked += 1;
        }
        assert!(checked >= 4, "примеров стало меньше: {checked}");
    }

    /// Неизвестный #import — ошибка валидации, а не паника (пользовательские
    /// файлы читаются вотчером/загрузкой сцены — падать нельзя).
    #[test]
    fn unknown_import_is_an_error_not_panic() {
        let broken = STARTER_POST.replace("#import \"common.wgsl\"", "#import \"my_helpers.wgsl\"");
        let err = validate_shader_code(&broken).unwrap_err();
        assert!(err.contains("my_helpers"), "{err}");
    }
}
