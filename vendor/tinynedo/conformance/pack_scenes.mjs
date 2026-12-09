#!/usr/bin/env node
/**
 * Build the backend-neutral scene packs: `out/packs/<scene>.tnpk`.
 *
 * Record naming:
 *   m.*  mesh arrays (the TinyNedoMeshData fields, snake_case)
 *   p.*  step parameters
 *        p.capsules (optional)  f32[n * 12]: a.xyz, radius, b.xyz, 0, vel.xyz, 0 at frame 1
 *   t.*  trajectory test (frame count + checkpoint frames, 1-based)
 *        t.pin_vel (optional)   f32[3]: velocity of the pin targets (see scenes.mjs)
 *        t.self_contact         u32: 1 if the result depends on self-contact (see scenes.mjs)
 *   k.*  kernel test inputs: network forward pass ("saturated" set), physics gradient
 *   k2.* second forward-pass input set ("small" set)
 */
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { createHash } from "node:crypto";
import { SCENES, kernelInputs } from "./scenes.mjs";
import { encodeTnpk, textRecord } from "./lib/tnpk.mjs";
import { writeFileSync, mkdirSync } from "node:fs";

const here = dirname(fileURLToPath(import.meta.url));
const outDir = join(here, "out", "packs");
mkdirSync(outDir, { recursive: true });

const f32 = (v) => new Float32Array(Array.isArray(v) ? v : [v]);
const u32 = (v) => new Uint32Array(Array.isArray(v) ? v : [v]);

export function packScene(scene) {
  const mesh = scene.build();
  const k = kernelInputs(mesh, scene);
  const p = scene.params;
  const N = mesh.positions.length / 4;
  const rec = new Map();
  rec.set("meta.id", textRecord(scene.id));

  rec.set("m.positions", mesh.positions);
  rec.set("m.rest_pos", mesh.restPos);
  rec.set("m.rest_excl_r2", f32(mesh.restExclR2));
  rec.set("m.pinned", mesh.pinned);
  rec.set("m.faces", mesh.faces);
  rec.set("m.face_dm_inv", mesh.faceDmInv);
  rec.set("m.face_area", mesh.faceArea);
  rec.set("m.hinges", mesh.hinges);
  rec.set("m.hinge_weight", mesh.hingeWeight);
  rec.set("m.edges", mesh.edges);
  rec.set("m.csr_row_ptr", mesh.csrRowPtr);
  rec.set("m.csr_neighbors", mesh.csrNeighbors);
  rec.set("m.cluster_id", mesh.clusterId);
  rec.set("m.cluster_inv_size", mesh.clusterInvSize);
  rec.set("m.coarse_row_ptr", mesh.coarseRowPtr);
  rec.set("m.coarse_neighbors", mesh.coarseNeighbors);
  rec.set("m.super_id", mesh.superId);
  rec.set("m.super_inv_size", mesh.superInvSize);
  rec.set("m.super_row_ptr", mesh.superRowPtr);
  rec.set("m.super_neighbors", mesh.superNeighbors);
  if (mesh.tets) {
    rec.set("m.tets", mesh.tets);
    rec.set("m.tet_dm_inv", mesh.tetDmInv);
    rec.set("m.tet_mat", mesh.tetMat);
  }

  rec.set("p.substeps", u32(p.substeps));
  rec.set("p.iterations", u32(p.iterations));
  rec.set("p.ee_enabled", u32(p.ee_enabled));
  for (const key of [
    "dt", "gravity", "damping", "mu", "ka", "warp_scale", "weft_scale", "wind", "wind_drag",
    "wind_lift", "floor_y", "contact_r", "contact_k", "sdf_k", "friction", "query_radius",
    "sphere", "sphere_vel",
  ]) {
    rec.set(`p.${key}`, f32(p[key]));
  }

  if (scene.capsules?.length) {
    rec.set("p.capsules", f32(scene.capsules.flatMap((c) => [...c.a, c.radius, ...c.b, 0, ...(c.vel ?? [0, 0, 0]), 0])));
  }

  rec.set("t.frames", u32(scene.frames));
  rec.set("t.checkpoints", u32(scene.checkpoints));
  if (scene.pinVel) rec.set("t.pin_vel", f32(scene.pinVel));
  rec.set("t.self_contact", u32(scene.selfContact ? 1 : 0));

  rec.set("k.grad_in", k.gradIn);
  rec.set("k.last_grad", k.lastGrad);
  rec.set("k.last_update", k.lastUpdate);
  rec.set("k.log_scale_in", k.logScaleIn);
  rec.set("k.pos_perturbed", k.posPerturbed);
  rec.set("k2.grad_in", k.small.gradIn);
  rec.set("k2.last_grad", k.small.lastGrad);
  rec.set("k2.last_update", k.small.lastUpdate);
  rec.set("k2.log_scale_in", k.small.logScaleIn);

  const bytes = encodeTnpk(rec);
  const sha = createHash("sha256").update(bytes).digest("hex");
  return { bytes, sha, N, mesh };
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const index = {};
  for (const scene of SCENES) {
    const { bytes, sha, N, mesh } = packScene(scene);
    writeFileSync(join(outDir, `${scene.id}.tnpk`), bytes);
    index[scene.id] = { sha256: sha, verts: N, faces: mesh.faces.length / 4, tets: mesh.tets ? mesh.tets.length / 4 : 0 };
    console.log(`packed ${scene.id.padEnd(14)} N=${String(N).padStart(4)} F=${String(mesh.faces.length / 4).padStart(4)} ` +
      `T=${String(index[scene.id].tets).padStart(4)}  ${(bytes.length / 1024).toFixed(0)} KB  sha256=${sha.slice(0, 12)}`);
  }
  writeFileSync(join(outDir, "index.json"), JSON.stringify(index, null, 2) + "\n");
}
