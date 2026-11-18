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
    /// редакторе: контент берётся из пулов как есть (включая мутации Play).
    pub fn capture_save(&self, name: &str) -> Result<SaveFile, String> {
        let scene = SceneData::from_world(self);
        let ges = scene.to_ges_string(Some(&self.assets))?;
        Ok(SaveFile {
            version: GESAVE_VERSION,
            name: name.to_string(),
            scene: self.scene_path.clone(),
            ges,
            runtime: RuntimeSave {
                play_time_s: self.play_time_s,
                play_cam: Some(self.play_cam.into()),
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
}
