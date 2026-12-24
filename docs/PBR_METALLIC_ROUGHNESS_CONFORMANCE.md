# Metallic–roughness: split-sum and lighting conformance

## Contract

- Standard PBR: glTF G=roughness, B=metalness, linear map values multiplied by their independent factors. The G-buffer contract and material sampling are unchanged by this lighting fix.
- Single-scattering GGX / Smith / Schlick: the split-sum bake stores A = integral of (1−Fc)·Gvis, B = integral of Fc·Gvis, where Fc=(1−V·H)^5. Prefiltered environment uses radiance·(F0·A+B)·AO. The old bake stored A=Fc·Gvis, B=Gvis; this gave near-normal smooth dielectrics roughly 25× excessive IBL reflectance.
- Use the common ibl_brdf_weight for ordinary IBL and all SSR **environment** misses. SSR/BVH/triangle geometric hits keep their traced directional Fresnel and do not receive a blended environment or a second local probe contribution.
- The SSR environment branch uses unjittered R for already prefiltered sky/probe radiance, and the same min(SSAO, SAO) as ordinary IBL. Above-threshold roughness avoids VNDF sampling as well as intersection traversal. DispatchIndirect remains in place.
- Local probes consume remaining radiance weight in priority order, using the existing sphere/box influence and box projection. Sky receives exactly 1−sum(probe weights), not 1−max(probe weights). Probe Off / Simple / Blend retain their meanings. Probe contribution now enters SSR radiance **before** its spatial/temporal resolve, rather than being added by GI even after a geometric BVH hit.
- IBL disabled means no sky contribution even with SSR enabled. Local reflection probes remain independent when SSR is enabled. The BRDF LUT is baked once when either IBL or these probes first needs it. Its readiness is independent of sky-source identity; ordered encoder side effects and abort handling maintain its lifecycle. Aborting a recorded frame also invalidates cached neutral GTAO: a skipped first disabled-AO clear must be replayed, otherwise both IBL and SSR read zero AO.
- Plain Lambert indirect reflectance in ambient/APV, RGB and YCoCg SSRTGI, and SH follows albedo·0.96·(1−metalness). The SSS partition uses the same indirect reflectance. Fully metallic surfaces receive no diffuse irradiance.
- Standard direct BRDF is GGX + Fresnel-compensated Lambert. No implicit Charlie sheen on every surface; explicit cloth math authored in existing Shader Graph assets is unchanged.

## Reproducible GPU conformance

RTX 4070 Ti Vulkan 581.80, Debug; Cornell geometry 288×192, 36,957 covered pixels per arm, white uniform HDR radiance 1; AO, GI, hemi, and direct lights disabled except in their named controls. Capture actual pre-tonemap linear HDR. Independent CPU single-scattering GGX integral uses 65,536 samples. The table uses 4,115 almost frontal pixels, median N·V=.982; the output is rounded/quantized by lighting targets.

| Material | Previous IBL | Corrected IBL | Independent reference |
|---|---:|---:|---:|
| R=.051 M=0 | 1.00000 | .0395 | .0400 |
| R=.051 M=1, albedo=.6 | 1.00000 | .59375 | .6000 |
| R=.949 M=0 | .36719 | .0148 | .01461 |
| R=.949 M=1, albedo=.6 | .36719 | .2206 | .21837 |

At grazing angles (N·V≈.196), for R=.949 M=0: previous SSR environmental response .3613, previous IBL .5541, corrected SSR/IBL .0338/.0337, reference .0334.

Raw all-geometry SSR ON vs OFF when roughness is above threshold (depth and all material G-buffers bit-identical):
- R=.949 M=0: HDR MAE .0001403, p95 .0004425, max .0008850.
- R=.949 M=1: MAE .001591, p95 .004883; remaining error includes different FP16 vs packed R11G11B10 lighting-target quantization.
- AO enabled, R=.949 M=0: MAE .0001375, p95 .0004120. Almost-frontal IBL/SSR medians .0138/.0139, both lower than without AO.
- IBL OFF + SSR ON (no probes): zero sky reflectance.
- GPU direct/indirect fallback dispatch returns bit-exact reflect buffers for the three checked arms (dielectric, AO-on dielectric, IBL-off metal).
- Ordinary Forward opaque vs Deferred white-environment readbacks have MAE .0000175 (dielectric) / .0000952 (metal), including target quantization.

