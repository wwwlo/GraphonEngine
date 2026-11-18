//! `ui_overlay` — игровой UI (Этап 1, docs/ui.md).
//!
//! Рисует кадр из `snapshot.ui` ([`graphon_ui::RenderFrame`]): дельты атласа
//! уходят в `ui overlay`-текстуру через queue.write_texture, вершины/индексы
//! (px) конвертируются в NDC и пишутся в динамические буферы, batches
//! рисуются со scissor. Premultiplied-бленд пайплайна; очистка таргета —
//! LoadOp::Clear(TRANSPARENT) каждый кадр (урок «призрака интерфейса»:
//! рантайм перерисывает содержимое с нуля, персистентность не переносить).
//!
//! shortcut: VB/IB фиксированной ёмкости (UI_VERT_CAP/UI_IDX_CAP) — превышение
//! режет кадр с WARN в лог; апгрейд — растущие буферы по образу частиц.

use crate::stage::FrameContext;

/// Ёмкость вершинного/индексного буферов UI (см. frame_init).
pub const UI_VERT_CAP: usize = 65536;
pub const UI_IDX_CAP: usize = 131072;

/// Сторона текстуры UI-атласа, px. Равна `graphon_ui::UiRuntime::ATLAS_SIZE`
/// (ядро аллоцирует слоты под эти габариты) — менять только в паре.
pub const ATLAS_TEX_SIZE: u32 = 2048;

/// Текстура мирового канваса (Этап 4.10), px. Фиксированная (вне ресайз-
/// цепочки свопчейна) — viewport его рантайма (app: UI_WORLD_SIZE — те же
/// значения, менять только в паре).
pub const UI_WORLD_TEX_WIDTH: u32 = 2048;
pub const UI_WORLD_TEX_HEIGHT: u32 = 1024;

/// Экранный UI: печать мега-документа в ui_overlay полного размера.
pub fn run(ctx: &mut FrameContext) {
    let Some(frame) = ctx.snapshot.ui.as_ref() else {
        ctx.note_skip("нет UI-документа");
        return;
    };
    if !frame.changed {
        // Этап 4.11: кадр не менялся — без upload и Clear (таргет хранит
        // прошлый кадр; мутации/анимации ставят changed сами).
        ctx.note_skip("UI без изменений");
        return;
    }
    let (w, h) = (
        ctx.resources.rt.full_size.0 as f32,
        ctx.resources.rt.full_size.1 as f32,
    );
    let vb = ctx.resources.ui_vertex_buffer.clone();
    let ib = ctx.resources.ui_index_buffer.clone();
    run_into(
        ctx,
        &ctx.resources.rt.ui_overlay.clone(),
        w,
        h,
        frame,
        "ui overlay",
        &vb,
        &ib,
    );
}

/// Бейк мировых канвасов (Этап 4.10, волна 4.15 — несколько): тот же
/// кадр каждого в ЕГО ui_world-текстуру фиксированного размера. Квад-пасс
/// (ui_world_quad) сэмплит текстуры целиком. VB/IB — отдельные от
/// экранного UI и ПО КАНВАСУ (write_buffer между draw'ами одного энкодера
/// виден только после сабмита — соседние канвасы обязаны иметь свои
/// буферы; ровно поэтому бейк и экранный пасс разведены из 4.10).
pub fn run_world(ctx: &mut FrameContext) {
    if ctx.snapshot.ui_world.is_empty() {
        ctx.note_skip("нет мирового канваса");
        return;
    }
    let mut baked = 0usize;
    for (i, world) in ctx.snapshot.ui_world.iter().enumerate() {
        if !world.frame.changed {
            continue; // Этап 4.11: кадр не менялся — без upload и Clear
        }
        let Some(view) = ctx.resources.rt.ui_world.get(i).cloned() else {
            continue; // ensure_ui_world догонит текстуру следующим кадром
        };
        let (Some(vb), Some(ib)) = (
            ctx.resources.ui_world_vertex_buffer.get(i).cloned(),
            ctx.resources.ui_world_index_buffer.get(i).cloned(),
        ) else {
            continue;
        };
        run_into(
            ctx,
            &view,
            UI_WORLD_TEX_WIDTH as f32,
            UI_WORLD_TEX_HEIGHT as f32,
            &world.frame,
            "ui world bake",
            &vb,
            &ib,
        );
        baked += 1;
    }
    if baked == 0 {
        ctx.note_skip("мировой UI без изменений");
    }
}

/// Общая печать кадра UI в заданный таргет: дельты атласа, VB/IB (px → NDC
/// по размеру таргета), батчи со scissor, Clear(TRANSPARENT) (урок
/// «призрака интерфейса»: рантайм перерисывает содержимое с нуля).
fn run_into(
    ctx: &mut FrameContext,
    target: &wgpu::TextureView,
    w: f32,
    h: f32,
    frame: &graphon_ui::RenderFrame,
    label: &'static str,
    vertex_buffer: &wgpu::Buffer,
    index_buffer: &wgpu::Buffer,
) {
    if frame.verts.is_empty() || frame.batches.is_empty() {
        ctx.note_skip("UI пуст");
        return;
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
        return;
    }
    ctx.note_pass(label);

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

    // px → NDC (y вниз → вверх) и упаковка в буферы. Размер таргета —
    // аргумент (экранный UI — полный размер вне render scale; мировой —
    // фиксированный UI_WORLD_TEX_*).
    let mut verts = vec![0.0f32; frame.verts.len() * 8];
    for (i, v) in frame.verts.iter().enumerate() {
        let o = i * 8;
        verts[o] = (v.pos[0] / w) * 2.0 - 1.0;
        verts[o + 1] = 1.0 - (v.pos[1] / h) * 2.0;
        verts[o + 2] = v.uv[0];
        verts[o + 3] = v.uv[1];
        verts[o + 4..o + 8].copy_from_slice(&v.color);
    }
    let bytes = unsafe {
        std::slice::from_raw_parts(verts.as_ptr().cast::<u8>(), verts.len() * 4)
    };
    ctx.queue.write_buffer(vertex_buffer, 0, bytes);
    let idx_bytes = unsafe {
        std::slice::from_raw_parts(
            frame.indices.as_ptr().cast::<u8>(),
            frame.indices.len() * 4,
        )
    };
    ctx.queue.write_buffer(index_buffer, 0, idx_bytes);

    let stamp = ctx.gpu_stamp();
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
    for b in &frame.batches {
        let (sx, sy, sw, sh) = match b.scissor {
            Some(s) => (s[0], s[1], s[2].max(1), s[3].max(1)),
            None => (0, 0, tw, th),
        };
        pass.set_scissor_rect(sx.min(tw - 1), sy.min(th - 1), sw.min(tw - sx), sh.min(th - sy));
        pass.draw_indexed(b.start..b.start + b.count, 0, 0..1);
    }
}
