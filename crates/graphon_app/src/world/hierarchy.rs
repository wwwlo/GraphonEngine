//! Иерархия и трансформы: recompute_hierarchy, мировые/локальные
//! матрицы (set_world_transform*), parent/attach (set_parent, reparent).
//!
//! (этап R4: механический вынос из world.rs без изменения логики)

use super::*;

/// Эйлеров поворот YXZ из матрицы (behaviors: Rotate крутит локальный
/// Эйлер). Обёртка над scene::decompose_trs без заёма.
pub(crate) fn decompose_trs_of(m: &Mat4) -> Vec3 {
    let (_, rot, _) = crate::scene::decompose_trs(*m);
    rot
}

/// Id ноды и всех её потомков (для rebuild_prefab_links: add-патчи).
pub(crate) fn collect_node_ids(node: &GesNode, out: &mut Vec<u64>) {
    out.push(node.id);
    for c in &node.children {
        collect_node_ids(c, out);
    }
}

/// Минимальный модуль компоненты масштаба (та же политика, что у зажима
/// гизмо 24b): нулевая ось делает матрицу вырожденной — декомпозиция
/// отдаёт NaN-поворот, инспектор «залипает» в мусоре, объект исчезает.
pub(crate) const MIN_SCALE: f32 = 0.01;

/// TRS-композиция: T · Ry·Rx·Rz · S (эйлеров порядок YXZ — канонический,
/// обратим с [`crate::scene::decompose_trs`]). Компоненты rotation —
/// (x, y, z) в радианах. Модуль масштаба зажимается снизу [`MIN_SCALE`]
/// (знак-зеркало сохраняется), чтобы ввод «0»/«-0» в поле не портил
/// трансформ необратимо.
pub(crate) fn trs(translation: Vec3, rotation: Vec3, scale: Vec3) -> Mat4 {
    let scale = scale.map(|c| {
        if c.abs() < MIN_SCALE {
            if c < 0.0 {
                -MIN_SCALE
            } else {
                MIN_SCALE
            }
        } else {
            c
        }
    });
    Mat4::from_translation(translation)
        * Mat4::from_rotation_y(rotation.y)
        * Mat4::from_rotation_x(rotation.x)
        * Mat4::from_rotation_z(rotation.z)
        * Mat4::from_scale(scale)
}

impl World {
    /// Скомпозированный мировой трансформ сущности ЛЮБОГО типа по id (v2:
    /// родителем может быть любой тип — резолв идёт по всем 9 пулам).
    /// pub — читает бин graphon_app (инъекция вспышки поверхности в снапшот).
    pub fn world_transform_of(&self, id: u64) -> Option<Mat4> {
        if let Some(o) = self.instances.iter().find(|o| o.id == id) {
            return Some(o.instance.transform);
        }
        if let Some(g) = self.groups.iter().find(|g| g.id == id) {
            return Some(g.transform);
        }
        if let Some(c) = self.cameras.iter().find(|c| c.id == id) {
            return Some(c.transform);
        }
        if let Some(l) = self.lights.iter().find(|l| l.id == id) {
            return Some(l.transform);
        }
        if let Some(e) = self.emitters.iter().find(|e| e.id == id) {
            return Some(e.transform);
        }
        if let Some(p) = self.particles.iter().find(|p| p.id == id) {
            return Some(p.transform);
        }
        if let Some(d) = self.decals.iter().find(|d| d.id == id) {
            return Some(d.snapshot.model);
        }
        if let Some(v) = self.post_volumes.iter().find(|v| v.id == id) {
            return Some(v.transform);
        }
        if let Some(v) = self.fog_volume_nodes.iter().find(|v| v.id == id) {
            return Some(v.transform);
        }
        self.reflection_probe_nodes
            .iter()
            .find(|v| v.id == id)
            .map(|v| v.transform)
    }

    /// Локальная поза и родитель сущности любого иерархического типа.
    /// Используется render-интерполяцией, чтобы fixed-родитель не обрывал
    /// потомков на границе пулов (object/group/camera/FX/volume).
    pub(crate) fn entity_local_parent_of(&self, id: u64) -> Option<(Mat4, Option<u64>)> {
        if let Some(v) = self.instances.iter().find(|v| v.id == id) {
            return Some((v.local, v.parent));
        }
        if let Some(v) = self.groups.iter().find(|v| v.id == id) {
            return Some((v.local, v.parent));
        }
        if let Some(v) = self.cameras.iter().find(|v| v.id == id) {
            return Some((v.local, v.parent));
        }
        if let Some(v) = self.lights.iter().find(|v| v.id == id) {
            return Some((v.local, v.parent));
        }
        if let Some(v) = self.emitters.iter().find(|v| v.id == id) {
            return Some((v.local, v.parent));
        }
        if let Some(v) = self.particles.iter().find(|v| v.id == id) {
            return Some((v.local, v.parent));
        }
        if let Some(v) = self.decals.iter().find(|v| v.id == id) {
            return Some((v.local, v.parent));
        }
        if let Some(v) = self.post_volumes.iter().find(|v| v.id == id) {
            return Some((v.local, v.parent));
        }
        if let Some(v) = self.fog_volume_nodes.iter().find(|v| v.id == id) {
            return Some((v.local, v.parent));
        }
        self.reflection_probe_nodes
            .iter()
            .find(|v| v.id == id)
            .map(|v| (v.local, v.parent))
    }

