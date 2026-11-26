//! Окно «НЛА»: редактор ассета .genla — NLA-композиции (дорожки со
//! стрипами под кости: клип/ключи/шум/двухкостный IK, режимы rep/add/sub).
//! По макету bone-track-timeline: слева заголовки дорожек (имя · кость ·
//! клипы · S/M), справа линейка и стрипы с кривыми огибающих/шума, под
//! каждой группой дорожек одной кости — Σ-строка итоговой кривой; ниже —
//! инспектор выбранного стрипа/дорожки. Правки идут в черновик сессии;
//! «Сохранить» пишет файл и перечитывает ассет в мир (uid прежний).

use graphon_render::nla::{
    strip_scalar_content, EnvelopePreset, NlaAsset, NlaChannel, NlaEvalContext, NlaIkTarget,
    NlaKind, NlaLane, NlaMode, NlaStrip,
};

use crate::editor::inspector::{asset_pick_ui, PickChange};
use crate::editor::windows::{docked_window_ui, floating_window_ui, DockSide, DockSpec};
use crate::editor::{EditorSession, WIN_NLA};
use crate::world::World;

/// Ширина левой колонки заголовков дорожек.
const HEADER_W: f32 = 250.0;
/// Высота ряда дорожки/Σ-строки.
const LANE_H: f32 = 48.0;
/// Высота линейки кадров.
const RULER_H: f32 = 28.0;
/// Число сэмплов кривых в стрипе/Σ-строке.
const CURVE_SAMPLES: usize = 48;

/// Цвета режимов наложения (макет таймлайна).
const MODE_COLORS: [(NlaMode, egui::Color32); 3] = [
    (NlaMode::Add, egui::Color32::from_rgb(0x43, 0xc1, 0x78)),
    (NlaMode::Sub, egui::Color32::from_rgb(0xf5, 0xa6, 0x23)),
    (NlaMode::Rep, egui::Color32::from_rgb(0x6e, 0xa3, 0xff)),
];

fn mode_color(mode: NlaMode) -> egui::Color32 {
    MODE_COLORS
        .iter()
        .find(|(m, _)| *m == mode)
        .map(|(_, c)| *c)
        .unwrap_or(egui::Color32::GRAY)
}

const NLA_SPEC: DockSpec = DockSpec {
    panel_id: "nla_editor_dock",
    side: DockSide::Right,
    panel_default: 560.0,
    panel_min: 430.0,
    win_width: 760.0,
    win_size: Some([760.0, 540.0]),
    win_pos: None,
    collapsible: false,
    pin: Some(("pin_nla", "Прикрепить «НЛА» (правый док)")),
};

/// Выбор в таймлайне: дорожка или стрип (индексы в draft.lanes / strips).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum NlaSel {
    #[default]
    None,
    Lane(usize),
    Strip(usize, usize),
}

/// Состояние редактора «НЛА»: выбор, плейхед (кадры), проигрывание,
/// редактирование ключей (ося для loc, драгаемый ключ), пикер скелета
/// (.gskel-файл и подсказка резолва) и статус последнего бейка в .gean.
#[derive(Clone, Debug, Default)]
pub struct NlaEditorState {
    pub sel: NlaSel,
    pub frame: f32,
    pub playing: bool,
    /// Ось ключа для канала loc (компонента Vec3 на канвасе).
    pub key_axis: usize,
    /// Ключ в драге (индекс в strip.keys).
    pub key_drag: Option<usize>,
    /// Последний выбранный в пикере .gskel: фолбэк-источник скелета и
    /// клипов, когда нужный скин не заспавнен в мире.
    pub skeleton_asset_rel: Option<String>,
    /// Жёлтая подсказка под тулбаром: почему «＋ по костям» недоступно.
    pub skel_hint: String,
    /// Статус «💾 .gean»: «запечено: …» (зелёный) или текст ошибки (жёлтый).
    pub gean_status: String,
}

/// Док-часть пары: «НЛА» прикреплена правым доком.
pub(crate) fn docked_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
) -> Option<egui::Rect> {
    docked_window_ui(
        &NLA_SPEC,
        ui,
        session.nla_window_open,
        session.nla_window_docked,
        |ui| panel_body(ui, world, session),
    )
}

/// Плавающая часть пары: окно с крестиком и пином.
pub(crate) fn float_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let saved = session.float_rect_of(WIN_NLA);
    let out = floating_window_ui(
        &NLA_SPEC,
        ui,
        session.nla_window_open,
        session.nla_window_docked,
        WIN_NLA,
        saved,
        |ui| panel_body(ui, world, session),
    );
    if let Some(rect) = out.persist_rect {
        session.capture_float_rect(WIN_NLA, rect);
    }
    session.nla_window_open = out.open;
    if out.pin_dock_clicked {
        session.nla_window_docked = true;
    }
}

/// Черновик под rel ещё не грузился (или rel сменился) — читаем с диска.
/// Не из библиотеки мира: она может быть устаревшей или пустой; файл —
/// источник истины.
fn ensure_draft(session: &mut EditorSession, rel: &str) {
    if session.nla_draft_rel.as_deref() == Some(rel) {
        return;
    }
    let loaded = std::fs::read_to_string(format!("{}/{}", crate::content_browser::ROOT, rel))
        .ok()
        .and_then(|t| NlaAsset::from_genla_str(&t).ok());
    match &loaded {
        Some(a) => session.nla_saved_text = a.to_genla_string().ok(),
        None => session.nla_saved_text = None,
    }
    session.nla_draft = loaded;
    session.nla_draft_rel = Some(rel.to_string());
}

/// Сейв: каноническая запись .genla → диск → перезагрузка в мир под тем же
/// uid (аниматоры подхватывают новый монтаж) → сброс кэшей браузера.
fn save(world: &mut World, session: &mut EditorSession, rel: &str, text: &str) {
    let path = format!("{}/{}", crate::content_browser::ROOT, rel);
    if let Err(e) = std::fs::write(&path, text) {
        log::warn!("NLA «{rel}»: запись не удалась: {e}");
        return;
    }
    session.nla_saved_text = Some(text.to_string());
    if let Err(e) = world.load_nla_asset(rel) {
        log::warn!("NLA «{rel}»: мир не перечитал ассет: {e}");
    }
    session.browser.invalidate_asset(rel);
    log::info!("NLA-композиция «{rel}» сохранена");
}

/// Тело окна — общее для дока и плавающего окна. Черновик и состояние
/// редактора берём/возвращаем в сессию, чтобы не воевать с borrow'ом.
pub fn panel_body(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let Some(rel) = session.nla_editing.clone() else {
        ui.label("Нет ассета: двойной клик по .genla в браузере.");
        return;
    };
    ensure_draft(session, &rel);
    let mut draft = session.nla_draft.take();
    let mut st = std::mem::take(&mut session.nla_editor);
    body(ui, world, session, &mut draft, &mut st, &rel);
    session.nla_editor = st;
    session.nla_draft = draft;
}

fn body(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    draft: &mut Option<NlaAsset>,
    st: &mut NlaEditorState,
    rel: &str,
) {
    ui.label(rel.to_string());
    ui.add_space(4.0);
    let Some(asset) = draft.as_mut() else {
        ui.colored_label(
            egui::Color32::YELLOW,
            "Файл не читается как .genla (отсутствует или битый).",
        );
        if ui.button("↻ Повторить").clicked() {
            session.nla_draft_rel = None;
        }
        return;
    };
    // Проигрывание таймлайна окна: плейхед идёт по fps композиции.
    if st.playing {
        let dt = ui.ctx().input(|i| i.stable_dt);
        st.frame += dt * asset.fps.max(1) as f32;
        if st.frame >= asset.length_frames as f32 {
            st.frame %= asset.length_frames.max(1) as f32;
        }
    }
    // Выбор мог указывать на удалённое — гасим.
    match st.sel {
        NlaSel::Lane(li) if li >= asset.lanes.len() => st.sel = NlaSel::None,
        NlaSel::Strip(li, si) if li >= asset.lanes.len() || si >= asset.lanes[li].strips.len() => {
            st.sel = NlaSel::None;
        }
        _ => {}
    }
    st.frame = st.frame.clamp(0.0, asset.length_frames as f32);

    toolbar(ui, world, asset, st);
    if !st.skel_hint.is_empty() {
        ui.colored_label(egui::Color32::YELLOW, st.skel_hint.clone());
    }
    ui.separator();
    timeline(ui, world, asset, st);
    ui.separator();
    inspector(ui, world, asset, st);
    ui.separator();
    let Some(draft_text) = asset.to_genla_string().ok() else {
        ui.colored_label(egui::Color32::RED, "Сериализация .genla не удалась");
        return;
    };
    let dirty = session.nla_saved_text.as_deref() != Some(draft_text.as_str());
    ui.horizontal(|ui| {
        if ui
            .add_enabled(dirty, egui::Button::new("Сохранить"))
            .on_hover_text("Записать .genla и перечитать ассет в мир")
            .clicked()
        {
            save(world, session, rel, &draft_text);
        }
        if dirty {
            ui.colored_label(egui::Color32::YELLOW, "● не сохранено");
        }
        // Экспорт композиции в клип .gean (запекание — см. bake_gean).
        if ui
            .button("💾 .gean")
            .on_hover_text(
                "Запечь композицию в клип .gean: бинд-поза + монтаж, ключ на каждый \
                 кадр. Файл пишется рядом с источником меша (подхват в скин при \
                 перезагрузке меша) или рядом с .genla. ИК-цель «Мир» — как есть, \
                 «Сущность» — из текущего мира.",
            )
            .clicked()
        {
            st.gean_status = match bake_gean(world, session, asset, rel, st) {
                Ok(msg) => msg,
                Err(e) => e,
            };
        }
        if !st.gean_status.is_empty() {
            let ok = st.gean_status.starts_with("запечено");
            ui.colored_label(
                if ok {
                    egui::Color32::from_rgb(0x43, 0xc1, 0x78)
                } else {
                    egui::Color32::YELLOW
                },
                st.gean_status.clone(),
            );
        }
    });
}

