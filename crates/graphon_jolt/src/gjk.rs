//! GJK/EPA для выпуклых форм (порт идеи Jolt GJK/EPA:
//! GJKClosestPoint — ближайшие точки разделённых форм, EPA —
//! нормаль/глубина/свидетель при пересечении; В2-5: полный EPA с
//! проходом по политопу, запасная directional-оценка при вырождении).
//!
//! Работает в пространстве Минковского A−B: support(d) = sup_A(d) −
//! sup_B(−d). Скалярный f32, жёсткие капы итераций и толерансы —
//! детерминизм и отсутствие зависаний важнее точности на пределе.

use glam::Vec3;

/// Функция опоры формы (локальная система вызывающего).
pub type Support<'a> = dyn Fn(Vec3) -> Vec3 + 'a;

/// Результат GJK.
pub enum GjkResult {
    /// Формы разделены: ближайшие точки и расстояние.
    Separated {
        point_a: Vec3,
        point_b: Vec3,
        distance: f32,
    },
    /// Формы пересекаются (симплекс содержит начало координат).
    Intersecting,
}

/// Точка Минковского с обратной ссылкой на точки форм.
#[derive(Clone, Copy)]
struct MinkPoint {
    w: Vec3, // sup_A(d) − sup_B(−d)
    a: Vec3, // точка на A
    b: Vec3, // точка на B
}

/// Ближайшая точка отрезка к началу + параметр.
fn closest_point_segment_origin(a: Vec3, b: Vec3) -> (Vec3, f32) {
    let ab = b - a;
    let denom = ab.length_squared();
    if denom < 1e-12 {
        return (a, 0.0);
    }
    let t = (-a.dot(ab) / denom).clamp(0.0, 1.0);
    (a + ab * t, t)
}

/// Ближайшая точка треугольника к началу (барицентрические).
fn closest_point_triangle_origin(a: Vec3, b: Vec3, c: Vec3) -> (Vec3, [f32; 3]) {
    let ab = b - a;
    let ac = c - a;
    let ap = -a;
    let d1 = ab.dot(ap);
    let d2 = ac.dot(ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return (a, [1.0, 0.0, 0.0]);
    }
    let bp = -b;
    let d3 = ab.dot(bp);
    let d4 = ac.dot(bp);
    if d3 >= 0.0 && d4 <= d3 {
        return (b, [0.0, 1.0, 0.0]);
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return (a + ab * v, [1.0 - v, v, 0.0]);
    }
    let cp = -c;
    let d5 = ab.dot(cp);
    let d6 = ac.dot(cp);
    if d6 >= 0.0 && d5 <= d6 {
        return (c, [0.0, 0.0, 1.0]);
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return (a + ac * w, [1.0 - w, 0.0, w]);
    }
    let va = d3 * d6 - d5 * d4;
    let denom = 1.0 / (va + vb + vc);
    let v = vb * denom;
    let w = vc * denom;
    (a + ab * v + ac * w, [1.0 - v - w, v, w])
}

/// Содержит ли тетраэдр начало координат (по знакам объёмов
/// подтетраэдров с вершиной в начале).
fn tetra_contains_origin(a: Vec3, b: Vec3, c: Vec3, d: Vec3) -> bool {
    let sub = |p: Vec3| -> [f32; 4] {
        [
            (b - p).dot((c - p).cross(d - p)),
            (a - p).dot((d - p).cross(c - p)),
            (a - p).dot((b - p).cross(d - p)),
            (a - p).dot((c - p).cross(b - p)),
        ]
    };
    let s = sub(Vec3::ZERO);
    s.iter().all(|&x| x > 1e-9) || s.iter().all(|&x| x < -1e-9)
}

const GJK_MAX_ITER: usize = 32;
const GJK_TOL: f32 = 1e-6;

/// GJK: ближайшие точки двух выпуклых форм (или пересечение).
/// Начальное направление — ось X (детерминированно).
pub fn gjk_closest(support_a: &Support, support_b: &Support) -> GjkResult {
    gjk_closest_simplex(support_a, support_b).0
}

