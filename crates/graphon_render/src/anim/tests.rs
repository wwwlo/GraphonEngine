//! Тесты анимации: клипы, сэмплинг, контроллер, слои, root-motion (этап R1: механический вынос без изменения логики).

use super::*;
use glam::vec3;
use std::f32::consts::FRAC_PI_2;

const TOL: f32 = 1e-4;

/// Скелет из двух джойнтов (корень → кончик) с единичными бинд-инверсами:
/// бинд-поза даёт единичную палитру, поворот кончика виден напрямую.
fn two_joint_skeleton() -> Skeleton {
    Skeleton {
        name: "stick".into(),
        parents: vec![-1, 0],
        names: vec!["Root".into(), "Tip".into()],
        rest_local: vec![LocalTransform::default(); 2],
        inverse_binds: vec![Mat4::IDENTITY; 2],
    }
}

/// Клип «поворот кончика вокруг Z от 0 до 90°» за 1 сек.
fn tip_wave_clip() -> Clip {
    Clip {
        name: "wave".into(),
        root_motion: false,
        curves: Vec::new(),
        sync_group: None,
        duration: 1.0,
        events: Vec::new(),
        channels: vec![Channel {
            joint: 1,
            target: ChannelTarget::Rotation,
            interp: Interpolation::Linear,
            times: vec![0.0, 1.0],
            values: ChannelValues::Quat(vec![Quat::IDENTITY, Quat::from_rotation_z(FRAC_PI_2)]),
        }],
    }
}

fn quat_angle_z(q: Quat) -> f32 {
    q.to_euler(glam::EulerRot::ZYX).0
}

/// Два клипа с корнем в разных точках (для бленда поз спейса).
fn space_clips() -> [Clip; 2] {
    let mk = |name: &str, t: Vec3| Clip {
        name: name.into(),
        duration: 1.0,
        root_motion: false,
        curves: Vec::new(),
        sync_group: None,
        events: Vec::new(),
        channels: vec![Channel {
            joint: 0,
            target: ChannelTarget::Translation,
            interp: Interpolation::Linear,
            times: vec![0.0, 1.0],
            values: ChannelValues::Vec3(vec![t, t + vec3(0.0, 1.0, 0.0)]),
        }],
    };
    [mk("low", Vec3::ZERO), mk("high", vec3(10.0, 0.0, 0.0))]
}

fn space_1d() -> BlendSpace {
    BlendSpace {
        name: "lift".into(),
        axes: vec![crate::blend_space::BlendAxis {
            name: "h".into(),
            min: 0.0,
            max: 1.0,
        }],
        samples: vec![
            crate::blend_space::BlendSample {
                clip: 0,
                values: [0.0, 0.0],
            },
            crate::blend_space::BlendSample {
                clip: 1,
                values: [1.0, 0.0],
            },
        ],
        auto_speed: false,
        sync_group: None,
    }
}

/// Спейс: веса сэмплов из параметров, все сэмплы на общей фазе; поза —
/// нормированный бленд (p=0.5 → корень ровно посередине).
#[test]
fn space_blends_samples_by_params() {
    let clips = space_clips();
    let spaces = [space_1d()];
    let skel = two_joint_skeleton();
    let mut ctrl = AnimationController::new(skel.rest_local.clone());
    ctrl.play_space(0, 0.0);
    ctrl.set_params([0.5, 0.0]);
    ctrl.update(&clips, &spaces, 0.25, &SyncGroups::default());
    assert!((ctrl.active_spaces()[0].phase - 0.25).abs() < TOL);
    let mut skin = Vec::new();
    ctrl.evaluate(&clips, &spaces, &skel, &mut skin);
    // Ручной расчёт: оба сэмпла на фазе 0.25 → t = (5, 0.25, 0);
    // бленд половин = тот же корень (совпадают по фазе).
    let expected = [
        LocalTransform {
            t: vec3(5.0, 0.25, 0.0),
            ..Default::default()
        },
        two_joint_skeleton().rest_local[1],
    ];
    assert!(skin[0].abs_diff_eq(skel.skin_matrices(&expected)[0], TOL));
}

/// Этап D (.geam): play_space_full/stop_space_curved гоняют вес спейса
/// по ЯВНЫМ кривым — зеркало play_full/stop_curved у клипов записи.
#[test]
fn space_full_and_stop_curved_use_explicit_curves() {
    let clips = space_clips();
    let spaces = [space_1d()];
    let skel = two_joint_skeleton();
    let mut ctrl = AnimationController::new(skel.rest_local.clone());
    ctrl.play_space_full(0, 1.0, BlendCurve::Linear);
    ctrl.update(&clips, &spaces, 0.5, &SyncGroups::default());
    assert!(
        (ctrl.active_spaces()[0].weight - 0.5).abs() < TOL,
        "вход по линейной кривой записи"
    );
    ctrl.stop_space_curved(0, 1.0, BlendCurve::Linear);
    ctrl.update(&clips, &spaces, 0.25, &SyncGroups::default());
    // Выход стартует от текущего веса 0.5: w = 0.5·(1 − ease(0.25)).
    assert!(
        (ctrl.active_spaces()[0].weight - 0.375).abs() < TOL,
        "выход по линейной кривой записи: {}",
        ctrl.active_spaces()[0].weight
    );
    ctrl.update(&clips, &spaces, 0.75, &SyncGroups::default());
    assert!(ctrl.active_spaces().is_empty(), "догоревший спейс выпал");
}

/// События constituent-клипов спейса: сэмпл тяжелее 0.5 стреляет,
/// легче — нет.
#[test]
fn space_events_only_above_half_weight() {
    let mut clips = space_clips();
    clips[0].events = vec![AnimEvent {
        name: "низ".into(),
        t: 0.0,
        t_end: 0.0,
        custom: String::new(),
    }];
    clips[1].events = vec![AnimEvent {
        name: "верх".into(),
        t: 0.0,
        t_end: 0.0,
        custom: String::new(),
    }];
    let spaces = [space_1d()];
    let skel = two_joint_skeleton();
    let mut ctrl = AnimationController::new(skel.rest_local.clone());
    ctrl.play_space(0, 0.0);
    // p = 0.25 → веса (0.75, 0.25): «низ» да, «верх» нет.
    ctrl.set_params([0.25, 0.0]);
    ctrl.update(&clips, &spaces, 0.1, &SyncGroups::default());
    let names: Vec<String> = ctrl
        .take_frame_events()
        .into_iter()
        .map(|(_, e)| e.name)
        .collect();
    assert!(names.iter().any(|n| n == "низ"), "{names:?}");
    assert!(!names.iter().any(|n| n == "верх"), "{names:?}");
    // Свежий контроллер, p = 1.0 с первого кадра: только «верх»
    // (событие t=0 стреляет на первом кадре — окно пересекает старт).
    let mut ctrl = AnimationController::new(skel.rest_local.clone());
    ctrl.play_space(0, 0.0);
    ctrl.set_params([1.0, 0.0]);
    ctrl.update(&clips, &spaces, 0.1, &SyncGroups::default());
    let names: Vec<String> = ctrl
        .take_frame_events()
        .into_iter()
        .map(|(_, e)| e.name)
        .collect();
    assert!(
        names.iter().any(|n| n == "верх") && !names.iter().any(|n| n == "низ"),
        "{names:?}"
    );
}

/// Редукция ключей (32e): сетка hz, концы точны, середина — сэмплер.
#[test]
fn resampled_reduces_keys_and_keeps_ends() {
    let mut clip = root_strafe_clip(); // корень (0,0,0)→(2,0,2) за 2 с
    clip.channels[0].times = vec![0.0, 0.3, 1.7, 2.0];
    clip.channels[0].values = ChannelValues::Vec3(vec![
        Vec3::ZERO,
        vec3(0.3, 0.0, 0.3),
        vec3(1.7, 0.0, 1.7),
        vec3(2.0, 0.0, 2.0),
    ]);
    let r = clip.resampled(2.0); // точки каждые 0.5 с
    assert_eq!(r.channels[0].times, vec![0.0, 0.5, 1.0, 1.5, 2.0]);
    // Концы сохранены, середина — линейный сэмпл.
    let vals = match &r.channels[0].values {
        ChannelValues::Vec3(v) => v.clone(),
        _ => panic!("vec3"),
    };
    assert!(vals[0].abs_diff_eq(Vec3::ZERO, TOL));
    assert!(vals[4].abs_diff_eq(vec3(2.0, 0.0, 2.0), TOL));
    let mid = vals[2];
    assert!(mid.abs_diff_eq(vec3(1.0, 0.0, 1.0), TOL), "{mid:?}");
}

/// Редукция не трогает флаги/события и деградирует в копию при hz ≤ 0.
#[test]
fn resampled_preserves_metadata() {
    let mut clip = root_strafe_clip();
    clip.events = vec![AnimEvent {
        name: "шаг".into(),
        t: 0.5,
        t_end: 1.0,
        custom: String::new(),
    }];
    assert_eq!(clip.resampled(30.0).events, clip.events);
    assert!(clip.resampled(30.0).root_motion);
    assert_eq!(
        clip.resampled(0.0).channels[0].times,
        clip.channels[0].times
    );
}

/// Seek (33a): фаза спейса = t/длительность; поза после seek +
/// update(0) детерминирована (как в фотопозах GRAPHON_ANIM_TIME).
#[test]
fn seek_sets_space_phase() {
    let clips = space_clips();
    let spaces = [space_1d()];
    let skel = two_joint_skeleton();
    let mut anim = LayeredAnimator::new(skel.rest_local.clone());
    anim.play_space(0, 0, 0.0);
    anim.seek(0.5, &clips, &spaces);
    anim.update(&clips, &spaces, 0.0, &SyncGroups::default()); // solve весов, как в seek_anim
    assert!((anim.layers[0].controller.active_spaces()[0].phase - 0.5).abs() < TOL);
    let mut a = Vec::new();
    let mut b = Vec::new();
    anim.evaluate(&clips, &spaces, &skel, &mut a);
    anim.evaluate(&clips, &spaces, &skel, &mut b);
    for (x, y) in a.iter().zip(&b) {
        assert_eq!(
            x.to_cols_array().map(|v| v.to_bits()),
            y.to_cols_array().map(|v| v.to_bits())
        );
    }
}

/// Root motion спейса (33b): дельта = взвешенная сумма скоростей
/// сэмплов; тумблер выключает.
#[test]
fn root_delta_space_weighted_sum() {
    // Сэмплы едут по X с разными скоростями: 2 и 6 м/с, длительность 1 с.
    let mk = |speed: f32| Clip {
        name: "walk".into(),
        duration: 1.0,
        root_motion: true,
        curves: Vec::new(),
        sync_group: None,
        events: Vec::new(),
        channels: vec![Channel {
            joint: 0,
            target: ChannelTarget::Translation,
            interp: Interpolation::Linear,
            times: vec![0.0, 1.0],
            values: ChannelValues::Vec3(vec![Vec3::ZERO, vec3(speed, 0.0, 0.0)]),
        }],
    };
    let clips = [mk(2.0), mk(6.0)];
    let spaces = [space_1d()];
    let skel = two_joint_skeleton();
    let mk_anim = || {
        let mut anim = LayeredAnimator::new(skel.rest_local.clone());
        anim.play_space(0, 0, 0.0);
        anim
    };

    // Веса (0.5, 0.5): (2+6)/2 = 4 м/с.
    let mut anim = mk_anim();
    anim.set_anim_param(0, 0.5);
    anim.update(&clips, &spaces, 0.25, &SyncGroups::default());
    assert!(
        anim.root_delta.abs_diff_eq(vec3(1.0, 0.0, 0.0), TOL),
        "{:?}",
        anim.root_delta
    );
    // Веса (1, 0): только 2 м/с.
    let mut anim = mk_anim();
    anim.set_anim_param(0, 0.0);
    anim.update(&clips, &spaces, 0.25, &SyncGroups::default());
    assert!(anim.root_delta.abs_diff_eq(vec3(0.5, 0.0, 0.0), TOL));
    // Тумблер off — марширует на месте.
    let mut anim = mk_anim();
    anim.root_motion = false;
    anim.update(&clips, &spaces, 0.25, &SyncGroups::default());
    assert_eq!(anim.root_delta, Vec3::ZERO);
}

/// Пин корня в evaluate при движущем спейсе (33b).
#[test]
fn evaluate_pins_root_for_space() {
    let mk = |speed: f32| Clip {
        name: "walk".into(),
        duration: 1.0,
        root_motion: true,
        curves: Vec::new(),
        sync_group: None,
        events: Vec::new(),
        channels: vec![Channel {
            joint: 0,
            target: ChannelTarget::Translation,
            interp: Interpolation::Linear,
            times: vec![0.0, 1.0],
            values: ChannelValues::Vec3(vec![Vec3::ZERO, vec3(speed, 0.0, 0.0)]),
        }],
    };
    let clips = [mk(2.0), mk(6.0)];
    let spaces = [space_1d()];
    let skel = two_joint_skeleton();
    let mut anim = LayeredAnimator::new(skel.rest_local.clone());
    anim.play_space(0, 0, 0.0);
    anim.set_anim_param(0, 0.5);
    anim.update(&clips, &spaces, 0.25, &SyncGroups::default());
    let mut skin = Vec::new();
    anim.evaluate(&clips, &spaces, &skel, &mut skin);
    // Корень прибит к rest (x/z = 0) — палитра бинд-позы, несмотря на
    // то что сэмплы за 0.25 с уехали бы на x ≈ 1.
    let rest = skel.rest_local.clone();
    assert!(skin[0].abs_diff_eq(skel.skin_matrices(&rest)[0], TOL));
}