/// Тулбар: транспорт, кадр/длина · fps, привязка скелета (текст / скины
/// мира / .gskel-файл), добавление дорожки и дорожек по костям.
fn toolbar(ui: &mut egui::Ui, world: &World, asset: &mut NlaAsset, st: &mut NlaEditorState) {
    // Две строки: скелет-блок (текст/мир/.gskel) не влезает в одну с
    // транспортом — вытеснял «＋ по костям» за край панели (страж видимости).
    ui.vertical(|ui| {
        ui.horizontal(|ui| {
            if ui.button("⏮").on_hover_text("В начало").clicked() {
                st.frame = 0.0;
            }
            if ui
                .button(if st.playing { "⏸" } else { "▶" })
                .on_hover_text("Играть/пауза таймлайна окна")
                .clicked()
            {
                st.playing = !st.playing;
            }
            if ui.button("⏭").on_hover_text("В конец").clicked() {
                st.frame = asset.length_frames as f32;
            }
            ui.add(
                egui::DragValue::new(&mut st.frame)
                    .speed(1.0)
                    .range(0.0..=asset.length_frames as f32),
            );
            ui.label(format!("/ {} · {} fps", asset.length_frames, asset.fps));
            ui.add(
                egui::DragValue::new(&mut asset.length_frames)
                    .speed(1)
                    .range(1..=100_000)
                    .prefix("длина "),
            );
            ui.add(
                egui::DragValue::new(&mut asset.fps)
                    .speed(1)
                    .range(1..=240)
                    .prefix("fps "),
            );
        });
        ui.horizontal(|ui| {
            // Привязка к скелету (как .gean — по имени): резолв клипов
            // clip-стрипов идёт по библиотеке скина меша с этим скелетом.
            // Три способа: ввести имя, выбрать скин мира, выбрать .gskel-ассет
            // (имя и кости берутся из файла — сразу строятся дорожки).
            ui.label("скелет:");
            let skel_resp =
                ui.add(egui::TextEdit::singleline(&mut asset.skeleton).desired_width(70.0));
            let mut lanes_trigger = skel_resp.changed() && !asset.skeleton.trim().is_empty();
            let world_skels: Vec<String> = {
                let mut v: Vec<String> = world
                    .skinned_instances()
                    .into_iter()
                    .filter_map(|(_, m)| world.meshes.skin_of(m).map(|s| s.skeleton.name.clone()))
                    .collect();
                v.sort();
                v.dedup();
                v
            };
            egui::ComboBox::from_id_salt(ui.id().with("nla_skel_world"))
                .selected_text("мир")
                .width(80.0)
                .show_ui(ui, |ui| {
                    for name in &world_skels {
                        if ui
                            .selectable_label(asset.skeleton.eq_ignore_ascii_case(name), name)
                            .clicked()
                        {
                            asset.skeleton = name.clone();
                            lanes_trigger = true;
                        }
                    }
                });
            match asset_pick_ui(
                ui,
                ui.id().with("nla_skel_asset"),
                &[crate::content_browser::AssetKind::Skeleton],
                st.skeleton_asset_rel.as_deref(),
            ) {
                PickChange::Assign(rel) => {
                    let path = format!("{}/{}", crate::asset_ids::ASSETS_ROOT, rel);
                    match graphon_render::gem::read_skeleton(std::path::Path::new(&path)) {
                        Ok((skel, _clips)) => {
                            asset.skeleton = skel.name.clone();
                            st.skeleton_asset_rel = Some(rel);
                            ensure_lanes_for_skeleton(asset, &skel);
                            st.skel_hint.clear();
                        }
                        Err(e) => st.skel_hint = format!("{rel}: {e}"),
                    }
                }
                PickChange::Clear => st.skeleton_asset_rel = None,
                PickChange::None => {}
            }
            if lanes_trigger {
                if let Some((_, skin)) = world_skin_mesh(world, &asset.skeleton) {
                    ensure_lanes_for_skeleton(asset, &skin.skeleton);
                    st.skel_hint.clear();
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .button("＋ по костям")
                    .on_hover_text(
                        "Дорожка на каждую кость скелета (пустая; добавляются только недостающие)",
                    )
                    .clicked()
                {
                    match resolve_skel(world, &asset.skeleton, st.skeleton_asset_rel.as_deref()) {
                        Ok(src) => {
                            ensure_lanes_for_skeleton(asset, &src.skeleton);
                            st.skel_hint.clear();
                        }
                        Err(e) => st.skel_hint = e,
                    }
                }
                if ui
                    .button("＋ Дорожка")
                    .on_hover_text("Новая дорожка с одним стрипом ключей")
                    .clicked()
                {
                    let n = asset.lanes.len() + 1;
                    asset.lanes.push(NlaLane {
                        name: format!("дорожка {n}"),
                        bone: "кость".into(),
                        solo: false,
                        mute: false,
                        strips: vec![NlaStrip {
                            name: "клип 1".into(),
                            channel: NlaChannel::Rot,
                            mode: NlaMode::Add,
                            kind: NlaKind::Keys,
                            start: 0,
                            end: (asset.length_frames / 4).max(1),
                            weight: 1.0,
                            axis: [0.0, 1.0, 0.0],
                            clip: String::new(),
                            noise: Default::default(),
                            envelope: Default::default(),
                            keys: vec![
                                graphon_render::nla::NlaKey(
                                    0.0,
                                    graphon_render::nla::NlaKeyValue::Scalar(0.0),
                                ),
                                graphon_render::nla::NlaKey(
                                    1.0,
                                    graphon_render::nla::NlaKeyValue::Scalar(10.0),
                                ),
                            ],
                            target: Default::default(),
                            pole: None,
                            chain: None,
                            aim_chain: None,
                            aim_forward: [0.0, 1.0, 0.0],
                        }],
                    });
                }
            });
        });
    });
}

/// Ряд таймлайна: дорожка или Σ-строка группы одной кости.
#[derive(Clone, Debug)]
enum Row {
    Lane(usize),
    /// Σ-строка: кость и индексы дорожек группы (подряд, одна кость).
    Sigma {
        bone: String,
        lanes: Vec<usize>,
    },
}

/// Представление рядов: дорожки идут как в lanes; после группы подряд
/// идущих дорожек одной кости с >1 клипом — Σ-строка (макет).
fn rows_of(asset: &NlaAsset) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut i = 0;
    while i < asset.lanes.len() {
        let bone = asset.lanes[i].bone.clone();
        let mut j = i;
        while j < asset.lanes.len() && asset.lanes[j].bone == bone {
            j += 1;
        }
        for li in i..j {
            rows.push(Row::Lane(li));
        }
        let clips: usize = asset.lanes[i..j].iter().map(|l| l.strips.len()).sum();
        if clips > 1 {
            rows.push(Row::Sigma {
                bone,
                lanes: (i..j).collect(),
            });
        }
        i = j;
    }
    rows
}

/// Скин для оценки Σ-кривых: первый скин мира, чей скелет совпадает с
/// привязкой ассета (или любой скин, если привязка пуста).
fn eval_ctx_of<'a>(world: &'a World, asset: &NlaAsset) -> Option<NlaEvalContext<'a>> {
    let mut any = None;
    for o in world.instances.iter() {
        let Some(skin) = world.meshes.skin_of(o.instance.mesh) else {
            continue;
        };
        let ctx = NlaEvalContext {
            skeleton: &skin.skeleton,
            clips: &skin.clips,
            bone_speeds: None,
            // Σ-превью кривых мира не знает — рантайм-цели ИК там молча
            // пропускаются (ИК-стрипы рисуются плоской полосой).
            ik_target: None,
            ik_overrides: None,
        };
        if asset.skeleton.is_empty() || skin.skeleton.name == asset.skeleton {
            return Some(ctx);
        }
        any.get_or_insert(ctx);
    }
    any
}

/// Авто-имена цепи ИК (два родителя от кости дорожки) — префилл
/// explicit-цепи при снятии «авто» в инспекторе стрипа. Скелет в мире
/// не найден — пустые строки (оценка такую цепь молча пропустит, пока
/// имена не заполнены).
fn prefill_ik_chain(world: &World, asset: &NlaAsset, bone: &str) -> [String; 3] {
    let empty = [String::new(), String::new(), String::new()];
    let Some(ctx) = eval_ctx_of(world, asset) else {
        return empty;
    };
    let skel = ctx.skeleton;
    let Some(end) = skel.joint_index_of(bone) else {
        return empty;
    };
    let Some(&knee) = skel.parents.get(end).filter(|p| **p >= 0) else {
        return empty;
    };
    let Some(&hip) = skel.parents.get(knee as usize).filter(|p| **p >= 0) else {
        return empty;
    };
    [
        skel.names[hip as usize].clone(),
        skel.names[knee as usize].clone(),
        skel.names[end].clone(),
    ]
}

/// Авто-имена цепи прицел-стрипа (подъём по родителям до корня, кап
/// `AIM_CHAIN_MAX`) — префилл explicit-цепи при снятии «авто».
fn prefill_aim_chain(world: &World, asset: &NlaAsset, bone: &str) -> Vec<String> {
    let Some(ctx) = eval_ctx_of(world, asset) else {
        return Vec::new();
    };
    let skel = ctx.skeleton;
    let Some(mut cur) = skel.joint_index_of(bone) else {
        return Vec::new();
    };
    let mut idx = vec![cur];
    while idx.len() < graphon_render::nla::AIM_CHAIN_MAX {
        let Some(&p) = skel.parents.get(cur) else {
            break;
        };
        if p < 0 {
            break;
        }
        cur = p as usize;
        idx.push(cur);
    }
    idx.reverse();
    idx.into_iter().map(|j| skel.names[j].clone()).collect()
}

