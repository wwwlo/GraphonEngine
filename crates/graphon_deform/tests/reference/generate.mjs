// Generates golden bytes using the pinned upstream JavaScript packer.
import { SIM_PARAMS, DAT_PARAMS, packUniforms } from "./uniforms.mjs";
import { writeFileSync } from "node:fs";
for (const [name, layout] of Object.entries({SIM_PARAMS, DAT_PARAMS})) {
  let k=1;
  const values={};
  for (const f of layout.fields) {
    const next=()=>k++ + (f.type==="f32" || f.type==="vec4f" ? 0.25 : 0);
    values[f.name]=f.type.startsWith("vec4")?Array.from({length:4},next):next();
  }
  writeFileSync(new URL(name+".bin",import.meta.url),new Uint8Array(packUniforms(layout,values)));
}