/// GJK + финальный симплекс (В2-5: EPA-сидинг из вершин симплекса).
/// Симплекс возвращается как [[w, a, b]; n] (w — точка Минковского).
pub fn gjk_closest_simplex(
    support_a: &Support,
    support_b: &Support,
) -> (GjkResult, Vec<[Vec3; 3]>) {
    // Начальное направление — ось X (детерминированно).
    let mut dir = Vec3::X;
    let mut simplex: Vec<MinkPoint> = Vec::with_capacity(4);
    let mut w = mink_support(support_a, support_b, dir);
    simplex.push(w);
    let mut v = w.w; // ближайшая точка симплекса к началу = сама точка

    let mut result: Option<GjkResult> = None;
    for _ in 0..GJK_MAX_ITER {
        if v.length_squared() < 1e-12 {
            result = Some(GjkResult::Intersecting);
            break;
        }
        dir = -v;
        w = mink_support(support_a, support_b, dir);
        // Критерий сходимости (Jolt GJKClosestPoint): новая опора по
        // направлению к началу не продвинулась за текущую ближайшую
        // точку — |v|² − v·w ≤ tol → разделены, v — точная ближайшая.
        let improvement = v.length_squared() - v.dot(w.w);
        if improvement <= GJK_TOL * v.length_squared().max(1e-12) {
            // Разделены: интерполируем точки форм.
            let (point, bary) = closest_on_simplex(&simplex);
            let mut pa = Vec3::ZERO;
            let mut pb = Vec3::ZERO;
            for (k, mp) in simplex.iter().enumerate() {
                let b = bary.get(k).copied().unwrap_or(0.0);
                pa += mp.a * b;
                pb += mp.b * b;
            }
            result = Some(GjkResult::Separated {
                point_a: pa,
                point_b: pb,
                distance: point.length(),
            });
            break;
        }
        simplex.push(w);
        reduce_simplex(&mut simplex, &mut v);
        if simplex.len() == 4
            && tetra_contains_origin(simplex[0].w, simplex[1].w, simplex[2].w, simplex[3].w)
        {
            result = Some(GjkResult::Intersecting);
            break;
        }
    }
    let result = result.unwrap_or_else(|| {
        // Не сошлось за капу итераций: считаем разделёнными на best-effort.
        let (point, bary) = closest_on_simplex(&simplex);
        let mut pa = Vec3::ZERO;
        let mut pb = Vec3::ZERO;
        for (k, mp) in simplex.iter().enumerate() {
            let b = bary.get(k).copied().unwrap_or(0.0);
            pa += mp.a * b;
            pb += mp.b * b;
        }
        GjkResult::Separated {
            point_a: pa,
            point_b: pb,
            distance: point.length(),
        }
    });
    let simplex_out: Vec<[Vec3; 3]> = simplex.iter().map(|m| [m.w, m.a, m.b]).collect();
    (result, simplex_out)
}

fn mink_support(support_a: &Support, support_b: &Support, dir: Vec3) -> MinkPoint {
    let a = support_a(dir);
    let b = support_b(-dir);
    MinkPoint { w: a - b, a, b }
}

/// Ближайшая точка симплекса к началу + барицентрики по текущему составу.
fn closest_on_simplex(simplex: &[MinkPoint]) -> (Vec3, Vec<f32>) {
    match simplex.len() {
        1 => (simplex[0].w, vec![1.0]),
        2 => {
            let (p, t) = closest_point_segment_origin(simplex[0].w, simplex[1].w);
            (p, vec![1.0 - t, t])
        }
        3 => {
            let (p, b) = closest_point_triangle_origin(simplex[0].w, simplex[1].w, simplex[2].w);
            (p, b.to_vec())
        }
        _ => {
            // Тетраэдр: ближайшая из четырёх граней (если начало внутри —
            // это пересечение, до сюда не доходит).
            let w = [simplex[0].w, simplex[1].w, simplex[2].w, simplex[3].w];
            let faces: [[usize; 3]; 4] = [[0, 1, 2], [0, 3, 1], [0, 2, 3], [1, 3, 2]];
            let mut best = (f32::INFINITY, Vec3::ZERO, vec![0.0f32; 4]);
            for [i, j, k] in faces {
                let (p, b3) = closest_point_triangle_origin(w[i], w[j], w[k]);
                let d2 = p.length_squared();
                if d2 < best.0 {
                    let mut bary = vec![0.0f32; 4];
                    bary[i] = b3[0];
                    bary[j] = b3[1];
                    bary[k] = b3[2];
                    best = (d2, p, bary);
                }
            }
            (best.1, best.2)
        }
    }
}

