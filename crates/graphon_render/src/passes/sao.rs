//! `sao` — SAO (Scalable Ambient Obscurance), порт техники AO_SAO из GShade
//! SSAO.fx. Независимый второй AO поверх GTAO: расчёт по глубине →
//! сепарабельный edge-aware блюр; свет-пасс умножает ambient на
//! min(gtao, sao). Выключен — пассы не идут, sao_tex не пишется
//! (light.wgsl гейтится frame.sao.x).

use crate::stage::{fullscreen_draw, FrameContext, CLEAR_BLACK};

pub fn run(ctx: &mut FrameContext) {
    if !ctx.snapshot.sao.enabled {
        ctx.note_skip("SAO выключен");
        return;
    }
    let stamp = ctx.gpu_stamp();
    ctx.note_pass("sao main".to_string());
    fullscreen_draw(
        ctx.encoder,
        &ctx.resources,
        "sao main",
        &ctx.resources.sao_pipeline,
        ctx.resources.sao_main_group(),
        &ctx.resources.rt.sao_a,
        CLEAR_BLACK,
        stamp,
    );
    ctx.note_pass("sao blur v".to_string());
    let stamp = ctx.gpu_stamp();
    fullscreen_draw(
        ctx.encoder,
        &ctx.resources,
        "sao blur v",
        &ctx.resources.sao_blur_v_pipeline,
        ctx.resources.sao_blur_v_group(),
        &ctx.resources.rt.sao_b,
        CLEAR_BLACK,
        stamp,
    );
    ctx.note_pass("sao blur h".to_string());
    let stamp = ctx.gpu_stamp();
    fullscreen_draw(
        ctx.encoder,
        &ctx.resources,
        "sao blur h",
        &ctx.resources.sao_blur_h_pipeline,
        ctx.resources.sao_blur_h_group(),
        &ctx.resources.rt.sao,
        CLEAR_BLACK,
        stamp,
    );
}

#[cfg(test)]
mod tests {
    /// CPU-порт ядра fs_sao (shaders/sao.wgsl) на синтетической сцене:
    /// пол (плоскость y=−2) + стена перпендикулярно взгляду (z=−4) выше
    /// линии горизонта пола. Пиксель пола у основания стены обязан быть
    /// темнее открытого пола (тапы вверх попадают в стену); открытый —
    /// AO = 1. Глубина аналитическая (без пиксельной сетки): тест
    /// проверяет ФОРМУЛУ, шум квантования глубины против самоокклюзии
    /// плоскостей в рантайме давит bias (как в GShade). Ключ края в альфе
    /// и фейд с дистанцией (blur_h) тест не читает. Правка формулы
    /// в WGSL обязана синхронно ехать сюда (как gtao_replay).
    #[test]
    fn sao_floor_at_wall_is_darker_than_open_floor() {
        const N: u32 = 12;
        const TURNS: f32 = 5.0;
        const RADIUS: f32 = 0.5;
        const BIAS: f32 = 0.05;
        const TAU: f32 = 6.2831853;
        const NEAR: f32 = 0.1;
        const FAR: f32 = 100.0;

        // Конвенции common.wgsl (tan_half=1, aspect=1): луч пикселя,
        // реконструкция и проекция обратно.
        let ray = |uv: [f32; 2]| [uv[0] * 2.0 - 1.0, 1.0 - uv[1] * 2.0, -1.0];
        let linear_depth = |d: f32| NEAR * FAR / (FAR - d * (FAR - NEAR));
        let view_pos = |uv: [f32; 2], d: f32| {
            let r = ray(uv);
            let z = linear_depth(d);
            [r[0] * z, r[1] * z, r[2] * z]
        };
        let project = |p: [f32; 3]| {
            let nz = -p[2];
            [(p[0] / nz) * 0.5 + 0.5, 0.5 - (p[1] / nz) * 0.5]
        };

        // Аналитическая глубина: пол y=−2, стена z=−4 — что ближе.
        // Граница стена/пол: t_floor == t_wall при ray.y = −0.5 → uv.y = 0.75.
        let depth_at = |uv: [f32; 2]| -> f32 {
            let r = ray(uv);
            let t_floor = if r[1] < -1e-6 { -2.0 / r[1] } else { f32::MAX };
            let t_wall = -4.0 / r[2];
            let t = t_floor.min(t_wall);
            // Кодировка: linear_depth(d) = положительная view-дистанция.
            (FAR - NEAR * FAR / t) / (FAR - NEAR)
        };

        let sao = |uv: [f32; 2]| -> f32 {
            let d = depth_at(uv);
            if d >= 0.9999 {
                return 1.0;
            }
            let c = view_pos(uv, d);
            // Нормаль из производных позиции (порт cross(ddy, ddx)).
            let px = 1.0 / 64.0;
            let py = 1.0 / 64.0;
            let sub = |du: [f32; 2]| {
                let u2 = [uv[0] + du[0], uv[1] + du[1]];
                let q = view_pos(u2, depth_at(u2));
                [q[0] - c[0], q[1] - c[1], q[2] - c[2]]
            };
            let nrm = |v: [f32; 3]| {
                let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
                [v[0] / l, v[1] / l, v[2] / l]
            };
            let dx = nrm(sub([px, 0.0]));
            let dy = nrm(sub([0.0, py]));
            // cross(ddy, ddx) — как в шейдере (cross(ddx, ddy) даёт нормаль
            // от камеры в конвенции −Z вперёд).
            let cross = [
                dy[1] * dx[2] - dy[2] * dx[1],
                dy[2] * dx[0] - dy[0] * dx[2],
                dy[0] * dx[1] - dy[1] * dx[0],
            ];
            let n = nrm(cross);

            let spin = 0.37; // фиксированный поворот (детерминизм теста)
            let mut sum = 0.0;
            for i in 0..N {
                let alpha = (i as f32 + 0.5) / N as f32;
                let angle = alpha * (TURNS * TAU) + spin;
                let (s, csn) = angle.sin_cos();
                // Тап на камеро-диске (view XY) радиуса alpha·RADIUS.
                let p = [c[0] + s * alpha * RADIUS, c[1] + csn * alpha * RADIUS, c[2]];
                let uv2 = project(p);
                let q = view_pos(uv2, depth_at(uv2));
                let v = [q[0] - c[0], q[1] - c[1], q[2] - c[2]];
                let vv = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).max(1e-8);
                let vn = v[0] * n[0] + v[1] * n[1] + v[2] * n[2];
                let f = (1.0 - vv / (RADIUS * RADIUS)).max(0.0);
                sum += f * (vn * vv.sqrt().recip() - BIAS).max(0.0);
            }
            let a = (1.0 - (sum * (3.0 / N as f32)).sqrt())
                .clamp(0.0, 1.0)
                .powf(2.0);
            let a = (a.powf(0.2) + 1.2 * a * a * a * a) / 2.2;
            (1.0 + (a - 1.0) * 2.5).clamp(0.0, 1.0)
        };

        // Первый пиксель пола за границей (uv.y = 49.5/64 > 0.75) — у
        // основания стены; открытый пол — у нижнего края экрана.
        let occluded = sao([0.5, 49.5 / 64.0]);
        let open = sao([0.5, 0.95]);
        assert!(
            open > 0.99,
            "открытый пол должен быть без AO (ao={open:.4})"
        );
        assert!(
            occluded < open - 0.05,
            "пол у основания стены темнее открытого (у стены {occluded:.4}, открытый {open:.4})"
        );
    }
}
