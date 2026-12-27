# Sky Source and scene-linear sky radiance

The World selector is authoritative: Procedural, HDRI or Sky Graph. The World retains both
asset references for switching; the render snapshot carries **only the selected source**.
An explicitly unavailable HDRI/graph is dark, not a request for the previous texture or for
the procedural sky. Moving away from an HDRI or graph releases its renderer source texture;
the procedural path does not allocate the graph bake. The neutral binding is 1×1.

* **Procedural:** the analytic gradient and an optional solar disk. Angular size is the
  directional light's tangent radius; zero size or zero intensity removes the disk. Its
  radiance follows light color × intensity. Diffuse indirect rays omit this analytic disk
  because direct lighting already evaluates the directional light.
* **HDRI / Sky Graph:** sample the authored equirectangular image, with the selected
  intensity, wrapping longitude and clamping latitude to texel centers. An authored sun
  remains in that image; the renderer never adds a second analytic disk. There is no
  automatic segmentation/removal of solar pixels. Explicit scene lights are independent.
* The Shader Graph **Sky Radiance** node is intentionally analytic: graphs can use it
  to construct a source without reading their own output. User-authored ambient
  hemisphere colors and baked/custom probe assets retain their separate meaning.

The sky pass, specular IBL, realtime reflection capture, glass misses, SSRTGI misses
(including RGB/YCoCg and Hybrid), Ambient Cube and path-tracing miss programs consume
the selected source. Realtime reflection probes render the sky as a depth-preserving
background on each face before geometry. Capture uses depth-writing offscreen forward
pipelines (not the viewport’s read-only forward path). Ordinary PBR draws outside the
camera frustum use a persistent mesh/index list, uploaded only when membership or its
GPU backing changes; sectioned PBR and Shader Graph reuse their existing batches.
The rolling one-probe budget remains in force;
a realtime slot captured under another sky does not contribute until refreshed.
Offline SH bake freezes the selected source for the job.

IBL/history identity includes the selected source and actual graph dependencies. A
static graph does not rebake as the camera moves. Graphs reading time, camera or
previous frame data can legitimately invalidate histories as their inputs change.
The separately composited previous-frame PT indirect term is withheld after a source
switch, abort, skipped trace, or switch from full-camera path tracing. It resumes after
a compatible indirect result is actually recorded. Repeated invalidation limits convergence; it does not allocate a new Ambient Cube
table each frame. Discarded frames do not publish reusable probe contents. This is
a sky-source integration, not a physical atmosphere or an FPS claim.
