# Сцена для Blender-терраина: 14 мешей (9 тайлов + база + 4 патча) как
# дочерние узлы группы, physics static+mesh. Шаблон — demo_hills_terrain.ges.
import random

random.seed(20261103)

MESHES = [
    # (имя, физика) — вершины < 100 у патчей, физика всё равно не мешает
    "_Terrain.004", "_Terrain.005", "_Terrain.006", "_Terrain.007",
    "_Terrain.008", "_Terrain.009", "_Terrain.010", "_Terrain.011",
    "_Terrain.012", "_Terrain.013", "_Terrain.014", "_Terrain.015",
    "_Terrain.016", "_Terrain.017",
]

def uid():
    return random.getrandbits(63)

group_id = uid()

nodes = []
nodes.append(f"""- id: {group_id}
  name: terrain_blender
  kind: group
  transform: {{}}
  children:""")
for m in MESHES:
    nodes.append(f"""  - id: {uid()}
    name: {m}
    kind: mesh
    transform: {{}}
    mesh:
      source:
        path: meshes/Terrain/terrain.blend#{m}
      transparent: false
      material:
        albedo:
        - 0.42
        - 0.4
        - 0.34
        roughness: 0.95
        metalness: 0.0
        emissive: 0.0
        checker: false
        transmission: 0.0
        ior: 1.5
    physics:
      body: static
      collider: mesh""")

scene = f"""scene:
  version: 1
  name: Тест терраина (Blender)
settings:
  camera:
    orbit_radius: 180.0
    height: 80.0
    target:
    - 50.0
    - 0.0
    - 52.0
  sun:
    dir:
    - 0.5
    - 0.487
    - 0.716
    color:
    - 1.0
    - 0.94
    - 0.86
    intensity: 8.0
  ambient:
    sky:
    - 0.34
    - 0.46
    - 0.66
    sky_gain: 0.12
    ground:
    - 0.32
    - 0.26
    - 0.2
    ground_gain: 0.08
nodes:
{chr(10).join(nodes)}
"""
out = "assets/scenes/test_terrain_blender.ges"
open(out, "w", encoding="utf-8", newline="\n").write(scene)
print(f"{out}: {len(MESHES)} мешей")
