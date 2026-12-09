// Based on tinyNeDO mesh.js, Copyright 2026 wrong-nebula, Apache-2.0.
// Modified: deterministic Rust CSR and bounded BFS.
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Csr { pub row_ptr: Vec<u32>, pub neighbors: Vec<u32> }
impl Csr {
    pub(super) fn from_sets(mut sets:Vec<BTreeSet<u32>>)->Result<Self,&'static str>{
        let mut out=Self{row_ptr:vec![0],neighbors:Vec::new()};
        for (i,s) in sets.iter_mut().enumerate() {
            s.insert(i as u32);
            out.neighbors.extend(s.iter().copied());
            out.row_ptr.push(u32::try_from(out.neighbors.len()).map_err(|_|"CSR overflow")?);
        }
        Ok(out)
    }
    pub fn validate(&self)->Result<(), &'static str>{
        let n=self.row_ptr.len().checked_sub(1).ok_or("empty CSR")?;
        if self.row_ptr.first()!=Some(&0)||self.row_ptr.last().copied().map(|x|x as usize)!=Some(self.neighbors.len())
            ||self.row_ptr.windows(2).any(|w|w[0]>w[1])||self.neighbors.iter().any(|&v|v as usize>=n) { return Err("invalid CSR"); }
        for i in 0..n {
            let row=self.row(i);
            if row.binary_search(&(i as u32)).is_err()||row.windows(2).any(|w|w[0]>=w[1]) { return Err("invalid CSR row"); }
            for &j in row { if self.row(j as usize).binary_search(&(i as u32)).is_err() { return Err("asymmetric CSR"); } }
        }
        Ok(())
    }
    pub fn row(&self,i:usize)->&[u32] { &self.neighbors[self.row_ptr[i] as usize..self.row_ptr[i+1] as usize] }
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ClusterGraph { pub id:Vec<u32>, pub inv_size:Vec<f32>, pub adjacency:Csr }
impl ClusterGraph {
    pub fn build(csr:&Csr,target:usize)->Result<Self,&'static str>{
        csr.validate()?;
        if target==0 { return Err("zero cluster size"); }
        let n=csr.row_ptr.len()-1;
        let mut id=vec![u32::MAX;n];
        let mut inv_size=Vec::new();
        let mut queue=Vec::new();
        for seed in 0..n {
            if id[seed]!=u32::MAX { continue; }
            let cid=inv_size.len() as u32;
            queue.clear(); queue.push(seed); id[seed]=cid;
            let mut head=0;
            while head<queue.len() && queue.len()<target {
                let u=queue[head]; head+=1;
                for &v in csr.row(u) {
                    if queue.len()==target { break; }
                    if id[v as usize]==u32::MAX { id[v as usize]=cid; queue.push(v as usize); }
                }
            }
            inv_size.push((1./queue.len() as f64) as f32);
        }
        let mut sets=vec![BTreeSet::new();inv_size.len()];
        for u in 0..n { for &v in csr.row(u) {
            sets[id[u] as usize].insert(id[v as usize]);
            sets[id[v as usize] as usize].insert(id[u]);
        }}
        Ok(Self{id,inv_size,adjacency:Csr::from_sets(sets)?})
    }
}
