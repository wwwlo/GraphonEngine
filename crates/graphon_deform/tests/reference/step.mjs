// Based on tinyNeDO engine.js, Copyright 2026 wrong-nebula, Apache-2.0.
// Modified: extracted packStepUniforms into a fixture-only harness.
import { SIM_PARAMS, DAT_PARAMS, packUniforms } from "./uniforms.mjs";
import { writeFileSync } from "node:fs";
const HASH_TABLE_SIZE=16384, MAX_VT_PAIRS=65536, MAX_EE_PAIRS=65536;
const state={numVerts:65,numFaces:12,numHinges:4,numEdges:18,restExclR2:0.0064,hasPinTargets:false,activeCapsules:0,
eeEnabled(opts){return (opts.enableEE??true)&&this.numEdges>0;},
packStepUniforms(opts = {}) {
    const substeps = opts.substeps ?? 2;
    const dt = (opts.dt ?? 1 / 60) / substeps;
    const mu = opts.mu ?? 30.0;
    const ka = opts.ka ?? 30.0;
    const bulk = mu + ka;
    const slope = (bulk * (1e-10 - 1.0) - mu) / 2e-10;
    const queryRadius = opts.queryRadius ?? 0.036;
    const usePinTargets = opts.usePinTargets ?? this.hasPinTargets;
    const sp = opts.spherePos ?? [0, -10, 0, 0];
    const sv = opts.sphereVel ?? [0, 0, 0, opts.sdfStiffness ?? 5e4];
    const bp = opts.boxPos ?? [0, -10, 0, 0];
    const bh = opts.boxHalf ?? [0.1, 0.1, 0.1];
    const r0 = opts.boxRot0 ?? [1, 0, 0];
    const r1 = opts.boxRot1 ?? [0, 1, 0];
    const r2 = opts.boxRot2 ?? [0, 0, 1];
    const bv = opts.boxVel ?? [0, 0, 0];
    const pt = opts.pullTarget ?? [0, 0, 0];
    const wind = opts.wind ?? [0, 0, 0];
    const floorY = opts.floorY ?? 0.0;

    const sim = packUniforms(SIM_PARAMS, {
      num_verts: this.numVerts, num_faces: this.numFaces, num_hinges: this.numHinges, num_edges: this.numEdges,
      dt, gravity: opts.gravity ?? 9.81, damping: opts.damping ?? 0.3, mu,
      bulk, stretch_slope: slope, contact_r: opts.contactRadius ?? 0.012, contact_k: opts.contactStiffness ?? 1.8e4,
      friction: opts.friction ?? 0.35, friction_eps: 0.01, query_radius: queryRadius, curv_thresh: 0.0,
      pull_target: [pt[0], pt[1], pt[2], opts.pullStiffness ?? 0.0],
      pull_vertex: opts.pullVertex ?? 0, max_vt_pairs: MAX_VT_PAIRS, rest_excl_r2: this.restExclR2, hash_table_mask: HASH_TABLE_SIZE - 1,
      sphere_pos: [sp[0], sp[1], sp[2], sp[3]],
      sphere_vel: [sv[0], sv[1], sv[2], sv[3]],
      box_pos: [bp[0], bp[1], bp[2], bp[3]],
      box_half: [bh[0], bh[1], bh[2], opts.pinchRadius ?? 0.085],
      box_rot0: [r0[0], r0[1], r0[2], bv[0]],
      box_rot1: [r1[0], r1[1], r1[2], bv[1]],
      box_rot2: [r2[0], r2[1], r2[2], bv[2]],
      ee_params: [MAX_EE_PAIRS, this.eeEnabled(opts) ? 1 : 0, this.activeCapsules, usePinTargets ? 1 : 0],
      wind_vec: [wind[0], wind[1], wind[2], opts.windDrag ?? 0.0],
      aniso_params: [opts.warpScale ?? 1.0, opts.weftScale ?? 1.0, opts.windLift ?? 0.35, floorY],
    });
    const dat = packUniforms(DAT_PARAMS, {
      num_verts: this.numVerts, num_faces: this.numFaces, dt, gamma: 0.85,
      safe_radius: queryRadius * 0.45, sphere_r: sp[3], floor_y: floorY, num_capsules: this.activeCapsules,
      sphere_pos: [sp[0], sp[1], sp[2], 0],
      box_pos: [bp[0], bp[1], bp[2], bp[3]],
      box_half: [bh[0], bh[1], bh[2], 0],
      box_rot0: [r0[0], r0[1], r0[2], 0],
      box_rot1: [r1[0], r1[1], r1[2], 0],
      box_rot2: [r2[0], r2[1], r2[2], 0],
    });
    return { sim, dat };
  }
};
for(const [name,opts] of [["default",{}],["custom",{dt:0.023,substeps:3,mu:12.3,ka:45.6,queryRadius:0.027,boxVel:[1,2,3],spherePos:[2,3,4,0.5],wind:[2,4,6],windDrag:0.3,usePinTargets:true,enableEE:false}]]) {
 const {sim,dat}=state.packStepUniforms(opts);
 for(const [suffix,buf] of [["sim",sim],["dat",dat]]) writeFileSync(new URL(name+"_"+suffix+".bin",import.meta.url),new Uint8Array(buf));
}
