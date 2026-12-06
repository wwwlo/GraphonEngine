from pathlib import Path
p=Path("decal_mip_motion_edit.py")
s=p.read_text(encoding="utf-8")
a=s.index('# Identity belongs')
b=s.index('E(R+"resources/bgl_specs.rs"',a)
s=s[:a]+s[b:]
s=s.replace(r"`",chr(96))
exec(compile(s,str(p),"exec"))
