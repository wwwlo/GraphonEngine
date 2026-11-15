//! Звук поверх [`crate::host::BgHost`] (декомпозиция доменных видов):
//! разовый/луп-звук, стоп, громкость. Луп-ключ стабилен — (сущность,
//! нода): повторный exec обновляет громкость/питч, не плодя источников.

use crate::cx::ExecCx;
use crate::model::{
    data_in, exec_port, BgNode, BgParamDefault, BgParamOptions, BgParamSpec, BgParamType, BgPort,
    BgValue, NEXT_OUT,
};
use crate::registry::{BgNodeCategory, BgNodeDef};

const PLAY_SOUND_IN: &[BgPort] = &[
    exec_port("пуск"),
    data_in("громкость", BgValue::F32(1.0)),
    data_in("питч", BgValue::F32(1.0)),
];
const STOP_SOUND_IN: &[BgPort] = &[exec_port("пуск")];
const SET_VOLUME_IN: &[BgPort] = &[exec_port("пуск"), data_in("громкость", BgValue::F32(1.0))];

/// Схема звука: буфер обязателен, шина пуста — мастер, трим — секунды.
const fn sound_specs() -> &'static [BgParamSpec] {
    const P: &[BgParamSpec] = &[
        BgParamSpec::required_with_options(
            "buffer",
            BgParamType::Str,
            BgParamOptions::SRC_SOUND_BUFFER,
        )
        .with_label("буфер")
        .with_hint("assets/sounds/x.wav"),
        BgParamSpec::with_options(
            "bus",
            BgParamType::Str,
            BgParamDefault::Str(""),
            BgParamOptions::SRC_AUDIO_BUS,
        )
        .with_label("шина"),
        BgParamSpec::with_default("trim_start", BgParamType::F32, BgParamDefault::F32(0.0))
            .with_label("нач")
            .with_speed(0.02),
        BgParamSpec::with_default("trim_end", BgParamType::F32, BgParamDefault::F32(0.0))
            .with_label("кон")
            .with_speed(0.02),
    ];
    P
}

fn trim_of(node: &BgNode) -> (f32, f32) {
    (
        node.param_f32("trim_start", 0.0),
        node.param_f32("trim_end", 0.0),
    )
}

/// Разовый звук сущности (позиционный).
pub struct PlaySound;

impl BgNodeDef for PlaySound {
    fn kind_id(&self) -> &'static str {
        "play-sound"
    }
    fn title(&self) -> &'static str {
        "Звук: один раз"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Sound
    }
    fn inputs(&self) -> &'static [BgPort] {
        PLAY_SOUND_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        sound_specs()
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let gain = cx.eval_in_f32(1);
        let pitch = cx.eval_in_f32(2);
        cx.host.play_sound(
            cx.self_id,
            node.param_str("buffer"),
            node.param_str_or("bus", ""),
            gain,
            pitch,
            trim_of(node),
        );
        cx.next();
    }
}

/// Луп-звук сущности: upsert по ключу (сущность, нода).
pub struct PlaySoundLoop;

impl BgNodeDef for PlaySoundLoop {
    fn kind_id(&self) -> &'static str {
        "play-sound-loop"
    }
    fn title(&self) -> &'static str {
        "Звук: луп"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Sound
    }
    fn inputs(&self) -> &'static [BgPort] {
        PLAY_SOUND_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        sound_specs()
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let gain = cx.eval_in_f32(1);
        let pitch = cx.eval_in_f32(2);
        let key = format!("bg:{}:{}", cx.self_id, node.id);
        cx.host.play_sound_loop(
            cx.self_id,
            &key,
            node.param_str("buffer"),
            node.param_str_or("bus", ""),
            gain,
            pitch,
            trim_of(node),
        );
        cx.next();
    }
}

/// Погасить все луп-звуки сущности.
pub struct StopSound;

impl BgNodeDef for StopSound {
    fn kind_id(&self) -> &'static str {
        "stop-sound"
    }
    fn title(&self) -> &'static str {
        "Звук: стоп"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Sound
    }
    fn inputs(&self) -> &'static [BgPort] {
        STOP_SOUND_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        cx.host.stop_sound_loops(cx.self_id);
        cx.next();
    }
}

/// Громкость всех луп-звуков сущности.
pub struct SetVolume;

impl BgNodeDef for SetVolume {
    fn kind_id(&self) -> &'static str {
        "set-volume"
    }
    fn title(&self) -> &'static str {
        "Звук: громкость"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Sound
    }
    fn inputs(&self) -> &'static [BgPort] {
        SET_VOLUME_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let gain = cx.eval_in_f32(1);
        cx.host.set_sound_volume(cx.self_id, gain);
        cx.next();
    }
}

/// Дефы звука.
pub fn audio_defs() -> Vec<std::sync::Arc<dyn BgNodeDef>> {
    vec![
        std::sync::Arc::new(PlaySound),
        std::sync::Arc::new(PlaySoundLoop),
        std::sync::Arc::new(StopSound),
        std::sync::Arc::new(SetVolume),
    ]
}
