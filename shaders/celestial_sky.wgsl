#import "common.wgsl"
#import "celestial_model.wgsl"

// All camera, mirror, probe and indirect paths start with the selected source.
// Atmosphere stores cloud transmission separately; atmosphere and clouds each
// attenuate the distant source exactly once. A missing source stays black.
fn celestial_sky_lobes(tex:texture_2d<f32>,smp:sampler,dir:vec3f,disk:f32,moon:f32,footprint:f32)->vec3f {
    if night_optics.data[7].x==0. || frame.sky.x<0. {return resolved_sky(tex,smp,dir,disk);}
    let space=celestial_space(dir,footprint,moon);
    if frame.sky.x>1.5 {
        let air=sky_texel(tex,smp,dir);
        let sun=sky_radiance(dir,disk)-sky_gradient(dir);
        return air.rgb+air.a*(space+select(vec3f(0.),sun,dir.y>=frame.ambient_sky.w));
    }
    if frame.sky.x>0. {return sky_sample_source(tex,smp,dir,frame.sky.y)+space;}
    let base=sky_gradient(dir);
    return base*night_optics.data[7].y+(sky_radiance(dir,disk)-base)+space;
}

fn celestial_resolved_sky(tex:texture_2d<f32>,smp:sampler,dir:vec3f,disk:f32,footprint:f32)->vec3f {
    return celestial_sky_lobes(tex,smp,dir,disk,clamp(disk,0.,1.),footprint);
}

// Lighting consumers already evaluate the automatic directional Sun. Retain the
// Moon (no direct light), stars and sky while avoiding a second specular Sun.
fn celestial_specular_environment(tex:texture_2d<f32>,smp:sampler,dir:vec3f,footprint:f32)->vec3f {
    return celestial_sky_lobes(tex,smp,dir,1.-night_optics.data[2].w,1.,footprint);
}
