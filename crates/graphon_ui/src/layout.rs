//! Layout: anchors (LyShine) → абсолютные rect'ы в пикселях viewport.
//!
//! Два прохода: measure (post-order, intrinsic-размеры листьев и агрегаты
//! контейнеров) → arrange (pre-order, rect от anchors родителя). Правила —
//! docs/ui.md: край = anchor-точка + offset; точечный якорь (min==max) с
//! offsets [l, b, r, t] — позиция (l, b) и размер (r-l, t-b); точечный якорь
//! с нулевыми offsets у контента-листа — размер из measure, позиция по якорю.

use crate::model::{Component, LayoutKind, Transform2D, UiDocument};

/// Результат раскладки: rect (px, y вниз от верхнего края viewport) и
/// intrinsic-размер контента (для align/раскладки родителя).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ElementLayout {
    pub rect: UiRect,
    pub content: [f32; 2],
    pub visible: bool,
}

/// Раскладка документа. `rects[i].content` — intrinsic-размер элемента
/// (0 для Panel без явных размеров).
pub struct LayoutResult {
    pub rects: Vec<ElementLayout>,
    /// Дети по родителю (индекс в векторе документа).
    pub children: Vec<Vec<usize>>,
    /// Корни (parent == None / родитель не найден).
    pub roots: Vec<usize>,
}

impl LayoutResult {
    /// Дети элемента (корни при None).
    pub fn children_of(&self, idx: Option<usize>) -> &[usize] {
        match idx {
            Some(i) => &self.children[i],
            None => &self.roots,
        }
    }
}

