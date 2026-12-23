"""Independent float64 oracle for hybrid_trace_bench raw GPU captures (requires NumPy).

Usage: python scripts/hybrid_trace_oracle.py target/hybrid-trace/scene-terrain-v2 warm
For the moving_edit phase, pass --geometry DIR/edit-source.
The oracle enumerates original terrain triangles and retained analytic proxies, not
the cooked micro-BVH or clipmap. This is a parity test, not a textured material oracle.
"""
import argparse
import csv
import json
from pathlib import Path

import numpy as np


TRIANGLE = np.dtype([("owner", "<u8"), ("vertices", "<f4", (3, 3))])
HIT = np.dtype([
    ("position_t", "<f4", (4,)), ("normal", "<f4", (4,)),
    ("ids", "<u4", (4,)), ("material", "<f4", (12,)),
])
NO_FACE = 0xFFFFFFFF


def read_materials(path):
    materials = {}
    with path.open(newline="", encoding="utf-8") as file:
        for row in csv.DictReader(file):
            rgb = np.array([row[k] for k in ("albedo_r", "albedo_g", "albedo_b")],
                           dtype=np.float32)
            mat = np.array([*rgb, float(row["metal"]),
                            *(rgb * np.float32(row["emissive"])), float(row["transmission"]),
                            float(row["roughness"]), float(row["ior"]), 0, 0],
                           dtype=np.float32)
            materials[int(row["object_id"])] = mat
    return materials


class Geometry:
    def __init__(self, path):
        original = np.fromfile(path / "terrain-object-triangles.bin", TRIANGLE)
        triangles = original["vertices"].astype(np.float64)
        self.owners = original["owner"]
        self.a = triangles[:, 0]
        self.e1 = triangles[:, 1] - self.a
        self.e2 = triangles[:, 2] - self.a
        self.normals = np.cross(self.e1, self.e2)
        self.normals /= np.maximum(1e-300, np.linalg.norm(self.normals, axis=1)[:, None])
        self.arena = np.fromfile(path / "exact-arena.bin", "<f4").reshape(-1, 4)
        self.ids = np.fromfile(path / "objects.bin", "<u8")
        self.ns, nb, _, self.mat_base = map(int, self.arena[0])
        assert len(self.ids) >= self.ns + nb
        self.spheres = self.arena[1:1 + self.ns].astype(np.float64)
        boxes = self.arena[1 + self.ns:1 + self.ns + 4 * nb].reshape(nb, 4, 4)
        analytic = np.flatnonzero(boxes[:, 0, 3] != -1)
        self.box_ids = self.ns + analytic
        self.boxes = boxes[analytic].transpose(0, 2, 1).astype(np.float64)
        self.materials = read_materials(path / "geometry.csv")

    def sphere_hits(self, o, d, lo, hi):
        oc = o - self.spheres[:, :3]
        qa = d @ d
        qb = np.einsum("ij,j->i", oc, d)
        disc = qb * qb - qa * (np.einsum("ij,ij->i", oc, oc) - self.spheres[:, 3] ** 2)
        sq = np.sqrt(np.maximum(disc, 0))
        enter, exit = (-qb - sq) / qa, (-qb + sq) / qa
        t = np.where(enter > lo, enter, exit)
        return np.where((disc >= 0) & (t > lo) & (t <= hi), t, np.inf)

    def box_hits(self, o, d, lo, hi):
        origin = self.boxes[:, :3, :3] @ o + self.boxes[:, :3, 3]
        direction = self.boxes[:, :3, :3] @ d
        with np.errstate(divide="ignore", invalid="ignore"):
            a = (-0.5 - origin) / direction
            b = (0.5 - origin) / direction
        enter = np.where(direction == 0, -np.inf, np.minimum(a, b)).max(axis=1)
        exit = np.where(direction == 0, np.inf, np.maximum(a, b)).min(axis=1)
        t = np.where(enter > lo, enter, exit)
        invalid = np.any((direction == 0) & (abs(origin) > 0.5), axis=1)
        return np.where((exit >= enter) & (t > lo) & (t <= hi) & ~invalid, t, np.inf)

    def triangle_hits(self, o, d, lo, hi):
        # Independent Moller-Trumbore, not the shader's ray-space edge test.
        pv = np.cross(d, self.e2)
        det = np.einsum("ij,ij->i", self.e1, pv)
        tv = o - self.a
        with np.errstate(divide="ignore", invalid="ignore"):
            u = np.einsum("ij,ij->i", tv, pv) / det
            q = np.cross(tv, self.e1)
            v = np.einsum("ij,j->i", q, d) / det
            t = np.einsum("ij,ij->i", self.e2, q) / det
        inside = (u >= -1e-10) & (v >= -1e-10) & (u + v <= 1 + 1e-10)
        return np.where((abs(det) > 1e-14) & inside & (t > lo) & (t <= hi), t, np.inf)

    def reference(self, ray):
        o, lo, d, hi = ray[:3], ray[3], ray[4:7], ray[7]
        st, bt, tt = self.sphere_hits(o, d, lo, hi), self.box_hits(o, d, lo, hi), self.triangle_hits(o, d, lo, hi)
        best = min(np.min(st, initial=np.inf), np.min(bt, initial=np.inf), np.min(tt, initial=np.inf))
        return best, st, bt, tt

    def check_material(self, hit, primitive, owner):
        base = self.mat_base + 3 * primitive
        packed = self.arena[base:base + 3].reshape(-1)
        return (np.array_equal(hit["material"].view(np.uint32), packed.view(np.uint32))
                and owner in self.materials
                and np.allclose(hit["material"], self.materials[owner], rtol=2e-6, atol=1e-7))

    def candidate_normals(self, hit, point, owner, primitive, best, st, bt, tt, tolerance):
        # At coincident/edge intersections accept any same-owner reference normal
        # within the measured float32 tolerance; synthetic GPU tests assert tie policy.
        if hit["ids"][3] != NO_FACE:
            matches = (abs(tt - best) <= tolerance) & (self.owners == owner)
            return self.normals[matches]
        if primitive < self.ns:
            if abs(st[primitive] - best) > tolerance:
                return np.empty((0, 3))
            return (point - self.spheres[primitive, :3])[None, :]
        matches = np.flatnonzero(self.box_ids == primitive)
        if len(matches) != 1 or abs(bt[matches[0]] - best) > tolerance:
            return np.empty((0, 3))
        b = self.boxes[matches[0]]
        local = b[:3, :3] @ point + b[:3, 3]
        axis = np.argmax(abs(local))
        return (np.sign(local[axis]) * b[axis, :3])[None, :]