/// Скин мира по имени скелета (регистронезависимо, как `machine_skin` в
/// machine_editor) — источник костей для авто-дорожек и скелета для бейка.
fn world_skin_mesh<'a>(
    world: &'a World,
    skeleton: &str,
) -> Option<(
    graphon_render::mesh::MeshId,
    &'a graphon_render::mesh::SkinAsset,
)> {
    let want = skeleton.trim();
    if want.is_empty() {
        return None;
    }
    world.skinned_instances().into_iter().find_map(|(_, mesh)| {
        let skin = world.meshes.skin_of(mesh)?;
        skin.skeleton
            .name
            .eq_ignore_ascii_case(want)
            .then_some((mesh, skin))
    })
}

/// Источник скелета для «＋ по костям» и «💾 .gean»: скин мира (с клипами
/// и каталогом источника меша для записи .gean), иначе .gskel из пикера.
struct ResolvedSkel {
    skeleton: graphon_render::anim::Skeleton,
    clips: Vec<graphon_render::anim::Clip>,
    /// Каталог записи .gean относительно ASSETS_ROOT (каталог источника меша).
    out_dir: Option<std::path::PathBuf>,
}

fn resolve_skel(
    world: &World,
    skeleton: &str,
    asset_rel: Option<&str>,
) -> Result<ResolvedSkel, String> {
    if let Some((mesh, skin)) = world_skin_mesh(world, skeleton) {
        let out_dir = world
            .meshes
            .name_of(mesh)
            .strip_prefix("file:")
            .and_then(|s| s.split('#').next())
            .and_then(|s| std::path::Path::new(s).parent().map(|p| p.to_path_buf()));
        return Ok(ResolvedSkel {
            skeleton: (*skin.skeleton).clone(),
            clips: (*skin.clips).clone(),
            out_dir,
        });
    }
    if let Some(rel) = asset_rel {
        let path = std::path::Path::new(crate::asset_ids::ASSETS_ROOT).join(rel);
        let (skel, clips, _, _, _, _) =
            graphon_render::gem::read_skeleton_full(&path).map_err(|e| format!("{rel}: {e}"))?;
        return Ok(ResolvedSkel {
            skeleton: skel,
            clips,
            out_dir: None,
        });
    }
    Err(format!(
        "скелет «{}» не найден: заспавньте персонажа в сцену или выберите .gskel",
        skeleton.trim()
    ))
}

/// Дорожка на каждую кость скелета, которой ещё нет (idempotent —
/// повторный вызов и повторный выбор скелета дублей не дают).
fn ensure_lanes_for_skeleton(asset: &mut NlaAsset, skeleton: &graphon_render::anim::Skeleton) {
    for name in &skeleton.names {
        if asset.lanes.iter().any(|l| l.bone == *name) {
            continue;
        }
        asset.lanes.push(NlaLane {
            name: name.clone(),
            bone: name.clone(),
            solo: false,
            mute: false,
            strips: Vec::new(),
        });
    }
}

/// «💾 .gean»: запечь композицию в клип. Файл пишется рядом с источником
/// меша — merge_anim_clip_sets подхватит его в skin.clips при загрузке
/// меша (живой редактор увидит клип после перезагрузки меша/сцены); если
/// скин взят из .gskel-файла — рядом с .genla. ИК-цель «Мир» печётся как
/// есть (пространство скелета = identity-инстанс), «Сущность» резолвится
/// по текущему миру; не найденная нода = стрип пропущен (как в рантайме).
fn bake_gean(
    world: &World,
    session: &mut EditorSession,
    asset: &NlaAsset,
    rel: &str,
    st: &NlaEditorState,
) -> Result<String, String> {
    if asset.skeleton.trim().is_empty() {
        return Err("укажите скелет: имя скина мира или .gskel из пикера".into());
    }
    let src = resolve_skel(world, &asset.skeleton, st.skeleton_asset_rel.as_deref())?;
    let stem = std::path::Path::new(rel)
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or("у .genla нет имени файла")?;
    let clip_name = crate::gem_convert::sanitize_file_part(stem);
    let ik_resolver = |_: &str, t: &NlaIkTarget| -> Option<glam::Vec3> {
        match t {
            NlaIkTarget::World { point } => Some(glam::Vec3::from(*point)),
            NlaIkTarget::Entity { node, offset } => {
                world.instances.iter().find(|x| x.name == *node).map(|g| {
                    g.instance
                        .transform
                        .transform_point3(glam::Vec3::from(*offset))
                })
            }
            // keys — внутри оценки; пин/скрипт в бейке не оверрайдятся.
            _ => None,
        }
    };
    let clip = graphon_render::nla::bake_clip(
        &clip_name,
        asset,
        &src.skeleton,
        &src.clips,
        Some(&ik_resolver),
    )?;
    let rel_dir = src.out_dir.clone().unwrap_or_else(|| {
        std::path::Path::new(rel)
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_default()
    });
    let rel_new = rel_dir.join(format!("{clip_name}.gean"));
    let path = std::path::Path::new(crate::asset_ids::ASSETS_ROOT).join(&rel_new);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    graphon_render::gem::write_anim_clip(
        &path,
        &clip.name,
        &src.skeleton.name,
        src.skeleton.num_joints() as u32,
        std::slice::from_ref(&clip),
        &[],
        &[Vec::new()],
    )?;
    crate::asset_ids::ensure_uid(&path, crate::asset_ids::MetaKind::AnimationClip);
    session
        .browser
        .invalidate_asset(&rel_new.to_string_lossy().replace('\\', "/"));
    log::info!("NLA «{rel}» запечена в «{}»", rel_new.display());
    Ok(format!("запечено: {}", rel_new.display()))
}

/// Тело таймлайна: левая колонка заголовков, правая — линейка и ряды.
/// Внешний вертикальный скролл; обе колонки рисуют одинаковый набор
/// rows_of (высоты совпадают построчно).
fn timeline(ui: &mut egui::Ui, world: &mut World, asset: &mut NlaAsset, st: &mut NlaEditorState) {
    let rows = rows_of(asset);
    // Высота по содержимому (с капом): иначе вертикальная ScrollArea
    // вытеснит инспектор и строку сохранения за клип-рект панели
    // (ловушка egui-layout-guard №1/2 — страж на «Удалить стрип»).
    let content_h = rows.len() as f32 * LANE_H + RULER_H + 6.0;
    egui::ScrollArea::vertical()
        .id_salt("nla_timeline")
        .auto_shrink([false, false])
        .max_height(content_h.min(400.0))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                // Левая колонка: угловая подпись + заголовки дорожек.
                ui.vertical(|ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(HEADER_W, RULER_H),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.label(
                                egui::RichText::new("ДОРОЖКИ · КОСТЬ · КЛИПЫ")
                                    .small()
                                    .weak(),
                            );
                        },
                    );
                    for row in &rows {
                        match row {
                            Row::Lane(li) => lane_header(ui, asset, *li, st),
                            Row::Sigma { bone, lanes } => sigma_header(ui, asset, bone, lanes),
                        }
                    }
                });
                // Правая колонка: линейка + ряды на всю оставшуюся ширину.
                ui.vertical(|ui| {
                    let w = (ui.available_width() - 8.0).max(120.0);
                    ruler(ui, asset, st, w);
                    for row in &rows {
                        match row {
                            Row::Lane(li) => lane_row(ui, asset, *li, st, w),
                            Row::Sigma { bone, lanes } => {
                                sigma_row(ui, world, asset, bone, lanes, st, w)
                            }
                        }
                    }
                });
            });
        });
}

