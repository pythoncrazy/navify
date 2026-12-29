# Local Cargo patch

- `iced_tiny_skia` 0.14.1: Draw large changes in one pass. Clip text and images without a full mask. Cache scaled covers. The local renderer omits SVG, widget shadows, meshes, raw text, and canvas geometry. Navify uses raster images, text, and quads.
- `sctk-adwaita` 0.10.1: Do not run `dbus-send`, `gsettings`, or `fc-match` when a Wayland window opens. Read the color scheme, button layout, and title bar font from the desktop portal in process, and load matching system fonts directly from disk.

Remove the patch when a compatible release provides the same behavior.
