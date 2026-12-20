# Renderer settings, upscaling and latency

Startup options control frame presentation. Each camera independently requests an image scale and anti-aliasing mode.

## Concepts

Windows needs a working Vulkan driver. macOS needs the Vulkan loader and MoltenVK. The device must provide Vulkan 1.3, dynamic rendering, synchronization2 and a presentable swapchain. An incompatible driver can prevent windowed startup. The headless server does not render.

## Reference

In project-root `bootstrap.rves` use one case-sensitive key=value per line. Duplicate keys, unknown keys and invalid values fail parsing.

| Key | Values and trade-offs |
|---|---|
| `PresentMode` | `Fifo` (default) queues frames for refresh. `Mailbox` replaces queued frames with newer ones and can spend GPU time on unseen frames. `Immediate` presents without waiting for refresh and can tear. Unsupported modes fall back to Fifo. |
| `Reflex` | `Off` (default), `On` for driver-paced low latency, `Boost` to also request higher clocks with potential extra power use. Requires NVIDIA support for `VK_NV_low_latency2` and `VK_KHR_present_id`. Rendering can continue without Reflex. |

In a [camera asset](cameras.md) set `[render]` field `render_scale` to a finite number in (0,1], default 1. At 0.5 the scene has roughly a quarter as many pixels. Output, UI and geometry work do not all scale with this setting.

| `anti_aliasing` | Effect and cost |
|---|---|
| `"none"` | Bilinear scaling, no edge filter. Lowest filtering cost. |
| `"fxaa"` | Default spatial edge smoothing. Adds neighboring samples and can soften detail. |
| `"taa"` | Combines jittered frames at output resolution. Uses history memory and can leave trails in motion. |
| `"fsr"`, `"dlss"` | Temporal reconstruction with vendor support. Costs history and reconstruction work. Lower scale can save shading time. Unavailable backends warn and fall back to TAA. |

### Vendor files

All keys below are optional and absent by default in `project.rveproject` under `[runtime]`. Use relative paths inside the project, outside the virtual asset namespace. Supply your own Windows DLLs. These paths do not enable Windows backends on macOS.

* `fsr_library` points to the AMD FidelityFX Vulkan API loader DLL.
* `dlss_library` must point to `nvngx_dlss.dll`. DLSS needs a compatible NVIDIA device and a DLSS-enabled Windows x64 MSVC player built with the user-provided NVIDIA DLSS SDK. A DLL alone cannot enable a player built without support.
* With DLSS supply exactly one NGX identity. Use a positive integer `dlss_application_id` or a hexadecimal GUID string `dlss_project_id` in 8-4-4-4-12 format. Only the latter requires and permits `dlss_engine_version`, a nonblank string up to 64 bytes without NUL. Invalid combinations or identity fields without the DLL setting fail project validation.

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

## Pitfalls

`rve-build check` does not exercise Vulkan or Windows DLLs. Test each target player and inspect startup warnings before measuring performance.

## See also

[Project settings](../project/README.md) · [Camera controls](cameras.md) · [Building](../build/README.md)