/// Сократить симплекс до ближайшего к началу признака; v — новая
/// ближайшая точка.
fn reduce_simplex(simplex: &mut Vec<MinkPoint>, v: &mut Vec3) {
    let (point, bary) = closest_on_simplex(simplex);
    *v = point;
    let keep: Vec<usize> = bary
        .iter()
        .enumerate()
        .filter(|(_, &b)| b > 1e-6)
        .map(|(i, _)| i)
        .collect();
    if keep.len() < simplex.len() {
        let reduced: Vec<MinkPoint> = keep.iter().map(|&i| simplex[i]).collect();
        *simplex = reduced;
    }
}

/// Допуск «почти касания» для выпуклых пар (м): разделённые на
/// дистанцию ≤ margin считаем касанием — тело в покое висит на
/// margin-е и не проваливается (спекулятивный зазор v1).
const CONTACT_MARGIN: f32 = 0.005;

/// Удобная обёртка: контакт выпуклых форм. Возвращает
/// (normal из A в B, точка на A, точка на B, проникновение) или None
/// при разделении больше CONTACT_MARGIN.
pub fn convex_contact(
    support_a: &Support,
    support_b: &Support,
    pos_a: Vec3,
    rot_a: glam::Quat,
    pos_b: Vec3,
    rot_b: glam::Quat,
) -> Option<(Vec3, Vec3, Vec3, f32)> {
    // Переводим опоры в мир.
    let world_a = |d: Vec3| -> Vec3 { rot_a * support_a(rot_a.inverse() * d) + pos_a };
    let world_b = |d: Vec3| -> Vec3 { rot_b * support_b(rot_b.inverse() * d) + pos_b };
    let (gjk, simplex) = gjk_closest_simplex(&world_a, &world_b);
    match gjk {
        GjkResult::Separated {
            distance,
            point_a,
            point_b,
        } => {
            // Разделены больше маржи — контакта нет. В пределах маржи
            // GJK в пограничной зоне может путать «касание» и малое
            // пересечение (дегенерация около-параллельных граней) —
            // уточняем точным EPA: Some он возвращает только при
            // доказанном проникновении (сепарабельным парам вредит не
            // может — начало вне их Минковской разности). Глубоко
            // пересекающиеся, но ошибочно «разделённые» пары GJK — известное
            // ограничение v1 (сидинг EPA из ложного симплекса ненадёжен):
            // их перехватывает путь Intersecting при большей глубине.
            if distance > CONTACT_MARGIN {
                return None;
            }
            if let Some((n_b_to_a, pa, pb, depth)) = epa_exact_from(&world_a, &world_b, &simplex) {
                return Some((-n_b_to_a, pa, pb, depth));
            }
            let n = (point_b - point_a).normalize_or_zero();
            let n = if n.length_squared() < 1e-8 {
                Vec3::Y
            } else {
                n
            };
            Some((n, point_a, point_b, 0.0))
        }
        GjkResult::Intersecting => {
            // Глубина: epa_penetration даёт направление сдвига A (из B в A)
            // — инвертируем в контракт «из A в B».
            let (n_b_to_a, pa, pb, depth) = epa_penetration(&world_a, &world_b)?;
            Some((-n_b_to_a, pa, pb, depth))
        }
    }
}