/// Раскладать документ во viewport `vp` (px). measure — intrinsic-размеры
/// листьев (текст — через шейпинг; картинки в Этапе 1 не участвуют).
pub fn layout(
    doc: &UiDocument,
    vp: [f32; 2],
    measure: &mut dyn FnMut(&UiDocument, usize) -> [f32; 2],
) -> LayoutResult {
    let n = doc.elements.len();
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut roots = Vec::new();
    for (i, e) in doc.elements.iter().enumerate() {
        match e.parent.as_deref().and_then(|p| doc.find(p)) {
            Some(p) => children[p].push(i),
            None => roots.push(i),
        }
    }

    let mut content = vec![[0.0f32; 2]; n];
    // Post-order: intrinsic-размеры снизу вверх.
    let mut stack: Vec<(usize, bool)> = roots.iter().rev().map(|&r| (r, false)).collect();
    // Плоский обход с явным стеком (рекурсия глубиной вложенности UI — ок,
    // но стек единообразен с arrange).
    let mut order = Vec::with_capacity(n);
    while let Some((i, expanded)) = stack.pop() {
        if expanded {
            order.push(i);
            continue;
        }
        stack.push((i, true));
        for &c in children[i].iter().rev() {
            stack.push((c, false));
        }
    }
    for &i in &order {
        let own = measure(doc, i);
        let agg = aggregate(doc, i, &children, content.as_slice());
        content[i] = [own[0].max(agg[0]), own[1].max(agg[1])];
    }

    // Pre-order: rect'ы сверху вниз.
    let mut rects = vec![ElementLayout::default(); n];
    let mut frontier: Vec<(usize, Option<usize>)> =
        roots.iter().rev().map(|&r| (r, None)).collect();
    while let Some((i, parent)) = frontier.pop() {
        let parent_rect = match parent {
            Some(p) => rects[p].rect,
            None => UiRect {
                x: 0.0,
                y: 0.0,
                w: vp[0],
                h: vp[1],
            },
        };
        let e = &doc.elements[i];
        let mut rect = anchor_rect(&e.transform, parent_rect);
        // Родитель-контейнер с LayoutBox кладёт точечных детей сам — авто-
        // размер там не применяем (иначе контейнер увидит ненулевой rect и
        // пропустит размещение).
        let in_layout_box = parent
            .map(|p| {
                doc.elements[p]
                    .components
                    .iter()
                    .any(|c| matches!(c, Component::LayoutBox(_)))
            })
            .unwrap_or(false);
        if !in_layout_box {
            // Авто-размер: точечный якорь без положительных offsets и есть
            // intrinsic-контент — размер из measure.
            if rect.w <= 0.0 && content[i][0] > 0.0 {
                rect.w = content[i][0];
            }
            if rect.h <= 0.0 && content[i][1] > 0.0 {
                rect.h = content[i][1];
            }
        }
        if e.components.iter().any(|component| {
            matches!(component, Component::ScrollView(scroll) if scroll.fit_parent_height)
        }) {
            let bottom = (rect.y + rect.h).min(parent_rect.y + parent_rect.h);
            rect.y = rect.y.max(parent_rect.y);
            rect.h = (bottom - rect.y).max(0.0);
        }
        rects[i] = ElementLayout {
            rect,
            content: content[i],
            visible: e.visible,
        };
        for &c in children[i].iter().rev() {
            frontier.push((c, Some(i)));
        }
    }

    // Раскладка контейнеров — пост-проход: дети уже получили anchor_rect,
    // контейнер перекрывает точечных (anchor min==max) детей; дети с явными
    // span-anchors остаются на anchor_rect.
    for i in 0..n {
        if let Some(Component::LayoutBox(lb)) = doc.elements[i]
            .components
            .iter()
            .find(|c| matches!(c, Component::LayoutBox(_)))
        {
            let container = rects[i].rect;
            layout_container(doc, lb, &children[i], container, &mut rects);
        }
    }

    // Пост-проход ScrollView: экстент контента (до сдвига, от origin view) →
    // rects[i].content (рантайм зажимает scroll), затем сдвиг всего
    // поддерева на (−scroll_x, −scroll_y). Клип — на стороне bake/hit-test
    // (ScrollView в общей ветке с ClipRect).
    for i in 0..n {
        let Some(Component::ScrollView(sv)) = doc.elements[i]
            .components
            .iter()
            .find(|c| matches!(c, Component::ScrollView(_)))
        else {
            continue;
        };
        let view = rects[i].rect;
        let mut extent = [0.0f32; 2];
        let mut stack: Vec<usize> = children[i].clone();
        while let Some(c) = stack.pop() {
            // Recycled pool subtrees remain in the document but are hidden.
            // Their stale offsets must never inflate the scrollbar range.
            if !doc.elements[c].visible {
                continue;
            }
            let r = rects[c].rect;
            extent[0] = extent[0].max(r.x + r.w - view.x);
            extent[1] = extent[1].max(r.y + r.h - view.y);
            stack.extend(children[c].iter().copied());
        }
        rects[i].content = [
            extent[0].max(sv.virtual_content[0]).max(0.0),
            extent[1].max(sv.virtual_content[1]).max(0.0),
        ];
        let (dx, dy) = (-sv.scroll_x, -sv.scroll_y);
        if dx == 0.0 && dy == 0.0 {
            continue;
        }
        let mut stack: Vec<usize> = children[i].clone();
        while let Some(c) = stack.pop() {
            rects[c].rect.x += dx;
            rects[c].rect.y += dy;
            stack.extend(children[c].iter().copied());
        }
    }

    LayoutResult {
        rects,
        children,
        roots,
    }
}

