//! Сохранения рантайма (Э1 сейв-системы): формат `.gesave`.
//!
//! Сейв — это полный снимок контента мира в проверенном формате .ges
//! (переиспользуется round-trip `SceneData::from_world` → `to_ges_string`,
//! включая сущности, заспавненные за сессию Play) плюс секции рантайма.
//! Загрузка: разбор ges → замена контента ([`World::replace_with_scene`])
//! → при активном Play пересбор рантайма (физика/графы/UI) → наложение
//! рантайм-секций. Редакторский снимок Play не трогается — Stop по-прежнему
//! откатывает к состоянию до входа.

use super::*;

/// Версия формата `.gesave`. Старые сейвы с версией выше — отказ чтением.
pub const GESAVE_VERSION: u32 = 1;

/// Файл сохранения (`.gesave`, YAML).
#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub struct SaveFile {
    pub version: u32,
    /// Имя слота — человекочитаемая метка (показывается в списке сейвов).
    pub name: String,
    /// Путь исходной сцены — информационно (будущие дельта-загрузки).
    pub scene: String,
    /// Полный контент мира в формате .ges на момент сейва.
    pub ges: String,
    /// Рантайм-секции (время/камера Play; Э2/Э3 добавят графы/физику).
    pub runtime: RuntimeSave,
}

/// Рантайм-состояние, не покрываемое .ges.
#[derive(serde::Serialize, serde::Deserialize, Debug, Default)]
pub struct RuntimeSave {
    #[serde(default)]
    pub play_time_s: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub play_cam: Option<PlayCameraSave>,
    /// Рантаймы визуальных скриптов Play (переменные, Delay, локальные
    /// состояния нод). Пусто вне Play.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bg: Vec<BgInstanceSave>,
}

/// Рантайм одного назначенного графа (сущность × uid .geb).
#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub struct BgInstanceSave {
    pub entity: u64,
    pub graph_uid: u64,
    pub rt: crate::behavior_graph::BgRuntimeSave,
}

/// Путь слота сейва: `saves/<слот>.gesave` под CWD — плеер (chdir в data/)
/// пишет в `<exe>/data/saves/`, редактор — в корень проекта. Имя чистится
/// от символов пути (слеши и прочее → '_', длина ≤ 64); пустое — quicksave.
pub(crate) fn save_slot_path(slot: &str) -> std::path::PathBuf {
    let clean: String = slot
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    let clean = clean.trim();
    let name = if clean.is_empty() { "quicksave" } else { clean };
    std::path::Path::new("saves").join(format!("{name}.gesave"))
}

/// DTO [`PlayCamera`] (Vec3 → массив, формат сейва не тянет glam).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct PlayCameraSave {
    pub pos: [f32; 3],
    pub yaw: f32,
    pub pitch: f32,
}

impl From<PlayCamera> for PlayCameraSave {
    fn from(c: PlayCamera) -> Self {
        Self {
            pos: [c.pos.x, c.pos.y, c.pos.z],
            yaw: c.yaw,
            pitch: c.pitch,
        }
    }
}

impl From<PlayCameraSave> for PlayCamera {
    fn from(c: PlayCameraSave) -> Self {
        Self {
            pos: vec3(c.pos[0], c.pos[1], c.pos[2]),
            yaw: c.yaw,
            pitch: c.pitch,
        }
    }
}

impl SaveFile {
    /// Сериализация в YAML.
    pub fn to_yaml(&self) -> Result<String, String> {
        serde_yaml_ng::to_string(self).map_err(|e| format!("сериализация сейва: {e}"))
    }

    /// Разбор YAML с проверкой версии.
    pub fn from_yaml(src: &str) -> Result<Self, String> {
        let f: Self =
            serde_yaml_ng::from_str(src).map_err(|e| format!("разбор сейва: {e}"))?;
        if f.version > GESAVE_VERSION {
            return Err(format!(
                "сейв версии {} — редактор понимает до {GESAVE_VERSION}",
                f.version
            ));
        }
        Ok(f)
    }

    /// Запись в файл (родительский каталог создаётся).
    pub fn save_to_file(&self, path: &std::path::Path) -> Result<(), String> {
        let body = self.to_yaml()?;
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("создание {parent:?}: {e}"))?;
            }
        }
        std::fs::write(path, body).map_err(|e| format!("запись {path:?}: {e}"))
    }

    /// Чтение из файла.
    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        let src =
            std::fs::read_to_string(path).map_err(|e| format!("чтение {path:?}: {e}"))?;
        Self::from_yaml(&src).map_err(|e| format!("{path:?}: {e}"))
    }
}

