"""Report explicit Ambient Cube capture diagnostics. Python stdlib only.

ssrtgi_ycocg_bench writes these files when GRAPHON_GI_BENCH_CUBE_READBACK=1.
Usage: python scripts/ambient_cube_probe_report.py PATH/0215-ac-probes.bin
"""
import argparse
from collections import Counter
import json
from pathlib import Path
import struct

CELL = 160
SIDE = 8
LEVELS = 3
OFFSETS = ((0, 0, 0), (0, 1, 0), (0, -1, 0), (1, 0, 0),
           (-1, 0, 0), (0, 0, 1), (0, 0, -1))
REASONS = {1: "inside_sphere", 2: "inside_obb", 3: "stack_exhausted",
           4: "terrain_or_invalid_tile", 5: "invalid_incident_batch"}


def report(path):
    data = path.read_bytes()
    if len(data) != 16 + LEVELS * SIDE**3 * CELL:
        raise ValueError(f"{path}: not a complete Ambient Cube diagnostic table")
    epoch, phase, _, lattice = struct.unpack_from("<4I", data)
    # A table with no relocated records could be either route. Read the actual
    # diagnostic sidecar rather than trying to infer the variant from probe data.
    route = "not_recorded"
    sidecar = path.with_name(path.name.replace("-ac-probes.bin", "-ac-dispatch.txt"))
    if sidecar != path and sidecar.is_file():
        tokens = sidecar.read_text(encoding="utf-8").split()
        if "hybrid=true" in tokens:
            route = "hybrid"
        elif "hybrid=false" in tokens:
            route = "legacy"
    levels = []
    for level in range(LEVELS):
        flags = Counter()
        blockers = Counter()
        placements = Counter()
        examples = []
        for slot in range(level * SIDE**3, (level + 1) * SIDE**3):
            off = 16 + slot * CELL
            x, y, z, tag, mask, candidates, reason, samples = struct.unpack_from("<3i5I", data, off)
            if tag != epoch or not epoch:
                flags["stale"] += 1
                continue
            if reason:
                flags[REASONS.get(reason, "invalid")] += 1
                if reason in (1, 2):
                    blockers[struct.unpack_from("<I", data, off + 32)[0]] += 1
                continue
            choice = (mask >> 8) & 7
            if choice >= len(OFFSETS):
                flags["invalid_placement"] += 1
                continue
            placements[choice] += 1
            if choice and samples:
                flags["relocated"] += 1
                if len(examples) < 3:
                    cell = (x, y, z)
                    origin = [(c + .5 + .375 * offset) * (1 << level)
                              for c, offset in zip(cell, OFFSETS[choice])]
                    examples.append(dict(slot=slot, cell=cell, choice=choice, origin_m=origin))
            flags["usable"] += int(samples > 0)
            flags["saturated"] += int(samples == 4)
            flags["candidate_overflow"] += int(candidates > 8)
            flags["all_octants_touched"] += int((mask & 255) == 255)
        levels.append(dict(level=level, step_m=2**level, counts=dict(flags),
                           first_blocker_ids=blockers.most_common(5),
                           placement_indices=dict(placements), relocated_examples=examples))
    return dict(capture=str(path), mode=route, epoch=epoch, phase=phase, lattice=[lattice & 65535, lattice >> 16], levels=levels)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("tables", type=Path, nargs="+")
    args = parser.parse_args()
    print(json.dumps([report(p) for p in args.tables], indent=2))
