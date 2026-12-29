//! Палитра нод шейдер-графа: колонка «Ноды» с поиском и добавлением на
//! холст (аналог Palette в UE Material Editor). Источник списка —
//! [`spawnable_categories`]: им же пользуется ПКМ-меню холста, так что
//! палитра и меню не разъезжаются.

use graphon_render::shader_graph::{self, SgFnPin, SgKind, SgNode, SgNodeKind};

use crate::sg_blackboard::{param_node_kind, DragStageNode};
use crate::shader_graph_panel::PanelState;
use crate::world::World;

pub const PALETTE_WIDTH: f32 = 190.0;

/// Нода легальна классу графа (SG15/SG18b/SG24b): compute-шаблон не биндит
/// фрагментные ресурсы и наоборот; vertex-only — surface и glass (SG52);
/// free-only — только свободный граф. Glass не показывает ноды отсутствующих
/// атрибутов (tangent/color в VsIn стекла нет) и glass-only ноды — его прерогатива.
/// A creation filter only; never use it to deserialize, load or edit an
/// existing node. Texture types in older external projects remain supported.
pub(crate) fn retired_texture_creation_kind(panel_kind: SgKind, k: &SgNodeKind) -> bool {
    matches!(panel_kind, SgKind::Surface | SgKind::MaterialPass)
        && matches!(
            k,
            SgNodeKind::ConstantTexture { .. }
                | SgNodeKind::ParamTexture { .. }
                | SgNodeKind::SampleNormal { .. }
        )
}

/// These hosts bind the native material Texture2D descriptor table.
pub(crate) fn supports_texture_2d_property(host: SgKind) -> bool {
    matches!(host, SgKind::Surface | SgKind::Glass | SgKind::MaterialPass)
}

pub(crate) fn kind_allowed(panel_kind: SgKind, k: &SgNodeKind) -> bool {
    if retired_texture_creation_kind(panel_kind, k) {
        return false;
    }
    // Free resources are explicitly declared. A material sampler/texture node
    // names a binding in the material template, not one owned by the Free graph.
    if panel_kind == SgKind::Free
        && matches!(
            k,
            SgNodeKind::SamplerState { .. } | SgNodeKind::TextureObject { .. }
        )
    {
        return false;
    }
    if matches!(k, SgNodeKind::Spom) {
        return matches!(panel_kind, SgKind::Surface | SgKind::Function);
    }
    if matches!(k, SgNodeKind::SampleTextureArray { .. }) {
        return matches!(
            panel_kind,
            SgKind::Surface | SgKind::MaterialPass | SgKind::Function
        );
    }
    if matches!(k, SgNodeKind::SampleImage { .. }) {
        return matches!(panel_kind, SgKind::Free | SgKind::Function);
    }
    // Glass binds the native 2D frame descriptor table, but does not yet
    // expose the material array-view sampling path.
    if matches!(
        k,
        SgNodeKind::TextureAsset2D { .. } | SgNodeKind::TextureAssetParameter { .. }
    ) {
        return supports_texture_2d_property(panel_kind);
    }
    if matches!(
        k,
        SgNodeKind::TextureArrayAsset { .. } | SgNodeKind::TextureArrayParameter { .. }
    ) {
        return matches!(panel_kind, SgKind::Surface | SgKind::MaterialPass);
    }

    if matches!(k, SgNodeKind::DitherCoverage) {
        return panel_kind == SgKind::Post;
    }
    if matches!(
        k,
        SgNodeKind::BlueNoiseScreen | SgNodeKind::BlueNoisePosition
    ) && panel_kind == SgKind::Free
    {
        return false;
    }
    if panel_kind == SgKind::Decal {
        return k.decal_allowed();
    }
    if matches!(k, SgNodeKind::DecalOutput) {
        return false;
    }
    (if panel_kind == SgKind::Compute {
        !k.fragment_only()
    } else {
        !k.compute_only()
    }) && (matches!(
        panel_kind,
        SgKind::Surface | SgKind::Glass | SgKind::MaterialPass
    ) || !k.vertex_only())
        && (panel_kind == SgKind::Free || !k.free_only())
        && (panel_kind == SgKind::Sky || !k.sky_only())
        && (panel_kind == SgKind::Particle || !k.particle_only())
        && (panel_kind != SgKind::Particle || k.particle_allowed())
        && (panel_kind == SgKind::Volume || !k.volume_only())
        && (panel_kind != SgKind::Volume || k.volume_allowed())
        && (matches!(panel_kind, SgKind::Surface | SgKind::MaterialPass)
            || (panel_kind == SgKind::Function
                && matches!(
                    k,
                    SgNodeKind::SampleIrradiance
                        | SgNodeKind::ContactShadowAtten
                        | SgNodeKind::RawShadowAtten
                        | SgNodeKind::ShadowVariance
                        | SgNodeKind::ShadowPenumbra
                        | SgNodeKind::ShadowHitDistance
                        | SgNodeKind::ShadowHistoryConfidence
                        | SgNodeKind::SampleReflectionProbe
                        | SgNodeKind::SampleScreenGi
                        | SgNodeKind::SampleDirectionalGi
                        | SgNodeKind::GiDominantDirection
                        | SgNodeKind::GiDirectionality
                        | SgNodeKind::GiConfidence
                        | SgNodeKind::SampleApvGi
                        | SgNodeKind::SampleSsr
                ))
            || !k.surface_only())
        && (panel_kind == SgKind::Glass || !k.glass_only())
        && (matches!(panel_kind, SgKind::Glass | SgKind::Particle)
            || !matches!(k, SgNodeKind::DepthFade))
        && !(panel_kind == SgKind::Glass
            && matches!(k, SgNodeKind::VertexTangent | SgNodeKind::VertexColor))
        // Ветвление — конструкция шаблонного кодогена; universal-эмиттер
        // свободных графов её не выражает (free_source вернёт ошибку).
        && !(panel_kind == SgKind::Free && matches!(k, SgNodeKind::Branch))
        // MaterialPass читает кадр только явными PassTargetRead: фиксированных
        // scene_color/g_depth из post/glass-стека у его шаблона нет.
        && !(panel_kind == SgKind::MaterialPass && k.material_pass_unsupported())
        // Чтение цели пасса — только в MaterialPass-графе.
        && (panel_kind == SgKind::MaterialPass
            || !matches!(k, SgNodeKind::PassTargetRead { .. }))
}

