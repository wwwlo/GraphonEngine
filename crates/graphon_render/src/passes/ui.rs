//! `ui_overlay` — игровой UI (Этап 1, docs/ui.md).
//!
//! Рисует кадр из `snapshot.ui` ([`graphon_ui::RenderFrame`]): вершины (px)
//! конвертируются в NDC и вместе с индексами записываются в prepare через
//! `FrameUploads`; пасс применяет дельты атласа через queue.write_texture и
//! рисует batches со scissor. Premultiplied-бленд пайплайна; очистка таргета —
//! LoadOp::Clear(TRANSPARENT) при отрисовке (урок «призрака интерфейса»:
//! рантайм перерисовывает содержимое с нуля, персистентность не переносить).
//! Таргет персистентный и переживает замену мира: когда UI исчезает (сцена
//! без документа, пустой кадр), однократный clear по флагу
//! `FrameResources::ui_overlay_content` гасит прошлый контент — иначе блит
//! сэмплил бы протухшее меню поверх сцен без UI.
//!
//! shortcut: VB/IB фиксированной ёмкости (UI_VERT_CAP/UI_IDX_CAP) — превышение
//! режет кадр с WARN в лог; апгрейд — растущие буферы в prepare и передача
//! актуальных handles в пасс через interior-mutability FrameResources. Потолок
//! 8192 квадов кадра — до волны текстовых списков не достижим.

use crate::stage::FrameContext;

/// Ёмкость вершинного/индексного буферов UI (см. frame_init).
pub const UI_VERT_CAP: usize = 65536;
pub const UI_IDX_CAP: usize = 131072;

/// Сторона текстуры UI-атласа, px. Равна `graphon_ui::UiRuntime::ATLAS_SIZE`
/// (ядро аллоцирует слоты под эти габариты) — менять только в паре.
pub const ATLAS_TEX_SIZE: u32 = 2048;

/// Решение пасса по кадру UI и состоянию таргета (вынесено для тестов).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UiOverlayAction {
    /// Рисовать кадр (run_into сам очистит таргет Clear'ом).
    Draw,
    /// UI исчез, но таргет хранит прошлый контент — однократный clear.
    ClearStale,
    /// Ничего не делать (причина — для отчёта «Конвейер»).
    Skip(&'static str),
}

/// Выбор действия: без UI-документа и при опустевшем кадре протухший
/// таргет гасится однократно (флаг `stale` = ui_overlay_content); кадр без
/// изменений таргет не трогает — он хранит валидный прошлый кадр.
fn overlay_action(ui: Option<&graphon_ui::RenderFrame>, stale: bool) -> UiOverlayAction {
    let Some(frame) = ui else {
        return if stale {
            UiOverlayAction::ClearStale
        } else {
            UiOverlayAction::Skip("нет UI-документа")
        };
    };
    if !frame.changed && !frame.has_glass {
        // Этап 4.11: кадр не менялся — без upload и Clear (таргет хранит
        // прошлый кадр; мутации/анимации ставят changed сами).
        return UiOverlayAction::Skip("UI без изменений");
    }
    if frame.verts.is_empty() || frame.batches.is_empty() {
        // Документ есть, но рисовать нечего (всё скрыто): тот же призрак,
        // что и сцена без UI, — гасим протухший контент.
        return if stale {
            UiOverlayAction::ClearStale
        } else {
            UiOverlayAction::Skip("UI пуст")
        };
    }
    UiOverlayAction::Draw
}

/// Упаковка VB для prepare-фазы, где живой кадр имеет доступ к FrameUploads.
/// Индексы уже лежат в RenderFrame как u32 и копируются вызывающим без scratch.
pub(crate) fn prepare_vertices(
    ui: Option<&graphon_ui::RenderFrame>,
    stale: bool,
    target_size: (u32, u32),
) -> Option<Vec<f32>> {
    if overlay_action(ui, stale) != UiOverlayAction::Draw {
        return None;
    }
    let frame = ui.expect("Draw только с кадром UI");
    if frame.verts.len() > UI_VERT_CAP || frame.indices.len() > UI_IDX_CAP {
        return None;
    }

    // px → NDC (y вниз → вверх), 14 f32 на вершину (stride 56,
    // см. frame_init: pos2/uv2/color4/extra2). Origin — рект видимой
    // области между панелями редактора.
    let (w, h) = (target_size.0 as f32, target_size.1 as f32);
    let (ox, oy) = (frame.origin[0], frame.origin[1]);
    let mut verts = vec![0.0f32; frame.verts.len() * 14];
    for (i, v) in frame.verts.iter().enumerate() {
        let o = i * 14;
        verts[o] = ((v.pos[0] + ox) / w) * 2.0 - 1.0;
        verts[o + 1] = 1.0 - ((v.pos[1] + oy) / h) * 2.0;
        verts[o + 2] = v.uv[0];
        verts[o + 3] = v.uv[1];
        verts[o + 4..o + 8].copy_from_slice(&v.color);
        verts[o + 8] = v.extra[0];
        verts[o + 9] = v.extra[1];
        verts[o + 10..o + 14].copy_from_slice(&v.effect);
    }
    Some(verts)
}

