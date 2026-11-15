//! Таблицы портов нод: BgNodeKind::inputs/outputs (этап R8: механический вынос из behavior_graph.rs без изменения логики).
use super::*;

impl BgNodeKind {
    /// Входные порты: у событий пусто, у прочих первый — exec «пуск».
    pub fn inputs(&self) -> &'static [BgPort] {
        const NONE: &[BgPort] = &[];
        const ZERO: BgPort = data_in("a", BgValue::F32(0.0));
        const BRANCH: &[BgPort] = &[EXEC_IN, data_in("условие", BgValue::Bool(false))];
        const SEQ_DELAY: &[BgPort] = &[EXEC_IN];
        const TRANSLATE: &[BgPort] = &[EXEC_IN, data_in("дельта", BgValue::Vec3([0.0; 3]))];
        const ROTATE: &[BgPort] = &[EXEC_IN, data_in("градусы", BgValue::Vec3([0.0; 3]))];
        const SET_ENABLED: &[BgPort] = &[
            EXEC_IN,
            data_in("включить", BgValue::Bool(true)),
            data_in("цель", BgValue::Entity(0)),
        ];
        const SET_POS: &[BgPort] = &[
            EXEC_IN,
            data_in("куда", BgValue::Vec3([0.0; 3])),
            data_in("цель", BgValue::Entity(0)),
        ];
        const LOOK_AT: &[BgPort] = &[
            EXEC_IN,
            data_in("откуда", BgValue::Vec3([0.0; 3])),
            data_in("на что", BgValue::Vec3([0.0; 3])),
        ];
        const MOVE_CHAR: &[BgPort] = &[
            EXEC_IN,
            data_in("сдвиг", BgValue::Vec3([0.0; 3])),
            data_in("радиус", BgValue::F32(0.4)),
            data_in("полувысота", BgValue::F32(0.5)),
        ];
        const SPAWN: &[BgPort] = &[EXEC_IN, data_in("позиция", BgValue::Vec3([0.0; 3]))];
        const SPAWN_LIGHT: &[BgPort] = &[
            EXEC_IN,
            data_in("позиция", BgValue::Vec3([0.0; 3])),
            data_in("цвет", BgValue::Vec3([1.0, 0.72, 0.4])),
            data_in("интенсивность", BgValue::F32(8.0)),
            data_in("радиус", BgValue::F32(10.0)),
        ];
        const DESTROY: &[BgPort] = &[EXEC_IN, data_in("цель", BgValue::Entity(0))];
        const SET_TAG: &[BgPort] = &[EXEC_IN, data_in("цель", BgValue::Entity(0))];
        const SET_VAR: &[BgPort] = &[EXEC_IN, data_in("значение", BgValue::F32(0.0))];
        const PLAY_ANIM: &[BgPort] = &[
            EXEC_IN,
            data_in("слой", BgValue::F32(0.0)),
            data_in("фейд", BgValue::F32(0.3)),
            data_in("цель", BgValue::Entity(0)),
        ];
        const PLAY_SECTION: &[BgPort] = &[
            EXEC_IN,
            data_in("секция", BgValue::F32(0.0)),
            data_in("слой", BgValue::F32(0.0)),
            data_in("фейд", BgValue::F32(0.3)),
            data_in("цель", BgValue::Entity(0)),
        ];
        const JUMP_SECTION: &[BgPort] = &[
            EXEC_IN,
            data_in("секция", BgValue::F32(0.0)),
            data_in("слой", BgValue::F32(0.0)),
            data_in("цель", BgValue::Entity(0)),
        ];
        const PLAY_SOUND: &[BgPort] = &[
            EXEC_IN,
            data_in("громкость", BgValue::F32(1.0)),
            data_in("питч", BgValue::F32(1.0)),
        ];
        const DAMAGE: &[BgPort] = &[
            EXEC_IN,
            data_in("сила", BgValue::F32(1.0)),
            data_in("цель", BgValue::Entity(0)),
        ];
        // Событие: входы — четыре слота payload + адресат («кому» 0 — всем).
        const SEND_EVENT: &[BgPort] = &[
            EXEC_IN,
            data_in("число", BgValue::F32(0.0)),
            data_in("флаг", BgValue::Bool(false)),
            data_in("вектор", BgValue::Vec3([0.0; 3])),
            data_in("сущность", BgValue::Entity(0)),
            data_in("кому", BgValue::Entity(0)),
        ];
        // Вызов подграфа: те же четыре слота (имена целевых переменных —
        // в теле ноды); адресата нет — исполняется на текущей сущности.
        const RUN_GRAPH: &[BgPort] = &[
            EXEC_IN,
            data_in("число", BgValue::F32(0.0)),
            data_in("флаг", BgValue::Bool(false)),
            data_in("вектор", BgValue::Vec3([0.0; 3])),
            data_in("сущность", BgValue::Entity(0)),
        ];
        const RAYCAST: &[BgPort] = &[
            EXEC_IN,
            data_in("откуда", BgValue::Vec3([0.0; 3])),
            data_in("взгляд", BgValue::Vec3([0.0, 0.0, -1.0])),
            data_in("даль", BgValue::F32(100.0)),
        ];
        const WEAPON: &[BgPort] = &[
            EXEC_IN,
            data_in("откуда", BgValue::Vec3([0.0; 3])),
            data_in("взгляд", BgValue::Vec3([0.0, 0.0, -1.0])),
            data_in("даль", BgValue::F32(100.0)),
        ];
        const RELOAD: &[BgPort] = &[EXEC_IN];
        const CHASE: &[BgPort] = &[EXEC_IN];
        const MOVETO: &[BgPort] = &[
            EXEC_IN,
            data_in("куда", BgValue::Vec3([0.0; 3])),
            data_in("скорость", BgValue::F32(1.0)),
        ];
        const RAGDOLL: &[BgPort] = &[EXEC_IN, data_in("цель", BgValue::Entity(0))];
        const STOP_SOUND: &[BgPort] = &[EXEC_IN];
        const SET_VOLUME: &[BgPort] = &[EXEC_IN, data_in("громкость", BgValue::F32(1.0))];
        const STOP_ANIM: &[BgPort] = &[
            EXEC_IN,
            data_in("фейд", BgValue::F32(0.3)),
            data_in("цель", BgValue::Entity(0)),
        ];
        const PLAY_NLA: &[BgPort] = &[
            EXEC_IN,
            data_in("скорость", BgValue::F32(1.0)),
            data_in("цель", BgValue::Entity(0)),
        ];
        const STOP_NLA: &[BgPort] = &[EXEC_IN, data_in("цель", BgValue::Entity(0))];
        const MACHINE_ANIM: &[BgPort] = &[EXEC_IN, data_in("цель", BgValue::Entity(0))];
        const SET_MACHINE: &[BgPort] = &[EXEC_IN, data_in("цель", BgValue::Entity(0))];
        const SET_MACHINE_FADE: &[BgPort] = &[EXEC_IN];
        const SET_MACHINE_PARAM: &[BgPort] = &[
            EXEC_IN,
            data_in("значение", BgValue::F32(0.0)),
            data_in("цель", BgValue::Entity(0)),
        ];
        const SET_MACHINE_PARAM_BOOL: &[BgPort] = &[
            EXEC_IN,
            data_in("значение", BgValue::Bool(false)),
            data_in("цель", BgValue::Entity(0)),
        ];
        const PLAY_SPACE: &[BgPort] = &[
            EXEC_IN,
            data_in("спейс", BgValue::F32(0.0)),
            data_in("слой", BgValue::F32(0.0)),
            data_in("фейд", BgValue::F32(0.3)),
            data_in("цель", BgValue::Entity(0)),
        ];
        const STOP_SPACE: &[BgPort] = &[
            EXEC_IN,
            data_in("спейс", BgValue::F32(0.0)),
            data_in("фейд", BgValue::F32(0.3)),
            data_in("цель", BgValue::Entity(0)),
        ];
        const SET_PARAM: &[BgPort] = &[
            EXEC_IN,
            data_in("ось", BgValue::F32(0.0)),
            data_in("значение", BgValue::F32(0.0)),
            data_in("цель", BgValue::Entity(0)),
        ];
        const LAYER_WEIGHT: &[BgPort] = &[
            EXEC_IN,
            data_in("слой", BgValue::F32(0.0)),
            data_in("вес", BgValue::F32(1.0)),
            data_in("цель", BgValue::Entity(0)),
        ];
        const ROOT_MOTION: &[BgPort] = &[
            EXEC_IN,
            data_in("вкл", BgValue::Bool(true)),
            data_in("цель", BgValue::Entity(0)),
        ];
        const TARGET_PORTS: &[BgPort] = &[
            EXEC_IN,
            data_in("вкл", BgValue::Bool(true)),
            data_in("на кого", BgValue::Entity(0)),
        ];
        const AB_F32: &[BgPort] = &[ZERO, data_in("b", BgValue::F32(0.0))];
        const LERP: &[BgPort] = &[
            data_in("a", BgValue::F32(0.0)),
            data_in("b", BgValue::F32(0.0)),
            data_in("t", BgValue::F32(0.0)),
        ];
        const NOT: &[BgPort] = &[data_in("a", BgValue::Bool(false))];
        const AND: &[BgPort] = &[
            data_in("a", BgValue::Bool(false)),
            data_in("b", BgValue::Bool(false)),
        ];
        const WHO: &[BgPort] = &[data_in("у кого", BgValue::Entity(0))];
        const SET_VEC3_VAR: &[BgPort] = &[EXEC_IN, data_in("значение", BgValue::Vec3([0.0; 3]))];
        const XYZ: &[BgPort] = &[
            ZERO,
            data_in("y", BgValue::F32(0.0)),
            data_in("z", BgValue::F32(0.0)),
        ];
        const VEC3_IN: &[BgPort] = &[data_in("вектор", BgValue::Vec3([0.0; 3]))];
        const AB_VEC3: &[BgPort] = &[
            data_in("a", BgValue::Vec3([0.0; 3])),
            data_in("b", BgValue::Vec3([0.0; 3])),
        ];
        const SCALE: &[BgPort] = &[
            data_in("вектор", BgValue::Vec3([0.0; 3])),
            data_in("множитель", BgValue::F32(1.0)),
        ];
        const A_F32: &[BgPort] = &[ZERO];
        const CLAMP: &[BgPort] = &[
            ZERO,
            data_in("мин", BgValue::F32(0.0)),
            data_in("макс", BgValue::F32(1.0)),
        ];
        match self {
            BgNodeKind::OnStart
            | BgNodeKind::OnUpdate
            | BgNodeKind::OnKey { .. }
            | BgNodeKind::OnCollision
            | BgNodeKind::OnDeath
            | BgNodeKind::OnDamageTaken
            | BgNodeKind::OnEvent { .. }
            | BgNodeKind::OnAnimEvent { .. }
            | BgNodeKind::OnMachineEvent { .. }
            | BgNodeKind::OnMachineAnimEvent { .. }
            | BgNodeKind::OnMachineMarker { .. } => NONE,
            BgNodeKind::Branch => BRANCH,
            BgNodeKind::Sequence | BgNodeKind::Delay { .. } | BgNodeKind::Log { .. } => SEQ_DELAY,
            BgNodeKind::Translate => TRANSLATE,
            BgNodeKind::Rotate => ROTATE,
            BgNodeKind::SetEnabled => SET_ENABLED,
            BgNodeKind::SetPosition => SET_POS,
            BgNodeKind::CameraLookAt => LOOK_AT,
            BgNodeKind::MoveCharacter => MOVE_CHAR,
            BgNodeKind::SpawnObject { .. } => SPAWN,
            BgNodeKind::SpawnLight => SPAWN_LIGHT,
            BgNodeKind::Destroy => DESTROY,
            BgNodeKind::AddTag { .. } | BgNodeKind::RemoveTag { .. } => SET_TAG,
            BgNodeKind::SetVar { .. } => SET_VAR,
            BgNodeKind::SetVarVec3 { .. } => SET_VEC3_VAR,
            BgNodeKind::PlayAnim { .. } => PLAY_ANIM,
            BgNodeKind::StopAnim { .. } => STOP_ANIM,
            BgNodeKind::PlayMachineAnim { .. } | BgNodeKind::StopMachineAnim { .. } => MACHINE_ANIM,
            BgNodeKind::SetMachine { .. } => SET_MACHINE,
            BgNodeKind::SetMachineFade { .. } => SET_MACHINE_FADE,
            BgNodeKind::SetMachineParamF32 { .. } => SET_MACHINE_PARAM,
            BgNodeKind::SetMachineParamBool { .. } => SET_MACHINE_PARAM_BOOL,
            BgNodeKind::PlayNla { .. } => PLAY_NLA,
            BgNodeKind::StopNla => STOP_NLA,
            BgNodeKind::PlaySection => PLAY_SECTION,
            BgNodeKind::JumpSection => JUMP_SECTION,
            BgNodeKind::PlayBlendSpace => PLAY_SPACE,
            BgNodeKind::StopBlendSpace => STOP_SPACE,
            BgNodeKind::SetAnimParam => SET_PARAM,
            BgNodeKind::SetLayerWeight => LAYER_WEIGHT,
            BgNodeKind::SetRootMotion => ROOT_MOTION,
            BgNodeKind::SetAimTarget
            | BgNodeKind::SetLookTarget
            | BgNodeKind::SetIkTarget
            | BgNodeKind::SetNlaIkTarget { .. } => TARGET_PORTS,
            BgNodeKind::PlaySound { .. } | BgNodeKind::PlaySoundLoop { .. } => PLAY_SOUND,
            BgNodeKind::Damage { .. } | BgNodeKind::Heal { .. } | BgNodeKind::SetHealth { .. } => {
                DAMAGE
            }
            BgNodeKind::SendEvent { .. } => SEND_EVENT,
            BgNodeKind::RunGraph { .. } => RUN_GRAPH,
            BgNodeKind::Raycast => RAYCAST,
            BgNodeKind::Weapon { .. } => WEAPON,
            BgNodeKind::Reload => RELOAD,
            BgNodeKind::Chase { .. } => CHASE,
            BgNodeKind::MoveTo { .. } => MOVETO,
            BgNodeKind::Ragdoll { .. } => RAGDOLL,
            BgNodeKind::StopSound => STOP_SOUND,
            BgNodeKind::SetVolume => SET_VOLUME,
            BgNodeKind::ConstantScalar { .. }
            | BgNodeKind::ConstantBool { .. }
            | BgNodeKind::ConstantVec3 { .. }
            | BgNodeKind::ConstantEntity { .. }
            | BgNodeKind::GetVar { .. }
            | BgNodeKind::GetVarVec3 { .. }
            | BgNodeKind::GetCameraYaw
            | BgNodeKind::GetGravityY
            | BgNodeKind::LookInput
            | BgNodeKind::IsGrounded
            | BgNodeKind::IsAction { .. }
            | BgNodeKind::ActionPressed { .. }
            | BgNodeKind::AxisInput { .. } => NONE,
            BgNodeKind::GetPosition
            | BgNodeKind::GetHealth { .. }
            | BgNodeKind::HasTag { .. }
            | BgNodeKind::GetMachineParam { .. } => WHO,
            BgNodeKind::SelfEntity
            | BgNodeKind::OtherEntity
            | BgNodeKind::CollisionImpulse
            | BgNodeKind::DeltaTime
            | BgNodeKind::Time
            | BgNodeKind::MoveInput
            | BgNodeKind::FindByTag { .. }
            | BgNodeKind::CameraRay => NONE,
            BgNodeKind::Add
            | BgNodeKind::Subtract
            | BgNodeKind::Multiply
            | BgNodeKind::Divide
            | BgNodeKind::Compare { .. } => AB_F32,
            BgNodeKind::Lerp => LERP,
            BgNodeKind::Not => NOT,
            BgNodeKind::And => AND,
            BgNodeKind::MakeVec3 => XYZ,
            BgNodeKind::BreakVec3 | BgNodeKind::NormalizeVec3 => VEC3_IN,
            BgNodeKind::Vec3Add | BgNodeKind::Vec3Sub => AB_VEC3,
            BgNodeKind::Vec3Scale => SCALE,
            BgNodeKind::Sin | BgNodeKind::Cos | BgNodeKind::Abs => A_F32,
            BgNodeKind::Clamp => CLAMP,
        }
    }

    /// Выходные порты (exec у событий/потока/действий, data у остальных).
    pub fn outputs(&self) -> &'static [BgPort] {
        const NEXT: &[BgPort] = &[EXEC_NEXT];
        const BRANCH: &[BgPort] = &[
            BgPort {
                name: "да",
                ty: BgType::Exec,
                default: None,
            },
            BgPort {
                name: "нет",
                ty: BgType::Exec,
                default: None,
            },
        ];
        const SEQ: &[BgPort] = &[
            BgPort {
                name: "1",
                ty: BgType::Exec,
                default: None,
            },
            BgPort {
                name: "2",
                ty: BgType::Exec,
                default: None,
            },
        ];
        const DELAY: &[BgPort] = &[BgPort {
            name: "после",
            ty: BgType::Exec,
            default: None,
        }];
        const F32_VAL: &[BgPort] = &[data_out("значение", BgType::F32)];
        const BOOL_VAL: &[BgPort] = &[data_out("значение", BgType::Bool)];
        const VEC3_VAL: &[BgPort] = &[data_out("значение", BgType::Vec3)];
        const ENTITY_VAL: &[BgPort] = &[data_out("значение", BgType::Entity)];
        const F32_RES: &[BgPort] = &[data_out("результат", BgType::F32)];
        const BOOL_RES: &[BgPort] = &[data_out("результат", BgType::Bool)];
        const LOOK: &[BgPort] = &[data_out("dx", BgType::F32), data_out("dy", BgType::F32)];
        const XYZ_OUT: &[BgPort] = &[
            data_out("x", BgType::F32),
            data_out("y", BgType::F32),
            data_out("z", BgType::F32),
        ];
        // Луч: exec-продолжение + результат пуска (порт 1..4 — local ноды
        // (Option<BgRayHit>); мимо — цель 0, дистанция 0, точка/нормаль нулевые).
        const RAY_OUT: &[BgPort] = &[
            EXEC_NEXT,
            data_out("цель", BgType::Entity),
            data_out("дистанция", BgType::F32),
            data_out("точка", BgType::Vec3),
            data_out("нормаль", BgType::Vec3),
        ];
        // Спавн света: exec-продолжение + id заспавненного (порт 1 —
        // local ноды; 0 — спавна не было).
        const SPAWN_LIGHT_OUT: &[BgPort] = &[EXEC_NEXT, data_out("свет", BgType::Entity)];
        // Навигация (55): exec «прибыл»/«не удалось» + Bool «идёт»
        // (порт 2 читает rt.paths; неудача сбрасывает состояние).
        const MOVETO_OUT: &[BgPort] = &[
            BgPort {
                name: "прибыл",
                ty: BgType::Exec,
                default: None,
            },
            BgPort {
                name: "не удалось",
                ty: BgType::Exec,
                default: None,
            },
            data_out("идёт", BgType::Bool),
        ];
        // Ragdoll: «не удалось» (порт 1) — нет физики/куклы у цели
        // (забыт флаг ragdoll на ноде сцены?).
        const RAGDOLL_OUT: &[BgPort] = &[
            EXEC_NEXT,
            BgPort {
                name: "не удалось",
                ty: BgType::Exec,
                default: None,
            },
        ];
        const CAM_RAY: &[BgPort] = &[
            data_out("откуда", BgType::Vec3),
            data_out("взгляд", BgType::Vec3),
        ];
        // Оружие: exec + выстрел/цель/дистанция/точка/нормаль/магазин/запас.
        const WEAPON_OUT: &[BgPort] = &[
            EXEC_NEXT,
            data_out("выстрел", BgType::Bool),
            data_out("цель", BgType::Entity),
            data_out("дистанция", BgType::F32),
            data_out("точка", BgType::Vec3),
            data_out("нормаль", BgType::Vec3),
            data_out("магазин", BgType::F32),
            data_out("запас", BgType::F32),
        ];
        // Получение урона: exec + источник/величина (порт 1/2 — rt.events.damage).
        const DAMAGE_TAKEN_OUT: &[BgPort] = &[
            EXEC_NEXT,
            data_out("источник", BgType::Entity),
            data_out("величина", BgType::F32),
        ];
        // Пользовательское событие: exec + отправитель и четыре слота payload
        // (порт 1..5 — payload ноды кадра).
        const EVENT_OUT: &[BgPort] = &[
            EXEC_NEXT,
            data_out("отправитель", BgType::Entity),
            data_out("число", BgType::F32),
            data_out("флаг", BgType::Bool),
            data_out("вектор", BgType::Vec3),
            data_out("сущность", BgType::Entity),
        ];
        // Вызов подграфа: «далее» / «не удалось» (порты 0/1) + четыре
        // data-выхода (порт 2..5) — значения переменных подграфа после
        // исполнения (имена целевых переменных — в теле ноды, как у входов).
        const RUN_GRAPH_OUT: &[BgPort] = &[
            EXEC_NEXT,
            BgPort {
                name: "не удалось",
                ty: BgType::Exec,
                default: None,
            },
            data_out("число", BgType::F32),
            data_out("флаг", BgType::Bool),
            data_out("вектор", BgType::Vec3),
            data_out("сущность", BgType::Entity),
        ];
        match self {
            BgNodeKind::OnStart
            | BgNodeKind::OnUpdate
            | BgNodeKind::OnKey { .. }
            | BgNodeKind::OnCollision
            | BgNodeKind::OnDeath
            | BgNodeKind::OnAnimEvent { .. }
            | BgNodeKind::OnMachineEvent { .. }
            | BgNodeKind::OnMachineAnimEvent { .. }
            | BgNodeKind::OnMachineMarker { .. } => NEXT,
            BgNodeKind::OnDamageTaken => DAMAGE_TAKEN_OUT,
            BgNodeKind::OnEvent { .. } => EVENT_OUT,
            BgNodeKind::Branch => BRANCH,
            BgNodeKind::Sequence => SEQ,
            BgNodeKind::Delay { .. } => DELAY,
            BgNodeKind::Translate
            | BgNodeKind::Rotate
            | BgNodeKind::SetEnabled
            | BgNodeKind::SetPosition
            | BgNodeKind::CameraLookAt
            | BgNodeKind::MoveCharacter
            | BgNodeKind::SpawnObject { .. }
            | BgNodeKind::Destroy
            | BgNodeKind::SetVar { .. }
            | BgNodeKind::SetVarVec3 { .. }
            | BgNodeKind::Log { .. }
            | BgNodeKind::PlayAnim { .. }
            | BgNodeKind::StopAnim { .. }
            | BgNodeKind::PlayMachineAnim { .. }
            | BgNodeKind::StopMachineAnim { .. }
            | BgNodeKind::SetMachine { .. }
            | BgNodeKind::SetMachineFade { .. }
            | BgNodeKind::SetMachineParamF32 { .. }
            | BgNodeKind::SetMachineParamBool { .. }
            | BgNodeKind::PlayNla { .. }
            | BgNodeKind::StopNla
            | BgNodeKind::PlaySection
            | BgNodeKind::JumpSection
            | BgNodeKind::PlayBlendSpace
            | BgNodeKind::StopBlendSpace
            | BgNodeKind::SetAnimParam
            | BgNodeKind::SetLayerWeight
            | BgNodeKind::SetRootMotion
            | BgNodeKind::SetAimTarget
            | BgNodeKind::SetLookTarget
            | BgNodeKind::SetIkTarget
            | BgNodeKind::SetNlaIkTarget { .. }
            | BgNodeKind::PlaySound { .. }
            | BgNodeKind::PlaySoundLoop { .. }
            | BgNodeKind::Damage { .. }
            | BgNodeKind::Heal { .. }
            | BgNodeKind::SetHealth { .. }
            | BgNodeKind::SendEvent { .. }
            | BgNodeKind::Chase { .. }
            | BgNodeKind::AddTag { .. }
            | BgNodeKind::RemoveTag { .. }
            | BgNodeKind::StopSound
            | BgNodeKind::SetVolume => NEXT,
            BgNodeKind::MoveTo { .. } => MOVETO_OUT,
            BgNodeKind::Ragdoll { .. } => RAGDOLL_OUT,
            BgNodeKind::RunGraph { .. } => RUN_GRAPH_OUT,
            BgNodeKind::Raycast => RAY_OUT,
            BgNodeKind::SpawnLight => SPAWN_LIGHT_OUT,
            BgNodeKind::Weapon { .. } => WEAPON_OUT,
            BgNodeKind::Reload => NEXT,
            BgNodeKind::ConstantScalar { .. }
            | BgNodeKind::GetVar { .. }
            | BgNodeKind::DeltaTime
            | BgNodeKind::Time
            | BgNodeKind::CollisionImpulse => F32_VAL,
            BgNodeKind::ConstantBool { .. } => BOOL_VAL,
            BgNodeKind::ConstantVec3 { .. } | BgNodeKind::MoveInput => VEC3_VAL,
            BgNodeKind::GetVarVec3 { .. } => VEC3_VAL,
            BgNodeKind::GetPosition => VEC3_VAL,
            BgNodeKind::GetCameraYaw | BgNodeKind::GetGravityY => F32_VAL,
            BgNodeKind::IsGrounded
            | BgNodeKind::HasTag { .. }
            | BgNodeKind::IsAction { .. }
            | BgNodeKind::ActionPressed { .. } => BOOL_VAL,
            BgNodeKind::AxisInput { .. } => F32_VAL,
            BgNodeKind::LookInput => LOOK,
            BgNodeKind::SelfEntity
            | BgNodeKind::OtherEntity
            | BgNodeKind::ConstantEntity { .. }
            | BgNodeKind::FindByTag { .. } => ENTITY_VAL,
            BgNodeKind::CameraRay => CAM_RAY,
            BgNodeKind::GetHealth { .. } | BgNodeKind::GetMachineParam { .. } => F32_VAL,
            BgNodeKind::Add
            | BgNodeKind::Subtract
            | BgNodeKind::Multiply
            | BgNodeKind::Divide
            | BgNodeKind::Lerp => F32_RES,
            BgNodeKind::Compare { .. } | BgNodeKind::Not | BgNodeKind::And => BOOL_RES,
            BgNodeKind::MakeVec3
            | BgNodeKind::Vec3Add
            | BgNodeKind::Vec3Sub
            | BgNodeKind::Vec3Scale
            | BgNodeKind::NormalizeVec3 => VEC3_VAL,
            BgNodeKind::BreakVec3 => XYZ_OUT,
            BgNodeKind::Sin | BgNodeKind::Cos | BgNodeKind::Clamp | BgNodeKind::Abs => F32_RES,
        }
    }
}

