//! Доменные ноды реестра: обёртка [`EnumDef`] над вариантами старого enum
//! [`BgNodeKind`] (мир-зависимые виды — анимация, бой, звук, теги,
//! трансформы, навигация). Яровые виды (события, поток, переменные,
//! математика) — дефы в graphon_behavior; enum-варианты яровых живут
//! только для моста v1 и тестов-конструкторов, в реестр не идут.
//!
//! Порты/титулы/спеки — от образца варианта (`sample`); исполнение —
//! через [`exec_kind`]/[`eval_kind`] с реконструкцией варианта из
//! параметров узла (кеш — bake в план).

use super::*;

/// Деф реестра над вариантом enum. `sample` — образец с фиктивными
/// значениями обязательных полей: он даёт kind_id (serde-тег), титул,
/// таблицы портов; реальные значения узлов приходят из карты параметров.
pub struct EnumDef {
    kind_id: String,
    category: BgNodeCategory,
    sample: BgNodeKind,
}

impl EnumDef {
    fn new(sample: BgNodeKind, category: BgNodeCategory) -> Self {
        let kind_id = kind_to_value(&sample)
            .get("kind")
            .and_then(|k| k.as_str())
            .unwrap_or_default()
            .to_string();
        assert!(
            !kind_id.is_empty(),
            "у вида узла нет serde-тега kind: {sample:?}"
        );
        EnumDef {
            kind_id,
            category,
            sample,
        }
    }
}

impl BgNodeDef for EnumDef {
    fn kind_id(&self) -> &str {
        &self.kind_id
    }

    fn title(&self) -> &str {
        self.sample.title()
    }

    fn category(&self) -> BgNodeCategory {
        self.category
    }

    fn is_event(&self) -> bool {
        self.sample.is_event()
    }

    fn inputs(&self) -> &'static [BgPort] {
        self.sample.inputs()
    }

    fn outputs(&self) -> &'static [BgPort] {
        self.sample.outputs()
    }

    fn params(&self) -> &'static [BgParamSpec] {
        self.sample.param_specs()
    }

    fn param_map_prefixes(&self) -> &'static [&'static str] {
        self.sample.param_map_prefixes()
    }

    fn bake(&self, node: &BgNode) -> Result<Option<Arc<dyn std::any::Any + Send + Sync>>, String> {
        kind_from_node(node).map(|k| Some(Arc::new(k) as Arc<dyn std::any::Any + Send + Sync>))
    }

    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let Some(kind) = cx.baked::<BgNodeKind>().cloned() else {
            return;
        };
        let frame = cx.frame;
        let plan = cx.plan;
        let self_id = cx.self_id;
        let other = cx.other;
        let node_id = node.id;
        let world = cx
            .host
            .as_any_mut()
            .downcast_mut::<World>()
            .expect("BgHost — это World (доменные рукава)");
        let next = exec_kind(
            &kind,
            node_id,
            world,
            plan,
            &mut *cx.rt,
            frame,
            self_id,
            other,
        );
        if let Some(port) = next {
            cx.walk_to(port);
        }
    }

    fn eval_out(&self, node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let Some(kind) = cx.baked::<BgNodeKind>().cloned() else {
            return None;
        };
        eval_kind(&kind, node.id, port, cx)
    }
}

