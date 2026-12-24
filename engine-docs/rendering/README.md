# Rendering

The active camera determines which part of the scene reaches the player window.

## Concepts

The renderer selects visible geometry and levels of detail, prepares shadows and local lighting, then shades meshes and terrain into an HDR image. Animated meshes and particle emitters contribute to the scene. Temporal reconstruction can combine the current view with previous frames. Camera effects turn HDR color into a display image. Custom passes can operate before or after post-processing. Final output includes the interface and is presented to the window.

## Reference

- [Tree models](trees.md) covers tree files, geometry, textures, wind, forests in terrain foliage and their performance.
- [Renderer settings](renderer-settings.md) covers GPU requirements, presentation, Reflex, render scale, AA, FSR and DLSS.
- [Cameras](cameras.md) covers projection, asset selection, cursor flags and runtime effects.
- [Lighting and environment](lighting-and-environment.md) covers light types, shadow budgets, sky and HDR lighting.
- [Volumetric fog](volumetric-fog.md) covers fog volumes, their animation and lighting, and quality levels for different devices.
- [Materials](materials.md) covers mesh slots, Lit, wetness, textures and custom surface shaders.
- [Post-processing](post-processing.md) covers exposure, GTAO, bloom, composite effects and 3D LUTs.
- [Screen shaders](screen-shaders.md) covers GLSL, the sampling interface and both camera stages.
- [Scene controls](scene-controls.md) covers Lua and Rust controls for lights, environment, meshes, LOD and particles.

## Examples

For a basic view use this scene with the default camera.

```toml
[[objects]]
id = "camera"
[objects.camera]
```

For a custom look create the portrait and exposure assets described in the camera and post-processing guides. Declare each directly referenced virtual path in the scene, including disabled screen shaders. Virtual paths start at the project's `Assets` directory.

```toml
[[assets]]
path = "/cameras/portrait.camerasettings"
[[assets]]
path = "/cameras/look.postprocess"

[[objects]]
id = "camera"
[objects.camera]
settings = "/cameras/portrait.camerasettings"
post_process = "/cameras/look.postprocess"
```

## Pitfalls

Run `rve-build check .` from the project root to validate referenced assets without running a GPU. Test the player separately to check device support, performance and appearance.

## See also

[Scenes](../scenes/README.md) · [Building and shipping](../build/README.md)