/// EPA (полный, В2-5): глубина проникновения как минимальный сдвиг,
/// разворачивающий формы. Сидинг — тетраэдр из support-точек вокруг
/// начала координат (Минковского A−B), затем классический проход по
/// политопу: лучшая грань (минимальное расстояние плоскости до
/// начала) → опора к началу → снятие видимых граней, достройка по
/// горизонту. Возвращает (normal из B в A, точка на A, точка на B,
/// глубина). Some только при доказанном проникновении (начало в
/// сидинг-тетраэдре и валидный политоп); при вырождении — None:
/// запросчик решает (convex_contact: касание с нулевой глубиной;
/// пересекающийся вход GJK — epa_penetration с запасной оценкой).
fn epa_exact(world_a: &Support, world_b: &Support) -> Option<(Vec3, Vec3, Vec3, f32)> {
    epa_exact_from(world_a, world_b, &[])
}

/// EPA с дополнительными кандидатами сидинга (вершины симплекса GJK —
/// они лежат в зоне ближайшего подхода и надёжно захватывают начало
/// при диагональных глубоких пересечениях, где осевых точек мало).
fn epa_exact_from(
    world_a: &Support,
    world_b: &Support,
    extra: &[[Vec3; 3]],
) -> Option<(Vec3, Vec3, Vec3, f32)> {
    const MAX_ITER: usize = 32;
    const EPS: f32 = 1e-5;

    let mink = |d: Vec3| -> [Vec3; 3] {
        let a = world_a(d);
        let b = world_b(-d);
        [a - b, a, b]
    };
    let sub = |p: &[Vec3; 3]| p[0];

    // Сидинг: 6 support-точек по осям + extra (симплекс GJK), перебор
    // тетраэдров в детерминированном порядке — первый, содержащий начало.
    let mut cand: Vec<[Vec3; 3]> = vec![
        mink(Vec3::X),
        mink(-Vec3::X),
        mink(Vec3::Y),
        mink(-Vec3::Y),
        mink(Vec3::Z),
        mink(-Vec3::Z),
    ];
    cand.extend_from_slice(extra);
    let mut seed: Option<[usize; 4]> = None;
    'outer: for i in 0..cand.len() {
        for j in (i + 1)..cand.len() {
            for k in (j + 1)..cand.len() {
                for l in (k + 1)..cand.len() {
                    let t = [i, j, k, l];
                    if tetra_contains_origin(
                        cand[t[0]][0],
                        cand[t[1]][0],
                        cand[t[2]][0],
                        cand[t[3]][0],
                    ) {
                        seed = Some(t);
                        break 'outer;
                    }
                }
            }
        }
    }
    let Some(seed) = seed else {
        return None;
    };
    let mut verts: Vec<[Vec3; 3]> = seed.iter().map(|&i| cand[i]).collect();
    // tetra_contains_origin принимает обе ориентации — перед фикс-списком
    // граней нормализуем обход к CCW (det > 0), иначе грани смотрят
    // внутрь и face_closest отвергает весь политоп.
    let det = (sub(&verts[1]) - sub(&verts[0]))
        .dot((sub(&verts[2]) - sub(&verts[0])).cross(sub(&verts[3]) - sub(&verts[0])));
    if det < 0.0 {
        verts.swap(1, 2);
    }
    if tetra_contains_origin(
        sub(&verts[0]),
        sub(&verts[1]),
        sub(&verts[2]),
        sub(&verts[3]),
    ) {
        // Грани CCW-тетраэдра наружу (нормаль от начала) — фикс-список,
        // пер-фейс инверсия не нужна (ветка CW нормализована swap выше).
        let mut faces: Vec<[usize; 3]> = Vec::with_capacity(MAX_ITER * 2);
        for f in [[0, 2, 1], [0, 1, 3], [0, 3, 2], [1, 2, 3]] {
            faces.push(f);
        }
        // Метрика грани: ближайшая точка ТРЕУГОЛЬНИКА к началу (не
        // плоскость — иначе при «ноге» снаружи треугольника нормаль и
        // свидетели расходятся). Возвращает (нормаль, расстояние
        // плоскости, ближайшая точка, её расстояние, барицентрики).
        let face_closest =
            |verts: &[[Vec3; 3]], f: &[usize; 3]| -> Option<(Vec3, f32, Vec3, f32, [f32; 3])> {
                let (a, b, c) = (verts[f[0]][0], verts[f[1]][0], verts[f[2]][0]);
                let n = (b - a).cross(c - a);
                let len = n.length();
                if len < 1e-12 {
                    return None;
                }
                let n = n / len;
                if n.dot(a) <= 0.0 {
                    return None; // грань смотрит на начало — политоп кривой
                }
                let plane_d = n.dot(a);
                let (p, bary) = closest_point_triangle_origin(a, b, c);
                Some((n, plane_d, p, p.length(), bary))
            };
        for _ in 0..MAX_ITER {
            // Лучшая грань: минимальное расстояние ПЛОСКОСТИ до
            // начала (классический EPA — нижняя оценка глубины;
            // точечная метрика отдаёт разворачивание «тонким» граням
            // с «ногой» снаружи треугольника и политоп недодвигается).
            let mut best: Option<(usize, Vec3, f32)> = None;
            for (fi, f) in faces.iter().enumerate() {
                let Some((n, plane_d, _p, _d, _)) = face_closest(&verts, f) else {
                    continue;
                };
                if best.map_or(true, |(_, _, bd)| plane_d < bd) {
                    best = Some((fi, n, plane_d));
                }
            }
            let Some((_, bn, plane_d)) = best else {
                return None;
            };
            // Терминация — только проверкой опоры (глобальный плато-брейк
            // неверен: сплит грани даёт копланарные под-грани с той же
            // плоскостью, и разворачивание ещё не закончено). Опора —
            // НАРУЖУ по нормали грани (+bn): истинная граница дальше
            // плоскости — новая точка снаружи, грань снимается по
            // видимости. Если опора не вышла за плоскость — грань на
            // истинной границе, ответ.
            let p = mink(bn);
            if bn.dot(p[0]) <= plane_d + EPS {
                break;
            }
            // Видимые грани (новая точка с их стороны).
            let visible: Vec<bool> = faces
                .iter()
                .map(|f| bn_for(&verts, f).map_or(false, |n| n.dot(p[0] - sub(&verts[f[0]])) > 0.0))
                .collect();
            // Горизонт: рёбра, встречающиеся в ровно одной видимой
            // грани (детерминированный Vec — без HashMap).
            let mut edges: Vec<(usize, usize, u32, Option<(usize, usize)>)> = Vec::new();
            for (fi, f) in faces.iter().enumerate() {
                if !visible[fi] {
                    continue;
                }
                for e in 0..3 {
                    let (i, j) = (f[e], f[(e + 1) % 3]);
                    let key = if i < j { (i, j) } else { (j, i) };
                    match edges
                        .iter_mut()
                        .find(|(ki, kj, _, _)| *ki == key.0 && *kj == key.1)
                    {
                        Some((_, _, c, _)) => *c += 1,
                        None => edges.push((key.0, key.1, 1, Some((i, j)))),
                    }
                }
            }
            let new_idx = verts.len();
            let mut kept: Vec<[usize; 3]> = Vec::with_capacity(faces.len() + 4);
            for (fi, f) in faces.iter().enumerate() {
                if !visible[fi] {
                    kept.push(*f);
                }
            }
            verts.push(p);
            for (_, _, c, dir) in &edges {
                if *c != 1 {
                    continue; // не горизонт
                }
                let (a2, b2) = dir.unwrap_or((0, 0));
                // Ориентация наружу от начала: нормаль кандидата (a2,b2,new)
                // должна давать n·точка > 0 (начало сзади плоскости).
                let n = (sub(&verts[b2]) - sub(&verts[a2]))
                    .cross(sub(&verts[new_idx]) - sub(&verts[a2]));
                if n.dot(sub(&verts[a2])) < 0.0 {
                    kept.push([b2, a2, new_idx]);
                } else {
                    kept.push([a2, b2, new_idx]);
                }
            }
            if kept.len() < 4 {
                return None; // политоп развалился — проникновение не доказано
            }
            faces = kept;
        }
        // Итог: минимальное расстояние плоскости; среди граней-платформ
        // (в пределах eps) — наиболее выровненная (p·n/|p|), чтобы
        // свидетели не брались с грани с «ногой» далеко за ребром.
        let mut dmin = f32::INFINITY;
        for f in &faces {
            if let Some((_, plane_d, _, _, _)) = face_closest(&verts, f) {
                dmin = dmin.min(plane_d);
            }
        }
        let mut best: Option<(Vec3, f32, [usize; 3], [f32; 3])> = None;
        let mut best_align = f32::NEG_INFINITY;
        for f in &faces {
            let Some((n, plane_d, p, _d, bary)) = face_closest(&verts, f) else {
                continue;
            };
            if plane_d > dmin + 1e-4 {
                continue;
            }
            let align = if p.length() > 1e-9 {
                p.dot(n) / p.length()
            } else {
                1.0
            };
            if align > best_align {
                best_align = align;
                best = Some((n, plane_d, *f, bary));
            }
        }
        let (n, depth, f, bary) = best?;
        let mut pa = Vec3::ZERO;
        let mut pb = Vec3::ZERO;
        for (k, &vi) in f.iter().enumerate() {
            let w = bary.get(k).copied().unwrap_or(0.0);
            pa += verts[vi][1] * w;
            pb += verts[vi][2] * w;
        }
        return Some((n, pa, pb, depth));
    }
    // Вырождение сидинга — проникновение не доказано.
    None
}

