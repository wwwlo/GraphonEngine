# tinyNeDO upstream pin

Repository: https://github.com/wrong-nebula/tinyNeDO
Commit: d191873e9884e951caafde9fc64914d63d9a00c0 (2026-12-08 UTC)
Tree: ac0928c86da2b2e5f822e81562ea58475222aa3d
License: Apache-2.0; original LICENSE and NOTICE preserved here.
Original research: Neural Deformable Optimizer (NeDO), Jingyu Zhou et al.; https://zhoujingyu.com/nedo/ ; https://github.com/zhojyu/nedo (Apache-2.0).

Stage 1 imports legal documents and the original v2/v3 FP16 and FP32 weights and manifests for development at the project owner's request. No solver code, demo assets, submodules or dependencies are vendored yet. All subsequent imports must use this exact revision, or record a reviewed pin change. Submodules and external assets require separate review.

## Weight provenance and release gate

Upstream README describes self-supervised PyTorch training on simulated cloth and tetrahedral scenes. `train/train_tiny_nedo_v2.py` supports training from scratch, optional v1 checkpoint warm-start and resume. `train/train_tiny_nedo_v3.py` warm-starts from the v2 FP32 binary. The exact training history of the shipped v2 checkpoint (including any v1 initialization) is not established by the manifests. The root Apache-2.0 license covers the repository as published, but independent rights/provenance of checkpoint inputs have not been established. Weights are included in the repository under the published upstream Apache-2.0 license at the owner's request. Independent checkpoint provenance remains unresolved; packaged release redistribution remains pending upstream confirmation or documented clean retraining. The PPO policy is out of scope and also not approved for redistribution.

Pinned upstream Git blob IDs (not SHA-256):

| File under weights/ | Bytes | Git blob SHA-1 |
|---|---:|---|
| tiny_nedo_v2_w32.f16.bin | 22544 | c95c8c6e0614a6679f8ef6a876aabe8b488f1a54 |
| tiny_nedo_v2_w32.f32.bin | 45088 | 19f65d2fb59840bf60ac4047949516ea68768d3c |
| tiny_nedo_v2_w32.manifest.json | 2742 | b236de815d8c127b82020312e460b7481e87c18e |
| tiny_nedo_v3_w32.f16.bin | 26768 | 862a92b68202af52a89f606ff4b7e1895aac095d |
| tiny_nedo_v3_w32.f32.bin | 53536 | 2ab570c90dfccfc87c0da5466efcbdbca3453846 |
| tiny_nedo_v3_w32.manifest.json | 3174 | 77d4538b05929b27d8d63ed3ec938558ba8ab31c |

All six files were transferred as base64 and their newly created Git blob IDs matched the pinned upstream IDs exactly. SHA-256 and independent training lineage remain to be recorded before release; original manifests provide tensor layout. Runtime loading and packaging integration are not implemented.

## Stage 4 integrity verification (V3)

SHA-256 of original binary files:
- tiny_nedo_v3_w32.f16.bin: d700d18e84e3bcfa5d6d875dee2042414ba02f8734d7bcb8e3e0b428b81731a6
- tiny_nedo_v3_w32.f32.bin: 72b518e2f42c788a4bb2090f354611052b607dc972e4bbea0f942b801737a9b1
- tiny_nedo_v3_w32.manifest.json (LF-normalized): b7ff7415b211b6df3cc5684ee0472a5f5d87b160345a4b0ca1c86e30022c2245

The loader checks the binary hashes and validates every manifest field semantically (independent of checkout line endings). This establishes file integrity, not training provenance. The original FP32 values round to the exact published FP16 file. No change to release redistribution restrictions.