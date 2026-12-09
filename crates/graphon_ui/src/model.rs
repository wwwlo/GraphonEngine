//! Модель `.gui`: документ, элементы, компоненты (см. docs/ui.md).
//! YAML через serde_yaml_ng: `- panel: { color: [...] }` — экстерно-тегged
//! варианты (default serde), поля — snake_case.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// Типизированное значение свойства (app конвертирует BgValue ↔ UiValue).
/// Живёт в model.rs: параметры UI-фрагментов (UiParam) сериализуются
/// в `.gui`, a model не должен зависеть от runtime.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum UiValue {
    F32(f32),
    Bool(bool),
    Str(String),
    Color([f32; 4]),
}

/// Параметр UI-фрагмента: именованное значение с дефолтом. Документ-
/// фрагмент объявляет список в `UiDocument::params`; слот-элемент с
/// компонентом Fragment переопределяет значения по имени. Плейсхолдеры
/// `{имя}` в строковых полях фрагмента подставляются при раскрытии
/// (expand_fragments). Untagged — как BgValue: число читается как F32.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiParam {
    pub name: String,
    pub value: UiValue,
}

/// Документ `.gui` (версия 1): плоское дерево элементов.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiDocument {
    #[serde(default = "default_version")]
    pub version: u32,
    /// Параметры фрагмента (UI-фрагменты 11-20): док может включаться в
    /// другие через компонент Fragment; здесь — объявленные параметры с
    /// дефолтами. Пусто — не пишется; обычные документы не имеют поля.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<UiParam>,
    /// Порядок вектора = z-порядок рисования (родитель рисуется раньше детей
    /// при условии, что лежит раньше в векторе — конвенция авторов документа).
    pub elements: Vec<UiElement>,
    /// UI-анимации (Этап 4.3): ключи по свойствам элементов. Пусто — не
    /// пишется; в мега-документе мира имена и треки несут префикс `#<id>/`
    /// (см. append_prefixed).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub animations: Vec<UiAnim>,
}

fn default_version() -> u32 {
    1
}

impl UiDocument {
    /// Индекс элемента по имени (имена уникальны — путь свойств строится
    /// по ним; повторы грузим, но runtime использует первый).
    pub fn find(&self, name: &str) -> Option<usize> {
        self.elements.iter().position(|e| e.name == name)
    }

    /// Добавить элемент (дизайнер панели `.gui`). Имя — уникальное на
    /// основе `base` («panel» → «panel», «panel_2», …). Возвращает имя.
    pub fn add_element(&mut self, parent: Option<&str>, base: &str) -> String {
        let name = self.unique_name(base);
        self.elements.push(UiElement {
            name: name.clone(),
            parent: parent.map(str::to_string),
            visible: true,
            transform: Transform2D::default(),
            components: Vec::new(),
        });
        name
    }

    /// Удалить элемент и всё поддерево вместе с треками, которые адресуют
    /// удалённые элементы. Пустые анимации сохраняются. false — элемента нет.
    pub fn remove_element(&mut self, name: &str) -> bool {
        let Some(indices) = self.subtree_indices(name) else {
            return false;
        };
        let removed: HashSet<String> = indices
            .iter()
            .map(|&i| self.elements[i].name.clone())
            .collect();
        self.elements.retain(|e| !removed.contains(e.name.as_str()));
        for anim in &mut self.animations {
            anim.tracks
                .retain(|t| !removed.contains(track_element(&t.path)));
        }
        true
    }

    /// Переименовать элемент; ссылки parent детей и первый сегмент путей
    /// треков едут за ним. Err — имя занято или элемента нет.
    pub fn rename_element(&mut self, old: &str, new: &str) -> Result<(), String> {
        if new.is_empty() {
            return Err("пустое имя".into());
        }
        if self.find(new).is_some() {
            return Err(format!("имя «{new}» уже занято"));
        }
        let idx = self
            .find(old)
            .ok_or_else(|| format!("элемента «{old}» нет"))?;
        self.elements[idx].name = new.to_string();
        for e in &mut self.elements {
            if e.parent.as_deref() == Some(old) {
                e.parent = Some(new.to_string());
            }
        }
        for anim in &mut self.animations {
            for track in &mut anim.tracks {
                if track_element(&track.path) == old {
                    track.path = replace_track_element(&track.path, new);
                }
            }
        }
        Ok(())
    }

    /// Переподчинить элемент (None — сделать корнем). Отказ при цикле
    /// (новый родитель внутри поддерева элемента) или отсутствии сторон.
    pub fn reparent(&mut self, name: &str, new_parent: Option<&str>) -> Result<(), String> {
        if self.find(name).is_none() {
            return Err(format!("элемента «{name}» нет"));
        }
        if let Some(p) = new_parent {
            if self.find(p).is_none() {
                return Err(format!("родителя «{p}» нет"));
            }
            // Цикл: новый родитель лежит внутри поддерева элемента.
            let mut cur = Some(p.to_string());
            while let Some(c) = cur {
                if c == name {
                    return Err("цикл: родитель внутри поддерева элемента".into());
                }
                cur = self
                    .elements
                    .iter()
                    .find(|e| e.name == c)
                    .and_then(|e| e.parent.clone());
            }
        }
        let idx = self.find(name).expect("проверено выше");
        self.elements[idx].parent = new_parent.map(str::to_string);
        Ok(())
    }

    /// Дублировать элемент со всем поддеревом (дизайнер: Ctrl+D/меню).
    /// Копии получают свободные имена (база — имя оригинала), корень копии
    /// подвешивается к тому же родителю, порядок — сразу за оригиналом.
    /// Возвращает имя нового корня. None — элемента нет. В каждую анимацию
    /// добавляются копии только тех треков, чьи цели входят в поддерево;
    /// сами анимации и их события не дублируются.
    pub fn duplicate_subtree(&mut self, name: &str) -> Option<String> {
        let src_root = self.find(name)?;
        let subtree = self.extract_subtree(name)?;
        let parent = self.elements[src_root].parent.clone();
        let (new_root, names) =
            self.insert_subtree_mapped(parent.as_deref(), &subtree, Some(src_root + 1))?;
        self.append_remapped_tracks(&names);
        Some(new_root)
    }

    /// Вырезать поддерево в виде BFS-списка клонов (шаблоны дизайнера 2v):
    /// корень первым, дети следуют за родителями, имена — оригинальные
    /// (свободные выдаст insert_subtree при вставке). Не мутирует документ.
    pub fn extract_subtree(&self, name: &str) -> Option<Vec<UiElement>> {
        let indices = self.subtree_indices(name)?;
        Some(
            indices
                .into_iter()
                .map(|i| self.elements[i].clone())
                .collect(),
        )
    }

    /// Сформировать документ буфера обмена: элементы поддерева и только
    /// адресующие его треки. Метаданные анимаций сохраняются, события не
    /// копируются: при вставке переносятся исключительно треки.
    pub fn extract_subtree_document(&self, name: &str) -> Option<UiDocument> {
        let elements = self.extract_subtree(name)?;
        let targets: HashSet<String> = elements.iter().map(|e| e.name.clone()).collect();
        let animations = self
            .animations
            .iter()
            .filter_map(|anim| {
                let tracks: Vec<AnimTrack> = anim
                    .tracks
                    .iter()
                    .filter(|t| targets.contains(track_element(&t.path)))
                    .cloned()
                    .collect();
                (!tracks.is_empty()).then(|| UiAnim {
                    name: anim.name.clone(),
                    duration: anim.duration,
                    tracks,
                    events: Vec::new(),
                    mode: anim.mode,
                })
            })
            .collect();
        Some(UiDocument {
            version: self.version,
            params: Vec::new(),
            elements,
            animations,
        })
    }

    /// Вставить поддерево (extract_subtree/шаблон): элементам выдаются
    /// свободные имена, родители перенацеливаются по карте BFS-имён,
    /// корень подвешивается к `parent` (None — корень документа). Порядок —
    /// хвост вектора. Возвращает имя нового корня.
    pub fn insert_subtree(
        &mut self,
        parent: Option<&str>,
        subtree: &[UiElement],
    ) -> Option<String> {
        self.insert_subtree_mapped(parent, subtree, None)
            .map(|(root, _)| root)
    }

