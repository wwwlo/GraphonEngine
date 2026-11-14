# Blender headless: FBX (Unity/Survarium) -> GLB для GraphonEngine.
# Запуск:
#   blender.exe -b --factory-startup --python scripts/survarium_fbx_to_glb.py -- <in.fbx> <out.glb>
#
# Что делает (паритетно export_script в crates/graphon_app/src/blend.rs:403,
# плюс правила специфичные для связки Survarium FBX -> GE):
#   1. Импорт FBX (дефолты импортёра — так же приходил humantest_A.glb).
#   2. Арматура -> каноническое имя "survarium_human": GE мёржит .gean из
#      папки меша СТРОГО по имени скелета (merge_anim_clip_sets, gem_convert.rs:340) —
#      без канонизации клипы из anim-FBX молча не привязались бы к частям.
#   3. Восстановление полных имён тейков: Blender хранит action-имена с
#      лимитом 63 байта ("object_movement|single/weapons/.../crouch/.001"),
#      а FBX 7.7 хранит чистые имена AnimStack (с класс-суффиксом \x00\x01AnimStack).
#      Парсим бинарь FBX, маппим усечённые имена actions на полные тейки
#      (порядок .NNN == порядок стеков в файле) и переименовываем actions в
#      клипы вида "3rd_view_crouch_aimed_backward" — иначе в GE ушли бы
#      обрезанные имена и нечитаемые .gean-файлы.
#   4. Все actions выносим в NLA-треки арматуры — иначе экспортёр в режиме
#      ACTIONS отдаёт только активную анимацию.
#   5. Меши: имя данных = имя объекта; LOD-пары (одинаковый AABB, разный
#      полигонаж) нормализуем к <stem>_LOD<k> — GE lod_group_maps (gem_convert.rs:1228).
#   6. Картинки вырезаем: материалы GE всё равно .gmat, а DDS-пути из FBX
#      указывают в Unity-проект.
# Отчёт — JSON-строки с маркером SURV2GLB| (объекты, клипы, AABB, маппинг).
import bpy
import json
import mathutils
import os
import re
import struct
import sys

CANONICAL_ARMATURE = "survarium_human"
TAKE_PREFIX_STRIP = ("single/weapons/base/player/",)

argv = sys.argv[sys.argv.index("--") + 1:]
src, dst = argv[0], argv[1]
stem = os.path.splitext(os.path.basename(src))[0]

bpy.ops.wm.read_factory_settings(use_empty=True)
bpy.ops.import_scene.fbx(filepath=src)