/// Снапшот пинов кастомных параметров (42a/42b): имена/типы layout'а
/// «Мира» на момент создания ноды.
pub(crate) fn snapshot_pins(list: &[crate::world::CustomParam]) -> Vec<SgFnPin> {
    list.iter()
        .map(|p| SgFnPin {
            name: p.name.clone(),
            ty: p.kind.as_str().to_string(),
            default: String::new(),
        })
        .collect()
}

/// Загруженная функция .gsf (SG19b) для палитры/дропа: нода FunctionCall
/// спавнится сразу с пинами сигнатуры — без хождения в «Детали».
pub(crate) struct FnEntry {
    pub(crate) name: String,
    pub(crate) uid: u64,
    pub(crate) path: String,
    pub(crate) args: Vec<SgFnPin>,
    pub(crate) rets: Vec<SgFnPin>,
}

impl FnEntry {
    /// Нода вызова с заполненной сигнатурой.
    pub(crate) fn call_kind(&self) -> SgNodeKind {
        SgNodeKind::FunctionCall {
            name: self.name.clone(),
            uid: self.uid,
            path: self.path.clone(),
            args: self.args.clone(),
            rets: self.rets.clone(),
        }
    }
}

/// Библиотека функций мира (SG19b): имя/uid/путь + сигнатура из тела.
pub(crate) fn fn_entries(world: &World) -> Vec<FnEntry> {
    let mut out: Vec<FnEntry> = world
        .shader_functions
        .iter()
        .map(|(uid, f)| {
            let (args, rets) = crate::sg_details::fn_signature_of(&f.graph);
            FnEntry {
                name: f.graph.name.clone(),
                uid: *uid,
                path: f.rel.clone(),
                args,
                rets,
            }
        })
        .collect();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// Категория функции в палитре: подпапка под shader_graphs/functions/;
/// всё остальное — «Функции .gsf» (статичная «Функции» каталога — встроенные
/// ноды, не путать).
fn fn_category(rel: &str) -> String {
    let dir = rel.strip_suffix(".gsf").unwrap_or(rel);
    let dir = match dir.split_once('/') {
        Some(("shader_graphs", rest)) => rest.strip_prefix("functions/").unwrap_or(""),
        _ => "",
    };
    match dir.split_once('/') {
        // «gui/x.gsf» → «gui»; корень библиотеки и функции вне неё — общая.
        Some((cat, _)) => cat.to_string(),
        _ => "Функции .gsf".to_string(),
    }
}

/// Полный список добавляемых нод по категориям для класса графа — единый
/// источник палитры и ПКМ-меню холста. Пустые категории пропускаются.
pub(crate) fn spawnable_categories(
    panel_kind: SgKind,
    params: &[shader_graph::SgParam],
    custom_surface: &[SgFnPin],
    custom_material: &[SgFnPin],
    fns: &[FnEntry],
) -> Vec<(String, Vec<SgNodeKind>)> {
    let mut cats: Vec<(String, Vec<SgNodeKind>)> = Vec::new();
    // Статические категории каталога (R3); для Surface «Входы» дополняются
    // кастомными параметрами (42a/42b) — пины из снапшота layout'а.
    for (category, makers) in shader_graph::NODE_MENU {
        let mut kinds: Vec<SgNodeKind> = makers
            .iter()
            .map(|make| make())
            .filter(|k| kind_allowed(panel_kind, k))
            .collect();
        if *category == "Входы" && panel_kind == SgKind::Surface {
            kinds.push(SgNodeKind::SurfaceParameters {
                params: custom_surface.to_vec(),
            });
            kinds.push(SgNodeKind::MaterialParameters {
                params: custom_material.to_vec(),
            });
        }
        if !kinds.is_empty() {
            cats.push(((*category).to_string(), kinds));
        }
    }
    // Функции .gsf (SG19b): вход/выход — в редакторе функции; в шаблонных/
    // свободных графах — по вызову на каждую загруженную функцию, группа =
    // подпапка библиотеки (кросс-класс SG19: тело валидируется по классу
    // потребителя; free-графы резолвят вызовы своей дорожкой).
    if matches!(panel_kind, SgKind::Free | SgKind::Function) {
        cats.push((
            "Выборка текстур (ресурсы)".into(),
            shader_graph::SgSampleView::ALL
                .into_iter()
                .map(|view| SgNodeKind::SampleImage {
                    view,
                    mip: shader_graph::SgMipMode::Lod,
                })
                .collect(),
        ));
    }
    if panel_kind == SgKind::Function {
        cats.push((
            "Функции .gsf".to_string(),
            vec![
                SgNodeKind::FunctionInput {
                    name: "arg".into(),
                    ty: "vec3f".into(),
                    default: String::new(),
                },
                SgNodeKind::FunctionOutput {
                    outputs: vec![SgFnPin {
                        name: "out".into(),
                        ty: "vec3f".into(),
                        default: String::new(),
                    }],
                },
                // Волна 5.2: Raw WGSL (UE Custom) — тело функции; выходы
                // присваиваются в коде через `let {имя}`.
                SgNodeKind::CustomExpr {
                    code: "let {out} = {a} * 2.0;".into(),
                    inputs: vec![SgFnPin {
                        name: "a".into(),
                        ty: "vec3f".into(),
                        default: String::new(),
                    }],
                    outputs: vec![SgFnPin {
                        name: "out".into(),
                        ty: "vec3f".into(),
                        default: String::new(),
                    }],
                    out_ty: String::new(),
                },
                // Волна «Texture2D-пины»: сэмпл текстуры-объекта.
                SgNodeKind::SampleObject,
            ],
        ));
    } else {
        let mut by_cat: std::collections::BTreeMap<String, Vec<SgNodeKind>> = Default::default();
        for f in fns {
            by_cat
                .entry(fn_category(&f.path))
                .or_default()
                .push(f.call_kind());
        }
        cats.extend(by_cat);
    }
    // Переключатели (SG11b/SG27d) — по статическим параметрам: bool-статам
    // — StaticSwitch, Int-статам с вариантами (options) — EnumSwitch.
    let statics: Vec<SgNodeKind> = params
        .iter()
        .filter(|p| p.is_static)
        .flat_map(|p| {
            let mut v = vec![SgNodeKind::StaticSwitch {
                name: p.name.clone(),
            }];
            if let (Some(opts), shader_graph::SgParamValue::Int(_)) = (&p.options, &p.default) {
                if !opts.is_empty() {
                    v.push(SgNodeKind::EnumSwitch {
                        name: p.name.clone(),
                        cases: opts.clone(),
                    });
                }
            }
            v
        })
        .filter(|k| kind_allowed(panel_kind, k))
        .collect();
    if !statics.is_empty() {
        cats.push(("Переключатели".to_string(), statics));
    }
    if panel_kind == SgKind::Volume {
        cats.push(("Объём".to_string(), vec![SgNodeKind::VolumeTexture]));
    }
    if let Some((_, kinds)) = cats.iter_mut().find(|(name, _)| name == "Константы") {
        kinds.extend(
            [
                shader_graph::SgParamType::Int,
                shader_graph::SgParamType::Bool,
                shader_graph::SgParamType::Vec3,
                shader_graph::SgParamType::Color,
            ]
            .into_iter()
            .map(|ty| SgNodeKind::LiteralConstant {
                value: shader_graph::SgParamValue::default_of(ty),
            }),
        );
    }
    // Параметры (SG8) — по ноде на объявленное имя.
    let params_cat: Vec<SgNodeKind> = params
        .iter()
        .filter(|p| !p.is_static || !matches!(p.default, shader_graph::SgParamValue::Texture(_)))
        .map(|p| param_node_kind(&p.name, &p.default))
        .filter(|k| kind_allowed(panel_kind, k))
        .collect();
    if !params_cat.is_empty() {
        cats.push(("Параметры".to_string(), params_cat));
    }
    // Existing Particle/Decal graphs can sample declared texture parameters,
    // but do not yet have the typed material producer. Keep this compatibility
    // path explicitly scoped and separate from the new material node model.
    if matches!(panel_kind, SgKind::Particle | SgKind::Decal) {
        let compatibility: Vec<_> = params
            .iter()
            .filter(|p| {
                !p.is_static
                    && p.count.is_none()
                    && matches!(p.default, shader_graph::SgParamValue::Texture(_))
            })
            .map(|p| SgNodeKind::ParamTexture {
                name: p.name.clone(),
                clamp: false,
                mip: Default::default(),
            })
            .filter(|kind| kind_allowed(panel_kind, kind))
            .collect();
        if !compatibility.is_empty() {
            cats.push(("Параметры (совместимость)".into(), compatibility));
        }
    }
    // Выходы (SG18b): surface — master stack из двух нод, остальным —
    // по классу.
    let outs: &[SgNodeKind] = match panel_kind {
        SgKind::Surface => &[SgNodeKind::SurfaceOutput, SgNodeKind::VertexOutput],
        SgKind::MaterialPass => &[
            SgNodeKind::MaterialPassOutput {
                outputs: vec![SgFnPin {
                    name: "color0".into(),
                    ty: "vec4f".into(),
                    default: String::new(),
                }],
                depth: false,
            },
            SgNodeKind::VertexOutput,
        ],
        // SG52: glass — master stack из двух нод (цвет/альфа + смещения).
        SgKind::Glass => &[SgNodeKind::GlassOutput, SgNodeKind::VertexOutput],
        SgKind::Post => &[SgNodeKind::PostOutput],
        SgKind::Sky => &[SgNodeKind::SkyOutput],
        SgKind::Compute => &[SgNodeKind::ComputeOutput],
        SgKind::Particle => &[SgNodeKind::ParticleOutput],
        SgKind::Volume => &[SgNodeKind::VolumeOutput],
        SgKind::Decal => &[SgNodeKind::DecalOutput],
        SgKind::Function => &[SgNodeKind::FunctionOutput {
            outputs: Vec::new(),
        }],
        SgKind::Free => &[
            SgNodeKind::FreeOutput {
                outputs: Vec::new(),
            },
            SgNodeKind::FreeVertexOutput,
        ],
    };
    let outs: Vec<SgNodeKind> = outs
        .iter()
        .cloned()
        .filter(|k| kind_allowed(panel_kind, k))
        .collect();
    if !outs.is_empty() {
        cats.push(("Выход".to_string(), outs));
    }
    cats
}

/// Общий поиск палитры и ПКМ-меню; запрос уже в нижнем регистре и без краевых пробелов.
pub(crate) fn matches_node_search(kind: &SgNodeKind, search: &str) -> bool {
    if search.is_empty() || kind.title().to_lowercase().contains(search) {
        return true;
    }
    if matches!(kind, SgNodeKind::Spom) {
        return ["parallax occlusion mapping", "silhouette parallax", "самозатенение", "параллакс"]
            .iter().any(|alias| alias.contains(search));
    }
    matches!(kind, SgNodeKind::OneMinus)
        && (["one minus", "oneminus"]
            .iter()
            .any(|alias| alias.contains(search))
            || search
                .chars()
                .filter(|c| !c.is_whitespace())
                .map(|c| match c {
                    '−' => '-',
                    'х' => 'x',
                    _ => c,
                })
                .eq("1-x".chars()))
}

/// Колонка «Ноды»: поиск + категории; клик — нода в центре холста,
/// перетаскивание — нода в точке дропа (дроп обрабатывает [`snarl_ui`]).
pub fn palette_ui(
    ui: &mut egui::Ui,
    world: &World,
    panel: &mut PanelState,
    settings: &mut crate::editor_settings::EditorSettings,
    changed: &mut bool,
) {
    ui.add_sized(
        [ui.available_width(), 18.0],
        egui::TextEdit::singleline(&mut panel.palette_search).hint_text("поиск…"),
    );
    let fns = fn_entries(world);
    let mut cats = spawnable_categories(
        panel.kind,
        &panel.params,
        &snapshot_pins(&world.custom_params.surface),
        &snapshot_pins(&world.custom_params.material),
        &fns,
    );
    if panel.kind != SgKind::Function && !panel.consts.is_empty() {
        cats.push((
            "Константы по имени".into(),
            panel
                .consts
                .iter()
                .map(|constant| SgNodeKind::NamedConst {
                    name: constant.name.clone(),
                    ty: constant.ty,
                })
                .collect(),
        ));
    }
    let search = panel.palette_search.trim().to_lowercase();
    let favorites = favorite_kinds(&settings.favorite_nodes, &cats);
    if !favorites.is_empty() && search.is_empty() {
        egui::CollapsingHeader::new("★ Избранное")
            .default_open(true)
            .show(ui, |ui| {
                for k in &favorites {
                    node_row(ui, k, panel, Some(&mut *settings), changed);
                }
            });
    }
    for (category, kinds) in &cats {
        let matched: Vec<&SgNodeKind> = kinds
            .iter()
            .filter(|k| matches_node_search(k, &search))
            .collect();
        if matched.is_empty() {
            continue;
        }
        if search.is_empty() {
            egui::CollapsingHeader::new(category.as_str())
                .default_open(true)
                .show(ui, |ui| {
                    for k in matched {
                        node_row(ui, k, panel, Some(&mut *settings), changed);
                    }
                });
        } else {
            ui.weak(egui::RichText::new(category.as_str()).small().weak());
            for k in matched {
                node_row(ui, k, panel, None, changed);
            }
        }
    }
}

/// Избранные ноды, доступные сейчас: порядок списка избранного, без дублей,
/// только виды, которые спавнятся в этом графе (сталый вид — например,
/// вызов удалённой функции — молча пропадает).
pub(crate) fn favorite_kinds(
    favorites: &[SgNodeKind],
    cats: &[(String, Vec<SgNodeKind>)],
) -> Vec<SgNodeKind> {
    let mut out: Vec<SgNodeKind> = Vec::new();
    for fav in favorites {
        if out.contains(fav) {
            continue;
        }
        if cats.iter().any(|(_, kinds)| kinds.iter().any(|k| k == fav)) {
            out.push(fav.clone());
        }
    }
    out
}

/// Строка ноды: клик — спавн в центре видимого холста, драг — payload
/// [`DragStageNode`] (точка дропа обработана в snarl_ui, как у Blackboard).
/// ПКМ — закрепление в избранном (`settings` — None в режиме поиска: там
/// список не должен открывать меню поверх).
fn node_row(
    ui: &mut egui::Ui,
    kind: &SgNodeKind,
    panel: &mut PanelState,
    settings: Option<&mut crate::editor_settings::EditorSettings>,
    changed: &mut bool,
) {
    let resp = ui
        .add_sized(
            [ui.available_width(), 18.0],
            egui::Button::new(egui::RichText::new(kind.title()).small())
                .truncate()
                .sense(egui::Sense::click_and_drag()),
        )
        .on_hover_text_at_pointer(kind.description().unwrap_or(kind.title().as_ref()));
    if resp.clicked() {
        spawn_at_center(panel, kind.clone(), changed);
    }
    if resp.drag_started() {
        egui::DragAndDrop::set_payload(ui.ctx(), DragStageNode { kind: kind.clone() });
    }
    if let Some(settings) = settings {
        resp.context_menu(|ui| {
            let pinned = settings.is_node_favorite(kind);
            let label = if pinned {
                "Убрать из избранного"
            } else {
                "★ В избранное"
            };
            if ui.button(label).clicked() {
                settings.toggle_node_favorite(kind);
                // Немедленная запись: шаблон избранного браузера — клик
                // редкий, файл крошечный.
                settings.save();
                ui.close();
            }
        });
    }
}

/// Спавн в центре видимого холста (трансформ и рект прошлого кадра пишет
/// snarl_ui); каскад разводит подряд добавленные ноды.
pub(crate) fn spawn_at_center(panel: &mut PanelState, kind: SgNodeKind, changed: &mut bool) {
    if retired_texture_creation_kind(panel.kind, &kind) {
        return;
    }
    let Some((ts, rect)) = panel.canvas_view else {
        return;
    };
    let next_id = panel.next_node_id();
    let off = (next_id % 4) as f32 * 24.0;
    let p = ts.inverse() * (rect.center() + egui::vec2(off, off));
    crate::shader_graph_panel::insert_node_kind(&mut panel.snarl, next_id, p, kind);
    *changed = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retired_texture_palette_excludes_only_migrated_hosts_and_stale_favorites() {
        let constant = SgNodeKind::ConstantTexture {
            path: String::new(),
            clamp: false,
            mip: Default::default(),
            sampler: None,
            ty: Default::default(),
            space: Default::default(),
        };
        let favorites = vec![constant.clone(), SgNodeKind::Multiply];
        for host in [SgKind::Surface, SgKind::MaterialPass] {
            let cats = spawnable_categories(host, &[], &[], &[], &[]);
            let nodes = || cats.iter().flat_map(|(_, nodes)| nodes.iter());
            // Every creation route uses these categories, including favorites
            // and the menu after a wire is dropped on an empty canvas.
            assert!(
                !nodes().any(|k| matches!(k, SgNodeKind::ConstantTexture { .. })),
                "{host:?}"
            );
            assert!(
                !nodes().any(|k| matches!(k, SgNodeKind::ParamTexture { .. })),
                "{host:?}"
            );
            assert_eq!(
                favorite_kinds(&favorites, &cats),
                vec![SgNodeKind::Multiply]
            );
            assert!(nodes().any(|k| matches!(k, SgNodeKind::TextureAsset2D { .. })));
            assert!(nodes().any(|k| matches!(k, SgNodeKind::SampleTexture { .. })));
            assert!(
                nodes().any(|k| matches!(k, SgNodeKind::SampleTextureLayer { .. })),
                "logical material ID, not array index"
            );
            assert!(
                !nodes().any(|k| matches!(k, SgNodeKind::SampleNormal { .. })),
                "implicit Normal/Tangent SampleTexture replacement"
            );
            assert!(nodes().any(|k| matches!(k, SgNodeKind::TextureObject { .. })));
            assert!(nodes().any(|k| matches!(k, SgNodeKind::SampleCubemap { .. })));
            assert!(nodes().any(|k| matches!(k, SgNodeKind::TriplanarTexture { .. })));
            assert!(nodes().any(|k| matches!(k, SgNodeKind::NormalFromHeight { .. })));
        }
        // A particle host has no compatible typed producer: do not remove its
        // only supported asset-sampling path even if the same node is retired elsewhere.
        let cats = spawnable_categories(SgKind::Particle, &[], &[], &[], &[]);
        assert!(favorite_kinds(&favorites, &cats).contains(&constant));
        let cats = spawnable_categories(SgKind::Function, &[], &[], &[], &[]);
        assert!(cats
            .iter()
            .flat_map(|(_, nodes)| nodes.iter())
            .any(|k| matches!(k, SgNodeKind::SampleObject)));
    }

    #[test]
    fn retired_texture_scope_preserves_declared_legacy_particle_and_decal_parameters() {
        let param = serde_yaml_ng::from_str("{name: ExistingMap, default: {path: ''}}").unwrap();
        for host in [SgKind::Particle, SgKind::Decal] {
            let cats = spawnable_categories(host, std::slice::from_ref(&param), &[], &[], &[]);
            let compatibility = cats
                .iter()
                .find(|(name, _)| name == "Параметры (совместимость)")
                .unwrap();
            let node = compatibility
                .1
                .iter()
                .find(
                    |k| matches!(k, SgNodeKind::ParamTexture { name, .. } if name == "ExistingMap"),
                )
                .unwrap()
                .clone();
            assert!(!cats
                .iter()
                .flat_map(|(_, nodes)| nodes.iter())
                .any(|k| matches!(k, SgNodeKind::TextureAssetParameter { .. })));
            let mut graph = if host == SgKind::Particle {
                shader_graph::ShaderGraph::new_particle("Legacy")
            } else {
                shader_graph::ShaderGraph::new_decal("Legacy")
            };
            graph.params = vec![param.clone()];
            let output = if host == SgKind::Particle {
                SgNodeKind::ParticleOutput
            } else {
                SgNodeKind::DecalOutput
            };
            graph.nodes = vec![
                SgNode::new(1, [300.0, 0.0], output),
                SgNode::new(2, [0.0, 0.0], node),
            ];
            graph.edges = vec![shader_graph::SgEdge {
                from_node: 2,
                from_port: 0,
                to_node: 1,
                to_port: 0,
            }];
            let source = shader_graph::fragment_source(
                shader_graph::template_for(host).unwrap().0,
                Some(&graph),
            )
            .unwrap();
            shader_graph::validate_wgsl(&source).unwrap();
        }
        for host in [SgKind::Surface, SgKind::MaterialPass] {
            let cats = spawnable_categories(host, std::slice::from_ref(&param), &[], &[], &[]);
            assert!(!cats
                .iter()
                .flat_map(|(_, nodes)| nodes.iter())
                .any(|k| matches!(k, SgNodeKind::ParamTexture { .. })));
            assert!(cats.iter().flat_map(|(_, nodes)| nodes.iter()).any(|k| matches!(k, SgNodeKind::TextureAssetParameter { name, .. } if name == "ExistingMap")));
        }
    }

    #[test]
    fn unified_mip_editor_palette_only_offers_valid_resource_classes() {
        for host in [
            SgKind::Surface,
            SgKind::MaterialPass,
            SgKind::Function,
            SgKind::Free,
            SgKind::Compute,
            SgKind::Glass,
            SgKind::Post,
            SgKind::Sky,
            SgKind::Decal,
            SgKind::Particle,
            SgKind::Volume,
        ] {
            let param = serde_yaml_ng::from_str("{name: DetailMap, default: {path: ''}}").unwrap();
            let entries = spawnable_categories(host, &[param], &[], &[], &[]);
            let nodes = || entries.iter().flat_map(|(_, nodes)| nodes.iter());
            let typed_2d = matches!(host, SgKind::Surface | SgKind::Glass | SgKind::MaterialPass);
            assert_eq!(
                nodes().any(|k| matches!(k, SgNodeKind::TextureAsset2D { .. })),
                typed_2d,
                "{host:?}"
            );
            assert_eq!(nodes().any(|k| matches!(k, SgNodeKind::TextureAssetParameter { name, .. } if name == "DetailMap")), typed_2d, "{host:?}");
            assert_eq!(
                kind_allowed(
                    host,
                    &SgNodeKind::TextureArrayParameter {
                        name: "ArrayMap".into()
                    }
                ),
                matches!(host, SgKind::Surface | SgKind::MaterialPass),
                "{host:?}"
            );
            if host == SgKind::Glass {
                assert!(nodes().any(|k| matches!(k, SgNodeKind::SampleTexture { .. })));
                assert!(nodes().any(|k| matches!(k, SgNodeKind::ConstantTexture { .. })));
            }

            assert_eq!(
                nodes().any(|k| matches!(k, SgNodeKind::TextureArrayAsset { .. })),
                matches!(host, SgKind::Surface | SgKind::MaterialPass),
                "{host:?}"
            );
            assert_eq!(
                nodes().any(|k| matches!(k, SgNodeKind::SampleTextureArray { .. })),
                matches!(
                    host,
                    SgKind::Surface | SgKind::MaterialPass | SgKind::Function
                ),
                "{host:?}"
            );
            assert_eq!(
                nodes().any(|k| matches!(k, SgNodeKind::SampleImage { .. })),
                matches!(host, SgKind::Free | SgKind::Function),
                "{host:?}"
            );
            if host == SgKind::Free {
                assert!(!nodes().any(|k| matches!(
                    k,
                    SgNodeKind::SamplerState { .. } | SgNodeKind::TextureObject { .. }
                )));
            }
            if host == SgKind::Function {
                assert!(nodes().any(|k| matches!(k, SgNodeKind::SampleTexture { .. })));
                assert!(nodes().any(|k| matches!(k, SgNodeKind::NormalFromHeight { .. })));
                assert!(nodes().any(|k| matches!(k, SgNodeKind::TriplanarTexture { .. })));
            }
        }
    }

    #[test]
    fn sample_texture_asset_palette_search_clicks_both_sources() {
        use crate::texture_picker::tests::Harness;
        let world = World::new();
        let mut settings = crate::editor_settings::EditorSettings::default();
        for panel_kind in [SgKind::Surface, SgKind::MaterialPass, SgKind::Glass] {
            let mut panel = PanelState::default();
            panel.ensure_blank();
            panel.kind = panel_kind;
            panel
                .params
                .push(serde_yaml_ng::from_str("{name: TerrainMap, default: {path: ''}}").unwrap());
            panel.canvas_view = Some((
                egui::emath::TSTransform::IDENTITY,
                egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0)),
            ));

            let h = Harness::new();
            if panel_kind != SgKind::Surface {
                h.0.set_zoom_factor(1.5);
            }
            for (query, label) in [
                ("текстура 2d", "Текстура 2D (ассет)"),
                ("параметр texture 2d", "Параметр Texture 2D: TerrainMap"),
            ] {
                panel.palette_search = query.into();
                let mut changed = false;
                let mut draw = |ui: &mut egui::Ui| {
                    palette_ui(ui, &world, &mut panel, &mut settings, &mut changed)
                };
                let out = h.frame(vec![], &mut draw);
                let rect = Harness::text(&out, label).expect(label);
                h.click(rect, &mut draw);
                assert!(changed);
            }
            assert!(panel
                .model()
                .nodes
                .iter()
                .any(|n| matches!(&n.kind, SgNodeKind::TextureAsset2D { .. })));
            assert!(panel.model().nodes.iter().any(|n| matches!(&n.kind, SgNodeKind::TextureAssetParameter { name, .. } if name == "TerrainMap")));
        }
    }
    #[test]
    fn spom_search_is_restricted_to_surface_and_function_graphs() {
        for kind in [SgKind::Surface, SgKind::Function, SgKind::Glass, SgKind::Post, SgKind::Volume, SgKind::Compute, SgKind::Free] {
            let count = spawnable_categories(kind, &[], &[], &[], &[]).into_iter().flat_map(|(_, nodes)| nodes)
                .filter(|node| matches!(node, SgNodeKind::Spom) && matches_node_search(node, "parallax")).count();
            assert_eq!(count, usize::from(matches!(kind, SgKind::Surface | SgKind::Function)), "{kind:?}");
        }
    }

    #[test]
    fn one_minus_search_keeps_one_catalog_entry_per_graph_kind() {
        use SgKind::*;
        for kind in [
            Surface,
            MaterialPass,
            Glass,
            Post,
            Sky,
            Particle,
            Compute,
            Volume,
            Decal,
            Function,
            Free,
        ] {
            let categories = spawnable_categories(kind, &[], &[], &[], &[]);
            for query in [
                "инвертировать",
                "1-x",
                "1 - x",
                "1 − х",
                "one minus",
                "oneminus",
            ] {
                let found: Vec<_> = categories
                    .iter()
                    .flat_map(|(category, nodes)| {
                        nodes
                            .iter()
                            .filter(|n| matches_node_search(n, query))
                            .map(|n| (category.as_str(), n))
                    })
                    .collect();
                assert_eq!(
                    found,
                    [("Функции", &SgNodeKind::OneMinus)],
                    "{kind:?}, {query:?}"
                );
            }
        }
        assert!(!matches_node_search(&SgNodeKind::InvertColors, "1-x"));
        assert!(!matches_node_search(
            &SgNodeKind::OneMinus,
            "инверсия цвета"
        ));
    }

    /// Билдер фильтрует классы (SG15/SG18b/SG24b) и не теряет master stack.
    #[test]
    fn spawnable_filter_and_master_stack() {
        // Compute: ни одной фрагментной ноды.
        let cats = spawnable_categories(SgKind::Compute, &[], &[], &[], &[]);
        let all: Vec<&SgNodeKind> = cats.iter().flat_map(|(_, k)| k.iter()).collect();
        assert!(!all.is_empty(), "compute-палитра пуста");
        assert!(
            all.iter().all(|k| !k.fragment_only()),
            "compute-палитра получила фрагментные ноды"
        );
        // Surface: master stack — фрагментный и вершинный выходы.
        let cats = spawnable_categories(SgKind::Surface, &[], &[], &[], &[]);
        let (_, outs) = cats
            .iter()
            .find(|(c, _)| c == "Выход")
            .expect("категория «Выход»");
        assert!(outs.iter().any(|k| matches!(k, SgNodeKind::SurfaceOutput)));
        assert!(outs.iter().any(|k| matches!(k, SgNodeKind::VertexOutput)));
        let surface: Vec<&SgNodeKind> = cats.iter().flat_map(|(_, k)| k.iter()).collect();
        assert!(surface
            .iter()
            .any(|k| matches!(k, SgNodeKind::SampleIrradiance)));
        assert!(surface
            .iter()
            .any(|k| matches!(k, SgNodeKind::SampleReflectionProbe)));
        assert!(surface
            .iter()
            .any(|k| matches!(k, SgNodeKind::SampleScreenGi)));
        assert!(surface.iter().any(|k| matches!(k, SgNodeKind::SampleSsr)));
        for node in [
            SgNodeKind::SampleDirectionalGi,
            SgNodeKind::GiDominantDirection,
            SgNodeKind::GiDirectionality,
            SgNodeKind::GiConfidence,
            SgNodeKind::SampleApvGi,
        ] {
            assert!(surface.iter().any(|k| **k == node));
        }
        for kind in [SgKind::Glass, SgKind::Post, SgKind::Compute] {
            let cats = spawnable_categories(kind, &[], &[], &[], &[]);
            let all: Vec<&SgNodeKind> = cats.iter().flat_map(|(_, k)| k.iter()).collect();
            assert!(!all.iter().any(|k| matches!(
                k,
                SgNodeKind::SampleIrradiance
                    | SgNodeKind::SampleReflectionProbe
                    | SgNodeKind::SampleScreenGi
                    | SgNodeKind::SampleSsr
            )));
        }
        // Функция: вход/выход есть, «Вызов функции» — нет.
        let cats = spawnable_categories(SgKind::Function, &[], &[], &[], &[]);
        let (_, fns) = cats
            .iter()
            .find(|(c, _)| c == "Функции .gsf")
            .expect("категория функций");
        let function_nodes: Vec<&SgNodeKind> = cats.iter().flat_map(|(_, k)| k.iter()).collect();
        assert!(function_nodes
            .iter()
            .any(|k| matches!(k, SgNodeKind::SampleIrradiance)));
        assert!(function_nodes
            .iter()
            .any(|k| matches!(k, SgNodeKind::SampleReflectionProbe)));
        assert!(function_nodes
            .iter()
            .any(|k| matches!(k, SgNodeKind::SampleScreenGi)));
        assert!(function_nodes
            .iter()
            .any(|k| matches!(k, SgNodeKind::SampleSsr)));
        assert!(fns
            .iter()
            .any(|k| matches!(k, SgNodeKind::FunctionInput { .. })));
        assert!(!fns
            .iter()
            .any(|k| matches!(k, SgNodeKind::FunctionCall { .. })));
        // Старый Loop удалён: в палитре только пользовательская Repeat-пара.
        for kind in [
            SgKind::Surface,
            SgKind::Post,
            SgKind::Compute,
            SgKind::Function,
        ] {
            let cats = spawnable_categories(kind, &[], &[], &[], &[]);
            let all: Vec<&SgNodeKind> = cats.iter().flat_map(|(_, k)| k.iter()).collect();
            assert!(all
                .iter()
                .any(|k| matches!(k, SgNodeKind::RepeatInput { .. })));
            assert!(!all
                .iter()
                .any(|k| matches!(k, SgNodeKind::RepeatCore { .. })));
        }
    }

    #[test]
    fn particle_palette_allows_plain_constant_texture() {
        let texture = SgNodeKind::ConstantTexture {
            path: "textures/particle/smoke1.png".into(),
            clamp: false,
            mip: Default::default(),
            sampler: None,
            ty: Default::default(),
            space: Default::default(),
        };
        assert!(kind_allowed(SgKind::Particle, &texture));
        let cats = spawnable_categories(SgKind::Particle, &[], &[], &[], &[]);
        assert!(cats
            .iter()
            .flat_map(|(_, k)| k.iter())
            .any(|k| { matches!(k, SgNodeKind::ConstantTexture { clamp: false, .. }) }));
        let clamped = SgNodeKind::ConstantTexture {
            path: "textures/particle/smoke1.png".into(),
            clamp: true,
            mip: Default::default(),
            sampler: None,
            ty: Default::default(),
            space: Default::default(),
        };
        assert!(!kind_allowed(SgKind::Particle, &clamped));
    }

    #[test]
    fn particle_palette_exposes_stage6_nodes_only_to_compatible_classes() {
        for kind in [
            SgNodeKind::ParticleUv,
            SgNodeKind::ParticleFlow,
            SgNodeKind::ParticleWorldNormal,
            SgNodeKind::DepthFade,
            SgNodeKind::ScreenPosition,
            SgNodeKind::SunDirection,
            SgNodeKind::AmbientSky,
        ] {
            assert!(kind_allowed(SgKind::Particle, &kind), "{kind:?}");
        }
        for class in [SgKind::Surface, SgKind::Post, SgKind::Compute] {
            assert!(!kind_allowed(class, &SgNodeKind::DepthFade), "{class:?}");
            assert!(!kind_allowed(class, &SgNodeKind::ParticleFlow), "{class:?}");
        }
        assert!(kind_allowed(SgKind::Glass, &SgNodeKind::DepthFade));
    }

    #[test]
    fn material_pass_palette_hides_implicit_screen_stack() {
        for kind in [
            SgNodeKind::SceneColor,
            SgNodeKind::SceneDepth,
            SgNodeKind::SampleTextureLevel,
            SgNodeKind::TextureLoad,
            SgNodeKind::TextureDimensions,
        ] {
            assert!(
                !kind_allowed(SgKind::MaterialPass, &kind),
                "{kind:?} требует отсутствующий screen-stack"
            );
        }
        assert!(kind_allowed(
            SgKind::MaterialPass,
            &SgNodeKind::PointLightByIndex
        ));
        assert!(kind_allowed(
            SgKind::MaterialPass,
            &SgNodeKind::PassTargetRead {
                name: "scene".into(),
                access: Default::default(),
            }
        ));
    }

    /// Библиотека функций (SG19b): вызовы спавнятся с заполненной
    /// сигнатурой, группа = подпапка под shader_graphs/functions/;
    /// в редакторе функции вызовов из библиотеки нет.
    #[test]
    fn function_library_palette_groups_and_signature() {
        let pin = |n: &str, ty: &str| SgFnPin {
            name: n.into(),
            ty: ty.into(),
            default: String::new(),
        };
        let fns = vec![
            FnEntry {
                name: "grid".into(),
                uid: 7,
                path: "shader_graphs/functions/gui/grid.gsf".into(),
                args: vec![pin("uv", "vec2f")],
                rets: vec![pin("out", "f32")],
            },
            FnEntry {
                name: "root_fn".into(),
                uid: 8,
                path: "shader_graphs/functions/root_fn.gsf".into(),
                args: vec![],
                rets: vec![],
            },
            FnEntry {
                name: "чужой".into(),
                uid: 9,
                path: "materials/чужой.gsf".into(),
                args: vec![],
                rets: vec![],
            },
        ];
        let cats = spawnable_categories(SgKind::Surface, &[], &[], &[], &fns);
        // Подпапка gui → своя группа с вызовом и сигнатурой.
        let (_, gui) = cats.iter().find(|(c, _)| c == "gui").expect("группа gui");
        assert!(gui.iter().any(|k| matches!(
            k,
            SgNodeKind::FunctionCall { name, uid, path, args, rets }
                if name == "grid" && *uid == 7
                    && path == "shader_graphs/functions/gui/grid.gsf"
                    && args.len() == 1 && rets.len() == 1
        )));
        // Корень functions/ и функции вне библиотеки — «Функции .gsf».
        let (_, misc) = cats
            .iter()
            .find(|(c, _)| c == "Функции .gsf")
            .expect("группа «Функции .gsf»");
        assert_eq!(misc.len(), 2, "root_fn + чужой");
        // В редакторе функции библиотека не спавнит вызовов.
        let cats = spawnable_categories(SgKind::Function, &[], &[], &[], &fns);
        let all: Vec<&SgNodeKind> = cats.iter().flat_map(|(_, k)| k.iter()).collect();
        assert!(!all
            .iter()
            .any(|k| matches!(k, SgNodeKind::FunctionCall { .. })));
    }

    /// Библиотека мира (SG19b): fn_entries отдаёт имя/uid/путь загруженного
    /// .gsf и сигнатуру ровно по FunctionInput/FunctionOutput тела.
    #[test]
    fn fn_entries_from_loaded_function() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/shader_graphs/functions/grid_factor.gsf");
        let mut world = World::new();
        let uid = world
            .load_shader_function(path.to_str().unwrap())
            .expect("gsf грузится");
        let fns = fn_entries(&world);
        assert_eq!(fns.len(), 1, "одна функция в мире");
        let f = &fns[0];
        assert_eq!(f.uid, uid, "uid из реестра");
        assert_eq!(f.name, "grid_factor");
        assert!(f.path.ends_with("grid_factor.gsf"), "{}", f.path);
        let g = world.shader_functions.get(&uid).unwrap();
        let n_args = g
            .graph
            .nodes
            .iter()
            .filter(|n| matches!(n.kind, SgNodeKind::FunctionInput { .. }))
            .count();
        let n_rets: usize = g
            .graph
            .nodes
            .iter()
            .filter_map(|n| match &n.kind {
                SgNodeKind::FunctionOutput { outputs } => Some(outputs.len()),
                _ => None,
            })
            .sum();
        assert_eq!(f.args.len(), n_args, "аргументы — по FunctionInput нодам");
        assert_eq!(f.rets.len(), n_rets, "выходы — по пинам FunctionOutput");
    }

    /// Избранные ноды: сталый вид (функция удалена) молча отфильтрован,
    /// порядок списка избранного сохранён, дубль схлопнут.
    #[test]
    fn favorite_kinds_filters_stale_and_keeps_order() {
        let cats = spawnable_categories(SgKind::Surface, &[], &[], &[], &[]);
        let stale_fn = |name: &str| SgNodeKind::FunctionCall {
            name: name.into(),
            uid: 0,
            path: "gone.gsf".into(),
            args: Vec::new(),
            rets: Vec::new(),
        };
        let favorites = vec![
            SgNodeKind::Multiply,
            stale_fn("нет"),
            SgNodeKind::Uv,
            SgNodeKind::Multiply,
        ];
        let got = favorite_kinds(&favorites, &cats);
        assert_eq!(
            got,
            vec![SgNodeKind::Multiply, SgNodeKind::Uv],
            "сталый вид и дубль отфильтрованы, порядок сохранён"
        );
    }

    /// Описания нод: у спавнимых статических видов есть, у динамических
    /// (имя в title) — None.
    #[test]
    fn node_description_some_for_static_none_for_dynamic() {
        use graphon_render::shader_graph::SgNodeKind;
        assert!(SgNodeKind::Multiply.description().is_some());
        assert!(SgNodeKind::Uv.description().is_some());
        assert!(
            SgNodeKind::FunctionCall {
                name: "x".into(),
                uid: 0,
                path: String::new(),
                args: Vec::new(),
                rets: Vec::new(),
            }
            .description()
            .is_none(),
            "имя функции уже в title"
        );
        assert!(SgNodeKind::NamedConst {
            name: "c".into(),
            ty: shader_graph::SgParamType::Scalar,
        }
        .description()
        .is_none());
    }
}

#[cfg(test)]
#[test]
fn dither_coverage_palette_is_post_only() {
    for class in [
        SgKind::Surface,
        SgKind::Glass,
        SgKind::Volume,
        SgKind::Compute,
        SgKind::Decal,
        SgKind::Post,
    ] {
        let nodes = spawnable_categories(class, &[], &[], &[], &[]);
        let visible = nodes
            .iter()
            .flat_map(|(_, k)| k)
            .any(|k| matches!(k, SgNodeKind::DitherCoverage));
        assert_eq!(visible, class == SgKind::Post);
    }
}
