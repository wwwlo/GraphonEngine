from pathlib import Path
p=Path("decal_mip_motion_edit.py")
s=p.read_text(encoding="utf-8")
a=s.index('# Identity belongs')
b=s.index('E(R+"resources/bgl_specs.rs",\'("bgl_decal", 6)',a)
header=s[:a]
exec(header)
def bgl(s):
 a=s.index("pub(super) fn bgl_decal_entries()")
 b=s.index("        uint_tex_entry(5),",a)+len("        uint_tex_entry(5),")
 return s[:b]+"""
        BindGroupLayoutEntry {
            binding: 6,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },"""+s[b:]
edit(R+"resources/bgl_specs.rs",bgl)
exec(compile(s[b:] if False else s[s.index('E(R+"resources/bgl_specs.rs",\'("bgl_decal", 6)'):],str(p),"exec"))
