# Local Cargo patches

- `iced_tiny_skia` 0.14.1: Draw large changes in one pass. Clip text and images without a full mask. Cache scaled covers. The local renderer omits SVG, widget shadows, and canvas geometry. Navify uses raster images, text, and quads.
- `symphonia-bundle-flac` and `symphonia-format-ogg` 0.6.1: Estimate byte positions from timestamps to reduce HTTP requests during seeks.
  The Ogg reader also skips other streams during a seek and reads all six bits of the Opus frame count. The two readers share the FLAC frame parser. The Ogg reader checks Opus packet lengths and Vorbis codebook sizes. The FLAC reader checks short reads. The decoder shares the predictor and sample conversion code across sample widths. The decoder uses 33 bits for the difference between two 32-bit samples.
- `sctk-adwaita` 0.10.1: Use the GTK 3 theme for Wayland title bars. The GTK code comes from `pythoncrazy/weather-rs` at `85a02ee1` (MIT). Navify draws on the window thread and uses its Figtree font without GTK.

Remove each patch when a compatible release provides the same behavior.

## Linux media controls

Souvlaki 0.9.3 waits for a D-Bus message for up to one second after each update. Navify sends one private wake signal per update. Remove these signals when the service can receive updates during the wait.
