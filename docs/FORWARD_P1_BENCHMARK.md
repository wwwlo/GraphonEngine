# Forward P1 RTX 4070 Ti benchmark

Headless production Renderer::render_batched, offscreen Vulkan driver 581.80, Debug. Each arm 60 warmup + 360 serial frame GPU timestamp pairs (queue drain per frame), not presented FPS or native editor pacing. Same scene copied into private project; external .gei loaded through SceneData::load; camera1 (94.540215,3.331926,-41.794415), camera3 for visible Hybrid, fixed t=1.15. Current preferences SSRTGI YCoCg 8/div4, TAA OFF, render scale1. P0 baseline executable rebuilt only QA bin from frozen P0 rlibs, verified by dependency fingerprint and SHA. Final executable SHA 91BD916C64341B7E0C6DA3BE818BFD10DEBCC0B904BD08D96DC4D3E0C513C609. All final arms same executable; OFF controls GRAPHON_FORWARD_FILL_REUSE=0, GRAPHON_OIT_DEFER_HDR_MIPS=0, compact IDs=0; ON all three=1. Rank zero/unused workgroup optimization present in both final arms. Graphics load varies (see per-arm WDDM counters); no changes user settings/assets. Frozen historical comparison is not contemporaneous ABBA, so do not ascribe all P0 to P1 delta to a specific optimization.

## GPU time (ms), p50/p95/p99

| Fixture/resolution | P0 | Off1 | On1 | On2 | Off2 |
|---|---:|---:|---:|---:|---:|
| actual-1440 | 16.838/17.485/17.799 | 16.426/16.866/17.201 | 16.404/16.940/17.175 | 16.355/16.854/17.151 | 16.372/16.880/17.195 |
| forward-1440 | 17.746/18.345/18.680 | 17.150/17.572/17.657 | 17.120/17.662/17.846 | 17.154/17.604/17.812 | 17.186/17.625/17.825 |
| hybrid-1440 | 13.242/13.963/14.212 | 12.899/13.544/13.751 | 12.963/13.550/13.830 | 13.016/13.634/13.777 | 12.912/13.692/13.979 |
| oit-1440 | 7.620/8.008/8.251 | 7.463/7.710/7.803 | 7.422/7.663/7.764 | 7.417/7.607/7.900 | 7.118/7.205/7.238 |
| unlit-1440 | 10.749/11.275/11.438 | 10.089/10.206/10.293 | 10.080/10.188/10.231 | 10.083/10.191/10.273 | 10.087/10.194/10.264 |
| actual-1080 | 11.024/11.630/11.805 | 10.243/10.469/10.636 | 11.023/11.620/11.758 | 11.094/11.597/11.779 | 11.106/11.606/11.862 |
| forward-1080 | 11.637/12.088/12.369 | 10.737/10.973/11.141 | 10.738/10.956/11.127 | - | - |
| hybrid-1080 | 9.068/9.786/10.161 | 8.339/8.673/8.968 | 8.349/8.755/9.012 | - | - |
| oit-1080 | 4.871/5.046/5.116 | 4.473/4.522/4.548 | 4.408/4.458/4.485 | - | - |
| unlit-1080 | 6.829/7.073/7.196 | 6.420/6.536/6.567 | 6.403/6.523/6.566 | - | - |

1080 columns use off3,on3,on4,off4 (reverse repeat on actual only). At 1080 camera1 initial OFF was an unusually low-GPU-load period (foreign 3D p95 0.004% vs ON 1.35%, G-buffer p95 1.796 to 2.333 ms), not reproduced: reversed ON/OFF whole graph p95 11.597/11.606ms with graphics clocks around 2850MHz.

## Direct optimization stage timing

| OIT case | scene HDR copy + both mip chains, OFF p50/p95/p99 | ON |
|---|---:|---:|
| 1440 pair 1 | 0.105/0.110/0.364 | 0.036/0.037/0.037 |
| 1440 pair 2 | 0.105/0.106/0.108 | 0.036/0.037/0.254 |
| 1080 pair 3 | 0.072/0.073/0.074 | 0.022/0.022/0.023 |

Both scene color mips and gi applied mips labels absent in all compatible OIT ON arms; the level-0 copy remains unchanged. 1440 two-chain direct p50 savings 0.069632ms twice, 1080 savings 0.050176ms. Full-frame 1440 results noisy (GBuffer bimodality), do not assert repeatable FPS win.

## Memory

| Effective K8 fixture | Wide allocated MiB | Compact allocated MiB | Saved MiB | width |
|---|---:|---:|---:|---:|
| actual-1440 | 239.064 | 154.689 | 84.375 | 8 |
| hybrid-1440 | 239.067 | 182.817 | 56.250 | 16 |
| actual-1080 | 134.474 | 87.013 | 47.461 | 8 |
| hybrid-1080 | 134.477 | 102.837 | 31.641 | 16 |

The requested buffer allocation exactly reduced; WDDM per-process dedicated usage plateaus effectively identical (e.g. actual camera1 4273.977MiB at 1440, 2989.910MiB at 1080); allocator granularity/reserve means no measured process-level VRAM decrease. Effective visible Hybrid max5, no overflow for all compared arms, id_bits16; GPU rank/replay image parity exact.

## Certified literal Unlit isolated positive

Original textured 120-cube fixture does not activate due conservative runtime certification; it is a fallback control only. Certified separate fixture removes stock background and uses literal-only mode2 graph exactly based on renderer unit fixture, no GI/SSR/probes/fog/shadows, explicit no occlusion. ON completely removes Forward Lit GPU timestamp; both cases still draw Fill. Extra HDR attachment cost outweighs savings.

| Pair | OFF GPU p50/p95/p99 | ON GPU p50/p95/p99 | OFF Fill p50 | ON Fill p50 | OFF Forward Lit p50 |
|---|---:|---:|---:|---:|---:|
| 1 | 4.287/4.604/4.692 | 4.606/4.815/4.889 | 1.193984 | 1.474560 | 0.043008 |
| 2 | 4.352/4.582/4.662 | 4.582/4.783/4.833 | 1.193984 | 1.475584 | 0.043008 |

Recommendation: retain opt-in OFF default for Fill reuse, despite exact skipping and parity.

## Image parity

28 matched comparisons; final and transparency-debug RGBA8 images read back from hardware. Differences: []

## Evidence

Raw per-case runs/<tag>/frames.csv, passes.csv, cpu-parts.csv, cpu-stages.csv, wddm.csv, manifest.json, final.png, effective-path.png, summary.txt, quantiles.json. All matched quantified cases in aggregate.json. eligible-source.gsg, eligible-scene.ges and eligible-settings.yaml preserve positive case, repeat-telemetry.csv logs clocks. WDDM polling can return zero timed samples in very short runs; no inferred absent background load.

Protection snapshots: 41, mismatches []. Clean A=10 x 360; final main=30 x 360; cert=4 x 360 and repeat2 x 360 = 16560 measured final + historical, excluding 30-frame cert preflight and interrupted earlier attempt.
