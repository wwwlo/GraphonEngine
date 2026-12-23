use glam::{Vec3, Vec4};
use graphon_render::snapshot::RenderSnapshot;
use std::{io::Write, path::Path};

/// These sources are generated independently from the BVH/clipmap. A quarter are view rays;
/// the other strata stress finite terrain segments, near contacts and mixed nonterrain occluders.
pub struct Rays {
    local: Vec<(Vec3, Vec3)>,
    serial: u64,
}
impl Rays {
    pub fn from_snapshot(s: &RenderSnapshot) -> Self {
        let p = s.camera.position;
        let mut local = Vec::new();
        for i in s.instances.iter() {
            if !i.material.base_pass || i.section != 0 {
                continue;
            }
            let a = s.meshes.asset(i.mesh);
            if !a
                .name
                .split('#')
                .last()
                .is_some_and(|x| x.starts_with("_Terrain.") || x == "Terrain")
            {
                continue;
            }
            for tri in a.cpu.indices.chunks_exact(3) {
                let v = |index: u32| {
                    let v = a.cpu.vertices[index as usize];
                    i.model.transform_point3(Vec3::new(v[0], v[1], v[2]))
                };
                let (a, b, c) = (v(tri[0]), v(tri[1]), v(tri[2]));
                let x = (a + b + c) / 3.;
                let n = (b - a).cross(c - a).normalize_or_zero();
                if n.length_squared() > 0.9 && x.distance(p) < 72. {
                    local.push((x, n));
                }
            }
        }
        Self {
            local,
            serial: s.scene_serial,
        }
    }

    pub fn batch(&self, s: &RenderSnapshot, n: u32) -> Vec<u8> {
        assert_eq!(s.scene_serial, self.serial);
        let mut bits = 0x80e7b5adu32;
        let mut rand = || {
            bits = bits.wrapping_mul(1664525).wrapping_add(1013904223);
            (bits >> 8) as f32 / 16777216.
        };
        let eye = s.camera.position;
        let mut result = Vec::with_capacity(n as usize * 32);
        for i in 0..n {
            let (mut org, dir, far);
            if i % 4 == 0 || self.local.is_empty() {
                let clip = Vec4::new(2. * rand() - 1., 2. * rand() - 1., 0.5, 1.);
                let wp = s.camera.view_proj.inverse() * clip;
                org = eye;
                dir = (wp.truncate() / wp.w - eye).normalize();
                far = 96.;
            } else {
                let (p, norm) = self.local[(rand() * self.local.len() as f32) as usize];
                let normal = if norm.y < 0. { -norm } else { norm };
                let noise = Vec3::new(rand() - 0.5, rand() - 0.5, rand() - 0.5).normalize_or_zero();
                match i % 4 {
                    1 => {
                        org = p + normal * (0.035 + rand() * 1.5);
                        dir = (p - org).normalize();
                        far = 12.;
                    }
                    2 => {
                        org = p + normal * (0.15 + rand() * 2.5);
                        dir = (noise + normal * 0.25).normalize();
                        far = 0.1 + rand() * 12.;
                    }
                    _ => {
                        org = eye
                            + Vec3::new(
                                (rand() - 0.5) * 16.,
                                (rand() - 0.5) * 4.,
                                (rand() - 0.5) * 16.,
                            );
                        org.y += 1.;
                        dir = (p - org).normalize();
                        far = 96.;
                    }
                }
            }
            for f in [org.x, org.y, org.z, 0.001, dir.x, dir.y, dir.z, far] {
                result.extend(f.to_le_bytes());
            }
        }
        result
    }
}
pub fn export(s: &RenderSnapshot, out: &Path) {
    // Independent source export uses original indexed triangles, not the cooked field or BVH.
    let mut terrain = std::fs::File::create(out.join("terrain-object-triangles.bin")).unwrap();
    let mut m = std::fs::File::create(out.join("geometry.csv")).unwrap();
    writeln!(m,"index,object_id,mesh,mesh_name,forward,albedo_r,albedo_g,albedo_b,metal,emissive,transmission,roughness,ior").unwrap();
    let mut count = 0u32;
    for (index, i) in s.instances.iter().enumerate() {
        if !i.material.base_pass || (i.sectioned && i.section != 0) {
            continue;
        }
        let a = s.meshes.asset(i.mesh);
        let f = &i.material;
        writeln!(
            m,
            "{index},{},{},{},{},{},{},{},{},{},{},{},{}",
            i.object_id,
            i.mesh.0,
            a.name,
            f.forward,
            f.albedo.x,
            f.albedo.y,
            f.albedo.z,
            f.metalness,
            f.emissive_intensity,
            f.transmission,
            f.roughness,
            f.ior
        )
        .unwrap();
        if !a
            .name
            .rsplit('#')
            .next()
            .is_some_and(|x| x.starts_with("_Terrain.") || x == "Terrain")
        {
            continue;
        }
        for tri in a.cpu.indices.chunks_exact(3) {
            terrain.write_all(&i.object_id.to_le_bytes()).unwrap();
            for index in tri {
                let p = a.cpu.vertices[*index as usize];
                for c in i
                    .model
                    .transform_point3(Vec3::new(p[0], p[1], p[2]))
                    .to_array()
                {
                    terrain.write_all(&c.to_le_bytes()).unwrap();
                }
            }
            count += 1;
        }
    }
    println!("original_terrain_triangles={count}");
}
