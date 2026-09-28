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

/// Библиотека аудио-ассетов. `version` растёт при каждом `push` — кэш
/// AL-буферов аудиосистемы инвалидируется по нему (пере-импорт файла
/// с тем же именем обязан подменить звук, см. [`crate::system`]).
#[derive(Clone, Debug, Default)]
pub struct AudioLibrary {
    assets: Vec<AudioAsset>,
    version: u64,
}

impl AudioLibrary {
    /// Добавляет ассет. Индекс записи = возвращаемое значение.
    pub fn push(&mut self, name: String, samples: Vec<f32>, freq: u32, channels: u32) -> usize {
        assert!(
            samples.len() % channels.max(1) as usize == 0,
            "сэмплы кратны числу каналов"
        );
        self.assets.push(AudioAsset { name, samples, freq, channels });
        self.version = self.version.wrapping_add(1);
        self.assets.len() - 1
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
        self.version = self.version.wrapping_add(1);
        true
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

/// Декодирование WAV в f32. Поддержка: PCM 16/24/32-бит (int) и 32-бит
/// float — остальное (8-бит беззнаковый, ADPCM и пр.) даёт внятную ошибку.
pub fn load_wav(path: impl AsRef<Path>) -> Result<AudioAsset, String> {
    let path = path.as_ref();
    let mut reader = hound::WavReader::open(path)
        .map_err(|e| format!("WAV {}: {e}", path.display()))?;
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
    use super::{AudioLibrary, load_wav};
    use std::path::PathBuf;

    /// push/id_of/version: ключи резолвятся, пере-импорт двигает поколение.
    #[test]
    fn library_keys_and_version() {
        let mut lib = AudioLibrary::default();
        assert!(lib.is_empty());
        lib.push("procedural:ping".into(), vec![0.0; 8], 44100, 1);
        assert_eq!(lib.version(), 1);
        lib.push("assets/sounds/x.wav".into(), vec![0.0; 16], 44100, 2);
        assert_eq!(lib.version(), 2);
        assert_eq!(lib.len(), 2);
        assert_eq!(lib.id_of("procedural:ping"), Some(0));
        assert_eq!(lib.id_of("assets/sounds/x.wav"), Some(1));
        assert_eq!(lib.id_of("нет"), None);
        // Стерео: длительность = кадры (16 сэмплов / 2 канала), не сэмплы.
        assert_eq!(lib.asset(1).duration_secs(), 8.0 / 44100.0);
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
        assert_eq!(lib.version(), v0 + 1, "поколение выросло");
        let asset = lib.asset(0);
        assert_eq!((asset.freq, asset.channels, asset.samples.len()), (48000, 2, 16));

        assert!(!lib.replace("нет.wav", vec![0.0; 8], 44100, 1));
        assert_eq!(lib.version(), v0 + 1, "неудача поколение не двигает");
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
