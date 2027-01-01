//! Driver pipeline cache. Only local, application-generated cache bytes are
//! accepted; never load cache files from projects, downloads or assets.
use graphon_runtime_config::Key as RuntimeKey;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Mutex,
};
use wgpu::{Device, PipelineCache, PipelineCacheDescriptor};

const MAGIC: &[u8; 8] = b"GERTPC01";
const HEADER_SIZE: usize = 32;
const MAX_DATA: usize = 32 * 1024 * 1024;
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

pub(super) struct PersistentRayCache {
    pub cache: PipelineCache,
    path: PathBuf,
    key: u64,
    label: &'static str,
    saved: Mutex<Option<u64>>,
}

fn unpack(bytes: &[u8], key: u64) -> Option<&[u8]> {
    if bytes.len() < HEADER_SIZE || &bytes[..8] != MAGIC {
        return None;
    }
    let field = |offset: usize| u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap());
    let data = &bytes[HEADER_SIZE..];
    if field(8) != key
        || field(16) != data.len() as u64
        || data.is_empty()
        || data.len() > MAX_DATA
        || field(24) != crate::hash::fnv1a(data)
    {
        return None;
    }
    Some(data)
}

fn pack(data: &[u8], key: u64) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(HEADER_SIZE + data.len());
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&key.to_le_bytes());
    bytes.extend_from_slice(&(data.len() as u64).to_le_bytes());
    bytes.extend_from_slice(&crate::hash::fnv1a(data).to_le_bytes());
    bytes.extend_from_slice(data);
    bytes
}

fn read_cache(path: &Path) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take((MAX_DATA + HEADER_SIZE + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= MAX_DATA + HEADER_SIZE).then_some(bytes)
}

fn cache_dir(namespace: &str) -> Option<PathBuf> {
    // Do not fall back to the project directory (untrusted assets).
    #[cfg(target_os = "windows")]
    let root = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
    #[cfg(not(target_os = "windows"))]
    let root = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))?;
    Some(root.join("GraphonEngine").join(namespace))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    let temp = path.with_extension(format!("{}.{}.tmp", std::process::id(), id));
    let result = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(temp);
    }
    result
}

impl PersistentRayCache {
    pub(super) fn open(device: &Device, shader_hash: u64) -> Option<Self> {
        Self::open_named(device, shader_hash, RuntimeKey::RtCache, "rt-cache-v1")
    }

    fn open_named(
        device: &Device,
        shader_hash: u64,
        setting: RuntimeKey,
        namespace: &'static str,
    ) -> Option<Self> {
        if !setting.enabled() || !device.features().contains(wgpu::Features::PIPELINE_CACHE) {
            return None;
        }
        let adapter = device.adapter_info();
        let adapter_key = wgpu::util::pipeline_cache_key(&adapter)?;
        let identity = format!(
            "{}|{}|{}|{:?}|{}|{shader_hash:016x}",
            adapter_key,
            adapter.driver,
            adapter.driver_info,
            device.features(),
            env!("CARGO_PKG_VERSION")
        );
        let key = crate::hash::fnv1a(identity.as_bytes());
        let dir = cache_dir(namespace)?;
        if let Err(error) = std::fs::create_dir_all(&dir) {
            log::warn!("{namespace}: pipeline cache unavailable: {error}");
            return None;
        }
        let path = dir.join(format!("{adapter_key}_{key:016x}.bin"));
        let label = if namespace == "rt-cache-v1" {
            "RT cache"
        } else {
            "graphics PSO cache"
        };
        let bytes = read_cache(&path);
        let data = bytes.as_deref().and_then(|bytes| unpack(bytes, key));
        log::info!(
            "{label} {} shader={shader_hash:016x}, {} bytes",
            if data.is_some() { "load" } else { "miss" },
            data.map_or(0, |data| data.len())
        );
        // SAFETY: this is the application's own per-user cache directory,
        // never the project or a distributable input. The envelope rejects
        // truncation, corruption and mismatched source/adapter/driver keys.
        // As with wgpu's documented disk-cache example, the directory must
        // remain trusted; a checksum is not an authentication mechanism.
        let cache = unsafe {
            device.create_pipeline_cache(&PipelineCacheDescriptor {
                label: Some(namespace),
                data,
                fallback: true,
            })
        };
        Some(Self {
            cache,
            path,
            key,
            label,
            saved: Mutex::new(data.map(crate::hash::fnv1a)),
        })
    }

    pub(super) fn save(&self) {
        let started = std::time::Instant::now();
        let mut saved = self.saved.lock().unwrap_or_else(|error| error.into_inner());
        let Some(data) = self.cache.get_data() else {
            return;
        };
        if data.is_empty() || data.len() > MAX_DATA {
            return;
        }
        let hash = crate::hash::fnv1a(&data);
        if *saved == Some(hash) {
            return;
        }
        match write_atomic(&self.path, &pack(&data, self.key)) {
            Ok(()) => {
                *saved = Some(hash);
                log::info!(
                    "{} saved {} bytes in {:.2} ms",
                    self.label,
                    data.len(),
                    started.elapsed().as_secs_f64() * 1000.0
                );
            }
            Err(error) => log::warn!("pipeline cache write failed: {error}"),
        }
    }
}

/// Native pipeline caches are hints, not a way to load shaders. On every hit the
/// complete current shader modules, entry points, layout, state and specialization
/// still go through wgpu validation and the driver. Its pipeline key includes
/// those inputs; the file key just scopes *compatible collections* of PSOs.
#[derive(Clone, Default)]
pub(crate) struct GraphicsPipelineCache(Option<std::sync::Arc<SaveGraphicsCache>>);

struct SaveGraphicsCache {
    inner: PersistentRayCache,
    uses: AtomicU64,
}

impl GraphicsPipelineCache {
    pub(super) fn open(device: &Device) -> Self {
        let abi = crate::hash::fnv1a(b"Graphon.graphics-pso.v1/wgpu-30.0.1/naga-30");
        Self(
            PersistentRayCache::open_named(
                device,
                abi,
                RuntimeKey::ShaderPipelineCache,
                "graphics-cache-v1",
            )
            .map(|inner| {
                std::sync::Arc::new(SaveGraphicsCache {
                    inner,
                    uses: 0.into(),
                })
            }),
        )
    }
    pub(super) fn get(&self) -> Option<&PipelineCache> {
        self.0.as_ref().map(|cache| {
            cache.uses.fetch_add(1, Ordering::Relaxed);
            &cache.inner.cache
        })
    }
}
impl Drop for SaveGraphicsCache {
    fn drop(&mut self) {
        let uses = self.uses.load(Ordering::Relaxed);
        if uses != 0 {
            log::debug!("graphics PSO cache: {uses} pipeline requests");
            self.inner.save();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rt_cache_rejects_wrong_keys_and_corruption() {
        let mut bytes = pack(b"driver cache", 42);
        assert_eq!(unpack(&bytes, 42), Some(&b"driver cache"[..]));
        assert!(unpack(&bytes, 43).is_none());
        assert!(unpack(&bytes[..bytes.len() - 1], 42).is_none());
        bytes[HEADER_SIZE] ^= 1;
        assert!(unpack(&bytes, 42).is_none());
        assert!(unpack(&[], 42).is_none());
        assert!(unpack(&pack(&[], 42), 42).is_none());
    }
}