/// Поворотная часть root motion (33c): дельта yaw по каналу ротации
/// корня; клип без ротации — ноль.
#[test]
fn root_yaw_delta_tracks_rotation_channel() {
    let mut turn = root_strafe_clip(); // duration 2.0
    turn.channels.push(Channel {
        joint: 0,
        target: ChannelTarget::Rotation,
        interp: Interpolation::Linear,
        times: vec![0.0, 2.0],
        // 90°, не 180°: slerp к противоположному кватерниону вырожден
        // (обе дуги равны) — ось может уйти в минус.
        values: ChannelValues::Quat(vec![
            Quat::IDENTITY,
            Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
        ]),
    });
    let skel = two_joint_skeleton();
    let mut anim = LayeredAnimator::new(skel.rest_local.clone());
    anim.play_on(0, 0, 0.0);
    anim.update(&[turn], &[], 0.5, &SyncGroups::default()); // четверть из 90° за 2 с → 22.5°
    assert!(
        (anim.root_yaw_delta - std::f32::consts::FRAC_PI_8).abs() < TOL,
        "{}",
        anim.root_yaw_delta
    );
    // Клип без канала ротации — ноль.
    let mut anim = LayeredAnimator::new(skel.rest_local.clone());
    anim.play_on(0, 0, 0.0);
    anim.update(&[root_strafe_clip()], &[], 0.5, &SyncGroups::default());
    assert!(anim.root_yaw_delta.abs() < 1e-5);
}

/// Root motion спейса: угловое среднее по сэмплам (33c).
#[test]
fn root_yaw_delta_space_weighted_average() {
    let mk = |yaw_speed: f32| Clip {
        name: "turn".into(),
        duration: 1.0,
        root_motion: true,
        curves: Vec::new(),
        sync_group: None,
        events: Vec::new(),
        channels: vec![Channel {
            joint: 0,
            target: ChannelTarget::Rotation,
            interp: Interpolation::Linear,
            times: vec![0.0, 1.0],
            values: ChannelValues::Quat(vec![Quat::IDENTITY, Quat::from_rotation_y(yaw_speed)]),
        }],
    };
    // Влево +90°/с, вправо −90°/с; веса (0.75, 0.25) → +45°/с.
    let clips = [
        mk(std::f32::consts::FRAC_PI_2),
        mk(-std::f32::consts::FRAC_PI_2),
    ];
    let spaces = [space_1d()];
    let skel = two_joint_skeleton();
    let mut anim = LayeredAnimator::new(skel.rest_local.clone());
    anim.play_space(0, 0, 0.0);
    anim.set_anim_param(0, 0.25);
    anim.update(&clips, &spaces, 0.5, &SyncGroups::default());
    let want = 0.5 * std::f32::consts::FRAC_PI_4; // (0.75−0.25)·90°·0.5
    assert!(
        (anim.root_yaw_delta - want).abs() < TOL,
        "{}",
        anim.root_yaw_delta
    );
}

/// FeetLock (32b): контакт по окну события на верхнем клипе базы —
/// пин захватывается resolve-ом, вне окна сбрасывается.
#[test]
fn feet_lock_contacts_window_and_pins() {
    let clip = Clip {
        name: "walk".into(),
        root_motion: false,
        curves: Vec::new(),
        sync_group: None,
        duration: 2.0,
        channels: vec![],
        events: vec![AnimEvent {
            name: "шаг".into(),
            t: 0.5,
            t_end: 1.0,
            custom: String::new(),
        }],
    };
    let skel = Skeleton {
        name: "leg".into(),
        parents: vec![-1, 0, 1],
        names: vec!["hip".into(), "knee".into(), "foot".into()],
        rest_local: vec![LocalTransform::default(); 3],
        inverse_binds: vec![Mat4::IDENTITY; 3],
    };
    let mut anim = LayeredAnimator::new(skel.rest_local.clone());
    anim.set_modifiers(vec![crate::pose_mod::PoseModifier::FeetLock(
        crate::pose_mod::FeetLockModifier::new(vec![0, 1, 2], "шаг".into()),
    )]);
    anim.play_on(0, 0, 0.0);
    // Кэш стопы (end_skel) пишет evaluate — как в кадре (extract).
    let mut skin = Vec::new();
    anim.evaluate(&[clip.clone()], &[], &skel, &mut skin);
    // 0.6 сек — внутри окна [0.5..1.0]: пин захвачен (пол Y = 0).
    anim.update(&[clip.clone()], &[], 0.6, &SyncGroups::default());
    anim.resolve_targets(&Mat4::IDENTITY, |_: u64| None::<Vec3>, |_: Vec3| Some(0.0));
    assert!(
        anim.mod_states.lock().unwrap()[0].pin_world.is_some(),
        "пин в контакте"
    );
    // 1.3 сек — окно кончилось: пин сброшен.
    anim.update(&[clip.clone()], &[], 0.7, &SyncGroups::default());
    anim.resolve_targets(&Mat4::IDENTITY, |_: u64| None::<Vec3>, |_: Vec3| Some(0.0));
    assert!(
        anim.mod_states.lock().unwrap()[0].pin_world.is_none(),
        "пин вне контакта"
    );
}

/// Окно контакта, переходящее через конец лупа (t_end < t).
#[test]
fn contact_window_wraps_loop() {
    assert!(in_contact_window(0.5, 1.0, 0.7));
    assert!(!in_contact_window(0.5, 1.0, 1.3));
    assert!(in_contact_window(1.8, 0.2, 1.9));
    assert!(in_contact_window(1.8, 0.2, 0.1));
    assert!(!in_contact_window(1.8, 0.2, 1.0));
}

/// Клип «шаг по диагонали»: корень едет из (0,0,0) в (2,0,2) за 2 сек.
fn root_strafe_clip() -> Clip {
    Clip {
        name: "strafe".into(),
        duration: 2.0,
        root_motion: true,
        curves: Vec::new(),
        sync_group: None,
        events: Vec::new(),
        channels: vec![Channel {
            joint: 0,
            target: ChannelTarget::Translation,
            interp: Interpolation::Linear,
            times: vec![0.0, 2.0],
            values: ChannelValues::Vec3(vec![Vec3::ZERO, Vec3::new(2.0, 0.0, 2.0)]),
        }],
    }
}

fn root_motion_animator() -> LayeredAnimator {
    let skel = Skeleton {
        name: "rm".into(),
        parents: vec![-1, 0],
        names: vec!["root".into(), "tip".into()],
        rest_local: vec![
            LocalTransform {
                t: vec3(0.0, 1.0, 0.0),
                ..Default::default()
            },
            LocalTransform::default(),
        ],
        inverse_binds: vec![Mat4::IDENTITY; 2],
    };
    let mut anim = LayeredAnimator::new(skel.rest_local.clone());
    anim.play_on(0, 0, 0.0);
    anim
}

/// Root motion: дельта корня за шаг — по каналу джойнта 0 (скорость
/// клипа 1 м/с по диагонали).
#[test]
fn root_delta_tracks_root_channel() {
    let clips = [root_strafe_clip()];
    let mut anim = root_motion_animator();
    anim.update(&clips, &[], 0.5, &SyncGroups::default()); // t = 0.5: 0.5 м
    assert!(
        anim.root_delta.abs_diff_eq(vec3(0.5, 0.0, 0.5), TOL),
        "{:?}",
        anim.root_delta
    );
    anim.update(&clips, &[], 0.5, &SyncGroups::default()); // t = 1.0
    assert!(anim.root_delta.abs_diff_eq(vec3(0.5, 0.0, 0.5), TOL));
}

/// Wrap лупа: шаг через конец клипа — сумма хвоста и начала.
#[test]
fn root_delta_wraps_loop() {
    let clips = [root_strafe_clip()];
    let mut anim = root_motion_animator();
    anim.update(&clips, &[], 0.75, &SyncGroups::default()); // t = 0.75
    anim.update(&clips, &[], 1.75, &SyncGroups::default()); // t = 0.5 (wrap): elapsed 1.75 сек × 1 м/с
    assert!(
        anim.root_delta.abs_diff_eq(vec3(1.75, 0.0, 1.75), TOL),
        "{:?}",
        anim.root_delta
    );
}

/// Выключенный тумблер или флаг на клипе — дельта ноль.
#[test]
fn root_delta_needs_toggle_and_flag() {
    let clips = [root_strafe_clip()];
    let mut anim = root_motion_animator();
    anim.root_motion = false;
    anim.update(&clips, &[], 0.5, &SyncGroups::default());
    assert_eq!(anim.root_delta, Vec3::ZERO);

    let mut anim = root_motion_animator();
    let mut off = root_strafe_clip();
    off.root_motion = false;
    anim.update(&[off], &[], 0.5, &SyncGroups::default());
    assert_eq!(anim.root_delta, Vec3::ZERO);
}

/// Пока движущий клип на базе — корень позы прибит по горизонтали к
/// rest (X/Z), вертикаль анимируется (боб).
#[test]
fn evaluate_pins_root_horizontally() {
    let skel = Skeleton {
        name: "rm".into(),
        parents: vec![-1],
        names: vec!["root".into()],
        rest_local: vec![LocalTransform {
            t: vec3(0.0, 1.0, 0.0),
            ..Default::default()
        }],
        inverse_binds: vec![Mat4::IDENTITY],
    };
    // Корень уезжает в (5, 2, 5) — в палитре должен остаться (0, 2, 0).
    let clip = Clip {
        name: "strafe".into(),
        duration: 2.0,
        root_motion: true,
        curves: Vec::new(),
        sync_group: None,
        events: Vec::new(),
        channels: vec![Channel {
            joint: 0,
            target: ChannelTarget::Translation,
            interp: Interpolation::Linear,
            times: vec![0.0, 2.0],
            values: ChannelValues::Vec3(vec![vec3(5.0, 1.0, 5.0), vec3(5.0, 2.0, 5.0)]),
        }],
    };
    let mut anim = LayeredAnimator::new(skel.rest_local.clone());
    anim.play_on(0, 0, 0.0);
    anim.seek(2.0, std::slice::from_ref(&clip), &[]);
    let mut skin = Vec::new();
    anim.evaluate(&[clip], &[], &skel, &mut skin);
    let expected_local = [LocalTransform {
        t: vec3(0.0, 2.0, 0.0),
        ..Default::default()
    }];
    assert!(skin[0].abs_diff_eq(skel.skin_matrices(&expected_local)[0], TOL));
}

/// Rest-трансформ — единичный (конвенция Default).
#[test]
fn local_transform_default_is_identity() {
    let l = LocalTransform::default();
    assert_eq!(l.t, Vec3::ZERO);
    assert_eq!(l.r, Quat::IDENTITY);
    assert_eq!(l.s, Vec3::ONE);
}

/// local→model: ребёнок наследует трансформ родителя.
#[test]
fn skeleton_model_pose_chains_parents() {
    let skel = Skeleton {
        name: "chain".into(),
        parents: vec![-1, 0],
        names: vec!["a".into(), "b".into()],
        rest_local: vec![],
        inverse_binds: vec![],
    };
    let local = [
        LocalTransform {
            t: vec3(1.0, 0.0, 0.0),
            ..Default::default()
        },
        LocalTransform {
            r: Quat::from_rotation_y(FRAC_PI_2),
            ..Default::default()
        },
    ];
    let models = skel.model_pose(&local);
    // Ребёнок: перенос родителя × свой поворот.
    let expected =
        Mat4::from_rotation_translation(Quat::from_rotation_y(FRAC_PI_2), vec3(1.0, 0.0, 0.0));
    assert!(models[1].abs_diff_eq(expected, TOL));
}

/// Палитра = model · inverse_bind; в бинд-позе с единичными инверсами
/// палитра единичная.
#[test]
fn skin_matrices_identity_in_bind_pose() {
    let skel = two_joint_skeleton();
    let local = vec![LocalTransform::default(); 2];
    let skin = skel.skin_matrices(&local);
    for m in &skin {
        assert!(m.abs_diff_eq(Mat4::IDENTITY, TOL));
    }
}

/// Линейная интерполяция трансформы: середина между ключами.
#[test]
fn clip_sample_linear_translation() {
    let clip = Clip {
        name: "rise".into(),
        root_motion: false,
        curves: Vec::new(),
        sync_group: None,
        duration: 1.0,
        events: Vec::new(),
        channels: vec![Channel {
            joint: 0,
            target: ChannelTarget::Translation,
            interp: Interpolation::Linear,
            times: vec![0.0, 1.0],
            values: ChannelValues::Vec3(vec![Vec3::ZERO, vec3(0.0, 2.0, 0.0)]),
        }],
    };
    let mut pose = [LocalTransform::default()];
    clip.sample(0.5, &mut pose);
    assert!(pose[0].t.abs_diff_eq(vec3(0.0, 1.0, 0.0), TOL));
    clip.sample(0.25, &mut pose);
    assert!(pose[0].t.abs_diff_eq(vec3(0.0, 0.5, 0.0), TOL));
}

