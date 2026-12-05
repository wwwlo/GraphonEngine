# Domain Repetition

One primitive, infinite instances. Fold space so every cell looks identical to the original, evaluate the shape once. The backbone of columns, grids, fences, city blocks, particle walls.

## Use cases

- Infinite rows/columns of objects (colonnades, fences, bookshelves)
- Polar repetition (gears, petals, mandalas)
- Infinite fields with per-instance variation (cities, forests — with cell-id hashing)

## Core idea

For a lattice of spacing `c`, fold `p` into the base cell **before** evaluating the shape:

```wgsl
let q = p - c * round(p / c);       // q ∈ [-c/2, c/2]³ around every instance
```

The SDF contract survives: distance to the shape at `q` is the distance to the nearest instance (because the nearest instance is exactly the one whose cell you landed in). Mirroring (`abs`) is also exact. Polar repetition is *not* exact — see the caveat.

## Implementation

```wgsl
// Infinite grid of spheres, spacing c:
fn sdGridOfSpheres(p: vec3f, c: vec3f, r: f32) -> f32 {
    let q = p - c * round(p / c);
    return length(q) - r;
}

// Mirror symmetry — sculpt one quadrant, get four:
fn sdMirror4(p: vec3f) -> f32 {
    var q = p;
    q.x = abs(q.x);
    q.z = abs(q.z);
    return someShape(q);
}

// Polar repetition of a wedge around Y, n-fold:
fn polarRepeatY(p: vec3f, n: f32) -> vec3f {
    let sector = 6.2831853 / n;                       // ADJUST: n = instance count
    let a = atan2(p.z, p.x);
    let r = length(p.xz);
    let aF = mod_floor(a + 0.5 * sector, sector) - 0.5 * sector;
    return vec3f(cos(aF) * r, p.y, sin(aF) * r);
}
fn mod_floor(x: f32, y: f32) -> f32 { return x - y * floor(x / y); }   // NOT % — see wgsl-pitfalls
```

Per-instance variation — the cell id is the rounding result:

```wgsl
fn sdCity(p: vec3f) -> f32 {
    let c = vec3f(1.2, 0.0, 1.2);                  // ADJUST: cell size; y=0 → no y repetition
    let id = round(p / c);
    let q  = p - c * id;

    let h = 0.3 + 0.9 * hash31(id);                // ADJUST: height variation per building
    let d = sdBox(q - vec3f(0.0, h * 0.5, 0.0), vec3f(0.35, h * 0.5, 0.35));

    if (hash31(id + 17.0) < 0.4) { return 1e9; }   // skip ~40% of cells entirely (empty lots)
    return d;
}
// hash31 lives in procedural-noise.md
```

## Variants

```wgsl
// Limit infinite repetition to a bounded run (a row of 5 pillars):
let limited = clamp(id.x, -2.0, 2.0);              // ADJUST: ±2 → 5 instances
let q = p - vec3f(c.x * limited, 0.0, 0.0);

// Two-scale repetition (grid of patterns within grid):
let q1 = p - c1 * round(p / c1);
let q2 = q1 - c2 * round(q1 / c2);

// Polar angular-distance fix. Near the axis, polar folding underestimates
// distances (arc ≠ chord). Cheap conservative patch:
fn sdPolarSafe(dPolar: f32, r: f32, sector: f32) -> f32 {
    let arcChord = 2.0 * r * sin(0.5 * sector);    // chord across one sector
    return min(dPolar, arcChord * 0.5 - r);       // bound from the axis side
}
```

⚠️ Polar caveat in full: the folded point `q` is *not* an isometry away from the circle of radius `r`, so the returned distance is only a lower bound where the instance's extent along the arc matters. Options: keep instances thin in the angular direction, use the `sdPolarSafe` patch, or fall back to `t += h * 0.7` in the march loop.

## Performance

- Repetition is the cheapest possible scene complexity: 1 instance cost + ~6 ALU ops for folding. An infinite city costs the same as one building.
- Watch `map()` noise per instance; skipping cells (early `return 1e9`) is the main lever.
- For repetition + smooth blends, remember blended results are bounds — keep `k` small or step-scale down.

## Combine with

- [sdf-3d](sdf-3d.md) — the instance being repeated
- [csg-boolean-operations](csg-boolean-operations.md) — repeated cuts (windows, teeth, perforations)
- [procedural-noise](procedural-noise.md) — `hash31` for per-cell variation
- [ray-marching](ray-marching.md) — loop mechanics these all feed