/// Экранный UI: печать мега-документа в ui_overlay полного размера.
pub fn run(ctx: &mut FrameContext) {
    match overlay_action(ctx.snapshot.ui.as_ref(), ctx.resources.ui_overlay_content) {
        UiOverlayAction::Skip(reason) => ctx.note_skip(reason),
        UiOverlayAction::ClearStale => {
            let stamp = ctx.gpu_stamp("ui overlay clear");
            let target = ctx.resources.rt.ui_overlay.clone();
            let pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ui overlay clear"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: stamp,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            drop(pass);
            ctx.side_effects.ui_overlay_content = Some(false);
        }
        UiOverlayAction::Draw => {
            let frame = ctx.snapshot.ui.as_ref().expect("Draw только с кадром UI");
            let (w, h) = (
                ctx.resources.rt.full_size.0 as f32,
                ctx.resources.rt.full_size.1 as f32,
            );
            let vb = ctx.resources.ui_vertex_buffer.clone();
            let ib = ctx.resources.ui_index_buffer.clone();
            if run_into(
                ctx,
                &ctx.resources.rt.ui_overlay.clone(),
                w,
                h,
                frame,
                "ui overlay",
                &vb,
                &ib,
            ) {
                ctx.side_effects.ui_overlay_content = Some(true);
            }
        }
    }
}