# ─── Имена AnimStack из бинарного FBX (порядок файла) ──────────────────────
def fbx_stacks(path):
    """(сырые байты имени AnimStack, LocalStop KTime) в порядке файла.

    Имя хранится с класс-суффиксом вида 'name\\x00\\x01AnimStack' (FBX 7.7).
    """
    data = open(path, "rb").read()
    if not data.startswith(b"Kaydara FBX Binary"):
        return []
    version = struct.unpack_from("<I", data, 23)[0]
    big = version >= 7500

    def walk(pos):
        start = pos
        if big:
            end_off, prop_cnt, _ = struct.unpack_from("<QQQ", data, pos)
            pos += 24
        else:
            end_off, prop_cnt, _ = struct.unpack_from("<III", data, pos)
            pos += 12
        if end_off == 0:
            return None, None, None, start + (25 if big else 13)
        nl = data[pos]
        pos += 1
        name = data[pos:pos + nl].decode("latin1")
        pos += nl
        props = []
        for _ in range(prop_cnt):
            t = chr(data[pos])
            pos += 1
            if t in "SR":
                ln = struct.unpack_from("<I", data, pos)[0]
                pos += 4
                props.append(data[pos:pos + ln] if t == "S" else None)
                pos += ln
            elif t in "YCIFDL":
                fmt, sz = {"Y": ("<h", 2), "C": ("<b", 1), "I": ("<i", 4),
                           "F": ("<f", 4), "D": ("<d", 8), "L": ("<q", 8)}[t]
                props.append(struct.unpack_from(fmt, data, pos)[0])
                pos += sz
            elif t in "fdilb":
                _, _, clen = struct.unpack_from("<III", data, pos)
                props.append(None)
                pos += 12 + clen
            else:
                break
        children = []
        while pos < end_off:
            cname, cprops, cchildren, pos = walk(pos)
            if cname is None:
                break
            children.append((cname, cprops, cchildren))
        return name, props, children, end_off

    def find_local_stop(node):
        n, p, ch = node
        if n == "P" and p and isinstance(p[0], bytes) and p[0].split(b"\x00")[0] == b"LocalStop":
            for x in reversed(p):
                if isinstance(x, int) and x > 1000:
                    return x
        for c in ch:
            v = find_local_stop(c)
            if v:
                return v
        return None

    pos = 27
    stacks = []
    while pos < len(data) - (8 if big else 4):
        name, _, children, pos = walk(pos)
        if name is None:
            break
        if name != "Objects":
            continue
        for cname, cprops, cchildren in children:
            if cname != "AnimationStack":
                continue
            raw = next((p for p in cprops if isinstance(p, bytes) and p), None)
            if not raw:
                continue
            stop = None
            for g in cchildren:
                stop = find_local_stop(g)
                if stop:
                    break
            stacks.append((raw, stop))
        break
    return stacks


# ─── Клипы: восстановление полных имён тейков ──────────────────────────────
# Импортёр Blender называет actions "<объект>|<тейк>" и усекает до 63 байт;
# коллизии ID-имён: первый конфликтующий получает голое основание в 59
# символов, последующие — ".001", ".002"… (общий счётчик на 59-базу).
# Для тейков, у которых AnimLayer != AnimStack (здесь — только короткие
# имена ≤46 символов), в имя попадает ещё "|<layer>" (слева от среза).
# Порядок создания actions = порядок AnimStack в файле. Модель проверяется
# по длительностям: LocalStop KTime -> кадры против action.frame_range.
def predict_action_names(stacks_clean, obj_prefix, actual_names):
    seen = set()
    ns = {}
    out = []
    for s in stacks_clean:
        b = (obj_prefix + "|" + s)[:63]
        if b not in actual_names and len(s) <= 46:
            b3 = (obj_prefix + "|" + s + "|" + s + "_BaseLayer")[:63]
            if b3 in actual_names:
                b = b3
        if b not in seen:
            seen.add(b)
            out.append(b)
        else:
            b59 = b[:59]
            n = ns.get(b59, 0)
            ns[b59] = n + 1
            out.append(b59 if n == 0 else f"{b59}.{n:03d}")
    return out


def clip_name_of(take):
    s = take
    for pre in TAKE_PREFIX_STRIP:
        if s.startswith(pre):
            s = s[len(pre):]
            break
    s = re.sub(r"[^0-9A-Za-z_]+", "_", s).strip("_")
    return s[:80] or "clip"


stacks_meta = fbx_stacks(src)
stacks_clean = [r.split(b"\x00")[0].decode("utf-8", "replace") for r, _ in stacks_meta]
arm_prefixes = {a.name.split("|", 1)[0] for a in bpy.data.actions if "|" in a.name}
arm_prefix = next(iter(arm_prefixes)) if len(arm_prefixes) == 1 else None

