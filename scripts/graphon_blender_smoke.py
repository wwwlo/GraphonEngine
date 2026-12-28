"""Run with blender -b --factory-startup --python-exit-code 1 --python scripts/graphon_blender_smoke.py."""
import json
import shutil
import sys
import tempfile
from pathlib import Path

import bpy
import bmesh

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
import graphon_blender as ge

EDITOR = ROOT / "target/debug/graphon_app.exe"
MESHES = ROOT / "assets/meshes"


def expect_rejection(session):
    before = session.path.read_bytes()
    try:
        session.export()
    except ValueError:
        assert before == session.path.read_bytes()
        return
    raise AssertionError("Unexpected write to " + str(session.path))


def roundtrip(source, directory):
    path = directory / ("Копия " + source.name)
    shutil.copyfile(source, path)
    for dependency in [*source.parent.glob("*.gesk"), *source.parent.glob("*.bin")]:
        shutil.copyfile(dependency, directory / dependency.name)
    ge.start(path, EDITOR)
    session = ge._session
    obj = bpy.context.object
    original = path.read_bytes()
    if path.suffix == ".gem":
        obj.data.uv_layers.active.data[0].uv = (0.25, 0.75)
        obj.data.color_attributes["Color"].data[0].color = (0.5, 0.25, 0.125, 1)
    if session.skeleton:
        rig = obj.find_armature()
        name = rig.data.bones[0].name
        rig.data.bones[0].name = "BadRoot"
        expect_rejection(session)
        rig.data.bones[0].name = name
        for group in obj.vertex_groups:
            group.remove([0])
        expect_rejection(session)
        obj.vertex_groups[0].add([0], 0.25, "REPLACE")
        obj.vertex_groups[1].add([0], 0.75, "REPLACE")
    points = obj.data.shape_keys.key_blocks[0].data if obj.data.shape_keys else obj.data.vertices
    points[0].co.x += 0.25
    expected = points[0].co.copy()
    obj.data.update()
    assert bpy.ops.graphon.export_mesh() == {"FINISHED"}
    assert (directory / (path.name + ".graphon.bak")).read_bytes() == original
    assert bpy.ops.graphon.export_mesh() == {"FINISHED"}
    if session.skeleton:
        assert ge.fingerprint(session.skeleton) == session.dependencies[session.skeleton]
    if path.suffix in (".gltf", ".glb"):
        doc, _ = ge.read_gltf(path)
        assert [a.get("name") for a in doc.get("animations", [])] == [
            a.get("name") for a in session.document.get("animations", [])]
    bpy.ops.wm.read_factory_settings(use_empty=True)
    reopened = ge.Session(path, EDITOR)
    obj = bpy.context.object
    assert any((v.co - expected).length < 0.0001 for v in obj.data.vertices), path
    assert len(reopened.rig) == len(session.rig)
    if path.suffix == ".gem":
        assert tuple(obj.data.uv_layers.active.data[0].uv) == (0.25, 0.75)
        assert abs(obj.data.color_attributes["Color"].data[0].color[0] - 0.5) < 0.001
    if session.skeleton:
        assert abs(obj.vertex_groups[1].weight(0) - 0.75) < 0.0001
    if "morph" in obj.data.name.lower():
        assert obj.data.shape_keys and len(obj.data.shape_keys.key_blocks) > 1
    if path.suffix == ".gem" and (session.skeleton or obj.data.shape_keys):
        # A weight or shape edit alone must invalidate the LOD0 cache.
        if session.skeleton:
            obj.vertex_groups[0].add([0], 0.625, "REPLACE")
            obj.vertex_groups[1].add([0], 0.375, "REPLACE")
        else:
            point = obj.data.shape_keys.key_blocks[1].data[0]
            point.co.z += 0.5
            expected_z = point.co.z
        reopened.export()
        bpy.ops.wm.read_factory_settings(use_empty=True)
        reopened = ge.Session(path, EDITOR)
        obj = bpy.context.object
        if session.skeleton:
            assert abs(obj.vertex_groups[1].weight(0) - 0.375) < 0.0001
        else:
            assert abs(obj.data.shape_keys.key_blocks[1].data[0].co.z - expected_z) < 0.0001
    path.write_bytes(b"external edit")
    expect_rejection(reopened)
    print("PASS", source.name)