    /// Вставить документ буфера обмена с переименованием элементов и
    /// переносом первого сегмента путей внутренних треков. Треки добавляются
    /// в одноимённую анимацию; если её нет, она создаётся с длительностью и
    /// режимом источника. Анимации и события не дублируются.
    pub fn insert_subtree_document(
        &mut self,
        parent: Option<&str>,
        source: &UiDocument,
    ) -> Option<String> {
        let (new_root, names) = self.insert_subtree_mapped(parent, &source.elements, None)?;
        for source_anim in &source.animations {
            let tracks: Vec<AnimTrack> = source_anim
                .tracks
                .iter()
                .filter_map(|track| remap_track(track, &names))
                .collect();
            if tracks.is_empty() {
                continue;
            }
            if let Some(anim) = self
                .animations
                .iter_mut()
                .find(|anim| anim.name == source_anim.name)
            {
                anim.tracks.extend(tracks);
            } else {
                self.animations.push(UiAnim {
                    name: source_anim.name.clone(),
                    duration: source_anim.duration,
                    tracks,
                    events: Vec::new(),
                    mode: source_anim.mode,
                });
            }
        }
        Some(new_root)
    }

    /// Переместить поддерево одним блоком среди соседей под тем же родителем.
    /// Индекс относится к итоговому списку соседей без перемещаемого корня и
    /// зажимается сверху: 0 — первым, usize::MAX — последним. Остальные
    /// элементы сохраняют относительный порядок, внутри блока — BFS с
    /// родителем раньше детей.
    pub fn reorder_subtree(&mut self, name: &str, new_sibling_index: usize) -> Result<(), String> {
        let indices = self
            .subtree_indices(name)
            .ok_or_else(|| format!("элемента «{name}» нет"))?;
        let root = self.find(name).expect("поддерево начинается с корня");
        let parent = self.elements[root].parent.clone();
        let moved: HashSet<usize> = indices.iter().copied().collect();
        let siblings: Vec<usize> = self
            .elements
            .iter()
            .enumerate()
            .filter(|(i, e)| !moved.contains(i) && e.parent == parent)
            .map(|(i, _)| i)
            .collect();
        let target = new_sibling_index.min(siblings.len());
        let before = siblings.get(target).copied();
        let block: Vec<UiElement> = indices.iter().map(|&i| self.elements[i].clone()).collect();
        let mut out = Vec::with_capacity(self.elements.len());
        for (i, element) in self.elements.iter().enumerate() {
            if before == Some(i) {
                out.extend(block.iter().cloned());
            }
            if !moved.contains(&i) {
                out.push(element.clone());
            }
        }
        if before.is_none() {
            out.extend(block);
        }
        self.elements = out;
        Ok(())
    }

    /// Индексы поддерева в BFS-порядке. Защита по индексам не даёт циклу в
    /// повреждённом документе зациклить редакторскую операцию.
    fn subtree_indices(&self, name: &str) -> Option<Vec<usize>> {
        let root = self.find(name)?;
        let mut out = vec![root];
        let mut seen = HashSet::from([root]);
        let mut cursor = 0;
        while cursor < out.len() {
            let parent_name = self.elements[out[cursor]].name.clone();
            for (i, element) in self.elements.iter().enumerate() {
                if element.parent.as_deref() == Some(parent_name.as_str()) && seen.insert(i) {
                    out.push(i);
                }
            }
            cursor += 1;
        }
        Some(out)
    }

    /// Общая вставка клонов с картой «старое имя → новое». `insert_at` —
    /// позиция корня; None — добавление в хвост.
    fn insert_subtree_mapped(
        &mut self,
        parent: Option<&str>,
        subtree: &[UiElement],
        insert_at: Option<usize>,
    ) -> Option<(String, HashMap<String, String>)> {
        subtree.first()?;
        let mut names = HashMap::new();
        let mut new_root = None;
        let insert_at = insert_at.unwrap_or(self.elements.len());
        for (insert_at, (k, element)) in (insert_at..).zip(subtree.iter().enumerate()) {
            let mut fresh = element.clone();
            fresh.name = self.unique_name(subtree_name_base(&element.name));
            if k == 0 {
                fresh.parent = parent.map(str::to_string);
                new_root = Some(fresh.name.clone());
            } else {
                fresh.parent = element.parent.as_ref().map(|old_parent| {
                    names
                        .get(old_parent)
                        .cloned()
                        .unwrap_or_else(|| old_parent.clone())
                });
            }
            names.insert(element.name.clone(), fresh.name.clone());
            self.elements.insert(insert_at, fresh);
        }
        new_root.map(|root| (root, names))
    }

    /// Добавить в существующие анимации копии треков по карте переименования.
    fn append_remapped_tracks(&mut self, names: &HashMap<String, String>) {
        for anim in &mut self.animations {
            let copies: Vec<AnimTrack> = anim
                .tracks
                .iter()
                .filter_map(|track| remap_track(track, names))
                .collect();
            anim.tracks.extend(copies);
        }
    }

    /// Свободное имя на основе базы («panel» → «panel», «panel_2», …).
    fn unique_name(&self, base: &str) -> String {
        let mut name = base.to_string();
        let mut n = 2;
        while self.find(&name).is_some() {
            name = format!("{base}_{n}");
            n += 1;
        }
        name
    }

    /// Мерж «канваса сущности» (Этап 3, docs/ui.md): все элементы `doc`
    /// переименовываются с префиксом (`#<id>/имя`), корни подвешиваются к
    /// synthetic-root-элементу с именем-префиксом без «/», растянутому на
    /// весь viewport. Пути событий и set_properties канваса адресуются этими
    /// именами (app отрезает префикс при маршрутизации в шину .geb). Err —
    /// конфликт имён с уже лежащими в self: канвас пропускается целиком,
    /// app логирует и рисует остальное.
    pub fn append_prefixed(&mut self, prefix: &str, doc: &UiDocument) -> Result<(), String> {
        let root_name = prefix.trim_end_matches('/');
        if root_name.is_empty() {
            return Err("пустой префикс канваса".into());
        }
        if self.find(root_name).is_some() {
            return Err(format!("имя «{root_name}» уже занято"));
        }
        for e in &doc.elements {
            let renamed = format!("{prefix}{}", e.name);
            if self.find(&renamed).is_some() {
                return Err(format!("имя «{renamed}» уже занято"));
            }
        }
        // Synthetic root: anchors 0..1, offsets 0 — весь экран. Компонентов
        // нет: дети позиционируются своими anchors от его rect.
        self.elements.push(UiElement {
            name: root_name.to_string(),
            parent: None,
            visible: true,
            transform: Transform2D {
                anchor_min: [0.0, 0.0],
                anchor_max: [1.0, 1.0],
                offsets: [0.0; 4],
                pivot: [0.0, 0.0],
            },
            components: Vec::new(),
        });
        for e in &doc.elements {
            let mut el = e.clone();
            el.name = format!("{prefix}{}", e.name);
            el.parent = Some(match e.parent.as_deref() {
                Some(p) => format!("{prefix}{p}"),
                None => root_name.to_string(),
            });
            self.elements.push(el);
        }
        // Анимации канваса едут с тем же префиксом: имя — `#<id>/<имя>`
        // (уникально в мега-документе), пути треков — `#<id>/<путь>`
        // (элемент-первый-сегмент уже переименован выше).
        for a in &doc.animations {
            let mut anim = a.clone();
            anim.name = format!("{prefix}{}", a.name);
            for t in &mut anim.tracks {
                t.path = format!("{prefix}{}", t.path);
            }
            self.animations.push(anim);
        }
        Ok(())
    }
}

/// Первый сегмент property-path — имя элемента-цели трека.
fn track_element(path: &str) -> &str {
    path.split('.').next().unwrap_or("")
}

/// Заменить только первый сегмент пути, сохранив остальной путь посимвольно.
fn replace_track_element(path: &str, new_element: &str) -> String {
    let old_element = track_element(path);
    format!("{new_element}{}", &path[old_element.len()..])
}

/// Скопировать трек, если его цель входит в карту переименованного поддерева.
fn remap_track(track: &AnimTrack, names: &HashMap<String, String>) -> Option<AnimTrack> {
    let new_element = names.get(track_element(&track.path))?;
    let mut copy = track.clone();
    copy.path = replace_track_element(&track.path, new_element);
    Some(copy)
}

/// База свободного имени: «panel_2» → «panel», суффикс без цифр не снимается.
fn subtree_name_base(name: &str) -> &str {
    match name.rfind('_') {
        Some(p)
            if !name[p + 1..].is_empty() && name[p + 1..].chars().all(|c| c.is_ascii_digit()) =>
        {
            &name[..p]
        }
        _ => name,
    }
}

/// Значение ключа UI-анимации (Этап 4.3): число (value/size/spacing) или
/// цвет [r,g,b,a]. Untagged — как BgValue: число читается как F32, seq из
/// 4 — как Color.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AnimValue {
    F32(f32),
    Color([f32; 4]),
}

