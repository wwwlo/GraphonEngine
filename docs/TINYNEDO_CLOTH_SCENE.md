# tinyNeDO Cloth test scene

Open `assets/scenes/tinynedo_cloth_test.ges` in GraphonEngine and press **Play**.

## Contents

- **Cloth A (left, entity 10):** 9×9 preset cloth mesh, rotated vertically, pinned at vertices **0** and **8** to scene groups **101** and **102**. Uses 4 substeps, 5 iterations, self-collision, and wind with turbulence.
- **Cloth B (right, entity 20):** independent instance of the same preset cloth asset; drops onto a **static rigid sphere** (entity **201**) without any attachments or wind.
- **Floor:** static box collider, shared by both tests.
- **Frame:** visual top bar and two posts next to Cloth A. Pins are separate editable groups.

The scene references existing assets:
- `assets/deformables/presets/cloth.gdf` — GPU simulation grid.
- `assets/deformables/presets/cloth.gltf#cloth` — rendered mesh.
- `assets/deformables/materials/fabric.gdfm` — physical material explicitly assigned to both cloth entities in the scene.

## Expected in Play

1. Cloth A stays attached at both upper corners; its lower edge responds to gravity and wind.
2. Cloth B falls and contacts the sphere/floor rather than passing through rigid geometry.
3. Both cloth panels deform independently despite reusing a single source asset.
4. Normals, shading, shadows and bounds follow the deformation. Stop/Play restores the starting mesh.

This test scene uses the existing cloth preset (tearing disabled); use the Inspector to configure tearing/plasticity for fracture-specific testing. GPU results depend on the active renderer, compute backend and available solver resources; YAML loading alone does **not** prove successful GPU simulation.

## Focused smoke test

```powershell
$rust = 'C:\Users\Lis\.rustup\toolchains\stable-x86_64-pc-windows-msvc\bin'
$env:PATH = "$rust;$env:PATH"
& "$rust\cargo.exe" check --offline --locked -p graphon_app --test tinynedo_cloth_scene --jobs 1
```

The test checks scene deserialization, topology asset references, pin binding IDs, independent runtime handles and scene round-trip. It does not replace a real Play/GPU acceptance test.
