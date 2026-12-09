/**
 * Canonical conformance scenes.
 *
 * Every scene is built once (by `mesh.js`, the reference mesh builder) and
 * serialised to a scene pack, so all backends consume byte-identical meshes,
 * parameters and kernel inputs. Step parameters are spelled out in full here:
 * no backend default is allowed to leak into a conformance run.
 */
import { buildClothGrid, buildTetMesh, buildCoarseGraph } from "../mesh.js";

const BASE_PARAMS = {
  substeps: 2,
  iterations: 8,
  dt: 1 / 60,
  gravity: 9.81,
  damping: 0.3,
  mu: 30.0,
  ka: 30.0,
  warp_scale: 1.0,
  weft_scale: 1.0,
  wind: [0, 0, 0],
  wind_drag: 0.0,
  wind_lift: 0.0,
  floor_y: 0.0,
  contact_r: 0.012,
  contact_k: 1.8e4,
  sdf_k: 5.0e4,
  friction: 0.35,
  query_radius: 0.036,
  sphere: [0, -10, 0, 0], // xyz, radius (0 => no sphere)
  sphere_vel: [0, 0, 0],
  ee_enabled: 0,
};

/*
 * Scene fields beyond mesh and parameters:
 *   selfContact  the scene's result depends on self-contact (VT and/or EE). Measured, not
 *                assumed: with the VT/EE contact and truncation passes removed from engine.js,
 *                these scenes fail a late check (cloth_capsule: extent 95 mm; cloth_two_layer:
 *                656 vertices through the other layer; jelly_tet: mean strain 0.044), while
 *                cloth_hang, cloth_pin_drag and cloth_sphere still pass. A backend without
 *                self-contact may skip their trajectories (kernel tests still apply).
 *   kernelShift  offset added to every vertex for the gradient kernel test, to put it in contact.
 *   capsules     scripted capsules (see capsulesAtFrame).
 *   pinVel       scripted pin targets (see pinTargetsAtFrame).
 */

/**
 * Merge cloth layers built by `mesh.js` into one mesh. `mesh.js` has no helper for
 * this (demo.js merges layers inline), so the conformance scenes do it here.
 *
 * Vertex-indexed arrays are concatenated with index offsets. The layers stay
 * disconnected in the fine graph, and the two coarse levels are rebuilt on the
 * merged graph with the same `buildCoarseGraph` that `mesh.js` uses. Each layer
 * must have been built with its own `layerId` (stored in `restPos.w`): the
 * solver skips same-layer contact pairs that are close in the rest pose, and
 * never skips pairs from different layers.
 */