/// Easing сегмента между ключами (Этап 4.6): как именно интерполируется
/// значение от этого ключа к следующему. Linear — дефолт, не пишется.
/// Curve (волна 2) — кастомная кривая из `.gecv`-ассета: хост грузит ассет
/// и отдаёт рантайму LUT через `UiRuntime::set_ease_curve`.
///
/// Сериализация ручная (паритет Component): юнит-варианты — строкой
/// (`ease_in`), Curve — одиночной map (`curve: {asset: ...}`); serde_yaml_ng
/// требовал бы `!`-теги для структурных вариантов.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum AnimEase {
    #[default]
    Linear,
    /// Квадратичный разгон.
    EaseIn,
    /// Квадратичное торможение.
    EaseOut,
    /// Разгон + торможение (smoothstep).
    EaseInOut,
    /// Дискретный переход к следующему ключу на его t.
    Step,
    /// Кастомная кривая: rel-путь `.gecv` от assets/ (LUT сэмплится по f).
    Curve { asset: String },
}

impl serde::Serialize for AnimEase {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        match self {
            AnimEase::Linear => s.serialize_str("linear"),
            AnimEase::EaseIn => s.serialize_str("ease_in"),
            AnimEase::EaseOut => s.serialize_str("ease_out"),
            AnimEase::EaseInOut => s.serialize_str("ease_in_out"),
            AnimEase::Step => s.serialize_str("step"),
            AnimEase::Curve { asset } => {
                let mut m = s.serialize_map(Some(1))?;
                m.serialize_entry(
                    "curve",
                    &serde_yaml_ng::to_value(&CurveRef {
                        asset: asset.clone(),
                    })
                    .map_err(serde::ser::Error::custom)?,
                )?;
                m.end()
            }
        }
    }
}

/// Обертка полей Curve (serde_yaml_ng::Value как промежуток — паритет
/// ручной сериализации Component).
#[derive(serde::Serialize, serde::Deserialize)]
struct CurveRef {
    #[serde(default)]
    asset: String,
}

impl<'de> serde::Deserialize<'de> for AnimEase {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let v = serde_yaml_ng::Value::deserialize(d)?;
        if let Some(s) = v.as_str() {
            return match s {
                "linear" => Ok(AnimEase::Linear),
                "ease_in" => Ok(AnimEase::EaseIn),
                "ease_out" => Ok(AnimEase::EaseOut),
                "ease_in_out" => Ok(AnimEase::EaseInOut),
                "step" => Ok(AnimEase::Step),
                other => Err(D::Error::custom(format!("неизвестный easing '{other}'"))),
            };
        }
        if let Ok(m) = serde_yaml_ng::from_value::<
            std::collections::BTreeMap<String, serde_yaml_ng::Value>,
        >(v.clone())
        {
            if m.len() == 1 {
                if let Some(cv) = m.get("curve") {
                    let cr: CurveRef =
                        serde_yaml_ng::from_value(cv.clone()).map_err(D::Error::custom)?;
                    return Ok(AnimEase::Curve { asset: cr.asset });
                }
            }
        }
        Err(D::Error::custom(format!(
            "easing: строка (linear|ease_in|…) или map 'curve: {{asset: …}}', got {v:?}"
        )))
    }
}

/// Ключ трека: время от старта анимации (с) и значение.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AnimKey {
    pub t: f32,
    pub value: AnimValue,
    /// Easing сегмента к СЛЕДУЮЩЕМУ ключу (Этап 4.6). Linear — дефолт.
    #[serde(default)]
    pub ease: AnimEase,
}

/// Событие анимации (Этап 4.6): именованная метка на временной оси —
/// в момент прохода уходит в шину .geb как EV_UI_ANIM_EVENT (data.path =
/// имя события). В loop стреляет каждый цикл, в ping_pong — на обоих
/// проходах.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AnimKeyEvent {
    pub t: f32,
    pub name: String,
}

/// Трек: путь свойства («элемент.компонент.поле») + отсортированные ключи.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AnimTrack {
    pub path: String,
    #[serde(default)]
    pub keys: Vec<AnimKey>,
}

/// Режим проигрывания UI-анимации (Этап 4.5): однократно, по кругу
/// (спиннеры/мигание) или туда-обратно (пульсация). Once — дефолт и не
/// пишется в файл (сцены волн 4.3 без mode читаются как раньше).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnimPlayMode {
    #[default]
    Once,
    Loop,
    PingPong,
}

/// UI-анимация: именованный набор треков с длительностью. Проигрывание —
/// см. UiRuntime::play_anim/tick_anims; интерполяция по easing ключей
/// (дефолт линейная), зажим крайними.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiAnim {
    pub name: String,
    #[serde(default = "default_anim_duration")]
    pub duration: f32,
    #[serde(default)]
    pub tracks: Vec<AnimTrack>,
    /// События по временной оси (Этап 4.6) — см. AnimKeyEvent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<AnimKeyEvent>,
    /// Режим проигрывания (Этап 4.5): once — снять с активных по концу.
    #[serde(default)]
    pub mode: AnimPlayMode,
}

fn default_anim_duration() -> f32 {
    1.0
}

/// Элемент: трансформа + набор компонентов-данных.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiElement {
    pub name: String,
    /// Родитель по имени; None — корень (anchors от viewport).
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default = "default_true")]
    pub visible: bool,
    #[serde(default)]
    pub transform: Transform2D,
    #[serde(default)]
    pub components: Vec<Component>,
}

fn default_true() -> bool {
    true
}

/// Transform2D (LyShine UiTransform2d): anchors нормированы к родителю
/// (viewport для корней), offsets в пикселях [left, top, right, bottom]
/// (y-down конвенция) — край бокса = anchor-точка + offset. min==max —
/// якорь-точка: ширина = offsets[2]-offsets[0], высота = offsets[3]-
/// offsets[1]. pivot зарезервирован (Этап 1 не участвует в математике).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Transform2D {
    #[serde(default)]
    pub anchor_min: [f32; 2],
    #[serde(default)]
    pub anchor_max: [f32; 2],
    #[serde(default)]
    pub offsets: [f32; 4],
    #[serde(default)]
    pub pivot: [f32; 2],
}

impl Default for Transform2D {
    fn default() -> Self {
        Self {
            anchor_min: [0.0, 0.0],
            anchor_max: [0.0, 0.0],
            offsets: [0.0; 4],
            pivot: [0.0, 0.0],
        }
    }
}

/// Компоненты-данные. Варианты добавляются без версионирования формата:
/// поля только с дефолтами.
///
/// Сериализация — одиночная map `имя_варианта: {поля}` (serde_yaml_ng
/// требует YAML-теги для enum'ов — вручную через Value, чтобы авторы
/// документов писали `- panel: { color: [...] }` без `!`-тегов).
#[derive(Clone, Debug, PartialEq)]
pub enum Component {
    /// Корневой маркер канваса (Этап 1 — no-op; в Этапе 3/4 — world-space,
    /// размеры в мировых единицах).
    Canvas(Canvas),
    Panel(Panel),
    GlassPanel(GlassPanel),
    Text(Text),
    Button(Button),
    CheckBox(CheckBox),
    ProgressBar(ProgressBar),
    /// Ползунок: value в [min, max], шаг step (0 — непрерывно), drag мышью
    /// и стрелками по фокусу; изменение шлёт UiEventKind::Change.
    Slider(Slider),
    /// Скроллируемая зона: дети смещаются на (−scroll_x, −scroll_y) и
    /// обрезаются по rect'у (клип-цепь как у ClipRect). Колесо над зоной
    /// скроллит ближайший ScrollView (UiRuntime::on_mouse_wheel); полосы
    /// рисуются при bar_width > 0.
    ScrollView(ScrollView),
    /// Data-driven list, with native selection and a template per keyed item.
    ListView(ListView),
    /// Data-driven row-major grid, with keyboard/gamepad cell navigation.
    GridView(GridView),
    /// Радиокнопка: тогл в пределах `group` (взаимоисключение), Change со
    /// значением "true".
    RadioButton(RadioButton),
    /// Вкладки: строка заголовков по верхней кромке rect'а; клик/стрелки
    /// меняют `active`, Change — индекс. Содержимое вкладок — обычные
    /// элементы рядом/детьми; переключение их видимости — свойством
    /// `visible` из графов (docs/ui.md).
    Tabs(Tabs),
    /// Однострочное текстовое поле: клик/Enter начинают редактирование
    /// (каретка, ввод текста через UiRuntime::on_text_input), Enter —
    /// коммит Change, Tab/клик мимо — blur с Change при изменении.
    TextInput(TextInput),
    /// Выпадающий список: клик открывает список строк вниз от кнопки
    /// (оверлей в z документа), выбор строки шлёт Change с текстом опции.
    Dropdown(Dropdown),
    /// Картинка из атласа (Этап 4.7): rel-путь ассета грузит app-сторона,
    /// ядро рисует слот 1:1 + тинт.
    Image(Image),
    /// Рамка 3×3: углы 1:1 в px исходника, рёбра/центр растянуты.
    NineSlice(NineSlice),
    LayoutBox(LayoutBox),
    /// Обрезает детей (и себя) по своему rect — scissor в батчах.
    ClipRect(ClipRect),
    /// Подсказка: при hover/фокусе элемента ≥ delay_ms рисуется поверх всех
    /// (бокс над элементом, кламп краёв экрана). Неинтерактивна.
    Tooltip(Tooltip),
    /// Полоса прокрутки 0..1 (самостоятельный виджет; полосы ScrollView —
    /// внутренние). Drag/клик по треку, колесо над полосой, стрелки по
    /// фокусу; UiEventKind::Change со значением 0..1.
    ScrollBar(ScrollBar),
    /// Текст с цветными сегментами: один font/size на компонент, сегменты
    /// отличаются только цветом (shaping — единый буфер, краска глифов по
    /// байтовым смещениям кластеров).
    RichText(RichText),
    /// Слот UI-фрагмента: ссылка на внешний `.gui` (path от assets/), чьё
    /// содержимое раскрывается в это место дерева при сборке рантайма
    /// (expand_fragments — мир, до построения UiRuntime). Слот остаётся
    /// контейнером (transform = геометрия слота), элементы фрагмента
    /// вставляются с префиксом `#<имя слота>/`. В рантайме не дошедший
    /// до раскрытия компонент — пустой контейнер (битый файл/цикл).
    Fragment(Fragment),
    /// Author-time style links; no visual output or runtime state of its own.
    Style(crate::style::UiStyleBinding),
}