/// Заголовок дорожки: имя · кость · число клипов · S/M.
fn lane_header(ui: &mut egui::Ui, asset: &mut NlaAsset, li: usize, st: &mut NlaEditorState) {
    let (name, bone, solo0, mute0) = {
        let lane = &asset.lanes[li];
        (lane.name.clone(), lane.bone.clone(), lane.solo, lane.mute)
    };
    let selected = st.sel == NlaSel::Lane(li);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(HEADER_W, LANE_H), egui::Sense::click());
    let painter = ui.painter_at(rect);
    painter.rect_filled(
        rect,
        0.0,
        if selected {
            crate::theme::ACCENT_FILL
        } else {
            ui.visuals().panel_fill
        },
    );
    if selected {
        painter.rect_stroke(
            egui::Rect::from_min_max(rect.min, egui::pos2(rect.min.x + 2.0, rect.max.y)),
            0.0,
            egui::Stroke::new(2.0, crate::theme::ACCENT),
            egui::StrokeKind::Inside,
        );
    }
    // Имя и чипы — в строку по центру высоты ряда.
    let mut cursor = egui::pos2(rect.min.x + 8.0, rect.center().y - 9.0);
    let galley = painter.layout_no_wrap(
        name,
        egui::FontId::proportional(13.0),
        ui.visuals().text_color(),
    );
    painter.galley(cursor, galley.clone(), egui::Color32::TRANSPARENT);
    cursor.x += galley.size().x.min(82.0) + 6.0;
    let chip = painter.layout_no_wrap(
        bone,
        egui::FontId::proportional(11.0),
        ui.visuals().weak_text_color(),
    );
    let chip_rect = egui::Rect::from_min_size(cursor, chip.size() + egui::vec2(10.0, 4.0));
    painter.rect_stroke(
        chip_rect,
        3.0,
        egui::Stroke::new(1.0, ui.visuals().weak_text_color()),
        egui::StrokeKind::Inside,
    );
    painter.galley(
        chip_rect.min + egui::vec2(5.0, 2.0),
        chip,
        egui::Color32::TRANSPARENT,
    );
    // Кнопки S/M — мини-виджеты поверх строки (справа).
    let solo_active = asset.any_solo();
    let mut solo = solo0;
    let mut mute = mute0;
    let btn_y = rect.center().y - 9.0;
    let solo_rect =
        egui::Rect::from_min_size(egui::pos2(rect.max.x - 48.0, btn_y), egui::vec2(18.0, 18.0));
    let mute_rect =
        egui::Rect::from_min_size(egui::pos2(rect.max.x - 26.0, btn_y), egui::vec2(18.0, 18.0));
    let solo_resp = ui.interact(
        solo_rect,
        ui.id().with(("nla_solo", li)),
        egui::Sense::click(),
    );
    let mute_resp = ui.interact(
        mute_rect,
        ui.id().with(("nla_mute", li)),
        egui::Sense::click(),
    );
    let paint_btn =
        |p: &egui::Painter, r: egui::Rect, text: &str, on: bool, dim: bool, col: egui::Color32| {
            p.rect_filled(
                r,
                4.0,
                if on {
                    col
                } else {
                    ui.visuals().extreme_bg_color
                },
            );
            if dim {
                p.rect_filled(r, 4.0, egui::Color32::from_black_alpha(120));
            }
            let g = p.layout_no_wrap(
                text.to_string(),
                egui::FontId::proportional(11.0),
                if on {
                    egui::Color32::WHITE
                } else {
                    ui.visuals().weak_text_color()
                },
            );
            p.galley(r.center() - g.size() / 2.0, g, egui::Color32::TRANSPARENT);
        };
    paint_btn(
        ui.painter(),
        solo_rect,
        "S",
        solo,
        solo_active && !solo,
        crate::theme::ACCENT,
    );
    paint_btn(
        ui.painter(),
        mute_rect,
        "M",
        mute,
        mute,
        egui::Color32::from_rgb(0xcf, 0x71, 0x07),
    );
    if solo_resp.clicked() {
        solo = !solo;
        if solo {
            mute = false;
        }
    }
    if mute_resp.clicked() {
        mute = !mute;
        if mute {
            solo = false;
        }
    }
    asset.lanes[li].solo = solo;
    asset.lanes[li].mute = mute;
    // Клик по строке (не по кнопкам) — выбор дорожки.
    if resp.clicked() && !solo_resp.clicked() && !mute_resp.clicked() {
        st.sel = NlaSel::Lane(li);
    }
}

/// Заголовок Σ-строки: «Σ кость · combined · N клипов».
fn sigma_header(ui: &mut egui::Ui, asset: &NlaAsset, bone: &str, lanes: &[usize]) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(HEADER_W, LANE_H), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, crate::theme::ACCENT_FILL.gamma_multiply(0.5));
    let clips: usize = lanes.iter().map(|li| asset.lanes[*li].strips.len()).sum();
    let g = painter.layout_no_wrap(
        format!("Σ {bone} · combined · {clips} клипов"),
        egui::FontId::proportional(12.0),
        ui.visuals().weak_text_color(),
    );
    painter.galley(
        egui::pos2(rect.min.x + 8.0, rect.center().y - g.size().y / 2.0),
        g,
        egui::Color32::TRANSPARENT,
    );
}

/// Линейка кадров со скраббингом плейхеда.
fn ruler(ui: &mut egui::Ui, asset: &NlaAsset, st: &mut NlaEditorState, w: f32) {
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(w, RULER_H), egui::Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, ui.visuals().extreme_bg_color);
    let len = asset.length_frames.max(1) as f32;
    let step = (len / 10.0).ceil().max(1.0);
    let mut f = 0.0;
    while f <= len {
        let x = rect.min.x + f / len * w;
        painter.line_segment(
            [egui::pos2(x, rect.max.y - 6.0), egui::pos2(x, rect.max.y)],
            egui::Stroke::new(1.0, ui.visuals().weak_text_color()),
        );
        if (f as u32) % (step as u32 * 2) == 0 {
            let g = painter.layout_no_wrap(
                format!("{}", f as u32),
                egui::FontId::proportional(10.0),
                ui.visuals().weak_text_color(),
            );
            painter.galley(
                egui::pos2(x + 2.0, rect.min.y + 2.0),
                g,
                egui::Color32::TRANSPARENT,
            );
        }
        f += step;
    }
    // Плейхед.
    let px = rect.min.x + st.frame / len * w;
    painter.line_segment(
        [egui::pos2(px, rect.min.y), egui::pos2(px, rect.max.y)],
        egui::Stroke::new(2.0, egui::Color32::from_rgb(0xe0, 0x34, 0x2f)),
    );
    if resp.dragged() || resp.clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            st.frame = ((pos.x - rect.min.x) / w * len).clamp(0.0, len);
            st.playing = false;
        }
    }
}

/// Ряд дорожки: призрачные линии вне клипов + стрипы с кривыми.
fn lane_row(ui: &mut egui::Ui, asset: &mut NlaAsset, li: usize, st: &mut NlaEditorState, w: f32) {
    let lane_clips_len = asset.lanes[li].strips.len();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, LANE_H), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    let len = asset.length_frames.max(1) as f32;
    let muted = asset.lanes[li].mute;
    let dimmed = asset.any_solo() && !asset.lanes[li].solo;
    let fx = |frame: f32| rect.min.x + frame / len * w;
    // Призрак: дорожка без клипов или промежутки между ними.
    let ghost = |p: &egui::Painter, from: f32, to: f32| {
        if to - from < 0.5 {
            return;
        }
        let y = rect.center().y;
        p.line_segment(
            [egui::pos2(fx(from), y), egui::pos2(fx(to), y)],
            egui::Stroke::new(
                1.0,
                ui.visuals()
                    .weak_text_color()
                    .gamma_multiply(if dimmed || muted { 0.2 } else { 0.6 }),
            ),
        );
    };
    if lane_clips_len == 0 {
        ghost(&painter, 0.0, len);
    } else {
        let mut cursor = 0.0f32;
        let strips: Vec<(f32, f32)> = asset.lanes[li]
            .strips
            .iter()
            .map(|s| (s.start as f32, s.end as f32))
            .collect();
        for (s0, s1) in strips {
            ghost(&painter, cursor, s0.min(len));
            cursor = s1.max(cursor);
        }
        ghost(&painter, cursor, len);
    }
    if muted || dimmed {
        painter.rect_filled(rect, 0.0, egui::Color32::from_black_alpha(120));
    }
    // Стрипы — как виджеты поверх ряда (клик — выбор).
    for si in 0..lane_clips_len {
        let (s0, s1, name, mode, channel, weight, kind, clip_name) = {
            let s = &asset.lanes[li].strips[si];
            (
                s.start as f32,
                s.end as f32,
                s.name.clone(),
                s.mode,
                s.channel,
                s.weight,
                s.kind,
                s.clip.clone(),
            )
        };
        let x0 = fx(s0).min(rect.max.x);
        let x1 = fx(s1).min(rect.max.x).max(x0 + 2.0);
        let strip_rect = egui::Rect::from_min_max(
            egui::pos2(x0, rect.min.y + 7.0),
            egui::pos2(x1, rect.max.y - 7.0),
        );
        let id = ui.id().with(("nla_strip", li, si));
        let resp = ui.interact(strip_rect, id, egui::Sense::click());
        let col = mode_color(mode);
        let selected = st.sel == NlaSel::Strip(li, si);
        let painter = ui.painter_at(strip_rect);
        painter.rect_filled(strip_rect, 5.0, col.gamma_multiply(0.16));
        painter.rect_stroke(
            strip_rect,
            5.0,
            egui::Stroke::new(1.0, col.gamma_multiply(0.55)),
            egui::StrokeKind::Inside,
        );
        painter.line_segment(
            [
                egui::pos2(strip_rect.min.x + 1.0, strip_rect.min.y + 1.0),
                egui::pos2(strip_rect.min.x + 1.0, strip_rect.max.y - 1.0),
            ],
            egui::Stroke::new(3.0, col),
        );
        // Кривая контента (огибающая × шум/ключи); clip — без кривой.
        paint_strip_curve(&painter, &asset.lanes[li].strips[si], strip_rect, col);
        // Подпись: имя + режим + вес (если влезает).
        if strip_rect.width() > 56.0 {
            let label = if kind == NlaKind::Clip {
                format!("{name} · {clip_name}")
            } else if kind == NlaKind::Ik {
                format!("{name} · ИК")
            } else if kind == NlaKind::Aim {
                format!("{name} · Прицел")
            } else {
                name.clone()
            };
            let g = painter.layout_no_wrap(
                label,
                egui::FontId::proportional(11.0),
                ui.visuals().text_color(),
            );
            painter.galley(
                egui::pos2(
                    strip_rect.min.x + 8.0,
                    strip_rect.center().y - g.size().y / 2.0,
                ),
                g,
                egui::Color32::TRANSPARENT,
            );
            let tail = if kind == NlaKind::Ik {
                format!("ИК {}", (weight * 100.0).round() as u32)
            } else if kind == NlaKind::Aim {
                format!("Прицел {}", (weight * 100.0).round() as u32)
            } else {
                format!(
                    "{}{} {}",
                    match channel {
                        NlaChannel::Loc => "LOC",
                        NlaChannel::Rot => "ROT",
                    },
                    match mode {
                        NlaMode::Add => "+",
                        NlaMode::Sub => "−",
                        NlaMode::Rep => "=",
                    },
                    (weight * 100.0).round() as u32,
                )
            };
            let gt = painter.layout_no_wrap(tail, egui::FontId::proportional(10.0), col);
            if strip_rect.width() > 56.0 + gt.size().x + 14.0 {
                painter.galley(
                    egui::pos2(
                        strip_rect.max.x - gt.size().x - 6.0,
                        strip_rect.center().y - gt.size().y / 2.0,
                    ),
                    gt,
                    egui::Color32::TRANSPARENT,
                );
            }
        }
        if selected {
            painter.rect_stroke(
                strip_rect.expand(1.5),
                5.0,
                egui::Stroke::new(2.0, crate::theme::ACCENT),
                egui::StrokeKind::Inside,
            );
        }
        if resp.clicked() {
            st.sel = NlaSel::Strip(li, si);
        }
    }
}

