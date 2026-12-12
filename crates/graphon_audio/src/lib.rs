//! graphon_audio — звуковая подсистема GraphonEngine: OpenAL Soft + EFX.
//!
//! Архитектура (этапы 11a–11d): состояние звука живёт в мире и редакторе,
//! крейт — исполнитель. Каждый кадр `World::audio_frame()` собирает снимок
//! [`system::AudioFrame`] (слушатель из камеры + эмиттеры), а
//! [`system::AudioSystem`] транслирует его в вызовы OpenAL. Нет устройства —
//! подсистема тихо работает вхолостую, движок функционален беззвучно.
//!
//! DLL грузится в рантайме без линковки (см. [`ffi`]): поставка движка —
//! `vendor/openal-soft/OpenAL32.dll` (запуск из корня репозитория), рядом
//! с exe — под обычным именем `OpenAL32.dll`. Источник поставки —
//! официальный билд OpenAL Soft 1.24.3 (LGPL-2.1+, COPYING в vendor/).

pub mod buffer;
pub mod device;
pub mod effects;
pub mod ffi;
pub mod system;
pub mod tone;
pub mod voice;

pub use buffer::{AudioAsset, AudioLibrary};
pub use device::AudioDevice;
pub use effects::{EchoParams, ReverbParams, ReverbPreset};
pub use system::{
    AudioFrame, AudioSettings, AudioSystem, EmitterFrame, OneShotGroup, OneShotOptions,
};
pub use voice::{
    OneShotCheckpoint, PhysicalVoiceState, VoiceCheckpoint, VoiceEvent, VoicePolicy, VoiceStatus,
};