/// Step-интерполяция держит значение ключа до следующего.
#[test]
fn clip_sample_step_holds_key() {
    let clip = Clip {
        name: "blink".into(),
        root_motion: false,
        curves: Vec::new(),
        sync_group: None,
        duration: 2.0,
        events: Vec::new(),
        channels: vec![Channel {
            joint: 0,
            target: ChannelTarget::Scale,
            interp: Interpolation::Step,
            times: vec![0.0, 1.0],
            values: ChannelValues::Vec3(vec![Vec3::ONE, Vec3::splat(2.0)]),
        }],
    };
    let mut pose = [LocalTransform::default()];
    clip.sample(0.99, &mut pose);
    assert!(pose[0].s.abs_diff_eq(Vec3::ONE, TOL));
    clip.sample(1.0, &mut pose);
    assert!(pose[0].s.abs_diff_eq(Vec3::splat(2.0), TOL));
}

/// Slerp ротации: половина пути между 0 и 90° — 45°.
#[test]
fn clip_sample_slerp_rotation() {
    let mut pose = [LocalTransform::default(); 2];
    let clip = tip_wave_clip();
    clip.sample(0.5, &mut pose);
    assert!((quat_angle_z(pose[1].r) - FRAC_PI_2 / 2.0).abs() < TOL);
    // Края клампятся: за концом клипа — последний ключ.
    clip.sample(5.0, &mut pose);
    assert!((quat_angle_z(pose[1].r) - FRAC_PI_2).abs() < TOL);
    // Неанимированный джойнт остаётся в rest.
    assert_eq!(pose[0].r, Quat::IDENTITY);
}

/// play c fadeIn: вес растёт по кривой и упирается в 1.
#[test]
fn controller_play_fades_weight_in() {
    let clips = [tip_wave_clip()];
    let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
    ctrl.play(0, 1.0);
    assert_eq!(ctrl.active_clips()[0].weight, 0.0);
    ctrl.update(&clips, &[], 0.5, &SyncGroups::default());
    let mid = ctrl.active_clips()[0].weight;
    assert!(
        mid > 0.4 && mid < 0.6,
        "smoothstep на середине ≈ 0.5: {mid}"
    );
    ctrl.update(&clips, &[], 0.5, &SyncGroups::default());
    assert!((ctrl.active_clips()[0].weight - 1.0).abs() < TOL);
}

/// play без фейда — мгновенный полный вес.
#[test]
fn controller_play_without_fade_is_instant() {
    let clips = [tip_wave_clip()];
    let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
    ctrl.play(0, 0.0);
    assert!((ctrl.active_clips()[0].weight - 1.0).abs() < TOL);
    ctrl.update(&clips, &[], 0.016, &SyncGroups::default());
    assert_eq!(ctrl.active_clips().len(), 1);
}

/// Повторный play того же клипа не плодит дубли в стеке.
#[test]
fn controller_play_same_clip_reuses_entry() {
    let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
    ctrl.play(0, 0.5);
    ctrl.play(0, 0.5);
    assert_eq!(ctrl.active_clips().len(), 1);
}

/// stop c fadeOut: вес падает, догоревший клип удаляется из стека.
#[test]
fn controller_stop_fades_out_and_removes() {
    let clips = [tip_wave_clip()];
    let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
    ctrl.play(0, 0.0);
    ctrl.stop(0, 1.0);
    ctrl.update(&clips, &[], 0.5, &SyncGroups::default());
    let mid = ctrl.active_clips()[0].weight;
    assert!(mid > 0.4 && mid < 0.6, "{mid}");
    ctrl.update(&clips, &[], 0.5, &SyncGroups::default());
    assert!(ctrl.active_clips().is_empty(), "догоревший клип удалён");
}

/// cross_fade: входящий и исходящий клипы в сумме дают 1 на всём
/// протяжении — поза не проваливается в бинд-позу.
#[test]
fn controller_cross_fade_keeps_weight_sum() {
    let clips = [
        tip_wave_clip(),
        Clip {
            name: "other".into(),
            ..tip_wave_clip()
        },
    ];
    let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
    ctrl.play(0, 0.0);
    ctrl.cross_fade(0, 1, 1.0);
    for _ in 0..10 {
        ctrl.update(&clips, &[], 0.1, &SyncGroups::default());
        let sum: f32 = ctrl.active_clips().iter().map(|a| a.weight).sum();
        assert!((sum - 1.0).abs() < 1e-3, "сумма весов {sum}");
    }
    ctrl.update(&clips, &[], 0.1, &SyncGroups::default());
    let clips_left: Vec<usize> = ctrl.active_clips().iter().map(|a| a.clip).collect();
    assert_eq!(
        clips_left,
        vec![1],
        "исходящий догорел, входящий на полном весе"
    );
}

/// Три клипа одновременно: бленд нормируется на Σ весов.
#[test]
fn controller_n_way_blend_normalizes() {
    let clips = [
        tip_wave_clip(),
        Clip {
            name: "b".into(),
            ..tip_wave_clip()
        },
        Clip {
            name: "c".into(),
            ..tip_wave_clip()
        },
    ];
    let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
    ctrl.play(0, 0.0);
    ctrl.play(1, 0.0);
    ctrl.play(2, 0.0);
    ctrl.fade_to(1, 0.5, 0.0);
    ctrl.fade_to(2, 0.25, 0.0);
    let weights: Vec<f32> = ctrl.active_clips().iter().map(|a| a.weight).collect();
    let total: f32 = weights.iter().sum();
    assert!(
        (total - 1.75).abs() < TOL,
        "сырые веса 1 + 0.5 + 0.25: {weights:?}"
    );
    // evaluate нормирует: результат не зависит от суммы, а от долей.
    let skel = two_joint_skeleton();
    let mut skin = Vec::new();
    ctrl.evaluate(&clips, &[], &skel, &mut skin);
    assert_eq!(skin.len(), 2, "палитра на каждый джойнт");
    // Доли 1/1.75 и 0.5/1.75 — оба клипа вносят вклад (не NaN, не единица).
    assert!(skin
        .iter()
        .all(|m| m.to_cols_array().iter().all(|c| c.is_finite())));
}

/// Луп: время обертывается по длительности, не-луп клампится в конце.
#[test]
fn controller_update_wraps_loop_clamps_once() {
    let clips = [tip_wave_clip()];
    let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
    ctrl.play(0, 0.0);
    ctrl.update(&clips, &[], 1.5, &SyncGroups::default());
    assert!(
        (ctrl.active_clips()[0].time - 0.5).abs() < TOL,
        "луп wrap 1.5 → 0.5"
    );

    let mut ctrl2 = AnimationController::new(vec![LocalTransform::default(); 2]);
    ctrl2.play(0, 0.0);
    ctrl2.set_looping(0, false);
    ctrl2.update(&clips, &[], 2.5, &SyncGroups::default());
    assert!(
        (ctrl2.active_clips()[0].time - 1.0).abs() < TOL,
        "не-луп кламп"
    );
}

/// evaluate без клипов — бинд-поза (единичная палитра с I-инверсами).
#[test]
fn controller_evaluate_idle_is_bind_pose() {
    let clips = [tip_wave_clip()];
    let skel = two_joint_skeleton();
    let ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
    let mut skin = Vec::new();
    ctrl.evaluate(&clips, &[], &skel, &mut skin);
    for m in &skin {
        assert!(m.abs_diff_eq(Mat4::IDENTITY, TOL));
    }
}

/// evaluate с клипом на середине: палитра кончика — поворот на 45°
/// (инперсы единичные, поэтому skin = model).
#[test]
fn controller_evaluate_mid_clip_rotates_tip() {
    let clips = [tip_wave_clip()];
    let skel = two_joint_skeleton();
    let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
    ctrl.play(0, 0.0);
    ctrl.set_time(0, 0.5);
    let mut skin = Vec::new();
    ctrl.evaluate(&clips, &[], &skel, &mut skin);
    let tip = skin[1];
    let rotated = tip.transform_point3(vec3(1.0, 0.0, 0.0));
    let expected = vec3((FRAC_PI_2 / 2.0).cos(), (FRAC_PI_2 / 2.0).sin(), 0.0);
    assert!(
        rotated.abs_diff_eq(expected, 1e-3),
        "{rotated:?} vs {expected:?}"
    );
    // Корень не тронут.
    assert!(skin[0].abs_diff_eq(Mat4::IDENTITY, TOL));
}

/// Линейная кривая фейда даёт честную середину.
#[test]
fn controller_linear_ease_is_linear() {
    let clips = [tip_wave_clip()];
    let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
    ctrl.set_ease(BlendCurve::Linear);
    ctrl.play(0, 1.0);
    ctrl.update(&clips, &[], 0.5, &SyncGroups::default());
    assert!((ctrl.active_clips()[0].weight - 0.5).abs() < TOL);
}

// ── Кривые машины: BlendCurve::Keys, play_full/stop_curved ─────────

/// Кусочно-линейные ключи: сегменты, кламп за края, сортировка.
#[test]
fn blend_curve_keys_eval_segments_and_clamps() {
    let c = BlendCurve::from_keys(vec![(0.25, 0.8), (0.0, 0.0), (1.0, 1.0)]);
    assert_eq!(
        c,
        BlendCurve::Keys(vec![(0.0, 0.0), (0.25, 0.8), (1.0, 1.0)])
    );
    // Середина второго сегмента: 0.8 + (0.5−0.25)·(0.2/0.75).
    assert!((c.apply(0.5) - 0.866_666_7).abs() < 1e-5);
    // Кламп за краями диапазона ключей.
    assert!((c.apply(-1.0) - 0.0).abs() < TOL);
    assert!((c.apply(2.0) - 1.0).abs() < TOL);
    // Один ключ — константа; пусто — линейно.
    assert!((BlendCurve::Keys(vec![(0.3, 0.7)]).apply(0.9) - 0.7).abs() < TOL);
    assert!((BlendCurve::Keys(vec![]).apply(0.3) - 0.3).abs() < TOL);
}

/// play_full гоняет вход по явной кривой и сразу ставит флаг лупа.
#[test]
fn controller_play_full_custom_curve_and_looping() {
    let clips = [tip_wave_clip()];
    let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
    let curve = BlendCurve::from_keys(vec![(0.0, 0.0), (0.25, 0.8), (1.0, 1.0)]);
    ctrl.play_full(0, 1.0, curve, false);
    assert!(
        !ctrl.active_clips()[0].looping,
        "не-луп по концу держит кадр"
    );
    ctrl.update(&clips, &[], 0.5, &SyncGroups::default());
    // p = 0.5 → та же кривая, что в blend_curve_keys_…: ≈ 0.8667
    // (Smoothstep-дефолт дал бы 0.5 — ключи решают).
    assert!((ctrl.active_clips()[0].weight - 0.866_666_7).abs() < 1e-5);
    ctrl.update(&clips, &[], 0.6, &SyncGroups::default());
    assert!((ctrl.active_clips()[0].weight - 1.0).abs() < TOL);
}

/// Сценарий машины: B входит по своей кривой, A гаснет по СВОЕЙ
/// кривой fade_out (разные формы — оба веса независимы до нормировки).
#[test]
fn controller_machine_crossfade_uses_per_clip_curves() {
    let clips = [tip_wave_clip(), root_lift_clip()];
    let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
    ctrl.play(0, 0.0);
    // Запись B: вход линейно за 1 c; запись A гаснет линейно за 1 c.
    ctrl.play_full(1, 1.0, BlendCurve::Linear, true);
    ctrl.stop_curved(0, 1.0, BlendCurve::Linear);
    ctrl.update(&clips, &[], 0.5, &SyncGroups::default());
    let (a, b) = (&ctrl.active_clips()[0], &ctrl.active_clips()[1]);
    assert!((a.weight - 0.5).abs() < TOL, "A на своей кривой выхода");
    assert!((b.weight - 0.5).abs() < TOL, "B на своей кривой входа");
    ctrl.update(&clips, &[], 0.6, &SyncGroups::default());
    assert_eq!(ctrl.active_clips().len(), 1, "A догорел и выпал");
    assert!((ctrl.active_clips()[0].weight - 1.0).abs() < TOL);
}

/// stop_curved с нулевой длительностью удаляет мгновенно (как stop).
#[test]
fn controller_stop_curved_zero_dur_removes() {
    let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
    ctrl.play(0, 0.0);
    ctrl.stop_curved(0, 0.0, BlendCurve::Linear);
    assert!(ctrl.active_clips().is_empty());
}

/// stop_all гасит всё; set_time задаёт детерминированную позу.
#[test]
fn controller_stop_all_and_set_time() {
    let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
    ctrl.play(0, 0.0);
    ctrl.set_time(0, 0.25);
    assert!((ctrl.active_clips()[0].time - 0.25).abs() < TOL);
    ctrl.stop_all(0.0);
    assert!(
        ctrl.active_clips().is_empty(),
        "мгновенный стоп удаляет клип"
    );
}