/// Общая печать кадра UI в заданный таргет: дельты атласа, VB/IB (px → NDC
/// по размеру таргета), батчи со scissor, Clear(TRANSPARENT) (урок
/// «призрака интерфейса»: рантайм перерисывает содержимое с нуля).
/// Возвращает true, если render-pass реально закодирован (кадр не пуст и
/// влез в буферы) — по нему run взводит флаг ui_overlay_content.
fn run_into(
    ctx: &mut FrameContext,
    target: &wgpu::TextureView,
    w: f32,
    h: f32,
    frame: &graphon_ui::RenderFrame,
    label: &'static str,
    vertex_buffer: &wgpu::Buffer,
    index_buffer: &wgpu::Buffer,
) -> bool {
    if frame.verts.is_empty() || frame.batches.is_empty() {
        ctx.note_skip("UI пуст");
        return false;
    }
    if frame.verts.len() > UI_VERT_CAP || frame.indices.len() > UI_IDX_CAP {
        ctx.note_skip("UI превысил ёмкость буферов");
        log::warn!(
            "{label}: кадр не влез ({} verts / {} idx, cap {}/{})",
            frame.verts.len(),
            frame.indices.len(),
            UI_VERT_CAP,
            UI_IDX_CAP
        );
        return false;
    }
    let stamp = ctx.gpu_stamp(label);

    // Дельты атласа: глифы/спрайты, растеризованные рантаймом с прошлого
    // применения. write_texture — очередная запись, к render-pass'у не
    // относится.
    for d in &frame.deltas {
        ctx.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &ctx.resources.ui_atlas_tex,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: d.rect[0],
                    y: d.rect[1],
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            &d.rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(d.rect[2] * 4),
                rows_per_image: Some(d.rect[3]),
            },
            wgpu::Extent3d {
                width: d.rect[2],
                height: d.rect[3],
                depth_or_array_layers: 1,
            },
        );
    }

    // VB/IB уже записаны в prepare через FrameUploads: upload CB предшествует
    // scene CB в том же submit, поэтому здесь остаётся только отрисовка.
    let (ox, oy) = (frame.origin[0], frame.origin[1]);
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            },
            depth_slice: None,
        })],
        depth_stencil_attachment: None,
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(&ctx.resources.ui_pipeline);
    pass.set_bind_group(0, &ctx.resources.ui_group, &[]);
    pass.set_vertex_buffer(0, vertex_buffer.slice(..));
    pass.set_index_buffer(index_buffer.slice(..), wgpu::IndexFormat::Uint32);
    let (tw, th) = (w as u32, h as u32);
    // Scissor в координатах таргета: локальный рект + оффсет. Отрицательные
    // (вышел за левый/верхний край дырки) зажимаются в 0 вместе с шириной —
    // валидация wgpu требует scissor внутри таргета.
    for b in &frame.batches {
        let (sx, sy, sw, sh) = match b.scissor {
            Some(s) => (
                (s[0] as f32 + ox) as u32,
                (s[1] as f32 + oy) as u32,
                s[2].max(1),
                s[3].max(1),
            ),
            None => (
                ox as u32,
                oy as u32,
                tw - ox.min(0.0) as u32,
                th - oy.min(0.0) as u32,
            ),
        };
        let sx = sx.min(tw - 1);
        let sy = sy.min(th - 1);
        let sw = sw.min(tw - sx).max(1);
        let sh = sh.min(th - sy).max(1);
        pass.set_scissor_rect(sx, sy, sw, sh);
        pass.draw_indexed(b.start..b.start + b.count, 0, 0..1);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::{overlay_action, prepare_vertices, UiOverlayAction};

    fn frame(changed: bool, empty: bool) -> graphon_ui::RenderFrame {
        let mut f = graphon_ui::RenderFrame {
            changed,
            ..Default::default()
        };
        if !empty {
            f.verts.push(graphon_ui::UiVertex {
                pos: [0.0, 0.0],
                uv: [0.0, 0.0],
                color: [1.0; 4],
                extra: [0.0; 2],
                effect: [0.0; 4],
            });
            f.indices.push(0);
            f.batches.push(graphon_ui::RenderBatch {
                start: 0,
                count: 3,
                scissor: None,
            });
        }
        f
    }

    /// Сцена без UI после сцены с UI: протухший таргет гасится однократно.
    #[test]
    fn no_document_clears_stale_target() {
        assert_eq!(overlay_action(None, true), UiOverlayAction::ClearStale);
        assert_eq!(
            overlay_action(None, false),
            UiOverlayAction::Skip("нет UI-документа")
        );
    }

    /// Кадр без изменений таргет не трогает — он хранит валидный контент.
    #[test]
    fn unchanged_frame_keeps_target() {
        let f = frame(false, false);
        assert_eq!(
            overlay_action(Some(&f), true),
            UiOverlayAction::Skip("UI без изменений")
        );
    }

    /// Документ опустел (всё скрыто) — тот же призрак, что у сцены без UI.
    #[test]
    fn empty_frame_clears_stale_target() {
        let f = frame(true, true);
        assert_eq!(overlay_action(Some(&f), true), UiOverlayAction::ClearStale);
        assert_eq!(
            overlay_action(Some(&f), false),
            UiOverlayAction::Skip("UI пуст")
        );
    }

    /// Даже неизменённое стекло требует обновления размытой 3D-сцены.
    #[test]
    fn glass_frame_draws_every_render_frame() {
        let mut f = frame(false, false);
        f.has_glass = true;
        assert_eq!(overlay_action(Some(&f), true), UiOverlayAction::Draw);
        assert_eq!(overlay_action(Some(&f), false), UiOverlayAction::Draw);
    }

    /// Непустой изменённый кадр — отрисовка (Clear внутри run_into).
    #[test]
    fn drawn_frame() {
        let f = frame(true, false);
        assert_eq!(overlay_action(Some(&f), false), UiOverlayAction::Draw);
        assert_eq!(overlay_action(Some(&f), true), UiOverlayAction::Draw);
    }

    /// Prepare упаковывает только изменённый валидный кадр; неизменный UI
    /// продолжает использовать persistent target без повторной записи VB.
    #[test]
    fn prepare_packs_only_changed_valid_frame() {
        let mut f = frame(true, false);
        f.origin = [10.0, 20.0];
        f.verts[0].pos = [90.0, 30.0];
        let verts = prepare_vertices(Some(&f), false, (200, 100)).expect("VB upload");
        assert_eq!(verts.len(), 14);
        assert_eq!(&verts[..4], &[0.0, 0.0, 0.0, 0.0]);
        f.changed = false;
        assert!(prepare_vertices(Some(&f), false, (200, 100)).is_none());
        f.changed = true;
        f.verts = (0..=super::UI_VERT_CAP)
            .map(|_| graphon_ui::UiVertex {
                pos: [0.0, 0.0],
                uv: [0.0, 0.0],
                color: [1.0; 4],
                extra: [0.0; 2],
                effect: [0.0; 4],
            })
            .collect();
        assert!(prepare_vertices(Some(&f), false, (200, 100)).is_none());
    }
}
