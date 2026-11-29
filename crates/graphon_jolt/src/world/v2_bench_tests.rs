//! Регресс-гейт бенчмарков и sanity инструментации (В2-12).
//!
//! Гейт: короткие прогоны трёх сцен (1 поток) против host-записи
//! `benches/baseline.json` (медиана серий, допуск +30%). Записи для
//! машины нет — создаём (если каталог записываем) и пропускаем: абсолютный
//! гейт гарантирует «не хуже собственной истории машины», кросс-машинные
//! инварианты — относительные тесты (MT vs single) в v2_mt_tests.

use std::path::Path;

use glam::{Quat, Vec3};

use crate::baseline;
use crate::scenes;
use crate::PhysicsSystem;
use crate::StepStats;

const DT: f32 = 1.0 / 60.0;

fn baseline_path() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("benches/baseline.json")
}

fn entry(scene: &str, median_ms: f64) -> baseline::BaselineEntry {
    baseline::BaselineEntry {
        host: baseline::host_name(),
        commit: baseline::git_commit(),
        date: baseline::today(),
        scene: scene.to_string(),
        threads: 1,
        // p95 короткого прогона не замеряем — кладём медиану (гейт
        // сравнивает только медианы).
        median_ms,
        p95_ms: median_ms,
        method: "gate".to_string(),
    }
}

/// Короткий замер для гейта: прогрев + серии, МИНИМУМ среднего шага
/// серии (устойчив к CPU-контеншну от параллельных тестов harness'а —
/// нагрузка только замедляет прогоны, минимум выживает; медиана гейтила
/// бы от шума).
fn quick_min(mut tick: impl FnMut(), warmup: usize, measure: usize, series: usize) -> f64 {
    for _ in 0..warmup {
        tick();
    }
    let mut best = f64::INFINITY;
    for _ in 0..series {
        let t0 = std::time::Instant::now();
        for _ in 0..measure {
            tick();
        }
        best = best.min(t0.elapsed().as_secs_f64() / measure as f64 * 1000.0);
    }
    best
}

fn measure_all() -> Vec<baseline::BaselineEntry> {
    // Окно замера — как у bench-раннера: прогрев 60 шагов, замер
    // осевшего участка (раннее окно активной фазы системно дороже
    // оседшего — сравнение «раннее против оседшего» давало ложный
    // регресс +40%).
    let mut out = Vec::new();
    let mut stack = scenes::box_stack(8, 7);
    out.push(entry(
        "box_stack",
        quick_min(
            || {
                stack.step(DT);
            },
            60,
            60,
            2,
        ),
    ));
    let mut rag = scenes::ragdoll_row(4);
    out.push(entry(
        "ragdoll_row",
        quick_min(
            || {
                rag.step(DT);
            },
            60,
            60,
            2,
        ),
    ));
    let mut track = scenes::parkour_track();
    let mut pos = track.character_start;
    let mut step = 0usize;
    out.push(entry(
        "parkour",
        quick_min(
            || {
                let (d, _) = track.drive(pos, step);
                pos += d;
                step += 1;
                track.sys.step(DT);
            },
            60,
            60,
            2,
        ),
    ));
    out
}

/// Абсолютный регресс-гейт против базлайна этой машины (см. заголовок).
#[test]
fn perf_regression_gate() {
    let measured = measure_all();
    let path = baseline_path();
    let mut entries = baseline::load(&path).unwrap_or_default();
    let missing: Vec<baseline::BaselineEntry> = measured
        .iter()
        .filter(|m| {
            !entries
                .iter()
                .any(|b| b.scene == m.scene && b.threads == m.threads && b.host == m.host)
        })
        .cloned()
        .collect();
    if !missing.is_empty() {
        for m in missing {
            baseline::upsert(&mut entries, m);
        }
        match baseline::store(&path, &entries) {
            Ok(()) => eprintln!(
                "гейт: записей для host `{}` не было — созданы, пропуск",
                baseline::host_name()
            ),
            Err(e) => eprintln!("гейт: записей нет, записать не вышло ({e}) — пропуск"),
        }
        return;
    }
    let bad = baseline::violations(&entries, &measured, 0.30);
    assert!(
        bad.is_empty(),
        "регресс производительности (допуск +30%):\n  {}",
        bad.join("\n  ")
    );
}