// ── Слои (этап 31a) ─────────────────────────────────────────────────

/// Клип «подъём корня по Y от 0 до 2» за 1 сек (канал джойнта 0).
fn root_lift_clip() -> Clip {
    Clip {
        name: "lift".into(),
        root_motion: false,
        curves: Vec::new(),
        sync_group: None,
        duration: 1.0,
        events: Vec::new(),
        channels: vec![Channel {
            joint: 0,
            target: ChannelTarget::Translation,
            interp: Interpolation::Linear,
            times: vec![0.0, 1.0],
            values: ChannelValues::Vec3(vec![Vec3::ZERO, vec3(0.0, 2.0, 0.0)]),
        }],
    }
}

/// Один слой с весом 1 в Overwrite = прежний плоский стек: палитры
/// совпадают на каждом шаге (миграция мира бит-в-бит).
#[test]
fn layered_single_layer_matches_flat_controller() {
    let clips = [root_lift_clip(), tip_wave_clip()];
    let skel = two_joint_skeleton();
    let mut flat = AnimationController::new(vec![LocalTransform::default(); 2]);
    let mut layered = LayeredAnimator::new(vec![LocalTransform::default(); 2]);
    flat.play(0, 0.5);
    layered.layer_mut(0).unwrap().controller.play(0, 0.5);

    let mut fs = Vec::new();
    let mut ls = Vec::new();
    for step in 0..6 {
        flat.update(&clips, &[], 0.1, &SyncGroups::default());
        layered.update(&clips, &[], 0.1, &SyncGroups::default());
        if step == 2 {
            flat.fade_to(1, 0.5, 0.4);
            layered
                .layer_mut(0)
                .unwrap()
                .controller
                .fade_to(1, 0.5, 0.4);
        }
        flat.evaluate(&clips, &[], &skel, &mut fs);
        layered.evaluate(&clips, &[], &skel, &mut ls);
        assert_eq!(fs.len(), ls.len());
        assert!(
            fs.iter().zip(&ls).all(|(a, b)| a.abs_diff_eq(*b, 1e-4)),
            "шаг {step}: палитры разошлись"
        );
    }
}

/// Верхний слой перезаписывает ТОЛЬКО свои джойнты: корень остаётся от
/// базы, кончик = lerp(rest, wave, вес слоя).
#[test]
fn layer_overwrite_covers_only_animated_joints() {
    let clips = [root_lift_clip(), tip_wave_clip()];
    let skel = two_joint_skeleton();
    let mut anim = LayeredAnimator::new(vec![LocalTransform::default(); 2]);
    anim.layer_mut(0).unwrap().controller.play(0, 0.0);
    anim.layer_mut(0).unwrap().controller.set_time(0, 0.5); // корень +1 по Y

    assert_eq!(anim.add_layer(LayerMode::Overwrite, 0.6), Some(1));
    anim.layer_mut(1).unwrap().controller.play(1, 0.0);
    anim.layer_mut(1).unwrap().controller.set_time(1, 1.0); // кончик 90°

    let mut skin = Vec::new();
    anim.evaluate(&clips, &[], &skel, &mut skin);
    // Корень — от базы без изменений (свой канал слоя 0).
    let root = skin[0].transform_point3(Vec3::ZERO);
    assert!(root.abs_diff_eq(vec3(0.0, 1.0, 0.0), 1e-3), "{root:?}");
    // Кончик — перезапись с весом 0.6: lerp(rest, 90°, 0.6) = 54°.
    let tip = skin[1].transform_point3(vec3(1.0, 0.0, 0.0));
    let a = 0.6 * FRAC_PI_2;
    let expected = vec3(a.cos(), 1.0 + a.sin(), 0.0);
    assert!(tip.abs_diff_eq(expected, 1e-3), "{tip:?} vs {expected:?}");
}

/// Аддитивный слой прибавляет смещение от rest поверх базы.
#[test]
fn additive_layer_offsets_base() {
    let clips = [root_lift_clip()];
    let skel = two_joint_skeleton();
    let mut anim = LayeredAnimator::new(vec![LocalTransform::default(); 2]);
    anim.layer_mut(0).unwrap().controller.play(0, 0.0);
    anim.layer_mut(0).unwrap().controller.set_time(0, 0.5); // +1 по Y

    anim.add_layer(LayerMode::Additive, 1.0);
    anim.layer_mut(1).unwrap().controller.play(0, 0.0);
    anim.layer_mut(1).unwrap().controller.set_time(0, 1.0); // +2 от rest

    let mut skin = Vec::new();
    anim.evaluate(&clips, &[], &skel, &mut skin);
    let root = skin[0].transform_point3(Vec3::ZERO);
    assert!(root.abs_diff_eq(vec3(0.0, 3.0, 0.0), 1e-3), "{root:?}");

    // Вес 0.5 — половина смещения: 1 + 1 = 2.
    anim.set_layer_weight(1, 0.5);
    anim.evaluate(&clips, &[], &skel, &mut skin);
    let root = skin[0].transform_point3(Vec3::ZERO);
    assert!(root.abs_diff_eq(vec3(0.0, 2.0, 0.0), 1e-3), "{root:?}");
}

/// Слой с нулевым весом не влияет на позу.
#[test]
fn layer_weight_zero_ignores_layer() {
    let clips = [root_lift_clip()];
    let skel = two_joint_skeleton();
    let mut anim = LayeredAnimator::new(vec![LocalTransform::default(); 2]);
    anim.layer_mut(0).unwrap().controller.play(0, 0.0);
    anim.layer_mut(0).unwrap().controller.set_time(0, 0.5);

    anim.add_layer(LayerMode::Overwrite, 0.0);
    anim.layer_mut(1).unwrap().controller.play(0, 0.0);
    anim.layer_mut(1).unwrap().controller.set_time(0, 1.0); // перезапись на 2

    let mut with_layer = Vec::new();
    anim.evaluate(&clips, &[], &skel, &mut with_layer);
    let mut flat_only = Vec::new();
    anim.layers()[0]
        .controller
        .evaluate(&clips, &[], &skel, &mut flat_only);
    assert!(
        with_layer
            .iter()
            .zip(&flat_only)
            .all(|(a, b)| a.abs_diff_eq(*b, 1e-4)),
        "нулевой слой не должен менять палитру"
    );
}

/// Клип с каналами на обоих джойнтах: корень поднимается на +1 по Y,
/// кончик поворачивается до 90° за 1 с.
fn whole_body_clip() -> Clip {
    Clip {
        name: "whole".into(),
        root_motion: false,
        curves: Vec::new(),
        sync_group: None,
        duration: 1.0,
        events: Vec::new(),
        channels: vec![
            Channel {
                joint: 0,
                target: ChannelTarget::Translation,
                interp: Interpolation::Linear,
                times: vec![0.0, 1.0],
                values: ChannelValues::Vec3(vec![Vec3::ZERO, vec3(0.0, 1.0, 0.0)]),
            },
            Channel {
                joint: 1,
                target: ChannelTarget::Rotation,
                interp: Interpolation::Linear,
                times: vec![0.0, 1.0],
                values: ChannelValues::Quat(vec![Quat::IDENTITY, Quat::from_rotation_z(FRAC_PI_2)]),
            },
        ],
    }
}

/// nStartBone (51c): слой «кость и дети» — кончик пишется, корень
/// НЕ трогается даже при канале корня в клипе слоя.
#[test]
fn start_bone_limits_layer_to_subtree() {
    let skel = two_joint_skeleton();
    let clips = [whole_body_clip()];
    let mut anim = LayeredAnimator::new(skel.rest_local.clone());
    anim.add_layer(LayerMode::Overwrite, 1.0);
    anim.layer_mut(1).unwrap().start_bone = Some("Tip".into());
    anim.layer_mut(1).unwrap().controller.play(0, 0.0);
    anim.layer_mut(1).unwrap().controller.set_time(0, 1.0);

    let mut skin = Vec::new();
    anim.evaluate(&clips, &[], &skel, &mut skin);
    let root = skin[0].transform_point3(Vec3::ZERO);
    assert!(
        root.abs_diff_eq(Vec3::ZERO, 1e-3),
        "корень в rest: {root:?}"
    );
    let tip = skin[1].transform_point3(vec3(1.0, 0.0, 0.0));
    let expected = vec3(0.0, 1.0, 0.0); // (1,0,0), повёрнутый на 90°
    assert!(tip.abs_diff_eq(expected, 1e-3), "{tip:?} vs {expected:?}");
}

/// nStartBone (51c): имя кости не найдено — слой не режется (полное
/// покрытие каналов, прежняя семантика).
#[test]
fn start_bone_unknown_keeps_full_coverage() {
    let skel = two_joint_skeleton();
    let clips = [whole_body_clip()];
    let mut anim = LayeredAnimator::new(skel.rest_local.clone());
    anim.add_layer(LayerMode::Overwrite, 1.0);
    anim.layer_mut(1).unwrap().start_bone = Some("нет-такой".into());
    anim.layer_mut(1).unwrap().controller.play(0, 0.0);
    anim.layer_mut(1).unwrap().controller.set_time(0, 1.0);

    let mut skin = Vec::new();
    anim.evaluate(&clips, &[], &skel, &mut skin);
    let root = skin[0].transform_point3(Vec3::ZERO);
    assert!(root.abs_diff_eq(vec3(0.0, 1.0, 0.0), 1e-3), "{root:?}");
}

/// Морф-канал (51d): канал MorphWeights попадает в слитый кадр —
/// `morph_frame` отдаёт вес [1.0] после полного проигрыша клипа.
#[test]
fn morph_channel_modifies_weight() {
    let skel = two_joint_skeleton();
    let mut clip = whole_body_clip();
    clip.name = "grin".into();
    clip.channels.push(Channel {
        joint: 0,
        target: ChannelTarget::MorphWeights,
        interp: Interpolation::Linear,
        times: vec![0.0, 1.0],
        values: ChannelValues::Weights(vec![vec![0.0], vec![1.0]]),
    });
    let mut anim = LayeredAnimator::new(skel.rest_local.clone());
    anim.add_layer(LayerMode::Overwrite, 1.0);
    anim.layer_mut(1).unwrap().controller.play(0, 0.0);
    anim.layer_mut(1).unwrap().controller.set_time(0, 1.0);

    let mut skin = Vec::new();
    anim.evaluate(&[clip.clone()], &[], &skel, &mut skin);
    let frame = anim.morph_frame();
    assert_eq!(frame, vec![1.0], "морф-кадр после полного веса: {frame:?}");
}

/// Морф-бленд (51d): Overwrite-слой с weight 0.5 даёт полсуммы между
/// базой (морф = 1.0) и слоем (морф = 0.0).
#[test]
fn morph_layer_half_blend() {
    let skel = two_joint_skeleton();
    let ch = |keys: Vec<Vec<f32>>| Channel {
        joint: 0,
        target: ChannelTarget::MorphWeights,
        interp: Interpolation::Linear,
        times: vec![0.0, 1.0],
        values: ChannelValues::Weights(keys),
    };
    let mut base = whole_body_clip();
    base.name = "base".into();
    base.channels.push(ch(vec![vec![1.0], vec![1.0]]));
    let mut top = whole_body_clip();
    top.name = "top".into();
    top.channels.push(ch(vec![vec![0.0], vec![0.0]]));
    let clips = [base, top];

    let mut anim = LayeredAnimator::new(skel.rest_local.clone());
    // Базовый слой (0) играет base-клип полностью, нормированный
    // слой 1 с weight 0.5 — top-клип с нулями.
    anim.layer_mut(0).unwrap().controller.play(0, 0.0);
    anim.layer_mut(0).unwrap().controller.set_time(0, 1.0);
    anim.add_layer(LayerMode::Overwrite, 0.5); // слой 1 поверх базы 0
    anim.layer_mut(1).unwrap().controller.play(1, 0.0);
    anim.layer_mut(1).unwrap().controller.set_time(1, 1.0);
    let mut skin = Vec::new();
    anim.evaluate(&clips, &[], &skel, &mut skin);
    let frame = anim.morph_frame();
    assert_eq!(frame, vec![0.5], "полсуммы 1.0 и 0.0: {frame:?}");
}

/// Морф-слой без канала (51d): клипы без морф-каналов — фрейм
/// остаётся пустым, инстанс рисуется обычным draw.
#[test]
fn no_morph_channels_leave_empty_frame() {
    let skel = two_joint_skeleton();
    let clips = [whole_body_clip()];
    let mut anim = LayeredAnimator::new(skel.rest_local.clone());
    anim.add_layer(LayerMode::Overwrite, 1.0);
    anim.layer_mut(1).unwrap().controller.play(0, 0.0);
    anim.layer_mut(1).unwrap().controller.set_time(0, 1.0);
    let mut skin = Vec::new();
    anim.evaluate(&clips, &[], &skel, &mut skin);
    assert!(anim.morph_frame().is_empty(), "без каналов — пусто");
}