    /// Мировая матрица родителя сущности любого типа (v2): parent — Option<u64>,
    /// self_id — id самой сущности (сам-себе-родитель трактуется как корень).
    pub(crate) fn entity_parent_world_of(&self, parent: Option<u64>, self_id: u64) -> Option<Mat4> {
        let p = parent?;
        (p != self_id)
            .then(|| ())
            .and_then(|_| self.world_transform_of(p))
    }

    /// Композиция мировых трансформов иерархии (этап 10 + 14a + 35a; v2 —
    /// родителем может быть сущность ЛЮБОГО типа): ссылка на родителя — по
    /// стабильному id (переименования её не ломают). instance.transform /
    /// transform = мир_родителя × local (корни — local как есть).
    /// Вызывается после любой мутации трансформов/структуры; scene_version
    /// НЕ трогает — правки вызывают touch() сами, а update() гоняет это
    /// каждый кадр. prev детей считается от prev родителя (честная velocity
    /// у детей анимированного прыгуна); у корней prev = local (статика).
    /// Прыгун пропускается — его transform/prev пишет update().
    /// Неизвестный родитель и циклы — корень с warn.
    pub fn recompute_hierarchy(&mut self) {
        self.fixed_wheel_tags_version = None;
        // Единая иерархия всех 9 пулов (v2): резолв идёт по плоскому списку
        // узлов, а результаты пишутся обратно по kind. Владеющие копии —
        // заёмов нет.
        let n_obj = self.instances.len();
        let n_groups = self.groups.len();
        struct Node {
            id: u64,
            parent: Option<u64>,
            local: Mat4,
            name_log: String,
        }
        let mut nodes: Vec<Node> = self
            .instances
            .iter()
            .enumerate()
            .map(|(_i, o)| Node {
                id: o.id,
                parent: o.parent,
                local: o.local,
                name_log: o.name.clone(),
            })
            .collect();
        nodes.extend(self.groups.iter().enumerate().map(|(_i, g)| Node {
            id: g.id,
            parent: g.parent,
            local: g.local,
            name_log: g.name.clone(),
        }));
        // Камеры (35a) и листья этапа 39 (свет/звук/частицы/декали/вольюмы)
        // в общем проходе наравне с объектами — v2: их id в by_id, чьим-то
        // родителем может стать любой тип.
        nodes.extend(self.cameras.iter().enumerate().map(|(_i, c)| Node {
            id: c.id,
            parent: c.parent,
            local: c.local,
            name_log: c.name.clone(),
        }));
        // Листья 39: композит пишется обратно в transform (у декали — в
        // snapshot.model/inv_model); prev у листьев не нужен (velocity
        // только у мешей) — дублируем transform.
        nodes.extend(self.lights.iter().enumerate().map(|(_i, l)| Node {
            id: l.id,
            parent: l.parent,
            local: l.local,
            name_log: l.name.clone(),
        }));
        nodes.extend(self.emitters.iter().enumerate().map(|(_i, e)| Node {
            id: e.id,
            parent: e.parent,
            local: e.local,
            name_log: e.name.clone(),
        }));
        nodes.extend(self.particles.iter().enumerate().map(|(_i, p)| Node {
            id: p.id,
            parent: p.parent,
            local: p.local,
            name_log: p.name.clone(),
        }));
        nodes.extend(self.decals.iter().enumerate().map(|(_i, d)| Node {
            id: d.id,
            parent: d.parent,
            local: d.local,
            name_log: format!("Декаль {}", d.id),
        }));
        nodes.extend(self.post_volumes.iter().enumerate().map(|(_i, v)| Node {
            id: v.id,
            parent: v.parent,
            local: v.local,
            name_log: v.name.clone(),
        }));
        // Туманные объёмы: те же листья (центр сферы = мировой pos).
        nodes.extend(
            self.fog_volume_nodes
                .iter()
                .enumerate()
                .map(|(_i, v)| Node {
                    id: v.id,
                    parent: v.parent,
                    local: v.local,
                    name_log: v.name.clone(),
                }),
        );
        // Reflection-пробы: листья, позиция захвата = мировой pos.
        nodes.extend(
            self.reflection_probe_nodes
                .iter()
                .enumerate()
                .map(|(_i, v)| Node {
                    id: v.id,
                    parent: v.parent,
                    local: v.local,
                    name_log: v.name.clone(),
                }),
        );
        let total = nodes.len();
        // by_id: id → позиция в плоском списке (v2 — все 9 пулов: любой тип
        // может быть родителем).
        let mut by_id = std::mem::take(&mut self.hierarchy_ordinals);
        by_id.clear();
        by_id.extend(nodes.iter().enumerate().map(|(slot, n)| (n.id, slot)));
        let mut resolved = vec![false; total];
        let mut worlds = vec![Mat4::IDENTITY; total];
        let mut prevs = vec![Mat4::IDENTITY; total];
        // Родители обрабатываются раньше детей: резолв проходами (родитель
        // готов, только если уже скомпозирован — его мир читают дети).
        for _ in 0..=total {
            let mut progressed = false;
            for i in 0..total {
                if resolved[i] {
                    continue;
                }
                let (pw, pp, ready) = match nodes[i].parent {
                    None => (None, None, true),
                    Some(p) if p == nodes[i].id => (None, None, true), // сам себе родитель
                    Some(p) => match by_id.get(&p).copied() {
                        Some(pi) if resolved[pi] => (Some(worlds[pi]), Some(prevs[pi]), true),
                        Some(_) => (None, None, false), // родитель ещё не готов
                        None => (None, None, true),     // родителя нет — корень
                    },
                };
                if !ready {
                    continue;
                }
                let local = nodes[i].local;
                worlds[i] = pw.map_or(local, |pw| pw * local);
                prevs[i] = pp.map_or(local, |pp| pp * local);
                resolved[i] = true;
                progressed = true;
            }
            if !progressed {
                break;
            }
        }
        // Неразрешённые (цикл A→B→A) — корни: трансформы не должны остаться
        // несинхронизированными с local.
        for i in 0..total {
            if !resolved[i] {
                log::warn!(
                    "«{}»: цикл в иерархии — узел трактуется как корень",
                    nodes[i].name_log
                );
                worlds[i] = nodes[i].local;
                prevs[i] = nodes[i].local;
            }
        }
        for (i, o) in self.instances.iter_mut().enumerate() {
            o.instance.transform = worlds[i];
            // prev скриптодвижимого объекта в Play — собственность
            // симуляции: bg_set_position/bg_rotate пишут его для velocity,
            // перезапись из local стёрла бы движение (хоппер-ветка прежнего
            // hopper_index защищала ровно это). Вне Play скрипт молчит —
            // prev живёт обычной жизнью (драг не оставляет хвост velocity).
            if !(self.playing && !o.behavior_graph.is_empty()) {
                o.instance.prev_transform = prevs[i];
            }
        }
        for (i, g) in self.groups.iter_mut().enumerate() {
            g.transform = worlds[n_obj + i];
            g.prev_transform = prevs[n_obj + i];
        }
        // Камеры (35a): композированный мир; prev у камеры нет.
        let base_cam = n_obj + n_groups;
        for (i, c) in self.cameras.iter_mut().enumerate() {
            c.transform = worlds[base_cam + i];
        }
        // Листья этапа 39: композит в transform (декаль — в snapshot,
        // inv_model переобновляется заодно).
        let mut base = base_cam + self.cameras.len();
        for (i, l) in self.lights.iter_mut().enumerate() {
            l.transform = worlds[base + i];
        }
        base += self.lights.len();
        for (i, e) in self.emitters.iter_mut().enumerate() {
            e.transform = worlds[base + i];
        }
        base += self.emitters.len();
        for (i, p) in self.particles.iter_mut().enumerate() {
            p.transform = worlds[base + i];
        }
        base += self.particles.len();
        for (i, d) in self.decals.iter_mut().enumerate() {
            let m = worlds[base + i];
            d.snapshot.model = m;
            d.snapshot.inv_model = m.inverse();
        }
        base += self.decals.len();
        for (i, v) in self.post_volumes.iter_mut().enumerate() {
            v.transform = worlds[base + i];
        }
        base += self.post_volumes.len();
        for (i, v) in self.fog_volume_nodes.iter_mut().enumerate() {
            v.transform = worlds[base + i];
        }
        base += self.fog_volume_nodes.len();
        for (i, v) in self.reflection_probe_nodes.iter_mut().enumerate() {
            v.transform = worlds[base + i];
        }
        if !self.emitters.is_empty() { self.hierarchy_ordinals = by_id; }
    }