/// `state_hash` двух независимых прогонов сцены совпадает бит-в-бит.
#[test]
fn state_hash_matches_across_runs() {
    let run = || {
        let mut sys = scenes::box_stack(6, 5);
        for _ in 0..90 {
            sys.step(DT);
        }
        sys.state_hash()
    };
    assert_eq!(run(), run(), "одна сцена, один бинарник — один хэш");
}

/// `step_profile`: сумма фаз не превышает total, счётчики положительны
/// в живой сцене.
#[test]
fn step_profile_phases_and_counts() {
    let mut sys = scenes::box_stack(8, 7);
    for _ in 0..10 {
        sys.step(DT);
    }
    let mut total = StepStats::default();
    for _ in 0..30 {
        let s = sys.step_profile(DT);
        total.add_assign(&s);
        assert!(
            s.phase_sum_us() <= s.total_us + 1.0,
            "сумма фаз ({}) ≤ total ({})",
            s.phase_sum_us(),
            s.total_us
        );
    }
    total.scale(1.0 / 30.0);
    assert!(total.manifolds > 0, "стопка даёт manifold'ы");
    assert!(total.contact_points > 0, "стопка даёт контактные точки");
    assert!(total.islands > 0);
    assert!(total.active_bodies > 0);
    assert!(!total.frozen, "оседающая стопка не frozen");
}

/// Sanity сцен: без NaN, стопка стоит, рэгдоллы оседают, персонаж
/// проходит трек на опоре.
#[test]
fn bench_scenes_are_sane() {
    let mut stack = scenes::box_stack(8, 7);
    for _ in 0..600 {
        stack.step(DT);
    }
    for i in 0..stack.body_count() as u32 {
        let b = stack.body(crate::BodyId(i)).expect("тело");
        assert!(b.position.is_finite(), "поза конечна (тело {i})");
        assert!(
            b.position.y > -1.0 && b.position.y < 12.0,
            "ящик мира не покидает: y={}",
            b.position.y
        );
    }

    let mut rag = scenes::ragdoll_row(4);
    for _ in 0..600 {
        rag.step(DT);
    }
    for i in 0..rag.body_count() as u32 {
        let b = rag.body(crate::BodyId(i)).expect("тело");
        assert!(b.position.is_finite(), "поза рэгдолла конечна (тело {i})");
        assert!(
            b.position.y > -1.0 && b.position.y < 12.0,
            "капсула мира не покидает: тело {i} (uid {}) y={}",
            b.user_id,
            b.position.y
        );
    }

    let mut track = scenes::parkour_track();
    let mut pos = track.character_start;
    let mut grounded_steps = 0usize;
    for step in 0..scenes::ParkourTrack::TOTAL_STEPS {
        let (d, grounded) = track.drive(pos, step);
        pos += d;
        track.sys.step(DT);
        if grounded {
            grounded_steps += 1;
        }
    }
    assert!(pos.is_finite(), "поза капсулы конечна");
    assert!(
        grounded_steps as f32 > scenes::ParkourTrack::TOTAL_STEPS as f32 * 0.6,
        "персонаж едет по опоре большую часть трека: {grounded_steps}"
    );
}

/// Относительный угол twist-канала revolute-джойнта (та же формула, что
/// в солвере): θ = 2·atan2(axis·(q_rel·q0⁻¹).xyz, (q_rel·q0⁻¹).w).
fn revolute_theta(sys: &PhysicsSystem, joint: usize) -> f32 {
    let j = &sys.joints()[joint];
    let a = sys.body(crate::BodyId(j.body_a)).unwrap();
    let b = sys.body(crate::BodyId(j.body_b)).unwrap();
    let q_delta = (a.rotation.inverse() * b.rotation) * j.q0.inverse();
    let axis = (a.rotation * j.axis_a).normalize_or_zero();
    let twist = axis.dot(Vec3::new(q_delta.x, q_delta.y, q_delta.z));
    2.0 * twist.atan2(q_delta.w)
}

