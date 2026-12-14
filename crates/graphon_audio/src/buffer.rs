//! Библиотека аудио-ассетов: декодированные f32-сэмплы по именам.
//!
//! По образцу TextureLibrary (graphon_render, этап 7b): приложение
//! декодирует файлы (WAV через hound), подсистема получает готовые сэмплы.
//! Ключ — имя (путь файла или «procedural:имя» из [`crate::tone`]).
//! Стерео-ассеты играются без позиционирования (ограничение OpenAL:
//! 3D-панорама работает только на mono) — движок честно предупреждает.

use std::path::Path;

/// Один аудио-ассет: interleaved f32-сэмплы в [-1; 1].
#[derive(Clone, Debug)]
pub struct AudioAsset {
    /// Имя (путь файла или «procedural:имя») — ключ библиотеки.
    pub name: String,
    pub samples: Vec<f32>,
    pub freq: u32,
    pub channels: u32,
}

impl AudioAsset {
    /// Длительность в секундах (панель, Content Browser).
    pub fn duration_secs(&self) -> f32 {
        let frames = self.samples.len() / self.channels.max(1) as usize;
        if self.freq == 0 {
            0.0
        } else {
            frames as f32 / self.freq as f32
        }
    }
}

/// Трим-регион в полуинтервал фреймов `[start, end)` для слайсинга PCM.
/// Секунды: `start` клампится в `[0, dur)`, `end <= 0.0` или за концом —
/// «до конца файла»; вырожденный регион (start ≥ end) вырождается в
/// один фрейм у `start` — AL-буферу нужен ненулевой размер.
pub fn region_frames(asset: &AudioAsset, start_secs: f32, end_secs: f32) -> (usize, usize) {
    let frames = asset.samples.len() / asset.channels.max(1) as usize;
    let at =
        |secs: f32| -> usize { ((secs.max(0.0) * asset.freq as f32).round() as usize).min(frames) };
    let start = at(start_secs);
    let end = if end_secs <= 0.0 {
        frames
    } else {
        at(end_secs).max(start.saturating_add(1)).min(frames)
    };
    (start, end)
}

/// Глобальная база поколений библиотек: каждый экземпляр (== каждая
/// загрузка сцены) стартует со своего значения, поэтому версии двух
/// библиотек не совпадают даже при равном числе пушей (аудит смены сцен
/// №5: раньше version 3 ≡ version 3, и кэш AL-буферов оставлял PCM
/// прежней сцены).
static NEXT_LIBRARY_VERSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Библиотека аудио-ассетов. `version` стартует с глобального серийника и
/// растёт при каждом `push`/`replace` — кэш AL-буферов аудиосистемы
/// инвалидируется по нему (пере-импорт файла с тем же именем обязан
/// подменить звук, см. [`crate::system`]).
#[derive(Clone, Debug)]
pub struct AudioLibrary {
    assets: Vec<AudioAsset>,
    version: u64,
}

impl Default for AudioLibrary {
    fn default() -> Self {
        Self {
            assets: Vec::new(),
            version: NEXT_LIBRARY_VERSION.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        }
    }
}

impl AudioLibrary {
    /// Добавляет ассет. Индекс записи = возвращаемое значение.
    pub fn push(&mut self, name: String, samples: Vec<f32>, freq: u32, channels: u32) -> usize {
        assert!(
            samples.len() % channels.max(1) as usize == 0,
            "сэмплы кратны числу каналов"
        );
        self.assets.push(AudioAsset {
            name,
            samples,
            freq,
            channels,
        });
        self.version = NEXT_LIBRARY_VERSION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.assets.len() - 1
    }

