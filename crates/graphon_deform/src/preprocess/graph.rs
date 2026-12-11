// Based on tinyNeDO mesh.js, Copyright 2026 wrong-nebula, Apache-2.0.
// Modified: deterministic Rust CSR and bounded BFS.
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Csr {
    pub row_ptr: Vec<u32>,
    pub neighbors: Vec<u32>,
}
impl Csr {
    pub(crate) fn from_sets(mut sets: Vec<BTreeSet<u32>>) -> Result<Self, &'static str> {
        let mut out = Self {
            row_ptr: vec![0],
            neighbors: Vec::new(),
        };
        for (i, s) in sets.iter_mut().enumerate() {
            s.insert(i as u32);
            out.neighbors.extend(s.iter().copied());
            out.row_ptr
                .push(u32::try_from(out.neighbors.len()).map_err(|_| "CSR overflow")?);
        }
        Ok(out)
    }
    pub fn validate(&self) -> Result<(), &'static str> {
        let n = self.row_ptr.len().checked_sub(1).ok_or("empty CSR")?;
        if self.row_ptr.first() != Some(&0)
            || self.row_ptr.last().copied().map(|x| x as usize) != Some(self.neighbors.len())
            || self.row_ptr.windows(2).any(|w| w[0] > w[1])
            || self.neighbors.iter().any(|&v| v as usize >= n)
        {
            return Err("invalid CSR");
        }
        for i in 0..n {
            let row = self.row(i);
            if row.binary_search(&(i as u32)).is_err() || row.windows(2).any(|w| w[0] >= w[1]) {
                return Err("invalid CSR row");
            }
            for &j in row {
                if self.row(j as usize).binary_search(&(i as u32)).is_err() {
                    return Err("asymmetric CSR");
                }
            }
        }
        Ok(())
    }
    pub fn row(&self, i: usize) -> &[u32] {
        &self.neighbors[self.row_ptr[i] as usize..self.row_ptr[i + 1] as usize]
    }
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ClusterGraph {
    pub id: Vec<u32>,
    pub inv_size: Vec<f32>,
    pub adjacency: Csr,
}
impl ClusterGraph {
    pub fn build(csr: &Csr, target: usize) -> Result<Self, &'static str> {
        csr.validate()?;
        if target == 0 {
            return Err("zero cluster size");
        }
        let n = csr.row_ptr.len() - 1;
        let mut id = vec![u32::MAX; n];
        let mut inv_size = Vec::new();
        let mut queue = Vec::new();
        for seed in 0..n {
            if id[seed] != u32::MAX {
                continue;
            }
            let cid = inv_size.len() as u32;
            queue.clear();
            queue.push(seed);
            id[seed] = cid;
            let mut head = 0;
            while head < queue.len() && queue.len() < target {
                let u = queue[head];
                head += 1;
                for &v in csr.row(u) {
                    if queue.len() == target {
                        break;
                    }
                    if id[v as usize] == u32::MAX {
                        id[v as usize] = cid;
                        queue.push(v as usize);
                    }
                }
            }
            inv_size.push((1. / queue.len() as f64) as f32);
        }
        let mut sets = vec![BTreeSet::new(); inv_size.len()];
        for u in 0..n {
            for &v in csr.row(u) {
                sets[id[u] as usize].insert(id[v as usize]);
                sets[id[v as usize] as usize].insert(id[u]);
            }
        }
        Ok(Self {
            id,
            inv_size,
            adjacency: Csr::from_sets(sets)?,
        })
    }

    /// Rebuilds cluster membership only for clusters touched by dirty vertices.
    /// Untouched clusters keep their membership; affected clusters are reclustered
    /// with bounded BFS and then cluster adjacency is regenerated deterministically.
    pub fn rebuild_local(
        previous: &Self,
        csr: &Csr,
        dirty_vertices: &BTreeSet<u32>,
        target: usize,
    ) -> Result<Self, &'static str> {
        csr.validate()?;
        if target == 0 {
            return Err("zero cluster size");
        }
        let n = csr.row_ptr.len().checked_sub(1).ok_or("empty CSR")?;
        if previous.id.len() > n {
            return Self::build(csr, target);
        }
        if dirty_vertices.iter().any(|&v| v as usize >= n) {
            return Err("dirty vertex out of range");
        }
        if dirty_vertices.is_empty() {
            return Ok(previous.clone());
        }

        let mut affected_clusters = BTreeSet::new();
        for &vertex in dirty_vertices {
            if let Some(&cluster) = previous.id.get(vertex as usize) {
                affected_clusters.insert(cluster);
            }
        }
        let mut affected = vec![false; n];
        for (vertex, &cluster) in previous.id.iter().enumerate() {
            if affected_clusters.contains(&cluster) {
                affected[vertex] = true;
            }
        }
        for vertex in previous.id.len()..n {
            affected[vertex] = true;
        }

        let mut id = vec![u32::MAX; n];
        let mut remap = std::collections::BTreeMap::<u32, u32>::new();
        let mut counts = Vec::<usize>::new();

        for vertex in 0..previous.id.len() {
            if affected[vertex] {
                continue;
            }
            let old = previous.id[vertex];
            let next = if let Some(&mapped) = remap.get(&old) {
                mapped
            } else {
                let mapped = counts.len() as u32;
                remap.insert(old, mapped);
                counts.push(0);
                mapped
            };
            id[vertex] = next;
            counts[next as usize] += 1;
        }

        let mut queue = Vec::<usize>::new();
        for seed in 0..n {
            if !affected[seed] || id[seed] != u32::MAX {
                continue;
            }

            let attach = csr.row(seed).iter().copied().find_map(|neighbor| {
                let cid = id[neighbor as usize];
                (cid != u32::MAX && counts[cid as usize] < target).then_some(cid)
            });
            let cid = attach.unwrap_or_else(|| {
                let cid = counts.len() as u32;
                counts.push(0);
                cid
            });

            queue.clear();
            queue.push(seed);
            id[seed] = cid;
            counts[cid as usize] += 1;
            let mut head = 0;
            while head < queue.len() && counts[cid as usize] < target {
                let vertex = queue[head];
                head += 1;
                for &neighbor in csr.row(vertex) {
                    let neighbor = neighbor as usize;
                    if counts[cid as usize] == target {
                        break;
                    }
                    if affected[neighbor] && id[neighbor] == u32::MAX {
                        id[neighbor] = cid;
                        counts[cid as usize] += 1;
                        queue.push(neighbor);
                    }
                }
            }
        }

        if id.iter().any(|&cluster| cluster == u32::MAX) {
            return Err("local cluster rebuild left unassigned vertices");
        }

        let inv_size = counts
            .iter()
            .map(|&count| {
                if count == 0 {
                    Err("empty local cluster")
                } else {
                    Ok((1.0 / count as f64) as f32)
                }
            })
            .collect::<Result<Vec<_>, _>>()?;

        let mut sets = vec![BTreeSet::new(); counts.len()];
        for vertex in 0..n {
            for &neighbor in csr.row(vertex) {
                let a = id[vertex] as usize;
                let b = id[neighbor as usize] as usize;
                sets[a].insert(b as u32);
                sets[b].insert(a as u32);
            }
        }

        Ok(Self {
            id,
            inv_size,
            adjacency: Csr::from_sets(sets)?,
        })
    }
}
