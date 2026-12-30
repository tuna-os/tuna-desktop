# llvmpipe: dma-buf textures imported through dri_sw are munmapped while a queued scene still samples them

For the Mesa issue tracker (gitlab.freedesktop.org/mesa/mesa), component
llvmpipe / sw winsys.

## Summary

A read-only dma-buf (for example a V4L2 buffer PipeWire exports with
`O_RDONLY`) cannot take llvmpipe's own import path, so llvmpipe imports it as
a dri_sw display target. dri_sw `mmap`s such a target on every map and
`munmap`s it on every unmap. llvmpipe maps the texture when it binds it for
sampling, stores the pointer in the JIT texture state, and unmaps it on the
next sampler-view bind. Scenes rasterize asynchronously, so a scene that is
still queued reads a mapping that no longer exists. The rasterizer threads
then fault in shader code.

This only happens on llvmpipe. Hardware drivers import such buffers through
the GPU, and GTK uses its GL renderer there rather than downloading frames.

## Versions

- Mesa 26.3.1 (Arch `mesa 1:26.3.1-3`), llvmpipe (LLVM 23.1.5, 256 bits),
  Wayland swrast (no render node). The code below is unchanged on Mesa `main`.
- PipeWire 1.6.12 (V4L2 SPA), GTK 4.24.2, gst-plugin-gtk4 0.15.4, Snapshot 51.0
- Kernel `vivid` virtual camera, YU12 1920x1080

## Causal chain (Mesa 26.3.1 line numbers)

1. PipeWire exports each V4L2 buffer read-only:
   `expbuf.flags = O_CLOEXEC | O_RDONLY`
   (`spa/plugins/v4l2/v4l2-utils.c:2061`).
2. GTK turns llvmpipe GL down for its renderer (`gsk/gskrenderer.c:599`,
   "Not using GL: renderer is llvmpipe") and draws with cairo. A
   `GdkDmabufTexture` is therefore downloaded, and the download tries the EGL
   downloader first (`gdk/gdkdmabuftexture.c:104-116`), which imports the
   dma-buf into llvmpipe.
3. `llvmpipe_resource_from_handle` tries `import_memory_fd` first
   (`src/gallium/drivers/llvmpipe/lp_texture.c:786`).
   `llvmpipe_dmabuf_import` maps the buffer `PROT_READ | PROT_WRITE`
   (`:1427`), which fails with EACCES on a read-only dma-buf. The resource
   falls back to `winsys->displaytarget_from_handle` (`:803`).
4. A dri_sw display target created from an fd `mmap`s the whole buffer on each
   `displaytarget_map` and `munmap`s it on each `displaytarget_unmap`
   (`src/gallium/winsys/sw/dri/dri_sw_winsys.c:243-289`, `:291-305`).
5. When it binds a display-target texture, llvmpipe stores the pointer of a
   fresh map in the JIT texture: `jit->base = llvmpipe_resource_map(...)`
   (`src/gallium/drivers/llvmpipe/lp_jit.c:484-485`). The next
   `lp_setup_set_fragment_sampler_views` unmaps the previous view
   (`lp_setup.c:955-959`, `llvmpipe_resource_unmap` → `lp_texture.c:711`),
   which runs `munmap`. A scene that is already binned or queued for the
   rasterizer threads keeps the old `jit->base`.
6. The rasterizer threads then sample a hole in the address space. Whether
   they fault depends on timing: a later map often lands at the same address.

## Evidence (Tuna CI run 46309595052, media leg, Snapshot)

- SIGSEGV in four rasterizer threads at the same instruction, in an anonymous
  `r-x` mapping (runtime-generated shader code):
  `movzbl (%rcx,%rax,1),%ecx` (byte texel fetch, an R8 plane), rip
  `0x7f419c002530`.
- Fault address `0x7f418a980d3f`. It is not mapped, and the nearest mapping
  above it starts at `0x7f418aa00000`. A YU12 1920x1080 buffer is 3110400
  bytes (`0x2F8000` page-aligned). Mapped directly below that next mapping it
  would have spanned `0x7f418a708000-0x7f418aa00000`. The fault is then at
  buffer offset `0x278D3F`, inside the Cr plane, which starts at
  1920·1080·5/4 = `0x278D00`, the 0xd00 page offset of the faulting base
  pointer. That mapping was gone when the core was written. This run did not
  record Vivid's negotiated format; the YU12 1920x1080 layout is inferred from
  these offsets. The leg now records the format with each crash.