    /// Мировой трансформ из правки редактора (гизмо, инспектор): переводится
    /// в локальную систему (мир_родителя⁻¹ × мир), дети перекопозируются.
    pub fn set_world_transform(&mut self, idx: usize, world: Mat4) {
        let (parent, id) = match self.instances.get(idx) {
            Some(o) => (o.parent, o.id),
            None => (None, 0),
        };
        let local = match self.entity_parent_world_of(parent, id) {
            Some(pw) => pw.inverse() * world,
            None => world,
        };
        if let Some(o) = self.instances.get_mut(idx) {
            o.local = local;
        }
        self.recompute_hierarchy();
    }

    /// То же для пустышки (этап 20): дети (объекты/пустышки) едут вместе.
    pub fn set_group_world_transform(&mut self, idx: usize, world: Mat4) {
        let (parent, id) = match self.groups.get(idx) {
            Some(g) => (g.parent, g.id),
            None => (None, 0),
        };
        let local = match self.entity_parent_world_of(parent, id) {
            Some(pw) => pw.inverse() * world,
            None => world,
        };
        if let Some(g) = self.groups.get_mut(idx) {
            g.local = local;
        }
        self.recompute_hierarchy();
    }

    /// То же для камеры (этап 21 → 35a): мировой трансформ переводится в
    /// локальную систему родителя, recompute докомпонирует иерархию.
    pub fn set_camera_world_transform(&mut self, idx: usize, world_m: Mat4) {
        let (parent, id) = match self.cameras.get(idx) {
            Some(c) => (c.parent, c.id),
            None => (None, 0),
        };
        let local = match self.entity_parent_world_of(parent, id) {
            Some(pw) => pw.inverse() * world_m,
            None => world_m,
        };
        if let Some(c) = self.cameras.get_mut(idx) {
            c.local = local;
        }
        self.recompute_hierarchy();
    }