impl serde::Serialize for Component {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let (name, value) = match self {
            Component::Canvas(c) => ("canvas", serde_yaml_ng::to_value(c)),
            Component::Panel(c) => ("panel", serde_yaml_ng::to_value(c)),
            Component::GlassPanel(c) => ("glass_panel", serde_yaml_ng::to_value(c)),
            Component::Text(c) => ("text", serde_yaml_ng::to_value(c)),
            Component::Button(c) => ("button", serde_yaml_ng::to_value(c)),
            Component::CheckBox(c) => ("checkbox", serde_yaml_ng::to_value(c)),
            Component::ProgressBar(c) => ("progress_bar", serde_yaml_ng::to_value(c)),
            Component::Slider(c) => ("slider", serde_yaml_ng::to_value(c)),
            Component::ScrollView(c) => ("scroll_view", serde_yaml_ng::to_value(c)),
            Component::ListView(c) => ("list_view", serde_yaml_ng::to_value(c)),
            Component::GridView(c) => ("grid_view", serde_yaml_ng::to_value(c)),
            Component::RadioButton(c) => ("radio_button", serde_yaml_ng::to_value(c)),
            Component::Tabs(c) => ("tabs", serde_yaml_ng::to_value(c)),
            Component::TextInput(c) => ("text_input", serde_yaml_ng::to_value(c)),
            Component::Dropdown(c) => ("dropdown", serde_yaml_ng::to_value(c)),
            Component::Image(c) => ("image", serde_yaml_ng::to_value(c)),
            Component::NineSlice(c) => ("nine_slice", serde_yaml_ng::to_value(c)),
            Component::LayoutBox(c) => ("layout_box", serde_yaml_ng::to_value(c)),
            Component::ClipRect(c) => ("clip_rect", serde_yaml_ng::to_value(c)),
            Component::Tooltip(c) => ("tooltip", serde_yaml_ng::to_value(c)),
            Component::ScrollBar(c) => ("scroll_bar", serde_yaml_ng::to_value(c)),
            Component::RichText(c) => ("rich_text", serde_yaml_ng::to_value(c)),
            Component::Fragment(c) => ("fragment", serde_yaml_ng::to_value(c)),
            Component::Style(c) => ("style", serde_yaml_ng::to_value(c)),
        };
        let value = value.map_err(serde::ser::Error::custom)?;
        let mut m = s.serialize_map(Some(1))?;
        m.serialize_entry(name, &value)?;
        m.end()
    }
}

impl<'de> serde::Deserialize<'de> for Component {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::{Error, MapAccess, Visitor};
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Component;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("map с одним ключом — именем компонента")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<Component, A::Error> {
                let (name, value): (String, serde_yaml_ng::Value) = a
                    .next_entry()?
                    .ok_or_else(|| A::Error::custom("пустой компонент"))?;
                fn from_value<T: serde::de::DeserializeOwned>(
                    v: &serde_yaml_ng::Value,
                ) -> Result<T, String> {
                    serde_yaml_ng::from_value(v.clone()).map_err(|e| format!("{e}"))
                }
                let c = match name.as_str() {
                    "canvas" => Component::Canvas(from_value(&value).map_err(A::Error::custom)?),
                    "panel" => Component::Panel(from_value(&value).map_err(A::Error::custom)?),
                    "glass_panel" => {
                        Component::GlassPanel(from_value(&value).map_err(A::Error::custom)?)
                    }
                    "text" => Component::Text(from_value(&value).map_err(A::Error::custom)?),
                    "button" => Component::Button(from_value(&value).map_err(A::Error::custom)?),
                    "checkbox" => {
                        Component::CheckBox(from_value(&value).map_err(A::Error::custom)?)
                    }
                    "progress_bar" => {
                        Component::ProgressBar(from_value(&value).map_err(A::Error::custom)?)
                    }
                    "slider" => Component::Slider(from_value(&value).map_err(A::Error::custom)?),
                    "scroll_view" => {
                        Component::ScrollView(from_value(&value).map_err(A::Error::custom)?)
                    }
                    "list_view" => {
                        Component::ListView(from_value(&value).map_err(A::Error::custom)?)
                    }
                    "grid_view" => {
                        Component::GridView(from_value(&value).map_err(A::Error::custom)?)
                    }
                    "radio_button" => {
                        Component::RadioButton(from_value(&value).map_err(A::Error::custom)?)
                    }
                    "tabs" => Component::Tabs(from_value(&value).map_err(A::Error::custom)?),
                    "text_input" => {
                        Component::TextInput(from_value(&value).map_err(A::Error::custom)?)
                    }
                    "dropdown" => {
                        Component::Dropdown(from_value(&value).map_err(A::Error::custom)?)
                    }
                    "image" => Component::Image(from_value(&value).map_err(A::Error::custom)?),
                    "nine_slice" => {
                        Component::NineSlice(from_value(&value).map_err(A::Error::custom)?)
                    }
                    "layout_box" => {
                        Component::LayoutBox(from_value(&value).map_err(A::Error::custom)?)
                    }
                    "clip_rect" => {
                        Component::ClipRect(from_value(&value).map_err(A::Error::custom)?)
                    }
                    "tooltip" => Component::Tooltip(from_value(&value).map_err(A::Error::custom)?),
                    "scroll_bar" => {
                        Component::ScrollBar(from_value(&value).map_err(A::Error::custom)?)
                    }
                    "rich_text" => {
                        Component::RichText(from_value(&value).map_err(A::Error::custom)?)
                    }
                    "fragment" => {
                        Component::Fragment(from_value(&value).map_err(A::Error::custom)?)
                    }
                    "style" => Component::Style(from_value(&value).map_err(A::Error::custom)?),
                    other => {
                        return Err(A::Error::custom(format!("неизвестный компонент '{other}'")))
                    }
                };
                if a.next_entry::<String, serde_yaml_ng::Value>()?.is_some() {
                    return Err(A::Error::custom("компонент — ровно одна map: имя + поля"));
                }
                Ok(c)
            }
        }
        d.deserialize_map(V)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Canvas {}

/// Цветная панель (частный случай Image с заливкой).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Panel {
    #[serde(default = "default_panel_color")]
    pub color: [f32; 4],
    /// Радиус скругления углов, px (0 — прямые углы). На эмите зажимается
    /// до min(w, h)/2 (CSS border-radius): при пределе панель — капсула.
    /// Углы — четверть-диски из SDF-плашки атласа, см. emit_panel.
    #[serde(default)]
    pub corner_radius: f32,
}

fn default_panel_color() -> [f32; 4] {
    [0.08, 0.08, 0.10, 0.9]
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            color: default_panel_color(),
            corner_radius: 0.0,
        }
    }
}

/// Сцено-зависимое матовое стекло в игровом UI.
/// Альфа tint задаёт долю тонировки, НЕ прозрачность итоговой подложки:
/// UI-шейдер заменяет sharp scene на размытую сцену внутри маски.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GlassPanel {
    pub tint: [f32; 4],
    /// Радиус размытия в пикселях экрана (0..32).
    pub blur_radius: f32,
    /// Смещение пробы фона в пикселях (0..8).
    pub refraction_strength: f32,
    pub corner_radius: f32,
    pub border_width: f32,
    pub border_opacity: f32,
}
impl Default for GlassPanel {
    fn default() -> Self {
        Self {
            tint: [0.85, 0.93, 1.0, 0.22],
            blur_radius: 12.0,
            refraction_strength: 0.5,
            corner_radius: 18.0,
            border_width: 1.0,
            border_opacity: 0.4,
        }
    }
}