- systemd-coredump backtraces:

```
Stack trace of thread 47232:
#0  0x00007f419c002530 n/a (n/a + 0x0)
#1  0x00007f41ad25a99d n/a (libgallium-26.3.1-arch1.3.so + 0x98f99d)
…
#7  0x00007f41aceffd0d n/a (libgallium-26.3.1-arch1.3.so + 0x634d0d)

Stack trace of thread 47210:            ← main thread, waiting on the rasterizer
#2  pthread_cond_wait (libc.so.6 + 0x974ec)
#3  n/a (libgallium-26.3.1-arch1.3.so + 0x634dce)
…
#20 g_main_context_invoke_full (libglib-2.0.so.0 + 0x64db5)
#22 gdk_texture_downloader_download_into (libgtk-4.so.1 + 0x587125)
```

- One leg can hit it twice (run 51936931350, Snapshot PIDs 48195 and 52577,
  128 s apart): both cores fault at buffer offset `0x278D00` of a YU12
  1920x1080 buffer with the same rip and stack-top offsets. The second one
  was a launch, and failed the leg.
- Intermittent. Each recent run crashed at one of the leg's camera stream
  starts, and not always the same one (re-grant here, device re-attach before).

## Reproduction (the CI leg's sequence)

1. A Wayland session whose GL is llvmpipe with no render node (any VM
   without virgl).
2. `modprobe vivid n_devs=1 node_types=1 input_types=0`.
3. Start Snapshot and grant camera access. Then close and start it again
   with the stream running, a few times. One start crashes within a second
   of its first frames.

## Suggested fixes

- Keep display-target maps alive while a scene references them: take the
  map when the texture is bound into a scene and release it when the scene's
  resources are released, not on the next bind.
- Or let `llvmpipe_dmabuf_import` retry with `PROT_READ` when the read-write
  mapping fails, so read-only dma-bufs get llvmpipe's persistent import
  mapping (`displaytarget_create_mapped`) instead of dri_sw's per-map mmap.

## Tuna's handling

When OpenGL is software, the shell starts Snapshot, and no other application,
with `GDK_DISABLE=gl`, `GSK_RENDERER=vulkan` and `GDK_VULKAN_DISABLE=dmabuf`
(`crates/shell-control-schema/src/gl.rs` `app_environment`), unless
`GDK_DISABLE` is already set. GTK then maps each camera frame itself, and
nothing is imported into llvmpipe. lavapipe draws it; with cairo Camera
lagged so much in run 52779885230 that one reading of its accessibility tree
took 4 to 5 s. Without `GDK_VULKAN_DISABLE=dmabuf`, lavapipe refuses each
frame (`VK_ERROR_INVALID_EXTERNAL_HANDLE`), a file descriptor leaks each time,
and Snapshot dies with "Too many open files" (run 52831907495). Relaunching was not enough: in run 52735604201 (Mesa 26.3.3) four
of the leg's camera starts crashed, two of them in one step.

`GDK_DISABLE=dmabuf` does not work: `gtk4paintablesink` 0.15.4 still builds
a dma-buf texture for the frame, GDK refuses it, and the pipeline stops on
the first frame. In run 52762909345 Snapshot had no camera picture that way.
A Snapshot started by something other than the shell, such as D-Bus
activation or a terminal, does not get the setting.

The `native-core-apps` media leg still records a Snapshot crash only if it has this
exact signature: SIGSEGV, rip in an anonymous `r-x` mapping, the
fault inside a camera buffer plane in the hole its `munmap` left, the main
thread in `gdk_texture_downloader_download_into` inside libgallium. It then
starts Snapshot again once for the launch or streaming step that crashed
(`scripts/lib/core_apps_media.py` `_llvmpipe_crash`, `_snapshot_start`,
`_snapshot_restart`, guest `camera-crash`). The crash is intermittent and
can hit several steps of one leg, so the leg takes at most
`MAX_LLVMPIPE_CRASHES` (4) of them, each core counted once by PID. A step
that crashes again after its relaunch, a crash past the cap, or any crash
that does not match fails the leg.