/// Инерциализация (51e): склейка на переключении — первый кадр нового
/// клипа продолжает позу OLD слоя (без рывка); дефолт Smoothstep не
/// меняет прежнее поведение.
#[test]
fn inertialize_switch_holds_old_pose() {
    let skel = two_joint_skeleton();
    let clips = [
        tip_wave_clip(),
        Clip {
            name: "hold".into(),
            ..tip_wave_clip()
        },
    ];
    let mut anim = LayeredAnimator::new(skel.rest_local.clone());
    anim.add_layer(LayerMode::Overwrite, 1.0);
    anim.set_layer_fade_mode(1, FadeMode::Inertialize);
    // Разогрев кэша (51e): слой обязан иметь позу прошлого evaluate.
    anim.play_on(1, 0, 0.0);
    anim.update(&clips, &[], 0.5, &SyncGroups::default());
    let mut before = Vec::new();
    anim.evaluate(&clips, &[], &skel, &mut before);
    // Переключение на клип B (его t=0 — identity) с окном 0.25 c.
    anim.play_on(1, 1, 0.25);
    let mut after = Vec::new();
    anim.evaluate(&clips, &[], &skel, &mut after);
    // elapsed = 0: offset полный — слой продолжает позу A (t=0.5).
    for (a, b) in before[1]
        .to_cols_array()
        .iter()
        .zip(after[1].to_cols_array())
    {
        assert!((a - b).abs() < 1e-4, "поз-рывок на склейке: {a} vs {b}");
    }
}

/// Инерциализация (51e): смещение монотонно тухнет к целевой позе.
#[test]
fn inertialize_offset_decays_toward_target() {
    let skel = two_joint_skeleton();
    // B — пустой клип: целевая поза кончика — rest (identity).
    let b = Clip {
        name: "b".into(),
        duration: 1.0,
        root_motion: false,
        curves: Vec::new(),
        sync_group: None,
        events: Vec::new(),
        channels: Vec::new(),
    };
    let clips = [tip_wave_clip(), b];
    let mut anim = LayeredAnimator::new(skel.rest_local.clone());
    anim.add_layer(LayerMode::Overwrite, 1.0);
    anim.set_layer_fade_mode(1, FadeMode::Inertialize);
    anim.play_on(1, 0, 0.0);
    anim.update(&clips, &[], 0.5, &SyncGroups::default());
    let mut skin = Vec::new();
    anim.evaluate(&clips, &[], &skel, &mut skin);
    anim.play_on(1, 1, 0.25);
    // offset: e = 1 → полный, дальше экспонента класть вниз.
    let mut angles = Vec::new();
    for _ in 0..3 {
        let mut skin = Vec::new();
        anim.evaluate(&clips, &[], &skel, &mut skin);
        let ang = quat_angle_z(Quat::from_mat4(&skin[1]));
        angles.push(ang.abs());
        anim.update(&clips, &[], 0.1, &SyncGroups::default());
    }
    assert!(
        angles[1] < angles[0] && angles[2] < angles[1],
        "offset должен тухнуть монотонно: {angles:?}"
    );
    assert!(angles[2] < 0.12, "у конца окна почти целевая: {angles:?}");
}

/// Инерциализация (51e): после окна (elapsed ≥ dur) состояние гасится,
/// слой рисует новую очередь как есть.
#[test]
fn inertialize_state_expires_after_window() {
    let skel = two_joint_skeleton();
    let b = Clip {
        name: "b".into(),
        duration: 1.0,
        root_motion: false,
        curves: Vec::new(),
        sync_group: None,
        events: Vec::new(),
        channels: Vec::new(),
    };
    let clips = [tip_wave_clip(), b];
    let mut anim = LayeredAnimator::new(skel.rest_local.clone());
    anim.add_layer(LayerMode::Overwrite, 1.0);
    anim.set_layer_fade_mode(1, FadeMode::Inertialize);
    anim.play_on(1, 0, 0.0);
    anim.update(&clips, &[], 0.5, &SyncGroups::default());
    let mut skin = Vec::new();
    anim.evaluate(&clips, &[], &skel, &mut skin);
    anim.play_on(1, 1, 0.25);
    anim.update(&clips, &[], 0.3, &SyncGroups::default()); // 0.3 ≥ 0.25 — окно истекло
    let mut skin = Vec::new();
    anim.evaluate(&clips, &[], &skel, &mut skin);
    assert!(
        anim.layer(1).unwrap().inertial.is_none(),
        "окно истекло — состояние сброшено"
    );
    let ang = quat_angle_z(Quat::from_mat4(&skin[1]));
    assert!(ang.abs() < 1e-5, "без offset — rest: {ang}");
}

/// Инерциализация (51e): скорость сустава со старта пробрасывается в
/// переход (вращение клипа A продолжается после мгновенного свича).
#[test]
fn inertialize_velocity_kicks_rotation() {
    let skel = two_joint_skeleton();
    let b = Clip {
        name: "b".into(),
        duration: 1.0,
        root_motion: false,
        curves: Vec::new(),
        sync_group: None,
        events: Vec::new(),
        channels: Vec::new(),
    };
    let clips = [tip_wave_clip(), b];
    let mut anim = LayeredAnimator::new(skel.rest_local.clone());
    anim.add_layer(LayerMode::Overwrite, 1.0);
    anim.set_layer_fade_mode(1, FadeMode::Inertialize);
    // Два evaluate каждого по update — кэш берёт линейную скорость
    // клипа A (π/2 рад/с на середине хода).
    anim.play_on(1, 0, 0.0);
    anim.update(&clips, &[], 0.25, &SyncGroups::default());
    let mut skin = Vec::new();
    anim.evaluate(&clips, &[], &skel, &mut skin);
    anim.update(&clips, &[], 0.25, &SyncGroups::default());
    let mut skin = Vec::new();
    anim.evaluate(&clips, &[], &skel, &mut skin);
    anim.play_on(1, 1, 0.25);
    anim.update(&clips, &[], 0.05, &SyncGroups::default()); // e ≈ 0.30
    let mut skin = Vec::new();
    anim.evaluate(&clips, &[], &skel, &mut skin);
    let ang = quat_angle_z(Quat::from_mat4(&skin[1]));
    // С весом e e·δ₀ ≈ 0.24 рад; плюс велое слагаемое t·e·(ω+λδ₀) —
    // суммарный поворот уходит в ~0.52 рад. Без скорости — не доходит
    // даже до 0.3 рад.
    assert!(
        (0.35..0.75).contains(&ang),
        "скорость должна докручивать переход: {ang}"
    );
}

/// start_at_phase ждёт пересечения фазы опорным клипом; без опоры —
/// немедленный старт.
#[test]
fn start_at_phase_waits_for_phase_crossing() {
    let clips = [
        tip_wave_clip(),
        Clip {
            name: "b".into(),
            ..tip_wave_clip()
        },
    ];
    let mut anim = LayeredAnimator::new(vec![LocalTransform::default(); 2]);
    anim.layer_mut(0).unwrap().controller.play(0, 0.0); // луп, 1 с
    anim.start_at_phase(0, 1, 0.5, 0.0);

    anim.update(&clips, &[], 0.3, &SyncGroups::default());
    let active: Vec<usize> = anim
        .layer(0)
        .unwrap()
        .controller
        .active_clips()
        .iter()
        .map(|a| a.clip)
        .collect();
    assert_eq!(active, vec![0], "до фазы второй клип не входит");

    anim.update(&clips, &[], 0.3, &SyncGroups::default()); // 0.3 → 0.6: фаза 0.5 пройдена
    let active: Vec<usize> = anim
        .layer(0)
        .unwrap()
        .controller
        .active_clips()
        .iter()
        .map(|a| a.clip)
        .collect();
    assert!(active.contains(&1), "после фазы клип играет: {active:?}");

    // Без активных клипов на слое — немедленный старт.
    let mut anim2 = LayeredAnimator::new(vec![LocalTransform::default(); 2]);
    anim2.add_layer(LayerMode::Overwrite, 1.0);
    anim2.start_at_phase(1, 0, 0.5, 0.0);
    anim2.update(&clips, &[], 0.016, &SyncGroups::default());
    let active: Vec<usize> = anim2
        .layer(1)
        .unwrap()
        .controller
        .active_clips()
        .iter()
        .map(|a| a.clip)
        .collect();
    assert_eq!(active, vec![0], "пустой слой — старт сразу");
}

/// Кап слоёв; база неудаляема; удаление слоя снимает его отложенные
/// старты.
#[test]
fn add_remove_layers_caps_and_base_protected() {
    let mut anim = LayeredAnimator::new(vec![LocalTransform::default(); 2]);
    assert_eq!(anim.layers().len(), 1, "база создана");
    assert_eq!(anim.add_layer(LayerMode::Overwrite, 1.0), Some(1));
    assert_eq!(anim.add_layer(LayerMode::Additive, 0.5), Some(2));
    assert_eq!(anim.add_layer(LayerMode::Overwrite, 1.0), Some(3));
    assert_eq!(
        anim.add_layer(LayerMode::Overwrite, 1.0),
        None,
        "кап 4 слоёв"
    );

    anim.remove_layer(0);
    assert_eq!(anim.layers().len(), 4, "база неудаляема");
    anim.remove_layer(1);
    assert_eq!(anim.layers().len(), 3);

    // Отложенный старт в несуществующий слой игнорируется молча.
    anim.start_at_phase(9, 0, 0.5, 0.0);
    let clips = [tip_wave_clip()];
    anim.update(&clips, &[], 0.1, &SyncGroups::default()); // не паникует
}

// ── События (этап 31b) ──────────────────────────────────────────────

/// Клип с событием в окне [0.5, 0.7] («шаг»).
fn stepped_clip() -> Clip {
    Clip {
        name: "run".into(),
        root_motion: false,
        curves: Vec::new(),
        sync_group: None,
        duration: 1.0,
        channels: Vec::new(),
        events: vec![AnimEvent {
            name: "шаг".into(),
            t: 0.5,
            t_end: 0.7,
            custom: "footstep.wav".into(),
        }],
    }
}

/// Событие срабатывает один раз при пересечении начала окна; take
/// опустошает шину.
#[test]
fn event_fires_once_on_window_crossing() {
    let clips = [stepped_clip()];
    let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
    ctrl.play(0, 0.0);
    ctrl.update(&clips, &[], 0.3, &SyncGroups::default()); // 0 → 0.3: не дошло
    assert!(ctrl.take_frame_events().is_empty());
    ctrl.update(&clips, &[], 0.3, &SyncGroups::default()); // 0.3 → 0.6: пересекло 0.5
    let fired = ctrl.take_frame_events();
    assert_eq!(fired.len(), 1, "{fired:?}");
    assert_eq!(fired[0].0, 0);
    assert_eq!(fired[0].1.name, "шаг");
    assert_eq!(fired[0].1.custom, "footstep.wav");
    assert!(ctrl.take_frame_events().is_empty(), "take опустошает");
    // Повторный проход того же окна — только на следующем витке лупа.
    ctrl.update(&clips, &[], 0.3, &SyncGroups::default());
    assert!(ctrl.take_frame_events().is_empty());
}

/// Wrap лупа ловит событие у границы (0.95 при 0.9 → 0.1).
#[test]
fn event_fires_on_loop_wrap() {
    let clips = [Clip {
        name: "loop".into(),
        root_motion: false,
        curves: Vec::new(),
        sync_group: None,
        duration: 1.0,
        channels: Vec::new(),
        events: vec![AnimEvent {
            name: "конец".into(),
            t: 0.95,
            t_end: 0.95,
            custom: String::new(),
        }],
    }];
    let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
    ctrl.play(0, 0.0);
    ctrl.update(&clips, &[], 0.9, &SyncGroups::default());
    assert!(ctrl.take_frame_events().is_empty());
    ctrl.update(&clips, &[], 0.2, &SyncGroups::default()); // 0.9 → 0.1 через 1.0
    let fired = ctrl.take_frame_events();
    assert_eq!(fired.len(), 1, "wrap-пересечение ловится: {fired:?}");
}

/// Событие в нуле срабатывает на первом кадре клипа.
#[test]
fn event_at_zero_fires_on_first_frame() {
    let clips = [Clip {
        name: "hit".into(),
        root_motion: false,
        curves: Vec::new(),
        sync_group: None,
        duration: 1.0,
        channels: Vec::new(),
        events: vec![AnimEvent {
            name: "удар".into(),
            t: 0.0,
            t_end: 0.0,
            custom: String::new(),
        }],
    }];
    let mut ctrl = AnimationController::new(vec![LocalTransform::default(); 2]);
    ctrl.play(0, 0.0);
    ctrl.update(&clips, &[], 0.016, &SyncGroups::default());
    assert_eq!(ctrl.take_frame_events().len(), 1, "стартовое событие");
    ctrl.update(&clips, &[], 0.016, &SyncGroups::default());
    assert!(ctrl.take_frame_events().is_empty(), "один раз");
}

/// Шина слоёного аниматора несёт индекс слоя.
#[test]
fn layered_events_carry_layer_index() {
    let clips = [stepped_clip()];
    let mut anim = LayeredAnimator::new(vec![LocalTransform::default(); 2]);
    anim.add_layer(LayerMode::Overwrite, 1.0);
    anim.layer_mut(1).unwrap().controller.play(0, 0.0);
    anim.update(&clips, &[], 0.6, &SyncGroups::default());
    let fired = anim.take_events();
    assert_eq!(fired.len(), 1, "{fired:?}");
    assert_eq!(fired[0].layer, 1);
    assert_eq!(fired[0].clip, 0);
    assert!((fired[0].time - 0.5).abs() < TOL);
}