/// Многострочный текст (shaping — cosmic-text).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Text {
    /// Ключ шрифта: rel-путь без расширения относительно assets/fonts
    /// (загрузка — app-сторона). "default" — первый загруженный.
    #[serde(default = "default_font")]
    pub font: String,
    #[serde(default = "default_text_size")]
    pub size: f32,
    #[serde(default)]
    pub value: String,
    #[serde(default = "default_white")]
    pub color: [f32; 4],
    #[serde(default)]
    pub align: TextAlign,
    /// Перенос по ширине rect (иначе — одна линия, ширина по содержимому).
    #[serde(default)]
    pub wrap: bool,
    /// Трекинг (letter-spacing): дополнительный интервал между глифами, px.
    /// В ширину линии входит и замыкающий интервал (как в CSS).
    #[serde(default)]
    pub letter_spacing: f32,
    /// Свечение: полупрозрачный дубль текста под основным проходом. Цвет
    /// дубля; alpha 0 — свечение выключено.
    #[serde(default)]
    pub glow: [f32; 4],
}

fn default_font() -> String {
    "default".into()
}
fn default_text_size() -> f32 {
    16.0
}
fn default_white() -> [f32; 4] {
    [1.0; 4]
}

impl Default for Text {
    fn default() -> Self {
        Self {
            font: default_font(),
            size: default_text_size(),
            value: String::new(),
            color: default_white(),
            align: TextAlign::default(),
            wrap: false,
            letter_spacing: 0.0,
            glow: [0.0; 4],
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}

/// Кнопка: фон с визуальными состояниями + подпись (монолитный вариант —
/// композиция с дочерним Text при необходимости всегда возможна).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Button {
    #[serde(default = "default_font")]
    pub font: String,
    #[serde(default = "default_text_size")]
    pub size: f32,
    #[serde(default)]
    pub text: String,
    #[serde(default = "default_normal")]
    pub normal: [f32; 4],
    #[serde(default = "default_hover")]
    pub hover: [f32; 4],
    #[serde(default = "default_pressed")]
    pub pressed: [f32; 4],
    #[serde(default = "default_white")]
    pub text_color: [f32; 4],
    /// Скругление фона, px (как Panel.corner_radius; 0 — прямые углы).
    /// С текстурой не работает — квад текстуры прямоугольный.
    #[serde(default)]
    pub corner_radius: f32,
    /// Текстура фона (путь от assets/, png). Пусто — цветная заливка
    /// normal/hover/pressed. Задана — состояние рисуется текстурой,
    /// затинтованной цветом состояния (белый = без тинта).
    #[serde(default)]
    pub image: String,
    /// Текстура при наведении/фокусе; пусто — fallback на `image`.
    #[serde(default)]
    pub hover_image: String,
    /// Текстура при нажатии; пусто — fallback на `hover_image`, затем `image`.
    #[serde(default)]
    pub pressed_image: String,
}

fn default_normal() -> [f32; 4] {
    [0.16, 0.16, 0.19, 1.0]
}
fn default_hover() -> [f32; 4] {
    [0.22, 0.22, 0.26, 1.0]
}
fn default_pressed() -> [f32; 4] {
    [0.10, 0.10, 0.12, 1.0]
}

impl Default for Button {
    fn default() -> Self {
        Self {
            font: default_font(),
            size: default_text_size(),
            text: String::new(),
            normal: default_normal(),
            hover: default_hover(),
            pressed: default_pressed(),
            text_color: default_white(),
            corner_radius: 0.0,
            image: String::new(),
            hover_image: String::new(),
            pressed_image: String::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProgressBar {
    #[serde(default)]
    pub value: f32,
    #[serde(default = "default_fill")]
    pub fill: [f32; 4],
    #[serde(default = "default_back")]
    pub back: [f32; 4],
}

fn default_fill() -> [f32; 4] {
    [0.30, 0.75, 0.30, 1.0]
}
fn default_back() -> [f32; 4] {
    [0.10, 0.10, 0.12, 1.0]
}

impl Default for ProgressBar {
    fn default() -> Self {
        Self {
            value: 0.0,
            fill: default_fill(),
            back: default_back(),
        }
    }
}

/// Флажок: бокс + подпись. Клик/Enter/Space тоглят `checked`, на отпускании
/// шлёт UiEventKind::Change со значением "true"/"false".
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CheckBox {
    #[serde(default)]
    pub checked: bool,
    #[serde(default = "default_font")]
    pub font: String,
    #[serde(default = "default_text_size")]
    pub size: f32,
    #[serde(default)]
    pub text: String,
    /// Сторона квадратного бокса, px.
    #[serde(default = "default_box_size")]
    pub box_size: f32,
    #[serde(default = "default_normal")]
    pub normal: [f32; 4],
    #[serde(default = "default_hover")]
    pub hover: [f32; 4],
    /// Заливка бокса и цвет галки при checked.
    #[serde(default = "default_check")]
    pub check: [f32; 4],
    #[serde(default = "default_white")]
    pub text_color: [f32; 4],
}

fn default_box_size() -> f32 {
    18.0
}
fn default_check() -> [f32; 4] {
    [0.30, 0.75, 0.30, 1.0]
}

impl Default for CheckBox {
    fn default() -> Self {
        Self {
            checked: false,
            font: default_font(),
            size: default_text_size(),
            text: String::new(),
            box_size: default_box_size(),
            normal: default_normal(),
            hover: default_hover(),
            check: default_check(),
            text_color: default_white(),
        }
    }
}

/// Ползунок: `value` зажимается в [min, max], `step` > 0 квантует (0 —
/// непрерывно). Drag мышью по треку, стрелки по фокусу; на отпускании —
/// UiEventKind::Change со значением числом.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Slider {
    #[serde(default)]
    pub value: f32,
    #[serde(default)]
    pub min: f32,
    #[serde(default = "default_slider_max")]
    pub max: f32,
    /// Квант изменения (> 0), 0 — непрерывный.
    #[serde(default)]
    pub step: f32,
    #[serde(default = "default_track_height")]
    pub track_height: f32,
    /// Сторона квадратной ручки, px.
    #[serde(default = "default_handle_size")]
    pub handle_size: f32,
    #[serde(default = "default_fill")]
    pub fill: [f32; 4],
    #[serde(default = "default_back")]
    pub back: [f32; 4],
    #[serde(default = "default_handle_color")]
    pub handle: [f32; 4],
}

fn default_slider_max() -> f32 {
    1.0
}
fn default_track_height() -> f32 {
    4.0
}
fn default_handle_size() -> f32 {
    14.0
}
fn default_handle_color() -> [f32; 4] {
    [0.92, 0.92, 0.95, 1.0]
}

impl Default for Slider {
    fn default() -> Self {
        Self {
            value: 0.0,
            min: 0.0,
            max: default_slider_max(),
            step: 0.0,
            track_height: default_track_height(),
            handle_size: default_handle_size(),
            fill: default_fill(),
            back: default_back(),
            handle: default_handle_color(),
        }
    }
}

/// Скроллируемая зона. Размер — из anchors/offsets (auto-size нет);
/// `scroll_x`/`scroll_y` зажимаются рантаймом в [0, контент − видимая зона]
/// при каждой раскладке и на колесе.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScrollView {
    /// Keep the anchored scroll viewport inside its parent vertically.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fit_parent_height: bool,
    #[serde(default)]
    pub scroll_x: f32,
    #[serde(default)]
    pub scroll_y: f32,
    /// Runtime-only full collection extent: off-screen rows still contribute
    /// to scrollbar size and clamping without instantiating their widgets.
    #[serde(skip)]
    pub virtual_content: [f32; 2],
    /// Шаг колеса на линию, px.
    #[serde(default = "default_wheel_step")]
    pub wheel_step: f32,
    /// Ширина полос прокрутки, px (0 — не рисовать).
    #[serde(default)]
    pub bar_width: f32,
    #[serde(default = "default_bar_track")]
    pub bar_track: [f32; 4],
    #[serde(default = "default_bar_handle")]
    pub bar_handle: [f32; 4],
}

fn default_wheel_step() -> f32 {
    40.0
}
fn default_bar_track() -> [f32; 4] {
    [0.10, 0.10, 0.12, 0.7]
}
fn default_bar_handle() -> [f32; 4] {
    [0.45, 0.45, 0.50, 0.9]
}

impl Default for ScrollView {
    fn default() -> Self {
        Self {
            fit_parent_height: false,
            scroll_x: 0.0,
            scroll_y: 0.0,
            virtual_content: [0.0; 2],
            wheel_step: default_wheel_step(),
            bar_width: 6.0,
            bar_track: default_bar_track(),
            bar_handle: default_bar_handle(),
        }
    }
}

/// Stable-key selection. Multi mode toggles keys on repeated activation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollectionSelectionMode {
    None,
    #[default]
    Single,
    Multiple,
}

/// Common retained selection state of data-driven collection widgets.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CollectionView {
    /// Typed list-valued ViewModel property in this canvas owner.
    pub items_source: String,
    /// Relative .guit asset; loaded once per UI rebuild.
    pub item_template: String,
    /// Item field containing an application stable key (optional). The
    /// observable collection's ItemId remains authoritative at runtime.
    #[serde(default)]
    pub key_field: String,
    #[serde(default)]
    pub selection_mode: CollectionSelectionMode,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub selected_keys: Vec<u64>,
    /// Placeholder shown when the collection is empty.
    #[serde(default = "default_collection_empty_text")]
    pub empty_text: String,
    /// Extra rows before and after the viewport; bounded recycled widget pool.
    #[serde(
        default = "default_collection_overscan",
        skip_serializing_if = "is_default_collection_overscan"
    )]
    pub overscan_rows: u16,
    /// Pixels of viewport padding [left, top, right, bottom].
    #[serde(default)]
    pub padding: [f32; 4],
}

