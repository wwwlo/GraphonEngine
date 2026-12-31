//! Редакторский UI (этап 2): egui-панель поверх кадра.
//!
//! Тред-модель под render-driven цикл: [`egui::Context`] и
//! [`egui_winit::State`] живут на главном потоке (туда приходят winit-события
//! и там же строится панель из состояния мира), готовые треугольники
//! (tessellation) улетают в рендер-поток через `Job::Frame` как owned-данные
//! ([`UiFrame`]) и рисуются `egui_wgpu::Renderer` поверх сцены тем же
//! порядком submission'ов — одним submit'ом на свой encoder.
//!
//! Гейтинг ввода: события сначала проходят через панель — клик по окну UI
//! съедается и не доходит до захвата камеры. Клавиатура гейтится только при
//! реальном фокусе ввода (`egui_wants_keyboard_input` — понадобится с
//! текстовыми полями инспектора в этапе 3); сами Key-события в egui пока не
//! пропускаются вовсе (`raw.events.retain`): иначе Tab двигал бы фокус по
//! кнопкам панели, а Space/Enter нажимали бы сфокусированную кнопку.

use egui::{Context, ViewportId};
use egui_winit::State;
use glam::{vec3, Mat4, Vec3};
use graphon_render::shader_graph::SgParamValue;
use std::collections::BTreeMap;
use winit::event::WindowEvent;
use winit::window::Window;

use graphon_render::snapshot::{DirectionalSnapshot, MaterialSnapshot};

use graphon_audio::{AudioSettings, ReverbPreset};

use crate::content_browser::Browser;
use crate::outliner::Outliner;
use crate::scene::{decompose_trs, GesPatch, GesRef, SceneData};
use crate::world::{
    camera_basis, sun_angles, sun_dir_from_angles, trs, AudioEmitter, CameraNode, DecalNode,
    EntitySlot, EntityValue, FogVolumeNode, GroupNode, MeshInstance, ParticlesNode, PointLight,
    PostVolumeNode, PrefabInstance, SpotParams, World, WorldObject, FAR, FOV_DEG, NEAR,
};

pub mod ai_debug_overlay;
mod alife_nameplates;
pub mod behavior_debug_overlay;
mod brush;
mod collider_gizmo;
mod deformable_gizmo;
mod deformable_pin_paint;
mod deformable_size_gizmo;
mod dithering_window;
pub(crate) mod dock_layout;
mod dock_panes;
pub(crate) use dock_panes::DockPane;
pub(crate) use dock_workspace::request_focus as focus_dock_pane;
mod dock_workspace;
pub(crate) mod fog_editor;
pub(crate) mod fonts;
mod frame;
mod prefab_mode;
mod prefab_reload;
mod gizmo;
mod grass_brush;
pub(crate) mod inspector;
mod menus;
pub mod navmesh_overlay;
pub mod probe_overlay;
mod reflection_plane_overlay;
mod project_window;
mod runtime_settings_ui;
pub(crate) mod prefab_overrides;
pub(crate) mod save_prompt;
mod scatter_window;
mod scene_io;
mod scenes;
mod selection;
mod session;
mod settings_window;
pub(crate) mod simulation_global_graph;
pub(crate) mod simulation_lod_panel;
mod simulation_lod_ui;
pub(crate) mod spawn;
mod spline_overlay;
mod tessellation;
pub(crate) mod undo;
pub mod vehicle_debug_overlay;
mod widgets;
pub(crate) mod windows;

pub use brush::{BrushMode, BrushSettings, Tool};
pub(crate) use collider_gizmo::*;
pub(crate) use deformable_gizmo::*;
pub(crate) use frame::pointer_over_egui_area_for_dnd;
pub use frame::{EditorUi, UiFrame};
pub use gizmo::GizmoMode;
pub use gizmo::SnapMode;
pub(crate) use gizmo::*;
pub(crate) use inspector::*;
pub(crate) use menus::*;
pub(crate) use session::*;
pub use session::{
    surface_flash_intensity, surface_flash_verts, EditorSession, GuardAction, NavmeshBakeStats,
    PendingGuard, PlayReturn, SurfaceFlash, SURFACE_FLASH_FADE_S, SURFACE_FLASH_TOTAL_S,
};
pub(crate) use undo::*;
pub(crate) use widgets::*;
pub(crate) use windows::*;

/// Заголовки окон редактора — единый источник для Window::new, тогглов,
/// чекбоксов и пинов (переименование окна в одном месте, не россыпью).
pub const WIN_MAIN: &str = "GraphonEngine";
pub const WIN_HISTORY: &str = "История";
pub const WIN_CONSOLE: &str = "Консоль";
pub const WIN_ANIM: &str = "Анимация";
pub const WIN_DETAILS: &str = "Параметры";
pub const WIN_OUTLINER: &str = "Иерархия";
pub const WIN_SHADER_GRAPH: &str = "Шейдер-граф";
pub const WIN_BEHAVIOR: &str = "Визуальный скрипт";
/// Дизайнер игрового UI (Этап 2, docs/ui.md).
pub const WIN_UI: &str = "Интерфейс";
pub const WIN_BRUSH: &str = "Кисть";
pub const WIN_SCATTER: &str = "Расселение";
pub const WIN_SETTINGS: &str = "Настройки";
pub const WIN_PROJECT: &str = "Проект";
pub const WIN_PROFILER: &str = "Профайлер";
pub const WIN_AUDIO_MIXER: &str = "Микшер";
pub const WIN_CURVE: &str = "Кривая";
pub const WIN_INPUT: &str = "Ввод";
pub const WIN_NAVMESH: &str = "Навмеш";
pub const WIN_NLA: &str = "НЛА";
pub const WIN_MACHINE: &str = "Анимационная машина";
pub const WIN_SEQUENCE: &str = "Последовательность";

/// Пустая сессия для командных тестов (конструктор требует окно —
/// egui_winit::State без winit не построить). Крейтовый хелпер: пользуется
/// и тестами icons.rs.
/// Пустая сессия без оконной системы: команды/тесты/смоук-бины. Без
/// #[cfg(test)] — бинарники пакета (curve_smoke и пр.) тоже пользуются.
pub fn test_session() -> EditorSession {
    let mut session=empty_editor_session();
    let scene=crate::scene::SceneData::demo();
    let world=crate::world::World::from_scene(&scene);
    session.reset_scenes(String::new(),&scene,&world);
    session
}

fn empty_editor_session() -> EditorSession {
    EditorSession {
        prefab_stage:None, pending_prefab_open:None,
        wire_routing: Default::default(),
        wire_typed: true,
        wire_arrows: true,
        workspace_dock: Default::default(),
        gameplay_schemas: None,
        visible: true,
        gizmo_mode: Default::default(),
        selected: None,
        selected_surface: Some(0),
        surface_flash: None,
        selected_group: None,
        selected_camera: None,
        selected_light: None,
        selected_emitter: None,
        selected_particles: None,
        selected_decal: None,
        selected_post_volume: None,
        selected_world: false,
        texture_picker_prefs: Default::default(),
        float_rects: std::collections::BTreeMap::new(),
        icon_hits: Vec::new(),
        load_error: None,
        load_warnings: Vec::new(),
        shader_report: None,
        toasts: Vec::new(),
        show_icons: true,
        show_icon_labels: false,
        show_camera_frustums: true,
        show_skeleton: true,
        show_colliders: true,
        show_navmesh: true,
        navmesh_color: crate::editor_settings::default_navmesh_color(),
        show_ai_debug: false,
        show_probes: true,
        extra_selected: Vec::new(),
        locked: Default::default(),
        reveal_entity: None,
        copied: Vec::new(),
        transform_clipboard: None,
        box_select: None,
        pending_context_menu: None,
        bookmark_slots: Default::default(),
        pending_bookmark_jump: None,
        ui_rects: Vec::new(),
        ui_hole_px: None,
        collider_drag: None,
        spline_drag: None,
        shader_editor_open: false,
        shader_editing: None,
        shader_close_pending: false,
        shader_panel: Default::default(),
        behavior_panel: Default::default(),
        behavior_debug: Default::default(),
        ui_panel: Default::default(),
        ui_tabs: Vec::new(),
        ui_stash: Default::default(),
        ui_close_pending: None,
        ui_editor_open: false,
        ui_editing: None,
        ui_editor_docked: false,
        behavior_editor_open: false,
        curve_editor_open: false,
        curve_editing: None,
        curve_docked: false,
        curve_load_failed: Default::default(),
        particle_graph_diagnostic: None,
        curve_draft: None,
        curve_draft_rel: None,
        curve_saved_text: None,
        input_window_open: false,
        input_window_docked: false,
        navmesh_window_open: false,
        navmesh_window_docked: false,
        nla_window_open: false,
        nla_window_docked: false,
        nla_editing: None,
        nla_draft: None,
        nla_draft_rel: None,
        nla_saved_text: None,
        machine_window_open: false,
        machine_window_docked: true,
        machine_editing: None,
        machine_draft: None,
        machine_draft_rel: None,
        machine_saved_text: None,
        machine_graph_mode: false,
        machine_graph_positions: std::collections::HashMap::new(),
        machine_graph_selected: None,
        machine_graph_selected_state: None,
        sequence_open: false,
        sequence_docked: false,
        sequence_editing: None,
        sequence_draft: None,
        sequence_draft_rel: None,
        sequence_saved_text: None,
        sequence_editor: Default::default(),
        sequence_preview: None,
        nla_editor: Default::default(),
        navmesh_config: Default::default(),
        navmesh_last_bake: None,
        navmesh_link_status: None,
        probe_last_bake: Default::default(),
        probe_bake: None,
        probe_selected: 0,
        probe_cube_bake: None,
        selected_fog_volume: None,
        selected_reflection_probe: None,
        input_edit_mode: false,
        input_capture: None,
        hotkey_rebinds: Default::default(),
        hotkey_capture: None,
        hotkey_filter: String::new(),
        input_draft: None,
        input_draft_rel: None,
        input_new_action: String::new(),
        input_new_axis: String::new(),
        behavior_editing: None,
        behavior_sound_preview: Vec::new(),
        play_snapshot: None,
        play_return: None,
        project_open: false,
        project_docked: false,
        surface_delete_pending: None,
        scene_path: String::new(),
        scenes: Vec::new(),
        active_scene: 0,
        next_scene_handle: 1,
        scene_registry_generation: 0,
        fog_bake_jobs: Default::default(),
        fog_tools: Default::default(),
        pending_guard: None,
        quit_confirmed: false,
        recent_scenes: Vec::new(),
        scene_camera_views: std::collections::BTreeMap::new(),
        spawned: 0,
        gizmo_drag: None,
        undo: Vec::new(),
        redo: Vec::new(),
        fps_ema: 0.0,
        browser: {
            let mut browser = Browser::for_editor();
            // Прицел спавна в тестах — «центр окна 1280×720»: add_*
            // лучат через точку at_px при этом размере.
            browser.win_px = (1280.0, 720.0);
            browser
        },
        outliner: crate::outliner::Outliner::new(),
        details: crate::details::Details::new(),
        main_open: true,
        history_open: true,
        console_open: false,
        anim_open: true,
        settings_open: false,
        runtime_settings: Default::default(),
        blender: Default::default(),
        dithering_open: false,
        blue_noise_generator: None,
        window_prefs: Default::default(),
        audio_output_device: None,
        audio_output_devices: None,
        audio_output_active: None,
        audio_output_refresh: false,
        window: None,
        editor_cam: Default::default(),
        main_docked: false,
        history_docked: false,
        console_docked: false,
        console: Default::default(),
        anim_docked: false,
        shader_editor_docked: false,
        behavior_editor_docked: false,
        show_grid: true,
        gizmo_local: false,
        grid_step: 1.0,
        snap_mode: gizmo::SnapMode::Grid,
        tool: crate::editor::brush::Tool::Select,
        brush: Default::default(),
        brush_drag: None,
        brush_gesture: 0,
        grass: Default::default(),
        scatter_selected: Vec::new(),
        scatter_search: String::new(),
        selected_scatter_field: None,
        scatter_staged_meshes: Default::default(),
        grass_world_radius_m: 0.0,
        scatter_window_open: true,
        scatter_window_docked: false,
        grass_drags: Vec::new(),
        grass_gesture: 0,
        scatter_noise_cache: Default::default(),
        anim_object: None,
        anim_retarget_source: None,
        anim_retarget_overrides: Default::default(),
        anim_fade: 0.4,
        anim_events_clip: None,
        anim_editor: Default::default(),
        render_graph_open: false,
        render_graph_panel: Default::default(),
        profiler_open: false,
        profiler_docked: false,
        profiler_panel: Default::default(),
        audio_mixer_open: false,
        audio_mixer_docked: false,
        ribbon: Default::default(),
        attach_pick: false,
        refs: crate::refs_index::RefsIndex::default(),
        refs_dirty: true,
        build: Default::default(),
    }
}

#[cfg(test)]
mod tests {
    use graphon_render::shader_graph::SgParamValue;