/// Кривая стрипа внутри прямоугольника: огибающая × контент (scale по высоте
/// ряда, ось посередине; для clip-стрипов не рисуется).
fn paint_strip_curve(p: &egui::Painter, strip: &NlaStrip, rect: egui::Rect, col: egui::Color32) {
    let mut pts = Vec::with_capacity(CURVE_SAMPLES + 1);
    let mut any = false;
    for i in 0..=CURVE_SAMPLES {
        let u = i as f32 / CURVE_SAMPLES as f32;
        let v = match strip_scalar_content(strip, u) {
            Some(v) => v,
            None => continue,
        };
        any = true;
        let env = strip.envelope.eval(u) * strip.weight;
        let norm = (v * env).clamp(-1.0, 1.0);
        pts.push(egui::pos2(
            rect.min.x + u * rect.width(),
            rect.center().y - norm * (rect.height() / 2.0 - 3.0),
        ));
    }
    if !any || pts.len() < 2 {
        return;
    }
    p.add(egui::Shape::line(
        pts,
        egui::Stroke::new(1.5, col.gamma_multiply(0.95)),
    ));
}

/// Σ-строка: итоговые кривые стека кости (rot — угол°, loc — длина),
/// нормированные по максимуму; оценка — той же evaluate_bone, что в Play,
/// по временному ассету из дорожек группы (как consecutive-группа макета).
fn sigma_row(
    ui: &mut egui::Ui,
    world: &World,
    asset: &NlaAsset,
    bone: &str,
    lanes: &[usize],
    st: &mut NlaEditorState,
    w: f32,
) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, LANE_H), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    let inner = rect.shrink2(egui::vec2(2.0, 7.0));
    let label;
    if let Some(ctx) = eval_ctx_of(world, asset) {
        let stack = NlaAsset {
            version: asset.version,
            skeleton: asset.skeleton.clone(),
            fps: asset.fps,
            length_frames: asset.length_frames,
            lanes: lanes.iter().map(|li| asset.lanes[*li].clone()).collect(),
        };
        let mut max_v = 1e-6f32;
        let mut rot_pts = Vec::with_capacity(CURVE_SAMPLES + 1);
        let mut loc_pts = Vec::with_capacity(CURVE_SAMPLES + 1);
        for i in 0..=CURVE_SAMPLES {
            let frame = i as f32 / CURVE_SAMPLES as f32 * asset.length_frames as f32;
            let (mut rv, mut lv) = (0.0f32, 0.0f32);
            if let Some(d) = stack.evaluate_bone(bone, NlaChannel::Rot, frame, &ctx) {
                if let graphon_render::nla::NlaDelta::Rot(q) = d {
                    rv = 2.0 * q.normalize().w.acos().to_degrees();
                }
            }
            if let Some(d) = stack.evaluate_bone(bone, NlaChannel::Loc, frame, &ctx) {
                if let graphon_render::nla::NlaDelta::Loc(v) = d {
                    lv = v.length();
                }
            }
            max_v = max_v.max(rv.abs()).max(lv.abs());
            rot_pts.push(rv);
            loc_pts.push(lv);
        }
        let mid = inner.center().y;
        painter.line_segment(
            [egui::pos2(inner.min.x, mid), egui::pos2(inner.max.x, mid)],
            egui::Stroke::new(1.0, ui.visuals().weak_text_color().gamma_multiply(0.5)),
        );
        let to_pts = |vals: &[f32]| -> Vec<egui::Pos2> {
            vals.iter()
                .enumerate()
                .map(|(i, v)| {
                    egui::pos2(
                        inner.min.x + i as f32 / CURVE_SAMPLES as f32 * inner.width(),
                        mid - v / max_v * (inner.height() / 2.0 - 2.0),
                    )
                })
                .collect()
        };
        p_line(
            &painter,
            to_pts(&rot_pts),
            egui::Color32::from_rgb(0x6e, 0xa3, 0xff),
        );
        p_line(
            &painter,
            to_pts(&loc_pts),
            egui::Color32::from_rgb(0x43, 0xc1, 0x78),
        );
        label = format!("Σ {bone} · rot° / loc · кадр {}", st.frame as u32);
    } else {
        label = format!("Σ {bone} · нет скина «{}» в мире", asset.skeleton);
    }
    let g = painter.layout_no_wrap(
        label,
        egui::FontId::proportional(10.0),
        ui.visuals().weak_text_color(),
    );
    painter.galley(
        egui::pos2(inner.min.x + 6.0, inner.min.y + 1.0),
        g,
        egui::Color32::TRANSPARENT,
    );
}

fn p_line(p: &egui::Painter, pts: Vec<egui::Pos2>, col: egui::Color32) {
    if pts.len() >= 2 {
        p.add(egui::Shape::line(
            pts,
            egui::Stroke::new(1.5, col.gamma_multiply(0.9)),
        ));
    }
}

/// Инспектор выбранного стрипа/дорожки (два режима, как в макете).
fn inspector(ui: &mut egui::Ui, world: &World, asset: &mut NlaAsset, st: &mut NlaEditorState) {
    match st.sel {
        NlaSel::None => {
            ui.label("Выберите стрип или дорожку.");
        }
        NlaSel::Lane(li) => lane_inspector(ui, asset, li),
        NlaSel::Strip(li, si) => strip_inspector(ui, asset, li, si, st, world),
    }
}

fn lane_inspector(ui: &mut egui::Ui, asset: &mut NlaAsset, li: usize) {
    // Копии полей для редактирования: заменяем в ассете после закрытия
    // замыканий (borrow панели против asset.lanes).
    let (mut name, mut bone, clips) = {
        let lane = &asset.lanes[li];
        (lane.name.clone(), lane.bone.clone(), lane.strips.len())
    };
    let mut add_strip = false;
    let mut remove = false;
    ui.horizontal(|ui| {
        ui.label("Дорожка:");
        ui.add(egui::TextEdit::singleline(&mut name).desired_width(120.0));
        ui.label("Кость:");
        ui.add(egui::TextEdit::singleline(&mut bone).desired_width(110.0));
        ui.label(format!("{clips} стрипов"));
        if ui
            .button("＋ Стрип")
            .on_hover_text("Добавить стрип в конец дорожки")
            .clicked()
        {
            add_strip = true;
        }
        if ui
            .button("Удалить дорожку")
            .on_hover_text("Убрать дорожку со всеми стрипами")
            .clicked()
        {
            remove = true;
        }
    });
    let lane = &mut asset.lanes[li];
    lane.name = name;
    lane.bone = bone;
    if add_strip {
        let start = lane
            .strips
            .last()
            .map(|s| s.end.min(asset.length_frames.saturating_sub(1)))
            .unwrap_or(0);
        lane.strips.push(NlaStrip {
            name: format!("клип {}", lane.strips.len() + 1),
            channel: NlaChannel::Rot,
            mode: NlaMode::Add,
            kind: NlaKind::Keys,
            start,
            end: (start + asset.length_frames / 4).min(asset.length_frames.max(start + 1)),
            weight: 1.0,
            axis: [0.0, 1.0, 0.0],
            clip: String::new(),
            noise: Default::default(),
            envelope: Default::default(),
            keys: vec![
                graphon_render::nla::NlaKey(0.0, graphon_render::nla::NlaKeyValue::Scalar(0.0)),
                graphon_render::nla::NlaKey(1.0, graphon_render::nla::NlaKeyValue::Scalar(10.0)),
            ],
            target: Default::default(),
            pole: None,
            chain: None,
            aim_chain: None,
            aim_forward: [0.0, 1.0, 0.0],
        });
    }
    if remove {
        // Выбор на удалённую дорожку погасит валидация в начале
        // следующего кадра (body).
        asset.lanes.remove(li);
    }
}