export function mergeClothLayers(layers) {
  const cat = (Type, key) => {
    const out = new Type(layers.reduce((n, m) => n + m[key].length, 0));
    let off = 0;
    for (const m of layers) { out.set(m[key], off); off += m[key].length; }
    return out;
  };
  /** Concatenate an index array, adding each layer's vertex offset to the first `comps` of every `stride`. */
  const catIndexed = (key, stride, comps) => {
    const out = cat(Uint32Array, key);
    let off = 0, vOff = 0;
    for (const m of layers) {
      for (let i = 0; i < m[key].length; i += stride) {
        for (let c = 0; c < comps; c++) out[off + i + c] += vOff;
      }
      off += m[key].length;
      vOff += m.positions.length / 4;
    }
    return out;
  };
  const N = layers.reduce((n, m) => n + m.positions.length / 4, 0);
  const csrRowPtr = new Uint32Array(N + 1);
  const csrNeighbors = cat(Uint32Array, "csrNeighbors");
  let vOff = 0, eOff = 0;
  for (const m of layers) {
    const n = m.positions.length / 4;
    for (let i = 0; i < n; i++) csrRowPtr[vOff + i] = eOff + m.csrRowPtr[i];
    for (let e = 0; e < m.csrNeighbors.length; e++) csrNeighbors[eOff + e] += vOff;
    vOff += n; eOff += m.csrNeighbors.length;
  }
  csrRowPtr[N] = eOff;
  const coarse = buildCoarseGraph(N, csrRowPtr, csrNeighbors, 16);
  const superG = buildCoarseGraph(coarse.numClusters, coarse.coarseRowPtr, coarse.coarseNeighbors, 16);
  return {
    positions: cat(Float32Array, "positions"),
    restPos: cat(Float32Array, "restPos"),
    restExclR2: Math.max(...layers.map((m) => m.restExclR2)),
    pinned: cat(Float32Array, "pinned"),
    faces: catIndexed("faces", 4, 3), // the fourth component is a flag, not a vertex
    faceDmInv: cat(Float32Array, "faceDmInv"),
    faceArea: cat(Float32Array, "faceArea"),
    hinges: catIndexed("hinges", 4, 4),
    hingeWeight: cat(Float32Array, "hingeWeight"),
    edges: catIndexed("edges", 2, 2),
    csrRowPtr,
    csrNeighbors,
    clusterId: coarse.clusterId,
    clusterInvSize: coarse.clusterInvSize,
    coarseRowPtr: coarse.coarseRowPtr,
    coarseNeighbors: coarse.coarseNeighbors,
    numSupers: superG.numClusters,
    superId: superG.clusterId,
    superInvSize: superG.clusterInvSize,
    superRowPtr: superG.coarseRowPtr,
    superNeighbors: superG.coarseNeighbors,
  };
}

function tetCube(n, side, center) {
  const pos = [];
  for (let k = 0; k <= n; k++) {
    for (let j = 0; j <= n; j++) {
      for (let i = 0; i <= n; i++) {
        pos.push(
          center[0] + (i / n - 0.5) * side,
          center[1] + (j / n - 0.5) * side,
          center[2] + (k / n - 0.5) * side,
        );
      }
    }
  }
  const id = (i, j, k) => (k * (n + 1) + j) * (n + 1) + i;
  const tets = [];
  for (let k = 0; k < n; k++) {
    for (let j = 0; j < n; j++) {
      for (let i = 0; i < n; i++) {
        const c = [
          id(i, j, k), id(i + 1, j, k), id(i + 1, j + 1, k), id(i, j + 1, k),
          id(i, j, k + 1), id(i + 1, j, k + 1), id(i + 1, j + 1, k + 1), id(i, j + 1, k + 1),
        ];
        // Kuhn split: six tets around the 0-6 diagonal, conforming across cells.
        for (const [a, b] of [[1, 2], [2, 3], [3, 7], [7, 4], [4, 5], [5, 1]]) {
          tets.push(c[0], c[a], c[b], c[6]);
        }
      }
    }
  }
  return { pos: new Float32Array(pos), tets: new Uint32Array(tets) };
}