    /// Мульти-применение мировых трансформов (этап 25c): пачка правок
    /// гизмо с ОДНИМ recompute_hierarchy на всех — N вызовов
    /// set_world_transform давали бы N полных пересчётов иерархии за кадр
    /// драга. Предполагается, что предки из пачки в ней же отсутствуют
    /// (фильтр мульти-драга) — порядок пар не важен.
    pub fn set_world_transform_batch(&mut self, items: &[(EntitySlot, Mat4)]) {
        for (slot, m) in items {
            match *slot {
                EntitySlot::Object(i) => {
                    let (parent, id) = match self.instances.get(i) {
                        Some(o) => (o.parent, o.id),
                        None => continue,
                    };
                    let local = match self.entity_parent_world_of(parent, id) {
                        Some(pw) => pw.inverse() * *m,
                        None => *m,
                    };
                    if let Some(o) = self.instances.get_mut(i) {
                        o.local = local;
                    }
                }
                EntitySlot::Group(i) => {
                    let (parent, id) = match self.groups.get(i) {
                        Some(g) => (g.parent, g.id),
                        None => continue,
                    };
                    let local = match self.entity_parent_world_of(parent, id) {
                        Some(pw) => pw.inverse() * *m,
                        None => *m,
                    };
                    if let Some(g) = self.groups.get_mut(i) {
                        g.local = local;
                    }
                }
                EntitySlot::Camera(i) => {
                    let (parent, id) = match self.cameras.get(i) {
                        Some(c) => (c.parent, c.id),
                        None => continue,
                    };
                    let local = match self.entity_parent_world_of(parent, id) {
                        Some(pw) => pw.inverse() * *m,
                        None => *m,
                    };
                    if let Some(c) = self.cameras.get_mut(i) {
                        c.local = local;
                    }
                }
                // Листья (39): мир переводится в локальную систему родителя,
                // как у камер — recompute в конце пачки докомпонирует иерархию.
                // Гизмо теперь у всех листьев, включая «привязанных» (родитель —
                // полноценный, правка локальной позы легитимна).
                EntitySlot::Light(i) => {
                    let (parent, id) = match self.lights.get(i) {
                        Some(l) => (l.parent, l.id),
                        None => continue,
                    };
                    let local = match self.entity_parent_world_of(parent, id) {
                        Some(pw) => pw.inverse() * *m,
                        None => *m,
                    };
                    if let Some(l) = self.lights.get_mut(i) {
                        l.local = local;
                    }
                }
                EntitySlot::Emitter(i) => {
                    let (parent, id) = match self.emitters.get(i) {
                        Some(e) => (e.parent, e.id),
                        None => continue,
                    };
                    let local = match self.entity_parent_world_of(parent, id) {
                        Some(pw) => pw.inverse() * *m,
                        None => *m,
                    };
                    if let Some(e) = self.emitters.get_mut(i) {
                        e.local = local;
                    }
                }
                EntitySlot::Particles(i) => {
                    let (parent, id) = match self.particles.get(i) {
                        Some(p) => (p.parent, p.id),
                        None => continue,
                    };
                    let local = match self.entity_parent_world_of(parent, id) {
                        Some(pw) => pw.inverse() * *m,
                        None => *m,
                    };
                    if let Some(p) = self.particles.get_mut(i) {
                        p.local = local;
                    }
                }
                EntitySlot::Decal(i) => {
                    let (parent, id) = match self.decals.get(i) {
                        Some(d) => (d.parent, d.id),
                        None => continue,
                    };
                    let local = match self.entity_parent_world_of(parent, id) {
                        Some(pw) => pw.inverse() * *m,
                        None => *m,
                    };
                    if let Some(d) = self.decals.get_mut(i) {
                        d.local = local;
                    }
                }
                EntitySlot::PostVolume(i) => {
                    let (parent, id) = match self.post_volumes.get(i) {
                        Some(v) => (v.parent, v.id),
                        None => continue,
                    };
                    let local = match self.entity_parent_world_of(parent, id) {
                        Some(pw) => pw.inverse() * *m,
                        None => *m,
                    };
                    if let Some(v) = self.post_volumes.get_mut(i) {
                        v.local = local;
                    }
                }
                EntitySlot::FogVolume(i) => {
                    let (parent, id) = match self.fog_volume_nodes.get(i) {
                        Some(v) => (v.parent, v.id),
                        None => continue,
                    };
                    let local = match self.entity_parent_world_of(parent, id) {
                        Some(pw) => pw.inverse() * *m,
                        None => *m,
                    };
                    if let Some(v) = self.fog_volume_nodes.get_mut(i) {
                        v.local = local;
                    }
                }
                EntitySlot::ReflectionProbe(i) => {
                    let (parent, id) = match self.reflection_probe_nodes.get(i) {
                        Some(v) => (v.parent, v.id),
                        None => continue,
                    };
                    let local = match self.entity_parent_world_of(parent, id) {
                        Some(pw) => pw.inverse() * *m,
                        None => *m,
                    };
                    if let Some(v) = self.reflection_probe_nodes.get_mut(i) {
                        v.local = local;
                    }
                }
            }
        }
        self.recompute_hierarchy();
    }