renames = {}  # имя action в Blender -> новое имя клипа
KTIME = 46186158000.0
if bpy.data.actions and arm_prefix and stacks_meta:
    act_by_name = {a.name: a for a in bpy.data.actions}
    expected = predict_action_names(stacks_clean, arm_prefix, set(act_by_name))
    fps = bpy.context.scene.render.fps
    fails = []
    used = set()
    mapping = []  # (action, clip_name)
    for exp_name, clean, stop in zip(expected, stacks_clean, [s[1] for s in stacks_meta]):
        act = act_by_name.get(exp_name)
        if act is None:
            fails.append(("missing", exp_name, clean))
            continue
        dur_a = act.frame_range[1] - act.frame_range[0]
        dur_s = round((stop or 0) / KTIME * fps) if stop else None
        if dur_s is not None and abs(dur_a - dur_s) > 1:
            fails.append(("dur", exp_name, clean, dur_a, dur_s))
            continue
        new = clip_name_of(clean)
        n = 2
        while new in used:
            new = f"{clip_name_of(clean)}_{n}"
            n += 1
        used.add(new)
        mapping.append((act, new))
    if fails:
        print("SURV2GLB|MAPPING_FAIL %d/%d" % (len(fails), len(stacks_meta)))
        print("SURV2GLB|FAILS " + json.dumps(fails[:10], ensure_ascii=False))
    else:
        renames = {act.name: new for act, new in mapping}
        print("SURV2GLB|MAPPING_OK actions=%d stacks=%d" % (len(renames), len(stacks_meta)))
else:
    print("SURV2GLB|stacks total=%d actions=%d (имена не восстанавливаем)"
          % (len(stacks_meta), len(bpy.data.actions)))

# Переименовываем actions в имена клипов ДО экспорта: glTF-экспортёр в
# режиме ACTIONS называет анимации по именам actions. list() — переименование
# во время обхода коллекции может пропускать элементы (пересортировка).
for act in list(bpy.data.actions):
    if act.name in renames:
        act.name = renames[act.name]

# ─── Арматуры: каноническое имя ────────────────────────────────────────────
armatures = [o for o in bpy.data.objects if o.type == "ARMATURE"]
for i, arm in enumerate(armatures):
    arm.name = CANONICAL_ARMATURE if i == 0 else f"{CANONICAL_ARMATURE}.{i:03d}"
    arm.data.name = arm.name

# ─── Actions -> NLA (после переименования, чтобы треки сразу получили имена клипов) ──
if armatures:
    arm = armatures[0]
    ad = arm.animation_data or arm.animation_data_create()
    linked = set()
    if ad.action:
        linked.add(ad.action)
    for tr in ad.nla_tracks:
        for st in tr.strips:
            if st.action:
                linked.add(st.action)
    for act in bpy.data.actions:
        if act in linked:
            continue
        tr = ad.nla_tracks.new()
        tr.name = act.name
        tr.strips.new(act.name, max(0, int(act.frame_range[0])), act)

# ─── Меши: имя данных = имя объекта, LOD-кластеры по AABB ──────────────────
dg = bpy.context.evaluated_depsgraph_get()

def world_aabb(o):
    ev = o.evaluated_get(dg)
    lo = [1e18] * 3
    hi = [-1e18] * 3
    for c in ev.bound_box:
        w = ev.matrix_world @ mathutils.Vector(c)
        for i in range(3):
            lo[i] = min(lo[i], w[i])
            hi[i] = max(hi[i], w[i])
    return lo, hi

meshes = [o for o in bpy.data.objects if o.type == "MESH"]
clusters = []  # (lo, hi, [objects])
for o in sorted(meshes, key=lambda x: x.name):
    lo, hi = world_aabb(o)
    placed = False
    for clo, chi, members in clusters:
        similar = all(abs(hi[i] - lo[i] - (chi[i] - clo[i])) < 0.2 * max(0.01, chi[i] - clo[i]) for i in range(3))
        center_o = [(lo[i] + hi[i]) / 2 for i in range(3)]
        center_c = [(clo[i] + chi[i]) / 2 for i in range(3)]
        near = all(abs(center_o[i] - center_c[i]) < 0.2 * max(0.01, chi[i] - clo[i]) for i in range(3))
        if similar and near:
            members.append(o)
            placed = True
            break
    if not placed:
        clusters.append((lo, hi, [o]))

