//! Opt-in offline measurements for the terrain SDF clipmap. This module is never in the editor.
use super::{mapped, read_prefix};
use graphon_render::{stage::SdfClipmapPhase, Renderer};
use graphon_runtime_config::{Key, Overrides, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    fs,
    path::Path,
};
use wgpu::*;

pub struct Case {
    wait: String,
    budget: Option<u32>,
    path: BTreeMap<u32, f32>,
    edits: BTreeMap<u32, f32>,
    switch: BTreeMap<u32, f32>,
    owner: String,
    capture: BTreeSet<u32>,
    record: bool,
    rows: String,
    timestamps: Option<QuerySet>,
    encoded: Vec<bool>,
    prefs: Overrides,
}

fn path(key: &str) -> BTreeMap<u32, f32> {
    let v = std::env::var(key).unwrap_or_default();
    let mut map = BTreeMap::new();
    for spec in v.split(',').filter(|v| !v.is_empty()) {
        let (i, x) = spec.split_once(':').expect("sample:world_offset");
        let value: f32 = x.parse().unwrap();
        assert!(value.is_finite() && value.abs() <= 16384.);
        assert!(map.insert(i.parse().unwrap(), value).is_none());
    }
    map
}
fn flag(k: &str) -> bool {
    std::env::var(k).as_deref() == Ok("1")
}
impl Case {
    pub fn new(device: &Device, r: &mut Renderer, prefs: &Overrides, n: u32) -> Self {
        let wait = std::env::var("GRAPHON_CLIPMAP_BENCH_WAIT").unwrap_or_default();
        assert!(
            matches!(wait.as_str(), "" | "0" | "source" | "warm" | "1"),
            "clipmap wait: source, warm or 0"
        );
        let budget = std::env::var("GRAPHON_CLIPMAP_BENCH_BUDGET")
            .ok()
            .map(|s| s.parse().unwrap());
        if let Some(b) = budget {
            r.set_sdf_clipmap_diagnostic_page_budget(b);
        }
        let switch = path("GRAPHON_CLIPMAP_BENCH_SWITCH");
        if !switch.is_empty() {
            assert!(
                Key::SdfClipmap.external().is_none(),
                "unset GRAPHON_SDF_CLIPMAP for hot-switch fixture"
            );
        }
        let capture = std::env::var("GRAPHON_CLIPMAP_BENCH_CAPTURE")
            .unwrap_or_default()
            .split(',')
            .filter(|s| !s.is_empty())
            .map(|v| v.parse().unwrap())
            .collect::<BTreeSet<u32>>();
        let stamps = flag("GRAPHON_CLIPMAP_BENCH_TIMESTAMPS");
        let record = flag("GRAPHON_CLIPMAP_BENCH_STATUS")
            || stamps
            || !capture.is_empty()
            || (wait != "" && wait != "0");
        Self { wait,budget,path:path("GRAPHON_CLIPMAP_BENCH_PAN"),edits:path("GRAPHON_CLIPMAP_BENCH_EDIT"),switch,
            owner:std::env::var("GRAPHON_CLIPMAP_BENCH_OWNER").unwrap_or_default(),capture,record,
            rows:"phase,index,state,typed,source_gen,budget,built,pending,resident,b0,b1,b2,r0,r1,r2,new0,new1,new2,invalidated,encoded,field_B,meta_B,staging_B,index_B,cache_B,terrain_payload_B,owned_terrain_B,max_upload_B\n".into(),
            timestamps:stamps.then(||device.create_query_set(&QuerySetDescriptor{label:Some("SDF Clipmap frame update incl copies"),ty:QueryType::Timestamp,count:n*2})),
            encoded:vec![false;n as usize],prefs:prefs.clone(),
        }
    }
    pub fn manifest(&self) -> String {
        format!("clipmap: wait={:?} budget_override={:?} pan={:?} edit_y={:?} owner={:?} hot_switch={:?} capture_samples={:?} timestamps={}\n",
            self.wait,self.budget,self.path,self.edits,self.owner,self.switch,self.capture,self.timestamps.is_some())
    }
    pub fn waiting(&self) -> bool {
        !matches!(self.wait.as_str(), "" | "0")
    }
    pub fn waited(&self, r: &Renderer) -> bool {
        let s = r.sdf_clipmap_status();
        assert_ne!(s.phase, SdfClipmapPhase::Unavailable, "{s:?}");
        assert_ne!(
            s.phase,
            SdfClipmapPhase::Disabled,
            "clipmap disabled in wait mode"
        );
        s.phase == SdfClipmapPhase::NoTerrain
            || (s.phase == SdfClipmapPhase::Active
                && (!matches!(self.wait.as_str(), "warm" | "1") || s.frame.pending == 0))
    }
    pub fn pan(&self, i: u32) -> Option<f32> {
        self.path.range(..=i).next_back().map(|(_, x)| *x)
    }
    pub fn sample(
        &mut self,
        r: &mut Renderer,
        scene: &mut graphon_render::snapshot::RenderSnapshot,
        i: u32,
    ) {
        if let Some(&v) = self.switch.get(&i) {
            assert!(v == 0. || v == 1.);
            self.prefs
                .set(Key::SdfClipmap, Value::Bool(v != 0.))
                .unwrap();
            graphon_runtime_config::editor_runtime()
                .unwrap()
                .apply_live(Key::SdfClipmap, &self.prefs);
            assert_eq!(Key::SdfClipmap.enabled(), v != 0.);
        }
        if let Some((_, dy)) = self.edits.range(..=i).next_back() {
            assert!(
                !self.owner.is_empty(),
                "set GRAPHON_CLIPMAP_BENCH_OWNER to an exact mesh fragment"
            );
            let found = scene
                .instances
                .iter()
                .enumerate()
                .filter(|(_, instance)| {
                    scene.meshes.try_asset(instance.mesh).is_some_and(|a| {
                        a.name
                            .rsplit_once('#')
                            .is_some_and(|(_, part)| part == self.owner)
                    })
                })
                .map(|(i, _)| i)
                .collect::<Vec<_>>();
            assert_eq!(found.len(), 1, "expected one owner: {}", self.owner);
            let inst = &mut scene.instances[found[0]];
            inst.model = glam::Mat4::from_translation(glam::vec3(0., *dy, 0.)) * inst.model;
        }
        if let Some(set) = &self.timestamps {
            r.timestamp_sdf_clipmap_next_frame(set, i * 2);
        }
    }
    pub fn status(&mut self, r: &Renderer, phase: &'static str, i: u32) {
        if !self.record {
            return;
        }
        let s = r.sdf_clipmap_status();
        let f = s.frame;
        assert!(
            f.built <= s.budget_pages
                && f.built == f.built_by_level.iter().sum::<u32>()
                && f.resident == f.resident_by_level.iter().sum::<u32>(),
            "{s:?}"
        );
        if phase == "sample" {
            self.encoded[i as usize] = s.encoded;
        }
        let b = f.built_by_level;
        let a = f.resident_by_level;
        let e = f.exposed;
        writeln!(self.rows,"{phase},{i},{:?},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
            s.phase,r.terrain_sdf_status().ready,s.source_generation,s.budget_pages,f.built,f.pending,f.resident,b[0],b[1],b[2],a[0],a[1],a[2],
            e[0],e[1],e[2],f.invalidated,s.encoded,s.field_bytes,s.metadata_bytes,s.staging_bytes,s.source_index_bytes,
            s.cache_bytes,s.terrain_payload_bytes,s.owned_terrain_bytes,s.max_upload_bytes_per_frame).unwrap();
    }
    pub fn capture(&self, d: &Device, q: &Queue, r: &Renderer, i: u32, out: &Path) {
        if !self.capture.contains(&i) {
            return;
        }
        let name = format!("clip-{i:04}");
        let Some((bindings, textures)) = r.sdf_clipmap_diagnostics() else {
            fs::write(
                out.join(format!("{name}-no-resources.txt")),
                format!("{:?}", r.sdf_clipmap_status()),
            )
            .unwrap();
            return;
        };
        for (k, b) in [
            ("params", bindings.params),
            ("tags", bindings.tags),
            ("expected", bindings.expected),
        ] {
            fs::write(
                out.join(format!("{name}-{k}.bin")),
                read_prefix(d, q, b, b.size()),
            )
            .unwrap();
        }
        for (level, t) in textures.into_iter().enumerate() {
            let extent = t.size();
            assert_eq!(t.format(), TextureFormat::R16Float);
            let row = extent.width * 2;
            let pitch = row.div_ceil(COPY_BYTES_PER_ROW_ALIGNMENT) * COPY_BYTES_PER_ROW_ALIGNMENT;
            let buffer = d.create_buffer(&BufferDescriptor {
                label: Some("SDF Clipmap explicit raw readback"),
                size: u64::from(pitch)
                    * u64::from(extent.height)
                    * u64::from(extent.depth_or_array_layers),
                usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut enc = d.create_command_encoder(&Default::default());
            enc.copy_texture_to_buffer(
                t.as_image_copy(),
                TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(pitch),
                        rows_per_image: Some(extent.height),
                    },
                },
                extent,
            );
            q.submit([enc.finish()]);
            let mapped = mapped(d, &buffer);
            let packed = mapped
                .chunks_exact(pitch as usize)
                .flat_map(|line| line[..row as usize].iter().copied())
                .collect::<Vec<_>>();
            fs::write(out.join(format!("{name}-L{level}.r16f")), packed).unwrap();
            let layout = if extent.width == 128 {
                "dense_toroidal"
            } else {
                "physical_sparse_atlas"
            };
            fs::write(out.join(format!("{name}-L{level}.txt")), format!(
                "layout={layout}\nwidth={}\nheight={}\ndepth={}\nformat=R16Float_LE\nrow_bytes={row}\n",
                extent.width, extent.height, extent.depth_or_array_layers)).unwrap();
        }
    }
    pub fn save(self, d: &Device, q: &Queue, out: &Path) {
        if self.record {
            fs::write(out.join("clipmap-status.csv"), self.rows).unwrap();
        }
        let Some(set) = self.timestamps else {
            return;
        };
        let size = self.encoded.len() as u64 * 16;
        let resolve = d.create_buffer(&BufferDescriptor {
            label: None,
            size,
            usage: BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let read = d.create_buffer(&BufferDescriptor {
            label: None,
            size,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = d.create_command_encoder(&Default::default());
        enc.resolve_query_set(&set, 0..set.count(), &resolve, 0);
        enc.copy_buffer_to_buffer(&resolve, 0, &read, 0, size);
        q.submit([enc.finish()]);
        let bytes = mapped(d, &read);
        let ns = f64::from(q.get_timestamp_period());
        let mut csv = String::from("sample,encoded,update_gpu_ms\n");
        for (i, pair) in bytes.chunks_exact(16).enumerate() {
            let encoded = self.encoded[i];
            if encoded {
                let t0 = u64::from_le_bytes(pair[..8].try_into().unwrap());
                let t1 = u64::from_le_bytes(pair[8..].try_into().unwrap());
                assert!(
                    t1 >= t0 && t0 != 0,
                    "invalid clipmap timestamps at sample {i}"
                );
                writeln!(csv, "{i},true,{:.6}", (t1 - t0) as f64 * ns * 1e-6).unwrap();
            } else {
                writeln!(csv, "{i},false,").unwrap();
            }
        }
        fs::write(out.join("clipmap-gpu.csv"), csv).unwrap();
    }
}
