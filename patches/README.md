# Local Cargo patch

- `iced_tiny_skia` 0.14.1: Draw large changes in one pass. Clip text and images without a full mask. Cache scaled covers. The local renderer omits SVG, widget shadows, meshes, raw text, and canvas geometry. Navify uses raster images, text, and quads.

Remove the patch when a compatible release provides the same behavior.