/// Лимит revolute держит маятник: «плечо»-капсула вдоль X, шарнир —
/// ось Z, гравитация крутит её вниз (вращение ВОКРУГ оси шарнира = θ),
/// угол упирается в НИЖНЮЮ границу (−0.3) и держится в допуске.
/// Регрессия: инвертированный знак лимитного импульса молчал при
/// быстром перелёте, а после перегиба разгонял относительное вращение
/// до NaN за ~50 шагов (В2-12). Прежняя сцена висела в покое прямо под
/// якорем — гравитационного момента не было, лимит не задействовался
/// и тест проходил мимо (выявлено при добавлении swing-twist).
#[test]
fn revolute_limits_hold_pendulum() {
    use crate::body::{BodySettings, MotionType};
    use crate::shapes::Shape;
    use crate::solver::JointKind;
    let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
    let anchor = sys.add_body(BodySettings {
        position: Vec3::new(0.0, 3.0, 0.0),
        rotation: Quat::IDENTITY,
        shape: Shape::Box {
            half: Vec3::new(0.5, 0.1, 0.5),
        },
        motion_type: MotionType::Static,
        friction: 0.5,
        restitution: 0.0,
        mass_override: None,
        user_id: 1,
        collision_layer: 0,
        layer_mask: 0xFFFF,
        is_sensor: false,
    });
    // Капсула-плечо вдоль X (ось Y повёрнута на 90° вокруг Z), спан
    // x 0.35..0.95 — сустав на торце у якоря, гравитация даёт момент.
    let bob = sys.add_body(BodySettings {
        position: Vec3::new(0.65, 3.0, 0.0),
        rotation: Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
        shape: Shape::Capsule {
            half_height: 0.3,
            radius: 0.1,
        },
        motion_type: MotionType::Dynamic,
        friction: 0.5,
        restitution: 0.0,
        mass_override: Some(1.0),
        user_id: 2,
        collision_layer: 0,
        layer_mask: 0xFFFF,
        is_sensor: false,
    });
    assert!(sys.add_joint(
        anchor,
        bob,
        JointKind::Revolute,
        Vec3::new(0.35, 0.0, 0.0),
        // Мировой (−0.3, 0, 0) в локале повёрнутой капсулы — (0, 0.3, 0).
        Vec3::new(0.0, 0.3, 0.0),
        Vec3::Z,
        Some((-0.3, 0.3)),
        None,
    ));
    let mut max_theta = 0.0f32;
    for _ in 0..400 {
        sys.step(DT);
        let t = revolute_theta(&sys, 0);
        assert!(t.is_finite(), "угол конечен: {t}");
        max_theta = max_theta.max(t.abs());
        let b = sys.body(bob).unwrap();
        assert!(
            b.linear_velocity.is_finite() && b.angular_velocity.is_finite(),
            "скорости конечны"
        );
    }
    assert!(
        max_theta < 0.38,
        "лимит держит маятник: |θ|max={max_theta} против границы 0.3"
    );
    assert!(
        revolute_theta(&sys, 0) < -0.1,
        "покой у нижней границы: {}",
        revolute_theta(&sys, 0)
    );
}