def check_shared_materials(session):
    by_label = {}
    for obj, level in zip(ge.lod_objects(session), session.header["levels"]):
        mesh = obj.data
        assert len(mesh.materials) == len(level["surfaces"])
        first = 0
        for slot, (label, count) in enumerate(level["surfaces"]):
            material = mesh.materials[slot]
            assert material == by_label.setdefault(label, material), (obj.name, label)
            end = first + count // 3
            assert all(p.material_index == slot for p in mesh.polygons[first:end])
            first = end
        assert first == len(mesh.polygons)
    assert len(set(by_label.values())) == len(by_label)
    return by_label


def test_gem_lods(directory):
    bpy.ops.wm.read_factory_settings(use_empty=True)
    path = directory / "Реактор.gem"
    shutil.copyfile(MESHES / "GE_Bioreactor_T02.gem", path)
    ge.start(path, EDITOR)
    session = ge._session
    objects = ge.lod_objects(session)
    assert len(objects) == 4
    shared = check_shared_materials(session)
    assert len(bpy.data.materials) == len(shared) == 13
    assert all(o.name.endswith(f"_LOD{i}") for i, o in enumerate(objects))
    assert [o.hide_get() for o in objects] == [False, True, True, True]
    original = path.read_bytes()
    extra = objects[2].copy()
    bpy.context.scene.collection.objects.link(extra)
    expect_rejection(session)
    bpy.data.objects.remove(extra, do_unlink=True)
    bpy.context.scene.collection.objects.unlink(objects[1])
    expect_rejection(session)
    bpy.context.scene.collection.objects.link(objects[1])
    assert original == path.read_bytes()

    objects[2].name = "Переименованный объект"
    expected = []
    bpy.ops.object.mode_set(mode="EDIT")
    for i, obj in enumerate(objects):
        assert bpy.ops.graphon.show_lod(index=i) == {"FINISHED"}
        assert bpy.context.mode == "EDIT_MESH" and bpy.context.object == obj
        assert [o for o in objects if not o.hide_get()] == [obj]
        bm = bmesh.from_edit_mesh(obj.data)
        bm.verts.ensure_lookup_table()
        bm.verts[0].co.x += i + 1
        expected.append(bm.verts[0].co.copy())
        bmesh.update_edit_mesh(obj.data)
    # Export in Edit Mode on LOD3, including edits to all hidden objects.
    assert bpy.ops.graphon.export_mesh() == {"FINISHED"}
    assert (directory / (path.name + ".graphon.bak")).read_bytes() == original
    assert bpy.ops.graphon.show_lod(index=-1) == {"FINISHED"}
    assert all(not o.hide_get() and not o.hide_render for o in objects)
    assert bpy.ops.graphon.show_lod(index=2) == {"FINISHED"}
    objects[2].data.vertices[0].co.y += 0.25
    expected[2].y += 0.25
    objects[2].data.update()
    assert bpy.ops.graphon.export_mesh() == {"FINISHED"}
    bpy.ops.wm.read_factory_settings(use_empty=True)
    reopened = ge.Session(path, EDITOR)
    check_shared_materials(reopened)
    for i, obj in enumerate(ge.lod_objects(reopened)):
        assert (obj.data.vertices[0].co - expected[i]).length < 0.0001, i
        old = session.header["levels"][i]
        new = reopened.header["levels"][i]
        assert old["indices"] == new["indices"] and old["surfaces"] == new["surfaces"]
    print("PASS GEM LOD0–LOD3")


def level_buffers(path):
    with tempfile.TemporaryDirectory() as tmp:
        ge.bridge(EDITOR, "decode", path, tmp)
        with (Path(tmp) / "mesh.bin").open("rb") as stream:
            levels = json.loads(stream.readline())["levels"]
            return [(level, stream.read(level["vertices"] * 64 + level["indices"] * 4))
                    for level in levels]