/// Размер зоны раскладки контейнера (для measure агрегата): padding + дети.
fn aggregate(
    doc: &UiDocument,
    i: usize,
    children: &[Vec<usize>],
    content: &[[f32; 2]],
) -> [f32; 2] {
    let Some(Component::LayoutBox(lb)) = doc.elements[i]
        .components
        .iter()
        .find(|c| matches!(c, Component::LayoutBox(_)))
    else {
        return [0.0; 2];
    };
    let kids = &children[i];
    let pad_w = lb.padding[0] + lb.padding[2];
    let pad_h = lb.padding[1] + lb.padding[3];
    let (mut w, mut h) = (pad_w, pad_h);
    match lb.kind {
        LayoutKind::Vertical => {
            for &c in kids {
                w = w.max(content[c][0]);
                h += content[c][1];
            }
            h += lb.spacing * kids.len().saturating_sub(1) as f32;
        }
        LayoutKind::Horizontal => {
            for &c in kids {
                w += content[c][0];
                h = h.max(content[c][1]);
            }
            w += lb.spacing * kids.len().saturating_sub(1) as f32;
        }
        LayoutKind::Stack => {
            for &c in kids {
                w = w.max(content[c][0]);
                h = h.max(content[c][1]);
            }
        }
        LayoutKind::Grid => {
            let cols = grid_columns(lb, kids.len());
            let rows = kids.len().div_ceil(cols).max(1);
            let (mut cw, mut ch) = (0.0f32, 0.0f32);
            for &c in kids {
                cw = cw.max(content[c][0]);
                ch = ch.max(content[c][1]);
            }
            let row_h = lb.row_height.unwrap_or(ch);
            w += cols as f32 * cw + lb.spacing * cols.saturating_sub(1) as f32;
            h += rows as f32 * row_h + lb.spacing * rows.saturating_sub(1) as f32;
        }
    }
    [w, h]
}

/// Число колонок Grid: явное `columns` или авто — ceil(√N) (N ≥ 1 → 1).
fn grid_columns(lb: &crate::model::LayoutBox, n: usize) -> usize {
    if lb.columns > 0 {
        lb.columns as usize
    } else {
        (n as f32).sqrt().ceil().max(1.0) as usize
    }
}

/// Rect элемента от трансформа и rect родителя (LyShine-семантика краёв,
/// y-down конвенция: offsets = [left, top, right, bottom] — край =
/// anchor-точка + offset).
pub fn anchor_rect(t: &Transform2D, parent: UiRect) -> UiRect {
    let bx_l = parent.x + parent.w * t.anchor_min[0];
    let bx_r = parent.x + parent.w * t.anchor_max[0];
    let by_t = parent.y + parent.h * t.anchor_min[1];
    let by_b = parent.y + parent.h * t.anchor_max[1];
    let l = bx_l + t.offsets[0];
    let r = bx_r + t.offsets[2];
    let t_ = by_t + t.offsets[1];
    let b = by_b + t.offsets[3];
    UiRect {
        x: l,
        y: t_,
        w: r - l,
        h: b - t_,
    }
}