impl World {
    /// Снимок текущего состояния в [`SaveFile`]. Работает и в Play, и в
    /// редакторе: контент берётся из пулов как есть (включая мутации Play),
    /// рантаймы скриптов — только в Play (вне его play_bg пуст).
    pub fn capture_save(&self, name: &str) -> Result<SaveFile, String> {
        let scene = SceneData::from_world(self);
        let ges = scene.to_ges_string(Some(&self.assets))?;
        let reg = crate::behavior_graph::bg_registry();
        let bg = self
            .play_bg
            .iter()
            .map(|p| BgInstanceSave {
                entity: p.entity,
                graph_uid: p.graph_uid,
                rt: crate::behavior_graph::save_runtime(
                    &p.rt,
                    &p.plan.graph,
                    &reg,
                    name,
                ),
            })
            .collect();
        Ok(SaveFile {
            version: GESAVE_VERSION,
            name: name.to_string(),
            scene: self.scene_path.clone(),
            ges,
            runtime: RuntimeSave {
                play_time_s: self.play_time_s,
                play_cam: Some(self.play_cam.into()),
                bg,
            },
        })
    }

    /// Снимок + запись в файл (удобство для нод .geb и плеера).
    pub fn save_to_file(&self, path: &std::path::Path, name: &str) -> Result<(), String> {
        self.capture_save(name)?.save_to_file(path)
    }

    /// Применение сейва: замена контента + (в Play) пересбор рантайма.
    /// Путь/имя текущей сцены сохраняются: контент сейва самодостаточен, а
    /// в редакторе Stop всё равно откатывает редакторский снимок.
    pub fn apply_save(&mut self, save: &SaveFile) -> Result<(), String> {
        if save.version > GESAVE_VERSION {
            return Err(format!(
                "сейв версии {} — редактор понимает до {GESAVE_VERSION}",
                save.version
            ));
        }
        let scene = SceneData::from_ges_str(&save.ges, &self.assets)
            .map_err(|e| format!("контент сейва: {e}"))?;
        let was_playing = self.playing;
        let paused = self.paused;
        let scene_path = std::mem::take(&mut self.scene_path);
        let scene_name = std::mem::take(&mut self.scene_name);
        self.replace_with_scene(&scene);
        self.scene_path = scene_path;
        self.scene_name = scene_name;
        self.paused = paused;
        if was_playing {
            // Рантайм снесён заменой контента — пересбор из новых пулов
            // (физика/графы/UI), как при входе в Play. Редакторский снимок
            // Stop держит редактор — он не трогается.
            self.start_play();
            self.apply_save_bg(save);
        }
        // start_play ставит время/камеру по умолчанию — кладём сейв-поверх.
        self.play_time_s = save.runtime.play_time_s;
        if let Some(c) = save.runtime.play_cam {
            self.play_cam = c.into();
            self.play_cam_manual = false;
        }
        log::info!(
            "сейв «{}» применён (контент: {} объектов, время {:.2} с)",
            save.name,
            self.instances.len(),
            self.play_time_s
        );
        Ok(())
    }

    /// Наложение рантаймов скриптов сейва на живой Play (вынесено из
    /// apply_save: тестируется отдельно от пересборки контента). Инстанс
    /// ищется по (сущность, uid графа); отсутствующий — создаётся, если
    /// граф загружен в мир и сущность жива (граф, добавленный за сессию
    /// Play, в .ges не попал). play_bg отсоединён на время: хостом
    /// apply_runtime_save выступает сам мир (персистентный RunGraph
    /// резолвит план подграфа).
    pub(crate) fn apply_save_bg(&mut self, save: &SaveFile) {
        if save.runtime.bg.is_empty() {
            return;
        }
        let reg = crate::behavior_graph::bg_registry();
        let mut play_bg = std::mem::take(&mut self.play_bg);
        for inst in &save.runtime.bg {
            if !play_bg
                .iter()
                .any(|p| p.entity == inst.entity && p.graph_uid == inst.graph_uid)
            {
                if self.behavior_graphs.contains_key(&inst.graph_uid)
                    && self.entity_exists(inst.entity)
                {
                    if let Some(plan) = self.bg_plan(inst.graph_uid) {
                        play_bg.push(crate::world::PlayBg {
                            entity: inst.entity,
                            graph_uid: inst.graph_uid,
                            rt: crate::behavior_graph::BgRuntime::from_graph(&plan.graph),
                            plan,
                        });
                    }
                } else {
                    log::warn!(
                        "сейв «{}»: граф {:#x} сущности {} недоступен — рантайм пропущен",
                        save.name,
                        inst.graph_uid,
                        inst.entity
                    );
                    continue;
                }
            }
            let Some(p) = play_bg
                .iter_mut()
                .find(|p| p.entity == inst.entity && p.graph_uid == inst.graph_uid)
            else {
                continue;
            };
            crate::behavior_graph::apply_runtime_save(
                &mut p.rt,
                &p.plan.graph,
                &reg,
                self,
                &inst.rt,
                &save.name,
            );
        }
        self.play_bg = play_bg;
    }
}