    /// Слияние чужой библиотеки (мультисцена, аддитивная загрузка): ассеты,
    /// отсутствующие у self по имени, клонируются в конец. Эмиттеры ссылаются
    /// на звук по имени — ремап индексов не нужен.
    pub fn merge_from(&mut self, other: &AudioLibrary) {
        for asset in &other.assets {
            if self.id_of(&asset.name).is_none() {
                self.push(
                    asset.name.clone(),
                    asset.samples.clone(),
                    asset.freq,
                    asset.channels,
                );
            }
        }
    }

    /// Замена содержимого по имени на месте (этап 15c, реимпорт): ключ
    /// стабилен — эмиттеры не ремапятся; поколение растёт, AL-кэш
    /// аудиосистемы пересоздаёт буфер. false — имя неизвестно.
    pub fn replace(&mut self, name: &str, samples: Vec<f32>, freq: u32, channels: u32) -> bool {
        assert!(
            samples.len() % channels.max(1) as usize == 0,
            "сэмплы кратны числу каналов"
        );
        let Some(asset) = self.assets.iter_mut().find(|a| a.name == name) else {
            return false;
        };
        asset.samples = samples;
        asset.freq = freq;
        asset.channels = channels;
        self.version = NEXT_LIBRARY_VERSION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        true
    }

    /// Audio consumers resolve buffers by name, never by a retained index.
    /// Keep procedural sounds and release decoded PCM that has no live use.
    pub fn retire_unused(&mut self, live: &std::collections::BTreeSet<String>) -> usize {
        let before = self.assets.len();
        self.assets
            .retain(|asset| asset.name.starts_with("procedural:") || live.contains(&asset.name));
        let removed = before - self.assets.len();
        if removed != 0 {
            self.version = NEXT_LIBRARY_VERSION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        removed
    }

    pub fn len(&self) -> usize {
        self.assets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.assets.is_empty()
    }

    pub fn asset(&self, index: usize) -> &AudioAsset {
        &self.assets[index]
    }

    /// Индекс по имени; None — имя неизвестно.
    pub fn id_of(&self, name: &str) -> Option<usize> {
        self.assets.iter().position(|a| a.name == name)
    }

    /// Поколение библиотеки (растёт при каждом push).
    pub fn version(&self) -> u64 {
        self.version
    }
}

/// Декодирование аудиофайла по расширению: WAV — hound (точные int-форматы),
/// OGG/MP3/FLAC (и вообще всё, что распознаёт symphonia по контенту) —
/// symphonia (этап 37a).
pub fn load_audio(path: impl AsRef<Path>) -> Result<AudioAsset, String> {
    let path = path.as_ref();
    let is_wav = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("wav"));
    if is_wav {
        load_wav(path)
    } else {
        load_compressed(path)
    }
}

/// Декодирование сжатых форматов через symphonia: контейнер/кодек
/// определяются по содержимому (hint по расширению — только подсказка).
fn load_compressed(path: impl AsRef<Path>) -> Result<AudioAsset, String> {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
    use symphonia::core::errors::Error as SymphoniaError;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    let path = path.as_ref();
    let name = path.to_string_lossy().replace('\\', "/");
    let file = std::fs::File::open(path).map_err(|e| format!("{name}: {e}"))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| format!("{name}: контейнер не распознан: {e}"))?;
    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| format!("{name}: нет аудиодорожки"))?
        .clone();
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| format!("{name}: кодек: {e}"))?;

    let mut samples: Vec<f32> = Vec::new();
    let mut freq = 0u32;
    let mut channels = 0u32;
    let mut sample_buf: Option<SampleBuffer<f32>> = None;
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            // Конец потока symphonia сигнализирует EOF-ошибкой чтения.
            Err(SymphoniaError::IoError(ref e))
                if e.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(e) => return Err(format!("{name}: чтение пакета: {e}")),
        };
        if packet.track_id() != track.id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(decoded) => {
                let spec = *decoded.spec();
                if freq == 0 {
                    freq = spec.rate;
                    channels = spec.channels.count() as u32;
                }
                // Буфер конвертации создаётся один раз по ёмкости первого
                // пакета; copy_interleaved_ref умеет любой входной формат.
                let buf = sample_buf.get_or_insert_with(|| {
                    SampleBuffer::<f32>::new(decoded.capacity() as u64, spec)
                });
                buf.copy_interleaved_ref(decoded);
                samples.extend_from_slice(buf.samples());
            }
            // Битый пакет — пропустить (как плееры), не падать.
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(e) => return Err(format!("{name}: декодирование: {e}")),
        }
    }
    if samples.is_empty() {
        return Err(format!("{name}: нет сэмплов"));
    }
    Ok(AudioAsset {
        name,
        samples,
        freq: freq.max(1),
        channels: channels.max(1),
    })
}