export const SCENES = [
  {
    id: "cloth_hang",
    about: "25x25 sheet pinned along its top edge, gravity plus cross wind. No colliders.",
    frames: 30,
    checkpoints: [1, 10, 30],
    build: () => {
      const top = 1.2;
      return buildClothGrid(25, 25, 0.8, 0.8, {
        origin: [0, top, 0],
        plane: "xy",
        pinMask: (x, y) => y > top - 1e-5,
      });
    },
    params: { ...BASE_PARAMS, wind: [1.5, 0.0, -3.0], wind_drag: 0.24, wind_lift: 0.12 },
  },
  {
    id: "cloth_sphere",
    about: "25x25 sheet dropped flat onto a sphere and the floor. Analytic SDF contact plus VT/EE self-contact.",
    frames: 45,
    checkpoints: [1, 15, 30, 45],
    build: () => buildClothGrid(25, 25, 0.8, 0.8, { origin: [0, 0.55, 0], plane: "xz" }),
    params: { ...BASE_PARAMS, sphere: [0, 0.3, 0, 0.18], ee_enabled: 1 },
    // The gradient kernel runs with the sheet pushed 8 mm into the top of the sphere.
    kernelShift: [0, -0.078, 0],
  },
  {
    id: "jelly_tet",
    about: "4x4x4-cell Neo-Hookean cube (384 tets) dropped onto the floor.",
    frames: 40,
    selfContact: true, // the cube's surface touches itself when it squashes (VT contact)
    checkpoints: [1, 20, 40],
    build: () => {
      const { pos, tets } = tetCube(4, 0.24, [0, 0.34, 0]);
      return buildTetMesh(pos, tets, { youngModulus: 5000.0, poisson: 0.36 });
    },
    params: { ...BASE_PARAMS },
  },
  {
    id: "cloth_capsule",
    about: "23x23 sheet dropped flat onto a horizontal capsule that moves sideways at 0.2 m/s.",
    frames: 40,
    selfContact: true,
    checkpoints: [1, 20, 40],
    build: () => buildClothGrid(23, 23, 0.7, 0.7, { origin: [0, 0.5, 0], plane: "xz" }),
    params: { ...BASE_PARAMS, ee_enabled: 1 },
    // Endpoints at the start of frame 1; during frame f they are a + vel * (f - 1) * dt.
    capsules: [{ a: [-0.22, 0.36, -0.06], b: [0.22, 0.36, -0.06], radius: 0.07, vel: [0, 0, 0.2] }],
    // The gradient kernel runs with the sheet pushed 5 mm into the top of the capsule.
    kernelShift: [0, -0.075, 0],
  },
  {
    id: "cloth_pin_drag",
    about: "21x21 hanging sheet whose pinned top edge is dragged through pin targets at 0.5 m/s.",
    frames: 30,
    checkpoints: [1, 15, 30],
    build: () => {
      const top = 1.1;
      return buildClothGrid(21, 21, 0.7, 0.7, {
        origin: [0, top, 0],
        plane: "xy",
        pinMask: (x, y) => y > top - 1e-5,
      });
    },
    params: { ...BASE_PARAMS },
    // During frame f the target of every pinned vertex is rest + pinVel * f * dt.
    pinVel: [0.3, 0, 0.4],
  },
  {
    id: "cloth_two_layer",
    about: "Two stacked 19x19 sheets (separate layers, 3 cm apart) dropped onto a sphere and the floor.",
    frames: 40,
    selfContact: true,
    checkpoints: [1, 20, 40],
    build: () => mergeClothLayers([
      buildClothGrid(19, 19, 0.6, 0.6, { origin: [0, 0.5, 0], plane: "xz", layerId: 0 }),
      buildClothGrid(19, 19, 0.6, 0.6, { origin: [0.012, 0.53, 0.009], plane: "xz", layerId: 1 }),
    ]),
    params: { ...BASE_PARAMS, sphere: [0, 0.28, 0, 0.16], ee_enabled: 1 },
  },
];

/**
 * Deterministic synthetic inputs for the kernel-level tests.
 *
 * Two forward-pass input sets, because one cannot cover both regimes of the network:
 *
 *   k   "saturated": last_update is 20x the current step scale, so the soft-clipped
 *       input features sit near their limit, a third of the output directions are
 *       saturated tanh, and the log-scale controller is pinned at its +1 limit.
 *   k2  "small": last_grad and last_update are 5% of the gradient RMS and of the
 *       step scale. Hidden activations are small, so the LayerNorm variances are
 *       small and the output directions and the log-scale controller are in their
 *       linear range. This is the set that is sensitive to LayerNorm's epsilon.
 */