for ci, (clo, chi, members) in enumerate(clusters):
    members.sort(key=lambda x: -len(x.data.polygons))  # LOD0 = максимум полигонов
    for li, o in enumerate(members):
        if o.data.users > 1:
            o.data = o.data.copy()
        base = stem if len(clusters) == 1 else f"{stem}_c{ci}"
        new = f"{base}_LOD{li}" if len(members) > 1 else base
        o.name = new
        o.data.name = new

# ─── Картинки из FBX вырезаем (пути в Unity-проект, GE материалы = .gmat) ──
for img in list(bpy.data.images):
    bpy.data.images.remove(img)

# ─── Sanity-check масштаба по суммарному AABB ──────────────────────────────
lo = [1e18] * 3
hi = [-1e18] * 3
for o in meshes:
    olo, ohi = world_aabb(o)
    for i in range(3):
        lo[i] = min(lo[i], olo[i])
        hi[i] = max(hi[i], ohi[i])

dims = [round(hi[i] - lo[i], 3) for i in range(3)]
height = max(dims)
if not (0.05 <= height <= 50.0):
    factor = 0.01 if height > 50.0 else 100.0
    print(f"SURV2GLB|WARN max_dim={height} вне диапазона — применяю scale x{factor}")
    roots = [o for o in bpy.data.objects if o.parent is None]
    for r in roots:
        r.scale = tuple(s * factor for s in r.scale)
    bpy.ops.object.select_all(action="SELECT")
    bpy.ops.object.transform_apply(location=False, rotation=False, scale=True)
    lo = [1e18] * 3
    hi = [-1e18] * 3
    for o in meshes:
        olo, ohi = world_aabb(o)
        for i in range(3):
            lo[i] = min(lo[i], olo[i])
            hi[i] = max(hi[i], ohi[i])
    dims = [round(hi[i] - lo[i], 3) for i in range(3)]

# ─── Отчёт ─────────────────────────────────────────────────────────────────
report = {
    "src": os.path.basename(src),
    "fps": bpy.context.scene.render.fps,
    "dims": dims,
    "objects": [
        {
            "name": o.name,
            "type": o.type,
            "verts": len(o.data.vertices) if o.type == "MESH" else None,
        }
        for o in bpy.data.objects
    ],
    "armatures": [{"name": a.name, "bones": len(a.data.bones)} for a in armatures],
    "clips": sorted(renames.values()),
}
print("SURV2GLB|" + json.dumps(report, ensure_ascii=False))

# ─── Экспорт GLB (флаги паритетные blend.rs::export_script) ────────────────
kw = {"filepath": dst, "export_format": "GLB"}
props = set(bpy.ops.export_scene.gltf.get_rna_type().properties.keys())
if "export_apply" in props:
    kw["export_apply"] = True
if "export_selected_objects" in props:
    kw["export_selected_objects"] = False
if "export_materials" in props:
    kw["export_materials"] = "EXPORT"
if "export_image_format" in props:
    eitems = bpy.ops.export_scene.gltf.get_rna_type().properties["export_image_format"].enum_items
    kw["export_image_format"] = "PNG" if "PNG" in eitems.keys() else "AUTO"
if "export_yup" in props:
    kw["export_yup"] = True
if "export_cameras" in props:
    kw["export_cameras"] = False
if "export_lights" in props:
    kw["export_lights"] = False
if "export_animations" in props:
    kw["export_animations"] = True
if "export_skins" in props:
    kw["export_skins"] = True
if "export_animation_mode" in props:
    kw["export_animation_mode"] = "ACTIONS"
if "export_sampling" in props:
    kw["export_sampling"] = True
if "export_sampling_interpolation_function" in props:
    kw["export_sampling_interpolation_function"] = "LINEAR"
if "export_rest_position_armature" in props:
    kw["export_rest_position_armature"] = True
bpy.ops.export_scene.gltf(**kw)
print("SURV2GLB|OK", dst)
