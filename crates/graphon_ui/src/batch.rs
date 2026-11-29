//! Кадровый батч: квады → вершины/индексы/batches со scissor.
//! Вершины — в пикселях viewport (y вниз), конверсия в NDC — в render-пассе
//! (там известен target size). Порядок: opaque (alpha==1) первыми, далее
//! прозрачные в порядке документа (z). Scissor меняется — новый batch.

use crate::layout::UiRect;

/// Вершина UI: pos px, uv в атласе, tint (прямой альфа; premultiply в
/// шейдере), extra — (msdf-флаг, screen px_range): 0 у обычных квадов;
/// у MSDF-глифа (1, range) — fs берёт альфу median-триселектом полей.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiVertex {
    pub pos: [f32; 2],
    pub uv: [f32; 2],
    pub color: [f32; 4],
    pub extra: [f32; 2],
}

/// Диапазон индексов с одним scissor (None — весь viewport).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderBatch {
    pub start: u32,
    pub count: u32,
    /// [x, y, w, h] в пикселях viewport.
    pub scissor: Option<[u32; 4]>,
}

/// Готовый кадр UI: рендер-пасс применяет deltas к атласу, грузит VB/IB и
/// рисует batches. Всё owned — кадр передаётся в RenderSnapshot как есть.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RenderFrame {
    pub verts: Vec<UiVertex>,
    pub indices: Vec<u32>,
    pub batches: Vec<RenderBatch>,
    pub deltas: Vec<crate::AtlasDelta>,
    /// Кадр изменился с прошлого bake (Этап 4.11): false — render-пасс
    /// пропускает запись VB/IB и Clear (таргет хранит прошлый кадр).
    /// Сбрасывается в bake.
    pub changed: bool,
    /// Оффсет лейаута в физических px таргета (y вниз): рендер-пасс
    /// прибавляет его к локальным координатам вершин/скоринга при выводе.
    /// Хост ставит рект видимой области между панелями редактора — центр
    /// игрового UI совпадает с центром вьюпорта, а не окна (регресс
    /// «кнопки меню не по центру вьюпорта»). [0,0] — весь таргет (плеер).
    pub origin: [f32; 2],
}

/// Промежуточный квад батчера.
#[derive(Clone, Copy, Debug)]
struct Quad {
    rect: UiRect,
    /// [u0, v0, u1, v1]
    uv: [f32; 4],
    color: [f32; 4],
    extra: [f32; 2],
    scissor: Option<UiRect>,
    opaque: bool,
}

#[derive(Default)]
pub struct BatchBuilder {
    quads: Vec<Quad>,
}

impl BatchBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Добавить прямоугольник. uv — [u0,v0,u1,v1]; scissor — текущий clip.
    pub fn push(&mut self, rect: UiRect, uv: [f32; 4], color: [f32; 4], scissor: Option<UiRect>) {
        self.push_extra(rect, uv, color, [0.0; 2], scissor);
    }

    /// Как [`Self::push`], с явным `extra` (MSDF-глифы).
    pub fn push_extra(
        &mut self,
        rect: UiRect,
        uv: [f32; 4],
        color: [f32; 4],
        extra: [f32; 2],
        scissor: Option<UiRect>,
    ) {
        if rect.w <= 0.0 || rect.h <= 0.0 {
            return;
        }
        let opaque = color[3] >= 0.999;
        self.quads.push(Quad {
            rect,
            uv,
            color,
            extra,
            scissor,
            opaque,
        });
    }

    /// Собрать кадр. Opaque первыми (стабильная сортировка — z внутри групп
    /// сохраняется), scissor меняется — новый batch.
    pub fn build(self, deltas: Vec<crate::AtlasDelta>) -> RenderFrame {
        let mut quads = self.quads;
        quads.sort_by_key(|q| !q.opaque);

        let mut verts = Vec::with_capacity(quads.len() * 4);
        let mut indices = Vec::with_capacity(quads.len() * 6);
        let mut batches: Vec<RenderBatch> = Vec::new();

        let mut cur_scissor: Option<UiRect> = None;
        let mut batch_start = 0u32;
        let mut batch_open = false;

        let flush = |batches: &mut Vec<RenderBatch>,
                     start: &mut u32,
                     count: u32,
                     open: &mut bool,
                     scissor: Option<UiRect>| {
            if *open && count > 0 {
                batches.push(RenderBatch {
                    start: *start,
                    count,
                    scissor: scissor.map(|r| {
                        [
                            r.x.max(0.0) as u32,
                            r.y.max(0.0) as u32,
                            r.w as u32,
                            r.h as u32,
                        ]
                    }),
                });
            }
            *start += count;
            *open = false;
        };

        for q in &quads {
            if !batch_open || q.scissor != cur_scissor {
                let done = indices.len() as u32 - batch_start;
                flush(
                    &mut batches,
                    &mut batch_start,
                    done,
                    &mut batch_open,
                    cur_scissor,
                );
                cur_scissor = q.scissor;
                batch_open = true;
            }
            let base = verts.len() as u32;
            let (x0, y0, x1, y1) = (q.rect.x, q.rect.y, q.rect.x + q.rect.w, q.rect.y + q.rect.h);
            let (u0, v0, u1, v1) = (q.uv[0], q.uv[1], q.uv[2], q.uv[3]);
            let c = q.color;
            let e = q.extra;
            verts.extend_from_slice(&[
                UiVertex {
                    pos: [x0, y0],
                    uv: [u0, v0],
                    color: c,
                    extra: e,
                },
                UiVertex {
                    pos: [x1, y0],
                    uv: [u1, v0],
                    color: c,
                    extra: e,
                },
                UiVertex {
                    pos: [x1, y1],
                    uv: [u1, v1],
                    color: c,
                    extra: e,
                },
                UiVertex {
                    pos: [x0, y1],
                    uv: [u0, v1],
                    color: c,
                    extra: e,
                },
            ]);
            indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
        let done = indices.len() as u32 - batch_start;
        flush(
            &mut batches,
            &mut batch_start,
            done,
            &mut batch_open,
            cur_scissor,
        );

        RenderFrame {
            verts,
            indices,
            batches,
            deltas,
            changed: true,
            origin: [0.0; 2],
        }
    }
}
