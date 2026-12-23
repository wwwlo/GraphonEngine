"""Independent float64 placement and toroidal retention checks for Ambient Cube Hybrid.

Usage:
 python scripts/ambient_hybrid_oracle.py probes.bin exact-arena.bin terrain-object-triangles.bin --camera X Y Z
 Optional --after PATH --after-camera X Y Z compares overlapping saturated world probes.
 Inputs are GPU table/arena readbacks and the independently exported original triangles.
"""
import argparse
import json
from pathlib import Path
import numpy as np

PROBE = np.dtype([("tag", "<i4", (4,)), ("flags", "<u4", (4,)),
                  ("candidates", "<u4", (8,)), ("faces", "<f4", (6, 4))])
TRIANGLE = np.dtype([("owner", "<u8"), ("vertices", "<f4", (3, 3))])
OFFSETS = np.array([[0, 0, 0], [0, 1, 0], [0, -1, 0], [1, 0, 0],
                    [-1, 0, 0], [0, 0, 1], [0, 0, -1]], dtype=np.float64) * 0.375


def read_table(path):
    raw = path.read_bytes()
    header = np.frombuffer(raw[:16], "<u4")
    probes = np.frombuffer(raw[16:], PROBE)
    assert len(probes) == 1536 and PROBE.itemsize == 160
    return header, probes


def states(header, probes, camera):
    tags = probes["tag"][:, :3].astype(np.int64)
    level = np.arange(len(probes)) // 512
    step = (1 << level).astype(np.float64)
    low = np.floor(np.asarray(camera)[None, :] / step[:, None]).astype(np.int64) - 4
    active = np.all((tags >= low) & (tags < low + 8), axis=1)
    active &= probes["tag"][:, 3].view("<u4") == header[0]
    active &= header[0] != 0
    usable = active & (probes["flags"][:, 2] == 0) & (probes["flags"][:, 3] > 0)
    offset = ((probes["flags"][:, 0] >> 8) & 7).astype(np.int64)
    assert np.all(offset[usable] < len(OFFSETS)), "Invalid placement offset"
    centers = (tags.astype(np.float64) + 0.5 + OFFSETS[np.minimum(offset, 6)]) * step[:, None]
    return tags, active, usable, offset, centers


def point_triangle_distance(p, tri):
    a, b, c = tri[:, 0], tri[:, 1], tri[:, 2]
    u, v, w = b - a, c - a, p - a
    normal = np.cross(u, v)
    n2 = np.einsum("ij,ij->i", normal, normal)
    signed = np.einsum("ij,ij->i", w, normal) / np.maximum(n2, 1e-300)
    plane = w - signed[:, None] * normal
    uu = np.einsum("ij,ij->i", u, u)
    vv = np.einsum("ij,ij->i", v, v)
    uv = np.einsum("ij,ij->i", u, v)
    pu = np.einsum("ij,ij->i", plane, u)
    pv = np.einsum("ij,ij->i", plane, v)
    det = uu * vv - uv * uv
    with np.errstate(divide="ignore", invalid="ignore"):
        s = (pu * vv - pv * uv) / det
        t = (pv * uu - pu * uv) / det
    inside = (n2 > 1e-25) & (s >= 0) & (t >= 0) & (s + t <= 1)
    d2 = np.where(inside, signed * signed * n2, np.inf)
    for x, y in ((a, b), (b, c), (c, a)):
        edge = y - x
        diff = p - x
        h = np.clip(np.einsum("ij,ij->i", diff, edge) /
                    np.maximum(np.einsum("ij,ij->i", edge, edge), 1e-300), 0, 1)
        sep = diff - h[:, None] * edge
        d2 = np.minimum(d2, np.einsum("ij,ij->i", sep, sep))
    return np.sqrt(np.min(d2, initial=np.inf))


