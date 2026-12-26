# Local Cargo patch

- `iced_tiny_skia` 0.14.1: Draw large changes in one pass. Clip text and images without a full mask. Cache scaled covers. The local renderer omits SVG, widget shadows, meshes, raw text, and canvas geometry. Navify uses raster images, text, and quads.
- `winit` 0.30.13: Send keyboard and text input from Wayland decorations to the window that owns them. Weston can give the title bar keyboard focus after a click. The pointer handler already uses the parent surface.

Remove the patch when a compatible release provides the same behavior.
