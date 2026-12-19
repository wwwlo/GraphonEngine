# Authored terrain: feature bypass, not a speedup
The same frozen Debug executable rendered each arm with the authored graph, fixed camera, full 1280×720 desktop descriptor-indexed Vulkan tier (driver 581.80, RTX 4070 Ti, Rg11b10Ufloat HDR), 4 warm-up + 6 submitted frames. The ordered geometry witness was f4055d80ab4f8d44 in both processes: 11,640 instances, 4 Surface Graphs, custom sky graph, no local lights. The authored backend field and actual acceleration counts are in each manifest; no native RT override. The custom sky/surface graph makes the GI link path deliberately ineligible.

| Actual captures | Frame 6 | Frame 7 | Frame 9 |
| --- | ---: | ---: | ---: |
| Accepted links | 0 | 0 | 0 |
| Visible receivers routed to full fallback | 403,542 | 404,021 | 403,701 |
| Packed NaN pixels, light buffer (both arms) | 136 | 147 | 147 |
| Packed NaN pixels, fogged (both arms) | 138 | 156 | 158 |

No publish dispatch was reported. Off/on raw PT **RGB** are finite and bit-identical at all captured pixels. Alpha correctly differs because enabled diagnostics encode fallback status. Depth, G-buffer, PT display, light buffer, fogged, reactive mask and final display are each byte-identical between arms, including the identical nonfinite bytes.

**Separate baseline defect:** the strict finite-HDR gate failed even with links off. Built-in packed-format bit-field decoding found 0xffffffff (NaN in all RGB components). These are not unused sky pixels: in all three captures they have depth < 1 and occur across the visible lower half of the frame. Most already occur in the light buffer and persist into fogged. The pass that *produced* each NaN was not isolated. Do not interpret finite-only statistics as clean image quality; `identical-nonfinite.csv` records exclusions. The reporter defaults to failing; only `--allow-identical-nonfinite` permits summarizing identical non-PT buffers, never differing invalid buffers or invalid raw PT.

With the GI switch on the raw buffer still reserved **13,824,016 additional bytes** (13.18 MiB), even though this scene could not reuse it, plus its 16-byte publisher layout uniform. These are explicit logical GPU allocations, not WDDM process-resident measurements. This is diagnostic fallback evidence only: no performance claim or repeated GI timing matrix on an ineligible scene.