fn strip_inspector(
    ui: &mut egui::Ui,
    asset: &mut NlaAsset,
    li: usize,
    si: usize,
    st: &mut NlaEditorState,
    world: &World,
) {
    let lane_bone = asset.lanes[li].bone.clone();
    // Авто-имена цепи ИК (два родителя от кости дорожки) — префилл
    // explicit-цепи при снятии «авто»; считаем ДО мутабельного борроу.
    let ik_chain_prefill = prefill_ik_chain(world, asset, &lane_bone);
    let aim_chain_prefill = prefill_aim_chain(world, asset, &lane_bone);
    let strip = &mut asset.lanes[li].strips[si];
    let is_ik = strip.kind == NlaKind::Ik;
    let is_aim = strip.kind == NlaKind::Aim;
    ui.horizontal_wrapped(|ui| {
        ui.label("Стрип:");
        ui.add(egui::TextEdit::singleline(&mut strip.name).desired_width(90.0));
        ui.label(format!("кость «{lane_bone}»"));
        // Kind.
        ui.label("Тип:");
        for (k, name) in [
            (NlaKind::Clip, "Клип"),
            (NlaKind::Keys, "Ключи"),
            (NlaKind::Noise, "Шум"),
            (NlaKind::Ik, "ИК"),
            (NlaKind::Aim, "Прицел"),
        ] {
            if ui.selectable_label(strip.kind == k, name).clicked() {
                strip.kind = k;
            }
        }
        // Channel/Mode — только дельта-стрипам (ИК/прицел их не используют).
        if !is_ik && !is_aim {
            // Channel.
            ui.label("Канал:");
            for (c, name) in [(NlaChannel::Loc, "LOC"), (NlaChannel::Rot, "ROT")] {
                if ui.selectable_label(strip.channel == c, name).clicked() {
                    strip.channel = c;
                }
            }
            // Mode.
            ui.label("Режим:");
            for (m, name) in [
                (NlaMode::Add, "Add"),
                (NlaMode::Sub, "Sub"),
                (NlaMode::Rep, "Repl"),
            ] {
                if ui.selectable_label(strip.mode == m, name).clicked() {
                    strip.mode = m;
                }
            }
        }
        // Frames.
        ui.label("Кадры:");
        ui.add(egui::DragValue::new(&mut strip.start).speed(1).range(0..=strip.end.saturating_sub(1).max(0)));
        ui.label("–");
        ui.add(egui::DragValue::new(&mut strip.end).speed(1).range(strip.start.saturating_add(1)..=1_000_000));
        if strip.kind == NlaKind::Clip {
            ui.label("Клип:");
            ui.add(egui::TextEdit::singleline(&mut strip.clip).desired_width(110.0));
        }
        if strip.kind == NlaKind::Noise {
            ui.add(
                egui::DragValue::new(&mut strip.noise.seed)
                    .speed(1)
                    .range(1..=999_999)
                    .prefix("сид "),
            );
            ui.add(
                egui::DragValue::new(&mut strip.noise.freq)
                    .speed(0.1)
                    .range(0.5..=16.0)
                    .prefix("частота "),
            );
            ui.add(
                egui::DragValue::new(&mut strip.noise.oct)
                    .speed(1)
                    .range(1..=4)
                    .prefix("октавы "),
            );
            ui.add(
                egui::DragValue::new(&mut strip.noise.amp)
                    .speed(0.1)
                    .range(0.0..=90.0)
                    .prefix("ампл ° "),
            );
            ui.add(
                egui::DragValue::new(&mut strip.noise.speed_ref)
                    .speed(0.05)
                    .range(0.0..=100.0)
                    .prefix("гейт м/с "),
            )
            .on_hover_text(
                "Скоростной гейт: 0 — шум постоянен; иначе A·ss(|v_кости|/порог) — шум только пока кость движется",
            );
        }
        if !is_ik && !is_aim && strip.channel == NlaChannel::Rot {
            ui.label("Ось:");
            for (i, name) in ["x", "y", "z"].iter().enumerate() {
                ui.add(
                    egui::DragValue::new(&mut strip.axis[i])
                        .speed(0.02)
                        .range(-1.0..=1.0)
                        .prefix(format!("{name} ")),
                );
            }
        }
        // Огибающая.
        ui.label("Огибающая:");
        let mut preset = match &strip.envelope {
            graphon_render::nla::NlaEnvelope::Preset { preset } => *preset,
            graphon_render::nla::NlaEnvelope::Keys { .. } => EnvelopePreset::Flat,
        };
        egui::ComboBox::from_id_salt(ui.id().with("nla_env"))
            .selected_text(format!("{preset:?}"))
            .show_ui(ui, |ui| {
                for p in [
                    EnvelopePreset::Flat,
                    EnvelopePreset::Smooth,
                    EnvelopePreset::Decay,
                    EnvelopePreset::Ramp,
                    EnvelopePreset::Hold,
                    EnvelopePreset::Pulse,
                ] {
                    ui.selectable_value(&mut preset, p, format!("{p:?}"));
                }
            });
        if let graphon_render::nla::NlaEnvelope::Preset { preset: p } = &mut strip.envelope {
            *p = preset;
        }
    });
    // Вес — на своей строке: в хвосте плотного wrapped-ряда слайдер
    // схлопывается в ноль и подпись исчезает из кадра (ловушка узкого дока;
    // поймал страж «Вес» после добавления кнопки «Прицел» в селектор вида).
    ui.horizontal(|ui| {
        ui.add(egui::Slider::new(&mut strip.weight, 0.0..=1.0).text("Вес"));
    });
    // ИК/прицел-стрип: цель (ключи в пространстве скелета / точка мира /
    // сущность / скрипт; у ИК ещё «пин»), у ИК — полюс и цепь из трёх
    // костей, у прицела — цепь любой длины и ось «взгляда».
    if is_ik || is_aim {
        // «Пин» — FeetLock-семантика: у прицела не поддерживается.
        if is_aim && matches!(strip.target, NlaIkTarget::Pin { .. }) {
            strip.target = NlaIkTarget::Keys;
        }
        ui.horizontal_wrapped(|ui| {
            ui.label("Цель:");
            let mut sel = match &strip.target {
                NlaIkTarget::Keys => 0,
                NlaIkTarget::World { .. } => 1,
                NlaIkTarget::Entity { .. } => 2,
                NlaIkTarget::Runtime => 3,
                NlaIkTarget::Pin { .. } => 4,
            };
            let names: &[&str] = if is_ik {
                &["Ключи", "Мир", "Сущность", "Скрипт", "Пин"]
            } else {
                &["Ключи", "Мир", "Сущность", "Скрипт"]
            };
            for (i, name) in names.iter().enumerate() {
                if ui.selectable_label(sel == i, *name).clicked() {
                    sel = i;
                }
            }
            match sel {
                1 if !matches!(strip.target, NlaIkTarget::World { .. }) => {
                    strip.target = NlaIkTarget::World { point: [0.0; 3] };
                }
                2 if !matches!(strip.target, NlaIkTarget::Entity { .. }) => {
                    strip.target = NlaIkTarget::Entity {
                        node: String::new(),
                        offset: [0.0; 3],
                    };
                }
                3 => strip.target = NlaIkTarget::Runtime,
                4 if is_ik && !matches!(strip.target, NlaIkTarget::Pin { .. }) => {
                    strip.target = NlaIkTarget::Pin { floor_offset: 0.0 };
                }
                0 => strip.target = NlaIkTarget::Keys,
                _ => {}
            }
            match &mut strip.target {
                NlaIkTarget::Keys => {
                    ui.label("ключи стрипа — пространство скелета")
                        .on_hover_text("Цель — Vec3-ключи ниже; движется вместе с персонажем");
                }
                NlaIkTarget::World { point } => {
                    ui.label("мир:").on_hover_text(
                        "Статичная точка сцены: под уехавшим персонажем цель остаётся на месте",
                    );
                    for (i, name) in ["x", "y", "z"].iter().enumerate() {
                        ui.add(
                            egui::DragValue::new(&mut point[i])
                                .speed(0.02)
                                .prefix(format!("{name} ")),
                        );
                    }
                }
                NlaIkTarget::Entity { node, offset } => {
                    ui.label("нода:").on_hover_text(
                        "Имя ноды сцены; её позиция каждый кадр — цель (резолвит мир)",
                    );
                    ui.add(
                        egui::TextEdit::singleline(node)
                            .desired_width(90.0)
                            .hint_text("имя ноды"),
                    );
                    ui.label("смещ:");
                    for (i, name) in ["x", "y", "z"].iter().enumerate() {
                        ui.add(
                            egui::DragValue::new(&mut offset[i])
                                .speed(0.02)
                                .prefix(format!("{name} ")),
                        );
                    }
                }
                NlaIkTarget::Runtime => {
                    ui.label("цель из геймплея").on_hover_text(
                        "Нода графа поведения «Цель IK NLA» (имя этого стрипа в её теле); оверрайда нет — стрип молча пропускается",
                    );
                }
                NlaIkTarget::Pin { floor_offset } => {
                    ui.add(
                        egui::DragValue::new(floor_offset)
                            .speed(0.01)
                            .prefix("высота "),
                    )
                    .on_hover_text(
                        "Пин к полу: на входе в окно стрипа конец цепи прижимается к полу (рейкаст) + эта высота и держится, пока окно активно",
                    );
                }
            }
        });
        if is_ik {
            ui.horizontal_wrapped(|ui| {
                // Полюс: авто = None (сохранить текущий изгиб цепи).
                let mut auto_pole = strip.pole.is_none();
                ui.label("Полюс:");
                if ui.checkbox(&mut auto_pole, "авто").changed() {
                    strip.pole = if auto_pole {
                        None
                    } else {
                        Some([0.0, 0.0, 1.0])
                    };
                }
                if let Some(p) = &mut strip.pole {
                    for (i, name) in ["x", "y", "z"].iter().enumerate() {
                        ui.add(
                            egui::DragValue::new(&mut p[i])
                                .speed(0.02)
                                .prefix(format!("{name} ")),
                        );
                    }
                }
                // Цепь: авто = None (два родителя от кости дорожки).
                let mut auto_chain = strip.chain.is_none();
                ui.label("Цепь:");
                ui.label(format!("«{lane_bone}»")).on_hover_text(
                    "Конец цепи — кость дорожки; авто — верх/сустав поднимаются по родителям (на twist-костях задайте имена явно)",
                );
                if ui.checkbox(&mut auto_chain, "авто").changed() {
                    strip.chain = if auto_chain {
                        None
                    } else {
                        Some(ik_chain_prefill.clone())
                    };
                }
                if let Some(names) = &mut strip.chain {
                    for (i, hint) in ["верх", "сустав", "конец"].iter().enumerate() {
                        ui.add(
                            egui::TextEdit::singleline(&mut names[i])
                                .desired_width(70.0)
                                .hint_text(*hint),
                        );
                    }
                }
            });
        } else {
            // Цепь прицела: авто (родители до корня, кап AIM_CHAIN_MAX)
            // или явный список имён база→конец; ось «взгляда» конца.
            ui.horizontal_wrapped(|ui| {
                let mut auto_chain = strip.aim_chain.is_none();
                ui.label("Цепь:");
                ui.label(format!("«{lane_bone}»")).on_hover_text(
                    "Конец цепи — кость дорожки; авто — цепь поднимается по родителям до корня (кап)",
                );
                if ui.checkbox(&mut auto_chain, "авто").changed() {
                    strip.aim_chain = if auto_chain {
                        None
                    } else {
                        Some(aim_chain_prefill.clone())
                    };
                }
                if let Some(names) = &mut strip.aim_chain {
                    let mut remove = None;
                    for (i, n) in names.iter_mut().enumerate() {
                        ui.add(
                            egui::TextEdit::singleline(n)
                                .desired_width(64.0)
                                .hint_text("кость"),
                        );
                        if ui.small_button("×").clicked() {
                            remove = Some(i);
                        }
                    }
                    if let Some(i) = remove {
                        names.remove(i);
                    }
                    if ui.small_button("＋").clicked() {
                        names.push(String::new());
                    }
                }
                ui.label("Ось:").on_hover_text(
                    "Локальная ось «взгляда» концевого джойнта цепи (дефолт +Y)",
                );
                for (i, name) in ["x", "y", "z"].iter().enumerate() {
                    ui.add(
                        egui::DragValue::new(&mut strip.aim_forward[i])
                            .speed(0.02)
                            .prefix(format!("{name} ")),
                    );
                }
            });
        }
    }
    // Превью/правка: ключи — интерактивный канвас (клик — добавить,
    // драг — двигать, двойной клик — убрать); шум/клип — плоский превью;
    // ИК/прицел с целью-ключами — тот же канвас в vec3-режиме (оси цели).
    let sel_strip = &mut asset.lanes[li].strips[si];
    if sel_strip.kind == NlaKind::Keys {
        keys_editor(ui, sel_strip, st, false);
    } else if matches!(sel_strip.kind, NlaKind::Ik | NlaKind::Aim) && sel_strip.target.is_keys() {
        keys_editor(ui, sel_strip, st, true);
    } else {
        preview_canvas(ui, sel_strip);
    }
    ui.horizontal(|ui| {
        if ui.button("Удалить стрип").clicked() {
            asset.lanes[li].strips.remove(si);
        }
    });
}