fn default_collection_empty_text() -> String {
    "Нет элементов".to_string()
}
fn default_collection_overscan() -> u16 {
    2
}
fn is_default_collection_overscan(value: &u16) -> bool {
    *value == default_collection_overscan()
}

impl Default for CollectionView {
    fn default() -> Self {
        Self {
            items_source: String::new(),
            item_template: String::new(),
            key_field: String::new(),
            selection_mode: CollectionSelectionMode::Single,
            selected_keys: Vec::new(),
            empty_text: default_collection_empty_text(),
            overscan_rows: default_collection_overscan(),
            padding: [0.0; 4],
        }
    }
}

/// ListView lays out items top-to-bottom, inside its own scroll viewport.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ListView {
    #[serde(flatten)]
    pub collection: CollectionView,
    #[serde(default = "default_collection_cell")]
    pub row_height: f32,
    #[serde(default)]
    pub spacing: f32,
}

fn default_collection_cell() -> f32 {
    40.0
}

impl Default for ListView {
    fn default() -> Self {
        Self {
            collection: CollectionView::default(),
            row_height: default_collection_cell(),
            spacing: 0.0,
        }
    }
}

/// GridView uses either fixed columns or a width-derived count (columns=0).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GridView {
    #[serde(flatten)]
    pub collection: CollectionView,
    #[serde(default)]
    pub columns: u16,
    #[serde(default = "default_collection_cell")]
    pub cell_width: f32,
    #[serde(default = "default_collection_cell")]
    pub cell_height: f32,
    #[serde(default)]
    pub spacing: f32,
}

impl Default for GridView {
    fn default() -> Self {
        Self {
            collection: CollectionView::default(),
            columns: 0,
            cell_width: default_collection_cell(),
            cell_height: default_collection_cell(),
            spacing: 0.0,
        }
    }
}

/// Радиокнопка: как CheckBox, но включение снимает `checked` у всех
/// RadioButton документа с тем же непустым `group`. Пустая группа —
/// одиночная кнопка (снимает только саму себя).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RadioButton {
    #[serde(default)]
    pub checked: bool,
    #[serde(default = "default_font")]
    pub font: String,
    #[serde(default = "default_text_size")]
    pub size: f32,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub group: String,
    /// Сторона квадратного бокса, px.
    #[serde(default = "default_box_size")]
    pub box_size: f32,
    #[serde(default = "default_normal")]
    pub normal: [f32; 4],
    #[serde(default = "default_hover")]
    pub hover: [f32; 4],
    /// Заливка бокса и цвет точки при checked.
    #[serde(default = "default_check")]
    pub check: [f32; 4],
    #[serde(default = "default_white")]
    pub text_color: [f32; 4],
}

impl Default for RadioButton {
    fn default() -> Self {
        Self {
            checked: false,
            font: default_font(),
            size: default_text_size(),
            text: String::new(),
            group: String::new(),
            box_size: default_box_size(),
            normal: default_normal(),
            hover: default_hover(),
            check: default_check(),
            text_color: default_white(),
        }
    }
}

/// Вкладки. Заголовки рисуются равными долями по ширине rect'а в полосе
/// высотой `header_height` сверху; интерактивна только полоса заголовков.
/// `active` зажимается к последней вкладке при раскладке.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tabs {
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub active: usize,
    #[serde(default = "default_tab_header")]
    pub header_height: f32,
    #[serde(default = "default_font")]
    pub font: String,
    #[serde(default = "default_text_size")]
    pub size: f32,
    #[serde(default = "default_normal")]
    pub normal: [f32; 4],
    #[serde(default = "default_hover")]
    pub hover: [f32; 4],
    #[serde(default = "default_tab_active")]
    pub active_color: [f32; 4],
    #[serde(default = "default_white")]
    pub text_color: [f32; 4],
}

fn default_tab_header() -> f32 {
    28.0
}
fn default_tab_active() -> [f32; 4] {
    [0.22, 0.22, 0.26, 1.0]
}

impl Default for Tabs {
    fn default() -> Self {
        Self {
            labels: vec!["Вкладка 1".into(), "Вкладка 2".into()],
            active: 0,
            header_height: default_tab_header(),
            font: default_font(),
            size: default_text_size(),
            normal: default_normal(),
            hover: default_hover(),
            active_color: default_tab_active(),
            text_color: default_white(),
        }
    }
}

/// Однострочное текстовое поле (волна TextInput). Редактирование —
/// рантайм-состояние (каретка, блинк), в документе живёт только
/// `value`. Фон: normal/hover/active (последний — при редактировании).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TextInput {
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub placeholder: String,
    #[serde(default = "default_font")]
    pub font: String,
    #[serde(default = "default_text_size")]
    pub size: f32,
    #[serde(default = "default_normal")]
    pub normal: [f32; 4],
    #[serde(default = "default_hover")]
    pub hover: [f32; 4],
    /// Фон при редактировании.
    #[serde(default = "default_tab_active")]
    pub active: [f32; 4],
    #[serde(default = "default_white")]
    pub text_color: [f32; 4],
    #[serde(default = "default_placeholder_color")]
    pub placeholder_color: [f32; 4],
    #[serde(default = "default_white")]
    pub caret_color: [f32; 4],
}

fn default_placeholder_color() -> [f32; 4] {
    [0.5, 0.5, 0.55, 0.8]
}

impl Default for TextInput {
    fn default() -> Self {
        Self {
            value: String::new(),
            placeholder: String::new(),
            font: default_font(),
            size: default_text_size(),
            normal: default_normal(),
            hover: default_hover(),
            active: default_tab_active(),
            text_color: default_white(),
            placeholder_color: default_placeholder_color(),
            caret_color: default_white(),
        }
    }
}

/// Выпадающий список (волна TextInput). Открытый список рисует строки
/// вниз от кнопки — оверлей в z документа (поздний элемент = выше).
/// `open` транзиентен — в .gui не пишется.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Dropdown {
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub selected: usize,
    /// Высота строки кнопки и пунктов, px.
    #[serde(default = "default_row_height")]
    pub row_height: f32,
    #[serde(default = "default_font")]
    pub font: String,
    #[serde(default = "default_text_size")]
    pub size: f32,
    #[serde(default = "default_normal")]
    pub normal: [f32; 4],
    #[serde(default = "default_hover")]
    pub hover: [f32; 4],
    /// Фон выбранного пункта / открытой кнопки.
    #[serde(default = "default_tab_active")]
    pub active: [f32; 4],
    #[serde(default = "default_white")]
    pub text_color: [f32; 4],
    /// Список открыт (транзиент, не сериализуется).
    #[serde(default, skip)]
    pub open: bool,
}

fn default_row_height() -> f32 {
    24.0
}

impl Default for Dropdown {
    fn default() -> Self {
        Self {
            options: vec!["Вариант 1".into(), "Вариант 2".into()],
            selected: 0,
            row_height: default_row_height(),
            font: default_font(),
            size: default_text_size(),
            normal: default_normal(),
            hover: default_hover(),
            active: default_tab_active(),
            text_color: default_white(),
            open: false,
        }
    }
}

/// Картинка из UI-атласа (Этап 4.7). `texture` — rel-путь ассета (загрузка и
/// декодинг — app-сторона, ядро получает готовый RGBA через `image_slot`).
/// Точечный элемент меряется в натуральный размер картинки (пока слот не
/// загружен — [0,0], раскладка уходит в stretch-фолбэк).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Image {
    #[serde(default)]
    pub texture: String,
    #[serde(default = "default_white")]
    pub color: [f32; 4],
}