One white directional light; no ambient, IBL, SSR, GI. At 31,166 illuminated pixels, N·L,N·V > .12, independent CPU GGX oracle:
- Metal: p50 .07227 → .02295 (reference .02307); MAE .040574 → .000213, confirming removal of implicit Charlie.
- Dielectric: MAE .040141 → .000642.
- Uniform hemi-only: M=1 .59375 → exactly zero; M=0 .5697 (albedo=.6 and dielectric 0.96 reflectance, target quantization).
- Real SSRTGI RGB and YCoCg with single light: mean diffuse composition gi applied − reflect for dielectric .05946 and .06203 respectively. With M=1 both modes return exactly zero difference for every pixel before tone mapping.

## Regression scope

Run on hardware: cargo test -p graphon_render --lib metallic_roughness_white_environment_gpu -- --ignored --nocapture. The test covers front-facing rough/smooth dielectric/metal, Forward/Deferred, sky-only parity, overlapping baked probes, probe Off/Simple/local-with-IBL-off, cold probe LUT + aborted command retry, exact SSR miss vs high-rough bypass, and metal diffuse suppression. Repeat with GRAPHON_SSR_INDIRECT=0. Prior IBL source/bake order regression remains applicable. The normal renderer suite checks layouts, native sampling, graph shaders, and render topology.

Actual synthetic readback scripts and raw summaries are in target/mr-fix (large buffers in %TEMP%/GraphonEngine-mr-fix-20261223). Baseline raw records/report in target/mr-audit. This is a material-energy validation, **not an FPS/performance claim**; spatial and temporal SSR filtering on real geometric hits need not equal an environment integral.

References: [Khronos glTF metallic-roughness schema](https://raw.githubusercontent.com/KhronosGroup/glTF/main/specification/2.0/schema/material.pbrMetallicRoughness.schema.json), [Brian Karis, Real Shading in Unreal Engine 4, SIGGRAPH 2013](https://de45xmedrsdbp.cloudfront.net/Resources/files/2013SiggraphPresentationsNotes-26915738.pdf#page=7).

### Final regression results (hardware + full suite)

- Renderer unit suite: 1134 passed, 65 ignored, 2 pre-existing failures in demo_glass graph/round-trip tests. No new ordinary unit failures.
- White-environment production GPU regression: passed in normal indirect SSR dispatch, direct dispatch, 2-encoder+upload (3 command buffers) and 4-encoder+upload (5 command buffers), in separate runs. All 8 Forward/Deferred white-IBL / SSR environmental comparisons are bit-identical in the test's RGBA16F targets. Probe-overlap, probe Off/Simple, actual offscreen emissive receiver, and geometric-hit rejection of probe contribution passed.
- Prior same-frame sky / IBL bake order regression passed on hardware.
- Cold-start IBL disabled + white local probe: no sky cube bake, LUT bake once, subsequent frame skips it. Direct LUT readback matches prior warm IBL exactly ([223,53,8,3,0,0,0,60] at table x63/y60); raw probe cube texel is white and pre-tonemap reflected centre pixel is .014717102.
- Reproduced the previous aborted-neutral-AO state by marking its initial texture erroneously neutralized: raw AO=0 and reflection=0, despite a correct LUT and white probe cube. After the real discarded-frame + abort + retry sequence, the neutral AO is [255,255,255,255], reflection=.014717102, LUT bytes equal, and no sky cube bake. Both direct/indirect and 2/4 encoder modes passed. The one-time neutralize state is invalidated on abort, not every frame.

The remaining Proxy BVH donor-side approximation is intentionally unchanged here: packed proxy materials include metalness, but the simplified ProxyHit/NEE Lambert shading does not transfer it to all donor paths. Exact triangle NEE already gates donor diffuse with metalness. The corrected receiver-side SH/RGB/YCoCg and raster IBL do not imply a physically exact full transport model for coarse proxies.