/// Декодирование WAV в f32. Поддержка: PCM 16/24/32-бит (int) и 32-бит
/// float — остальное (8-бит беззнаковый, ADPCM и пр.) даёт внятную ошибку.
pub fn load_wav(path: impl AsRef<Path>) -> Result<AudioAsset, String> {
    let path = path.as_ref();
    let mut reader =
        hound::WavReader::open(path).map_err(|e| format!("WAV {}: {e}", path.display()))?;
    let spec = reader.spec();
    let channels = spec.channels.max(1) as u32;
    let freq = spec.sample_rate.max(1);
    let samples: Vec<f32> = match (spec.sample_format, spec.bits_per_sample) {
        (hound::SampleFormat::Float, 32) => reader
            .samples::<f32>()
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("WAV {}: чтение float32: {e}", path.display()))?,
        (hound::SampleFormat::Int, bits @ (16 | 24 | 32)) => {
            let scale = match bits {
                16 => 32768.0,
                24 => 8_388_608.0,
                _ => 2_147_483_648.0,
            };
            reader
                .samples::<i32>()
                .map(|s| s.map(|v| v as f32 / scale))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| format!("WAV {}: чтение int{bits}: {e}", path.display()))?
        }
        (format, bits) => {
            return Err(format!(
                "WAV {}: формат {format:?} {bits} бит не поддерживается — нужен PCM 16/24/32 или float32",
                path.display()
            ));
        }
    };
    if samples.is_empty() {
        return Err(format!("WAV {}: нет сэмплов", path.display()));
    }
    Ok(AudioAsset {
        name: path.to_string_lossy().replace('\\', "/"),
        samples,
        freq,
        channels,
    })
}

#[cfg(test)]
mod tests {
    use super::{load_audio, load_wav, region_frames, AudioAsset, AudioLibrary};
    use std::path::PathBuf;

    /// push/id_of/version: ключи резолвятся, пере-импорт двигает поколение.
    #[test]
    fn library_keys_and_version() {
        let mut lib = AudioLibrary::default();
        assert!(lib.is_empty());
        let base = lib.version();
        lib.push("procedural:ping".into(), vec![0.0; 8], 44100, 1);
        assert!(lib.version() > base);
        let after_first = lib.version();
        lib.push("assets/sounds/x.wav".into(), vec![0.0; 16], 44100, 2);
        assert!(lib.version() > after_first);
        assert_eq!(lib.len(), 2);
        assert_eq!(lib.id_of("procedural:ping"), Some(0));
        assert_eq!(lib.id_of("assets/sounds/x.wav"), Some(1));
        assert_eq!(lib.id_of("нет"), None);
        // Стерео: длительность = кадры (16 сэмплов / 2 канала), не сэмплы.
        assert_eq!(lib.asset(1).duration_secs(), 8.0 / 44100.0);
    }