// 51a: секции-монтажи.

/// Клип 4 с, корень едет по X со скоростью 1 м/с (для окон и root motion).
fn window_walk_clip() -> Clip {
    Clip {
        name: "walk".into(),
        duration: 4.0,
        root_motion: true,
        curves: Vec::new(),
        sync_group: None,
        events: Vec::new(),
        channels: vec![Channel {
            joint: 0,
            target: ChannelTarget::Translation,
            interp: Interpolation::Linear,
            times: vec![0.0, 4.0],
            values: ChannelValues::Vec3(vec![Vec3::ZERO, Vec3::new(4.0, 0.0, 0.0)]),
        }],
    }
}

/// Три секции: L1 [0..1] → L2 [2..3] → L2 [3..4] (комбо из двух ударов),
/// одиночная L3 [1..2] с next на L1.
fn section_animator() -> (LayeredAnimator, [Clip; 1]) {
    let skel = two_joint_skeleton();
    (
        LayeredAnimator::new(skel.rest_local.clone()),
        [window_walk_clip()],
    )
}

fn chain_sections() -> Vec<ClipSection> {
    vec![
        ClipSection {
            name: "L1".into(),
            clip: 0,
            start: 0.0,
            end: 1.0,
            next: Some(1),
        },
        ClipSection {
            name: "L2".into(),
            clip: 0,
            start: 2.0,
            end: 3.0,
            next: Some(2),
        },
        ClipSection {
            name: "L3".into(),
            clip: 0,
            start: 3.0,
            end: 4.0,
            next: None,
        },
    ]
}

/// Резолвер: цепочка разворачивается, цикл срезается, битый старт None.
#[test]
fn chain_resolves_and_cuts_cycles() {
    let flat = vec![ClipSection {
        name: "A".into(),
        clip: 0,
        start: 0.0,
        end: 1.0,
        next: None,
    }];
    let single = resolve_section_chain(&flat, 0).unwrap();
    assert_eq!(single.window, (0.0, 1.0));
    assert!(single.next.is_none());

    // Цикл второго клипа в первый: от 0 -> 1 -> 0 (срез).
    let cyc = vec![
        ClipSection {
            name: "A".into(),
            clip: 0,
            start: 0.0,
            end: 1.0,
            next: Some(1),
        },
        ClipSection {
            name: "B".into(),
            clip: 0,
            start: 1.0,
            end: 2.0,
            next: Some(0),
        },
    ];
    let entry = resolve_section_chain(&cyc, 0).unwrap();
    assert_eq!(entry.window, (0.0, 1.0));
    let second = entry.next.as_ref().unwrap();
    assert_eq!(second.window, (1.0, 2.0));
    assert!(second.next.is_none(), "цикл срезан");

    // Битый next срезает хвост; битый старт — None.
    let broken = vec![ClipSection {
        name: "A".into(),
        clip: 0,
        start: 0.0,
        end: 1.0,
        next: Some(5),
    }];
    let entry = resolve_section_chain(&broken, 0).unwrap();
    assert!(entry.next.is_none());
    assert!(resolve_section_chain(&broken, 7).is_none());
}

/// Обёртка LayeredAnimator: play_section_on принимает реестр секций.
#[test]
fn play_section_on_resolves_registry() {
    let sections = chain_sections();
    let (mut anim, clips) = section_animator();
    anim.play_section_on(0, &sections, 0, 0.0);
    anim.update(&clips, &[], 0.1, &SyncGroups::default());
    let a = anim.layer(0).unwrap().controller.active_clips()[0].clone();
    assert_eq!(a.clip, 0);
    assert_eq!(a.looping, false, "секция не луп");
    assert_eq!(a.window, Some((0.0, 1.0)));
    assert!((a.time - 0.1).abs() < TOL);
    // Битый реестр (индекс мимо) — стек пуст.
    let (mut anim, clips) = section_animator();
    anim.play_section_on(0, &sections, 9, 0.0);
    anim.update(&clips, &[], 0.0, &SyncGroups::default());
    assert_eq!(anim.layer(0).unwrap().controller.active_clips().len(), 0);
}

/// Конец окна держит последний кадр (секция без next: время клампится).
#[test]
fn section_window_clamps_at_end() {
    let sections = chain_sections();
    let (mut anim, clips) = section_animator();
    anim.play_section_on(0, &sections, 2, 0.0); // L3 [3..4], next нет
    anim.update(&clips, &[], 0.4, &SyncGroups::default());
    anim.update(&clips, &[], 0.5, &SyncGroups::default());
    anim.update(&clips, &[], 5.0, &SyncGroups::default()); // далеко за конец окна
    let a = anim.layer(0).unwrap().controller.active_clips()[0].clone();
    assert!(
        (a.time - 4.0).abs() < TOL,
        "держит конечный кадр: t={}",
        a.time
    );
}

/// Авто-цепочка: L1 → L2 по концу окна, время ровно на старте нового
/// окна, кадр цепочки гасит root delta (старое время — чужой таймлайн).
#[test]
fn section_chain_advances_to_next_window() {
    let sections = chain_sections();
    let (mut anim, clips) = section_animator();
    anim.play_section_on(0, &sections, 0, 0.0); // L1 [0..1] → L2 [2..3] → L3
    anim.update(&clips, &[], 1.2, &SyncGroups::default()); // дошёл до 1.0 (конец L1) → цепочка на L2
    let a = anim.layer(0).unwrap().controller.active_clips()[0].clone();
    assert!((a.time - 2.0).abs() < TOL, "старт окна L2: t={}", a.time);
    assert_eq!(anim.root_delta, Vec3::ZERO, "кадр цепочки без дельты");
    anim.update(&clips, &[], 0.3, &SyncGroups::default()); // дальше — нормальная дельта в новом окне
    let a = anim.layer(0).unwrap().controller.active_clips()[0].clone();
    assert!((a.time - 2.3).abs() < TOL, "играем в окне L2: t={}", a.time);
    assert!(
        anim.root_delta.abs_diff_eq(vec3(0.3, 0.0, 0.0), TOL),
        "{:?}",
        anim.root_delta
    );
}

/// События вне окна молчат, на границе стартового кадра окна срабатывают.
#[test]
fn section_events_filtered_to_window() {
    let mut clip = window_walk_clip();
    clip.events = vec![
        AnimEvent {
            name: "в-L1".into(),
            t: 0.5,
            t_end: 0.5,
            custom: String::new(),
        },
        AnimEvent {
            name: "в-паузе".into(),
            t: 1.5,
            t_end: 1.5,
            custom: String::new(),
        },
    ];
    let sections = [ClipSection {
        name: "L1".into(),
        clip: 0,
        start: 0.0,
        end: 1.0,
        next: None,
    }];
    let skel = two_joint_skeleton();
    let mut anim = LayeredAnimator::new(skel.rest_local.clone());
    anim.play_section_on(0, &sections, 0, 0.0);
    anim.update(&[clip.clone()], &[], 0.6, &SyncGroups::default()); // t: 0 → 0.6, прошёл 0.5
    let fired = anim.take_events();
    assert_eq!(fired.len(), 1);
    assert_eq!(fired[0].event.name, "в-L1");
    anim.update(&[clip.clone()], &[], 0.6, &SyncGroups::default()); // t: 0.6 → 1.0 — кламп; 1.5 вне окна
    assert!(anim.take_events().is_empty(), "событие за окном молчит");
    anim.update(&[clip], &[], 4.0, &SyncGroups::default());
    assert!(anim.take_events().is_empty());
}

/// Событие ровно на старте окна срабатывает сразу (эжект «fresh»).
#[test]
fn section_event_at_window_start_fires_on_first_frame() {
    let mut clip = window_walk_clip();
    clip.events = vec![AnimEvent {
        name: "импакт".into(),
        t: 2.0,
        t_end: 2.0,
        custom: String::new(),
    }];
    let sections = [ClipSection {
        name: "удар".into(),
        clip: 0,
        start: 2.0,
        end: 3.0,
        next: None,
    }];
    let skel = two_joint_skeleton();
    let mut anim = LayeredAnimator::new(skel.rest_local.clone());
    anim.play_section_on(0, &sections, 0, 0.0);
    anim.update(&[clip], &[], 0.016, &SyncGroups::default());
    let fired = anim.take_events();
    assert_eq!(fired.len(), 1, "стартовое событие окна: {fired:?}");
    assert_eq!(fired[0].event.name, "импакт");
}

/// Root delta в окне: сегменты по границам окна (а не клипа) —
/// овершут за конец окна считается от его начала.
#[test]
fn section_root_delta_window_bounds() {
    let sections = [ClipSection {
        name: "ход".into(),
        clip: 0,
        start: 1.0,
        end: 3.0,
        next: None,
    }];
    let clips = [window_walk_clip()];
    let skel = two_joint_skeleton();
    let mut anim = LayeredAnimator::new(skel.rest_local.clone());
    anim.play_section_on(0, &sections, 0, 0.0); // окно [1..3], время = 1.0
    anim.update(&clips, &[], 0.5, &SyncGroups::default()); // 1.0 → 1.5: ровно 0.5 м
    assert!(
        anim.root_delta.abs_diff_eq(vec3(0.5, 0.0, 0.0), TOL),
        "{:?}",
        anim.root_delta
    );
    anim.update(&clips, &[], 2.5, &SyncGroups::default()); // овершут: держим 3.0, двусегментная формула
    assert!(
        anim.root_delta.abs_diff_eq(vec3(2.5, 0.0, 0.0), TOL),
        "{:?}",
        anim.root_delta
    );
}

/// jump_window (аналог JumpToSection): играющий клип переключается на
/// месте — вес не гасится, окно и время меняются.
#[test]
fn section_jump_switches_in_place() {
    let sections = chain_sections();
    let clips = [window_walk_clip()];
    let skel = two_joint_skeleton();
    let mut anim = LayeredAnimator::new(skel.rest_local.clone());
    anim.play_section_on(0, &sections, 0, 0.0); // окно [0..1]
    anim.update(&clips, &[], 0.5, &SyncGroups::default());
    anim.jump_section_on(0, &sections, 1); // окно [2..3]
    let entries = anim.layer(0).unwrap().controller.active_clips();
    assert_eq!(entries.len(), 1, "тот же клип, не второй вход");
    assert_eq!(entries[0].window, Some((2.0, 3.0)));
    assert_eq!(entries[0].time, 2.0);
    assert!((entries[0].weight - 1.0).abs() < TOL, "вес не сброшен");
    // Дальше играем до конца окна.
    anim.update(&clips, &[], 1.5, &SyncGroups::default());
    let a = anim.layer(0).unwrap().controller.active_clips()[0].clone();
    assert!((a.time - 3.0).abs() < TOL);
}

/// set_next_window (окно комбо): след окна комбо меняется в рантайме;
/// пустой next держит последний кадр окна.
#[test]
fn section_set_next_retargets_chain() {
    let sections = chain_sections();
    let clips = [window_walk_clip()];
    let skel = two_joint_skeleton();
    let mut anim = LayeredAnimator::new(skel.rest_local.clone());
    anim.play_section_on(0, &sections, 0, 0.0); // [0..1] → L2
    anim.set_next_section_on(0, 0, &sections, Some(2)); // окно комбо: → L3
    anim.update(&clips, &[], 1.2, &SyncGroups::default());
    let a = anim.layer(0).unwrap().controller.active_clips()[0].clone();
    assert!(
        (a.time - 3.0).abs() < TOL,
        "старт L3 при цепочке: t={}",
        a.time
    );
    // Пустой next: конец окна держит последний кадр.
    let (mut anim, clips) = section_animator();
    anim.play_section_on(0, &sections, 2, 0.0); // L3 [3..4] уже без next
    anim.set_next_section_on(0, 0, &sections, None);
    anim.update(&clips, &[], 2.0, &SyncGroups::default()); // сильно за конец окна
    let a = anim.layer(0).unwrap().controller.active_clips()[0].clone();
    assert!((a.time - 4.0).abs() < TOL, "держит конечный кадр окна");
}

// ---- Sync-группы (51f) ----

/// «Шаг в шаг»: два аниматора с клипами разной длительности в одной
/// группе — фаза общая (часы мира), время члена = фаза × длительность.
#[test]
fn sync_group_shares_phase_across_controllers() {
    let mk = |name: &str, dur: f32| Clip {
        name: name.into(),
        duration: dur,
        root_motion: false,
        curves: Vec::new(),
        sync_group: Some("локомоция".into()),
        events: Vec::new(),
        channels: Vec::new(),
    };
    let clips = [mk("бег", 1.0), mk("шаг", 0.5)];
    let skel = two_joint_skeleton();
    let mut lead = AnimationController::new(skel.rest_local.clone());
    let mut follow = AnimationController::new(skel.rest_local.clone());
    lead.play(0, 0.0);
    follow.play(1, 0.0);
    let mut sync = SyncGroups::default();
    // Мир продвигает часы раз за кадр (цикл — самый длинный член, 1.0);
    // контроллеры только читают фазу — второй аниматор не двигает часы.
    for _ in 0..2 {
        sync.advance("локомоция", 0.25, 1.0);
        lead.update(&clips, &[], 0.25, &sync);
        follow.update(&clips, &[], 0.25, &sync);
    }
    let (a, b) = (lead.active[0].time, follow.active[0].time);
    assert!(
        (a - 0.5).abs() < TOL && (b - 0.25).abs() < TOL,
        "a={a} b={b}"
    );
    assert!(
        ((a / clips[0].duration) - (b / clips[1].duration)).abs() < TOL,
        "нормированные фазы равны: {a}/{b}"
    );
}

