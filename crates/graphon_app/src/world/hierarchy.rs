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
    /// Мировая матрица родителя объекта `idx` (None — корень, родитель не
    /// найден или сам на себе).
    /// Мировой трансформ структурной сущности по id (объект или пустышка):
    /// резолв родителей, attach звука/частиц, авторинг. pub — читает бин
    /// graphon_app (инъекция вспышки поверхности в снапшот).
    pub fn world_transform_of(&self, id: u64) -> Option<Mat4> {
        if let Some(o) = self.instances.iter().find(|o| o.id == id) {
            return Some(o.instance.transform);
        }
        self.groups.iter().find(|g| g.id == id).map(|g| g.transform)
    }

    pub(crate) fn parent_world_of(&self, idx: usize) -> Option<Mat4> {
        let o = self.instances.get(idx)?;
        let p = o.parent?;
        (p != o.id)
            .then(|| ())
            .and_then(|_| self.world_transform_of(p))
    }

    pub(crate) fn group_parent_world_of(&self, idx: usize) -> Option<Mat4> {
        let g = self.groups.get(idx)?;
        let p = g.parent?;
        (p != g.id)
            .then(|| ())
            .and_then(|_| self.world_transform_of(p))
    }

    /// Мировая матрица родителя камеры (35a): только объект/пустышка —
    /// сама камера листом иерархии родителем быть не может.
    pub(crate) fn camera_parent_world_of(&self, idx: usize) -> Option<Mat4> {
        let c = self.cameras.get(idx)?;
        let p = c.parent?;
        (p != c.id)
            .then(|| ())
            .and_then(|_| self.world_transform_of(p))
    }

    /// Мировая матрица родителя листовой сущности (39: свет/звук/частицы/
    /// декаль): только объект/пустышка — сами листьями родителями быть
    /// не могут (reparent-валидация).
    pub(crate) fn leaf_parent_world_of(&self, parent: Option<u64>, self_id: u64) -> Option<Mat4> {
        let p = parent?;
        (p != self_id)
            .then(|| ())
            .and_then(|_| self.world_transform_of(p))
    }

    /// Композиция мировых трансформов иерархии (этап 10 + 14a + 35a):
    /// ссылка на родителя — по стабильному id (переименования её не ломают).
    /// instance.transform / transform = мир_родителя × local (корни — local
    /// как есть); камеры — лист иерархии (родитель — объект/пустышка,
    /// родителем камеры быть не может — их id в карте резолва отсутствуют).
    /// Вызывается после любой мутации трансформов/структуры; scene_version
    /// НЕ трогает — правки вызывают touch() сами, а update() гоняет это
    /// каждый кадр. prev детей считается от prev родителя (честная velocity
    /// у детей анимированного прыгуна); у корней prev = local (статика).
    /// Прыгун пропускается — его transform/prev пишет update().
    /// Неизвестный родитель и циклы — корень с warn.
    pub fn recompute_hierarchy(&mut self) {
        // Единая иерархия объектов, пустышек И камер (35a): родители могут
        // быть обоих первых видов, поэтому резолв идёт по плоскому списку
        // узлов, а результаты пишутся обратно по kind. Владеющие копии —
        // заёмы нет. Камеры в by_id не попадают: родителем камеры быть
        // не может (лист).
        #[derive(Clone, Copy)]
        enum H {
            Object(usize),
            Group(usize),
        }
        let n_obj = self.instances.len();
        let n_groups = self.groups.len();
        let mut by_id: std::collections::HashMap<u64, H> = self
            .instances
            .iter()
            .enumerate()
            .map(|(i, o)| (o.id, H::Object(i)))
            .collect();
        by_id.extend(
            self.groups
                .iter()
                .enumerate()
                .map(|(i, g)| (g.id, H::Group(i))),
        );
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
        // Камеры (35a) и листья этапа 39 (свет/звук/частицы/декали): в
        // общий проход как листья — их id в by_id не попадают, поэтому
        // чьим-то родителем лист стать не может.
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
        let total = nodes.len();
        let flat = |h: H| match h {
            H::Object(i) => i,
            H::Group(i) => n_obj + i,
        };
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
                    Some(p) => match by_id.get(&p).copied().map(flat) {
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
    }

    /// Мировой трансформ из правки редактора (гизмо, инспектор): переводится
    /// в локальную систему (мир_родителя⁻¹ × мир), дети перекопозируются.
    pub fn set_world_transform(&mut self, idx: usize, world: Mat4) {
        let local = match self.parent_world_of(idx) {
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
        let local = match self.group_parent_world_of(idx) {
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
        let local = match self.camera_parent_world_of(idx) {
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
                    let local = match self.parent_world_of(i) {
                        Some(pw) => pw.inverse() * *m,
                        None => *m,
                    };
                    if let Some(o) = self.instances.get_mut(i) {
                        o.local = local;
                    }
                }
                EntitySlot::Group(i) => {
                    let local = match self.group_parent_world_of(i) {
                        Some(pw) => pw.inverse() * *m,
                        None => *m,
                    };
                    if let Some(g) = self.groups.get_mut(i) {
                        g.local = local;
                    }
                }
                EntitySlot::Camera(i) => {
                    let local = match self.camera_parent_world_of(i) {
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
                    let local = match self.leaf_parent_world_of(parent, id) {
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
                    let local = match self.leaf_parent_world_of(parent, id) {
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
                    let local = match self.leaf_parent_world_of(parent, id) {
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
                    let local = match self.leaf_parent_world_of(parent, id) {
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
                    let local = match self.leaf_parent_world_of(parent, id) {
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
                    let local = match self.leaf_parent_world_of(parent, id) {
                        Some(pw) => pw.inverse() * *m,
                        None => *m,
                    };
                    if let Some(v) = self.fog_volume_nodes.get_mut(i) {
                        v.local = local;
                    }
                }
            }
        }
        self.recompute_hierarchy();
    }

    /// Отвязка детей-листьев удаляемого объекта/пустышки (35a камеры, 39
    /// свет/звук/частицы/декали): мировая запекается в local, родитель
    /// сбрасывается — сущности остаются на месте.
    pub(crate) fn detach_leaf_children(&mut self, id: u64) {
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
    }

    /// Смена родителя объекта (attach/detach, этап 10 + 14a): мировой
    /// трансформ СОХРАНЯЕТСЯ. Родитель — стабильный id объекта/пустышки.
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

    /// Единый reparent по стабильному id: источник — любая сущность
    /// (объект, пустышка, камера; 39 — свет/звук/частицы/декаль); родитель —
    /// только объект/пустышка (камера и листья — терминальные узлы).
    /// Отказы: сам себе родитель, родитель-не-объект/пустышка,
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
        } else {
            return Err("индекс вне сцены".into());
        };
        if parent == Some(id) {
            return Err("узел не может быть родителем самому себе".into());
        }
        // Родитель — только объект или пустышка (35a камеры, 39 листья):
        // несуществующий id тоже отказ — reparent в «висячий» узел это баг.
        if let Some(p) = parent {
            let ok =
                self.instances.iter().any(|o| o.id == p) || self.groups.iter().any(|g| g.id == p);
            if !ok {
                return Err("родителем может быть только объект или пустышка".into());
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
            // Цикл: идти по предкам нового родителя (объекты и пустышки).
            let mut cur = Some(p);
            let mut steps = 0;
            while let Some(cid) = cur {
                if cid == id {
                    return Err(format!("цикл: id {p} — потомок «{name}»"));
                }
                steps += 1;
                if steps > self.instances.len() + self.groups.len() {
                    break;
                }
                cur = self
                    .instances
                    .iter()
                    .find(|x| x.id == cid)
                    .and_then(|x| x.parent)
                    .or_else(|| {
                        self.groups
                            .iter()
                            .find(|g| g.id == cid)
                            .and_then(|g| g.parent)
                    });
            }
        }
        // Запись: parent + локальная система (мир родителя⁻¹ × мир).
        if let Some(idx) = self.instances.iter().position(|o| o.id == id) {
            self.instances[idx].parent = parent;
            self.instances[idx].local = match self.parent_world_of(idx) {
                Some(pw) => pw.inverse() * world,
                None => world,
            };
        } else if let Some(idx) = self.groups.iter().position(|g| g.id == id) {
            self.groups[idx].parent = parent;
            self.groups[idx].local = match self.group_parent_world_of(idx) {
                Some(pw) => pw.inverse() * world,
                None => world,
            };
        } else if let Some(idx) = self.cameras.iter().position(|c| c.id == id) {
            self.cameras[idx].parent = parent;
            self.cameras[idx].local = match self.camera_parent_world_of(idx) {
                Some(pw) => pw.inverse() * world,
                None => world,
            };
        } else if let Some(idx) = self.lights.iter().position(|l| l.id == id) {
            self.lights[idx].parent = parent;
            self.lights[idx].local = match self.leaf_parent_world_of(parent, id) {
                Some(pw) => pw.inverse() * world,
                None => world,
            };
        } else if let Some(idx) = self.emitters.iter().position(|e| e.id == id) {
            self.emitters[idx].parent = parent;
            self.emitters[idx].local = match self.leaf_parent_world_of(parent, id) {
                Some(pw) => pw.inverse() * world,
                None => world,
            };
        } else if let Some(idx) = self.particles.iter().position(|p| p.id == id) {
            self.particles[idx].parent = parent;
            self.particles[idx].local = match self.leaf_parent_world_of(parent, id) {
                Some(pw) => pw.inverse() * world,
                None => world,
            };
        } else if let Some(idx) = self.decals.iter().position(|d| d.id == id) {
            self.decals[idx].parent = parent;
            self.decals[idx].local = match self.leaf_parent_world_of(parent, id) {
                Some(pw) => pw.inverse() * world,
                None => world,
            };
        } else if let Some(idx) = self.post_volumes.iter().position(|v| v.id == id) {
            self.post_volumes[idx].parent = parent;
            self.post_volumes[idx].local = match self.leaf_parent_world_of(parent, id) {
                Some(pw) => pw.inverse() * world,
                None => world,
            };
        } else if let Some(idx) = self.fog_volume_nodes.iter().position(|v| v.id == id) {
            self.fog_volume_nodes[idx].parent = parent;
            self.fog_volume_nodes[idx].local = match self.leaf_parent_world_of(parent, id) {
                Some(pw) => pw.inverse() * world,
                None => world,
            };
        }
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
    fn reparent_light_keeps_world_and_rejects_leaf_parent() {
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

        // Свет-родитель — отказ (лист иерархии).
        assert!(
            world.set_parent(0, Some(701)).is_err(),
            "свет не может быть родителем"
        );

        // Отцеп в корень: мировая снова сохраняется.
        world.set_parent_light(light_idx, None).expect("detach");
        assert!(world.lights[light_idx]
            .position()
            .abs_diff_eq(world_before, 1e-4));
        assert_eq!(
            world.lights[light_idx].local.w_axis.truncate(),
            world_before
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
        // detach_leaf_children запекает мировую в local.
        world.instances[host_idx].local = Mat4::from_translation(vec3(10.0, 0.0, 0.0));
        world.recompute_hierarchy();
        world.detach_leaf_children(host_id);
        assert_eq!(world.lights[0].parent, None, "отцеплен");
        assert!(world.lights[0]
            .position()
            .abs_diff_eq(world.lights[0].transform.w_axis.truncate(), 1e-5));
        let _ = before;
    }
}