def test_hidden_lod_topology(directory):
    # LOD0 uses unquantized normals. LOD2 has one fewer material than LOD0.
    bpy.ops.wm.read_factory_settings(use_empty=True)
    path = directory / "Пропуск.gem"
    shutil.copyfile(MESHES / "Retro_Access_Pass.gem", path)
    original = level_buffers(path)
    label = original[0][0]["surfaces"][0][0]
    unrelated = bpy.data.materials.new(label)
    ge.start(path, EDITOR)
    shared = check_shared_materials(ge._session)
    assert unrelated != shared[label]
    assert len(bpy.data.materials) == len(shared) + 1
    assert bpy.ops.graphon.show_lod(index=2) == {"FINISHED"}
    obj = bpy.context.object
    bpy.ops.object.mode_set(mode="EDIT")
    bm = bmesh.from_edit_mesh(obj.data)
    bm.faces.ensure_lookup_table()
    bmesh.ops.subdivide_edges(bm, edges=list(bm.faces[0].edges), cuts=1)
    bmesh.update_edit_mesh(obj.data)
    bpy.ops.object.mode_set(mode="OBJECT")
    obj.data.uv_layers.active.data[0].uv = (0.25, 0.125)
    obj.data.color_attributes["Color"].data[0].color = (0.5, 0.25, 0.125, 1)
    assert bpy.ops.graphon.show_lod(index=0) == {"FINISHED"}
    assert obj.hide_get()
    assert bpy.ops.graphon.export_mesh() == {"FINISHED"}
    after = level_buffers(path)
    assert len(after) == 3 and after[:2] == original[:2]
    assert after[2][0]["indices"] > original[2][0]["indices"]
    assert [s[0] for s in after[2][0]["surfaces"]] == [s[0] for s in original[2][0]["surfaces"]]
    bpy.ops.wm.read_factory_settings(use_empty=True)
    reopened = ge.Session(path, EDITOR)
    check_shared_materials(reopened)
    mesh = ge.lod_objects(reopened)[2].data
    assert any(tuple(item.uv) == (0.25, 0.125) for item in mesh.uv_layers.active.data)
    assert abs(mesh.color_attributes["Color"].data[0].color[0] - 0.5) < 0.001
    print("PASS hidden topology, UV, colors and intact LOD0/1")


def test_blend(directory):
    bpy.ops.wm.read_factory_settings(use_empty=True)
    bpy.ops.mesh.primitive_cube_add()
    path = directory / "Тест.blend"
    bpy.ops.wm.save_as_mainfile(filepath=str(path))
    ge.start(path, EDITOR)
    bpy.context.object.location.x = 2
    assert bpy.ops.graphon.export_mesh() == {"FINISHED"}
    bpy.ops.wm.open_mainfile(filepath=str(path))
    assert bpy.context.object.location.x == 2
    assert not bpy.ops.graphon.export_mesh.poll()
    print("PASS .blend")


def test_multi_mesh(directory):
    bpy.ops.wm.read_factory_settings(use_empty=True)
    for name in ("Тело", "Шлем"):
        bpy.ops.mesh.primitive_cube_add()
        bpy.context.object.data.name = name
    path = directory / "Модель.glb"
    bpy.ops.export_scene.gltf(filepath=str(path), export_format="GLB")
    bpy.ops.wm.read_factory_settings(use_empty=True)
    ge.start(path, EDITOR, "Шлем")
    assert bpy.context.object.data.name == "Шлем"
    assert bpy.ops.graphon.export_mesh() == {"FINISHED"}
    assert set(ge.mesh_names(ge.read_gltf(path)[0])) == {"Тело", "Шлем"}
    print("PASS multi-mesh")


if __name__ == "__main__":
    assert EDITOR.is_file(), "Build graphon_app first"
    ge.register()
    try:
        for fixture in [
            "uv test_down_top.gem", "Retro_Access_Pass.gem",
            ".runtimes/3c/3ce38cc1f48662d6_dd3ecf790c4b958d.gem",
            ".runtimes/07/079482c1028637ff_29561ff4b7a8ddce.gem",
            "fox.glb", "stick.gltf", "crystal.gltf", "morph_quad.gltf", "two_prims.gltf",
        ]:
            with tempfile.TemporaryDirectory() as tmp:
                bpy.ops.wm.read_factory_settings(use_empty=True)
                roundtrip(MESHES / fixture, Path(tmp))
        with tempfile.TemporaryDirectory() as tmp:
            test_gem_lods(Path(tmp))
            test_hidden_lod_topology(Path(tmp))
            test_multi_mesh(Path(tmp))
            test_blend(Path(tmp))
    finally:
        ge.unregister()
