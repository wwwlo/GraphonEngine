from pathlib import Path
p=Path("decal_mip_motion_edit.py")
s=p.read_text(encoding="utf-8")
s=s.replace("E(R+\"snapshot.rs\",\"pub struct DecalSnapshot", "#E(R+\"snapshot.rs\",\"pub struct DecalSnapshot",1)
s=s.replace(r"\1\2id: 0,\n\2\3",r"\1\2id: 0,\n\2shader: 0,")
p.write_text(s,encoding="utf-8")
exec(compile(s,str(p),"exec"))
