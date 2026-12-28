# Local Cargo patch

- `iced_tiny_skia` 0.14.1: Draw large changes in one pass. Clip text and images without a full mask. Cache scaled covers. The local renderer omits SVG, widget shadows, meshes, raw text, and canvas geometry. Navify uses raster images, text, and quads.
- `sctk-adwaita` 0.10.1: Do not run `dbus-send`, `gsettings`, or `fc-match` when a Wayland window opens. Start with the dark theme, use the default button layout, and draw titles with the embedded Cantarell font.

Remove the patch when a compatible release provides the same behavior.