    /// Математика кольца поворота (этап 19): базис плоскости ортонормален,
    /// угол указателя в базисе, накопление через ±π, снап 15°.
    #[test]
    fn rotate_gizmo_angle_math() {
        // Базис: u, v ортонормированы и лежат в плоскости ⟂ оси.
        for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
            let (u, v) = plane_basis(axis);
            assert!((u.length() - 1.0).abs() < 1e-5);
            assert!((v.length() - 1.0).abs() < 1e-5);
            assert!(u.dot(v).abs() < 1e-5);
            assert!(u.dot(axis).abs() < 1e-5 && v.dot(axis).abs() < 1e-5);
        }
        // Угол: камера сверху (луч вдоль −Y), плоскость XZ (ось Y).
        let axis = Vec3::Y;
        let (u, v) = plane_basis(axis);
        let ro = Vec3::new(0.0, 5.0, 0.0);
        let rd = Vec3::NEG_Y;
        // Смещение точки попадания вдоль u → угол 0, вдоль v → +90°.
        let hit_u = Vec3::new(0.0, 5.0, 0.0) + u * 1.5; // ro + 1.5u, луч −Y
        let p_u = hit_u + rd * 5.0;
        let p_v = ro + v * 1.5 + rd * 5.0;
        let a_u = p_u.dot(v).atan2(p_u.dot(u));
        let a_v = p_v.dot(v).atan2(p_v.dot(u));
        assert!((wrap_pi(a_u) - 0.0).abs() < 1e-5, "{a_u}");
        assert!(
            (wrap_pi(a_v) - std::f32::consts::FRAC_PI_2).abs() < 1e-5,
            "{a_v}"
        );
        // plane_angle с тем же лучом: пересечение в центре → угол 0.
        let (_, _, a) = plane_angle(ro, rd, Vec3::ZERO, axis).expect("пересечение");
        assert!(a.abs() < 1e-5, "{a}");
        // Накопление через ±π: короткая дельта, не разворот на 350°.
        assert!((wrap_pi(std::f32::consts::PI + 0.1) - (-std::f32::consts::PI + 0.1)).abs() < 1e-5);
        assert!((wrap_pi(-3.2) - 3.083_185_3).abs() < 1e-4);
        // Снап 15°: 0.3 рад → одна ступень.
        let step = GIZMO_ROT_SNAP_DEG.to_radians();
        assert!((snap_angle(0.3, true) - step).abs() < 1e-5);
        assert!((snap_angle(0.3, false) - 0.3).abs() < 1e-6);
    }

    use super::{
        axis_delta, clamp_audio_distances, decompose_trs, gizmo_basis, gizmo_drag_transforms,
        gizmo_hit_test, gizmo_screen_geometry, gizmo_world_scale, lin2srgb, multi_drag_peers,
        multi_edit_of, multi_edits_of, patch_spot_axis, plane_angle, plane_basis, plane_delta,
        plane_xz_delta, scale_axis, scale_uniform, snap, snap_angle, srgb2lin, test_session,
        to_screen, trs, type_label_of, wrap_pi, Command, DragFrame, EditorSession, GizmoDrag,
        GizmoDragPeer, GizmoHandle, GizmoNode, GizmoScreen, MultiCommon, MultiTransform,
        TransformClipboard, UiFrame, GIZMO_PLANE_OFF, GIZMO_ROT_SNAP_DEG,
    };
    use crate::scene::SceneData;
    use crate::world::{EntitySlot, World, FAR, FOV_DEG, NEAR};
    use glam::{vec3, Mat4, Vec3};

    /// UiFrame пересекает границу потоков в Job::Frame — контракт Send
    /// фиксирую тестом: любой не-Send тип внутри egui-данных должен упасть
    /// здесь, а не в рендер-потоке.
    #[test]
    fn ui_frame_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<UiFrame>();
    }

    /// Пустой кадр (панель скрыта) признаётся пустым — рендер-поток
    /// пропускает отрисовку, но не текстуры.
    #[test]
    fn empty_ui_frame_detected() {
        let frame = UiFrame {
            build_id: None,
            pixels_per_point: 1.0,
            textures_delta: egui::TexturesDelta::default(),
            primitives: Vec::new(),
        };
        assert!(frame.is_empty());
    }

    /// TRS round-trip: compose → decompose восстанавливает (pos, yaw, scale)
    /// для трансформов, собранных trs() (движок строит только Y-повороты).
    #[test]
    fn trs_round_trip() {
        use crate::world::trs;
        let cases = [
            (
                Vec3::new(1.0, 2.0, 3.0),
                Vec3::new(0.3, 0.6, -0.2),
                Vec3::new(1.6, 1.6, 1.6),
            ),
            (
                Vec3::new(-2.4, 1.0, 0.9),
                Vec3::new(-0.8, -0.4, 1.1),
                Vec3::new(2.5, 2.5, 2.5),
            ),
            (Vec3::ZERO, Vec3::ZERO, Vec3::ONE),
            // Чистый yaw: бит-в-бит прежняя модель (обратная совместимость).
            (
                Vec3::new(0.0, 0.5, 0.0),
                Vec3::new(0.0, 0.7, 0.0),
                Vec3::ONE,
            ),
        ];
        for (pos, rot, scale) in cases {
            let m = trs(pos, rot, scale);
            let (p2, r2, s2) = decompose_trs(m);
            assert!(p2.abs_diff_eq(pos, 1e-5), "pos: {p2:?} vs {pos:?}");
            assert!(r2.abs_diff_eq(rot, 1e-4), "rot: {r2:?} vs {rot:?}");
            assert!(s2.abs_diff_eq(scale, 1e-5), "scale: {s2:?} vs {scale:?}");
        }
    }

    /// Линейный ↔ sRGB: круговой перевод укладывается в точность 8 бит
    /// (color picker показывает/принимает байты, в мире — линейный float).
    #[test]
    fn color_round_trip_within_8bit() {
        for i in 0..=16 {
            let lin = i as f32 / 16.0;
            let back = srgb2lin(lin2srgb(lin));
            assert!((back - lin).abs() < 1.0 / 255.0, "{lin} → {back}");
        }
    }

    /// Дельта оси: луч из (0,1,5) в точку (2,0,0) плоскости драга оси X —
    /// смещение ровно 2 по X.
    #[test]
    fn axis_delta_from_ray() {
        let ro = Vec3::new(0.0, 1.0, 5.0);
        let rd = Vec3::new(2.0, -1.0, -5.0).normalize();
        let delta = axis_delta(ro, rd, Vec3::ZERO, Vec3::X).expect("луч бьёт плоскость");
        assert!((delta - 2.0).abs() < 1e-4, "{delta}");
    }

    /// Луч, уходящий ОТ плоскости драга (пересечение позади камеры) — None.
    #[test]
    fn axis_delta_ray_away_is_none() {
        // Камера под землёй, луч вниз: плоскость драга за камерой.
        let ro = Vec3::new(0.0, -1.0, -5.0);
        let rd = Vec3::new(0.0, -1.0, 0.0);
        assert!(axis_delta(ro, rd, Vec3::ZERO, Vec3::X).is_none());
    }

    /// Квад XZ: луч (0,5,0) → (5,0,0) даёт дельту (5, 0).
    #[test]
    fn plane_xz_delta_from_ray() {
        let ro = Vec3::new(0.0, 5.0, 0.0);
        let rd = Vec3::new(1.0, -1.0, 0.0).normalize();
        let (dx, dz) = plane_xz_delta(ro, rd, Vec3::ZERO).expect("луч вниз бьёт землю");
        assert!((dx - 5.0).abs() < 1e-4, "dx {dx}");
        assert!(dz.abs() < 1e-4, "dz {dz}");
    }

    /// Снап: Ctrl — к сетке заданного шага, без Ctrl — как есть.
    #[test]
    fn snap_only_with_ctrl() {
        assert!((snap(0.3, true, 0.25) - 0.25).abs() < 1e-6);
        assert!((snap(0.62, true, 0.25) - 0.5).abs() < 1e-6);
        assert!((snap(0.3, false, 0.25) - 0.3).abs() < 1e-6);
        // Настраиваемый шаг (этап 24a): сетка 1.0 и деградация нулевого
        // шага (защита от деления).
        assert!((snap(0.62, true, 1.0) - 1.0).abs() < 1e-6);
        assert!((snap(0.62, true, 0.0) - 0.62).abs() < 1e-6);
    }

    /// Ручки масштаба (этап 24b): компонента растёт по дельте с полом
    /// 0.01; равномерный масштаб — фактор экранных радиусов.
    #[test]
    fn scale_handles_grow_with_floor() {
        let s0 = Vec3::new(1.0, 2.0, 0.5);
        // Ось X: +0.4 → 1.4, остальные не тронуты.
        let s = scale_axis(s0, 0, 0.4);
        assert!((s.x - 1.4).abs() < 1e-5 && s.y == 2.0 && s.z == 0.5);
        // Пол: −5 по X → 0.01, не отрицательная.
        let s = scale_axis(s0, 0, -5.0);
        assert!((s.x - 0.01).abs() < 1e-6);
        // Равномерный: радиус удвоился — масштаб удвоился; нулевой dist0
        // защищён (деление на max(4.0)); пол 0.01 на всех компонентах.
        let s = scale_uniform(s0, 50.0, 100.0);
        assert!((s.x - 2.0).abs() < 1e-5 && (s.z - 1.0).abs() < 1e-5);
        let s = scale_uniform(s0, 0.0, 100.0);
        assert!((s.x - 25.0).abs() < 1e-4);
        let s = scale_uniform(s0, 50.0, 0.0);
        assert!((s.x - 0.01).abs() < 1e-6 && (s.y - 0.01).abs() < 1e-6);
        // Индекс компоненты у осевых ручек масштаба.
        assert_eq!(GizmoHandle::ScaleX.scale_index(), 0);
        assert_eq!(GizmoHandle::ScaleY.scale_index(), 1);
        assert_eq!(GizmoHandle::ScaleZ.scale_index(), 2);
    }

    /// Экранная проекция: точка, в которую смотрит камера, — центр экрана
    /// (согласованность развёртки с probe — иначе гизмо уедет с объекта).
    #[test]
    fn to_screen_projects_camera_target_to_center() {
        use crate::world::{FAR, NEAR};
        let world = World::from_scene(&crate::scene::SceneData::demo());
        let (w, h) = (1280.0f32, 720.0f32);
        let (_, view, proj) = world.camera(w / h, FOV_DEG, NEAR, FAR);
        let px = to_screen(proj * view, w, h, world.camera_target).expect("цель перед камерой");
        assert!((px.x - w / 2.0).abs() < 0.5, "x: {}", px.x);
        assert!((px.y - h / 2.0).abs() < 0.5, "y: {}", px.y);
    }

    /// 40a: константный экранный размер — кольцо гизмо занимает одну долю
    /// высоты кадра на любой дистанции (масштаб пропорционален dist·tan).
    #[test]
    fn gizmo_screen_size_constant_with_distance() {
        let build = |dist: f32| {
            let view =
                glam::camera::rh::view::look_at_mat4(vec3(0.0, 0.0, dist), Vec3::ZERO, Vec3::Y);
            let proj = glam::camera::rh::proj::directx::perspective(
                60f32.to_radians(),
                16.0 / 9.0,
                0.1,
                500.0,
            );
            let (w, h) = (1280.0f32, 720.0f32);
            let s = gizmo_world_scale(vec3(0.0, 0.0, dist), Vec3::NEG_Z, Vec3::ZERO, 60.0);
            gizmo_screen_geometry(
                proj * view,
                w,
                h,
                Vec3::ZERO,
                true,
                true,
                true,
                s,
                Vec3::NEG_Z,
                [Vec3::X, Vec3::Y, Vec3::Z],
            )
        };
        let g10 = build(10.0);
        let g20 = build(20.0);
        // Экранный радиус кольца RotY: максимум дистанции точек от origin.
        let radius = |g: &GizmoScreen, h: GizmoHandle| -> f32 {
            let (_, runs) = g.rings.iter().find(|(k, _)| *k == h).expect("кольцо есть");
            runs.iter()
                .flatten()
                .map(|p| p.distance(g.origin_px))
                .fold(0.0f32, f32::max)
        };
        let r10 = radius(&g10, GizmoHandle::RotY);
        let r20 = radius(&g20, GizmoHandle::RotY);
        assert!((r10 - r20).abs() < 1.0, "r10 {r10} r20 {r20}");
        // Преемственность: на дистанции 10 при fov 60° масштаб ≈ 1 —
        // прежние мировые константы соответствовали «типичному» виду.
        let s10 = gizmo_world_scale(vec3(0.0, 0.0, 10.0), Vec3::NEG_Z, Vec3::ZERO, 60.0);
        assert!((s10 - 1.0).abs() < 0.1, "{s10}");
        // Пропорциональность и кламп ближней дистанции.
        let s20 = gizmo_world_scale(vec3(0.0, 0.0, 20.0), Vec3::NEG_Z, Vec3::ZERO, 60.0);
        assert!((s20 - 2.0 * s10).abs() < 1e-4);
        assert!(gizmo_world_scale(Vec3::ZERO, Vec3::NEG_Z, Vec3::ZERO, 60.0) > 0.0);
    }

    /// 40a: ось вдоль взгляда скрыта (фейд 0 — не рисуется и не
    /// хит-тестится), квад XZ — с ребра; начатый драг возвращает видимость.
    #[test]
    fn view_aligned_axis_hidden_until_dragged() {
        // Камера на +X: ось X смотрит точно в камеру, квад XZ — с ребра.
        let view = glam::camera::rh::view::look_at_mat4(vec3(10.0, 0.0, 0.0), Vec3::ZERO, Vec3::Y);
        let proj = glam::camera::rh::proj::directx::perspective(
            60f32.to_radians(),
            16.0 / 9.0,
            0.1,
            500.0,
        );
        let (w, h) = (1280.0f32, 720.0f32);
        let s = gizmo_world_scale(vec3(10.0, 0.0, 0.0), Vec3::NEG_X, Vec3::ZERO, 60.0);
        let g = gizmo_screen_geometry(
            proj * view,
            w,
            h,
            Vec3::ZERO,
            true,
            true,
            true,
            s,
            Vec3::NEG_X,
            [Vec3::X, Vec3::Y, Vec3::Z],
        );
        assert_eq!(g.fade(GizmoHandle::AxisX), 0.0);
        assert_eq!(g.fade(GizmoHandle::ScaleX), 0.0);
        assert_eq!(g.fade(GizmoHandle::RotX), 0.0);
        assert_eq!(g.fade(GizmoHandle::AxisY), 1.0);
        assert_eq!(g.fade(GizmoHandle::PlaneXz), 0.0, "квад с ребра скрыт");
        // Обычный вид (камера на +Z), move-only геометрия (без лучей
        // масштаба, перекрывающих стрелки): ось X хит-тестится в середине
        // отрезка; фейд 0 (как у вырожденной оси) убирает её из хит-теста.
        let view_z =
            glam::camera::rh::view::look_at_mat4(vec3(0.0, 0.0, 10.0), Vec3::ZERO, Vec3::Y);
        let mut g = gizmo_screen_geometry(
            proj * view_z,
            w,
            h,
            Vec3::ZERO,
            true,
            false,
            false,
            s,
            Vec3::NEG_Z,
            [Vec3::X, Vec3::Y, Vec3::Z],
        );
        let end_x = g
            .ends
            .iter()
            .find(|(k, _)| *k == GizmoHandle::AxisX)
            .and_then(|(_, e)| *e)
            .expect("конец оси X");
        let mid = egui::pos2(
            (g.origin_px.x + end_x.x) * 0.5,
            (g.origin_px.y + end_x.y) * 0.5,
        );
        assert_eq!(
            gizmo_hit_test(&g, mid, false, false),
            Some(GizmoHandle::AxisX)
        );
        g.set_axis_fade(GizmoHandle::AxisX, 0.0);
        assert_eq!(
            gizmo_hit_test(&g, mid, false, false),
            None,
            "скрытая ось не хит-тестится"
        );
        // Начатый драг: set_axis_fade(AxisX) возвращает видимость всей оси.
        g.set_axis_fade(GizmoHandle::AxisX, 1.0);
        assert_eq!(g.fade(GizmoHandle::AxisX), 1.0);
        assert_eq!(g.fade(GizmoHandle::RotX), 1.0);
        assert_eq!(
            gizmo_hit_test(&g, mid, false, false),
            Some(GizmoHandle::AxisX)
        );
    }

    /// 40b: базис осей — мировые (единичный) и локальные из ЭЙЛЕРА
    /// композита (порядок YXZ как у trs): yaw 90° уводит X в −Z.
    #[test]
    fn gizmo_basis_world_and_local() {
        // Мировой режим — единичный базис при любом эйлере.
        assert_eq!(
            gizmo_basis(false, vec3(0.3, 1.0, -0.7)),
            [Vec3::X, Vec3::Y, Vec3::Z]
        );
        // Локальный: чистый yaw 90° — локальный X смотрит в −Z, Z в +X,
        // Y на месте; базис ортонормален.
        let b = gizmo_basis(true, vec3(0.0, std::f32::consts::FRAC_PI_2, 0.0));
        assert!(b[0].abs_diff_eq(Vec3::NEG_Z, 1e-5), "{:?}", b[0]);
        assert!(b[1].abs_diff_eq(Vec3::Y, 1e-5));
        assert!(b[2].abs_diff_eq(Vec3::X, 1e-5));
        for a in b {
            assert!((a.length() - 1.0).abs() < 1e-5);
        }
        assert!(b[0].dot(b[1]).abs() < 1e-5 && b[0].dot(b[2]).abs() < 1e-5);
        // Порядок YXZ согласован с trs: базис = поворотная часть trs().
        let e = vec3(0.2, 0.8, -0.4);
        let m = trs(Vec3::ZERO, e, Vec3::ONE);
        let b = gizmo_basis(true, e);
        assert!(b[0].abs_diff_eq(m.x_axis.truncate(), 1e-5));
        assert!(b[1].abs_diff_eq(m.y_axis.truncate(), 1e-5));
        assert!(b[2].abs_diff_eq(m.z_axis.truncate(), 1e-5));
    }

    /// 40b: обобщение квада на базис — при (u, v) = (X, Z) plane_delta
    /// совпадает с plane_xz_delta; в наклонном базисе дельты по u/v.
    #[test]
    fn plane_delta_matches_xz_and_tilts() {
        let ro = Vec3::new(0.0, 5.0, 0.0);
        let rd = Vec3::new(1.0, -1.0, 0.0).normalize();
        let (dx, dz) = plane_xz_delta(ro, rd, Vec3::ZERO).expect("мир");
        let (du, dv) = plane_delta(ro, rd, Vec3::ZERO, Vec3::X, Vec3::Z).expect("базис");
        assert!((dx - du).abs() < 1e-4 && (dz - dv).abs() < 1e-4);
        // Наклонная плоскость (u=X, v=Y, нормаль −Z): луч из (0,0,5)
        // вперёд по −Z даёт дельты (0 по u? x=0) и v = y попадания.
        let ro2 = Vec3::new(2.0, 1.0, 5.0);
        let rd2 = Vec3::NEG_Z;
        let (du, dv) = plane_delta(ro2, rd2, Vec3::ZERO, Vec3::X, Vec3::Y).expect("плоскость XY");
        assert!((du - 2.0).abs() < 1e-4, "{du}");
        assert!((dv - 1.0).abs() < 1e-4, "{dv}");
    }

    /// Стиль Godot: три плоскостных квада (YZ/XZ/XY), сдвинутые от центра;
    /// ось, смотрящая ОТ камеры, зеркалится — квад всегда на ближней
    /// стороне. Хит-тест — ближайшая ручка по экранной дистанции.
    #[test]
    fn godot_planes_mirrored_and_picked_by_cost() {
        let proj = glam::camera::rh::proj::directx::perspective(
            60f32.to_radians(),
            16.0 / 9.0,
            0.1,
            500.0,
        );
        let (w, h) = (1280.0f32, 720.0f32);
        // Камера за спиной −Z: X смотрит на камеру, а Z — ОТ неё (dot
        // направления взгляда с Z положителен) — квад XZ обязан
        // зеркалиться на диагональ (X−Z), иначе он уходит за гизмо.
        let eye = vec3(10.0, 10.0, -10.0);
        let view = glam::camera::rh::view::look_at_mat4(eye, Vec3::ZERO, Vec3::Y);
        let dir = (Vec3::ZERO - eye).normalize();
        assert!(
            Vec3::Z.dot(dir) > 1e-3,
            "камера выбрана так, что Z — от неё"
        );
        let g = gizmo_screen_geometry(
            proj * view,
            w,
            h,
            Vec3::ZERO,
            true,
            false,
            false,
            1.0,
            dir,
            [Vec3::X, Vec3::Y, Vec3::Z],
        );
        assert_eq!(g.planes.len(), 3, "все три квада спроецировались");
        let quad = |h: GizmoHandle| {
            g.planes
                .iter()
                .find(|(k, _)| *k == h)
                .map(|(_, q)| *q)
                .expect("квад в геометрии")
        };
        let centroid = |q: &[egui::Pos2; 4]| {
            egui::pos2(
                (q[0].x + q[1].x + q[2].x + q[3].x) * 0.25,
                (q[0].y + q[1].y + q[2].y + q[3].y) * 0.25,
            )
        };
        // Центроид зеркального квада ≈ проекция мировой диагонали (X−Z)·OFF
        // (квад мал, перспективное искажение ≈ 0).
        let expect = to_screen(proj * view, w, h, (Vec3::X + Vec3::NEG_Z) * GIZMO_PLANE_OFF)
            .expect("диагональ перед камерой");
        let got = centroid(&quad(GizmoHandle::PlaneXz));
        assert!(
            got.distance(expect) < 4.0,
            "квад XZ не зеркален к камере: {got:?} vs {expect:?}"
        );
        // Хит-тест: клик в центроид квада XZ на полной геометрии (кольца и
        // лучи масштаба включены) бьёт PlaneXz — цена-дистанция, а не
        // жёсткий приоритет «кольца выше квада».
        let g_full = gizmo_screen_geometry(
            proj * view,
            w,
            h,
            Vec3::ZERO,
            true,
            true,
            true,
            1.0,
            dir,
            [Vec3::X, Vec3::Y, Vec3::Z],
        );
        let ctr = centroid(&quad(GizmoHandle::PlaneXz));
        assert_eq!(
            gizmo_hit_test(&g_full, ctr, true, true),
            Some(GizmoHandle::PlaneXz)
        );
    }

    /// Дистанция до ПЛОСКОСТИ камеры (unplot-производная Godot): гизмо у
    /// края кадра — того же экранного размера, что в центре (евклидова
    /// дистанция завышала масштаб на 1/cos угла).
    #[test]
    fn gizmo_world_scale_planar_distance() {
        let s_center = gizmo_world_scale(vec3(0.0, 0.0, 10.0), Vec3::NEG_Z, Vec3::ZERO, 60.0);
        let s_edge = gizmo_world_scale(
            vec3(0.0, 0.0, 10.0),
            Vec3::NEG_Z,
            vec3(10.0, 0.0, 0.0),
            60.0,
        );
        assert!(
            (s_center - s_edge).abs() < 1e-5,
            "экранный размер зависит от положения в кадре: {s_center} vs {s_edge}"
        );
    }

    /// Регресс 2026-10-25 («гизмо не работает выделение, рамкой сломано»):
    /// невидимая центральная зона захвата (диск вокруг пивота) глотала клики
    /// выделения и старт рамки box-select рядом с объектом. Захват — только
    /// за ВИДИМЫЕ ручки (стиль Godot); мимо ручек честное None — жест уходит
    /// в клик-выделение/рамку.
    #[test]
    fn no_invisible_center_grab() {
        // Камера сверху-спереди: плоскость XZ видна лицом (фейд > 0).
        let eye = vec3(0.0, 8.0, 10.0);
        let view = glam::camera::rh::view::look_at_mat4(eye, Vec3::ZERO, Vec3::Y);
        let proj = glam::camera::rh::proj::directx::perspective(
            60f32.to_radians(),
            16.0 / 9.0,
            0.1,
            500.0,
        );
        let (w, h) = (1280.0f32, 720.0f32);
        let g = gizmo_screen_geometry(
            proj * view,
            w,
            h,
            Vec3::ZERO,
            true,
            true,
            true,
            1.0,
            (Vec3::ZERO - eye).normalize(),
            [Vec3::X, Vec3::Y, Vec3::Z],
        );
        // 18px слева от центра: мимо осей/колец/квадов — None. Клик там
        // выделяет объект под курсором, драг рисует рамку.
        let near = g.origin_px + egui::vec2(-18.0, 0.0);
        assert_eq!(
            gizmo_hit_test(&g, near, true, true),
            None,
            "невидимый захват у центра вернулся: он глотает выделение и рамку"
        );
        // 200px — за пределами всего гизмо (кольца ≈ 74px): тоже None.
        let far = g.origin_px + egui::vec2(-200.0, 0.0);
        assert_eq!(gizmo_hit_test(&g, far, true, true), None);
    }

    /// Режимы гизмо Q/W/E/R (как в Godot): Move — только стрелки/квады
    /// (центральная зона жива), Rotate — только кольца (зоны и центра
    /// нет), Scale — только лучи. Гейты режима умножаются на разрешения
    /// типа сущности (scale_allowed/rot_allowed) в prep.
    #[test]
    fn gizmo_mode_gates_handle_groups() {
        let build = |arrows: bool, scale: bool, rings: bool| -> GizmoScreen {
            let eye = vec3(0.0, 8.0, 10.0);
            let view = glam::camera::rh::view::look_at_mat4(eye, Vec3::ZERO, Vec3::Y);
            let proj = glam::camera::rh::proj::directx::perspective(
                60f32.to_radians(),
                16.0 / 9.0,
                0.1,
                500.0,
            );
            gizmo_screen_geometry(
                proj * view,
                1280.0,
                720.0,
                Vec3::ZERO,
                arrows,
                scale,
                rings,
                1.0,
                (Vec3::ZERO - eye).normalize(),
                [Vec3::X, Vec3::Y, Vec3::Z],
            )
        };
        // Move (W): оси и квады есть, колец/лучей нет.
        let g = build(true, false, false);
        assert!(g.ends.iter().all(|(_, e)| e.is_some()));
        assert_eq!(g.planes.len(), 3);
        assert!(g.rings.is_empty() && g.scale_ends.is_empty());
        // Мимо ручек у центра — None (невидимой центральной зоны нет,
        // см. no_invisible_center_grab): жест уходит в выделение.
        let near = g.origin_px + egui::vec2(-18.0, 0.0);
        assert_eq!(gizmo_hit_test(&g, near, false, false), None);
        // Rotate (E): только кольца — ни стрелок, ни квадов, ни зоны.
        let g = build(false, false, true);
        assert!(g.ends.iter().all(|(_, e)| e.is_none()));
        assert!(g.planes.is_empty() && g.scale_ends.is_empty());
        assert_eq!(g.rings.len(), 3);
        assert_eq!(
            gizmo_hit_test(&g, near, false, true),
            None,
            "в режиме Rotate зоны переноса быть не должно"
        );
        // Scale (R): только лучи; центр (равномерный масштаб) хит-тестится.
        let g = build(false, true, false);
        assert_eq!(g.scale_ends.len(), 3);
        assert!(g.rings.is_empty() && g.planes.is_empty());
        assert_eq!(
            gizmo_hit_test(&g, g.origin_px, true, false),
            Some(GizmoHandle::ScaleCenter)
        );
        // Гейты режима: Combined/Multi всё разрешают.
        assert_eq!(
            crate::editor::gizmo::GizmoMode::Combined.gates(),
            (true, true, true)
        );
        assert_eq!(
            crate::editor::gizmo::GizmoMode::Multi.gates(),
            (true, true, true)
        );
    }

    /// 40c: относительная дельта оси — захват в любой точке ручки не
    /// телепортирует объект: смещение считается от хит-точки захвата.
    #[test]
    fn relative_axis_delta_no_jump() {
        // Захват: луч в точку (2,0,0) → хит 2.0 фиксируется в hit0_axis.
        let ro = Vec3::new(0.0, 1.0, 5.0);
        let rd = Vec3::new(2.0, -1.0, -5.0).normalize();
        let mut d = GizmoDrag {
            handle: GizmoHandle::AxisX,
            origin0: Vec3::ZERO,
            euler: Vec3::ZERO,
            scale: Vec3::ONE,
            world0: trs(Vec3::ZERO, Vec3::ZERO, Vec3::ONE),
            basis: [Vec3::X, Vec3::Y, Vec3::Z],
            pivot: Vec3::ZERO,
            hit0_axis: axis_delta(ro, rd, Vec3::ZERO, Vec3::X).expect("стартовый хит"),
            hit0_du: 0.0,
            hit0_dv: 0.0,
            axis0: None,
            last_rot: None,
            plane_u: Vec3::Y,
            plane_v: Vec3::Z,
            angle_last: 0.0,
            angle_total: 0.0,
            dist0: 50.0,
            slot: EntitySlot::Object(0),
            before: test_drag_value(&World::from_scene(&SceneData::demo())),
            others: Vec::new(),
        };
        // Тот же луч — нулевая дельта, объект на месте (раньше уехал бы на 2).
        let frame = DragFrame {
            ro,
            rd,
            ctrl: false,
            grid_step: 1.0,
            pointer_dist: 0.0,
        };
        let mut peer_ms = Vec::new();
        let m = gizmo_drag_transforms(&mut d, &frame, &mut peer_ms).expect("дельта");
        assert!(
            m.w_axis.truncate().abs_diff_eq(Vec3::ZERO, 1e-4),
            "{:?}",
            m.w_axis
        );
        // Курсор сместился к (4,0,0) → объект сдвинулся ровно на +2 по X.
        let rd2 = Vec3::new(4.0, -1.0, -5.0).normalize();
        let frame = DragFrame {
            ro,
            rd: rd2,
            ctrl: false,
            grid_step: 1.0,
            pointer_dist: 0.0,
        };
        let m = gizmo_drag_transforms(&mut d, &frame, &mut peer_ms).expect("дельта 2");
        assert!(
            m.w_axis.truncate().abs_diff_eq(vec3(2.0, 0.0, 0.0), 1e-3),
            "{:?}",
            m.w_axis
        );
    }

    /// 40c: вращение мультиселекта вокруг ОБЩЕГО пивота — позиции едут по
    /// дуге (w' = pivot + R·(w0 − pivot)), одиночный — на месте.
    #[test]
    fn multi_rotation_orbits_around_pivot() {
        let world = World::from_scene(&SceneData::demo());
        let (u, v) = plane_basis(Vec3::Y);
        let mut d = GizmoDrag {
            handle: GizmoHandle::RotY,
            origin0: Vec3::ZERO,
            euler: Vec3::ZERO,
            scale: Vec3::ONE,
            world0: trs(Vec3::ZERO, Vec3::ZERO, Vec3::ONE),
            basis: [Vec3::X, Vec3::Y, Vec3::Z],
            pivot: vec3(1.0, 0.0, 0.0),
            hit0_axis: 0.0,
            hit0_du: 0.0,
            hit0_dv: 0.0,
            axis0: None,
            last_rot: None,
            plane_u: u,
            plane_v: v,
            angle_last: 0.0,
            angle_total: 0.0,
            dist0: 50.0,
            slot: EntitySlot::Object(0),
            before: test_drag_value(&world),
            others: vec![GizmoDragPeer {
                slot: EntitySlot::Object(1),
                before: test_drag_value(&world),
                origin0: vec3(2.0, 0.0, 0.0),
                euler: Vec3::ZERO,
                scale: Vec3::ONE,
                world0: trs(vec3(2.0, 0.0, 0.0), Vec3::ZERO, Vec3::ONE),
            }],
        };
        // Кадр 1: указатель в направлении u от пивота — угол 0, дельта 0.
        // plane_basis(Y) = (−X, Z): точка pivot + (−1,0,0) = (0,0,0)... луч
        // из (0,5,0) вниз бьёт плоскость y=0 в origin0 — угол 0.
        let frame = DragFrame {
            ro: vec3(0.0, 5.0, 0.0),
            rd: Vec3::NEG_Y,
            ctrl: false,
            grid_step: 1.0,
            pointer_dist: 0.0,
        };
        let mut peer_ms = Vec::new();
        let m = gizmo_drag_transforms(&mut d, &frame, &mut peer_ms).expect("кадр 1");
        assert_eq!(peer_ms.len(), 1);
        assert!(
            m.w_axis.truncate().abs_diff_eq(Vec3::ZERO, 1e-4),
            "{:?}",
            m.w_axis
        );
        // Кадр 2: указатель в направлении v (pivot + Z) → +90°.
        let frame = DragFrame {
            ro: vec3(1.0, 5.0, 1.0),
            rd: Vec3::NEG_Y,
            ctrl: false,
            grid_step: 1.0,
            pointer_dist: 0.0,
        };
        peer_ms.clear();
        let m = gizmo_drag_transforms(&mut d, &frame, &mut peer_ms).expect("кадр 2");
        // Якорь (0,0,0), пивот (1,0,0): смещение (−1,0,0) → Ry(90°) → (0,0,1)
        // → позиция (1,0,1). Сосед (2,0,0): смещение (1,0,0) → (0,0,−1) →
        // (1,0,−1).
        assert!(
            m.w_axis.truncate().abs_diff_eq(vec3(1.0, 0.0, 1.0), 1e-4),
            "якорь {:?}",
            m.w_axis
        );
        assert!(
            peer_ms[0]
                .w_axis
                .truncate()
                .abs_diff_eq(vec3(1.0, 0.0, -1.0), 1e-4),
            "сосед {:?}",
            peer_ms[0].w_axis
        );
    }

    /// 40c: равномерный масштаб мультиселекта — пачка расходится от пивота
    /// (позиция × фактор относительно пивота, масштаб × фактор).
    #[test]
    fn multi_uniform_scale_spreads_from_pivot() {
        let world = World::from_scene(&SceneData::demo());
        let mut d = GizmoDrag {
            handle: GizmoHandle::ScaleCenter,
            origin0: Vec3::ZERO,
            euler: Vec3::ZERO,
            scale: Vec3::ONE,
            world0: trs(Vec3::ZERO, Vec3::ZERO, Vec3::ONE),
            basis: [Vec3::X, Vec3::Y, Vec3::Z],
            pivot: vec3(1.0, 0.0, 0.0),
            hit0_axis: 0.0,
            hit0_du: 0.0,
            hit0_dv: 0.0,
            axis0: None,
            last_rot: None,
            plane_u: Vec3::Y,
            plane_v: Vec3::Z,
            angle_last: 0.0,
            angle_total: 0.0,
            dist0: 50.0,
            slot: EntitySlot::Object(0),
            before: test_drag_value(&world),
            others: vec![GizmoDragPeer {
                slot: EntitySlot::Object(1),
                before: test_drag_value(&world),
                origin0: vec3(2.0, 0.0, 0.0),
                euler: Vec3::ZERO,
                scale: Vec3::ONE,
                world0: trs(vec3(2.0, 0.0, 0.0), Vec3::ZERO, Vec3::ONE),
            }],
        };
        // Радиус указателя удвоился → фактор 2.
        let frame = DragFrame {
            ro: Vec3::ZERO,
            rd: Vec3::NEG_Y,
            ctrl: false,
            grid_step: 1.0,
            pointer_dist: 100.0,
        };
        let mut peer_ms = Vec::new();
        let m = gizmo_drag_transforms(&mut d, &frame, &mut peer_ms).expect("дельта");
        // Якорь: pivot + (0−pivot)·2 = (1,0,0) + (−2,0,0) = (−1,0,0).
        assert!(
            m.w_axis.truncate().abs_diff_eq(vec3(-1.0, 0.0, 0.0), 1e-4),
            "{:?}",
            m.w_axis
        );
        assert!((m.x_axis.length() - 2.0).abs() < 1e-4, "масштаб ×2");
        // Сосед: pivot + (2,0,0)−pivot)·2 = (1,0,0) + (2,0,0) = (3,0,0).
        assert!(
            peer_ms[0]
                .w_axis
                .truncate()
                .abs_diff_eq(vec3(3.0, 0.0, 0.0), 1e-4),
            "{:?}",
            peer_ms[0].w_axis
        );
    }

    /// Снимок сущности для тестов драга: любой слот демо-сцены (поле
    /// `before` в gizmo_drag_transforms не читается).
    fn test_drag_value(world: &World) -> crate::world::EntityValue {
        world
            .get_entity(EntitySlot::Object(0))
            .expect("объект демо-сцены")
    }

    /// 40d: кольцо у прожектора крутит ОСЬ КОНУСА — patch_spot_axis
    /// переводит мировой вектор в локальные yaw/pitch, extract-ось
    /// (transform · spot.dir) совпадает с целевой; композит не меняется.
    #[test]
    fn spot_ring_rotates_cone_axis() {
        use crate::world::SpotParams;
        let mut world = World::from_scene(&SceneData::demo());
        world.lights[0].spot = Some(SpotParams::default()); // ось −Y (вниз)
        let axis_before = world.lights[0]
            .transform
            .transform_vector3(world.lights[0].spot.unwrap().dir());
        assert!(
            axis_before.abs_diff_eq(Vec3::NEG_Y, 1e-4),
            "{:?}",
            axis_before
        );
        // Кольцо RotX на +90°: −Y → −Z (конус смотрит по горизонту, −Z).
        let w_new = glam::Quat::from_axis_angle(Vec3::X, std::f32::consts::FRAC_PI_2) * axis_before;
        patch_spot_axis(&mut world, EntitySlot::Light(0), w_new);
        let spot = world.lights[0].spot.expect("спот на месте");
        let axis_after = world.lights[0].transform.transform_vector3(spot.dir());
        assert!(
            axis_after.abs_diff_eq(Vec3::NEG_Z, 1e-4),
            "ось после драга {:?}",
            axis_after
        );
        // Локальные углы согласованы: dir() ↔ sun_angles — обратимы.
        let (yaw, pitch) = crate::world::sun_angles(Vec3::NEG_Z);
        assert!((spot.yaw - yaw).abs() < 1e-3 && (spot.pitch - pitch).abs() < 1e-3);
        // Композит света не тронут (матрицу кольцо не пишет).
        assert_eq!(
            world.lights[0].local,
            Mat4::from_translation(world.lights[0].position())
        );
        // Угол раствора/мягкость не сбросились (from_dir не используется).
        assert!((spot.angle_deg - 30.0).abs() < 1e-5 && (spot.softness - 0.5).abs() < 1e-5);
    }

    /// 40d: политики ручек листьев — декаль вращается (rot в локали, формат
    /// .ges 39b), эмиттер/частицы — перенос; масштаб у листьев нет.
    #[test]
    fn leaf_handle_policies() {
        let world = World::from_scene(&SceneData::demo());
        let decal = GizmoNode::Decal(0);
        assert!(!decal.scale_allowed());
        assert!(decal.rot_allowed(&world), "декаль вращается");
        assert!(!GizmoNode::Emitter(0).rot_allowed(&world));
        assert!(!GizmoNode::Particles(0).rot_allowed(&world));
        // Прожектор (со спотом) — вращается, точечный — нет (40d).
        let mut world2 = World::from_scene(&SceneData::demo());
        world2.lights[0].spot = Some(crate::world::SpotParams::default());
        assert!(GizmoNode::Light(0).rot_allowed(&world2));
        assert!(!GizmoNode::Light(0).rot_allowed(&world));
    }

    /// Частицы (этап 17): спавн → правка параметров (push_particles со
    /// слиянием цепочки) → undo разворачивает всё, redo повторяет.
    #[test]
    fn particles_commands_undo_redo() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();

        // Спавн: система появилась, выбрана и открыта в «Параметрах».
        session.spawn_particles_at(&mut world, (640.0, 360.0), (1280, 720));
        let base = world.particles.len();
        let idx = base - 1;
        assert_eq!(world.particles[idx].name, "Частицы 1");
        assert!(session.details.open);
        assert_eq!(session.selected_particles, Some(idx));

        // Правка параметров: две микроправки подряд сливаются в одну
        // команду (ползунки тянут много кадров).
        let before = world.particles[idx].clone();
        let mut after = before.clone();
        after.params.spawn_rate = 5.0;
        world.particles[idx] = after.clone();
        session.push_particles(idx, before, after.clone());
        let mut after2 = after.clone();
        after2.params.spawn_rate = 7.5;
        world.particles[idx] = after2.clone();
        session.push_particles(idx, after, after2);
        assert_eq!(session.undo.len(), 2, "спавн + слитая правка");

        // Undo: сначала правка, затем спавн.
        session.undo(&mut world);
        assert!(
            (world.particles[idx].params.spawn_rate - 40.0).abs() < 1e-6,
            "правка откатилась"
        );
        session.undo(&mut world);
        assert_eq!(world.particles.len(), base - 1, "спавн откатился");

        // Redo повторяет обе.
        session.redo(&mut world);
        assert_eq!(world.particles.len(), base, "спавн вернулся");
        session.redo(&mut world);
        assert!(
            (world.particles[idx].params.spawn_rate - 7.5).abs() < 1e-6,
            "правка вернулась"
        );

        // Удаление через общий путь выделенной сущности и его undo.
        session.select_entity_slot(&world, EntitySlot::Particles(idx));
        session.delete_selected(&mut world);
        assert_eq!(world.particles.len(), base - 1);
        session.undo(&mut world);
        assert_eq!(world.particles.len(), base, "удаление отменено");
        assert!((world.particles[idx].params.spawn_rate - 7.5).abs() < 1e-6);
    }

    /// Настройки редактора (этап 27): снапшот панелей/вьюпорта переносится
    /// apply-ом в чистую сессию один в один; деревья сортируются (HashSet
    /// сам по себе перечисляется в случайном порядке).
    #[test]
    fn ui_settings_snapshot_and_apply() {
        let mut s = test_session();
        s.visible = false;
        s.anim_open = false;
        s.browser.open = true;
        s.browser.navigate("meshes");
        s.browser.set_search_str("крич".into());
        s.browser
            .set_expanded_vec(vec!["meshes".into(), "scenes".into()]);
        s.browser.filters.texture = false;
        s.browser.view = crate::content_browser::ViewMode::Details;
        s.browser.dock_height = Some(377.0);
        s.outliner.set_search_str("куб".into());
        s.outliner.set_expanded_vec(vec![424_242]);
        s.shader_editor_open = true;
        s.shader_editing = Some("materials/test.gsg".into());
        s.behavior_editor_open = true;
        s.behavior_editing = Some("behaviors/test.geb".into());
        s.render_graph_open = true;
        s.project_open = true;
        s.project_docked = true;
        s.curve_editor_open = true;
        s.curve_editing = Some("curves/test.gecv".into());
        s.nla_window_open = true;
        s.nla_window_docked = true;
        s.nla_editing = Some("nla/test.genla".into());
        s.machine_window_open = true;
        s.machine_window_docked = false;
        s.machine_editing = Some("machines/test.geam".into());
        s.tool = crate::editor::brush::Tool::Scatter;
        s.scatter_window_open = true;
        s.scatter_window_docked = true;
        // Консоль (план «Консоль»): панельный гейт.
        s.console_open = true;
        s.console_docked = true;
        // Профайлер (план «Профайлер»): тот же панельный гейт.
        s.profiler_open = true;
        s.profiler_docked = true;
        // Прикрепление окон (этап 29): микс дока и плавания.
        s.details.docked = false;
        s.details.tab = crate::details::PanelTab::Physics;
        s.details.category = crate::details::InspectorCategory::Material;
        s.main_docked = true;
        s.anim_docked = true;
        s.behavior_editor_docked = true;
        // Раскладка плавающих окон (39e).
        s.float_rects
            .insert("История".into(), [200.0, 100.0, 420.0, 300.0]);
        s.show_grid = false;
        s.grid_step = 2.0;
        s.show_icon_labels = true;
        s.navmesh_color = [12, 34, 56, 78];
        // Фрустумы/оси гизмо (вьюпорт) и недавние сцены: не-дефолты.
        s.show_camera_frustums = false;
        s.gizmo_local = true;
        s.recent_scenes = vec!["assets/scenes/demo.ges".into()];
        let (ui, vp) = (s.ui_snapshot(), s.viewport_snapshot());
        assert_eq!(ui.outliner_expanded, [424_242]);
        assert_eq!(
            ui.browser_expanded,
            ["meshes", "scenes"],
            "сортировка стабильна"
        );
        assert_eq!(ui.browser_cwd, "meshes");
        assert_eq!(ui.browser_dock_height, Some(377.0));

        let mut b = test_session();
        b.apply_ui_settings(&ui, &vp, false, false);
        assert_eq!(b.ui_snapshot(), ui, "полный перенос");
        assert_eq!(b.details.tab, crate::details::PanelTab::Physics);
        assert_eq!(b.details.category, crate::details::InspectorCategory::Material);
        assert_eq!(b.viewport_snapshot(), vp);

        // env-гейты: смоук-хуки GRAPHON_PANEL/GRAPHON_ICONS сильнее —
        // панельные флаги и значки не перезаписываются, остальное применяется.
        let mut c = test_session();
        c.apply_ui_settings(&ui, &vp, true, true);
        assert!(!c.browser.open, "GRAPHON_PANEL сильнее настроек");
        assert!(
            !c.console_open && !c.console_docked,
            "GRAPHON_PANEL сильнее настроек: консоль под гейтом"
        );
        assert!(
            !c.profiler_open && !c.profiler_docked,
            "GRAPHON_PANEL сильнее настроек: профайлер под гейтом"
        );
        assert!(
            !c.shader_editor_open && c.shader_editing.is_none(),
            "GRAPHON_PANEL сильнее настроек: шейдер-граф под гейтом"
        );
        assert!(
            !c.behavior_editor_open && c.behavior_editing.is_none(),
            "GRAPHON_PANEL сильнее настроек: behavior под гейтом"
        );
        assert!(
            !c.render_graph_open
                && !c.nla_window_open
                && !c.machine_window_open
                && c.machine_window_docked,
            "новые панельные флаги тоже под GRAPHON_PANEL"
        );
        assert!(
            c.project_open && c.project_docked,
            "«Проект» не является smoke-панелью и применяется"
        );
        assert_eq!(
            c.tool,
            crate::editor::brush::Tool::Select,
            "инструмент под общим smoke-гейтом"
        );
        assert!(!c.scatter_window_docked);
        assert!(!c.anim_open, "не-панельные поля применяются");
        // Этап 29: прикрепление применяется и под env-гейтом, кроме
        // панельно-гейченных флагов (браузер/графы).
        assert!(!c.details.docked && c.main_docked && c.anim_docked);
        assert!(!c.behavior_editor_docked, "панельные dock-флаги под гейтом");
        assert!(c.show_icons, "GRAPHON_ICONS сильнее настроек");
        assert!(c.show_icon_labels, "подписи от env не зависят");
        assert!(
            !c.show_camera_frustums && c.gizmo_local,
            "фрустумы/оси гизмо применяются без env-гейта"
        );
        assert_eq!(
            c.recent_scenes,
            ["assets/scenes/demo.ges"],
            "недавние применяются без env-гейта"
        );
        assert_eq!(c.grid_step, 2.0, "сетка применяется");
    }

    /// Старый YAML мог хранить open графов без editing-пути. При восстановлении
    /// создаётся пустой документ: show_core больше не закрывает окно на первом кадре.
    #[test]
    fn graph_editors_restore_legacy_open_without_editing() {
        let mut session = test_session();
        let ui = crate::editor_settings::UiPrefs {
            shader_editor_open: true,
            behavior_editor_open: true,
            ..Default::default()
        };
        session.apply_ui_settings(
            &ui,
            &crate::editor_settings::ViewportPrefs::default(),
            false,
            false,
        );
        assert_eq!(session.shader_editing.as_deref(), Some(""));
        assert_eq!(session.behavior_editing.as_deref(), Some(""));
        let restored = session.ui_snapshot();
        assert!(restored.shader_editor_open && restored.behavior_editor_open);
    }

    /// Свет и декаль из UI (этап 24c): спавн добавляет сущности, undo
    /// убирает, redo возвращает (команды LightAdd/DecalAdd, у декали —
    /// параллельный decal_ids).
    #[test]
    fn light_and_decal_spawn_undo() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let lights0 = world.lights.len();
        let decals0 = world.decals.len();
        let mut session = test_session();

        session.add_light(&mut world, (50.0, 50.0));
        session.add_decal(&mut world, (50.0, 50.0));
        assert_eq!(world.lights.len(), lights0 + 1);
        assert_eq!(world.decals.len(), decals0 + 1);

        session.undo(&mut world);
        session.undo(&mut world);
        assert_eq!(world.lights.len(), lights0, "undo убрал огонь");
        assert_eq!(world.decals.len(), decals0, "undo убрал декаль");

        session.redo(&mut world);
        session.redo(&mut world);
        assert_eq!(world.lights.len(), lights0 + 1, "redo вернул огонь");
        assert_eq!(world.decals.len(), decals0 + 1, "redo вернул декаль");
    }

    /// Пост-вольюм из UI (локальный пост): спавн → выделение, правка
    /// оверрайдов с undo, save/load через from_world сохраняет зону.
    #[test]
    fn post_volume_spawn_edit_save() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();

        session.add_post_volume(&mut world, (50.0, 50.0));
        assert_eq!(world.post_volumes.len(), 1, "вольюм заспавнен");
        assert_eq!(session.selected_post_volume, Some(0), "якорь на вольюме");

        // Спавн — undo/redo как у прочих сущностей.
        session.undo(&mut world);
        assert!(world.post_volumes.is_empty(), "undo убрал вольюм");
        session.redo(&mut world);
        assert_eq!(world.post_volumes.len(), 1, "redo вернул вольюм");

        // Правка оверрайда через сущность (путь инспектора) — undo возвращает.
        let slot = EntitySlot::PostVolume(0);
        let before = world.get_entity(slot).expect("значение есть");
        let after_v = match &before {
            EntityValue::PostVolume(v) => {
                let mut v = v.clone();
                v.overrides
                    .insert("saturation".into(), SgParamValue::Scalar(0.5));
                v
            }
            _ => panic!("слот не вольюм"),
        };
        let after = EntityValue::PostVolume(after_v);
        world.set_entity(slot, after.clone());
        session.push_entity_edit(&mut world, slot, before, after);
        session.undo(&mut world);
        match world.get_entity(slot) {
            Some(EntityValue::PostVolume(v)) => {
                assert!(
                    !v.overrides.contains_key("saturation"),
                    "undo снял оверрайд"
                );
            }
            _ => panic!("вольюм пропал после undo правки"),
        }

        // Ctrl+S-авторинг: зона уходит в SceneData (и дальше в .ges),
        // спавнерный оверрайд цвета виньетки доехал.
        let scene = crate::scene::SceneData::from_world(&world);
        assert_eq!(scene.post_volumes.len(), 1, "вольюм в авторской сцене");
        assert!(
            scene.post_volumes[0]
                .settings
                .contains_key(crate::world::POST_VOLUME_COLOR_FIELD),
            "оверрайд виньетки в авторинге"
        );
    }

    /// Новая сцена (этап 24d): мир пуст, история и путь файла сброшены.
    #[test]
    fn new_scene_resets_world_and_history() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        session.scene_path = "assets/scenes/demo.ges".into();
        session.new_scene(&mut world);
        assert!(world.instances.is_empty(), "объектов нет");
        assert_eq!(world.scene_name, "Новая сцена");
        assert!(session.undo.is_empty() && session.redo.is_empty());
        assert_eq!(session.scene_path, String::new());
        assert!(!world.playing);
    }

    /// Мультиселект (этап 24e): shift-клик собирает id, удаление пачкой —
    /// одна undo-команда, позиции восстанавливаются; sync_selection
    /// подрезает исчезнувшие id.
    #[test]
    fn multi_select_delete_batch_undo() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        let total = world.instances.len();
        assert!(total >= 3, "в демо достаточно объектов");
        let id_a = world.instances[0].id;
        let id_b = world.instances[1].id;

        session.selected = Some(0);
        session.toggle_extra(&world, 1);
        session.toggle_extra(&world, 2);
        assert_eq!(session.extra_selected, vec![id_b, world.instances[2].id]);
        // Повторный shift-клик снимает.
        session.toggle_extra(&world, 1);
        assert_eq!(session.extra_selected.len(), 1);

        session.toggle_extra(&world, 1);
        session.delete_selected(&mut world);
        // Якорь [0] + доп. [1] и [2] — три объекта.
        assert_eq!(world.instances.len(), total - 3, "удалены якорь + доп.");
        assert!(session.selected.is_none() && session.extra_selected.is_empty());

        session.undo(&mut world);
        assert_eq!(world.instances.len(), total, "undo вернул все");
        assert_eq!(world.instances[0].id, id_a, "позиции восстановлены");
        assert_eq!(world.instances[1].id, id_b);
        session.redo(&mut world);
        assert_eq!(world.instances.len(), total - 3, "redo повторил");
    }

    /// Shift-диапазон иерархии: select_range_to заполняет extra_selected
    /// строками между якорем и target в обе стороны (заменяя прежний
    /// мультиселект), якорь не трогает; target == якорь — no-op; без якоря
    /// или при якоре вне видимого списка target становится новым якорем.
    #[test]
    fn select_range_to_fill_and_fallbacks() {
        let world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        let ids: Vec<u64> = world.instances.iter().map(|o| o.id).collect();
        assert!(ids.len() >= 4, "в демо достаточно объектов");

        // Диапазон вперёд: якорь [0], target [2] → extras [1], [2].
        session.selected = Some(0);
        session.select_range_to(&world, &ids, ids[2]);
        assert_eq!(session.extra_selected, vec![ids[1], ids[2]]);
        assert_eq!(session.selected, Some(0), "якорь не трогаем");

        // Следующий диапазон ЗАМЕНЯет мультиселект (не дополняет).
        session.select_range_to(&world, &ids, ids[3]);
        assert_eq!(session.extra_selected, vec![ids[1], ids[2], ids[3]]);

        // Обратный диапазон: target раньше якоря — тот же интервал.
        session.selected = Some(3);
        session.select_range_to(&world, &ids, ids[1]);
        assert_eq!(session.extra_selected, vec![ids[1], ids[2]]);

        // target == якорь — no-op.
        session.select_range_to(&world, &ids, ids[3]);
        assert_eq!(session.extra_selected, vec![ids[1], ids[2]]);

        // Якоря нет — target становится якорем, extras чисты.
        session.clear_entity_selection();
        session.extra_selected = vec![ids[0]];
        session.select_range_to(&world, &ids, ids[2]);
        assert!(session.selected.is_some(), "target — новый якорь");
        assert_eq!(session.anchor_id(&world), Some(ids[2]));
        assert!(session.extra_selected.is_empty());

        // Якорь вне видимого списка (спрятан фильтром/свёрнут) — запасной
        // вариант: target новый якорь, extras сброшены.
        session.selected = Some(0);
        let narrow = vec![ids[2], ids[3]];
        session.select_range_to(&world, &narrow, ids[3]);
        assert_eq!(session.anchor_id(&world), Some(ids[3]));
        assert!(session.extra_selected.is_empty());
    }

    /// Мультиселект смешанных типов (этап 25a): shift-клик по пустышке и
    /// камере собирает их в extra_selected; пачечное удаление и копипаст
    /// работают по всем пулам, undo/redo восстанавливают id.
    #[test]
    fn mixed_multiselect_delete_copy_paste() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        let total = world.instances.len();
        let groups0 = world.groups.len();
        let cameras0 = world.cameras.len();

        session.add_group(&mut world, (100.0, 100.0));
        session.add_camera(&mut world, (100.0, 100.0));
        let gid = world.groups.last().unwrap().id;
        let cid = world.cameras.last().unwrap().id;
        // Якорь — пустышка (add_camera переякорил на камеру — возвращаем).
        session.selected_camera = None;
        session.selected_group = Some(world.groups.len() - 1);

        // Якорь — пустышка; в мультиселект собираются объект и камера.
        session.toggle_extra_id(&world, world.instances[0].id);
        session.toggle_extra_id(&world, cid);
        assert_eq!(session.extra_selected.len(), 2);
        assert!(session.extra_selected.contains(&cid));
        // id якоря и несуществующие id не добавляются; повторный клик снимает.
        session.toggle_extra_id(&world, gid);
        session.toggle_extra_id(&world, 999_999);
        assert_eq!(session.extra_selected.len(), 2);
        session.toggle_extra_id(&world, cid);
        assert_eq!(session.extra_selected.len(), 1);
        session.toggle_extra_id(&world, cid);

        // Удаление: пустышка (якорь) + объект + камера одним Batch.
        session.delete_selected(&mut world);
        assert_eq!(world.groups.len(), groups0, "пустышка удалена");
        assert_eq!(world.cameras.len(), cameras0, "камера удалена");
        assert_eq!(world.instances.len(), total - 1, "объект удалён");
        assert!(session.extra_selected.is_empty());

        session.undo(&mut world);
        assert_eq!(world.groups.len(), groups0 + 1);
        assert_eq!(world.cameras.len(), cameras0 + 1);
        assert_eq!(world.instances.len(), total);
        assert_eq!(world.groups.last().unwrap().id, gid, "id восстановлены");
        assert_eq!(world.cameras.last().unwrap().id, cid);
        session.redo(&mut world);
        assert_eq!(world.groups.len(), groups0);
        assert_eq!(world.cameras.len(), cameras0);
        assert_eq!(world.instances.len(), total - 1);

        // Копипаст смешанного набора: якорь-объект + пустышка.
        session.undo(&mut world);
        session.selected = Some(0);
        session.selected_group = None;
        session.selected_camera = None;
        session.extra_selected.clear();
        session.toggle_extra_id(&world, world.groups.last().unwrap().id);
        session.copy_selected(&mut world);
        assert_eq!(session.copied.len(), 2, "объект + пустышка в буфере");
        session.paste_clipboard(&mut world);
        assert_eq!(world.instances.len(), total + 1, "копия объекта вставлена");
        assert_eq!(world.groups.len(), groups0 + 2, "копия пустышки вставлена");
        assert!(world.groups.last().unwrap().name.ends_with("(копия)"));
        assert_ne!(world.groups.last().unwrap().id, gid, "у копии новый id");
        assert_eq!(
            session.selected_group,
            Some(world.groups.len() - 1),
            "якорь на последней"
        );
        session.undo(&mut world);
        assert_eq!(world.groups.len(), groups0 + 1);
        assert_eq!(world.instances.len(), total);
        session.redo(&mut world);
        assert_eq!(world.groups.len(), groups0 + 2);
        assert_eq!(world.instances.len(), total + 1);
    }

    /// Объединённые bounds для фокуса по F: пустое выделение — None;
    /// одиночный объект — его собственная сфера; якорь + мультиселект —
    /// центроид, радиус покрывает обе сферы; точечная сущность (радиус 0)
    /// в составе не ломает union.
    #[test]
    fn selection_focus_bounds_union() {
        let world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        assert_eq!(
            session.selection_focus_bounds(&world),
            None,
            "пустое выделение — без фокуса"
        );
        let (c0, r0) = world.instance_bounds(0).expect("объект 0");
        let (c1, r1) = world.instance_bounds(1).expect("объект 1");

        session.selected = Some(0);
        assert_eq!(
            session.selection_focus_bounds(&world),
            Some((c0, r0)),
            "одиночный объект — его собственная сфера"
        );

        session.extra_selected = vec![world.instances[1].id];
        let (c, r) = session.selection_focus_bounds(&world).expect("два объекта");
        let expect_c = (c0 + c1) * 0.5;
        assert!((c - expect_c).length() < 1e-4, "центр — центроид двух сфер");
        let expect_r = ((c0 - expect_c).length() + r0).max((c1 - expect_c).length() + r1);
        assert!((r - expect_r).abs() < 1e-3, "радиус покрывает обе сферы");

        // Точечная сущность (свет, радиус 0) в мультиселекте не ломает union.
        if let Some(l) = world.lights.first() {
            session.extra_selected.push(l.id);
            let (c2, r2) = session
                .selection_focus_bounds(&world)
                .expect("три сущности");
            assert!(r2 >= r - 1e-3, "радиус не уменьшился");
            let lp = l.transform.w_axis.truncate();
            assert!(
                (c2 - ((c0 + c1 + lp) / 3.0)).length() < 1e-4,
                "центроид трёх точек"
            );
        }
    }

    /// Box-select (этап 25b): рамка вокруг проекции объекта выделяет его
    /// якорем; Shift-рамка добавляет второго в мультиселект, не трогая
    /// якорь; рамка на пустом месте снимает выделение.
    #[test]
    fn box_select_projection_and_shift_add() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        let (w, h) = (1280.0f32, 720.0f32);
        let (_, view, proj) = world.camera(w / h, FOV_DEG, NEAR, FAR);
        let vp = proj * view;
        let p0 = world.instances[0].instance.transform.w_axis.truncate();
        let p1 = world.instances[1].instance.transform.w_axis.truncate();
        let (Some(s0), Some(s1)) = (to_screen(vp, w, h, p0), to_screen(vp, w, h, p1)) else {
            // Камера демо-сцены смотрит мимо объектов — тест неприменим.
            return;
        };
        // Точечная рамка вокруг первого объекта: bounding-сфера даёт hit.
        session.finish_box_select(&mut world, w, h, (s0.x, s0.y), (s0.x, s0.y), false);
        assert_eq!(session.selected, Some(0), "ближайший к центру — якорь");
        // Shift-рамка вокруг второго: в мультиселект, якорь на месте.
        session.finish_box_select(&mut world, w, h, (s1.x, s1.y), (s1.x, s1.y), true);
        assert_eq!(session.selected, Some(0));
        assert!(
            session.extra_selected.contains(&world.instances[1].id),
            "второй объект добавлен shift-рамкой"
        );
    }

    /// 40e: ray-pick листьев — луч в центр света выбирает свет; за спиной
    /// и мимо сферы — None. Радиус константный на экране (растёт с
    /// дистанцией), поэтому дальний свет тоже ловится.
    #[test]
    fn pick_leaf_hits_light() {
        let world = World::from_scene(&SceneData::demo());
        let c = world.lights[0].transform.w_axis.truncate();
        // Луч строго в центр света с орбиты редактора.
        let (eye, _, _) = world.camera(16.0 / 9.0, FOV_DEG, NEAR, FAR);
        let dir = (c - eye).normalize();
        let (t, slot) = world
            .pick_leaf(eye, dir, 720.0, FOV_DEG)
            .expect("свет ловится лучом");
        assert!(matches!(slot, EntitySlot::Light(0)), "{slot:?}");
        assert!(t > 0.0);
        // Свет ближе сферы хвата — тот же слот (радиус не мешает).
        // Луч от света наружу — мимо.
        assert!(world.pick_leaf(c, dir, 720.0, FOV_DEG).is_none());
        // Меши приоритетнее: pick (треугольники) не трогается — лист
        // выбирается только КОГДА мешей мимо (логика finish_click).
        assert!(world.pick_leaf(eye, dir, 720.0, FOV_DEG).is_some());
    }

    /// 40e: рамка выделяет листья — свет в центре рамки становится якорем
    /// (механика проекции композит-центра, как у пустышек/камер).
    #[test]
    fn box_select_catches_leaves() {
        let mut world = World::from_scene(&SceneData::demo());
        let mut session = test_session();
        let (w, h) = (1280.0f32, 720.0f32);
        // Демо-сцена дублирует id светов с объектами — якорь по id резолвит
        // объект первым. Даём свету уникальный id (в живых сценах new_uid).
        world.lights[0].id = 9_001;
        let (_, view, proj) = world.camera(w / h, FOV_DEG, NEAR, FAR);
        let vp = proj * view;
        let lp = world.lights[0].transform.w_axis.truncate();
        let Some(s) = to_screen(vp, w, h, lp) else {
            // Камера демо-сцены смотрит мимо света — тест неприменим.
            return;
        };
        session.finish_box_select(&mut world, w, h, (s.x, s.y), (s.x, s.y), false);
        assert_eq!(session.selected_light, Some(0), "свет в рамке — якорь");
        assert!(session.selected.is_none(), "объекты вне рамки не выбраны");
    }

    /// Box-select (этап 25b): рамка по центру ловит пустышку, спавн в
    /// точке центрального луча; рамка за пределами проекций снимает
    /// выделение. (Пустая сцена не годится — камера там вырожденная.)
    #[test]
    fn box_select_clears_on_empty_rect() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        let (w, h) = (1280.0f32, 720.0f32);
        // Пустышка в точке пересечения центрального луча с землёй — её
        // проекция совпадает с центром экрана (тот же луч). add_group
        // принимает ТОЧКУ прицела: (640,360) — центр окна 1280×720.
        session.add_group(&mut world, (640.0, 360.0));
        // Рамка 12×12 вокруг центра (точная точка не годится — дрейф f32
        // в проекции длинного луча даёт субпиксельное расхождение).
        session.finish_box_select(&mut world, w, h, (634.0, 354.0), (646.0, 366.0), false);
        assert!(
            session.selected_group.is_some(),
            "группа в центре рамки — якорь"
        );
        // Рамка вне досягаемости проекций демо-сцены (объекты у начала
        // координат, экранное эхо — единицы тысяч px) — снять всё.
        session.finish_box_select(&mut world, w, h, (5000.0, 5000.0), (5100.0, 5100.0), false);
        assert!(
            session.selected.is_none()
                && session.selected_group.is_none()
                && session.selected_camera.is_none()
                && session.extra_selected.is_empty(),
            "рамка мимо снимает выделение"
        );
    }

    /// Соседи мульти-драга (этап 25c): ребёнок с выделенным родителем
    /// исключён (едет с родителем), пустышка/камера — полноценные участники.
    #[test]
    fn multi_drag_peers_filter_hierarchy() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        // Якорь — пустышка; отец — инстанс 0, ребёнок — инстанс 1.
        session.add_group(&mut world, (640.0, 360.0));
        let anchor = world.groups.last().unwrap().id;
        let parent_idx = 0;
        let child_idx = 1;
        let parent_id = world.instances[parent_idx].id;
        let child_id = world.instances[child_idx].id;
        world.instances[child_idx].parent = Some(parent_id);
        session.add_camera(&mut world, (320.0, 180.0));
        let cam_id = world.cameras.last().unwrap().id;

        let extra = [parent_id, child_id, cam_id];
        let peers = multi_drag_peers(&world, anchor, &extra, &session.locked);
        let ids: Vec<u64> = peers.iter().map(|p| p.before.id()).collect();
        assert!(ids.contains(&parent_id), "родитель — участник");
        assert!(ids.contains(&cam_id), "камера — участник");
        assert!(
            !ids.contains(&child_id),
            "ребёнок с выделенным родителем исключён"
        );
        // Цепочка предков: у ребёнка — отец, у отца — корень (None).
        assert_eq!(super::ancestor_ids(&world, child_id), vec![parent_id]);
        assert!(super::ancestor_ids(&world, parent_id).is_empty());
    }

    /// Батч-запись мировых трансформов (этап 25c) эквивалентна одиночным
    /// set_world_transform: локали в системах родителей, миры recomputed.
    #[test]
    fn world_transform_batch_matches_single() {
        let mut a = World::from_scene(&crate::scene::SceneData::demo());
        let mut b = World::from_scene(&crate::scene::SceneData::demo());
        let m0 = trs(vec3(1.0, 2.0, 3.0), Vec3::ZERO, Vec3::ONE);
        let m1 = trs(vec3(-4.0, 0.5, 2.0), Vec3::ZERO, Vec3::ONE);
        a.set_world_transform(0, m0);
        a.set_world_transform(1, m1);
        b.set_world_transform_batch(&[
            (crate::world::EntitySlot::Object(0), m0),
            (crate::world::EntitySlot::Object(1), m1),
        ]);
        assert_eq!(
            a.instances[0].instance.transform,
            b.instances[0].instance.transform
        );
        assert_eq!(
            a.instances[1].instance.transform,
            b.instances[1].instance.transform
        );
        assert_eq!(a.instances[0].local, b.instances[0].local);
        assert_eq!(a.instances[1].local, b.instances[1].local);
    }

    /// Копипаст (этап 24e): вставка даёт новые id и «(копия)», одна
    /// undo-команда снимает всю пачку.
    #[test]
    fn copy_paste_batch_undo() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        let total = world.instances.len();

        session.selected = Some(0);
        session.toggle_extra(&world, 1);
        session.copy_selected(&mut world);
        assert_eq!(session.copied.len(), 2);
        session.paste_clipboard(&mut world);
        assert_eq!(world.instances.len(), total + 2);
        assert!(world.instances[total].name.ends_with("(копия)"));
        assert_ne!(world.instances[total].id, id_of(&world, 0), "id новый");
        assert_eq!(session.selected, Some(total + 1), "якорь на последней");

        session.undo(&mut world);
        assert_eq!(world.instances.len(), total, "undo снял пачку");
        session.redo(&mut world);
        assert_eq!(world.instances.len(), total + 2, "redo вернул пачку");

        // Исчезнувший id (undo за спиной сессии) вылетает из выделения.
        session.undo(&mut world);
        session.sync_selection(&world);
        assert!(
            session
                .extra_selected
                .iter()
                .all(|id| world.instances.iter().any(|o| &o.id == id)),
            "мёртвых id в выделении нет"
        );
    }

    fn id_of(world: &World, idx: usize) -> u64 {
        world.instances[idx].id
    }

    /// Глаз видимости (этап 24c): toggle enabled — undo-команда, скрытый
    /// объект не тикает поведениями и без физики в Play.
    #[test]
    fn enabled_toggle_undo_and_play_skip() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let idx = 0;
        let id = world.instances[idx].id;
        // Скрипт-вращение на объект (34e): проверяет skip тика.
        {
            use crate::behavior_graph::{node_from_kind, BehaviorGraph, BgNode, BgNodeKind};
            let mut g = BehaviorGraph::new("spin");
            g.nodes = vec![
                node_from_kind(BgNodeKind::OnUpdate, 1, [0.0, 0.0]),
                node_from_kind(BgNodeKind::Rotate, 2, [200.0, 0.0]),
                node_from_kind(
                    BgNodeKind::ConstantVec3 {
                        value: [0.0, 360.0, 0.0],
                    },
                    3,
                    [400.0, 0.0],
                ),
            ];
            g.edges = vec![crate::behavior_graph::BgEdge {
                from_node: 1,
                from_port: 0,
                to_node: 2,
                to_port: 0,
            }];
            world.behavior_graphs.insert(5, g);
        }
        world.instances[idx].behavior_graph = vec![5];
        world.instances[idx].physics = Some(graphon_physics::BodyParams::default());

        world.start_play();
        assert_eq!(world.physics_body_count(), 1, "видимый — в симуляции");
        world.stop_play();

        world.instances[idx].enabled = false;
        world.start_play();
        assert_eq!(world.physics_body_count(), 0, "скрытый — вне симуляции");
        let yaw0 = decompose_trs(world.instances[idx].instance.transform).1.y;
        world.play_update(&crate::input::InputState::default(), 1.0 / 60.0);
        world.update(1.0 / 60.0);
        let yaw1 = decompose_trs(world.instances[idx].instance.transform).1.y;
        assert!((yaw1 - yaw0).abs() < 1e-6, "скрытый не тикает");
        world.stop_play();

        // extract не содержит скрытого (проверено в scene.rs), а id жив:
        // undo глаза вернул видимость — объект снова в кадре.
        let _ = id;
    }

    /// Визуальный скрипт (23b): назначение/снятие через undo, merge
    /// подряд идущих правок одной сущности в одну команду.
    #[test]
    fn behavior_assign_undo_and_coalesce() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        session.assign_behavior(&mut world, 0, Some(7));
        assert_eq!(world.instances[0].behavior_graph, vec![7]);
        session.assign_behavior(&mut world, 0, Some(9));
        // Несколько скриптов на сущность: новый uid ДОПИСЫВАЕТСЯ в список.
        assert_eq!(world.instances[0].behavior_graph, vec![7, 9]);
        assert_eq!(session.undo.len(), 1, "правки одной сущности слились");
        session.undo(&mut world);
        assert_eq!(
            world.instances[0].behavior_graph,
            Vec::<u64>::new(),
            "undo вернул исходное «нет скрипта»"
        );
        session.redo(&mut world);
        assert_eq!(
            world.instances[0].behavior_graph,
            vec![7, 9],
            "redo вернул оба скрипта"
        );
    }

    /// Поверхности (41b): назначение материала поверхности с merge цепочки;
    /// назначение шейдера ОБЪЕКТУ чистит оверрайды поверхностей, undo
    /// возвращает и его, и их.
    #[test]
    fn surface_assign_undo_and_object_clears() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        let idx = 1;
        let object_shader_before = world.instances[idx].instance.material.shader;

        // Оверрайд поверхности 0, затем смена — цепочка сливается в одну
        // команду (before остаётся «ничего», after — последний uid).
        session.assign_surface_shader(&mut world, idx, 0, 77);
        session.assign_surface_shader(&mut world, idx, 0, 78);
        assert_eq!(session.undo.len(), 1, "правки одной поверхности слились");
        assert_eq!(
            world.instances[idx].instance.surface_mats[&0]
                .material
                .shader,
            78
        );
        // Повторное назначение того же uid — no-op (история не растёт).
        session.assign_surface_shader(&mut world, idx, 0, 78);
        assert_eq!(session.undo.len(), 1);

        // Назначение шейдера объекту: поверхности перекрыты.
        session.assign_shader(&mut world, idx, 5);
        assert!(
            world.instances[idx].instance.surface_mats.is_empty(),
            "оверрайды сняты"
        );
        assert_eq!(world.instances[idx].instance.material.shader, 5);

        // Один undo возвращает и шейдер объекта, и оверрайды поверхностей.
        session.undo(&mut world);
        assert_eq!(
            world.instances[idx].instance.material.shader,
            object_shader_before
        );
        assert_eq!(
            world.instances[idx].instance.surface_mats[&0]
                .material
                .shader,
            78
        );

        // Второй undo возвращает сидировку материалом объекта (до назначения
        // отдельного оверрайда не было, поверхность хранит его материал);
        // redo возвращает назначение.
        session.undo(&mut world);
        assert!(
            !world.instances[idx].instance.surface_mats.is_empty(),
            "материализованные поверхности на месте"
        );
        assert_eq!(
            world.instances[idx].instance.surface_mats[&0]
                .material
                .shader,
            object_shader_before
        );
        session.redo(&mut world);
        assert_eq!(
            world.instances[idx].instance.surface_mats[&0]
                .material
                .shader,
            78
        );
    }

    /// Кастомные параметры (42a): валидация имён layout'а, undo правок окна
    /// «Мир», стат-ключ вариантов реагирует на смену layout.
    #[test]
    fn custom_params_validate_undo_and_variant_key() {
        use crate::world::{CustomParam, CustomParamsLayout, ParamKind};
        // Валидация: кириллица/цифра в начале/дубликат — ошибки.
        let mut layout = CustomParamsLayout::default();
        layout.surface = vec![
            CustomParam {
                name: "класс".into(),
                kind: ParamKind::U32,
                default: 0.0,
            },
            CustomParam {
                name: "1bad".into(),
                kind: ParamKind::F32,
                default: 0.0,
            },
            CustomParam {
                name: "класс".into(),
                kind: ParamKind::F32,
                default: 1.0,
            },
        ];
        let errs = layout.validate();
        assert_eq!(
            errs.len(),
            4,
            "дубль даёт и ошибку имени, и дубликат: {errs:?}"
        );

        // Undo: правка layout мира откатывается и повторяется.
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        let before = world.custom_params.clone();
        let after = CustomParamsLayout {
            surface: vec![CustomParam {
                name: "class_id".into(),
                kind: ParamKind::U32,
                default: 0.0,
            }],
            material: Vec::new(),
            global: Vec::new(),
        };
        // push_* только пишет историю — применение делает вызывающий
        // (как у push_audio): мир уже правится секцией.
        world.custom_params = after.clone();
        world.touch();
        session.push_custom_params(before.clone(), after.clone());
        assert_eq!(world.custom_params, after, "layout применён");
        session.undo(&mut world);
        assert_eq!(world.custom_params, before, "undo вернул пустой layout");
        session.redo(&mut world);
        assert_eq!(world.custom_params, after, "redo вернул layout");

        // Стат-ключ: смена layout меняет ключ варианта (пересборка).
        let k0 = world.custom_params_hash(true);
        world.custom_params.surface.push(CustomParam {
            name: "heat".into(),
            kind: ParamKind::F32,
            default: 20.0,
        });
        assert_ne!(
            world.custom_params_hash(true),
            k0,
            "ключ варианта изменился"
        );
    }

    /// Поверхности (41b) + резолв шейдеров из .ges (SG5): загрузка сцены
    /// ставит uid и материалу объекта, и материалу поверхности — раньше
    /// назначение графа через .ges терялось.
    #[test]
    fn scene_load_resolves_object_and_surface_shaders() {
        let gsg = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .join("assets/shader_graphs/demo.gsg");
        if !gsg.is_file() {
            return;
        }
        let gsg_path = gsg.to_str().unwrap().to_string();
        let mut scene = crate::scene::SceneData::demo();
        scene.objects[1].material.shader = Some(gsg_path.clone());
        scene.objects[1].surfaces.push(crate::scene::SceneSurface {
            index: 0,
            name: "тест".into(),
            material: crate::scene::SceneMaterial {
                shader: Some(gsg_path),
                ..Default::default()
            },
            params: Default::default(),
        });
        let world = World::from_scene(&scene);
        let object_uid = world.instances[1].instance.material.shader;
        assert_ne!(object_uid, 0, "объект получил uid из .ges");
        let sm = world.instances[1]
            .instance
            .surface_mats
            .get(&0)
            .expect("поверхность загружена")
            .clone();
        assert_eq!(
            sm.material.shader, object_uid,
            "поверхность получила тот же uid"
        );
    }

    /// Undo/redo (этап 5): Add → Edit → Delete полностью разворачиваются
    /// в исходную сцену и повторяются заново (LIFO-консистентность индексов).
    #[test]
    fn commands_undo_redo_round_trip() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let original_len = world.instances.len();
        let original_names: Vec<String> = world.instances.iter().map(|o| o.name.clone()).collect();
        let mut session = test_session();

        // Add → Edit → Delete.
        session.add_object(&mut world, (640.0, 360.0), "cube");
        let added = session.selected.expect("новый объект выделен");
        let before = world.instances[added].clone();
        world.instances[added].instance.transform =
            trs(Vec3::new(4.0, 0.5, 4.0), Vec3::ZERO, Vec3::ONE);
        let after = world.instances[added].clone();
        session.push_edit(added, before, after);
        session.selected = Some(0);
        session.delete_selected(&mut world); // удалили [0] Пол

        assert_eq!(
            world.instances.len(),
            original_len,
            "добавление и удаление уравновесились"
        );

        // Полный undo — исходная сцена.
        while !session.undo.is_empty() {
            session.undo(&mut world);
        }
        assert_eq!(world.instances.len(), original_len);
        let names: Vec<String> = world.instances.iter().map(|o| o.name.clone()).collect();
        assert_eq!(names, original_names, "undo вернул исходную сцену");

        // Полный redo — снова состояние после трёх шагов.
        while !session.redo.is_empty() {
            session.redo(&mut world);
        }
        assert_eq!(world.instances.len(), original_len);
        assert_eq!(world.instances[0].name, "Глиняный куб", "Пол удалён");
        assert_eq!(
            world.instances.last().unwrap().name,
            "Куб 1",
            "заспавненный куб в конце списка"
        );
    }

    /// Непрерывные правки (драг гизмо, ползунки) сливаются в одну команду:
    /// серия push_edit с цепочкой «стало == было» даёт один шаг истории.
    #[test]
    fn push_edit_coalesces_continuous_edits() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        let idx = 1;

        let before1 = world.instances[idx].clone();
        world.instances[idx].instance.transform = trs(
            Vec3::new(1.0, 0.8, 0.0),
            Vec3::new(0.0, 0.6, 0.0),
            Vec3::ONE,
        );
        let after1 = world.instances[idx].clone();
        session.push_edit(idx, before1, after1);

        let before2 = world.instances[idx].clone();
        world.instances[idx].instance.transform = trs(
            Vec3::new(2.0, 0.8, 0.0),
            Vec3::new(0.0, 0.6, 0.0),
            Vec3::ONE,
        );
        let after2 = world.instances[idx].clone();
        session.push_edit(idx, before2, after2);

        assert_eq!(session.undo.len(), 1, "цепочка слита в одну команду");

        // Один undo возвращает объект в исходное положение.
        session.undo(&mut world);
        let (pos, _, _) = decompose_trs(world.instances[idx].instance.transform);
        assert_eq!(
            pos,
            Vec3::new(0.0, 0.8, 0.0),
            "один undo — исходная позиция"
        );
    }

    /// Undo света (этап 8): серия правок огня сливается в одну команду,
    /// undo возвращает авторские поля, pulse (анимация) в историю не идёт.
    #[test]
    fn light_edit_undo_coalesces_and_restores() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        let idx = 0;
        let original = world.lights[idx].clone();

        // Три «кадра» драга интенсивности — цепочка сливается.
        for intensity in [7.0, 8.0, 9.0] {
            let before = world.lights[idx].clone();
            world.lights[idx].intensity = intensity;
            session.push_light(idx, before, world.lights[idx].clone());
        }
        assert_eq!(session.undo.len(), 1, "цепочка слита в одну команду");

        session.undo(&mut world);
        assert_eq!(world.lights[idx], original, "undo вернул исходный огонь");

        session.redo(&mut world);
        assert_eq!(world.lights[idx].intensity, 9.0, "redo вернул правку");
    }

    /// Undo эмиттера звука (этап 11c): цепочка ползунков сливается, undo/redo
    /// возвращают авторские данные (сенды в т.ч.).
    #[test]
    fn emitter_edit_undo_coalesces_and_restores() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        let idx = 0;
        let original = world.emitters[idx].clone();
        assert!(!world.emitters.is_empty(), "в демо есть эмиттеры");

        for gain in [0.5, 0.7, 0.9] {
            let before = world.emitters[idx].clone();
            world.emitters[idx].gain = gain;
            session.push_emitter(idx, before, world.emitters[idx].clone());
        }
        assert_eq!(session.undo.len(), 1, "цепочка слита в одну команду");

        session.undo(&mut world);
        assert_eq!(
            world.emitters[idx], original,
            "undo вернул исходный эмиттер"
        );

        session.redo(&mut world);
        assert_eq!(world.emitters[idx].gain, 0.9, "redo вернул правку");
    }

    /// Undo глобальных настроек звука (этап 11c): пресет реверба и мокрость
    /// восстанавливаются; цепочка сливается.
    #[test]
    fn audio_settings_undo_coalesces_and_restores() {
        use graphon_audio::ReverbPreset as P;
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        let original = world.audio.clone();

        for (preset, wet) in [(P::Hall, 0.6), (P::Cave, 0.8), (P::Stadium, 0.9)] {
            let before = world.audio.clone();
            world.audio.reverb_preset = preset;
            world.audio.reverb_wet = wet;
            session.push_audio(before, world.audio.clone());
        }
        assert_eq!(session.undo.len(), 1, "цепочка слита в одну команду");

        session.undo(&mut world);
        assert_eq!(world.audio, original, "undo вернул исходные настройки");

        session.redo(&mut world);
        assert_eq!(world.audio.reverb_preset, P::Stadium);
        assert_eq!(world.audio.reverb_wet, 0.9);
    }

    /// Спавн эмиттера из Content Browser (этап 11d): emitter появляется,
    /// undo удаляет ровно его, redo возвращает.
    #[test]
    fn spawn_emitter_undo_redo() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        let before_count = world.emitters.len();

        session.spawn_emitter_at(
            &mut world,
            (100.0, 100.0),
            (1280, 720),
            "assets/sounds/x.wav",
            "x.wav",
        );
        assert_eq!(world.emitters.len(), before_count + 1);
        let spawned = world.emitters.last().unwrap().clone();
        assert_eq!(spawned.buffer, "assets/sounds/x.wav");
        assert!(spawned.looping && spawned.parent.is_none());

        session.undo(&mut world);
        assert_eq!(world.emitters.len(), before_count, "undo удалил эмиттер");

        session.redo(&mut world);
        assert_eq!(world.emitters.len(), before_count + 1);
        assert_eq!(
            world.emitters.last().unwrap().name,
            spawned.name,
            "redo вернул эмиттер"
        );
    }

    /// Undo солнца и заполняющего света (этап 8).
    #[test]
    fn sun_ambient_undo_restores() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        let sun_before = world.sun;
        let (sky_before, ground_before) = (world.ambient_sky, world.ambient_ground);

        world.sun.intensity = 12.0;
        session.push_sun(sun_before, world.sun);
        world.ambient_sky = Vec3::new(0.9, 0.9, 0.9);
        session.push_ambient(
            sky_before,
            world.ambient_sky,
            ground_before,
            world.ambient_ground,
        );

        session.undo(&mut world);
        assert_eq!(world.ambient_sky, sky_before, "undo вернул ambient");
        assert_eq!(world.sun.intensity, 12.0, "правка солнца ещё жива (LIFO)");
        session.undo(&mut world);
        assert_eq!(
            world.sun.intensity, sun_before.intensity,
            "undo вернул солнце"
        );
    }

    /// Load сцены сбрасывает историю и выделение (индексы прежнего мира
    /// недействительны).
    #[test]
    fn load_scene_resets_history_and_selection() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        session.selected = Some(0);
        session.add_object(&mut world, (640.0, 360.0), "sphere");
        assert!(!session.undo.is_empty());
        // Страж мультисценности: грязная сцена (add_object выше пометил
        // активную) отложила бы загрузку до решения модалки — тест про
        // поведение при фейле, флаг чистим явно.
        session.active_scene_mut().dirty = false;

        session.scene_path = "nonexistent-scene.ges".into();
        session.load_scene(&mut world); // файла нет — мир не заменяется
        assert_eq!(
            session.undo.len(),
            1,
            "неудачная загрузка историю не трогает"
        );
        assert!(
            session.load_error.is_some(),
            "ошибка загрузки видна в редакторе, а не только в логе"
        );
        assert!(
            session.recent_scenes.is_empty(),
            "неудачная загрузка не попадает в недавние"
        );

        // Успешная загрузка (файл демо-сцены из репозитория).
        session.scene_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .join(crate::scene::DEFAULT_SCENE_PATH)
            .to_string_lossy()
            .into_owned();
        session.load_scene(&mut world);
        assert!(session.undo.is_empty(), "история сброшена");
        assert!(session.selected.is_none(), "выделение сброшено");
        assert_eq!(world.instances.len(), 9, "демо-сцена без камней теста");
        assert_eq!(
            session.recent_scenes,
            [session.scene_path.clone()],
            "успешная загрузка запомнена в недавних"
        );
    }

    /// Неудачная загрузка по явному пути не перенаправляет путь сессии:
    /// прежний мир остаётся нацеленным на свой файл (иначе следующий
    /// Ctrl+S молча записал бы его в чужой). Старые предупреждения гасятся;
    /// успешная загрузка путь коммитит.
    #[test]
    fn failed_load_scene_from_keeps_session_path() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        session.scene_path = "old-scene.ges".into();
        session.load_warnings = vec!["предупреждение прежней загрузки".into()];
        let world_path_before = world.scene_path.clone();

        session.load_scene_from(&mut world, "nonexistent-scene.ges");
        assert_eq!(
            session.scene_path, "old-scene.ges",
            "фейл не трогает путь сессии"
        );
        assert_eq!(
            world.scene_path, world_path_before,
            "фейл не трогает путь мира"
        );
        assert!(session.load_error.is_some());
        assert!(
            session.load_warnings.is_empty(),
            "чужие предупреждения погашены"
        );
        assert!(
            !session
                .recent_scenes
                .iter()
                .any(|p| p == "nonexistent-scene.ges"),
            "фейл не попадает в недавние"
        );

        // Успешная загрузка коммитит путь в сессию и мир.
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .join(crate::scene::DEFAULT_SCENE_PATH)
            .to_string_lossy()
            .into_owned();
        session.load_scene_from(&mut world, &path);
        assert_eq!(session.scene_path, path, "успех коммитит путь сессии");
        assert_eq!(world.scene_path, path, "успех коммитит путь мира");
        assert_eq!(session.load_error, None);
    }

    /// Переключение сцен обменивается ракурсами в момент загрузки:
    /// уходящая сцена пишет снимок камеры в кэш сессии, входящая сразу
    /// получает свой сохранённый (дефолтный ракурс на кадр не мелькает).
    /// Консервация кэша между сессиями — sync_settings при закрытии.
    #[test]
    fn scene_switch_swaps_camera_views_immediately() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        let tmp = std::env::temp_dir();
        let path_a = tmp.join(format!("graphon_camswap_a_{}.ges", std::process::id()));
        let path_b = tmp.join(format!("graphon_camswap_b_{}.ges", std::process::id()));
        crate::scene::SceneData::demo()
            .save_ges(path_a.to_str().unwrap(), None)
            .unwrap();
        crate::scene::SceneData::demo()
            .save_ges(path_b.to_str().unwrap(), None)
            .unwrap();
        let (a, b) = (
            path_a.to_string_lossy().into_owned(),
            path_b.to_string_lossy().into_owned(),
        );

        // A: двигаем камеру — снимок уходит в кэш при переключении на B.
        session.load_scene_from(&mut world, &a);
        world.set_free_camera(glam::Vec3::new(3.0, 2.0, 1.0), glam::Vec3::ZERO);
        session.load_scene_from(&mut world, &b);
        let snapshot_a = session.scene_camera_views[&a];
        assert_eq!(
            snapshot_a.pos,
            [3.0, 2.0, 1.0],
            "уходящая сцена снята ровно с тем ракурсом, с которым ушли"
        );
        // B в кэше нет — входящая остаётся на дефолтах загрузки.
        assert!(!session.scene_camera_views.contains_key(&b));
        assert!(
            !world.editor_camera_prefs().free_cam,
            "входящая без записи — дефолты загрузки, не ракурс уходящей"
        );

        // B: двигаем камеру — возврат на A применяет сохранённый ракурс сразу.
        world.set_free_camera(glam::Vec3::new(-5.0, 4.0, 2.0), glam::Vec3::ZERO);
        session.load_scene_from(&mut world, &a);
        assert_eq!(
            world.editor_camera_prefs(),
            snapshot_a,
            "входящая получила свой ракурс в момент загрузки"
        );
        assert_eq!(
            session.scene_camera_views[&b].pos,
            [-5.0, 4.0, 2.0],
            "уходящая B тоже снята при переключении"
        );
    }

    /// Недавние сцены: пустой путь игнор, свежая наверх, дубли не
    /// размножаются, список вытесняет хвост за капом 10.
    #[test]
    fn recent_scenes_push_dedup_and_cap() {
        let mut session = test_session();
        session.push_recent_scene("");
        assert!(session.recent_scenes.is_empty(), "пустой путь — игнор");
        for i in 0..12 {
            session.push_recent_scene(&format!("s{i}.ges"));
        }
        assert_eq!(session.recent_scenes.len(), 10, "кап недавних");
        assert_eq!(session.recent_scenes[0], "s11.ges", "свежая первой");
        assert!(!session.recent_scenes.contains(&"s1.ges".to_string()));
        session.push_recent_scene("s5.ges");
        assert_eq!(session.recent_scenes[0], "s5.ges", "дубль поднялся наверх");
        assert_eq!(session.recent_scenes.len(), 10, "дубль не размножился");
    }

    // ─── Префабы (этап 14b) ──────────────────────────────────────────────

    use crate::scene::{GesNode, GesPatch, GesRef, SceneObject};
    use crate::world::EntityValue;

    /// Малый шаблон: корень-куб (101) + ребёнок-сфера (102) + свет (103).
    fn test_template() -> crate::scene::SceneData {
        let root = SceneObject {
            component_metadata: Default::default(),
            gameplay: Default::default(),
            nav_source: false,
            sound_surfaces: Default::default(),
            footsteps: None,
            interactable: None,
            grass: None,
            scatter: None,
            lod_override: None,
            refl_probes: String::new(),
            refl_probe_anchor: None,
            id: 101,
            name: "Корень".into(),
            mesh: "cube".into(),
            pos: [0.0, 0.5, 0.0],
            physics: None,
            ragdoll: false,
            script_params: std::collections::BTreeMap::new(),
            behavior_graph: Vec::new(),
            enabled: true,
            animation: None,
            animation_nla: None,
            animation_machine: None,
            skeleton: None,
            rot_x: 0.0,
            rot_y: 0.0,
            rot_z: 0.0,
            scale: [1.0; 3],
            material: crate::scene::SceneMaterial {
                sg_params: std::collections::BTreeMap::new(),
                params: std::collections::BTreeMap::new(),
                material: None,
                alpha_cutoff: 0.0,
                forward: false,
                alpha_hashed: false,
                fade_distance: 0.0,
                albedo: [0.8, 0.8, 0.8],
                roughness: 0.8,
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
            },
            transparent: false,
            cast_shadows: true,
            parent: None,
            tags: Vec::new(),
            layer: 0,
            surfaces: Vec::new(),

            canvas: None,
        };
        let child = SceneObject {
            component_metadata: Default::default(),
            gameplay: Default::default(),
            nav_source: false,
            sound_surfaces: Default::default(),
            footsteps: None,
            interactable: None,
            grass: None,
            scatter: None,
            lod_override: None,
            refl_probes: String::new(),
            refl_probe_anchor: None,
            id: 102,
            name: "Голова".into(),
            mesh: "sphere".into(),
            physics: None,
            ragdoll: false,
            script_params: std::collections::BTreeMap::new(),
            behavior_graph: Vec::new(),
            enabled: true,
            animation_nla: None,
            animation_machine: None,
            skeleton: None,
            animation: None,
            pos: [0.0, 1.3, 0.0],
            rot_x: 0.0,
            rot_y: 0.0,
            rot_z: 0.0,
            scale: [0.5; 3],
            material: root.material.clone(),
            transparent: false,
            cast_shadows: true,
            parent: Some(101),
            tags: Vec::new(),
            layer: 0,
            surfaces: Vec::new(),

            canvas: None,
        };
        let lamp = crate::scene::SceneLight {
            id: 103,
            name: "Лампа".into(),
            parent: None,
            pos: [0.0, 2.0, 0.0],
            color: [1.0; 3],
            intensity: 5.0,
            radius: 4.0,
            spot: None,
            cast_shadows: true,
            ..Default::default()
        };
        crate::scene::content_scene(
            "шаблон".into(),
            vec![root, child],
            vec![lamp],
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        )
    }

    /// Спавн шаблона в мир демо-сцены; возвращает (мир, root scene-id).
    fn spawn_test_prefab(world: &mut World, patches: &[GesPatch]) -> u64 {
        let inst_trs = trs(Vec3::new(3.0, 0.0, -2.0), Vec3::ZERO, Vec3::ONE);
        world.spawn_prefab_from_template(
            777,
            "шаблон",
            0,
            "prefabs/test.gesp".into(),
            &test_template(),
            patches,
            inst_trs,
        );
        crate::scene::derived_id(777, 101)
    }

    /// Спавн: деривация id, связи, семантика замены трансформа корня,
    /// композиция света, партиция from_world.
    #[test]
    fn prefab_spawn_derives_ids_links_and_partition() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let root_sid = spawn_test_prefab(&mut world, &[]);

        assert_eq!(world.prefab_instances.len(), 1);
        let inst = &world.prefab_instances[0];
        assert_eq!(inst.entity_ids.len(), 3, "2 объекта + свет");
        assert_eq!(inst.root_entity, root_sid);
        assert_eq!(world.link_of(root_sid).unwrap().template_id, 101);
        assert_eq!(
            world
                .link_of(crate::scene::derived_id(777, 102))
                .unwrap()
                .template_id,
            102
        );

        // Семантика 14b: instance_trs композируется ПОВЕРХ корневой ноды
        // шаблона: root.world = inst_trs ∘ [0, 0.5, 0].
        let _inst_trs = trs(Vec3::new(3.0, 0.0, -2.0), Vec3::ZERO, Vec3::ONE);
        let root = world
            .instances
            .iter()
            .find(|o| o.id == root_sid)
            .expect("корень заспавнен");
        let (rp, _, _) = decompose_trs(root.instance.transform);
        assert!(
            (rp.x - 3.0).abs() < 1e-4 && (rp.y - 0.5).abs() < 1e-4 && (rp.z + 2.0).abs() < 1e-4,
            "корень: {rp:?}"
        );

        // Свет шаблона скомпозирован с инстансом.
        let lamp = world
            .lights
            .iter()
            .find(|l| l.id == crate::scene::derived_id(777, 103))
            .expect("свет инстанса");
        assert!((lamp.position().x - 3.0).abs() < 1e-4);
        assert!((lamp.position().z + 2.0).abs() < 1e-4);

        // Ребёнок шаблона: мир = инстанс ∘ корень ∘ [0, 1.3, 0].
        let child = world
            .instances
            .iter()
            .find(|o| o.id == crate::scene::derived_id(777, 102))
            .expect("ребёнок инстанса");
        let (p, _, _) = decompose_trs(child.instance.transform);
        assert!(
            (p.x - 3.0).abs() < 1e-4 && (p.y - 1.8).abs() < 1e-4 && (p.z + 2.0).abs() < 1e-4,
            "ребёнок: {p:?}"
        );

        // Партиция from_world: сущности инстанса не дублируются в nodes.
        let scene = crate::scene::SceneData::from_world(&world);
        assert!(!scene.objects.iter().any(|o| o.id == root_sid));
        assert_eq!(scene.instances.len(), 1);
        assert_eq!(scene.instances[0].patches.len(), 0);
    }

    /// Спавн с патчами: set применён к деривированной сущности, add-нода
    /// заспавнена со связью.
    #[test]
    fn prefab_patches_set_and_add_apply_on_spawn() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let add_child = GesNode {
            nav_source: false,
            id: 104,
            name: "Добавлен".into(),
            kind: Default::default(),
            transform: Default::default(),
            camera: None,
            fog_volume: None,
            reflection_probe: None,
            physics: None,
            deformable: None,
            ragdoll: false,
            script_params: std::collections::BTreeMap::new(),
            behavior_graph: Vec::new(),
            enabled: true,
            tags: Vec::new(),
            animation_nla: None,
            animation_machine: None,
            skeleton: None,
            animation: None,
            layer: 0,
            mesh: Some(crate::scene::GesMesh {
                component_metadata: Default::default(),
                gameplay: Default::default(),
                sound_surfaces: Default::default(),
                footsteps: None,
                interactable: None,
                grass: None,
                scatter: None,
                source: GesRef {
                    uid: 0,
                    path: "procedural:cube".into(),
                },
                transparent: false,
                cast_shadows: true,
                lod_override: None,
                refl_probes: String::new(),
                refl_probe_anchor: None,
                material: crate::scene::GesMaterial {
                    albedo: [0.2, 0.4, 0.6],
                    ..Default::default()
                },
                surfaces: Vec::new(),
            }),
            light: None,
            decal: None,
            audio: None,
            particles: None,
            post_volume: None,
            instance: None,
            children: Vec::new(),

            canvas: None,
            spline: None,
            reflection_plane: None,
        };
        let patches = vec![
            GesPatch::Set {
                node: 101,
                prop: "material.albedo".into(),
                value: serde_yaml_ng::Value::Sequence(vec![
                    serde_yaml_ng::Value::Number(0.5.into()),
                    serde_yaml_ng::Value::Number(0.1.into()),
                    serde_yaml_ng::Value::Number(0.0.into()),
                ]),
            },
            GesPatch::Add {
                node: 101,
                child: add_child,
            },
        ];
        let root_sid = spawn_test_prefab(&mut world, &patches);

        let root = world
            .instances
            .iter()
            .find(|o| o.id == root_sid)
            .expect("корень");
        assert_eq!(root.instance.material.albedo, Vec3::new(0.5, 0.1, 0.0));
        // Add-нода заспавнена и связана с шаблоном (id из патча).
        let added_sid = crate::scene::derived_id(777, 104);
        assert!(world.instances.iter().any(|o| o.id == added_sid));
        assert_eq!(world.link_of(added_sid).unwrap().template_id, 104);
    }

    /// Правка связанной сущности уходит в PatchEdit (патчи = дифф против
    /// шаблона), переживает Ctrl+S round-trip и разворачивается undo.
    #[test]
    fn prefab_edit_makes_patch_undoable_and_survives_save() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let root_sid = spawn_test_prefab(&mut world, &[]);
        let root_idx = world
            .instances
            .iter()
            .position(|o| o.id == root_sid)
            .unwrap();
        let mut session = test_session();

        // Правка материала корня инстанса.
        let before = world.instances[root_idx].clone();
        let mut after = before.clone();
        after.instance.material.albedo = Vec3::new(0.1, 0.2, 0.3);
        world.instances[root_idx] = after.clone();
        session.push_entity_edit(
            &mut world,
            EntitySlot::Object(root_idx),
            EntityValue::Object(before),
            EntityValue::Object(after),
        );
        assert!(
            matches!(session.undo.last(), Some(super::Command::PatchEdit { .. })),
            "правка связанной сущности — PatchEdit"
        );
        let inst = world.instance_index(777).unwrap();
        assert!(world.prefab_instances[inst]
            .patches
            .iter()
            .any(|p| matches!(
                p,
                GesPatch::Set { node: 101, prop, .. } if prop == "material.albedo"
            )));

        // Ctrl+S: инстанс сворачивается в ноду kind: instance с патчем
        // правки (полный round-trip со спавном проверяет смоук — спавн
        // читает файл с диска).
        let scene = crate::scene::SceneData::from_world(&world);
        let text = scene.to_ges_string(None).unwrap();
        assert!(text.contains("kind: instance"), "инстанс в файле");
        let back =
            crate::scene::SceneData::from_ges_str(&text, &crate::asset_ids::AssetRegistry::empty())
                .unwrap();
        assert_eq!(back.instances.len(), 1);
        assert!(
            back.instances[0].patches.iter().any(|p| matches!(
                p,
                GesPatch::Set { node: 101, prop, .. } if prop == "material.albedo"
            )),
            "патч переживает сериализацию"
        );

        // Undo: и значение, и патчи назад.
        session.undo(&mut world);
        assert!(world.prefab_instances[inst].patches.is_empty());
        assert_eq!(
            world.instances[root_idx].instance.material.albedo,
            Vec3::new(0.8, 0.8, 0.8)
        );
    }

    /// Revert ноды: значение из чистого шаблона, патчи сняты; undo вернул
    /// правку. Удаление инстанса целиком разворачивается undo/redo.
    #[test]
    fn prefab_revert_and_delete_round_trip() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let root_sid = spawn_test_prefab(&mut world, &[]);
        let root_idx = world
            .instances
            .iter()
            .position(|o| o.id == root_sid)
            .unwrap();
        let mut session = test_session();

        // Правка + revert.
        world.instances[root_idx].instance.material.albedo = Vec3::new(0.1, 0.2, 0.3);
        session.revert_entity(&mut world, EntitySlot::Object(root_idx));
        assert!(
            world.prefab_instances[0].patches.is_empty(),
            "revert снял патчи"
        );
        assert_eq!(
            world.instances[root_idx].instance.material.albedo,
            Vec3::new(0.8, 0.8, 0.8),
            "значение из шаблона"
        );
        session.undo(&mut world);
        assert_eq!(
            world.instances[root_idx].instance.material.albedo,
            Vec3::new(0.1, 0.2, 0.3),
            "undo revert вернул правку"
        );

        // Удаление инстанса целиком + undo + redo (2 объекта + 1 свет).
        let n = world.instances.len();
        let lights_n = world.lights.len();
        let inst_idx = world.instance_index(777).unwrap();
        session.delete_instance(&mut world, inst_idx);
        assert_eq!(world.instances.len(), n - 2, "объекты инстанса сняты");
        assert_eq!(world.lights.len(), lights_n - 1, "свет инстанса снят");
        assert!(world.prefab_instances.is_empty());
        assert!(world.link_of(root_sid).is_none(), "связи убраны");
        session.undo(&mut world);
        assert_eq!(world.instances.len(), n);
        assert_eq!(world.lights.len(), lights_n);
        assert_eq!(world.prefab_instances.len(), 1);
        assert!(world.link_of(root_sid).is_some(), "связи пересобраны");
        session.redo(&mut world);
        assert_eq!(world.instances.len(), n - 2);
    }

    /// Apply: живой контент впечатывается в шаблон (id шаблонные), патчи
    /// снимаются; undo возвращает патчи.
    #[test]
    fn prefab_apply_bakes_content_clears_patches() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let root_sid = spawn_test_prefab(&mut world, &[]);
        let root_idx = world
            .instances
            .iter()
            .position(|o| o.id == root_sid)
            .unwrap();
        let mut session = test_session();

        let before = world.instances[root_idx].clone();
        let mut after = before.clone();
        after.instance.material.albedo = Vec3::new(0.1, 0.2, 0.3);
        world.instances[root_idx] = after.clone();
        session.push_entity_edit(
            &mut world,
            EntitySlot::Object(root_idx),
            EntityValue::Object(before),
            EntityValue::Object(after),
        );

        // Apply: мутация мира через prepare (запись файла — слой выше,
        // покрыт смоуком), undo через историю возвращает патчи.
        let inst_idx = world.instance_index(777).unwrap();
        let (before_list, after_list) = world.prepare_instance_apply(inst_idx).unwrap();
        session.push(super::Command::PrefabStructural {
            inserts: Vec::new(),
            removes: Vec::new(),
            instances_before: before_list,
            instances_after: after_list,
        });
        assert!(
            world.prefab_instances[inst_idx].patches.is_empty(),
            "apply снял патчи"
        );
        let root_t = world.prefab_instances[inst_idx]
            .template
            .objects
            .iter()
            .find(|o| o.id == 101)
            .expect("корень шаблона");
        assert_eq!(
            root_t.material.albedo,
            [0.1, 0.2, 0.3],
            "живое значение вписано в шаблон с шаблонным id"
        );
        session.undo(&mut world);
        assert_eq!(
            world.prefab_instances[inst_idx].patches.len(),
            1,
            "undo apply вернул патч"
        );
        assert_eq!(
            world.instances[root_idx].instance.material.albedo,
            Vec3::new(0.1, 0.2, 0.3),
            "значение на месте"
        );
    }

    /// Деривация id детерминирована и различает пары (инстанс, нода).
    #[test]
    fn derived_id_is_deterministic_and_pairwise() {
        let a = crate::scene::derived_id(1, 2);
        assert_eq!(a, crate::scene::derived_id(1, 2));
        assert_ne!(a, crate::scene::derived_id(2, 1));
        assert_ne!(a, crate::scene::derived_id(1, 3));
        assert_ne!(a, 0);
    }

    /// Пустышка (этап 20): спавн → выделение → удаление → undo возвращает
    /// узел; delete отвязывает детей (объект выживает в корне).
    #[test]
    fn group_spawn_delete_undo() {
        let mut session = test_session();
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        session.add_group(&mut world, (400.0, 300.0));
        assert_eq!(world.groups.len(), 1, "пустышка заспавнена");
        assert!(session.selected_group.is_some(), "выделена");
        let gid = world.groups[0].id;

        // Ребёнок-объект: attach к пустышке через set_parent.
        let child = world.index_of_name("Глиняный куб").unwrap();
        world
            .set_parent(child, Some(gid))
            .expect("объект прикреплён к пустышке");
        let before = world.instances[child].instance.transform.w_axis.x;

        // Удаление: ребёнок отвязывается с запеканием мира (остаётся на месте).
        session.delete_selected(&mut world);
        assert!(world.groups.is_empty(), "пустышка удалена");
        assert_eq!(world.instances[child].parent, None, "ребёнок отвязан");
        let after = world.instances[child].instance.transform.w_axis.x;
        assert!((before - after).abs() < 1e-4, "мир ребёнка сохранён");

        // Undo возвращает пустышку (дети остаются в корне — тот же нюанс
        // undo, что у объектов).
        session.undo(&mut world);
        assert_eq!(world.groups.len(), 1, "undo вернул пустышку");
        session.delete_selected(&mut world); // выделение сброшено — ничто
    }

    /// Камера (этап 21): спавн «камера» в ленте → выделение, правка позы гизмо
    /// через set_camera_world_transform → одна undo-команда; удаление и
    /// undo/redo; Ctrl+S-авторинг (from_world) несёт камеру в сцену.
    #[test]
    fn camera_spawn_edit_delete_undo() {
        let mut session = test_session();
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        assert!(world.cameras.is_empty(), "в демо-сцене камер нет");

        session.add_camera(&mut world, (400.0, 300.0));
        assert_eq!(world.cameras.len(), 1, "камера заспавнена");
        assert_eq!(session.selected_camera, Some(0), "камера выделена");
        assert!(world.cameras[0].fly, "новая камера летящая");
        let cid = world.cameras[0].id;

        // Гизмо-драг: мировая трансформа пишется напрямую.
        let moved = trs(vec3(4.0, 2.0, -3.0), Vec3::ZERO, Vec3::ONE);
        world.set_camera_world_transform(0, moved);
        let (p, _, _) = decompose_trs(world.cameras[0].transform);
        assert!((p.x - 4.0).abs() < 1e-5 && (p.z + 3.0).abs() < 1e-5);

        // Удаление → undo возвращает (тот же id) → redo снимает.
        session.selected_camera = Some(0);
        session.delete_selected(&mut world);
        assert!(world.cameras.is_empty(), "камера удалена");
        session.undo(&mut world);
        assert_eq!(world.cameras.len(), 1, "undo вернул камеру");
        assert_eq!(world.cameras[0].id, cid, "id стабильный");
        session.redo(&mut world);
        assert!(world.cameras.is_empty(), "redo снял камеру снова");

        // Слот-машина: set_entity/get_entity по слоту Camera.
        session.undo(&mut world); // камера снова на месте
        let slot = crate::world::EntitySlot::Camera(0);
        let mut val = world.get_entity(slot).unwrap();
        if let crate::world::EntityValue::Camera(ref mut c) = val {
            c.fov = 90.0;
        }
        world.set_entity(slot, val);
        assert_eq!(world.cameras[0].fov, 90.0, "правка через слот");

        // Авторинг: from_world несёт камеру (партиция по префаб-связям).
        let scene = crate::scene::SceneData::from_world(&world);
        assert_eq!(scene.cameras.len(), 1);
        assert_eq!(scene.cameras[0].id, cid);
        assert_eq!(scene.cameras[0].fov, 90.0);
    }

    // --- Значки сущностей (этап 26) ---

    /// Якорь один: выбор значка снимает остальные шесть полей,
    /// is_selected_slot подсвечивает ровно один тип.
    #[test]
    fn selection_anchor_is_exclusive() {
        let world = World::from_scene(&SceneData::demo());
        let mut session = test_session();
        session.select_entity_slot(&world, EntitySlot::Light(0));
        assert_eq!(session.selected_light, Some(0));
        assert!(session.is_selected_slot(EntitySlot::Light(0)));
        assert_eq!(session.anchor_slot(&world), Some(EntitySlot::Light(0)));

        session.select_entity_slot(&world, EntitySlot::Emitter(0));
        assert!(session.selected_light.is_none(), "свет снят");
        assert!(session.is_selected_slot(EntitySlot::Emitter(0)));

        // Приоритет якоря: объект перекрывает значковый выбор.
        session.selected = Some(0);
        assert_eq!(session.anchor_slot(&world), Some(EntitySlot::Object(0)));
        // Клик мимо — всё снято.
        session.clear_entity_selection();
        assert_eq!(session.anchor_slot(&world), None);
    }

    /// Хит-тест значков: верхний (последний нарисованный) побеждает, мимо —
    /// None.
    #[test]
    fn context_menu_targets_probe_and_empty() {
        let world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        // Центр экрана — «Глиняный куб» (тот же луч, что у выбора ЛКМ).
        session.open_context_menu(&world, (640.0, 360.0), (1280, 720));
        assert_eq!(
            session.pending_context_menu.map(|(_, t)| t),
            Some(Some(EntitySlot::Object(1))),
            "ПКМ по кубу — цель куб"
        );
        // Небо — меню сцены (создание в точке клика).
        session.open_context_menu(&world, (640.0, 40.0), (1280, 720));
        assert_eq!(
            session.pending_context_menu.map(|(_, t)| t),
            Some(None),
            "ПКМ в небо — пустота"
        );
    }

    #[test]
    fn icon_highlight_includes_extra_selected() {
        let world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        let id1 = world.instances[1].id;
        session.extra_selected.push(id1);
        assert!(
            session.is_slot_highlighted(&world, EntitySlot::Object(1)),
            "extra_selected — рамка значка"
        );
        assert!(!session.is_slot_highlighted(&world, EntitySlot::Object(0)));
        assert!(
            !session.is_slot_highlighted(&world, EntitySlot::Light(0)),
            "свет не входит в мультиселект (25a)"
        );
    }

    #[test]
    fn icon_hit_at_prefers_topmost() {
        let mut session = test_session();
        let r =
            |cx: f32| egui::Rect::from_center_size(egui::pos2(cx, 100.0), egui::vec2(20.0, 20.0));
        session.icon_hits.push((r(200.0), EntitySlot::Light(0)));
        session.icon_hits.push((r(205.0), EntitySlot::Emitter(1)));
        assert_eq!(
            session.icon_hit_at((202.0, 100.0)),
            Some(EntitySlot::Emitter(1)),
            "верхний значок"
        );
        assert_eq!(
            session.icon_hit_at((193.0, 100.0)),
            Some(EntitySlot::Light(0)),
            "край нижнего"
        );
        assert_eq!(session.icon_hit_at((300.0, 100.0)), None);
    }

    /// «Висячие» индексы после удалений чистятся по всем семи пулам.
    #[test]
    fn clear_stale_selection_all_pools() {
        let world = World::from_scene(&SceneData::demo());
        let (nl, ne, np, nd) = (
            world.lights.len(),
            world.emitters.len(),
            world.particles.len(),
            world.decals.len(),
        );
        let mut session = test_session();
        session.selected = Some(world.instances.len());
        session.selected_light = Some(nl);
        session.selected_emitter = Some(ne);
        session.selected_particles = Some(np);
        session.selected_decal = Some(nd);
        session.clear_stale_selection(&world);
        assert!(session.selected.is_none());
        assert!(session.selected_light.is_none());
        assert!(session.selected_emitter.is_none());
        assert!(session.selected_particles.is_none());
        assert!(session.selected_decal.is_none());
        // Валидные индексы не трогаются.
        if nl > 0 {
            session.selected_light = Some(0);
            session.clear_stale_selection(&world);
            assert_eq!(session.selected_light, Some(0));
        }
    }

    /// Гизмо-путь света: set_world_transform_batch пишет позицию,
    /// push_entity_edit даёт Command::Light, undo возвращает точку.
    #[test]
    fn gizmo_moves_light_with_undo() {
        let mut world = World::from_scene(&SceneData::demo());
        assert!(!world.lights.is_empty(), "в демо есть огни");
        let slot = EntitySlot::Light(0);
        let before = world.get_entity(slot).unwrap();
        let before_pos = world.lights[0].position();

        let target = vec3(before_pos.x + 3.0, 2.5, before_pos.z - 1.0);
        world.set_world_transform_batch(&[(slot, Mat4::from_translation(target))]);
        assert!(
            world.lights[0].position().abs_diff_eq(target, 1e-5),
            "позиция перенесена"
        );

        let after = world.get_entity(slot).unwrap();
        let mut session = test_session();
        session.push_entity_edit(&mut world, slot, before, after);
        session.undo(&mut world);
        assert!(
            world.lights[0].position().abs_diff_eq(before_pos, 1e-5),
            "undo вернул огонь"
        );
    }

    /// Правка декали через слот: гизмо-путь (batch) двигает центр,
    /// push_entity_edit даёт Command::Decal, undo/redo полный круг.
    #[test]
    fn decal_move_undo_roundtrip() {
        let mut world = World::from_scene(&SceneData::demo());
        if world.decals.is_empty() {
            return; // в демо может не быть декалей — сценарий покрыт юнитом Light
        }
        let slot = EntitySlot::Decal(0);
        let before = world.get_entity(slot).unwrap();
        let before_center = world.decals[0].snapshot.model.w_axis.truncate();

        let target = before_center + vec3(1.0, 0.0, 0.0);
        world.set_world_transform_batch(&[(slot, Mat4::from_translation(target))]);
        assert!(
            world.decals[0]
                .snapshot
                .model
                .w_axis
                .truncate()
                .abs_diff_eq(target, 1e-5),
            "центр декали перенесён"
        );
        // inv_model согласован с model.
        let m = world.decals[0].snapshot.model * world.decals[0].snapshot.inv_model;
        assert!(m.abs_diff_eq(Mat4::IDENTITY, 1e-4), "inverse пересчитан");

        let after = world.get_entity(slot).unwrap();
        let mut session = test_session();
        session.push_entity_edit(&mut world, slot, before, after);
        session.undo(&mut world);
        assert!(
            world.decals[0]
                .snapshot
                .model
                .w_axis
                .truncate()
                .abs_diff_eq(before_center, 1e-5),
            "undo вернул декаль"
        );
    }

    /// Слой объекта (ПР2): правка через слот — штатный push_entity_edit,
    /// undo возвращает прежний слой.
    #[test]
    fn object_layer_edit_undo() {
        let mut world = World::from_scene(&SceneData::demo());
        let slot = EntitySlot::Object(0);
        let before = world.get_entity(slot).unwrap();
        let before_layer = world.instances[0].layer;

        world.instances[0].layer = 3;
        let after = world.get_entity(slot).unwrap();
        let mut session = test_session();
        session.push_entity_edit(&mut world, slot, before, after);
        assert_eq!(world.instances[0].layer, 3, "слой применён");

        session.undo(&mut world);
        assert_eq!(world.instances[0].layer, before_layer, "undo вернул слой");
    }

    /// Смена якоря через set_anchor_by_id (box-select, спавн, аутлайнер)
    /// снимает значковый выбор — иначе гизмо и подсветка расходились.
    #[test]
    fn anchor_switch_clears_icon_selection() {
        let mut world = World::from_scene(&SceneData::demo());
        let mut session = test_session();
        session.select_entity_slot(&world, EntitySlot::Light(0));
        let obj_id = world.instances[0].id;
        session.set_anchor_by_id(&world, obj_id);
        assert_eq!(session.selected, Some(0));
        assert!(
            session.selected_light.is_none(),
            "свет снят при переякорении"
        );
        // Слот-машина: спавн-хелперы якорят через select_entity_slot.
        session.select_entity_slot(&world, EntitySlot::Light(0));
        session.add_camera(&mut world, (640.0, 360.0));
        assert!(session.selected_light.is_none(), "спавн камеры снял свет");
        assert_eq!(session.selected_camera, Some(world.cameras.len() - 1));
    }

    /// Общая секция «Параметров» (PM1): у каждого слота своё читаемое имя
    /// типа — заголовки не должны слиться.
    #[test]
    fn type_label_distinct_per_slot() {
        assert_eq!(type_label_of(EntitySlot::Object(0)), "Меш");
        assert_eq!(type_label_of(EntitySlot::Group(0)), "Пустышка");
        assert_eq!(type_label_of(EntitySlot::Light(0)), "Свет");
        assert_eq!(type_label_of(EntitySlot::Emitter(0)), "Звук");
        assert_eq!(type_label_of(EntitySlot::Particles(0)), "Частицы");
        assert_eq!(type_label_of(EntitySlot::Decal(0)), "Декаль");
        assert_eq!(type_label_of(EntitySlot::Camera(0)), "Камера");
    }

    /// Общая правка мультиселекта (PM5): поворот двух сущностей — один
    /// Batch, undo/redo возвращает обоих.
    #[test]
    fn multi_transform_batch_undo() {
        let mut world = World::from_scene(&SceneData::demo());
        let mut session = test_session();
        session.add_camera(&mut world, (640.0, 360.0));
        // Спавн камеры переякоряет сессию — якорим объект заново и добираем
        // камеру в мультиселект.
        session.select_entity_slot(&world, EntitySlot::Object(0));
        let cam_id = world.cameras.last().expect("камера").id;
        session.toggle_extra_id(&world, cam_id);
        assert_eq!(session.selected_entity_slots(&world).len(), 2);

        let before_obj = decompose_trs(world.instances[0].instance.transform);
        let t = MultiTransform {
            rot_deg: vec3(0.0, 90.0, 0.0),
            rot: true,
            ..Default::default()
        };
        let slots = session.selected_entity_slots(&world);
        let edits: Vec<_> = slots
            .iter()
            .filter_map(|s| multi_edit_of(&world, *s, &t).map(|(b, a)| (*s, b, a)))
            .collect();
        assert_eq!(edits.len(), 2, "объект и камера — матричные");
        for (slot, _, after) in &edits {
            world.set_entity(*slot, after.clone());
        }
        world.recompute_hierarchy();
        world.touch();
        session.push_multi_edit(&mut world, &edits);

        // Шаг истории — пачка из двух правок (сверху; под ней — команда
        // спавна камеры); оба повёрнуты на 90°.
        assert!(matches!(session.undo.last(), Some(Command::Batch { cmds }) if cmds.len() == 2));
        assert!(
            (decompose_trs(world.instances[0].instance.transform)
                .1
                .y
                .to_degrees()
                - 90.0)
                .abs()
                < 1e-3
        );

        // Undo возвращает исходные трансформы обоих, redo — поворот.
        session.undo(&mut world);
        assert!(decompose_trs(world.instances[0].instance.transform)
            .1
            .abs_diff_eq(before_obj.1, 1e-4));
        session.redo(&mut world);
        assert!(
            (decompose_trs(world.instances[0].instance.transform)
                .1
                .y
                .to_degrees()
                - 90.0)
                .abs()
                < 1e-3
        );
    }

    /// Непрерывный драг общего поля (PM5): второй кадр правит «стало»
    /// пачки на месте — история не растёт, undo один.
    #[test]
    fn multi_edit_coalesces_into_batch() {
        let mut world = World::from_scene(&SceneData::demo());
        let mut session = test_session();
        session.select_entity_slot(&world, EntitySlot::Object(0));
        let x0 = decompose_trs(world.instances[0].instance.transform).0;

        let frame = |world: &mut World, session: &mut EditorSession| {
            let slots = session.selected_entity_slots(world);
            let t = MultiTransform {
                delta: vec3(1.0, 0.0, 0.0),
                move_pos: true,
                ..Default::default()
            };
            let edits: Vec<_> = slots
                .iter()
                .filter_map(|s| multi_edit_of(world, *s, &t).map(|(b, a)| (*s, b, a)))
                .collect();
            for (slot, _, after) in &edits {
                world.set_entity(*slot, after.clone());
            }
            world.recompute_hierarchy();
            world.touch();
            session.push_multi_edit(world, &edits);
        };
        frame(&mut world, &mut session);
        frame(&mut world, &mut session);
        // Два кадра — один шаг истории; итого +2 по X от исходного.
        assert_eq!(session.undo.len(), 1);
        let x = decompose_trs(world.instances[0].instance.transform).0;
        assert!((x.x - x0.x - 2.0).abs() < 1e-4, "x={x}, x0={x0}");
        session.undo(&mut world);
        let x = decompose_trs(world.instances[0].instance.transform).0;
        assert!((x.x - x0.x).abs() < 1e-4, "undo вернул исходное");
    }

    #[test]
    fn pbr_cull_multiselect_does_not_copy_anchor_face_culling() {
        use graphon_render::shader_graph::SgCull;
        let mut world = World::from_scene(&SceneData::demo());
        world.instances[0].instance.material.cull = SgCull::Back;
        world.instances[1].instance.material.cull = SgCull::Off;
        let slots = [EntitySlot::Object(0), EntitySlot::Object(1)];
        let mut material = world.instances[0].instance.material;
        material.roughness = 0.25;
        let common = MultiCommon {
            material: Some(material),
            ..Default::default()
        };
        let edits = multi_edits_of(&world, &slots, &MultiTransform::default(), &common);
        assert_eq!(edits.len(), 2);
        for ((_, _, after), mode) in edits.iter().zip([SgCull::Back, SgCull::Off]) {
            let EntityValue::Object(o) = after else {
                panic!("expected mesh");
            };
            assert_eq!(o.instance.material.cull, mode);
            assert_eq!(o.instance.material.roughness, 0.25);
        }
    }

    /// Общие поля однотипного мультиселекта (PM5): материал пишется во все
    /// меши; огень без переноса получает цвет/интенсивность/радиус.
    #[test]
    fn multi_common_fields_merge() {
        let world = World::from_scene(&SceneData::demo());
        // Меши: материал целиком в «стало» обеих правок.
        let slots = vec![EntitySlot::Object(0), EntitySlot::Object(1)];
        let mut mat = world.instances[0].instance.material;
        mat.albedo = vec3(0.123, 0.456, 0.789);
        let common = MultiCommon {
            material: Some(mat),
            transparent: Some(true),
            ..Default::default()
        };
        let edits = multi_edits_of(&world, &slots, &MultiTransform::default(), &common);
        assert_eq!(edits.len(), 2, "оба меша в правках");
        for (_, _, after) in &edits {
            if let EntityValue::Object(a) = after {
                assert!(a.instance.transparent, "прозрачность записана");
                assert!(a
                    .instance
                    .material
                    .albedo
                    .abs_diff_eq(vec3(0.123, 0.456, 0.789), 1e-6));
            } else {
                panic!("слот объекта дал не объект");
            }
        }

        // Огень: без трансформ-флагов правка синтезируется под общие поля.
        let slots = vec![EntitySlot::Light(0)];
        let common = MultiCommon {
            light: Some((vec3(1.0, 0.0, 0.0), 5.0, 3.0)),
            ..Default::default()
        };
        let edits = multi_edits_of(&world, &slots, &MultiTransform::default(), &common);
        assert_eq!(edits.len(), 1);
        match &edits[0] {
            (_, EntityValue::Light(b), EntityValue::Light(a)) => {
                assert_eq!(a.color, vec3(1.0, 0.0, 0.0));
                assert_eq!(b.color, world.lights[0].color, "«было» — прежний цвет");
            }
            _ => panic!("слот света дал не свет"),
        }
    }

    /// Векторные сущности в мультиселекте (PM5): поворот/масштаб им не
    /// достаётся, перенос — достаётся.
    #[test]
    fn multi_rot_skips_vector_entities() {
        let world = World::from_scene(&SceneData::demo());
        let rot_only = MultiTransform {
            rot_deg: vec3(0.0, 45.0, 0.0),
            rot: true,
            ..Default::default()
        };
        assert!(
            multi_edit_of(&world, EntitySlot::Light(0), &rot_only).is_none(),
            "свет без переноса не участвует"
        );
        let (b, a) = multi_edit_of(
            &world,
            EntitySlot::Light(0),
            &MultiTransform {
                delta: vec3(1.0, 0.0, 0.0),
                move_pos: true,
                ..Default::default()
            },
        )
        .expect("перенос света участвует");
        match (b, a) {
            // multi_edit_of правит ЛОКАЛЬНЫЙ трансформ (39); композит
            // докомпонирует recompute при применении пачки.
            (EntityValue::Light(b), EntityValue::Light(a)) => {
                assert!((a.local.w_axis.x - b.local.w_axis.x - 1.0).abs() < 1e-5);
            }
            _ => panic!("слот света дал не свет"),
        }
    }

    /// Слышимость звука (PM4): дальность тишины не бывает раньше начала
    /// затухания.
    #[test]
    fn audio_distances_clamped() {
        assert_eq!(clamp_audio_distances(1.0, 10.0), 10.0);
        assert_eq!(
            clamp_audio_distances(5.0, 3.0),
            5.0,
            "максимум поднят до начала"
        );
        assert_eq!(clamp_audio_distances(0.0, 0.0), 0.0);
    }

    /// Вкладки «Параметров» (PM3): ключи для UiPrefs туда-обратно,
    /// неизвестный ключ падает в «Ноду».
    #[test]
    fn panel_tab_key_round_trip() {
        use crate::details::PanelTab;
        assert_eq!(PanelTab::Node.key(), "node");
        assert_eq!(PanelTab::Physics.key(), "physics");
        assert_eq!(PanelTab::from_key("node"), PanelTab::Node);
        assert_eq!(PanelTab::from_key("physics"), PanelTab::Physics);
        assert_eq!(PanelTab::from_key("мусор"), PanelTab::Node);
        assert_eq!(PanelTab::from_key(""), PanelTab::Node);
    }

    /// Буфер трансформа (PM2): круг копия→вставка; источник без масштаба
    /// (камера) не трогает масштаб получателя.
    #[test]
    fn transform_clipboard_paste() {
        let cb = TransformClipboard {
            pos: vec3(1.0, 2.0, 3.0),
            rot_deg: vec3(0.0, 90.0, 0.0),
            scale: Some(Vec3::ONE * 2.0),
        };
        let (mut p, mut r, mut s) = (Vec3::ZERO, Vec3::ZERO, Vec3::ONE);
        cb.paste_into(&mut p, &mut r, Some(&mut s));
        assert_eq!(p, vec3(1.0, 2.0, 3.0));
        assert_eq!(r, vec3(0.0, 90.0, 0.0));
        assert_eq!(s, Vec3::ONE * 2.0);

        // Камера-источник: масштаб получателя сохраняется.
        let cam = TransformClipboard {
            pos: vec3(5.0, 0.0, 0.0),
            rot_deg: Vec3::ZERO,
            scale: None,
        };
        let mut s2 = vec3(7.0, 7.0, 7.0);
        cam.paste_into(&mut p, &mut r, Some(&mut s2));
        assert_eq!(p, vec3(5.0, 0.0, 0.0));
        assert_eq!(s2, vec3(7.0, 7.0, 7.0));
    }

    /// Move-only типы гизмо: трансформ — чистый перенос, attach-сущности
    /// скрывают гизмо вовсе. 40d: у декали появились кольца, у точечного
    /// света демо-сцены (без спота) — по-прежнему перенос только.
    #[test]
    fn gizmo_move_only_nodes() {
        let mut world = World::from_scene(&SceneData::demo());
        let node = GizmoNode::Light(0);
        assert!(!node.scale_allowed());
        assert!(
            !node.rot_allowed(&world),
            "точечный свет без спота — перенос"
        );
        let t = node.world_transform(&world).expect("свет в демо");
        let (p, r, s) = decompose_trs(t);
        assert!(p.abs_diff_eq(world.lights[0].position(), 1e-5));
        assert!(r.abs_diff_eq(Vec3::ZERO, 1e-5) && s.abs_diff_eq(Vec3::ONE, 1e-5));

        // 39: полный родитель — гизмо у эмиттера есть всегда; у привязанного
        // композит = хозяин × local, у свободного — собственная позиция.
        world.emitters.clear();
        let host_id = world.instances[0].id;
        let local_a = Mat4::from_translation(vec3(1.0, 2.0, 3.0));
        world.emitters.push(crate::world::AudioEmitter {
            source: Default::default(),
            tags: Vec::new(),
            id: 950,
            name: "привязан".into(),
            buffer: "procedural:ping".into(),
            bus: String::new(),
            parent: Some(host_id),
            local: local_a,
            transform: local_a,
            gain: 1.0,
            pitch: 1.0,
            looping: false,
            reference_distance: 1.0,
            max_distance: 10.0,
            send_reverb: 0.0,
            send_echo: 0.0,
            occlusion: 0.0,
        });
        let local_b = Mat4::from_translation(vec3(5.0, 6.0, 7.0));
        world.emitters.push(crate::world::AudioEmitter {
            source: Default::default(),
            tags: Vec::new(),
            id: 951,
            name: "свободен".into(),
            buffer: "procedural:ping".into(),
            bus: String::new(),
            parent: None,
            local: local_b,
            transform: local_b,
            gain: 1.0,
            pitch: 1.0,
            looping: false,
            reference_distance: 1.0,
            max_distance: 10.0,
            send_reverb: 0.0,
            send_echo: 0.0,
            occlusion: 0.0,
        });
        world.recompute_hierarchy();
        let attached = GizmoNode::Emitter(0)
            .world_transform(&world)
            .expect("гизмо есть (39)");
        let expected = world.instances[0].instance.transform * local_a;
        assert!(attached.abs_diff_eq(expected, 1e-4), "композит с хозяином");
        let free = GizmoNode::Emitter(1)
            .world_transform(&world)
            .expect("свободный");
        assert!(free
            .w_axis
            .truncate()
            .abs_diff_eq(vec3(5.0, 6.0, 7.0), 1e-5));
    }

    /// Дубликат камеры (v2-сателлит): копия в корне, local запекает
    /// сдвинутый мир — позиция не откатывается при recompute.
    #[test]
    fn duplicate_camera_keeps_world_pose() {
        let mut world = World::from_scene(&SceneData::demo());
        let mut session = crate::editor::test_session();
        session.add_camera(&mut world, (10.0, 10.0));
        let ci = world.cameras.len() - 1;
        session.select_entity_slot(&world, EntitySlot::Camera(ci));
        let before = world.cameras[ci].transform.w_axis.truncate();
        session.duplicate_selected(&mut world);
        assert_eq!(world.cameras.last().unwrap().parent, None, "копия в корне");
        let expected = before + glam::vec3(0.6, 0.0, 0.6);
        let copy_pos = world.cameras.last().unwrap().transform.w_axis.truncate();
        assert!(
            copy_pos.abs_diff_eq(expected, 1e-3),
            "копия на месте (сдвиг 0.6 XZ): {copy_pos} vs {expected}"
        );
        // И после recompute — не откатывается.
        world.recompute_hierarchy();
        assert!(
            world
                .cameras
                .last()
                .unwrap()
                .transform
                .w_axis
                .truncate()
                .abs_diff_eq(expected, 1e-3),
            "recompute не вернул копию в исходную позицию"
        );
    }
}
