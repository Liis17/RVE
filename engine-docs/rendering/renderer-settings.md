# Renderer settings, upscaling and latency

Startup options control frame presentation. Each camera independently requests an image scale and anti-aliasing mode.

## Concepts

Windows needs a working Vulkan driver. macOS needs the Vulkan loader and MoltenVK. The device must provide Vulkan 1.3, dynamic rendering, synchronization2, independentBlend and a presentable swapchain. An incompatible driver can prevent windowed startup. The headless server does not render. Foliage requires `maxStorageBufferRange` of at least 33,554,432 bytes, `maxPerStageDescriptorStorageBuffers` of at least 9 and `maxDescriptorSetStorageBuffers` of at least 9. Devices below these limits are rejected at startup with the failing requirement.

When the GPU supports Vulkan descriptor indexing with large texture arrays, the renderer keeps all materials and textures in shared tables, so neighboring objects that use the same mesh and render state can share a draw call even when their materials differ. Otherwise each material is bound separately. The choice is automatic, has no setting and does not change the image. The shared tables hold up to 16,384 textures and 16,384 materials at the same time, including the few built-in ones; creating more fails with an error that names the limit.

## Reference

In project-root `bootstrap.rves` use one case-sensitive key=value per line. Duplicate keys, unknown keys and invalid values fail parsing.

### `PresentMode`

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| `PresentMode` | enum | Fifo | Fifo, Mailbox or Immediate. Select presentation on Windows and macOS |

`Fifo` (default) queues frames for refresh. `Mailbox` replaces queued frames with newer ones and can spend GPU time on unseen frames. `Immediate` presents without waiting for refresh and can tear. Unsupported modes fall back to Fifo.

### `Reflex`

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| `Reflex` | enum | Off | Off, On or Boost. Request NVIDIA pacing |

`Off` (default), `On` for driver-paced low latency, `Boost` to also request higher clocks with potential extra power use. Requires NVIDIA support for `VK_NV_low_latency2` and `VK_KHR_present_id`. Rendering can continue without Reflex.

### `FogQuality`

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| `FogQuality` | enum | Medium | Off, Low, Medium or High. Select volumetric fog quality |

`Off` hides all fog. The other values apply to volumes whose component quality is `global`. Scripts can change the level while the game runs. See [volumetric fog](volumetric-fog.md#quality-levels) for the cost of each level.

### `render_scale`

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| render_scale | number | 1 | (0,1] on Windows and macOS |

In a [camera asset](cameras.md) set `[render]` field `render_scale` to a finite number in (0,1], default 1. At 0.5 the scene has roughly a quarter as many pixels. Output, UI and geometry work do not all scale with this setting.

### `anti_aliasing`

Set this string in the camera’s `[render]` section. The default is `"fxaa"`. Both platforms accept the modes below. Invalid names fail asset validation.

| `anti_aliasing` | Effect and cost |
|---|---|
| `"none"` | Bilinear scaling, no edge filter. Lowest filtering cost. |
| `"fxaa"` | Default spatial edge smoothing. Adds neighboring samples and can soften detail. |
| `"taa"` | Combines jittered frames at output resolution. Uses history memory and can leave trails in motion. |
| `"fsr"`, `"dlss"` | Temporal reconstruction with vendor support. Costs history and reconstruction work. Lower scale can save shading time. Unavailable backends warn and fall back to TAA. |

### Vendor files

All keys below are optional and absent by default in `project.rveproject` under `[runtime]`. Use relative paths inside the project, outside the virtual asset namespace. Supply your own Windows DLLs. These paths do not enable Windows backends on macOS.

### `fsr_library`

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| fsr_library | string | absent | Project-relative DLL path for Windows FSR |

`fsr_library` points to the AMD FidelityFX Vulkan API loader DLL.
### `dlss_library`

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| dlss_library | string | absent | Project-relative nvngx_dlss.dll path for Windows |

`dlss_library` must point to `nvngx_dlss.dll`. DLSS needs a compatible NVIDIA device and a DLSS-enabled Windows x64 MSVC player built with the user-provided NVIDIA DLSS SDK. A DLL alone cannot enable a player built without support.

With DLSS supply exactly one NGX identity. Use a positive integer `dlss_application_id` or a hexadecimal GUID string `dlss_project_id` in 8-4-4-4-12 format. Only the latter requires and permits `dlss_engine_version`, a nonblank string up to 64 bytes without NUL. Invalid combinations or identity fields without the DLL setting fail project validation.

### `dlss_application_id`

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| dlss_application_id | integer | absent | Positive Windows NGX application identity. Excludes project ID and engine version |

### `dlss_project_id`

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| dlss_project_id | string | absent | Windows NGX project GUID. Requires engine version and excludes application ID |

### `dlss_engine_version`

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| dlss_engine_version | string | absent | Windows project identity only. Nonblank, 1…64 bytes without NUL |

## Examples

For synchronized presentation put the following in `bootstrap.rves`.

```text
PresentMode=Fifo
Reflex=Off
```

For a latency-sensitive game replace those lines with these.

```text
PresentMode=Mailbox
Reflex=On
```

For FSR place the loader in the project’s `vendor` directory and add this table to the manifest.

```toml
[runtime]
fsr_library = "vendor/amd_fidelityfx_loader_vk.dll"
```

In the active camera's settings use the following.

```toml
[render]
render_scale = 0.67
anti_aliasing = "fsr"
```

For DLSS use this alternative manifest table with your assigned application ID in place of 42 and set `anti_aliasing = "dlss"` in the same camera.

```toml
[runtime]
dlss_library = "vendor/nvngx_dlss.dll"
dlss_application_id = 42
```

For the project identity alternative in `project.rveproject`, substitute your assigned GUID and version. Use this table instead of the application ID example.

```toml
[runtime]
dlss_library = "vendor/nvngx_dlss.dll"
dlss_project_id = "12345678-1234-1234-1234-123456789abc"
dlss_engine_version = "1.0"
```

For a camera shared by Windows and macOS without vendor requirements, save this in its `.camerasettings` file.

```toml
[render]
render_scale = 0.8
anti_aliasing = "taa"
```

## Pitfalls

`rve-build check` does not exercise Vulkan or Windows DLLs. Test each target player and inspect startup warnings before measuring performance.

## See also

[Project settings](../project/README.md) · [Camera controls](cameras.md) · [Building](../build/README.md)