    /// Отвязка ВСЕХ детей сущности `id` при её удалении (v2: дети — любого
    /// типа, родителем-источником тоже может быть любой тип; 35a камеры, 39
    /// свет/звук/частицы/декали): мировая запекается в local, родитель
    /// сбрасывается — сущности остаются на месте.
    pub(crate) fn detach_children_of(&mut self, id: u64) {
        for o in &mut self.instances {
            if o.parent == Some(id) {
                o.local = o.instance.transform;
                o.parent = None;
            }
        }
        for g in &mut self.groups {
            if g.parent == Some(id) {
                g.local = g.transform;
                g.parent = None;
            }
        }
        for c in &mut self.cameras {
            if c.parent == Some(id) {
                c.local = c.transform;
                c.parent = None;
            }
        }
        for l in &mut self.lights {
            if l.parent == Some(id) {
                l.local = l.transform;
                l.parent = None;
            }
        }
        for e in &mut self.emitters {
            if e.parent == Some(id) {
                e.local = e.transform;
                e.parent = None;
            }
        }
        for p in &mut self.particles {
            if p.parent == Some(id) {
                p.local = p.transform;
                p.parent = None;
            }
        }
        for d in &mut self.decals {
            if d.parent == Some(id) {
                d.local = d.snapshot.model;
                d.parent = None;
            }
        }
        for v in &mut self.post_volumes {
            if v.parent == Some(id) {
                v.local = v.transform;
                v.parent = None;
            }
        }
        for v in &mut self.fog_volume_nodes {
            if v.parent == Some(id) {
                v.local = v.transform;
                v.parent = None;
            }
        }
        for v in &mut self.reflection_probe_nodes {
            if v.parent == Some(id) {
                v.local = v.transform;
                v.parent = None;
            }
        }
    }

    /// Смена родителя объекта (attach/detach, этап 10 + 14a): мировой
    /// трансформ СОХРАНЯЕТСЯ. Родитель — стабильный id любой сущности (v2).
    pub fn set_parent(&mut self, idx: usize, parent: Option<u64>) -> Result<(), String> {
        let Some(o) = self.instances.get(idx) else {
            return Err("индекс вне сцены".into());
        };
        self.reparent(o.id, parent)
    }

    /// То же для пустышки (этап 20).
    pub fn set_parent_group(&mut self, idx: usize, parent: Option<u64>) -> Result<(), String> {
        let Some(g) = self.groups.get(idx) else {
            return Err("индекс вне сцены".into());
        };
        self.reparent(g.id, parent)
    }