    /// Два экземпляра библиотеки (две загрузки сцены) никогда не делят
    /// версию: раньше version был счётчиком пушей с нуля, и две сцены
    /// с равным числом звуков давали «3 ≡ 3» — кэш AL-буферов оставался
    /// с PCM прежней сцены (аудит смены сцен №5).
    #[test]
    fn distinct_libraries_never_share_version() {
        let a = AudioLibrary::default();
        let b = AudioLibrary::default();
        assert_ne!(a.version(), b.version());
        let mut c = AudioLibrary::default();
        let mut d = AudioLibrary::default();
        c.push("x".into(), vec![0.0; 8], 44100, 1);
        d.push("x".into(), vec![0.0; 8], 44100, 1);
        assert_ne!(c.version(), d.version(), "равное число пушей не уравнивает");
        assert_ne!(c.version(), a.version());
    }

    /// replace (этап 15c): ключ стабилен, контент подменён, поколение
    /// выросло (AL-кэш пересоздаст буфер); неизвестное имя — false.
    #[test]
    fn replace_bumps_version_keeps_key() {
        let mut lib = AudioLibrary::default();
        lib.push("assets/sounds/x.wav".into(), vec![0.0; 8], 44100, 1);
        let v0 = lib.version();

        assert!(lib.replace("assets/sounds/x.wav", vec![0.5; 16], 48000, 2));
        assert_eq!(lib.id_of("assets/sounds/x.wav"), Some(0), "ключ стабилен");
        let v1 = lib.version();
        assert!(v1 > v0, "поколение выросло");
        let asset = lib.asset(0);
        assert_eq!(
            (asset.freq, asset.channels, asset.samples.len()),
            (48000, 2, 16)
        );

        assert!(!lib.replace("нет.wav", vec![0.0; 8], 44100, 1));
        assert_eq!(lib.version(), v1, "неудача поколение не двигает");
    }

    /// WAV туда-обратно (hound пишет, мы читаем): int16 и float32.
    #[test]
    fn wav_round_trip_int16_and_float32() {
        let path_int: PathBuf = std::env::temp_dir().join("graphon_audio_test_i16.wav");
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 8000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&path_int, spec).unwrap();
        for i in 0..800 {
            let v = ((i as f32 / 800.0) * 2.0 - 1.0) * 16000.0;
            writer.write_sample(v as i16).unwrap();
        }
        drop(writer);
        let asset = load_wav(&path_int).expect("int16 прочитан");
        assert_eq!(asset.freq, 8000);
        assert_eq!(asset.channels, 1);
        assert_eq!(asset.samples.len(), 800);
        // Первый сэмпл: -16000/32768 (линейный нарастающий пилообразный).
        assert!((asset.samples[0] + 16000.0 / 32768.0).abs() < 0.01);
        assert_eq!(asset.duration_secs(), 0.1);
        let _ = std::fs::remove_file(&path_int);