def stratified_indices(hits, spheres, limit):
    rng = np.random.default_rng(20261223)
    good = hits["position_t"][:, 3] >= 0
    primitive, face = hits["ids"][:, 0], hits["ids"][:, 3]
    for mask in (~good, good & (primitive < spheres),
                 good & (primitive >= spheres) & (face == NO_FACE),
                 good & (face != NO_FACE)):
        indices = np.flatnonzero(mask)
        yield from rng.choice(indices, min(len(indices), limit // 4), replace=False)


def report(capture, phase, geometry, limit):
    scene = Geometry(geometry)
    rays = np.fromfile(capture / f"{phase}-rays.bin", "<f4").reshape(-1, 8).astype(np.float64)
    exact = np.fromfile(capture / f"{phase}-exact.bin", HIT)
    hybrid = np.fromfile(capture / f"{phase}-hybrid.bin", HIT)
    assert len(exact) == len(hybrid) == len(rays)
    assert HIT.itemsize == 96
    mismatch = np.count_nonzero(np.any(exact.view(np.uint8).reshape(-1, 96) !=
                                        hybrid.view(np.uint8).reshape(-1, 96), axis=1))
    errors, distances, dots = [], [], []
    counts = dict(sampled=0, terrain=0, proxy=0, miss=0)
    for index in stratified_indices(exact, scene.ns, limit):
        index = int(index)
        counts["sampled"] += 1
        ray, hit = rays[index], exact[index]
        best, st, bt, tt = scene.reference(ray)
        t = float(hit["position_t"][3])
        if not np.isfinite(best):
            counts["miss"] += 1
            if t != -1:
                errors.append([index, "not a verified miss", t])
            continue
        if t < 0:
            errors.append([index, "false miss", best])
            continue
        tolerance = max(2e-4, abs(best) * 3e-6)
        delta = abs(t - best)
        distances.append(delta)
        if delta > tolerance:
            errors.append([index, "distance", t, best, delta])
        primitive = int(hit["ids"][0])
        owner = int(hit["ids"][1]) | (int(hit["ids"][2]) << 32)
        if primitive >= len(scene.ids) or owner != int(scene.ids[primitive]):
            errors.append([index, "packed scene object ID", owner, primitive])
            continue
        if not scene.check_material(hit, primitive, owner):
            errors.append([index, "material"])
        point = ray[:3] + ray[4:7] * t
        counts["terrain" if hit["ids"][3] != NO_FACE else "proxy"] += 1
        normals = scene.candidate_normals(hit, point, owner, primitive, best, st, bt, tt, tolerance)
        if len(normals) == 0:
            errors.append([index, "wrong nearest primitive or terrain owner"])
            continue
        normals = normals / np.linalg.norm(normals, axis=1)[:, None]
        normals = np.where((normals @ ray[4:7] > 0)[:, None], -normals, normals)
        dot = float(np.max(normals @ hit["normal"][:3]))
        dots.append(dot)
        if dot < 0.999:
            errors.append([index, "normal", dot])
        if np.max(abs(point - hit["position_t"][:3])) > max(0.0002, 2e-6 * np.max(abs(point))):
            errors.append([index, "position"])
    return dict(rays=len(rays), byte_mismatches=int(mismatch), triangles=len(scene.a),
                spheres=scene.ns, boxes=len(scene.boxes), **counts,
                error_p50_p95_max_m=np.percentile(distances, [50, 95, 100]).tolist() if distances else [],
                normal_dot_min=min(dots) if dots else None, errors=errors)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture", type=Path)
    parser.add_argument("phase")
    parser.add_argument("--geometry", type=Path)
    parser.add_argument("--limit", type=int, default=4096)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    result = report(args.capture, args.phase, args.geometry or args.capture, args.limit)
    text = json.dumps(result, indent=2)
    print(text)
    if args.output:
        args.output.write_text(text, encoding="utf-8")
    raise SystemExit(bool(result["errors"] or result["byte_mismatches"]))


if __name__ == "__main__":
    main()