impl Default for Image {
    fn default() -> Self {
        Self {
            texture: String::new(),
            color: default_white(),
        }
    }
}

/// Рамка 3×3 (Этап 4.7): углы рисуются 1:1 в px исходника, рёбра и центр
/// растягиваются. `insets` — [left, top, right, bottom] в px исходника.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NineSlice {
    #[serde(default)]
    pub texture: String,
    #[serde(default = "default_nine_insets")]
    pub insets: [f32; 4],
    #[serde(default = "default_white")]
    pub color: [f32; 4],
}

fn default_nine_insets() -> [f32; 4] {
    [12.0; 4]
}

impl Default for NineSlice {
    fn default() -> Self {
        Self {
            texture: String::new(),
            insets: default_nine_insets(),
            color: default_white(),
        }
    }
}

/// Контейнер раскладки. Правила (docs/ui.md): дети со вложенными anchors/
/// offsets кладутся явно; дети-«точки» (anchor min==max, offsets [0,0,w,h])
/// раскладываются: Vertical — столбец сверху вниз, Horizontal — строка,
/// Stack — все поверх друг друга (размер контейнера), Grid — таблица
/// columns×rows заполнением по строкам (ячейки — равные доли зоны).
/// Cross-axis: ширина ребёнка = measured, если >0, иначе вся зона.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct LayoutBox {
    #[serde(default)]
    pub kind: LayoutKind,
    #[serde(default)]
    pub spacing: f32,
    /// [left, bottom, right, top] — внутренние отступы зоны раскладки.
    #[serde(default)]
    pub padding: [f32; 4],
    /// Grid: число колонок (0 — авто: ceil(√N)). Прочим видам не нужно.
    #[serde(default, skip_serializing_if = "is_zero_u16")]
    pub columns: u16,
    /// Grid: фиксированная высота строки, px (None — равные доли зоны).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_height: Option<f32>,
}

fn is_zero_u16(v: &u16) -> bool {
    *v == 0
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayoutKind {
    #[default]
    Vertical,
    Horizontal,
    Stack,
    Grid,
}

impl Default for LayoutBox {
    fn default() -> Self {
        Self {
            kind: LayoutKind::Vertical,
            spacing: 0.0,
            padding: [0.0; 4],
            columns: 0,
            row_height: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ClipRect {}

/// Подсказка элемента (волна виджетов 11-19): показывается поверх всех
/// после `delay_ms` hover/фокуса элемента-носителя. Размер бокса — по
/// метрикам текста + отступы; позиция — над элементом (кламп экрана).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tooltip {
    #[serde(default)]
    pub text: String,
    #[serde(default = "default_tooltip_delay")]
    pub delay_ms: u32,
    #[serde(default = "default_font")]
    pub font: String,
    #[serde(default = "default_tooltip_size")]
    pub size: f32,
    #[serde(default = "default_panel_color")]
    pub bg: [f32; 4],
    #[serde(default = "default_white")]
    pub text_color: [f32; 4],
    /// Скругление фона бокса, px (как Panel.corner_radius; 0 — прямые углы).
    #[serde(default)]
    pub corner_radius: f32,
}

fn default_tooltip_delay() -> u32 {
    500
}
fn default_tooltip_size() -> f32 {
    14.0
}

impl Default for Tooltip {
    fn default() -> Self {
        Self {
            text: String::new(),
            delay_ms: default_tooltip_delay(),
            font: default_font(),
            size: default_tooltip_size(),
            bg: default_panel_color(),
            text_color: default_white(),
            corner_radius: 0.0,
        }
    }
}

/// Полоса прокрутки как самостоятельный 0..1-виджет (колесо/драг/стрелки).
/// Ручка — квадрат со стороной `thickness` (доля контента полосе без
/// data-source неизвестна — не притворяемся; frac-ручки у внутренних полос
/// ScrollView). Синк со ScrollView — из графов: биндинг/нодами
/// (scroll_view.scroll_y = scrollbar.value × (контент−вид), docs/ui.md).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScrollBar {
    #[serde(default)]
    pub value: f32,
    /// true — вертикальная (трек сверху вниз), false — горизонтальная.
    #[serde(default = "default_true")]
    pub vertical: bool,
    /// Толщина полосы = сторона квадратной ручки, px.
    #[serde(default = "default_scrollbar_thickness")]
    pub thickness: f32,
    /// Шаг колеса над полосой — доля 0..1.
    #[serde(default = "default_scrollbar_wheel_step")]
    pub wheel_step: f32,
    #[serde(default = "default_bar_track")]
    pub track: [f32; 4],
    #[serde(default = "default_bar_handle")]
    pub handle: [f32; 4],
}

fn default_scrollbar_thickness() -> f32 {
    10.0
}
fn default_scrollbar_wheel_step() -> f32 {
    0.1
}

impl Default for ScrollBar {
    fn default() -> Self {
        Self {
            value: 0.0,
            vertical: true,
            thickness: default_scrollbar_thickness(),
            wheel_step: default_scrollbar_wheel_step(),
            track: default_bar_track(),
            handle: default_bar_handle(),
        }
    }
}

/// Цветной сегмент RichText: font/size общие на компонент, сегменты
/// отличаются только цветом.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RichSegment {
    #[serde(default)]
    pub text: String,
    #[serde(default = "default_white")]
    pub color: [f32; 4],
}

impl Default for RichSegment {
    fn default() -> Self {
        Self {
            text: String::new(),
            color: default_white(),
        }
    }
}

/// Многосегментный текст: единый шейпинг по склейке сегментов, глифы
/// красятся по байтовым смещениям кластеров. wrap — как у Text (флаг
/// хранится; max_width в рантайм пока не проводится — паритет Text).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RichText {
    #[serde(default = "default_font")]
    pub font: String,
    #[serde(default = "default_text_size")]
    pub size: f32,
    #[serde(default)]
    pub segments: Vec<RichSegment>,
    #[serde(default)]
    pub align: TextAlign,
    #[serde(default)]
    pub wrap: bool,
}

impl Default for RichText {
    fn default() -> Self {
        Self {
            font: default_font(),
            size: default_text_size(),
            segments: Vec::new(),
            align: TextAlign::default(),
            wrap: false,
        }
    }
}

/// Слот UI-фрагмента (компонент): ссылка на `.gui` + переопределения
/// параметров. Путь — от assets/ (как текстуры/шрифты; читатель .ges даёт
/// assets/-префикс — мир при загрузке снимает, см. on_disk в world/ui.rs).
/// Переопределение не из объявленных фрагментом параметров — WARN (опечатка
/// автора), подстановки не будет.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Fragment {
    #[serde(default)]
    pub path: String,
    /// Значения параметров экземпляра (по имени; дефолты — в документе
    /// фрагмента, UiDocument::params).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<UiParam>,
}

/// Максимальная глубина вложенности фрагментов (проверка цепочки ловит
/// циклы раньше; это страховка от экспоненциального раздувания деревьев).
const FRAGMENT_MAX_DEPTH: usize = 32;

impl UiDocument {
    /// Раскрыть слоты UI-фрагментов (заменить содержимым внешних `.gui`):
    /// элемент с компонентом Fragment — слот; элементы фрагмента вставляются
    /// сразу после него (z-порядок = «дети»), имена с префиксом
    /// `#<имя слота>/` (уже префиксованное имя слота канваса даёт вложенный
    /// `#<id>/slot/`), корни подвешиваются к слоту, анимации фрагмента едут
    /// с тем же префиксом. Компонент Fragment снимается — слот остаётся
    /// контейнером со своим transform (геометрия слота). Строковые поля
    /// вставленных элементов проходят подстановку `{параметр}`.
    ///
    /// Загрузка внешних документов — через `loader` (ядро диска не касается).
    /// Отказ любого шага (файл бит/отсутствует, цикл, конфликт имён,
    /// переопределение неизвестного параметра) — WARN в лог и слот остаётся
    /// пустым контейнером (паритет битого канваса — мир рисует остальное).
    /// Пустой path у слота — тихий пропуск (свежий слот до выбора .gui).
    pub fn expand_fragments(&mut self, loader: &mut dyn FnMut(&str) -> Result<UiDocument, String>) {
        let mut chain = Vec::new();
        expand_doc(self, loader, &mut chain);
    }
}

/// Итерация по документу с раскрытием слотов (рекурсия — по вложенным
/// фрагментам через `expand_slot`). Индексы: вставка идёт ПОСЛЕ текущего,
/// обрабатываемые элементы не сдвигаются.
fn expand_doc(
    doc: &mut UiDocument,
    loader: &mut dyn FnMut(&str) -> Result<UiDocument, String>,
    chain: &mut Vec<String>,
) {
    let mut i = 0;
    while i < doc.elements.len() {
        let frag = doc.elements[i].components.iter().find_map(|c| match c {
            Component::Fragment(f) => Some(f.clone()),
            _ => None,
        });
        let Some(frag) = frag else {
            i += 1;
            continue;
        };
        expand_slot(doc, i, &frag, loader, chain);
        i += 1;
    }
}