// ─── Тесты ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// Полный цикл: мутации мира → сейв → YAML → разбор → apply во второй
    /// мир → контент и рантайм совпадают. Покрывает добавленное/удалённое
    /// за Play, трансформ, теги, время и камеру.
    #[test]
    fn save_round_trip_preserves_state() {
        let base = crate::scene::SceneData::demo();
        let mut w1 = World::from_scene(&base);
        let mut w2 = World::from_scene(&base);
        assert!(!w1.instances.is_empty(), "демо-сцена даёт объекты");

        // Мутации «за сессию Play»: автор пишет мировую матрицу (так
        // from_world её и читает); у корневого объекта local совпадает.
        let m = Mat4::from_translation(vec3(5.0, 2.0, -3.0));
        w1.instances[0].instance.transform = m;
        w1.instances[0].local = m;
        w1.instances[0].tags.push("wounded".into());
        let mut extra = w1.instances[0].clone();
        extra.id = 999_001;
        extra.name = "Спавн-плей".into();
        extra.parent = None;
        extra.tags.clear();
        w1.instances.push(extra);
        w1.instances.remove(w1.instances.len() - 2);
        w1.play_time_s = 42.5;
        w1.play_cam = PlayCamera {
            pos: vec3(1.0, 2.0, 3.0),
            yaw: 0.7,
            pitch: -0.2,
        };

        let save = w1.capture_save("slot1").unwrap();
        let yaml = save.to_yaml().unwrap();
        let save = SaveFile::from_yaml(&yaml).unwrap();
        w2.apply_save(&save).unwrap();

        // Контент: тот же набор id/имён/тегов, включая спавн и удаление.
        let sig = |w: &World| -> Vec<(u64, String, Vec<String>)> {
            w.instances
                .iter()
                .map(|o| (o.id, o.name.clone(), o.tags.clone()))
                .collect()
        };
        assert_eq!(sig(&w2), sig(&w1), "набор объектов (вкл. спавн/удаление)");
        let a = w2.instances.iter().find(|o| o.id == 999_001).unwrap();
        assert_eq!(a.name, "Спавн-плей");
        // Позиция: local round-trip через .ges (сдвиг на [5, 2, −3]).
        let moved = w2.instances.iter().find(|o| o.id == w1.instances[0].id).unwrap();
        let p = moved.local.to_scale_rotation_translation().2;
        assert!((p - vec3(5.0, 2.0, -3.0)).length() < 1e-4, "позиция из сейва: {p:?}");
        assert_eq!(w2.instances[0].tags, w1.instances[0].tags);
        // Рантайм.
        assert_eq!(w2.play_time_s, 42.5);
        assert_eq!(w2.play_cam, w1.play_cam);
    }

    /// Сейв будущей версии читается отказом, а не тихим искажением.
    #[test]
    fn future_version_rejected() {
        let yaml = "version: 999\nname: x\nscene: \"\"\nges: \"{}\"\nruntime: {}\n";
        let err = SaveFile::from_yaml(yaml).unwrap_err();
        assert!(err.contains("версии"), "отказ с пояснением: {err}");
    }

    /// apply в активном Play пересобирает рантайм и кладёт время/камеру
    /// сейва поверх дефолтов start_play.
    #[test]
    fn apply_during_play_keeps_playing() {
        let base = crate::scene::SceneData::demo();
        let mut w1 = World::from_scene(&base);
        let mut w2 = World::from_scene(&base);
        w1.play_time_s = 7.25;
        w1.play_cam.pos = vec3(9.0, 8.0, 7.0);
        let save = w1.capture_save("s").unwrap();

        w2.start_play();
        assert!(w2.playing);
        w2.apply_save(&save).unwrap();
        assert!(w2.playing, "Play продолжается после загрузки сейва");
        assert_eq!(w2.play_time_s, 7.25);
        assert_eq!(w2.play_cam.pos, vec3(9.0, 8.0, 7.0));
    }

    /// Рантайм скриптов Play: переменные, отложенный Delay, боезапас
    /// Weapon (включая результат последнего выстрела) и кулдаун Chase
    /// переживают save/load через полный цикл YAML.
    #[test]
    fn save_preserves_behavior_runtime() {
        use crate::behavior_graph::{
            BgNode, BgParamValue, BgRayHit, BgRuntime, BgValue, BgVar, WeaponState,
        };
        use std::collections::BTreeMap;
        let f32p = |v: f32| BgParamValue::F32(v);
        // Граф: переменная hp + ноды weapon (10) и chase (11) без рёбер —
        // compile валидирует портаж рёбер, пустой граф валиден.
        let mut g = crate::behavior_graph::BehaviorGraph::new("save-test");
        g.vars.push(BgVar {
            name: "hp".into(),
            value: BgValue::F32(100.0),
        });
        let mut wparams = BTreeMap::new();
        for (k, v) in [
            ("damage", 10.0),
            ("rpm", 600.0),
            ("magazine", 30.0),
            ("reserve", 90.0),
            ("reload_time", 2.0),
            ("spread_deg", 1.0),
        ] {
            wparams.insert(k.to_string(), f32p(v));
        }
        wparams.insert("tracer".to_string(), BgParamValue::Bool(false));
        let mut cparams = BTreeMap::new();
        cparams.insert("target_tag".to_string(), BgParamValue::Str("enemy".into()));
        for (k, v) in [
            ("speed", 3.0),
            ("attack_range", 1.5),
            ("attack_damage", 5.0),
            ("attack_rate", 1.0),
            ("radius", 0.4),
            ("half_height", 0.5),
        ] {
            cparams.insert(k.to_string(), f32p(v));
        }
        g.nodes.push(BgNode {
            id: 10,
            pos: [0.0; 2],
            kind: "weapon".into(),
            params: wparams,
        });
        g.nodes.push(BgNode {
            id: 11,
            pos: [0.0; 2],
            kind: "chase".into(),
            params: cparams,
        });
        let plan = std::sync::Arc::new(
            g.compile(&crate::behavior_graph::bg_registry())
                .unwrap(),
        );
        let graph_uid = 777u64;

        let base = crate::scene::SceneData::demo();
        let mut w1 = World::from_scene(&base);
        let mut w2 = World::from_scene(&base);
        // Назначение графа — в обе миры напрямую (без диска: uid в
        // behavior_graphs, start_play компилирует план из кеша).
        for w in [&mut w1, &mut w2] {
            w.behavior_graphs.insert(graph_uid, g.clone());
            w.instances[0].behavior_graph = vec![graph_uid];
            w.start_play();
        }
        // Мутации рантайма «за сессию Play».
        let p = w1
            .play_bg
            .iter_mut()
            .find(|p| p.graph_uid == graph_uid)
            .unwrap();
        p.rt.vars[0] = BgValue::F32(42.0);
        p.rt.pending.push((3.5, 10));
        p.rt.started = true;
        p.rt.local.insert(
            10,
            Box::new(WeaponState {
                in_mag: 3.0,
                reserve: 10.0,
                last_shot: 1.25,
                reload_until: 2.5,
                hit: Some(BgRayHit {
                    target: 99,
                    dist: 4.5,
                    point: vec3(1.0, 2.0, 3.0),
                    normal: vec3(0.0, 1.0, 0.0),
                }),
            }),
        );
        p.rt.local.insert(11, Box::new(2.75f32));
        w1.play_time_s = 7.0;

        let save = w1.capture_save("bg-test").unwrap();
        let yaml = save.to_yaml().unwrap();
        let save = SaveFile::from_yaml(&yaml).unwrap();
        // Наложение на живой Play без пересборки контента (она покрыта
        // другими тестами).
        w2.apply_save_bg(&save);

        let p = w2
            .play_bg
            .iter()
            .find(|p| p.graph_uid == graph_uid)
            .expect("инстанс графа восстановлен");
        assert_eq!(p.rt.vars, vec![BgValue::F32(42.0)]);
        assert_eq!(p.rt.pending, vec![(3.5, 10)]);
        assert!(p.rt.started);
        let w = p.rt.local.get(&10).unwrap().downcast_ref::<WeaponState>().unwrap();
        assert_eq!(w.in_mag, 3.0);
        assert_eq!(w.reserve, 10.0);
        assert_eq!(w.last_shot, 1.25);
        assert_eq!(w.reload_until, 2.5);
        let h = w.hit.as_ref().unwrap();
        assert_eq!(h.target, 99);
        assert!((h.point - vec3(1.0, 2.0, 3.0)).length() < 1e-6);
        let cd = p.rt.local.get(&11).unwrap().downcast_ref::<f32>().unwrap();
        assert_eq!(*cd, 2.75);
    }

    /// Имя слота чистится от символов пути; пустое имя — quicksave.
    #[test]
    fn save_slot_sanitizes_name() {
        let p = save_slot_path("../../etc/passwd");
        assert_eq!(p, std::path::Path::new("saves/______etc_passwd.gesave"));
        let p = save_slot_path("   ");
        assert_eq!(p, std::path::Path::new("saves/quicksave.gesave"));
        let p = save_slot_path("Конец 1-й главы");
        assert_eq!(p, std::path::Path::new("saves/Конец 1-й главы.gesave"));
    }
}
