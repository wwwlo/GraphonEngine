// Based on tinyNeDO mesh.js, Copyright 2026 wrong-nebula, Apache-2.0.
// Modified: Rust validation, optional exact seam welding, degenerate filtering.
use super::*;
struct EdgeInfo { edge:[u32;2], incidents:Vec<(u32,f64)> }
pub fn build_cloth(raw:&[[f32;3]],triangles:&[[u32;3]],pins:&[bool],opts:MeshOptions)->Result<PreparedMesh,&'static str>{
    let (pos,mut out)=input(raw,pins,opts)?;
    let mut adj=vec![BTreeSet::new();pos.len()];
    let mut mass=vec![0f32;pos.len()];
    let mut edge_index=BTreeMap::new();
    let mut edges:Vec<EdgeInfo>=Vec::new();
    let mut unique=BTreeSet::new();
    let mut length_sum=0.;
    for &tri in triangles {
        let tri=remap(tri,&out.render_to_physics)?;
        let [i,j,k]=tri.map(|v|v as usize);
        let a=delta(pos[j],pos[i]);
        let b=delta(pos[k],pos[i]);
        let l=norm(a);
        let u=a.map(|x|x*if l>1e-9{1./l}else{0.});
        let proj=dot(b,u);
        let h=norm(std::array::from_fn(|i|b[i]-proj*u[i]));
        let mut key=tri; key.sort_unstable();
        if repeated(tri)||l<=1e-8||h<=1e-8||!unique.insert(key) { out.dropped_elements+=1; continue; }
        let area=0.5*l*h;
        out.faces.push([tri[0],tri[1],tri[2],0]);
        out.face_area.push(area as f32);
        out.face_dm_inv.push([(1./l) as f32,0.,(-proj/(l*h)) as f32,(1./h) as f32]);
        for v in [i,j,k] { mass[v]=(mass[v] as f64+opts.density*area/3.) as f32; }
        for (u,v,opp) in [(tri[0],tri[1],tri[2]),(tri[1],tri[2],tri[0]),(tri[2],tri[0],tri[1])] {
            adj[u as usize].insert(v); adj[v as usize].insert(u);
            let key=[u.min(v),u.max(v)];
            let idx=*edge_index.entry(key).or_insert_with(|| {
                length_sum+=norm(delta(pos[key[1] as usize],pos[key[0] as usize]));
                edges.push(EdgeInfo{edge:key,incidents:Vec::new()}); edges.len()-1
            });
            edges[idx].incidents.push((opp,area));
            if edges[idx].incidents.len()>2 { return Err("nonmanifold cloth edge"); }
        }
    }
    if out.faces.is_empty() { return Err("no valid triangles"); }
    let avg=(mass.iter().map(|&v|v as f64).sum::<f64>()/pos.len() as f64).max(1e-4);
    for (p,m) in out.positions.iter_mut().zip(mass) { p[3]=(m as f64).max(avg*0.2) as f32; }
    for e in edges {
        out.edges.push(e.edge);
        if let [(a,aa),(b,ba)]=e.incidents.as_slice() {
            let d=delta(pos[e.edge[1] as usize],pos[e.edge[0] as usize]);
            out.hinges.push([*a,*b,e.edge[0],e.edge[1]]);
            out.hinge_weight.push((opts.bending*3.*dot(d,d)/(aa+ba).max(1e-8)) as f32);
        }
    }
    let avg=length_sum/out.edges.len() as f64;
    out.avg_edge=Some(avg); out.rest_excl_r2=(avg*2.35).powi(2);
    finish(&mut out,adj,opts.cluster_size)?;
    Ok(out)
}