export function kernelInputs(mesh, scene = {}) {
  const N = mesh.positions.length / 4;
  const gradIn = new Float32Array(N * 4);
  const lastGrad = new Float32Array(N * 4);
  const lastUpdate = new Float32Array(N * 4);
  const grad2 = new Float32Array(N * 4);
  const lastGrad2 = new Float32Array(N * 4);
  const lastUpdate2 = new Float32Array(N * 4);
  const posPerturbed = new Float32Array(mesh.positions);
  const shift = scene.kernelShift ?? [0, 0, 0];
  const scale = 1e-4;
  for (let i = 0; i < N; i++) {
    gradIn[i * 4 + 0] = Math.sin(i * 0.13) * 2.5;
    gradIn[i * 4 + 1] = Math.cos(i * 0.29) * 2.5;
    gradIn[i * 4 + 2] = Math.sin(i * 0.47) * 2.5;
    gradIn[i * 4 + 3] = mesh.pinned[i];
    lastGrad[i * 4 + 0] = Math.cos(i * 0.17) * 1.1;
    lastUpdate[i * 4 + 1] = Math.sin(i * 0.23) * 0.002;

    grad2[i * 4 + 0] = Math.sin(i * 0.13);
    grad2[i * 4 + 1] = Math.cos(i * 0.29);
    grad2[i * 4 + 2] = Math.sin(i * 0.47);
    grad2[i * 4 + 3] = mesh.pinned[i];
    lastGrad2[i * 4 + 0] = Math.cos(i * 0.17) * 0.05;
    lastGrad2[i * 4 + 1] = Math.sin(i * 0.31) * 0.05;
    lastGrad2[i * 4 + 2] = Math.cos(i * 0.41) * 0.05;
    lastUpdate2[i * 4 + 0] = Math.cos(i * 0.19) * scale * 0.05;
    lastUpdate2[i * 4 + 1] = Math.sin(i * 0.23) * scale * 0.05;
    lastUpdate2[i * 4 + 2] = Math.sin(i * 0.37) * scale * 0.05;

    posPerturbed[i * 4 + 0] += shift[0] + Math.sin(i * 1.7 + 0.3) * 0.004;
    posPerturbed[i * 4 + 1] += shift[1] + Math.cos(i * 2.3) * 0.004;
    posPerturbed[i * 4 + 2] += shift[2] + Math.sin(i * 3.1 + 1.1) * 0.004;
  }
  const ls = Math.log(scale);
  const logScaleIn = new Float32Array([ls, ls, ls]);
  return {
    gradIn, lastGrad, lastUpdate, logScaleIn, posPerturbed,
    small: { gradIn: grad2, lastGrad: lastGrad2, lastUpdate: lastUpdate2, logScaleIn },
  };
}

/**
 * Scripted collider and pin motion, shared by every runner and by compare.mjs.
 * All arithmetic is in double precision and rounded to f32 once, so a C++ runner
 * that does the same (see conformance_vulkan.cpp) produces identical bits.
 *
 * Frames are 1-based. `dt` is the f32 value stored in the pack.
 */
export function capsulesAtFrame(capsules0, frame, dt) {
  // capsules0: f32[n * 12] rows of (a.xyz, radius, b.xyz, 0, vel.xyz, 0)
  const out = new Float32Array(capsules0);
  const t = (frame - 1) * dt;
  for (let c = 0; c < out.length; c += 12) {
    for (let k = 0; k < 3; k++) {
      out[c + k] = capsules0[c + k] + capsules0[c + 8 + k] * t;
      out[c + 4 + k] = capsules0[c + 4 + k] + capsules0[c + 8 + k] * t;
    }
  }
  return out;
}

export function pinTargetsAtFrame(restPos, pinned, pinVel, frame, dt) {
  // returns f32[N * 4]: (target.xyz, 1) for pinned vertices, zeros otherwise
  const N = pinned.length;
  const out = new Float32Array(N * 4);
  const t = frame * dt;
  for (let i = 0; i < N; i++) {
    if (pinned[i] <= 0.5) continue;
    for (let k = 0; k < 3; k++) out[i * 4 + k] = restPos[i * 4 + k] + pinVel[k] * t;
    out[i * 4 + 3] = 1;
  }
  return out;
}