/// EPA для пересекающихся форм (точный политоп, запасная directional-
/// оценка при вырождении): (normal из B в A, точка на A, точка на B,
/// глубина).
fn epa_penetration(world_a: &Support, world_b: &Support) -> Option<(Vec3, Vec3, Vec3, f32)> {
    epa_exact(world_a, world_b).or_else(|| epa_penetration_estimate(world_a, world_b))
}

/// Нормаль (ненормированная) грани по индексам вершин.
fn bn_for(verts: &[[Vec3; 3]], f: &[usize; 3]) -> Option<Vec3> {
    let n = (verts[f[1]][0] - verts[f[0]][0]).cross(verts[f[2]][0] - verts[f[0]][0]);
    (n.length_squared() > 1e-20).then_some(n)
}

/// EPA-подобное измерение глубины проникновения (запасной путь полного
/// EPA при вырождении сидинга/сходимости):
/// глубина = минимальный сдвиг A, разделяющий формы; ищется итеративным
/// уточнением набора направлений вокруг лучшего. Точна для «плоских»
/// проникновений (покой/скольжение по грани), которые составляют почти
/// все контакты движка; для глубоких продавливаний — приближение.
/// Возвращает (normal из B в A, точка на A, точка на B, глубина).
fn epa_penetration_estimate(
    world_a: &Support,
    world_b: &Support,
) -> Option<(Vec3, Vec3, Vec3, f32)> {
    // Сдвиг A вдоль n, разделяющий формы: t = max_B·n − min_A·n
    // (world_a(−n) — точка A с минимальной проекцией на n); вдоль −n
    // симметрично. Направление даёт глубину, только если t > 0 (иначе
    // ось — свидетель разделения, а не проникновения).
    let separation = |n: Vec3| -> Option<(Vec3, f32)> {
        let n = n.normalize_or_zero();
        if n.length_squared() < 1e-8 {
            return None;
        }
        let t_pos = world_b(n).dot(n) - world_a(-n).dot(n);
        let t_neg = world_a(n).dot(n) - world_b(-n).dot(n);
        let (t, dir) = if t_pos <= t_neg {
            (t_pos, n)
        } else {
            (t_neg, -n)
        };
        (t > 0.0).then_some((dir, t))
    };

    let mut dirs: Vec<Vec3> = vec![Vec3::X, Vec3::Y, Vec3::Z];
    let mut best: Option<(Vec3, f32)> = None;
    for _ in 0..6 {
        let mut local: Option<(Vec3, f32)> = None;
        for &d in &dirs {
            if let Some((dir, t)) = separation(d) {
                if local.map_or(true, |(_, lt)| t < lt) {
                    local = Some((dir, t));
                }
            }
        }
        let (dir, t) = local?;
        if best.map_or(true, |(_, bt)| t < bt) {
            best = Some((dir, t));
        }
        // Конус из 5 направлений вокруг лучшего (45° по двум касательным).
        let x = if dir.abs().y < 0.9 {
            dir.cross(Vec3::Y).normalize_or_zero()
        } else {
            dir.cross(Vec3::X).normalize_or_zero()
        };
        let z = dir.cross(x).normalize_or_zero();
        let a = std::f32::consts::FRAC_PI_4;
        let mut next = vec![dir];
        for t2 in [x, z] {
            next.push((dir * a.cos() + t2 * a.sin()).normalize_or_zero());
            next.push((dir * a.cos() - t2 * a.sin()).normalize_or_zero());
        }
        dirs = next;
    }
    let (n, depth) = best?;
    if depth <= 0.0 {
        return None;
    }
    // Свидетели: опорные точки по нормали.
    let pa = world_a(n);
    let pb = world_b(n);
    Some((n, pa, pb, depth))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shapes::Shape;

    fn box_support(half: Vec3) -> impl Fn(Vec3) -> Vec3 {
        move |d: Vec3| Shape::Box { half }.support(d)
    }

    #[test]
    fn gjk_separated_boxes_distance() {
        // Два куба 1×1×1 центрами на расстоянии 3 по X: ближайшие
        // точки — грани, расстояние 2.
        let a = box_support(Vec3::splat(0.5));
        let b = box_support(Vec3::splat(0.5));
        let wa = |d: Vec3| a(d) + Vec3::new(-1.5, 0.0, 0.0);
        let wb = |d: Vec3| b(d) + Vec3::new(1.5, 0.0, 0.0);
        match gjk_closest(&wa, &wb) {
            GjkResult::Separated {
                distance,
                point_a,
                point_b,
            } => {
                assert!((distance - 2.0).abs() < 1e-3, "d={distance}");
                assert!((point_a.x + 1.0).abs() < 1e-3);
                assert!((point_b.x - 1.0).abs() < 1e-3);
            }
            GjkResult::Intersecting => panic!("разделённые кубы пересеклись?!"),
        }
    }

    #[test]
    fn gjk_intersecting_boxes() {
        let a = box_support(Vec3::splat(0.5));
        let b = box_support(Vec3::splat(0.5));
        let wa = |d: Vec3| a(d) - Vec3::new(0.25, 0.0, 0.0);
        let wb = |d: Vec3| b(d) + Vec3::new(0.25, 0.0, 0.0);
        // Перекрытие по X = 0.5.
        match gjk_closest(&wa, &wb) {
            GjkResult::Intersecting => {}
            GjkResult::Separated { distance, .. } => {
                panic!("пересекающиеся кубы разделены на {distance}?!")
            }
        }
    }

    #[test]
    fn convex_contact_overlapping_boxes_depth() {
        let a = box_support(Vec3::splat(0.5));
        let b = box_support(Vec3::splat(0.5));
        // Перекрытие по X = 0.2 (центры на 0.8, полуразмер 0.5+0.5).
        let (n, _pa, _pb, pen) = convex_contact(
            &a,
            &b,
            Vec3::new(-0.4, 0.0, 0.0),
            glam::Quat::IDENTITY,
            Vec3::new(0.4, 0.0, 0.0),
            glam::Quat::IDENTITY,
        )
        .expect("пересекающиеся боксы дают контакт");
        assert!((pen - 0.2).abs() < 0.05, "pen={pen}");
        assert!(n.x.abs() > 0.9, "нормаль по X: {n:?}");
    }

    #[test]
    fn epa_deep_axis_penetration_exact() {
        let a = box_support(Vec3::splat(0.5));
        let b = box_support(Vec3::splat(0.5));
        // Глубокое проникновение (перекрытие 0.7) — полный EPA даёт
        // точную глубину, а не directional-оценку.
        let (n, _pa, _pb, depth) = convex_contact(
            &a,
            &b,
            Vec3::ZERO,
            glam::Quat::IDENTITY,
            Vec3::new(0.3, 0.0, 0.0),
            glam::Quat::IDENTITY,
        )
        .expect("глубокий контакт");
        assert!(
            (depth - 0.7).abs() < 0.05,
            "глубина глубокого проникновения точна: {depth}"
        );
        assert!(n.x.abs() > 0.9, "нормаль по X: {n:?}");
    }

    #[test]
    fn epa_witnesses_consistent_with_depth() {
        let a = box_support(Vec3::splat(0.5));
        let b = box_support(Vec3::splat(0.5));
        // Глубокое пересечение, смещение по двум осям: свидетели EPA
        // согласованы с глубиной (разделение вдоль нормали по модулю =
        // глубине). У повёрнутых пар в зоне касания GJK может врать
        // «Separated» — ограничение v1 (debug_epa_rotated), тестируем
        // конфигурацию, где GJK честно докладывает пересечение.
        let (n, pa, pb, depth) = convex_contact(
            &a,
            &b,
            Vec3::ZERO,
            glam::Quat::IDENTITY,
            Vec3::new(0.28, 0.31, 0.0),
            glam::Quat::IDENTITY,
        )
        .expect("диагональный контакт");
        assert!(
            depth > 0.55 && depth < 0.8,
            "глубина правдоподобна: {depth}"
        );
        let sep = ((pb - pa).dot(n)).abs();
        assert!(
            (sep - depth).abs() < 0.06,
            "свидетели согласованы с глубиной: sep={sep} depth={depth}"
        );
    }

    /// Диагностика EPA на повёрнутом кубе.
    #[test]
    #[ignore]
    fn debug_epa_rotated() {
        let a = Shape::Box {
            half: Vec3::splat(0.5),
        };
        let b = Shape::Box {
            half: Vec3::splat(0.5),
        };
        // Диагональный конфиг из epa_witnesses: смещение (0.28, 0.31).
        let wa = |d: Vec3| a.support(d);
        let wb = |d: Vec3| b.support(d) + Vec3::new(0.28, 0.31, 0.0);
        let (r, simplex) = gjk_closest_simplex(&wa, &wb);
        match &r {
            GjkResult::Separated { distance, .. } => println!("gjk=Separated d={distance}"),
            GjkResult::Intersecting => println!(
                "gjk=Intersecting simplex_w={:?}",
                simplex.iter().map(|p| p[0]).collect::<Vec<_>>()
            ),
        }
        println!("epa={:?}", epa_exact_from(&wa, &wb, &simplex));
    }
}

