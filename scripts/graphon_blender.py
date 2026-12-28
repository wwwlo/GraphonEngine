# SPDX-License-Identifier: MIT
"""GraphonEngine mesh editor. Install this file or launch from the asset browser."""
bl_info = {
    "name": "GraphonEngine",
    "author": "GraphonEngine",
    "version": (1, 1, 1),
    "blender": (4, 2, 0),
    "location": "View3D > Sidebar > GraphonEngine",
    "category": "Import-Export",
}

import base64
import hashlib
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
import traceback
from functools import partial
from urllib.parse import unquote

import bpy
import numpy as np
from bpy.app.handlers import persistent
from bpy_extras.io_utils import ImportHelper
from mathutils import Matrix, Vector

# GE Y-up to Blender Z-up. UV origin is at the top in GE.
TO_BLENDER = Matrix(((1, 0, 0, 0), (0, 0, -1, 0), (0, 1, 0, 0), (0, 0, 0, 1)))
TO_GE = TO_BLENDER.transposed()


def fingerprint(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").digest()


def bridge(editor, action, source, directory):
    if not editor or not Path(editor).is_file():
        raise ValueError("Укажите graphon_app.exe в настройках аддона GraphonEngine")
    result = subprocess.run(
        [str(editor), "--blender-mesh", action, str(source), str(directory)],
        capture_output=True, timeout=180, check=False,
        creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
    )
    if result.returncode:
        raise ValueError(result.stderr.decode("utf8", "replace").strip()
                         or f"Ошибка GraphonEngine ({result.returncode})")


def select_only(obj):
    for other in bpy.context.selected_objects:
        other.select_set(False)
    obj.select_set(True)
    bpy.context.view_layer.objects.active = obj


def make_rig(obj, bones, joints, weights):
    armature = bpy.data.armatures.new("GraphonEngine")
    rig = bpy.data.objects.new("Armature", armature)
    bpy.context.scene.collection.objects.link(rig)
    rig.show_in_front = True
    armature.display_type = "STICK"
    select_only(rig)
    bpy.ops.object.mode_set(mode="EDIT")
    try:
        edit = []
        for i, item in enumerate(bones):
            bone = armature.edit_bones.new(item["name"] or f"Joint_{i}")
            bind = np.array(item["bind"]).reshape(4, 4).T
            matrix = TO_BLENDER @ Matrix(bind)
            bone.head = matrix.translation
            bone.tail = bone.head + matrix.col[1].xyz.normalized() * 0.1
            bone.align_roll(matrix.col[2].xyz)
            edit.append(bone)
        for bone, item in zip(edit, bones):
            if item["parent"] >= 0:
                bone.parent = edit[item["parent"]]
        names = [b.name for b in edit]
    finally:
        bpy.ops.object.mode_set(mode="OBJECT")
    groups = [obj.vertex_groups.new(name=n) for n in names]
    for v, (ids, values) in enumerate(zip(joints, weights)):
        for bone_id, weight in zip(ids, values):
            if weight > 0:
                groups[bone_id].add([v], float(weight), "ADD")
    obj.parent = rig
    obj.modifiers.new("Armature", "ARMATURE").object = rig
    return names


def blender_xyz(values):
    return values[:, [0, 2, 1]] * np.array([1, -1, 1], dtype=np.float32)


def assign_surfaces(mesh, surfaces, materials):
    # LODs may omit or reorder named surfaces. Only unnamed ones use the slot index.
    slots = []
    for i, (label, count) in enumerate(surfaces):
        key = label or i
        if key not in materials:
            materials[key] = bpy.data.materials.new(label or f"Surface_{i}")
        mesh.materials.append(materials[key])
        slots.append(np.full(count // 3, i, dtype=np.int32))
    if slots:
        mesh.polygons.foreach_set("material_index", np.concatenate(slots))


def create_geometry(name, vertices, indices, shapes):
    mesh = bpy.data.meshes.new(name)
    obj = bpy.data.objects.new(name, mesh)
    bpy.context.scene.collection.objects.link(obj)
    mesh.vertices.add(len(vertices))
    mesh.vertices.foreach_set("co", blender_xyz(vertices[:, :3]).ravel())
    mesh.loops.add(len(indices))
    mesh.loops.foreach_set("vertex_index", indices.astype(np.int32))
    mesh.polygons.add(len(indices) // 3)
    mesh.polygons.foreach_set("loop_start", np.arange(0, len(indices), 3, dtype=np.int32))
    mesh.update(calc_edges=True)
    mesh.polygons.foreach_set("use_smooth", np.ones(len(mesh.polygons), dtype=bool))
    mesh.normals_split_custom_set_from_vertices(blender_xyz(vertices[:, 3:6]).tolist())
    uv = vertices[indices, 6:8].copy()
    uv[:, 1] = 1 - uv[:, 1]
    mesh.uv_layers.new(name="UVMap").data.foreach_set("uv", uv.ravel())
    colors = mesh.color_attributes.new(name="Color", type="FLOAT_COLOR", domain="POINT")
    colors.data.foreach_set("color", vertices[:, 12:16].flatten())
    if shapes:
        origin = mesh.attributes.new("ge_vertex", "INT", "POINT")
        origin.data.foreach_set("value", np.arange(len(vertices), dtype=np.int32))
        obj.shape_key_add(name="Basis")
        for shape in shapes:
            key = obj.shape_key_add(name=shape["name"], from_mix=False)
            for i, delta in shape["positions"]:
                x, y, z = delta
                key.data[i].co += Vector((x, -z, y))
    return obj


def geometry_digest(obj):
    """Preserve untouched GEM buffers even when Blender splits normals at seams."""
    mesh = obj.data
    digest = hashlib.sha256()

    def attribute(items, field, size, dtype=np.float32):
        values = np.empty(len(items) * size, dtype=dtype)
        items.foreach_get(field, values)
        digest.update(values)

    digest.update(np.ascontiguousarray(obj.matrix_world, dtype=np.float32))
    digest.update(repr([m.name if m else None for m in mesh.materials]).encode())
    attribute(mesh.vertices, "co", 3)
    attribute(mesh.loops, "vertex_index", 1, np.int32)
    attribute(mesh.polygons, "loop_start", 1, np.int32)
    attribute(mesh.polygons, "material_index", 1, np.int32)
    attribute(mesh.corner_normals, "vector", 3)
    if mesh.uv_layers.active:
        attribute(mesh.uv_layers.active.data, "uv", 2)
    color = mesh.color_attributes.get("Color")
    if color:
        digest.update(color.domain.encode())
        attribute(color.data, "color", 4)
    if obj.vertex_groups:
        digest.update(repr([g.name for g in obj.vertex_groups]).encode())
        for vertex in mesh.vertices:
            for group in vertex.groups:
                digest.update(struct.pack("<IIf", vertex.index, group.group, group.weight))
    if mesh.shape_keys:
        for key in mesh.shape_keys.key_blocks:
            digest.update(key.name.encode())
            attribute(key.data, "co", 3)
        origin = mesh.attributes.get("ge_vertex")
        if origin:
            attribute(origin.data, "value", 1, np.int32)
    return digest.digest()


def lod_objects(session):
    # The user can rename objects and the Outliner can reorder them.
    levels = [None] * len(session.header["levels"])
    for obj in bpy.context.scene.objects:
        if obj.type != "MESH":
            continue
        index = obj.get("graphon_lod")
        if not isinstance(index, int) or not 0 <= index < len(levels):
            raise ValueError(f"Лишний меш «{obj.name}». Оставьте один объект на каждый LOD")
        if levels[index] is not None:
            raise ValueError(f"Два объекта LOD{index}. Оставьте один")
        levels[index] = obj
    for i, obj in enumerate(levels):
        if obj is None:
            raise ValueError(f"Восстановите отсутствующий LOD{i}")
    return levels


def show_lod(objects, index):
    if not -1 <= index < len(objects):
        raise ValueError("Такого уровня нет в файле")
    editing = bpy.context.mode == "EDIT_MESH"
    if bpy.context.mode != "OBJECT":
        bpy.ops.object.mode_set(mode="OBJECT")
    active = bpy.context.view_layer.objects.active
    for i, obj in enumerate(objects):
        hidden = index >= 0 and i != index
        obj.hide_set(hidden)
        obj.hide_render = hidden
    if index >= 0 or active not in objects:
        active = objects[max(index, 0)]
    select_only(active)
    if editing:
        bpy.ops.object.mode_set(mode="EDIT")


def import_gem(session):
    with tempfile.TemporaryDirectory() as tmp:
        bridge(session.editor, "decode", session.path, tmp)
        with (Path(tmp) / "mesh.bin").open("rb") as stream:
            h = session.header = json.loads(stream.readline())
            if not h.get("levels"):
                raise ValueError("Обновите graphon_app.exe для поддержки LOD")
            objects = []
            # Keep unrelated materials in other Blender scenes independent.
            materials = {}
            session.materials = []
            base = h["name"] or "Mesh"
            for i, level in enumerate(h["levels"]):
                name = base
                if len(h["levels"]) > 1:
                    stem = base[:-5] if base.lower().endswith("_lod0") else base
                    name = stem.encode()[:58].decode(errors="ignore") + f"_LOD{i}"
                vertices = np.fromfile(stream, "<f4", level["vertices"] * 16).reshape(-1, 16)
                indices = np.fromfile(stream, "<u4", level["indices"])
                obj = create_geometry(name, vertices, indices, h["shapes"] if i == 0 else [])
                assign_surfaces(obj.data, level["surfaces"], materials)
                obj["graphon_lod"] = i
                objects.append(obj)
                session.materials.append([mat.name for mat in obj.data.materials])
            if h["bones"]:
                session.skeleton = session.path.parent / h["skeleton"]
                session.track(session.skeleton)
                count = h["levels"][0]["vertices"]
                joints = np.fromfile(stream, "<u4", count * 4).reshape(-1, 4)
                weights = np.fromfile(stream, "<f4", count * 4).reshape(-1, 4)
                session.groups = make_rig(objects[0], h["bones"], joints, weights)
    bpy.context.view_layer.update()
    session.digests = [geometry_digest(obj) for obj in objects]
    show_lod(objects, 0)


def skin_data(obj, names):
    by_name = {name: i for i, name in enumerate(names)}
    groups = {g.index: by_name[g.name] for g in obj.vertex_groups if g.name in by_name}
    joints = np.zeros((len(obj.data.vertices), 4), dtype="<u4")
    weights = np.zeros_like(joints, dtype="<f4")
    for v in obj.data.vertices:
        pairs = [(groups[g.group], g.weight) for g in v.groups if g.weight > 0 and g.group in groups]
        if not 1 <= len(pairs) <= 4:
            raise ValueError(f"Вершина {v.index}: требуется от 1 до 4 весов костей")
        for slot, (index, weight) in enumerate(pairs):
            joints[v.index, slot] = index
            weights[v.index, slot] = weight
    weights /= weights.sum(axis=1, keepdims=True)
    return joints, weights


def mesh_arrays(obj, materials, level):
    mesh = obj.data
    mesh.calc_loop_triangles()
    if not mesh.loop_triangles:
        raise ValueError("В меше нет треугольников")
    matrix = TO_GE @ obj.matrix_world
    normal_matrix = matrix.to_3x3().inverted().transposed()
    uv = mesh.uv_layers.active
    colors = mesh.color_attributes.get("Color")
    # Split at UV seams, sharp edges and per-corner colors, keeping original
    # vertex order where possible (paint sidecars index vertices directly).
    points = mesh.shape_keys.key_blocks[0].data if mesh.shape_keys else mesh.vertices
    lookup, rows, origins = {}, [], []
    surfaces, indices = [], []
    buckets = [[] for _ in range(max(1, len(mesh.materials)))]
    for triangle in mesh.loop_triangles:
        buckets[triangle.material_index].extend(triangle.loops)
    for slot, loops in enumerate(buckets):
        if not loops:
            raise ValueError(f"В слоте материала {slot + 1} нет граней")
        if mesh.materials:
            mat = mesh.materials[slot]
            name = mat.name if mat else ""
            if slot < len(materials) and name == materials[slot]:
                name = level["surfaces"][slot][0]
            surfaces.append([name, len(loops)])
        for corner in loops:
            v = mesh.loops[corner].vertex_index
            normal = (normal_matrix @ mesh.corner_normals[corner].vector).normalized()
            u, t = uv.data[corner].uv if uv else (0, 1)
            color = tuple(colors.data[v if colors.domain == "POINT" else corner].color) if colors else (1,) * 4
            key = (v, *normal, u, t, *color)
            if key not in lookup:
                lookup[key] = len(rows)
                origins.append(v)
                position = matrix @ points[v].co
                rows.append((*position, *normal, u, 1-t, 0, 0, 0, 1, *color))
            indices.append(lookup[key])
    order = np.argsort(origins, kind="stable")
    inverse = np.empty(len(order), dtype="<u4")
    inverse[order] = np.arange(len(order))
    triangles = inverse[indices].reshape(-1, 3)
    if matrix.to_3x3().determinant() < 0:
        triangles = triangles[:, ::-1]
    return np.array(rows, dtype="<f4")[order], triangles, np.array(origins)[order], surfaces


def export_shapes(obj, origins, original):
    mesh = obj.data
    keys = list(mesh.shape_keys.key_blocks)[1:] if mesh.shape_keys else []
    if len(keys) != len(original):
        raise ValueError("Сохраните исходное число морфов")
    if not keys:
        return []
    origin = mesh.attributes.get("ge_vertex")
    if origin is None:
        raise ValueError("Не найден атрибут ge_vertex для морфов")
    ids = [origin.data[i].value for i in origins]
    matrix = (TO_GE @ obj.matrix_world).to_3x3()
    shapes = []
    for key, old in zip(keys, original):
        if key.name != old["name"]:
            raise ValueError(f'Восстановите морф {old["name"]}')
        shape = {"name": key.name, "positions": []}
        for i, index in enumerate(origins):
            delta = matrix @ (key.data[index].co - mesh.shape_keys.key_blocks[0].data[index].co)
            if delta.length_squared > 1e-16:
                shape["positions"].append([i, list(delta)])
        for channel in ("normals", "tangents"):
            values = dict(old[channel])
            shape[channel] = [[i, values[v]] for i, v in enumerate(ids) if v in values]
        shapes.append(shape)
    return shapes


def export_gem(session, directory):
    meshes = lod_objects(session)
    bpy.context.view_layer.update()
    digests = [geometry_digest(obj) for obj in meshes]
    h = dict(session.header, levels=[])
    arrays = []
    skin = []
    for i, obj in enumerate(meshes):
        if any(m.type != "ARMATURE" and m.show_viewport for m in obj.modifiers):
            raise ValueError(f"LOD{i} — примените модификаторы геометрии перед экспортом")
        if i and (obj.data.shape_keys or obj.find_armature()):
            raise ValueError(f"LOD{i} — формат GEM хранит веса и морфы только у LOD0")
        if i == 0 and h["bones"] and not obj.find_armature():
            raise ValueError("Восстановите привязку меша к скелету")
        if digests[i] == session.digests[i]:
            h["levels"].append(None)
            continue
        try:
            vertices, triangles, origins, surfaces = mesh_arrays(
                obj, session.materials[i], session.header["levels"][i])
        except ValueError as exc:
            raise ValueError(f"LOD{i} — {exc}") from exc
        h["levels"].append(dict(vertices=len(vertices), indices=triangles.size, surfaces=surfaces))
        arrays.extend((vertices, triangles))
        if i == 0:
            h["shapes"] = export_shapes(obj, origins, session.header["shapes"])
            if h["bones"]:
                joints, weights = skin_data(obj, session.groups)
                skin = [joints[origins], weights[origins]]
    with (directory / "mesh.bin").open("wb") as stream:
        stream.write(json.dumps(h, ensure_ascii=False, allow_nan=False).encode("utf8") + b"\n")
        for array in arrays + skin:
            array.tofile(stream)
    bridge(session.editor, "encode", session.path, directory)
    return directory / "result.gem", digests


def read_gltf(path):
    if path.suffix.lower() == ".gltf":
        return json.loads(path.read_bytes()), b""
    with path.open("rb") as stream:
        magic, version, _, size, kind = struct.unpack("<4sIII4s", stream.read(20))
        if (magic, version, kind) != (b"glTF", 2, b"JSON"):
            raise ValueError("Ожидался файл GLB 2.0")
        doc = json.loads(stream.read(size))
        block = stream.read(8)
        return doc, stream.read(struct.unpack("<I4s", block)[0]) if block else b""


def mesh_names(doc):
    return [mesh.get("name", f"mesh_{i}") for i, mesh in enumerate(doc["meshes"])]


def import_gltf(session, target):
    doc, _ = read_gltf(session.path)
    session.document = doc
    if len(doc.get("scenes", [])) > 1:
        raise ValueError("Для обратного экспорта нужен glTF с одной сценой")
    for item in doc.get("buffers", []) + doc.get("images", []):
        uri = item.get("uri", "")
        if uri and not uri.startswith("data:"):
            session.track(session.path.parent / unquote(uri))
    if "FINISHED" not in bpy.ops.import_scene.gltf(filepath=str(session.path)):
        raise ValueError("Blender не смог прочитать glTF")
    objects = [o for o in bpy.context.scene.objects if o.type == "MESH"]
    if not objects:
        raise ValueError("В документе нет мешей")
    if len(doc["meshes"]) == 1 and len(objects) == 1:
        objects[0].data.name = mesh_names(doc)[0]
    active = next((o for o in objects if o.data.name == target), objects[0])
    select_only(active)


def export_gltf(session, directory):
    path = directory / "result.glb"
    options = dict(filepath=str(path), export_format="GLB", use_active_scene=True,
                   export_skins=True, export_animations=True, export_animation_mode="ACTIONS",
                   export_morph=True, export_cameras=True, export_lights=True, export_extras=True)
    if "export_vertex_color" in bpy.ops.export_scene.gltf.get_rna_type().properties:
        options["export_vertex_color"] = "ACTIVE"
    if "FINISHED" not in bpy.ops.export_scene.gltf(**options):
        raise ValueError("Не удалось экспортировать glTF")
    doc, binary = read_gltf(path)
    original = session.document
    if sorted(mesh_names(original)) != sorted(mesh_names(doc)):
        raise ValueError("Восстановите исходные имена и состав мешей: " + ", ".join(mesh_names(original)))
    if len(doc.get("skins", [])) != len(original.get("skins", [])):
        raise ValueError("Изменилось число скинов")
    for skin, before in zip(doc.get("skins", []), original.get("skins", [])):
        if len(skin["joints"]) != len(before["joints"]):
            raise ValueError("Изменилось число костей")
        if "name" in before:
            skin["name"] = before["name"]
        else:
            skin.pop("name", None)
    # Blender sorts Actions by name. Keep the original order for clip indices.
    clips = doc.get("animations", [])
    for i, old in enumerate(original.get("animations", [])):
        match = next((j for j in range(i, len(clips))
                      if not old.get("name") or clips[j].get("name") == old["name"]), None)
        if match is None:
            raise ValueError("Экспорт потерял анимацию. Проверьте Actions")
        clips.insert(i, clips.pop(match))
    if session.path.suffix.lower() == ".gltf":
        # One atomic file. Leave any old external buffers and images untouched.
        doc["buffers"][0]["uri"] = "data:application/octet-stream;base64," + base64.b64encode(binary).decode()
        path = directory / "result.gltf"
        path.write_text(json.dumps(doc, ensure_ascii=False, indent=2), encoding="utf8")
    else:
        chunk = json.dumps(doc, ensure_ascii=False).encode("utf8")
        chunk += b" " * (-len(chunk) % 4)
        with path.open("wb") as stream:
            stream.write(struct.pack("<4sIII4s", b"glTF", 2, 28 + len(chunk) + len(binary), len(chunk), b"JSON"))
            stream.write(chunk)
            stream.write(struct.pack("<I4s", len(binary), b"BIN\0"))
            stream.write(binary)
    if session.editor:
        bridge(session.editor, "validate", path, directory)
    return path


def rig_signature():
    return sorted((bone.name, bone.parent.name if bone.parent else "",
                   tuple(round(v, 5) for row in bone.matrix_local for v in row),
                   tuple(round(v, 5) for row in obj.matrix_basis for v in row))
                  for obj in bpy.context.scene.objects if obj.type == "ARMATURE"
                  for bone in obj.data.bones)


class Session:
    def __init__(self, path, editor, target=""):
        self.path = Path(path).absolute()
        self.editor = editor
        self.digest = fingerprint(self.path)
        self.skeleton = None
        self.dependencies = {}
        self.format = self.path.suffix.lower()
        if self.format == ".gem":
            import_gem(self)
        elif self.format in (".gltf", ".glb"):
            import_gltf(self, target)
        elif self.format != ".blend" or Path(bpy.data.filepath) != self.path:
            raise ValueError("Откройте исходный файл из GraphonEngine")
        self.rig = rig_signature()
        self.scene = bpy.context.scene.name
        self.scene_uid = bpy.context.scene.session_uid
        self.check_source()

    def track(self, path):
        self.dependencies[path] = fingerprint(path)

    def check_source(self):
        if self.digest != fingerprint(self.path):
            raise ValueError("Файл изменён на диске. Откройте его заново из GraphonEngine")
        for path, digest in self.dependencies.items():
            if digest != fingerprint(path):
                raise ValueError(f"{path.name} изменён на диске. Откройте меш заново")

    def export(self):
        if bpy.context.scene.session_uid != self.scene_uid:
            raise ValueError("Вернитесь в сцену " + self.scene)
        if bpy.context.mode != "OBJECT":
            bpy.ops.object.mode_set(mode="OBJECT")
        if rig_signature() != self.rig:
            raise ValueError("Изменены кости, их иерархия или исходная поза. Восстановите скелет")
        self.check_source()
        if self.format == ".blend":
            if Path(bpy.data.filepath) != self.path:
                raise ValueError("Вернитесь в исходный .blend")
            if "FINISHED" not in bpy.ops.wm.save_mainfile():
                raise ValueError("Не удалось сохранить .blend")
            self.digest = fingerprint(self.path)
            return
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            if self.format == ".gem":
                result, digests = export_gem(self, directory)
            else:
                result = export_gltf(self, directory)
            self.check_source()
            backup = self.path.with_name(self.path.name + ".graphon.bak")
            self.replace(self.path, backup)
            self.replace(result, self.path, self.check_source)
            if self.format == ".gem":
                self.digests = digests
            self.digest = fingerprint(self.path)

    @staticmethod
    def replace(source, target, check=None):
        # Stage on the destination volume. The watcher only reads the final asset.
        with tempfile.NamedTemporaryFile(dir=target.parent, suffix=".tmp", delete=False) as f:
            stage = Path(f.name)
        try:
            shutil.copyfile(source, stage)
            if check:
                check()
            os.replace(stage, target)
        finally:
            stage.unlink(missing_ok=True)


# Bindings are intentionally session-local. A .blend cannot prescribe an
# executable or a destination path when loaded from an untrusted source.
_session = None
_editor = None
_error = ""


@persistent
def clear_session(_):
    global _session, _error
    _session, _error = None, ""


@persistent
def saved_blend(_):
    if _session and _session.format == ".blend" and Path(bpy.data.filepath) == _session.path:
        _session.digest = fingerprint(_session.path)


def editor_path(context):
    if _editor:
        return _editor
    addon = context.preferences.addons.get(__name__)
    return bpy.path.abspath(addon.preferences.editor) if addon and addon.preferences.editor else None


class GRAPHON_Preferences(bpy.types.AddonPreferences):
    bl_idname = __name__
    editor: bpy.props.StringProperty(name="graphon_app.exe", subtype="FILE_PATH")

    def draw(self, context):
        self.layout.prop(self, "editor")


class GRAPHON_OT_import(bpy.types.Operator, ImportHelper):
    bl_idname = "graphon.import_mesh"
    bl_label = "Открыть меш GraphonEngine"
    bl_description = "Открыть ассет в новой сцене и привязать обратный экспорт к его файлу"
    filter_glob: bpy.props.StringProperty(default="*.gem;*.glb;*.gltf", options={"HIDDEN"})

    def execute(self, context):
        global _session, _error
        old_scene = context.scene
        try:
            if context.mode != "OBJECT":
                bpy.ops.object.mode_set(mode="OBJECT")
            bpy.ops.scene.new(type="NEW")
            context.scene.name = Path(self.filepath).stem
            _session = Session(self.filepath, editor_path(context))
            _error = ""
            show_sidebar()
            self.report({"INFO"}, "Меш открыт в новой сцене")
            return {"FINISHED"}
        except Exception as exc:
            traceback.print_exc()
            context.window.scene = old_scene
            self.report({"ERROR"}, str(exc))
            return {"CANCELLED"}


class GRAPHON_OT_show_lod(bpy.types.Operator):
    bl_idname = "graphon.show_lod"
    bl_label = "Показать уровень детализации"
    bl_description = "Переключить видимый меш для редактирования. Экспортируются все уровни"
    index: bpy.props.IntProperty(default=-1, min=-1)

    @classmethod
    def poll(cls, context):
        return (_session is not None and _session.format == ".gem"
                and context.scene.session_uid == _session.scene_uid)

    def execute(self, context):
        global _error
        try:
            show_lod(lod_objects(_session), self.index)
            _error = ""
            return {"FINISHED"}
        except (ValueError, RuntimeError) as exc:
            _error = str(exc)
            self.report({"ERROR"}, _error)
            return {"CANCELLED"}


def draw_lods(layout, session):
    try:
        objects = lod_objects(session)
    except ValueError as exc:
        layout.label(text=str(exc), icon="ERROR")
        return
    if len(objects) == 1:
        layout.label(text="Только LOD0")
        return
    visible = [i for i, obj in enumerate(objects) if not obj.hide_get()]
    box = layout.box()
    box.label(text="Уровни детализации")
    for i, obj in enumerate(objects):
        row = box.row(align=True)
        row.operator("graphon.show_lod", text=f"LOD{i}", depress=visible == [i],
                     icon="HIDE_OFF" if i in visible else "HIDE_ON").index = i
        row.label(text=f"{len(obj.data.vertices):,} верт.".replace(",", " "))
    box.operator("graphon.show_lod", text="Показать все",
                 depress=len(visible) == len(objects)).index = -1
    layout.label(text="Экспортируются все LOD", icon="INFO")


class GRAPHON_OT_export(bpy.types.Operator):
    bl_idname = "graphon.export_mesh"
    bl_label = "Экспорт в исходный файл"
    bl_description = "Обновить открытый ассет GraphonEngine по исходному пути"

    @classmethod
    def poll(cls, context):
        return _session is not None and context.scene.session_uid == _session.scene_uid

    def execute(self, context):
        global _error
        try:
            _session.export()
            _error = ""
            self.report({"INFO"}, "Сохранено — " + _session.path.name)
            return {"FINISHED"}
        except Exception as exc:
            traceback.print_exc()
            _error = str(exc)
            self.report({"ERROR"}, _error)
            return {"CANCELLED"}


class GRAPHON_PT_mesh(bpy.types.Panel):
    bl_label = "GraphonEngine"
    bl_idname = "GRAPHON_PT_mesh"
    bl_space_type = "VIEW_3D"
    bl_region_type = "UI"
    bl_category = "GraphonEngine"

    def draw(self, context):
        layout = self.layout
        if _session:
            layout.label(text=_session.path.name, icon="MESH_DATA")
            layout.label(text=str(_session.path.parent))
            if _session.format == ".gem":
                if _session.scene_uid == context.scene.session_uid:
                    draw_lods(layout, _session)
            elif _session.format != ".blend":
                layout.label(text="Экспортируется вся сцена")
            layout.operator("graphon.export_mesh", icon="EXPORT")
            if context.scene.session_uid != _session.scene_uid:
                layout.label(text="Вернитесь в сцену " + _session.scene, icon="INFO")
        if _error:
            import textwrap
            box = layout.box()
            box.alert = True
            for line in textwrap.wrap(_error, 34):
                box.label(text=line)
        layout.operator("graphon.import_mesh", icon="IMPORT")


def menu_import(self, context):
    self.layout.operator("graphon.import_mesh", text="GraphonEngine (.gem, .glb, .gltf)")


def menu_export(self, context):
    self.layout.operator("graphon.export_mesh", text="GraphonEngine — в исходный файл")


def show_sidebar():
    if bpy.app.background or not bpy.context.screen:
        return
    for area in bpy.context.screen.areas:
        if area.type == "VIEW_3D":
            area.spaces.active.show_region_ui = True
            area.tag_redraw()
    bpy.app.timers.register(focus_mesh, first_interval=0.25)


def focus_mesh(retries=5):
    if not bpy.context.screen:
        return
    retry = False
    for area in bpy.context.screen.areas:
        if area.type == "VIEW_3D":
            sidebar = next(r for r in area.regions if r.type == "UI")
            # Blender builds the list of categories while drawing the sidebar.
            if sidebar.active_panel_category in (None, "", "UNSUPPORTED"):
                retry = True
            else:
                sidebar.active_panel_category = "GraphonEngine"
            if retries != 5 or not _session or _session.format == ".blend":
                continue
            region = next(r for r in area.regions if r.type == "WINDOW")
            with bpy.context.temp_override(area=area, region=region):
                bpy.ops.view3d.view_selected(use_all_regions=False)
    if retry and retries:
        bpy.app.timers.register(partial(focus_mesh, retries - 1), first_interval=0.25)


def register():
    if __name__ != "__main__":
        bpy.utils.register_class(GRAPHON_Preferences)
    for cls in (GRAPHON_OT_import, GRAPHON_OT_show_lod, GRAPHON_OT_export, GRAPHON_PT_mesh):
        bpy.utils.register_class(cls)
    bpy.types.TOPBAR_MT_file_import.append(menu_import)
    bpy.types.TOPBAR_MT_file_export.append(menu_export)
    bpy.app.handlers.load_post.append(clear_session)
    bpy.app.handlers.save_post.append(saved_blend)


def unregister():
    clear_session(None)
    bpy.app.handlers.save_post.remove(saved_blend)
    bpy.app.handlers.load_post.remove(clear_session)
    bpy.types.TOPBAR_MT_file_export.remove(menu_export)
    bpy.types.TOPBAR_MT_file_import.remove(menu_import)
    for cls in (GRAPHON_PT_mesh, GRAPHON_OT_export, GRAPHON_OT_show_lod, GRAPHON_OT_import):
        bpy.utils.unregister_class(cls)
    if __name__ != "__main__":
        bpy.utils.unregister_class(GRAPHON_Preferences)


def start(path, editor, target=""):
    global _session, _editor, _error
    _editor = editor
    try:
        _session = Session(path, editor, target)
        show_sidebar()
    except Exception as exc:
        _error = str(exc)
        traceback.print_exc()
        if bpy.app.background:
            raise
        show_sidebar()
        bpy.context.window_manager.popup_menu(
            lambda self, ctx: self.layout.label(text=_error),
            title="GraphonEngine", icon="ERROR")


if __name__ == "__main__":
    if "--graphon-open" in sys.argv:
        args = sys.argv[sys.argv.index("--graphon-open") + 1:]
        if Path(args[0]).suffix.lower() != ".blend":
            bpy.ops.wm.read_homefile(use_empty=True)
        installed = sys.modules.get("graphon_blender")
        if installed and hasattr(bpy.types, "GRAPHON_PT_mesh") and installed.bl_info["version"] < bl_info["version"]:
            # Use the editor's matching protocol for this process only.
            installed.unregister()
        if installed and hasattr(bpy.types, "GRAPHON_PT_mesh"):
            launch = installed.start
        else:
            register()
            launch = start
        # read_homefile invalidates the window context until the UI loop resumes.
        if bpy.app.background:
            launch(*args)
        else:
            bpy.app.timers.register(partial(launch, *args), first_interval=0.1)
    else:
        register()