    /// То же для камеры (35a): родитель — объект/пустышка, мировой
    /// трансформ сохраняется.
    pub fn set_parent_camera(&mut self, idx: usize, parent: Option<u64>) -> Result<(), String> {
        let Some(c) = self.cameras.get(idx) else {
            return Err("индекс вне сцены".into());
        };
        self.reparent(c.id, parent)
    }

    /// То же для света (39).
    pub fn set_parent_light(&mut self, idx: usize, parent: Option<u64>) -> Result<(), String> {
        let Some(l) = self.lights.get(idx) else {
            return Err("индекс вне сцены".into());
        };
        self.reparent(l.id, parent)
    }

    /// То же для эмиттера звука (39; бывший attach).
    pub fn set_parent_emitter(&mut self, idx: usize, parent: Option<u64>) -> Result<(), String> {
        let Some(e) = self.emitters.get(idx) else {
            return Err("индекс вне сцены".into());
        };
        self.reparent(e.id, parent)
    }

    /// То же для партикл-системы (39).
    pub fn set_parent_particles(&mut self, idx: usize, parent: Option<u64>) -> Result<(), String> {
        let Some(p) = self.particles.get(idx) else {
            return Err("индекс вне сцены".into());
        };
        self.reparent(p.id, parent)
    }

    /// То же для декали (39).
    pub fn set_parent_decal(&mut self, idx: usize, parent: Option<u64>) -> Result<(), String> {
        let Some(d) = self.decals.get(idx) else {
            return Err("индекс вне сцены".into());
        };
        self.reparent(d.id, parent)
    }

    /// То же для пост-вольюма: родитель — объект/пустышка, мировой
    /// трансформ сохраняется.
    pub fn set_parent_post_volume(
        &mut self,
        idx: usize,
        parent: Option<u64>,
    ) -> Result<(), String> {
        let Some(v) = self.post_volumes.get(idx) else {
            return Err("индекс вне сцены".into());
        };
        self.reparent(v.id, parent)
    }

    /// То же для туманного объёма: родитель — объект/пустышка, мировой
    /// трансформ сохраняется.
    pub fn set_parent_fog_volume(&mut self, idx: usize, parent: Option<u64>) -> Result<(), String> {
        let Some(v) = self.fog_volume_nodes.get(idx) else {
            return Err("индекс вне сцены".into());
        };
        self.reparent(v.id, parent)
    }

    /// То же для reflection-пробы: родитель — объект/пустышка, мировой
    /// трансформ сохраняется.
    pub fn set_parent_reflection_probe(
        &mut self,
        idx: usize,
        parent: Option<u64>,
    ) -> Result<(), String> {
        let Some(v) = self.reflection_probe_nodes.get(idx) else {
            return Err("индекс вне сцены".into());
        };
        self.reparent(v.id, parent)
    }

    /// Единый reparent по стабильному id: источник — любая сущность; v2 —
    /// родителем может быть сущность ЛЮБОГО типа (свет/камера/лист ведут
    /// своих детей). Отказы: сам себе родитель, несуществующий родитель,
    /// префаб-связанность любой из сторон, цикл (новый родитель — потомок
    /// источника). Мировой трансформ источника сохраняется.
    pub(crate) fn reparent(&mut self, id: u64, parent: Option<u64>) -> Result<(), String> {
        // Источник и его мировой трансформ (по виду).
        let (name, world) = if let Some(o) = self.instances.iter().find(|o| o.id == id) {
            (o.name.clone(), o.instance.transform)
        } else if let Some(g) = self.groups.iter().find(|g| g.id == id) {
            (g.name.clone(), g.transform)
        } else if let Some(c) = self.cameras.iter().find(|c| c.id == id) {
            (c.name.clone(), c.transform)
        } else if let Some(l) = self.lights.iter().find(|l| l.id == id) {
            (l.name.clone(), l.transform)
        } else if let Some(e) = self.emitters.iter().find(|e| e.id == id) {
            (e.name.clone(), e.transform)
        } else if let Some(p) = self.particles.iter().find(|p| p.id == id) {
            (p.name.clone(), p.transform)
        } else if let Some(d) = self.decals.iter().find(|d| d.id == id) {
            (format!("Декаль {id}"), d.snapshot.model)
        } else if let Some(v) = self.post_volumes.iter().find(|v| v.id == id) {
            (v.name.clone(), v.transform)
        } else if let Some(v) = self.fog_volume_nodes.iter().find(|v| v.id == id) {
            (v.name.clone(), v.transform)
        } else if let Some(v) = self.reflection_probe_nodes.iter().find(|v| v.id == id) {
            (v.name.clone(), v.transform)
        } else {
            return Err("индекс вне сцены".into());
        };
        if parent == Some(id) {
            return Err("узел не может быть родителем самому себе".into());
        }
        // Родитель — существующая сущность любого из 9 пулов (v2);
        // несуществующий id — отказ: reparent в «висячий» узел это баг.
        if let Some(p) = parent {
            if !self.entity_exists(p) {
                return Err("родителем может быть только существующая сущность".into());
            }
        }
        // Префаб-инстансы (14b): структура шаблона не переприкрепляется —
        // только патчи/revert (reparent-патча в 14b нет).
        if self.prefab_links.contains_key(&id)
            || parent.is_some_and(|p| self.prefab_links.contains_key(&p))
        {
            return Err(
                "структуру префаб-инстанса нельзя менять прикреплением — патчи/revert".into(),
            );
        }
        if let Some(p) = parent {
            // Цикл: идти по предкам нового родителя (v2 — предки любых
            // типов через parent_of_id).
            let mut cur = Some(p);
            let mut steps = 0;
            let total = self.total_entities();
            while let Some(cid) = cur {
                if cid == id {
                    return Err(format!("цикл: id {p} — потомок «{name}»"));
                }
                steps += 1;
                if steps > total {
                    break;
                }
                cur = self.parent_of_id(cid);
            }
        }
        // Запись: parent + локальная система (мир родителя⁻¹ × мир) —
        // единый путь для всех 9 пулов (v2).
        macro_rules! put {
            ($vec:ident) => {
                if let Some(idx) = self.$vec.iter().position(|x| x.id == id) {
                    let pw = self.entity_parent_world_of(parent, id);
                    self.$vec[idx].parent = parent;
                    self.$vec[idx].local = match pw {
                        Some(pw) => pw.inverse() * world,
                        None => world,
                    };
                    return Ok(());
                }
            };
        }
        put!(instances);
        put!(groups);
        put!(cameras);
        put!(lights);
        put!(emitters);
        put!(particles);
        put!(decals);
        put!(post_volumes);
        put!(fog_volume_nodes);
        put!(reflection_probe_nodes);
        self.recompute_hierarchy();
        self.touch();
        Ok(())
    }

