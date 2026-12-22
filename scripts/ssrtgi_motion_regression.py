"""Validate terrain-ssrtgi-first captures from the RGB temporal acceptance fixture.

Usage: python scripts/ssrtgi_motion_regression.py target/ssrtgi-motion
The fixture camera path is 32 warmup + 32 samples (motion from frame 49).
Expects little-endian RGBA16F GI and Depth32Float, requires numpy.
"""
import argparse
from pathlib import Path
import numpy as np


def load(directory, frame, name):
    stem = directory / f"{frame:04d}-{name}"
    w, h, fmt = stem.with_suffix(".meta").read_text().split()
    if name == "gi":
        assert fmt == "Rgba16Float"
        return np.fromfile(stem.with_suffix(".bin"), "<f2").reshape(int(h), int(w), 4)
    assert fmt == "Depth32Float"
    return np.fromfile(stem.with_suffix(".bin"), "<f4").reshape(int(h), int(w))


def check(root):
    for profile in ("user", "quarter"):
        before, after = (root / f"{version}-{profile}" for version in ("before", "after"))
        for i in (49, 56, 63):
            old, new = load(before, i, "gi"), load(after, i, "gi")
            assert np.isfinite(new).all() and (new >= 0).all()
            valid = old[..., 3] > 0
            assert np.array_equal(valid, new[..., 3] > 0)
            assert np.all(old[valid, 3] == 1), "baseline must reproduce moving-camera reset"
            assert (new[valid, 3] > 1).mean() > 0.25, "lost reprojection"
        stationary = load(after, 48, "gi")[..., 3]
        # Half storage truncates fractional confidence (tiny real velocity
        # and a few unstable silhouettes remain even at a fixed camera).
        assert (stationary[stationary > 0] >= 31.9).mean() > 0.999
    for case in ("cut", "sun"):
        count = load(root / f"check-{case}", 48, "gi")[..., 3]
        assert np.any(count == 1) and not np.any(count > 1), f"stale history on {case}"
    for i in (49, 63):
        rgb = load(root / "after-user", i, "gi")
        assert np.array_equal(rgb, load(root / "check-nocache", i, "gi"))
        assert np.array_equal(load(root / "check-noacc", i, "gi"), load(root / "before-user", i, "gi"))
    wall = root / "check-wall"
    count = load(wall, 48, "gi")[..., 3]
    height, width = count.shape
    def depths(i):
        d = load(wall, i, "depth")
        y = ((np.arange(height) + 0.5) * d.shape[0] / height).astype(int)
        x = ((np.arange(width) + 0.5) * d.shape[1] / width).astype(int)
        d = d[y[:, None], x]
        return 50.0 / (500.0 - d * 499.9)  # near .1, far 500 in fixture
    z0, z1 = depths(47), depths(48)
    changed = (count > 0) & (np.abs(z0 - z1) > np.maximum(.05, .03 * z1))
    for group in (changed & (z1 > z0), changed & (z1 < z0)):
        assert group.sum() > 500, "wall fixture did not cover/expose the expected receivers"
        assert not np.any(count[group] > 1), "retained GI through displaced wall"
    print("PASS: moving/stationary RGB; cut; lighting; wall reveal/cover; temporal off; world-cascade parity.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("captures", type=Path)
    check(parser.parse_args().captures)
