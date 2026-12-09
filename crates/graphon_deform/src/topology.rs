use serde::{Deserialize, Serialize};
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum DeformableTopology {
    Triangles(Vec<[u32; 3]>),
    Tetrahedra(Vec<[u32; 4]>),
    Segments(Vec<[u32; 2]>),
}

fn validate_elements<const N: usize>(
    elements: &[[u32; N]],
    count: usize,
) -> Result<(), &'static str> {
    if elements.is_empty() {
        return Err("empty topology");
    }
    for element in elements {
        for (i, index) in element.iter().enumerate() {
            if *index as usize >= count || element[..i].contains(index) {
                return Err("invalid topology index");
            }
        }
    }
    Ok(())
}

impl DeformableTopology {
    pub fn validate(&self, count: usize) -> Result<(), &'static str> {
        match self {
            Self::Triangles(v) => validate_elements(v, count),
            Self::Tetrahedra(v) => validate_elements(v, count),
            Self::Segments(v) => validate_elements(v, count),
        }
    }
}