    // ─── Префабы (этап 14b) ──────────────────────────────────────────────
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::SceneData;

    #[test]
    fn light_follows_parent_and_spot_inherits_rotation() {
        let mut world = World::from_scene(&SceneData::demo());
        let host_id = world.instances[0].id;
        let local = Mat4::from_translation(Vec3::ONE);
        world.lights.clear();
        world.lights.push(crate::world::PointLight {
            id: 700,
            name: "лампа".into(),
            parent: Some(host_id),
            local,
            transform: local,
            color: Vec3::ONE,
            intensity: 1.0,
            radius: 4.0,
            pulse: 1.0,
            spot: Some(crate::world::SpotParams {
                yaw: 0.0,
                pitch: -90.0,
                angle_deg: 30.0,
                softness: 0.5,
            }),
            cast_shadows: false,
            ..Default::default()
        });
        world.instances[0].local = Mat4::from_rotation_z(std::f32::consts::FRAC_PI_2);
        world.recompute_hierarchy();

        // Позиция = хозяин × local (перенос хозяина + локальный).
        let expected = world.instances[0].instance.transform * local;
        assert!(
            world.lights[0].transform.abs_diff_eq(expected, 1e-4),
            "композит света"
        );

        // Ось конуса «вниз» локально → Rz(+90°) уводит её в +X.
        let dir = world.lights[0].spot_world_dir().expect("прожектор");
        assert!(
            dir.x > 0.99 && dir.y.abs() < 0.01,
            "ось наследует поворот, {dir}"
        );
    }

    #[test]
    fn reparent_light_keeps_world_and_accepts_leaf_parent() {
        let mut world = World::from_scene(&SceneData::demo());
        let host_idx = 0;
        let host_id = world.instances[host_idx].id;
        let light_idx = world.lights.len();
        let local = Mat4::from_translation(vec3(3.0, 1.0, 0.0));
        world.lights.push(crate::world::PointLight {
            id: 701,
            name: "бродяга".into(),
            parent: None,
            local,
            transform: local,
            color: Vec3::ONE,
            intensity: 1.0,
            radius: 4.0,
            pulse: 1.0,
            spot: None,
            cast_shadows: false,
            ..Default::default()
        });
        world.recompute_hierarchy();
        let world_before = world.lights[light_idx].position();

        // Прицеп к объекту: мировая сохраняется, local пересчитан.
        world
            .set_parent_light(light_idx, Some(host_id))
            .expect("attach");
        assert!(world.lights[light_idx]
            .position()
            .abs_diff_eq(world_before, 1e-4));

        // Отцеп в корень: мировая снова сохраняется.
        world.set_parent_light(light_idx, None).expect("detach");
        assert!(world.lights[light_idx]
            .position()
            .abs_diff_eq(world_before, 1e-4));
        assert_eq!(
            world.lights[light_idx].local.w_axis.truncate(),
            world_before
        );

        // v2: объект под светом (свет уже корень) — легально, мир сохраняется.
        let obj_before = world.instances[0].instance.transform.w_axis.truncate();
        world
            .set_parent(0, Some(701))
            .expect("объект под светом (v2)");
        assert!(
            world.instances[0]
                .instance
                .transform
                .w_axis
                .truncate()
                .abs_diff_eq(obj_before, 1e-4),
            "репарент под свет сохранил мировую"
        );
    }

