use crate::{material::DeformableMaterial, mesh::DeformableMesh, topology::DeformableTopology};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeformableKind {
    Cloth,
    SoftBody,
    Rods,
}

#[derive(Clone, Debug)]
pub struct DeformableAsset {
    mesh: DeformableMesh,
    material: DeformableMaterial,
}

impl DeformableAsset {
    pub fn new(mesh: DeformableMesh, material: DeformableMaterial) -> Result<Self, &'static str> {
        mesh.validate()?;
        material.validate()?;
        Ok(Self { mesh, material })
    }

    pub fn mesh(&self) -> &DeformableMesh {
        &self.mesh
    }
    pub fn material(&self) -> &DeformableMaterial {
        &self.material
    }
    pub fn kind(&self) -> DeformableKind {
        match &self.mesh.topology {
            DeformableTopology::Triangles(_) => DeformableKind::Cloth,
            DeformableTopology::Tetrahedra(_) => DeformableKind::SoftBody,
            DeformableTopology::Segments(_) => DeformableKind::Rods,
        }
    }
}