/// Все доменные виды (54 из 107 вариантов enum; остальные 53 — яровые
/// дефы graphon_behavior). Значения полей образцов — фиктивные: только
/// для kind_id/титула/таблиц портов.
pub fn enum_defs() -> Vec<EnumDef> {
    use BgNodeCategory::{Actions, Data, Navigation};
    let a = |k: BgNodeKind| EnumDef::new(k, Actions);
    vec![
        // Трансформы
        a(BgNodeKind::Translate),
        a(BgNodeKind::Rotate),
        a(BgNodeKind::SetEnabled),
        a(BgNodeKind::SetPosition),
        a(BgNodeKind::CameraLookAt),
        a(BgNodeKind::MoveCharacter),
        // Спавн и жизнь
        a(BgNodeKind::SpawnObject {
            mesh: String::new(),
            script: None,
            params: BTreeMap::new(),
            collider: false,
        }),
        a(BgNodeKind::SpawnLight),
        a(BgNodeKind::Destroy),
        // Анимация
        a(BgNodeKind::PlayAnim {
            clip: String::new(),
        }),
        a(BgNodeKind::StopAnim {
            clip: String::new(),
        }),
        a(BgNodeKind::PlayMachineAnim {
            entry: String::new(),
        }),
        a(BgNodeKind::StopMachineAnim {
            entry: String::new(),
        }),
        a(BgNodeKind::SetMachine {
            path: String::new(),
        }),
        a(BgNodeKind::SetMachineFade { scale: 1.0 }),
        a(BgNodeKind::SetMachineParamF32 {
            param: String::new(),
        }),
        a(BgNodeKind::SetMachineParamBool {
            param: String::new(),
        }),
        a(BgNodeKind::PlayNla { nla: String::new() }),
        a(BgNodeKind::StopNla),
        a(BgNodeKind::PlaySection),
        a(BgNodeKind::JumpSection),
        a(BgNodeKind::PlayBlendSpace),
        a(BgNodeKind::StopBlendSpace),
        a(BgNodeKind::SetAnimParam),
        a(BgNodeKind::SetLayerWeight),
        a(BgNodeKind::SetRootMotion),
        // Цели наведения
        a(BgNodeKind::SetAimTarget),
        a(BgNodeKind::SetLookTarget),
        a(BgNodeKind::SetIkTarget),
        a(BgNodeKind::SetNlaIkTarget {
            strip: String::new(),
        }),
        // Звук
        a(BgNodeKind::PlaySound {
            buffer: String::new(),
            bus: String::new(),
            trim_start: 0.0,
            trim_end: 0.0,
        }),
        a(BgNodeKind::PlaySoundLoop {
            buffer: String::new(),
            bus: String::new(),
            trim_start: 0.0,
            trim_end: 0.0,
        }),
        a(BgNodeKind::StopSound),
        a(BgNodeKind::SetVolume),
        // Бой
        a(BgNodeKind::Damage {
            var: default_hp_var(),
        }),
        a(BgNodeKind::Heal {
            var: default_hp_var(),
        }),
        a(BgNodeKind::SetHealth {
            var: default_hp_var(),
        }),
        a(BgNodeKind::Raycast),
        a(BgNodeKind::Weapon {
            damage: 0.0,
            rpm: 0.0,
            magazine: 0.0,
            reserve: 0.0,
            reload_time: 0.0,
            spread_deg: 0.0,
            tracer: false,
            fx: WeaponFx::default(),
            var: default_hp_var(),
        }),
        a(BgNodeKind::Reload),
        a(BgNodeKind::Chase {
            target_tag: String::new(),
            include_children: false,
            speed: 0.0,
            attack_range: 0.0,
            attack_damage: 0.0,
            attack_rate: 0.0,
            radius: 0.4,
            half_height: 0.5,
            var: default_hp_var(),
        }),
        a(BgNodeKind::Ragdoll { active: true }),
        // Связь графов
        a(BgNodeKind::RunGraph {
            path: String::new(),
            f32_var: String::new(),
            bool_var: String::new(),
            vec3_var: String::new(),
            entity_var: String::new(),
        }),
        // Теги
        a(BgNodeKind::AddTag { tag: String::new() }),
        a(BgNodeKind::RemoveTag { tag: String::new() }),
        // Навигация
        EnumDef::new(
            BgNodeKind::MoveTo {
                radius: 0.4,
                half_height: 0.5,
                arrive: 0.3,
            },
            Navigation,
        ),
        // Данные мира
        EnumDef::new(BgNodeKind::GetPosition, Data),
        EnumDef::new(BgNodeKind::GetCameraYaw, Data),
        EnumDef::new(BgNodeKind::GetGravityY, Data),
        EnumDef::new(
            BgNodeKind::GetHealth {
                var: default_hp_var(),
            },
            Data,
        ),
        EnumDef::new(
            BgNodeKind::GetMachineParam {
                param: String::new(),
            },
            Data,
        ),
        EnumDef::new(
            BgNodeKind::HasTag {
                tag: String::new(),
                include_children: false,
            },
            Data,
        ),
        EnumDef::new(
            BgNodeKind::FindByTag {
                tag: String::new(),
                include_children: false,
            },
            Data,
        ),
        EnumDef::new(BgNodeKind::CameraRay, Data),
    ]
}
