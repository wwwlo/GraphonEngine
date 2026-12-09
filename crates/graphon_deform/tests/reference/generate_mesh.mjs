import {buildClothFromIndexedMesh,buildTetMesh} from "./mesh.mjs";
import {writeFileSync} from "node:fs";
const cases=[];
function add(name,p,e,tet=false,opts={}) {
 const pins=p.map((_,i)=>i===0?1:0);
 const m=(tet?buildTetMesh:buildClothFromIndexedMesh)(new Float32Array(p.flat()),new Uint32Array(e.flat()),{...opts,pinMask:pins});
 cases.push({name,p,e,tet,pins,opts,expected:Object.fromEntries(Object.entries(m).map(([k,v])=>[k,ArrayBuffer.isView(v)?Array.from(v):v]))});
}
add("curved",[[0,0,0],[1,0,0],[0,1,0.2],[1,1,0.4],[4,0,0],[5,0,0],[4,1,0]],[[0,1,2],[1,3,2],[4,5,6]],false,{clusterSize:2});
const p=[],f=[];for(let y=0;y<9;y++)for(let x=0;x<9;x++)p.push([x*0.1,y*0.1,Math.sin(x+y)*0.03]);for(let y=0;y<8;y++)for(let x=0;x<8;x++){let a=y*9+x;f.push([a,a+1,a+9],[a+1,a+10,a+9]);}add("grid",p,f,false,{clusterSize:4});
add("tet",[[0,0,0],[1,0,0],[0,1,0],[0,0,1],[0,0,-1]],[[0,1,3,2],[0,1,2,4]],true,{clusterSize:2});
writeFileSync(new URL("mesh_cases.json",import.meta.url),JSON.stringify(cases));