#[cfg(test)]
mod debug_gjk_tri {
    use super::{gjk_closest, GjkResult};
    use crate::shapes::Shape;
    use glam::Vec3;

    /// Бокс (полуразмер 0.5) с низом на 0.393 над треугольником
    /// плоскости y=0.4: дистанция GJK должна быть ≈0.007.
    #[test]
    #[ignore]
    fn debug_gjk_box_triangle() {
        let b = Shape::Box {
            half: Vec3::splat(0.5),
        };
        let world_box = move |d: Vec3| b.support(d) + Vec3::new(0.0, 0.893, 0.0);
        // Верхняя грань платформы: треугольник [3,7,6] из box_trimesh.
        let tri = [
            Vec3::new(-5.0, 0.4, -1.5),
            Vec3::new(-5.0, 0.4, 1.5),
            Vec3::new(5.0, 0.4, 1.5),
        ];
        let tri_support = |d: Vec3| -> Vec3 {
            let mut best = tri[0];
            let mut bd = tri[0].dot(d);
            for &p in &tri[1..] {
                if p.dot(d) > bd {
                    bd = p.dot(d);
                    best = p;
                }
            }
            best
        };
        match gjk_closest(&world_box, &tri_support) {
            GjkResult::Separated {
                distance,
                point_a,
                point_b,
            } => {
                println!("Separated d={distance} pa={point_a:?} pb={point_b:?}");
            }
            GjkResult::Intersecting => println!("Intersecting"),
        }
    }
}