/// Вход на бегущие часы: время скачком на чужой таймлайн (фаза 0.9),
/// кадр входа молчит по событиям; дальше события ловятся как обычно.
#[test]
fn sync_group_join_snaps_and_silences_events() {
    let clip = Clip {
        name: "бег".into(),
        duration: 1.0,
        root_motion: false,
        curves: Vec::new(),
        sync_group: Some("g".into()),
        events: vec![
            AnimEvent {
                name: "шаг".into(),
                t: 0.0,
                t_end: 0.0,
                custom: String::new(),
            },
            AnimEvent {
                name: "тап".into(),
                t: 0.05,
                t_end: 0.05,
                custom: String::new(),
            },
        ],
        channels: Vec::new(),
    };
    let skel = two_joint_skeleton();
    let mut ctl = AnimationController::new(skel.rest_local.clone());
    ctl.play(0, 0.0);
    let mut sync = SyncGroups::default();
    sync.advance("g", 0.9, 1.0); // часы уже бегут: фаза 0.9
    ctl.update(&[clip.clone()], &[], 0.1, &sync);
    assert!(
        (ctl.active[0].time - 0.9).abs() < TOL,
        "снеп на групповую фазу: {}",
        ctl.active[0].time
    );
    assert!(
        ctl.take_frame_events().is_empty(),
        "кадр входа молчит — снеп не зажигает хвост событий"
    );
    // Следующий кадр: фаза 0.9 → 1.0 (wrap 0.0) — «шаг» на границе
    // ловится wrap-веткой, «тап» на 0.05 молчит.
    sync.advance("g", 0.1, 1.0);
    ctl.update(&[clip], &[], 0.1, &sync);
    let evs = ctl.take_frame_events();
    assert_eq!(evs.len(), 1, "wrap ловит ровно событие на 0.0");
    assert_eq!(evs[0].1.name, "шаг");
}

/// PhaseSource::Own — изоляция члена: своя таймлиния даже при
/// sync-группе на клипе (часы группы в этот кадр игнорируются).
#[test]
fn sync_group_own_source_ticks_own_time() {
    let clip = Clip {
        name: "бег".into(),
        duration: 1.0,
        root_motion: false,
        curves: Vec::new(),
        sync_group: Some("g".into()),
        events: Vec::new(),
        channels: Vec::new(),
    };
    let skel = two_joint_skeleton();
    let mut ctl = AnimationController::new(skel.rest_local.clone());
    ctl.play(0, 0.0);
    ctl.active[0].phase_source = PhaseSource::Own;
    let mut sync = SyncGroups::default();
    sync.set_phase("g", 0.9);
    ctl.update(&[clip], &[], 0.25, &sync);
    assert!(
        (ctl.active[0].time - 0.25).abs() < TOL,
        "свой тик, не групповая фаза: {}",
        ctl.active[0].time
    );
}

/// Спейс-член группы: фаза спейса — групповая (свой темп снят).
#[test]
fn sync_group_space_reads_group_phase() {
    let mut space = space_1d();
    space.sync_group = Some("подъём".into());
    let clips = space_clips();
    let skel = two_joint_skeleton();
    let mut ctl = AnimationController::new(skel.rest_local.clone());
    ctl.play_space(0, 0.0);
    let mut sync = SyncGroups::default();
    sync.advance("подъём", 0.3, 1.0);
    // Свой тик дал бы фазу 1.0 (wrap 0.0); групповая фаза — 0.3.
    ctl.update(&clips, &[space], 1.0, &sync);
    assert!(
        (ctl.active_spaces()[0].phase - 0.3).abs() < TOL,
        "фаза спейса = фаза часов: {}",
        ctl.active_spaces()[0].phase
    );
}

/// Root motion члена группы: «виртуальное прошлое» по темпу часов
/// (prev = now − rate·dt) — дельта честная при растянутом цикле
/// (цикл группы 4.0, клип 2.0 → член играет вдвое медленнее).
#[test]
fn sync_group_root_motion_keeps_virtual_tempo() {
    let mut clip = root_strafe_clip(); // 2 с, корень 1 м/с по диагонали
    clip.sync_group = Some("g".into());
    let clips = [clip];
    let mut anim = root_motion_animator();
    let mut sync = SyncGroups::default();
    for _ in 0..4 {
        sync.advance("g", 1.0, 4.0); // фазовый шаг 0.25 (четвёртый — wrap)
        anim.update(&clips, &[], 1.0, &sync);
        // 0.25 фазы × 2.0 с = 0.5 с клипа → 0.5 м (не 1 м своего темпа).
        assert!(
            anim.root_delta.abs_diff_eq(vec3(0.5, 0.0, 0.5), TOL),
            "{:?}",
            anim.root_delta
        );
    }
}

// ---- Кривые параметров (51g) ----

/// Кривая веса хитбокса сэмплируется в шину кадра: линейная
/// интерполяция по ключам, луп wrap держит края трека.
#[test]
fn clip_curve_fires_to_bus() {
    let clip = Clip {
        name: "бег".into(),
        duration: 1.0,
        root_motion: false,
        sync_group: None,
        events: Vec::new(),
        channels: Vec::new(),
        curves: vec![AnimCurve {
            name: "хитбокс".into(),
            times: vec![0.0, 0.5, 1.0],
            values: vec![0.0, 1.0, 0.0],
        }],
    };
    let skel = two_joint_skeleton();
    let mut ctl = AnimationController::new(skel.rest_local.clone());
    ctl.play(0, 0.0);
    // t = 0.5: ключ «пик», значение ровно 1.0.
    ctl.update(&[clip.clone()], &[], 0.5, &SyncGroups::default());
    let fired = ctl.take_frame_curves();
    assert_eq!(fired.len(), 1, "одна кривая → одна запись кадра");
    assert_eq!(fired[0].0, 0, "индекс клипа");
    assert_eq!(fired[0].1, "хитбокс");
    assert!((fired[0].2 - 1.0).abs() < TOL, "{}", fired[0].2);
    // Луп wrap: t = 1.0 → 0.0, значение возвращается к 0.
    ctl.update(&[clip], &[], 0.5, &SyncGroups::default());
    let fired = ctl.take_frame_curves();
    assert!((fired[0].2 - 0.0).abs() < TOL, "{}", fired[0].2);
    // Take опустошает.
    assert!(ctl.take_frame_curves().is_empty());
}

/// Значение кривой умножается на вес клипа: бленд двух клипов с
/// одноимённой кривой — две записи шины, сумма = параметрический вес.
#[test]
fn clip_curve_blends_by_weight() {
    let mk = |v: f32| Clip {
        name: "удар".into(),
        duration: 1.0,
        root_motion: false,
        sync_group: None,
        events: Vec::new(),
        channels: Vec::new(),
        curves: vec![AnimCurve {
            name: "хитбокс".into(),
            times: vec![0.0],
            values: vec![v],
        }],
    };
    let clips = [mk(0.5), mk(1.0)];
    let skel = two_joint_skeleton();
    let mut ctl = AnimationController::new(skel.rest_local.clone());
    ctl.play(0, 0.0);
    ctl.play(1, 0.0);
    ctl.active[0].weight = 0.25;
    ctl.active[1].weight = 0.75;
    ctl.update(&clips, &[], 0.25, &SyncGroups::default());
    let fired = ctl.take_frame_curves();
    assert_eq!(fired.len(), 2, "поимённо на оба клипа стека");
    let sum: f32 = fired.iter().map(|f| f.2).sum();
    assert!((sum - (0.5 * 0.25 + 1.0 * 0.75)).abs() < TOL, "сумма {sum}");
    // Нет кривых — шина пуста.
    let bare = Clip {
        name: "покой".into(),
        duration: 1.0,
        root_motion: false,
        sync_group: None,
        events: Vec::new(),
        channels: Vec::new(),
        curves: Vec::new(),
    };
    let mut ctl = AnimationController::new(skel.rest_local.clone());
    ctl.play(0, 0.0);
    ctl.update(&[bare], &[], 0.25, &SyncGroups::default());
    assert!(ctl.take_frame_curves().is_empty());
}

/// Слои: take_curves аниматора добавляет индекс слоя к записям.
#[test]
fn layered_curves_carry_layer() {
    let clip = Clip {
        name: "удар".into(),
        duration: 1.0,
        root_motion: false,
        sync_group: None,
        events: Vec::new(),
        channels: Vec::new(),
        curves: vec![AnimCurve {
            name: "хитбокс".into(),
            times: vec![0.0, 1.0],
            values: vec![0.0, 1.0],
        }],
    };
    let skel = two_joint_skeleton();
    let mut anim = LayeredAnimator::new(skel.rest_local.clone());
    anim.play_on(0, 0, 0.0);
    anim.update(&[clip], &[], 0.5, &SyncGroups::default());
    let fired = anim.take_curves();
    assert_eq!(fired.len(), 1);
    assert_eq!(fired[0].layer, 0, "индекс слоя — слой 0");
    assert_eq!(fired[0].clip, 0);
    assert_eq!(fired[0].name, "хитбокс");
    assert!((fired[0].value - 0.5).abs() < TOL);
}

#[test]
fn skin_matrices_append_matches_model_pose_and_keeps_prefix() {
    let skel = two_joint_skeleton();
    let local = vec![
        LocalTransform {
            t: vec3(1.0, 2.0, 3.0),
            ..Default::default()
        },
        LocalTransform {
            r: Quat::from_rotation_z(0.4),
            ..Default::default()
        },
        LocalTransform::default(),
    ];
    for (joints, binds) in [(1, 2), (2, 2), (3, 2), (3, 1)] {
        let mut s = skel.clone();
        s.inverse_binds.truncate(binds);
        let local = &local[..joints];
        let expected: Vec<Mat4> = s
            .model_pose(local)
            .iter()
            .zip(&s.inverse_binds)
            .map(|(m, ib)| m * ib)
            .collect();
        let prefix = Mat4::from_translation(vec3(9.0, 8.0, 7.0));
        let mut out = vec![prefix];
        s.skin_matrices_append(local, &mut out);
        assert_eq!(out[0], prefix);
        assert_eq!(out.len(), expected.len() + 1);
        for (actual, expected) in out[1..].iter().zip(expected) {
            assert!(actual.abs_diff_eq(expected, TOL));
        }
    }
}

#[test]
fn binary_key_search_matches_linear_reference_with_duplicates() {
    fn linear_step(times: &[f32], t: f32) -> usize {
        let mut i = 0;
        while i + 1 < times.len() && times[i + 1] <= t {
            i += 1;
        }
        i
    }
    fn linear_segment(times: &[f32], t: f32) -> (usize, f32) {
        if t <= times[0] {
            return (0, 0.0);
        }
        let last = times.len() - 1;
        if last == 0 {
            return (0, 0.0);
        }
        if t >= times[last] {
            return (last - 1, 1.0);
        }
        let mut i = 0;
        while i + 2 < times.len() && times[i + 1] <= t {
            i += 1;
        }
        let span = times[i + 1] - times[i];
        let alpha = if span > 1e-9 {
            (t - times[i]) / span
        } else {
            0.0
        };
        (i, alpha.clamp(0.0, 1.0))
    }
    let times = [0.0, 0.5, 0.5, 1.0];
    for t in [-1.0, 0.0, 0.25, 0.5, 0.75, 1.0, 2.0] {
        assert_eq!(step_index(&times, t), linear_step(&times, t), "t={t}");
        assert_eq!(key_segment(&times, t), linear_segment(&times, t), "t={t}");
    }
}

#[test]
fn animation_lod_skips_far_pose_but_full_rate_invalidates_cache() {
    let skel = two_joint_skeleton();
    let clips = [tip_wave_clip()];
    let mut anim = LayeredAnimator::new(skel.rest_local.clone());
    anim.play_on(0, 0, 0.0);
    anim.layer_mut(0).unwrap().controller.set_time(0, 0.0);
    let at_start = anim.local_pose_lod(&clips, &[], &skel, AnimationLod::Half, 1);
    anim.layer_mut(0).unwrap().controller.set_time(0, 1.0);
    let skipped = anim.local_pose_lod(&clips, &[], &skel, AnimationLod::Half, 1);
    assert_eq!(skipped, at_start, "second far extraction reuses its pose");
    let updated = anim.local_pose_lod(&clips, &[], &skel, AnimationLod::Half, 1);
    assert!((quat_angle_z(updated[1].r) - FRAC_PI_2).abs() < TOL);
    anim.layer_mut(0).unwrap().controller.set_time(0, 0.0);
    let near = anim.local_pose_lod(&clips, &[], &skel, AnimationLod::Full, 1);
    assert!((quat_angle_z(near[1].r)).abs() < TOL);
    anim.layer_mut(0).unwrap().controller.set_time(0, 1.0);
    let far_again = anim.local_pose_lod(&clips, &[], &skel, AnimationLod::Quarter, 1);
    assert!(
        (quat_angle_z(far_again[1].r) - FRAC_PI_2).abs() < TOL,
        "after full-rate evaluation the far cache must be refreshed"
    );
}