/// Раскрытие одного слота по индексу. Все отказы — WARN, слот остаётся
/// контейнером без компонента (кроме пустого path: компонент тоже снимаем —
/// слот честный пустой контейнер).
fn expand_slot(
    doc: &mut UiDocument,
    idx: usize,
    frag: &Fragment,
    loader: &mut dyn FnMut(&str) -> Result<UiDocument, String>,
    chain: &mut Vec<String>,
) {
    // Снимаем компонент в любом случае: после expand в рантайме не должно
    // остаться ни одного Fragment (защита от повторного прохода).
    let comps = &mut doc.elements[idx].components;
    let pos = comps
        .iter()
        .position(|c| matches!(c, Component::Fragment(_)))
        .expect("слот найден по компоненту");
    comps.remove(pos);

    if frag.path.is_empty() {
        return; // свежий слот — тихий пропуск
    }
    if chain.len() >= FRAGMENT_MAX_DEPTH {
        log::warn!(
            "UI-фрагмент «{}»: глубина вложенности > {FRAGMENT_MAX_DEPTH} — пропуск",
            frag.path
        );
        return;
    }
    if chain.iter().any(|p| p == &frag.path) {
        log::warn!(
            "UI-фрагмент «{}»: цикл включений ({}) — пропуск",
            frag.path,
            chain.join(" → ")
        );
        return;
    }
    chain.push(frag.path.clone());
    let loaded = loader(&frag.path);
    let mut sub = match loaded {
        Ok(d) => d,
        Err(e) => {
            log::warn!("UI-фрагмент «{}»: {e}", frag.path);
            chain.pop();
            return;
        }
    };
    // Вложенные слоты фрагмента раскрываем ДО вставки (общая цепочка —
    // цикл A→B→A ловится здесь).
    expand_doc(&mut sub, loader, chain);
    chain.pop();

    // Параметры: дефолты документа фрагмента, переопределения слота.
    // Переопределение неизвестного имени — WARN (опечатка), иначе молча
    // не подставится и автор не узнает.
    let mut params: std::collections::HashMap<String, UiValue> = std::collections::HashMap::new();
    for p in &sub.params {
        params.insert(p.name.clone(), p.value.clone());
    }
    let mut warned_unknown = false;
    for o in &frag.params {
        if !params.contains_key(&o.name) && !warned_unknown {
            log::warn!(
                "UI-фрагмент «{}»: параметр «{}» не объявлен в документе фрагмента",
                frag.path,
                o.name
            );
            warned_unknown = true;
        }
        params.insert(o.name.clone(), o.value.clone());
    }

    // Префикс: имя слота уже может нести префикс канваса (`#12/slot`) —
    // префикс = имя + «/», добавляя «#» только если его нет.
    let slot_name = doc.elements[idx].name.clone();
    let prefix = if slot_name.starts_with('#') {
        format!("{slot_name}/")
    } else {
        format!("#{slot_name}/")
    };
    // Атомарность: конфликт любого имени — слот без содержимого.
    for fe in &sub.elements {
        let renamed = format!("{prefix}{}", fe.name);
        if doc.find(&renamed).is_some() {
            log::warn!(
                "UI-фрагмент «{}»: имя «{renamed}» уже занято — слот оставлен пустым",
                frag.path
            );
            return;
        }
    }
    let mut warned_missing: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (k, fe) in sub.elements.iter().enumerate() {
        let mut el = fe.clone();
        // Вложенное раскрытие внутри фрагмента уже дало имена с '#'
        // («#inner/leaf») — при композиции префиксов '#' не дублируем:
        // «#outer/» + «inner/leaf». Имена из .gui '#' не начинаются.
        let local_name = fe.name.strip_prefix('#').unwrap_or(&fe.name);
        el.name = format!("{prefix}{local_name}");
        el.parent = Some(match fe.parent.as_deref() {
            Some(p) => format!("{prefix}{}", p.strip_prefix('#').unwrap_or(p)),
            None => slot_name.clone(),
        });
        substitute_params(&mut el, &params, &mut warned_missing);
        doc.elements.insert(idx + 1 + k, el);
    }
    for mut a in sub.animations {
        a.name = format!("{prefix}{}", a.name);
        for t in &mut a.tracks {
            t.path = format!("{prefix}{}", t.path);
        }
        doc.animations.push(a);
    }
}

/// Подстановка `{параметр}` во все строковые поля компонентов элемента
/// (тексты, подписи, пути текстур, пункты списков — единое правило «все
/// строки»). Токен не из параметров остаётся литералом; похожий на имя
/// (буква/подчёркивание + буквы/цифры/подчёркивания, без пробелов) — WARN
/// один раз на имя. Color в строку не подставляется — WARN, литерал.
fn substitute_params(
    el: &mut UiElement,
    params: &std::collections::HashMap<String, UiValue>,
    warned: &mut std::collections::HashSet<String>,
) {
    for c in &mut el.components {
        match c {
            Component::Text(t) => sub(&mut t.value, params, warned),
            Component::Button(b) => {
                sub(&mut b.text, params, warned);
                sub(&mut b.font, params, warned);
                sub(&mut b.image, params, warned);
                sub(&mut b.hover_image, params, warned);
                sub(&mut b.pressed_image, params, warned);
            }
            Component::CheckBox(b) => {
                sub(&mut b.text, params, warned);
                sub(&mut b.font, params, warned);
            }
            Component::RadioButton(b) => {
                sub(&mut b.text, params, warned);
                sub(&mut b.font, params, warned);
                sub(&mut b.group, params, warned);
            }
            Component::Tabs(t) => {
                for l in &mut t.labels {
                    sub(l, params, warned);
                }
                sub(&mut t.font, params, warned);
            }
            Component::TextInput(t) => {
                sub(&mut t.value, params, warned);
                sub(&mut t.placeholder, params, warned);
                sub(&mut t.font, params, warned);
            }
            Component::Dropdown(d) => {
                for o in &mut d.options {
                    sub(o, params, warned);
                }
                sub(&mut d.font, params, warned);
            }
            Component::Image(im) => sub(&mut im.texture, params, warned),
            Component::NineSlice(ns) => sub(&mut ns.texture, params, warned),
            Component::Tooltip(t) => {
                sub(&mut t.text, params, warned);
                sub(&mut t.font, params, warned);
            }
            Component::RichText(t) => {
                for s in &mut t.segments {
                    sub(&mut s.text, params, warned);
                }
                sub(&mut t.font, params, warned);
            }
            // Остальные — без строковых полей; вложенный Fragment не трогаем
            // (его path читается до подстановки).
            _ => {}
        }
    }
}

/// Подстановка в одну строку: `{имя}` → значение параметра. `{{`/`}}`
/// экранирования нет — правило простое: неизвестный токен остаётся как есть.
fn sub(
    s: &mut String,
    params: &std::collections::HashMap<String, UiValue>,
    warned: &mut std::collections::HashSet<String>,
) {
    if !s.contains('{') {
        return;
    }
    let src = std::mem::take(s);
    let mut out = String::with_capacity(src.len());
    let mut rest = src.as_str();
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('}') else {
            // Незакрытая скобка — литерал до конца.
            out.push_str(&rest[start..]);
            rest = "";
            break;
        };
        let name = &after[..end];
        let name_like = !name.is_empty()
            && (name
                .chars()
                .next()
                .is_some_and(|c| c.is_alphabetic() || c == '_'))
            && name.chars().all(|c| c.is_alphanumeric() || c == '_');
        match params.get(name) {
            Some(UiValue::Str(v)) => out.push_str(v),
            Some(UiValue::F32(v)) => {
                if v.fract() == 0.0 && v.abs() < 1e9 {
                    out.push_str(&format!("{v:.0}"));
                } else {
                    out.push_str(&format!("{v}"));
                }
            }
            Some(UiValue::Bool(v)) => out.push_str(if *v { "true" } else { "false" }),
            Some(UiValue::Color(_)) => {
                if warned.insert(name.to_string()) {
                    log::warn!("UI-фрагмент: параметр «{name}» — цвет, в строку не подставляется");
                }
                out.push_str(&rest[start..=start + end + 1]);
            }
            None if name_like => {
                if warned.insert(name.to_string()) {
                    log::warn!("UI-фрагмент: параметр «{name}» не задан — оставлен «{{{name}}}»");
                }
                out.push_str(&rest[start..=start + end + 1]);
            }
            None => {
                // Не похоже на имя (пробелы/цифры в начале) — литерал.
                out.push_str(&rest[start..=start + end + 1]);
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    *s = out;
}