/// Прямое репро взрыва: стоящая связка капсул с revolute-лимитами на
/// локтях/коленях (модель рэгдолла). Старый знак канала давал NaN на
/// ~50 шаге; корректный — оседает с конечными, ограниченными скоростями.
#[test]
fn revolute_limits_ragdoll_chain_is_stable() {
    use crate::body::{BodySettings, MotionType};
    use crate::shapes::Shape;
    use crate::solver::JointKind;
    let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
    let cap = |sys: &mut PhysicsSystem, r: f32, hh: f32, pos: Vec3, uid: u64| {
        sys.add_body(BodySettings {
            position: pos,
            rotation: Quat::IDENTITY,
            shape: Shape::Capsule {
                half_height: hh,
                radius: r,
            },
            motion_type: MotionType::Dynamic,
            friction: 0.6,
            restitution: 0.0,
            mass_override: Some(1.0),
            user_id: uid,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        })
    };
    let jn = |sys: &mut PhysicsSystem, a: crate::BodyId, b: crate::BodyId, at: Vec3, lim| {
        let pa = sys.body(a).unwrap().position;
        let pb = sys.body(b).unwrap().position;
        assert!(sys.add_joint(
            a,
            b,
            JointKind::Revolute,
            at - pa,
            at - pb,
            Vec3::Z,
            lim,
            None
        ));
    };
    let torso = cap(&mut sys, 0.16, 0.33, Vec3::new(0.0, 3.0, 0.0), 10);
    let head = cap(&mut sys, 0.12, 0.02, Vec3::new(0.0, 3.63, 0.0), 11);
    // Фикс к статичному якорю вместо пола: контактов нет — дребезг
    // капсул о пол (вторая хрупкость ядра) не маскирует поведение канала.
    let anchor = sys.add_body(BodySettings {
        position: Vec3::new(0.0, 3.9, 0.0),
        rotation: Quat::IDENTITY,
        shape: Shape::Box {
            half: Vec3::new(0.3, 0.05, 0.3),
        },
        motion_type: MotionType::Static,
        friction: 0.5,
        restitution: 0.0,
        mass_override: None,
        user_id: 9,
        collision_layer: 0,
        layer_mask: 0xFFFF,
        is_sensor: false,
    });
    assert!(sys.add_joint(
        anchor,
        torso,
        JointKind::Fixed,
        Vec3::new(0.0, -0.05, 0.0),
        Vec3::new(0.0, 0.87, 0.0),
        Vec3::Z,
        None,
        None,
    ));
    jn(&mut sys, torso, head, Vec3::new(0.0, 3.54, 0.0), None);
    for sx in [-1.0f32, 1.0] {
        let arm = cap(&mut sys, 0.05, 0.13, Vec3::new(sx * 0.21, 3.19, 0.0), 12);
        let fore = cap(&mut sys, 0.045, 0.14, Vec3::new(sx * 0.21, 2.92, 0.0), 13);
        let thigh = cap(&mut sys, 0.07, 0.17, Vec3::new(sx * 0.23, 2.55, 0.0), 14);
        let shin = cap(&mut sys, 0.055, 0.16, Vec3::new(sx * 0.23, 2.22, 0.0), 15);
        // Локти/колени С лимитами — именно эта конфигурация взрывалась.
        jn(&mut sys, torso, arm, Vec3::new(sx * 0.16, 3.32, 0.0), None);
        jn(
            &mut sys,
            arm,
            fore,
            Vec3::new(sx * 0.21, 3.06, 0.0),
            Some((-2.4, 0.1)),
        );
        jn(
            &mut sys,
            torso,
            thigh,
            Vec3::new(sx * 0.16, 2.72, 0.0),
            None,
        );
        jn(
            &mut sys,
            thigh,
            shin,
            Vec3::new(sx * 0.23, 2.38, 0.0),
            Some((-2.2, 0.1)),
        );
    }
    // Незатухающий свободный twist (у revolute без мотора внутри
    // диапазона нет сопротивления, демпфирования нет) слашиваться может
    // сколь угодно долго — инвариант стабильности ОТСУТСТВИЕ ВЗРЫВНОГО
    // РОСТА: каждое 60-шаговое окно не выше удвоенного максимума всех
    // предыдущих окон плюс допуск. Старый знак канала давал ~1e18 уже
    // к шагу 50; корректный — ограниченные пики без роста.
    let mut prev_max = 0.0f32;
    let mut window = 0.0f32;
    let mut peak = 0.0f32;
    for step in 0..600 {
        sys.step(DT);
        for i in 0..sys.body_count() as u32 {
            let b = sys.body(crate::BodyId(i)).unwrap();
            assert!(b.position.is_finite(), "поза конечна (тело {i})");
            assert!(
                b.position.y > 1.5 && b.position.y < 4.5,
                "тело мира не покидает: y={}",
                b.position.y
            );
            assert!(b.linear_velocity.is_finite() && b.angular_velocity.is_finite());
            let s = b.linear_velocity.length().max(b.angular_velocity.length());
            peak = peak.max(s);
            window = window.max(s);
        }
        if step % 60 == 59 {
            // Первые 240 шагов — переходный процесс (падение из позы
            // сборки): там рост пика законен. Дальше — только
            // затухание/слашивание; взрывной рост (старый знак: ~1e18
            // к шагу 50) ловит и абсолютный порог peak < 100 выше.
            if step >= 240 {
                assert!(
                    window <= prev_max * 2.0 + 5.0,
                    "взрывного роста нет: окно {} прежде {}",
                    window,
                    prev_max
                );
            }
            prev_max = prev_max.max(window);
            window = 0.0;
        }
    }
    assert!(
        peak < 100.0,
        "пики скоростей ограничены: {peak} (взрыв ~1e18)"
    );
}