#[test]
fn restart_playback_rewinds_blend_space_fade_and_drops_outgoing_space() {
    let clips = space_clips();
    let spaces = [space_1d(), space_1d()];
    let mut animator = LayeredAnimator::new(two_joint_skeleton().rest_local);
    let layer = animator.layer_mut(0).unwrap();
    layer.controller.play_space(0, 0.);
    layer.controller.play_space(1, 0.5);
    animator.update(&clips, &spaces, 0.6, &SyncGroups::default());
    animator.layer_mut(0).unwrap().controller.stop_space(0, 1.);
    animator.restart_playback();
    let active = animator.layers()[0].controller.active_spaces();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].space, 1);
    assert_eq!((active[0].phase, active[0].weight), (0., 0.));
    assert!(active[0].sample_weights.is_empty());
    animator.update(&clips, &spaces, 0.25, &SyncGroups::default());
    let space = &animator.layers()[0].controller.active_spaces()[0];
    assert!((space.weight - 0.5).abs() < TOL);
}

#[test]
fn skeleton_lod_blends_branches_and_holds_the_cut_on_return() {
    let skel = std::sync::Arc::new(two_joint_skeleton());
    let clips = [tip_wave_clip()];
    for (rule, distance) in [(BranchLod::Lod1, 20_f32), (BranchLod::Lod2, 50_f32)] {
        let mut animator = LayeredAnimator::new(skel.rest_local.clone());
        animator.play_on(0, 0, 0.);
        animator.layer_mut(0).unwrap().controller.set_time(0, 1.);
        animator.set_skeleton_lod([("Tip".into(), rule)].into());
        let sample = |fraction: f32| {
            let selection = AnimationLodSelection::Distance {
                metres: distance * fraction,
                near: 20.,
                mid: 50.,
            };
            let pose = animator.visual_pose_lod_shared(&clips, &[], &skel, selection, 1);
            (quat_angle_z(pose.local[1].r), pose.has_compact_palette())
        };
        assert!((sample(0.8).0 - FRAC_PI_2).abs() < TOL);
        assert!((sample(0.9).0 - FRAC_PI_2 * 0.5).abs() < TOL);
        assert_eq!(sample(0.99), (0., false));
        assert_eq!(sample(1.01), (0., true));
        assert_eq!(sample(0.99), (0., true));
        let (angle, compact) = sample(0.9);
        assert!(!compact);
        assert!((angle - FRAC_PI_2 * 0.5).abs() < TOL);
        assert!((sample(0.8).0 - FRAC_PI_2).abs() < TOL);
    }
}

#[test]
fn skeleton_lod_collapses_subtrees_and_refreshes_on_switch() {
    let mut skel = two_joint_skeleton();
    skel.names.extend(["Leaf".into(), "Other".into()]);
    skel.parents.extend([1, 0]);
    skel.rest_local.resize(4, LocalTransform::default());
    skel.rest_local[1].t = Vec3::Y;
    skel.rest_local[2].t = Vec3::X;
    skel.inverse_binds = skel
        .model_pose(&skel.rest_local)
        .iter()
        .map(Mat4::inverse)
        .collect();
    let mut clip = tip_wave_clip();
    for joint in [0, 2, 3] {
        clip.channels.push(Channel {
            joint,
            ..clip.channels[0].clone()
        });
    }
    let clips = [clip];
    let mut animator = LayeredAnimator::new(skel.rest_local.clone());
    animator.play_on(0, 0, 0.0);
    animator.layer_mut(0).unwrap().controller.set_time(0, 1.0);
    let rules = [
        ("Root".into(), BranchLod::Lod1),
        ("Tip".into(), BranchLod::Lod2),
        ("Leaf".into(), BranchLod::Lod1),
        ("Missing".into(), BranchLod::Lod1),
    ]
    .into();
    animator.set_skeleton_lod(rules);
    let evaluate = |lod| {
        let pose = animator.visual_pose_lod(&clips, &[], &skel, lod, 0);
        let mut palette = vec![Mat4::ZERO];
        pose.append_skin_matrices(&skel, &mut palette);
        assert_eq!(palette.remove(0), Mat4::ZERO);
        assert_eq!(palette.len(), skel.num_joints());
        (pose.local, palette)
    };
    let (all, full) = evaluate(AnimationLod::Full);
    let (mid, half) = evaluate(AnimationLod::Half);
    assert_eq!(mid[2], skel.rest_local[2]);
    assert_ne!(all[2], mid[2]);
    assert_eq!(half[1], full[1]);
    assert_eq!(half[2], half[1]);
    let (far, quarter) = evaluate(AnimationLod::Quarter);
    assert_eq!(far[1], skel.rest_local[1]);
    assert_ne!(all[1], far[1]);
    assert_eq!(quarter[0], full[0]);
    assert_eq!(quarter[1], full[0]);
    assert_eq!(quarter[2], full[0]);
    assert_eq!(quarter[3], full[3]);
    assert_eq!(evaluate(AnimationLod::Half).1, half);
    assert_eq!(evaluate(AnimationLod::Full).1, full);
    let mut copy = animator.clone();
    copy.local_pose_lod(&clips, &[], &skel, AnimationLod::Quarter, 0);
    copy.set_skeleton_lod(Default::default());
    assert_eq!(
        copy.local_pose_lod(&clips, &[], &skel, AnimationLod::Quarter, 0),
        all
    );
    assert_eq!(evaluate(AnimationLod::Quarter).1, quarter);
}

#[test]
fn skeleton_lod_blend_space_keeps_active_joints_and_morphs() {
    let skel = two_joint_skeleton();
    let mut clips = space_clips();
    for clip in &mut clips {
        clip.channels.extend(tip_wave_clip().channels);
        clip.channels.push(Channel {
            joint: 1,
            target: ChannelTarget::MorphWeights,
            interp: Interpolation::Linear,
            times: vec![0.0, 1.0],
            values: ChannelValues::Weights(vec![vec![0.0], vec![1.0]]),
        });
    }
    let spaces = [space_1d()];
    let mut animator = LayeredAnimator::new(skel.rest_local.clone());
    animator.play_space(0, 0, 0.0);
    animator.update(&clips, &spaces, 0.5, &SyncGroups::default());
    let full = animator.local_pose(&clips, &spaces, &skel);
    animator.set_skeleton_lod([("Tip".into(), BranchLod::Lod1)].into());
    let reduced = animator.local_pose_lod(&clips, &spaces, &skel, AnimationLod::Half, 0);
    assert_ne!(full[1], reduced[1]);
    assert_eq!(reduced[1], skel.rest_local[1]);
    assert_eq!(reduced[0], full[0]);
    assert_eq!(animator.morph_frame(), vec![0.5]);
}

#[test]
fn animation_key_reduction_preserves_sampled_pose_and_step_edges() {
    let mut clip = tip_wave_clip();
    clip.channels[0].times = (0..=10).map(|i| i as f32 * 0.1).collect();
    clip.channels[0].values = ChannelValues::Quat(
        (0..=10)
            .map(|i| Quat::from_rotation_z(FRAC_PI_2 * i as f32 * 0.1))
            .collect(),
    );
    clip.channels.push(Channel {
        joint: 0,
        target: ChannelTarget::Translation,
        interp: Interpolation::Step,
        times: vec![0.0, 0.25, 0.5, 0.75, 1.0],
        values: ChannelValues::Vec3(vec![Vec3::ZERO, Vec3::ZERO, Vec3::X, Vec3::X, Vec3::X]),
    });
    let mut baseline = Vec::new();
    for i in 0..=80 {
        let mut pose = [LocalTransform::default(); 2];
        clip.sample(i as f32 / 80.0, &mut pose);
        baseline.push(pose);
    }
    let removed = clip.reduce_redundant_keys(1e-3);
    assert!(
        removed >= 7,
        "expected constant step and linear quaternion reduction"
    );
    assert_eq!(clip.channels[1].times, vec![0.0, 0.5]);
    for (i, expected) in baseline.iter().enumerate() {
        let mut pose = [LocalTransform::default(); 2];
        clip.sample(i as f32 / 80.0, &mut pose);
        assert!(pose[0].t.abs_diff_eq(expected[0].t, 1e-4), "step at {i}");
        assert!(
            pose[1].r.dot(expected[1].r).abs() > 0.99999,
            "rotation at {i}"
        );
    }
}

#[test]
fn crowd_pose_scoped_parallel_matches_serial() {
    let skeleton = two_joint_skeleton();
    let clips = [tip_wave_clip()];
    let animators: Vec<_> = (0..48)
        .map(|i| {
            let mut anim = LayeredAnimator::new(skeleton.rest_local.clone());
            anim.play_on(0, 0, 0.0);
            anim.layer_mut(0)
                .unwrap()
                .controller
                .set_time(0, i as f32 / 48.0);
            anim
        })
        .collect();
    let serial: Vec<_> = animators
        .iter()
        .map(|a| a.local_pose(&clips, &[], &skeleton))
        .collect();
    let mut parallel: Vec<Option<Vec<LocalTransform>>> = vec![None; animators.len()];
    std::thread::scope(|scope| {
        for (anim_chunk, out_chunk) in animators.chunks(12).zip(parallel.chunks_mut(12)) {
            let clips = &clips;
            let skeleton = &skeleton;
            scope.spawn(move || {
                for (anim, slot) in anim_chunk.iter().zip(out_chunk.iter_mut()) {
                    *slot = Some(anim.local_pose(clips, &[], skeleton));
                }
            });
        }
    });
    for (reference, result) in serial.iter().zip(parallel) {
        let actual = result.unwrap();
        for (a, b) in reference.iter().zip(&actual) {
            assert!(a.t.abs_diff_eq(b.t, TOL));
            assert!(a.r.dot(b.r).abs() > 1.0 - TOL);
        }
    }
}

#[test]
#[ignore = "manual CPU throughput measurement; cargo test -- --ignored --nocapture"]
fn benchmark_crowd_pose_evaluation() {
    let skel = two_joint_skeleton();
    let clips = [tip_wave_clip()];
    let animators: Vec<_> = (0..1024)
        .map(|i| {
            let mut animator = LayeredAnimator::new(skel.rest_local.clone());
            animator.play_on(0, 0, 0.0);
            animator
                .layer_mut(0)
                .unwrap()
                .controller
                .set_time(0, (i % 60) as f32 / 60.0);
            animator
        })
        .collect();
    let then = std::time::Instant::now();
    for _ in 0..60 {
        for animator in &animators {
            let _ = animator.local_pose(&clips, &[], &skel);
        }
    }
    eprintln!(
        "animation: 1024 actors x 60 samples: {:?} (serial)",
        then.elapsed()
    );
}

#[test]
fn animation_key_reduction_preserves_small_step_transitions() {
    let mut clip = tip_wave_clip();
    clip.channels.clear();
    clip.channels.push(Channel {
        joint: 0,
        target: ChannelTarget::Translation,
        interp: Interpolation::Step,
        times: vec![0.0, 0.25, 0.5, 0.75],
        values: ChannelValues::Vec3(vec![
            Vec3::ZERO,
            Vec3::ZERO,
            vec3(0.0001, 0.0, 0.0),
            vec3(0.0001, 0.0, 0.0),
        ]),
    });
    clip.reduce_redundant_keys(1.0);
    assert_eq!(
        clip.channels[0].times,
        vec![0.0, 0.5],
        "STEP transitions cannot disappear due to lossy linear tolerance"
    );
}

#[test]
fn animation_key_reduction_keeps_invalid_channels_untouched() {
    let mut clip = tip_wave_clip();
    clip.channels[0].times = vec![0.0, 0.5, 0.5, 1.0];
    clip.channels[0].values = ChannelValues::Quat(vec![Quat::IDENTITY; 4]);
    let original = clip.channels[0].times.clone();
    assert_eq!(clip.reduce_redundant_keys(0.01), 0);
    assert_eq!(clip.channels[0].times, original);
}

#[test]
fn simple_lod_clip_accepts_default_root_motion_toggle_but_rejects_root_motion_clip() {
    let skeleton = two_joint_skeleton();
    let mut clips = [tip_wave_clip()];
    let mut controller = LayeredAnimator::new(skeleton.rest_local.clone());
    assert!(controller.root_motion);
    controller.play_on(0, 0, 0.0);
    controller
        .layer_mut(0)
        .unwrap()
        .controller
        .set_time(0, 0.25);
    assert_eq!(controller.simple_lod_clip(&clips).unwrap().time, 0.25);
    clips[0].root_motion = true;
    assert!(controller.simple_lod_clip(&clips).is_none());
    clips[0].root_motion = false;
    controller
        .layer_mut(0)
        .unwrap()
        .controller
        .fade_to(0, 0.0, 1.0);
    assert!(controller.simple_lod_clip(&clips).is_none());
}