class Geometry:
    def __init__(self, arena, triangles):
        data = np.fromfile(arena, "<f4").astype(np.float64).reshape(-1, 4)
        ns, nb = map(int, data[0, :2])
        self.spheres = data[1:1 + ns]
        boxes = data[1 + ns:1 + ns + nb * 4].reshape(-1, 4, 4)
        self.boxes = boxes[boxes[:, 0, 3] != -1].transpose(0, 2, 1)
        self.tri = np.fromfile(triangles, TRIANGLE)["vertices"].astype(np.float64)
        self.lo, self.hi = self.tri.min(axis=1), self.tri.max(axis=1)
        self.origin = self.tri[:, 0]
        self.u = self.tri[:, 1] - self.origin
        self.v = self.tri[:, 2] - self.origin

    def checks(self, p, radius):
        sep = np.linalg.norm(self.spheres[:, :3] - p, axis=1) - self.spheres[:, 3]
        sphere_clearance = np.min(sep, initial=np.inf)
        local = self.boxes[:, :3, :3] @ p + self.boxes[:, :3, 3]
        inside_box = bool(np.any(np.all(abs(local) <= 0.5, axis=1)))
        # The same enclosing world cube is used only as a conservative margin diagnostic.
        ext = np.abs(self.boxes[:, :3, :3]).sum(axis=2) * radius
        box_margin = bool(np.any(np.all(abs(local) <= 0.5 + ext, axis=1)))
        close = np.all((p + radius >= self.lo) & (p - radius <= self.hi), axis=1)
        near = point_triangle_distance(p, self.tri[close])
        # Exact ray-column projection against the original triangles, no SDF/tile BVH.
        column = np.all((p[[0, 2]] >= self.lo[:, [0, 2]]) &
                        (p[[0, 2]] <= self.hi[:, [0, 2]]), axis=1)
        a, u, v = self.origin[column], self.u[column], self.v[column]
        d = p - a
        den = u[:, 0] * v[:, 2] - v[:, 0] * u[:, 2]
        with np.errstate(divide="ignore", invalid="ignore"):
            s = (d[:, 0] * v[:, 2] - v[:, 0] * d[:, 2]) / den
            t = (u[:, 0] * d[:, 2] - d[:, 0] * u[:, 2]) / den
        inside = (abs(den) > 1e-14) & (s >= -1e-9) & (t >= -1e-9) & (s + t <= 1+1e-9)
        h = a[:, 1] + s * u[:, 1] + t * v[:, 1]
        top = np.max(h[inside], initial=-np.inf)
        return sphere_clearance, inside_box, box_margin, near, p[1] - top


def overlap(before_header, before, before_camera, after_header, after, after_camera):
    a, active_a, usable_a, _, _ = states(before_header, before, before_camera)
    b, active_b, usable_b, _, _ = states(after_header, after, after_camera)
    common = active_a & active_b & np.all(a == b, axis=1)
    saturated = common & usable_a & (before["flags"][:, 3] >= 4)
    mismatch = np.any(before.view(np.uint8).reshape(-1, 160) != after.view(np.uint8).reshape(-1, 160), axis=1)
    return dict(common_current=int(common.sum()), saturated_before=int(saturated.sum()),
                saturated_after=int((saturated & usable_b).sum()), saturated_changed=int((saturated & mismatch).sum()))