/// Значение ключа как скаляр для канала: rot — Scalar, loc — компонента
/// оси `axis` из Vec3.
fn key_scalar(v: &graphon_render::nla::NlaKeyValue, axis: usize) -> Option<f32> {
    match v {
        graphon_render::nla::NlaKeyValue::Scalar(s) => Some(*s),
        graphon_render::nla::NlaKeyValue::Vec3(a) => Some(a[axis.min(2)]),
    }
}

/// Хит-тест точек ключей на канвасе (свободная fn — чтобы не держать
/// borrow замыкания на strip.keys во время мутаций).
fn key_hit(
    strip: &graphon_render::nla::NlaStrip,
    axis: usize,
    rect: egui::Rect,
    range: f32,
    pos: egui::Pos2,
) -> Option<usize> {
    strip.keys.iter().position(|k| {
        key_scalar(&k.1, axis)
            .map(|v| {
                let t = k.0.clamp(0.0, 1.0);
                let mid = rect.center().y;
                let p = egui::pos2(
                    rect.min.x + t * rect.width(),
                    mid - (v / range).clamp(-1.0, 1.0) * (rect.height() / 2.0 - 5.0),
                );
                p.distance(pos) < 7.0
            })
            .unwrap_or(false)
    })
}

/// Интерактивный канвас ключей стрипа. По оси X — t01, по Y — значение
/// (rot: градусы ±90; loc: юниты ±5 по выбранной оси). Клик по пустому
/// месту добавляет ключ, драг двигает, двойной клик убирает.
fn keys_editor(ui: &mut egui::Ui, strip: &mut NlaStrip, st: &mut NlaEditorState, force_vec3: bool) {
    let is_rot = strip.channel == NlaChannel::Rot && !force_vec3;
    let range = if is_rot { 90.0 } else { 5.0 };
    if !is_rot {
        // Ось компонента для loc (для ИК — ось цели).
        ui.horizontal(|ui| {
            ui.label(if force_vec3 {
                "Ось цели:"
            } else {
                "Ось ключа:"
            });
            for (i, name) in ["x", "y", "z"].iter().enumerate() {
                if ui.selectable_label(st.key_axis == i, *name).clicked() {
                    st.key_axis = i;
                }
            }
        });
    }
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(260.0, 84.0), egui::Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, ui.visuals().extreme_bg_color);
    let mid = rect.center().y;
    painter.line_segment(
        [egui::pos2(rect.min.x, mid), egui::pos2(rect.max.x, mid)],
        egui::Stroke::new(1.0, ui.visuals().weak_text_color().gamma_multiply(0.5)),
    );
    let to_pos = |t: f32, v: f32| {
        egui::pos2(
            rect.min.x + t.clamp(0.0, 1.0) * rect.width(),
            mid - (v / range).clamp(-1.0, 1.0) * (rect.height() / 2.0 - 5.0),
        )
    };
    // Драг/добавление/удаление.
    if resp.drag_started() {
        if let Some(pos) = resp.interact_pointer_pos() {
            st.key_drag = key_hit(strip, st.key_axis, rect, range, pos);
            if st.key_drag.is_none() {
                let t = ((pos.x - rect.min.x) / rect.width()).clamp(0.0, 1.0);
                let v = ((mid - pos.y) / (rect.height() / 2.0 - 5.0) * range).clamp(-range, range);
                strip.keys.push(graphon_render::nla::NlaKey(
                    t,
                    if is_rot {
                        graphon_render::nla::NlaKeyValue::Scalar(v)
                    } else {
                        let mut a = [0.0f32; 3];
                        a[st.key_axis.min(2)] = v;
                        graphon_render::nla::NlaKeyValue::Vec3(a)
                    },
                ));
                st.key_drag = Some(strip.keys.len() - 1);
            }
        }
    }
    if resp.dragged() {
        if let (Some(idx), Some(pos)) = (st.key_drag, resp.interact_pointer_pos()) {
            if let Some(k) = strip.keys.get_mut(idx) {
                k.0 = ((pos.x - rect.min.x) / rect.width()).clamp(0.0, 1.0);
                let v = ((mid - pos.y) / (rect.height() / 2.0 - 5.0) * range).clamp(-range, range);
                k.1 = if is_rot {
                    graphon_render::nla::NlaKeyValue::Scalar(v)
                } else {
                    let mut a = [0.0f32; 3];
                    a[st.key_axis.min(2)] = v;
                    graphon_render::nla::NlaKeyValue::Vec3(a)
                };
            }
        }
    }
    if resp.drag_stopped() {
        st.key_drag = None;
    }
    // Интерполяция ключей идёт по порядку вектора — держим по t.
    strip
        .keys
        .sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    if resp.double_clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            if let Some(idx) = key_hit(strip, st.key_axis, rect, range, pos) {
                if strip.keys.len() > 1 {
                    strip.keys.remove(idx);
                    st.key_drag = None;
                }
            }
        }
    }
    // Кривая по ключам (те же функции оценки, что и рантайм).
    if strip.keys.len() >= 2 {
        let mut pts = Vec::new();
        for i in 0..=CURVE_SAMPLES {
            let u = i as f32 / CURVE_SAMPLES as f32;
            if let Some(v) = strip_scalar_content(strip, u) {
                pts.push(to_pos(u, v));
            }
        }
        if pts.len() >= 2 {
            painter.add(egui::Shape::line(
                pts,
                egui::Stroke::new(1.5, mode_color(strip.mode)),
            ));
        }
    }
    // Точки ключей.
    for k in &strip.keys {
        if let Some(v) = key_scalar(&k.1, st.key_axis) {
            let p = to_pos(k.0, v);
            painter.circle_filled(p, 4.0, mode_color(strip.mode));
            painter.circle_stroke(p, 4.0, egui::Stroke::new(1.0, egui::Color32::WHITE));
        }
    }
}