/// Разложить точечных детей (anchor min==max) контейнера по content-зоне.
/// Дети с span-anchors остаются на anchor_rect. Главная ось: measured, если
/// >0, иначе весь explicit offsets, иначе 0; cross: explicit/measured, если
/// >0, иначе stretch на всю зону.
fn layout_container(
    doc: &UiDocument,
    lb: &crate::model::LayoutBox,
    kids: &[usize],
    container: UiRect,
    rects: &mut [ElementLayout],
) {
    if kids.is_empty() {
        return;
    }
    let zone = UiRect {
        x: container.x + lb.padding[0],
        y: container.y + lb.padding[3],
        w: (container.w - lb.padding[0] - lb.padding[2]).max(0.0),
        h: (container.h - lb.padding[1] - lb.padding[3]).max(0.0),
    };
    let point_anchor = |c: usize| {
        let t = &doc.elements[c].transform;
        t.anchor_min == t.anchor_max
    };
    // Явный размер точечного якоря: offsets [l, t, r, b] → (r-l, b-t).
    let explicit = |c: usize| {
        let o = &doc.elements[c].transform.offsets;
        let w = (o[2] - o[0]).max(0.0);
        let h = (o[3] - o[1]).max(0.0);
        [w, h]
    };
    let mut cursor_v = zone.y;
    let mut cursor_h = zone.x;
    let grid = match lb.kind {
        LayoutKind::Grid => {
            let cols = grid_columns(lb, kids.len());
            let rows = kids.len().div_ceil(cols).max(1);
            // Ячейки — равные доли зоны МИНУС spacing (шаг = ячейка+spacing).
            let col_w =
                (zone.w - lb.spacing * cols.saturating_sub(1) as f32).max(0.0) / cols as f32;
            let row_h = lb.row_height.unwrap_or(
                (zone.h - lb.spacing * rows.saturating_sub(1) as f32).max(0.0) / rows as f32,
            );
            Some((cols, col_w + lb.spacing, row_h + lb.spacing, col_w, row_h))
        }
        _ => None,
    };
    for (idx, &c) in kids.iter().enumerate() {
        if !point_anchor(c) {
            continue; // явная раскладка anchors/offsets
        }
        let content = rects[c].content;
        let ex = explicit(c);
        let next = match lb.kind {
            LayoutKind::Vertical => {
                let h = if content[1] > 0.0 { content[1] } else { ex[1] };
                let w = if ex[0] > 0.0 {
                    ex[0].min(zone.w)
                } else if content[0] > 0.0 {
                    content[0].min(zone.w)
                } else {
                    zone.w
                };
                let rect = UiRect {
                    x: zone.x,
                    y: cursor_v,
                    w,
                    h,
                };
                cursor_v += h + lb.spacing;
                rect
            }
            LayoutKind::Horizontal => {
                let w = if content[0] > 0.0 { content[0] } else { ex[0] };
                let h = if ex[1] > 0.0 {
                    ex[1].min(zone.h)
                } else if content[1] > 0.0 {
                    content[1].min(zone.h)
                } else {
                    zone.h
                };
                let rect = UiRect {
                    x: cursor_h,
                    y: zone.y,
                    w,
                    h,
                };
                cursor_h += w + lb.spacing;
                rect
            }
            LayoutKind::Stack => UiRect {
                x: zone.x,
                y: zone.y,
                w: if ex[0] > 0.0 { ex[0] } else { zone.w },
                h: if ex[1] > 0.0 { ex[1] } else { zone.h },
            },
            LayoutKind::Grid => {
                let (cols, pitch_x, pitch_y, col_w, row_h) = grid.expect("grid выше для Grid");
                let cell = UiRect {
                    x: zone.x + pitch_x * (idx % cols) as f32,
                    y: zone.y + pitch_y * (idx / cols) as f32,
                    w: col_w,
                    h: row_h,
                };
                // Ячейка = доля зоны; ребёнок — explicit/measured размером
                // (по аналогии с cross-axis прочих видов) или всей ячейкой.
                let w = if ex[0] > 0.0 {
                    ex[0].min(cell.w)
                } else if content[0] > 0.0 {
                    content[0].min(cell.w)
                } else {
                    cell.w
                };
                let h = if ex[1] > 0.0 {
                    ex[1].min(cell.h)
                } else if content[1] > 0.0 {
                    content[1].min(cell.h)
                } else {
                    cell.h
                };
                UiRect {
                    x: cell.x,
                    y: cell.y,
                    w,
                    h,
                }
            }
        };
        rects[c].rect = next;
    }
}

/// Прямоугольник в пикселях, y вниз.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UiRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl UiRect {
    pub fn contains(&self, p: [f32; 2]) -> bool {
        p[0] >= self.x && p[0] < self.x + self.w && p[1] >= self.y && p[1] < self.y + self.h
    }
    pub fn intersect(&self, o: &UiRect) -> UiRect {
        let x = self.x.max(o.x);
        let y = self.y.max(o.y);
        let r = (self.x + self.w).min(o.x + o.w);
        let b = (self.y + self.h).min(o.y + o.h);
        UiRect {
            x,
            y,
            w: (r - x).max(0.0),
            h: (b - y).max(0.0),
        }
    }
}