impl BgNodeKind {
    /// Схема параметров вида (v2): паритет serde-полей варианта —
    /// обязательные (нет serde-дефолта) и опциональные с теми же
    /// значениями. Для яровых видов пусто (их спеки в graphon_behavior).
    pub fn param_specs(&self) -> &'static [BgParamSpec] {
        use BgParamDefault::{Bool as DBool, Str as DStr, F32 as DF32};
        use BgParamType::{Bool as TBool, Str as TStr, F32 as TF32};
        match self {
            // Спавн: параметры спавненного графа — открытая карта
            // `params.<имя>` (значения — как script_params .ges).
            BgNodeKind::SpawnObject { .. } => {
                const P: &[BgParamSpec] = &[
                    BgParamSpec::required_with_options("mesh", TStr, BgParamOptions::SRC_MESH_PATH),
                    BgParamSpec::with_default("script", TStr, DStr("")),
                    BgParamSpec::with_default("collider", TBool, DBool(false)),
                ];
                P
            }
            BgNodeKind::PlayAnim { .. } | BgNodeKind::StopAnim { .. } => {
                const P: &[BgParamSpec] = &[BgParamSpec::with_default("clip", TStr, DStr(""))];
                P
            }
            BgNodeKind::PlayMachineAnim { .. } | BgNodeKind::StopMachineAnim { .. } => {
                const P: &[BgParamSpec] = &[BgParamSpec::with_default("entry", TStr, DStr(""))];
                P
            }
            BgNodeKind::SetMachine { .. } => {
                const P: &[BgParamSpec] = &[BgParamSpec::with_options(
                    "path",
                    TStr,
                    DStr(""),
                    BgParamOptions::SRC_MACHINE_PATH,
                )];
                P
            }
            BgNodeKind::SetMachineFade { .. } => {
                const P: &[BgParamSpec] = &[BgParamSpec::with_default("scale", TF32, DF32(1.0))];
                P
            }
            BgNodeKind::SetMachineParamF32 { .. } | BgNodeKind::SetMachineParamBool { .. } => {
                const P: &[BgParamSpec] = &[BgParamSpec::with_default("param", TStr, DStr(""))];
                P
            }
            BgNodeKind::PlayNla { .. } => {
                const P: &[BgParamSpec] = &[BgParamSpec::with_options(
                    "nla",
                    TStr,
                    DStr(""),
                    BgParamOptions::SRC_NLA_PATH,
                )];
                P
            }
            BgNodeKind::SetNlaIkTarget { .. } => {
                const P: &[BgParamSpec] = &[BgParamSpec::with_default("strip", TStr, DStr(""))];
                P
            }
            BgNodeKind::PlaySound { .. } | BgNodeKind::PlaySoundLoop { .. } => {
                const P: &[BgParamSpec] = &[
                    BgParamSpec::required_with_options(
                        "buffer",
                        TStr,
                        BgParamOptions::SRC_SOUND_BUFFER,
                    ),
                    BgParamSpec::with_options("bus", TStr, DStr(""), BgParamOptions::SRC_AUDIO_BUS),
                    BgParamSpec::with_default("trim_start", TF32, DF32(0.0)),
                    BgParamSpec::with_default("trim_end", TF32, DF32(0.0)),
                ];
                P
            }
            BgNodeKind::Damage { .. } | BgNodeKind::Heal { .. } | BgNodeKind::SetHealth { .. } => {
                const P: &[BgParamSpec] = &[BgParamSpec::with_default("var", TStr, DStr("hp"))];
                P
            }
            BgNodeKind::Weapon { .. } => {
                const P: &[BgParamSpec] = &[
                    BgParamSpec::required("damage", TF32),
                    BgParamSpec::required("rpm", TF32),
                    BgParamSpec::required("magazine", TF32),
                    BgParamSpec::required("reserve", TF32),
                    BgParamSpec::required("reload_time", TF32),
                    BgParamSpec::required("spread_deg", TF32),
                    BgParamSpec::required("tracer", TBool),
                    BgParamSpec::with_default("fx.tracer_name", TStr, DStr("Трейсер")),
                    BgParamSpec::with_default("fx.flash_name", TStr, DStr("Вспышка")),
                    BgParamSpec::with_default("fx.tracer_mesh", TStr, DStr("procedural:cube")),
                    BgParamSpec::with_default("fx.tracer_thickness", TF32, DF32(0.012)),
                    BgParamSpec::with_default("fx.tracer_lifetime", TF32, DF32(0.05)),
                    BgParamSpec::with_default("fx.flash_lifetime", TF32, DF32(0.03)),
                    BgParamSpec::with_default("fx.muzzle_right", TF32, DF32(0.12)),
                    BgParamSpec::with_default("fx.muzzle_down", TF32, DF32(0.08)),
                    BgParamSpec::with_default("var", TStr, DStr("hp")),
                ];
                P
            }
            BgNodeKind::Chase { .. } => {
                const P: &[BgParamSpec] = &[
                    BgParamSpec::required_with_options(
                        "target_tag",
                        TStr,
                        BgParamOptions::SRC_TAGS,
                    ),
                    BgParamSpec::with_default("include_children", TBool, DBool(false)),
                    BgParamSpec::required("speed", TF32),
                    BgParamSpec::required("attack_range", TF32),
                    BgParamSpec::required("attack_damage", TF32),
                    BgParamSpec::required("attack_rate", TF32),
                    BgParamSpec::required("radius", TF32),
                    BgParamSpec::required("half_height", TF32),
                    BgParamSpec::with_default("var", TStr, DStr("hp")),
                ];
                P
            }
            BgNodeKind::MoveTo { .. } => {
                const P: &[BgParamSpec] = &[
                    BgParamSpec::with_default("radius", TF32, DF32(0.4)),
                    BgParamSpec::with_default("half_height", TF32, DF32(0.5)),
                    BgParamSpec::with_default("arrive", TF32, DF32(0.3)),
                ];
                P
            }
            BgNodeKind::Ragdoll { .. } => {
                const P: &[BgParamSpec] =
                    &[BgParamSpec::with_default("active", TBool, DBool(true))];
                P
            }
            BgNodeKind::RunGraph { .. } => {
                const P: &[BgParamSpec] = &[
                    BgParamSpec::required_with_options(
                        "path",
                        TStr,
                        BgParamOptions::SRC_GRAPH_PATH,
                    ),
                    BgParamSpec::with_default("f32_var", TStr, DStr("")),
                    BgParamSpec::with_default("bool_var", TStr, DStr("")),
                    BgParamSpec::with_default("vec3_var", TStr, DStr("")),
                    BgParamSpec::with_default("entity_var", TStr, DStr("")),
                ];
                P
            }
            BgNodeKind::AddTag { .. } | BgNodeKind::RemoveTag { .. } => {
                const P: &[BgParamSpec] = &[BgParamSpec::required_with_options(
                    "tag",
                    TStr,
                    BgParamOptions::SRC_TAGS,
                )];
                P
            }
            BgNodeKind::HasTag { .. } | BgNodeKind::FindByTag { .. } => {
                const P: &[BgParamSpec] = &[
                    BgParamSpec::required_with_options("tag", TStr, BgParamOptions::SRC_TAGS),
                    BgParamSpec::with_default("include_children", TBool, DBool(false)),
                ];
                P
            }
            BgNodeKind::GetHealth { .. } => {
                const P: &[BgParamSpec] = &[BgParamSpec::with_default("var", TStr, DStr("hp"))];
                P
            }
            BgNodeKind::GetMachineParam { .. } => {
                const P: &[BgParamSpec] = &[BgParamSpec::with_default("param", TStr, DStr(""))];
                P
            }
            _ => &[],
        }
    }

    /// Префиксы открытых карт-параметров (ключи `prefix.<имя>`; значения —
    /// как script_params): компиляция не считает их неизвестными.
    pub fn param_map_prefixes(&self) -> &'static [&'static str] {
        match self {
            BgNodeKind::SpawnObject { .. } => &["params."],
            _ => &[],
        }
    }
}