def sphere_visible_upper_bound(header, probes, camera, scene, depth_path, inverse):
    # Ignore all receiver-normal, OBB and terrain restrictions. A sphere-blocked link
    # cannot be accepted by the actual conservative lookup (an upper bound on coverage).
    width, height = map(int, depth_path.with_suffix(".meta").read_text().split()[:2])
    depth = np.fromfile(depth_path, "<f4").reshape(height, width)
    w, h = int(header[3] & 65535), int(header[3] >> 16)
    assert w > 0 and h > 0
    px = (2 * np.arange(w) + 1) * width // (2*w)
    py = (2 * np.arange(h) + 1) * height // (2*h)
    z = depth[np.ix_(py, px)]
    xx, yy = np.meshgrid((px + .5)*2/width - 1, 1 - (py+.5)*2/height)
    clip = np.stack((xx, yy, z, np.ones_like(z)), axis=-1).reshape(-1,4)
    point = clip @ np.asarray(inverse).reshape(4,4)
    with np.errstate(divide="ignore", invalid="ignore"):
        world = point[:, :3] / point[:, 3:4]
    eye = np.asarray(camera)
    near = header[2:3].view("<f4")[0]
    receiver = (z.ravel()<1) & np.all(np.isfinite(world), axis=1)
    receiver &= np.linalg.norm(world-eye, axis=1)>near
    _, _, usable, _, origins = states(header, probes, camera)
    possible = np.zeros(len(world), dtype=bool)
    total_links, blocked_links = 0, 0
    for level in range(3):
        step=1<<level
        lo=np.floor(eye/step)-4
        q=world/step-.5
        margin=np.minimum(q-lo, lo+7-q).min(axis=1)
        valid=receiver & (margin>0)
        indices=np.flatnonzero(valid)
        c=np.floor(q[valid]).astype(np.int64)
        f=q[valid]-c
        for corner in range(8):
            corner=np.array([corner&1,(corner>>1)&1,(corner>>2)&1])
            cell=c+corner
            local=cell&7
            slot=level*512+local[:,0]+8*local[:,1]+64*local[:,2]
            wgt=np.prod(np.where(corner,f,1-f),axis=1)
            mask=usable[slot] & (wgt>1e-5) & np.all(probes["tag"][slot,:3]==cell,axis=1)
            for s in np.unique(slot[mask]):
                sel=indices[mask & (slot==s)]
                p=origins[s]
                delta=world[sel]-p
                length=np.linalg.norm(delta,axis=1)
                # Every segment from the relocated donor is within lattice origin +/- 1.375 step.
                center=(probes["tag"][s,:3]+.5)*step
                sph=scene.spheres[np.all(np.abs(scene.spheres[:,:3]-center)<=
                                  step*1.375+scene.spheres[:,3:4]+.001,axis=1)]
                if len(sph)==0:
                    possible[sel]=True
                    total_links+=len(sel)
                    continue
                oc=sph[:,:3]-p
                far=np.maximum(0,1-.0001/np.maximum(length,1e-20))
                t=np.clip((delta@oc.T)/np.maximum(length[:,None]**2,1e-30),0,far[:,None])
                diff=oc[None,:,:]-t[:,:,None]*delta[:,None,:]
                hit=np.any(np.sum(diff**2,axis=2)<=sph[:,3][None,:]**2,axis=1)
                total_links+=len(sel)
                blocked_links+=int(hit.sum())
                possible[sel[~hit]]=True
    return dict(far_receivers=int(receiver.sum()), candidate_links=total_links,
                sphere_blocked_links=blocked_links, possible_visible_receivers=int(possible.sum()))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("probes", type=Path)
    parser.add_argument("arena", type=Path)
    parser.add_argument("triangles", type=Path)
    parser.add_argument("--camera", type=float, nargs=3, required=True)
    parser.add_argument("--radius", type=float, default=0.011)
    parser.add_argument("--after", type=Path)
    parser.add_argument("--after-camera", type=float, nargs=3)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--depth", type=Path)
    parser.add_argument("--inverse", type=float, nargs=16)
    args = parser.parse_args()
    header, probes = read_table(args.probes)
    tags, active, usable, offsets, points = states(header, probes, args.camera)
    scene = Geometry(args.arena, args.triangles)
    errors, warnings = [], []
    minima = {"sphere": float("inf"), "triangle": float("inf"), "above_top": float("inf")}
    for i in np.flatnonzero(usable):
        p = points[i]
        sph, inside, margin, near, above = scene.checks(p, args.radius)
        minima["sphere"] = min(minima["sphere"], sph)
        minima["triangle"] = min(minima["triangle"], near)
        minima["above_top"] = min(minima["above_top"], above)
        if sph < -1e-5 or inside or near < args.radius - 1e-5 or above < -1e-5:
            errors.append(dict(slot=int(i), point=p.tolist(), sphere=float(sph),
                               inside_box=inside, near=float(near), above=float(above)))
        elif sph < args.radius - 1e-5 or margin:
            warnings.append(int(i))
    result = dict(generation=int(header[0]), current=int(active.sum()), usable=int(usable.sum()),
                  relocated=int((usable & (offsets > 0)).sum()),
                  saturated=int((usable & (probes["flags"][:, 3] >= 4)).sum()),
                  triangles=len(scene.tri), spheres=len(scene.spheres), boxes=len(scene.boxes),
                  clearance_min_m={k: float(v) if np.isfinite(v) else None for k, v in minima.items()},
                  errors=errors, clearance_margin_diagnostic=warnings)
    if args.after:
        assert args.after_camera is not None
        after_header, after = read_table(args.after)
        result["overlap"] = overlap(header, probes, args.camera, after_header, after, args.after_camera)
    if args.depth:
        assert args.inverse is not None
        result["sphere_visibility_upper_bound"] = sphere_visible_upper_bound(header, probes, args.camera, scene, args.depth, args.inverse)
    encoded = json.dumps(result, indent=2)
    print(encoded)
    if args.output:
        args.output.write_text(encoded, encoding="utf-8")
    raise SystemExit(bool(errors or result.get("overlap", {}).get("saturated_changed", 0)))


if __name__ == "__main__":
    main()
