// Based on tinyNeDO mesh.js, Copyright 2026 wrong-nebula, Apache-2.0.
// Modified: Rust validation, orientation repair and invalid tet filtering.
use super::*;
pub fn build_tets(raw:&[[f32;3]],tets:&[[u32;4]],pins:&[bool],opts:MeshOptions)->Result<PreparedMesh,&'static str>{
    let (pos,mut out)=input(raw,pins,opts)?;
    let mut adj=vec![BTreeSet::new();pos.len()];
    let mut mass=vec![0f32;pos.len()];
    let mut face_index=BTreeMap::new();
    let mut faces:Vec<([u32;3],usize)>=Vec::new();
    let mut unique=BTreeSet::new();
    for &tet in tets {
        let mut t=remap(tet,&out.render_to_physics)?;
        let mut key=t; key.sort_unstable();
        if repeated(t)||!unique.insert(key) { out.dropped_elements+=1; continue; }
        let p=t.map(|i|pos[i as usize]);
        let a=delta(p[1],p[0]);
        let mut b=delta(p[2],p[0]);
        let mut c=delta(p[3],p[0]);
        let mut det=dot(a,cross(b,c));
        if det.abs()<=1e-12 { out.dropped_elements+=1; continue; }
        if det<0. { t.swap(2,3); std::mem::swap(&mut b,&mut c); det=-det; }
        let vol=(det/6.).max(1e-10);
        let inv=1./det.max(1e-12);
        let rows=[cross(b,c),cross(c,a),cross(a,b)].map(|r|[(r[0]*inv) as f32,(r[1]*inv) as f32,(r[2]*inv) as f32,0.]);
        let mu=opts.young/(2.*(1.+opts.poisson));
        let lam=opts.young*opts.poisson/((1.+opts.poisson)*(1.-2.*opts.poisson));
        out.tets.push(t); out.tet_dm_inv.push(rows); out.tet_mat.push([vol as f32,mu as f32,lam as f32,0.]);
        for (i,&v) in t.iter().enumerate() {
            mass[v as usize]=(mass[v as usize] as f64+opts.density*vol*0.25) as f32;
            for &w in &t[i+1..] { adj[v as usize].insert(w); adj[w as usize].insert(v); }
        }
        let [a,b,c,d]=t;
        for face in [[a,c,b],[a,b,d],[b,c,d],[a,d,c]] {
            let mut key=face; key.sort_unstable();
            let i=*face_index.entry(key).or_insert_with(||{faces.push((face,0));faces.len()-1});
            faces[i].1+=1;
            if faces[i].1>2 { return Err("nonmanifold tet face"); }
        }
    }
    if out.tets.is_empty() { return Err("no valid tetrahedra"); }
    for (p,m) in out.positions.iter_mut().zip(mass) { p[3]=m.max(1e-4); }
    let mut seen=BTreeSet::new();
    for (f,n) in faces {
        if n!=1 { continue; }
        let [a,b,c]=f;
        out.faces.push([a,b,c,0]); out.face_dm_inv.push([0.;4]); out.face_area.push(0.);
        for [u,v] in [[a,b],[b,c],[c,a]] { let edge=[u.min(v),u.max(v)]; if seen.insert(edge) {out.edges.push(edge);} }
    }
    out.rest_excl_r2=0.01;
    finish(&mut out,adj,opts.cluster_size)?;
    Ok(out)
}