    #[test]
    fn deleting_host_detaches_leaf_children_in_place() {
        let mut world = World::from_scene(&SceneData::demo());
        let host_idx = 0;
        let host_id = world.instances[host_idx].id;
        let local = Mat4::from_translation(vec3(1.0, 2.0, 3.0));
        world.lights.push(crate::world::PointLight {
            id: 702,
            name: "на П lifecycle".into(),
            parent: Some(host_id),
            local,
            transform: local,
            color: Vec3::ONE,
            intensity: 1.0,
            radius: 4.0,
            pulse: 1.0,
            spot: None,
            cast_shadows: false,
            ..Default::default()
        });
        world.recompute_hierarchy();
        let before = world.lights[0].position();

        // Хост уезжает вместе с ребёнком (композит), затем удаляется —
        // detach_children_of запекает мировую в local.
        world.instances[host_idx].local = Mat4::from_translation(vec3(10.0, 0.0, 0.0));
        world.recompute_hierarchy();
        world.detach_children_of(host_id);
        assert_eq!(world.lights[0].parent, None, "отцеплен");
        assert!(world.lights[0]
            .position()
            .abs_diff_eq(world.lights[0].transform.w_axis.truncate(), 1e-5));
        let _ = before;
    }

    /// v2-цепочка: объект под светом едет со светом; «удаление» света-хоста
    /// запекает мир ребёнку (detach_children_of покрывает объекты как детей).
    #[test]
    fn light_hosts_object_children_v2() {
        let mut world = World::from_scene(&SceneData::demo());
        let light_idx = world.lights.len();
        world.lights.push(crate::world::PointLight {
            id: 703,
            name: "лампа-хост".into(),
            parent: None,
            local: Mat4::IDENTITY,
            transform: Mat4::IDENTITY,
            color: Vec3::ONE,
            intensity: 1.0,
            radius: 4.0,
            pulse: 1.0,
            spot: None,
            cast_shadows: false,
            ..Default::default()
        });
        world.recompute_hierarchy();
        let light_id = world.lights[light_idx].id;

        world
            .set_parent(0, Some(light_id))
            .expect("объект под светом");
        // Свет уезжает — объект едет с ним (композит сквозь лист-родителя).
        world.lights[light_idx].local = Mat4::from_translation(vec3(5.0, 0.0, 0.0));
        world.recompute_hierarchy();
        let expected = world.lights[light_idx].transform * world.instances[0].local;
        assert!(
            world.instances[0]
                .instance
                .transform
                .abs_diff_eq(expected, 1e-4),
            "объект следует за светом-родителем"
        );

        // «Удаление» света: дети (объекты) остаются на месте.
        world.detach_children_of(light_id);
        assert_eq!(world.instances[0].parent, None, "дети отвязаны");
        assert!(
            world.instances[0]
                .instance
                .transform
                .abs_diff_eq(world.instances[0].local, 1e-5),
            "мир запечён в local"
        );
    }

    /// Цикл через лист-родителя (v2): reparent отказывает, данные не тронуты.
    #[test]
    fn reparent_rejects_cycle_through_leaf() {
        let mut world = World::from_scene(&SceneData::demo());
        let obj_idx = 0;
        let obj_id = world.instances[obj_idx].id;
        let light_idx = world.lights.len();
        world.lights.push(crate::world::PointLight {
            id: 704,
            name: "свет-потомок".into(),
            parent: None,
            local: Mat4::IDENTITY,
            transform: Mat4::IDENTITY,
            color: Vec3::ONE,
            intensity: 1.0,
            radius: 4.0,
            pulse: 1.0,
            spot: None,
            cast_shadows: false,
            ..Default::default()
        });
        world.recompute_hierarchy();
        let light_id = world.lights[light_idx].id;
        world
            .set_parent_light(light_idx, Some(obj_id))
            .expect("свет под объектом");
        assert!(
            world.set_parent(obj_idx, Some(light_id)).is_err(),
            "цикл объект→свет→объект отклонён"
        );
        // Отказ не портит данные: объект остался корнем, свет — под ним.
        assert_eq!(world.instances[obj_idx].parent, None, "объект — корень");
        assert_eq!(
            world.lights[light_idx].parent,
            Some(obj_id),
            "свет остался под объектом"
        );
    }
}
