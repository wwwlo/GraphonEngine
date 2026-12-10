//! Fracture-aware high-resolution Simulation Cage for Dynamic Vertex Split.
//! Rebind only on topology events. Physical solver vertex count remains
//! independent of visual density; visual seams split at material fragments.
use super::*;
use std::collections::BTreeMap;

fn root(parent: &mut [usize], mut x: usize) -> usize {
    while parent[x] != x {
        parent[x] = parent[parent[x]];
        x = parent[x];
    }
    x
}
fn union(parent: &mut [usize], a: usize, b: usize) {
    let a = root(parent, a);
    let b = root(parent, b);
    if a != b { parent[a.max(b)] = a.min(b); }
}
fn point_triangle_distance_sq(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> f32 {
    // Ericson closest-point regions, including edges/vertices.
    let ab=b-a; let ac=c-a; let ap=p-a;
    let d1=ab.dot(ap); let d2=ac.dot(ap);
    if d1<=0. && d2<=0. {return ap.length_squared();}
    let bp=p-b; let d3=ab.dot(bp); let d4=ac.dot(bp);
    if d3>=0. && d4<=d3 {return bp.length_squared();}
    let vc=d1*d4-d3*d2;
    if vc<=0. && d1>=0. && d3<=0. {
        let v=d1/(d1-d3);return (p-(a+ab*v)).length_squared();
    }
    let cp=p-c; let d5=ab.dot(cp); let d6=ac.dot(cp);
    if d6>=0. && d5<=d6 {return cp.length_squared();}
    let vb=d5*d2-d1*d6;
    if vb<=0. && d2>=0. && d6<=0. {
        let w=d2/(d2-d6);return (p-(a+ac*w)).length_squared();
    }
    let va=d3*d6-d5*d4;
    if va<=0. && d4-d3>=0. && d5-d6>=0. {
        let w=(d4-d3)/((d4-d3)+(d5-d6));return (p-(b+(c-b)*w)).length_squared();
    }
    let n=ab.cross(ac);
    if n.length_squared() < 1e-20 {return ap.length_squared();}
    n.dot(ap).powi(2)/n.length_squared()
}

/// Rebuild the visual-only cage from active split topology. Each render face
/// is assigned to its closest *source* physics face (disabled faces still own
/// the same render triangles, so torn-away faces disappear). Repeated source
/// vertices are duplicated only when they belong to distinct material islands.
/// Preserves UV seams and authored surface material ranges.
pub(super) fn build(
    source: &MeshAsset,
    visual: &RenderMeshAsset,
    cage: SimulationCageComponent,
    topology: &DynamicClothTopology,
) -> Result<(PreparedRenderMesh, GpuDeformableTopology), String> {
    visual.validate().map_err(str::to_string)?;
    if !source.lods.is_empty() || source.cpu.vertices.len()!=visual.positions.len()
        || source.cpu.indices.len()!=visual.triangles.len()*3
    {return Err("fracture cage requires the source LOD0 visual topology".into());}
    let physics=topology.mesh();
    let n=physics.positions.len();
    let mut parent=(0..n).collect::<Vec<_>>();
    for (i,f) in physics.faces.iter().enumerate() {
        if f[3]!=0 || physics.face_area[i]<=0. {continue;}
        union(&mut parent,f[0] as usize,f[1] as usize);
        union(&mut parent,f[1] as usize,f[2] as usize);
    }
    let mut components=Vec::with_capacity(physics.faces.len());
    for (i,f) in physics.faces.iter().enumerate() {
        if f[..3].iter().any(|&v|v as usize>=n) {
            return Err("fracture face index out of bounds".into());
        }
        let active=f[3]==0 && physics.face_area[i]>0.;
        let id=root(&mut parent,f[0] as usize);
        components.push((active,id));
    }
    let rest=physics.rest_pos.iter().map(|p|Vec3::new(p[0],p[1],p[2]))
        .collect::<Vec<_>>();
    // All faces, including disabled ones, participate in ownership selection.
    // This prevents a destroyed visual patch from sticking to its neighbour.
    let mut pieces=BTreeMap::<(usize,usize),Vec<[u32;3]>>::new();
    for (tri_id,&tri) in visual.triangles.iter().enumerate() {
        let a=Vec3::from_array(visual.positions[tri[0] as usize]);
        let b=Vec3::from_array(visual.positions[tri[1] as usize]);
        let c=Vec3::from_array(visual.positions[tri[2] as usize]);
        let mid=(a+b+c)/3.;
        let face=physics.faces.iter().enumerate()
            .filter_map(|(i,f)| {
                let p=rest[f[0] as usize];let q=rest[f[1] as usize];
                let r=rest[f[2] as usize];
                let area=(q-p).cross(r-p).length_squared();
                (area>1e-20).then_some((i,point_triangle_distance_sq(mid,p,q,r)))
            })
            .min_by(|a,b|a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)))
            .map(|pair|pair.0)
            .ok_or("fracture cage has no nondegenerate source face")?;
        let (active,component)=components[face];
        if !active {continue;}
        let surface=source.surface_of_triangle(tri_id as u32)
            .ok_or("visual triangle has no material surface")?;
        pieces.entry((surface,component)).or_default().push(tri);
    }
    let mut result=PreparedRenderMesh {
        rest_positions:Vec::new(), bindings:Vec::new(),
        faces:Vec::new(),indices:Vec::new(),uvs:Vec::new(),
        simulation_vertices:n as u32,
    };
    let mut lineage=Vec::<u32>::new();
    let mut ranges=Vec::<(u32,u32)>::with_capacity(source.surface_count());
    for surface in 0..source.surface_count() {
        let first=result.indices.len() as u32;
        for (&(s,component),tris) in pieces.iter() {
            if s!=surface {continue;}
            let mut local=BTreeMap::<u32,u32>::new();
            let mut original=Vec::<u32>::new();
            let mut positions=Vec::new();
            let mut uvs=Vec::new();
            let mut triangles=Vec::new();
            for tri in tris {
                let mut mapped=[0u32;3];
                for (corner,&v) in tri.iter().enumerate() {
                    let mapped_id=*local.entry(v).or_insert_with(|| {
                        let id=original.len() as u32;
                        original.push(v);
                        positions.push(visual.positions[v as usize]);
                        uvs.push(visual.uvs.get(v as usize).copied().unwrap_or([0.;2]));
                        id
                    });
                    mapped[corner]=mapped_id;
                }
                triangles.push(mapped);
            }
            // Restrict barycentric nearest-triangle search to this surviving
            // material fragment; no binding can cross a fractured edge.
            let mut fragment=physics.clone();
            for (i,face) in fragment.faces.iter_mut().enumerate() {
                if !components[i].0 || components[i].1!=component {
                    face[3]=1;
                }
            }
            let bound=cage.bind(&fragment,&RenderMeshAsset{positions,triangles,uvs})?;
            let base=u32::try_from(result.bindings.len())
                .map_err(|_|"fracture visual vertex overflow")?;
            for face in bound.faces {
                let mapped=[face[0]+base,face[1]+base,face[2]+base,face[3]];
                result.indices.extend_from_slice(&mapped[..3]);
                result.faces.push(mapped);
            }
            result.rest_positions.extend(bound.rest_positions);
            result.bindings.extend(bound.bindings);
            result.uvs.extend(bound.uvs);
            lineage.extend(original);
        }
        ranges.push((first,result.indices.len() as u32-first));
    }
    if result.faces.is_empty() {return Err("fracture removed every visual triangle".into());}
    result.validate_for(physics).map_err(str::to_string)?;
    let gpu_indices=Arc::from(result.indices.clone().into_boxed_slice());
    Ok((result,GpuDeformableTopology {
        indices:gpu_indices,
        vertex_lineage:Arc::from(lineage.into_boxed_slice()),
        vertex_sources: None,
        surface_ranges:Arc::from(ranges.into_boxed_slice()),
    }))
}