/// Мини-канвас превью вклада стрипа (огибающая × контент × вес).
fn preview_canvas(ui: &mut egui::Ui, strip: &NlaStrip) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(220.0, 64.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, ui.visuals().extreme_bg_color);
    let mid = rect.center().y;
    painter.line_segment(
        [egui::pos2(rect.min.x, mid), egui::pos2(rect.max.x, mid)],
        egui::Stroke::new(1.0, ui.visuals().weak_text_color().gamma_multiply(0.5)),
    );
    let col = mode_color(strip.mode);
    let mut pts = Vec::new();
    for i in 0..=CURVE_SAMPLES {
        let u = i as f32 / CURVE_SAMPLES as f32;
        let base = match strip_scalar_content(strip, u) {
            Some(v) => v,
            None => 0.0,
        };
        let norm = (base * strip.envelope.eval(u) * strip.weight / strip.noise.amp.max(1.0))
            .clamp(-1.0, 1.0);
        pts.push(egui::pos2(
            rect.min.x + u * rect.width(),
            mid - norm * (rect.height() / 2.0 - 4.0),
        ));
    }
    painter.add(egui::Shape::line(pts, egui::Stroke::new(1.6, col)));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Сессия с черновиком NLA (без диска): дорожка с ключами + шумом,
    /// выбран стрип — инспектор в режиме стрипа.
    fn session_with_draft() -> (EditorSession, World) {
        let mut session = crate::editor::test_session();
        let mut asset = NlaAsset::new_empty();
        asset.skeleton = "мини".into();
        asset.lanes.push(NlaLane {
            name: "база".into(),
            bone: "кончик".into(),
            solo: false,
            mute: false,
            strips: vec![
                NlaStrip {
                    name: "шаг".into(),
                    channel: NlaChannel::Loc,
                    mode: NlaMode::Add,
                    kind: NlaKind::Keys,
                    start: 0,
                    end: 40,
                    weight: 1.0,
                    axis: [0.0, 1.0, 0.0],
                    clip: String::new(),
                    noise: Default::default(),
                    envelope: Default::default(),
                    keys: vec![
                        graphon_render::nla::NlaKey(
                            0.0,
                            graphon_render::nla::NlaKeyValue::Vec3([0.0; 3]),
                        ),
                        graphon_render::nla::NlaKey(
                            1.0,
                            graphon_render::nla::NlaKeyValue::Vec3([1.0, 0.0, 0.0]),
                        ),
                    ],
                    target: Default::default(),
                    pole: None,
                    chain: None,
                    aim_chain: None,
                    aim_forward: [0.0, 1.0, 0.0],
                },
                NlaStrip {
                    name: "дрожь".into(),
                    channel: NlaChannel::Rot,
                    mode: NlaMode::Add,
                    kind: NlaKind::Noise,
                    start: 20,
                    end: 90,
                    weight: 0.5,
                    axis: [0.0, 1.0, 0.0],
                    clip: String::new(),
                    noise: graphon_render::nla::NlaNoise {
                        seed: 7,
                        freq: 4.0,
                        oct: 3,
                        amp: 8.0,
                        speed_ref: 0.0,
                    },
                    envelope: Default::default(),
                    keys: Vec::new(),
                    target: Default::default(),
                    pole: None,
                    chain: None,
                    aim_chain: None,
                    aim_forward: [0.0, 1.0, 0.0],
                },
            ],
        });
        session.nla_editing = Some("anims/тест.genla".into());
        session.nla_draft = Some(asset);
        session.nla_draft_rel = Some("anims/тест.genla".into());
        session.nla_saved_text = None;
        session.nla_editor = NlaEditorState {
            sel: NlaSel::Strip(0, 1),
            frame: 52.0,
            playing: false,
            key_axis: 0,
            key_drag: None,
            skeleton_asset_rel: None,
            skel_hint: String::new(),
            gean_status: String::new(),
        };
        let world = World::from_scene_in(
            &crate::scene::SceneData::empty(),
            &crate::asset_ids::AssetRegistry::empty(),
        );
        (session, world)
    }

    fn texts_of(run: egui::FullOutput) -> Vec<String> {
        run.shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect()
    }

    /// Страж видимости (скилл egui-layout-guard): док-вариант. Опорные
    /// подписи — снизу сгиба: инспектор стрипа + строка сохранения.
    #[test]
    fn nla_editor_visible_headless_docked() {
        let (mut session, mut world) = session_with_draft();
        session.nla_window_open = true;
        session.nla_window_docked = true;
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                docked_ui(ui, &mut world, &mut session);
            });
        });
        full.textures_delta.clear();
        let texts = texts_of(full);
        for needle in [
            "Удалить стрип",
            "Вес",
            "Кадры",
            "Сохранить",
            "Дорожка",
            "Σ",
            "💾 .gean",
            "＋ по костям",
        ] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "контент «{needle}» пропал из кадра: {texts:?}"
            );
        }
    }

    /// Плавающий вариант: первый прогон — sizing-пасс, проверяем второй
    /// (скилл egui-layout-guard, ловушка 3).
    #[test]
    fn nla_editor_visible_headless_floating() {
        let (mut session, mut world) = session_with_draft();
        session.nla_window_open = true;
        session.nla_window_docked = false;
        let ctx = egui::Context::default();
        let run = |session: &mut EditorSession, world: &mut World| -> Vec<String> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    float_ui(ui, world, session);
                });
            });
            full.textures_delta.clear();
            texts_of(full)
        };
        let _ = run(&mut session, &mut world);
        let texts = run(&mut session, &mut world);
        for needle in ["Удалить стрип", "Вес", "Сохранить", "Дорожка", "💾 .gean"]
        {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "контент «{needle}» пропал из кадра: {texts:?}"
            );
        }
    }

    /// «＋ по костям»: дорожка на каждую кость, дублей нет, имеющиеся
    /// дорожки (в т.ч. с переименованной костью) не трогаем.
    #[test]
    fn ensure_lanes_appends_only_missing_bones() {
        let mut asset = NlaAsset::new_empty();
        asset.lanes.push(NlaLane {
            name: "ручная".into(),
            bone: "рука".into(),
            solo: false,
            mute: false,
            strips: Vec::new(),
        });
        let skeleton = graphon_render::anim::Skeleton {
            name: "мини".into(),
            parents: vec![-1, 0, 1],
            names: vec!["корень".into(), "рука".into(), "кисть".into()],
            rest_local: vec![graphon_render::anim::LocalTransform::default(); 3],
            inverse_binds: vec![glam::Mat4::IDENTITY; 3],
        };
        ensure_lanes_for_skeleton(&mut asset, &skeleton);
        assert_eq!(asset.lanes.len(), 3, "ручная дорожка «рука» не дублируется");
        assert_eq!(
            asset.lanes[0].name, "ручная",
            "имеющаяся дорожка не тронута"
        );
        assert!(asset
            .lanes
            .iter()
            .any(|l| l.bone == "кисть" && l.strips.is_empty()));
        // Повтор — idempotent.
        ensure_lanes_for_skeleton(&mut asset, &skeleton);
        assert_eq!(asset.lanes.len(), 3);
    }

    /// Сессия с ИК-стрипом (выбран): инспектор в ИК-режиме.
    fn session_with_ik_strip() -> (EditorSession, World) {
        let (mut session, world) = session_with_draft();
        let s = &mut session.nla_draft.as_mut().unwrap().lanes[0].strips[1];
        s.kind = NlaKind::Ik;
        s.target = NlaIkTarget::Keys;
        s.keys = vec![
            graphon_render::nla::NlaKey(
                0.0,
                graphon_render::nla::NlaKeyValue::Vec3([0.0, 1.0, 0.0]),
            ),
            graphon_render::nla::NlaKey(
                1.0,
                graphon_render::nla::NlaKeyValue::Vec3([1.0, 1.0, 0.0]),
            ),
        ];
        (session, world)
    }

    const IK_NEEDLES: &[&str] = &["Цель:", "Полюс:", "Цепь:", "Ось цели:", "Удалить стрип"];

    /// Страж ИК-секции инспектора стрипа (скилл egui-layout-guard):
    /// док-вариант. Опорные подписи — снизу сгиба: полюс/цепь, канвас
    /// ключей цели, кнопка удаления. Фаза 2: цель «Пин» — поле высоты.
    #[test]
    fn nla_editor_ik_strip_visible_headless_docked() {
        let (mut session, mut world) = session_with_ik_strip();
        session.nla_window_open = true;
        session.nla_window_docked = true;
        let ctx = egui::Context::default();
        let run = |session: &mut EditorSession, world: &mut World| -> Vec<String> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    docked_ui(ui, world, session);
                });
            });
            full.textures_delta.clear();
            texts_of(full)
        };
        let texts = run(&mut session, &mut world);
        for needle in IK_NEEDLES {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "ИК-контент «{needle}» пропал из кадра: {texts:?}"
            );
        }
        // Фаза 2: цель «Пин» — в строке цели появляется «высота».
        session.nla_draft.as_mut().unwrap().lanes[0].strips[1].target =
            NlaIkTarget::Pin { floor_offset: 0.05 };
        let texts = run(&mut session, &mut world);
        assert!(
            texts.iter().any(|t| t.contains("высота")),
            "поле высоты пина пропало: {texts:?}"
        );
        // Фаза 3: вид «Прицел» с явной цепью — поля имён костей и ось.
        let s = &mut session.nla_draft.as_mut().unwrap().lanes[0].strips[1];
        s.kind = NlaKind::Aim;
        s.target = NlaIkTarget::Keys;
        s.aim_chain = Some(vec!["root".into(), "head".into()]);
        let texts = run(&mut session, &mut world);
        for needle in [
            "Цепь:",
            "Ось:",
            "root",
            "head",
            "Ось цели:",
            "Удалить стрип",
        ] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "прицел-контент «{needle}» пропал из кадра: {texts:?}"
            );
        }
    }

    /// Плавающий вариант стража ИК-секции: первый прогон — sizing-пасс,
    /// проверяем второй (скилл egui-layout-guard, ловушка 3).
    #[test]
    fn nla_editor_ik_strip_visible_headless_floating() {
        let (mut session, mut world) = session_with_ik_strip();
        session.nla_window_open = true;
        session.nla_window_docked = false;
        let ctx = egui::Context::default();
        let run = |session: &mut EditorSession, world: &mut World| -> Vec<String> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    float_ui(ui, world, session);
                });
            });
            full.textures_delta.clear();
            texts_of(full)
        };
        let _ = run(&mut session, &mut world);
        let texts = run(&mut session, &mut world);
        for needle in IK_NEEDLES {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "ИК-контент «{needle}» пропал из кадра: {texts:?}"
            );
        }
        // Фаза 2: цель «Пин» — в строке цели появляется «высота».
        session.nla_draft.as_mut().unwrap().lanes[0].strips[1].target =
            NlaIkTarget::Pin { floor_offset: 0.05 };
        let _ = run(&mut session, &mut world);
        let texts = run(&mut session, &mut world);
        assert!(
            texts.iter().any(|t| t.contains("высота")),
            "поле высоты пина пропало: {texts:?}"
        );
        // Фаза 3: вид «Прицел» с явной цепью — поля имён костей и ось.
        let s = &mut session.nla_draft.as_mut().unwrap().lanes[0].strips[1];
        s.kind = NlaKind::Aim;
        s.target = NlaIkTarget::Keys;
        s.aim_chain = Some(vec!["root".into(), "head".into()]);
        let _ = run(&mut session, &mut world);
        let texts = run(&mut session, &mut world);
        for needle in [
            "Цепь:",
            "Ось:",
            "root",
            "head",
            "Ось цели:",
            "Удалить стрип",
        ] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "прицел-контент «{needle}» пропал из кадра: {texts:?}"
            );
        }
    }
}