        // Float32: значения проходят без квантования.
        let path_f32: PathBuf = std::env::temp_dir().join("graphon_audio_test_f32.wav");
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 48000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut writer = hound::WavWriter::create(&path_f32, spec).unwrap();
        writer.write_sample(0.5f32).unwrap();
        writer.write_sample(-0.25f32).unwrap();
        drop(writer);
        let asset = load_wav(&path_f32).expect("float32 прочитан");
        assert_eq!(asset.channels, 2);
        assert_eq!(asset.samples, vec![0.5, -0.25]);
        let _ = std::fs::remove_file(&path_f32);
    }

    /// Сжатые форматы (37a): ogg/mp3/flac фикстуры декодируются в mono
    /// 22050 Гц, длительность близка к исходным 0.25 c.
    #[test]
    fn compressed_formats_decode() {
        for (name, bytes) in [
            (
                "tone.ogg",
                include_bytes!("../tests/fixtures/tone.ogg").as_slice(),
            ),
            (
                "tone.mp3",
                include_bytes!("../tests/fixtures/tone.mp3").as_slice(),
            ),
            (
                "tone.flac",
                include_bytes!("../tests/fixtures/tone.flac").as_slice(),
            ),
        ] {
            let path = std::env::temp_dir().join(format!("graphon_audio_{name}"));
            std::fs::write(&path, bytes).expect("фикстура записана");
            let asset = load_audio(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(asset.channels, 1, "{name}: mono");
            assert_eq!(asset.freq, 22050, "{name}: частота");
            assert!(!asset.samples.is_empty(), "{name}: есть сэмплы");
            let d = asset.duration_secs();
            assert!((0.2..=0.4).contains(&d), "{name}: длительность {d}");
            let _ = std::fs::remove_file(&path);
        }
    }

    /// load_audio: мусорный контент с аудио-расширением — внятная ошибка
    /// распознавания контейнера, не паника.
    #[test]
    fn load_audio_garbage_is_readable_error() {
        let path = std::env::temp_dir().join("graphon_audio_garbage.ogg");
        std::fs::write(&path, "это не аудио вообще".as_bytes()).unwrap();
        let err = load_audio(&path).unwrap_err();
        assert!(err.contains("не распознан"), "{err}");
        let _ = std::fs::remove_file(&path);
    }

    /// Трим-регион (waveform-трим): клампы старт/конец, `end == 0` = до
    /// конца, вырожденный регион не рождает пустой срез.
    #[test]
    fn region_frames_clamps() {
        // 1 секунда стерео 48 кГц.
        let asset = AudioAsset {
            name: "t".into(),
            samples: vec![0.0; 96000],
            freq: 48000,
            channels: 2,
        };
        assert_eq!(region_frames(&asset, 0.0, 0.0), (0, 48000));
        assert_eq!(region_frames(&asset, 0.25, 0.5), (12000, 24000));
        // Отрицательный старт и за-конец-файла конец — кламп.
        assert_eq!(region_frames(&asset, -1.0, 100.0), (0, 48000));
        // Вырожденный/перевёрнутый регион — один фрейм у старта.
        assert_eq!(region_frames(&asset, 0.5, 0.5), (24000, 24001));
        assert_eq!(region_frames(&asset, 0.9, 0.1), (43200, 43201));
        // Пустой ассет не паникует.
        let empty = AudioAsset {
            name: "e".into(),
            samples: vec![],
            freq: 48000,
            channels: 1,
        };
        assert_eq!(region_frames(&empty, 0.1, 0.2), (0, 0));
    }

    /// Неподдерживаемый формат (8-бит PCM) и битый файл — ошибки, не паника.
    #[test]
    fn wav_errors_are_readable() {
        let path: PathBuf = std::env::temp_dir().join("graphon_audio_test_u8.wav");
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 8000,
            bits_per_sample: 8,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&path, spec).unwrap();
        writer.write_sample(100i8).unwrap();
        drop(writer);
        let err = load_wav(&path).unwrap_err();
        assert!(err.contains("не поддерживается"), "{err}");
        let _ = std::fs::remove_file(&path);

        let err = load_wav("нет/такого/файла.wav").unwrap_err();
        assert!(err.contains("нет"), "{err}");
    }
}

#[cfg(test)]
mod alife_audio_residency_tests {
    use super::*;
    #[test]
    fn release_pcm_without_losing_named_shared_or_procedural_buffers() {
        let mut a = AudioLibrary::default();
        for name in [
            "assets/region_a.wav",
            "assets/shared.wav",
            "procedural:ping",
        ] {
            a.push(name.into(), vec![0.; 8], 44100, 1);
        }
        let before = a.version();
        assert_eq!(
            a.retire_unused(&std::collections::BTreeSet::from([
                "assets/shared.wav".into()
            ])),
            1
        );
        assert!(a.id_of("assets/region_a.wav").is_none());
        assert!(a.id_of("assets/shared.wav").is_some());
        assert!(a.id_of("procedural:ping").is_some());
        assert_ne!(a.version(), before);
        a.push("assets/region_a.wav".into(), vec![1.; 8], 44100, 1);
        assert!(a.id_of("assets/region_a.wav").is_some());
    }
}
