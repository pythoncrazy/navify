# Local Cargo patches

- `iced_tiny_skia` 0.14.1: Draw large changes in one pass. Clip text and images without a full mask. Cache scaled covers. The local renderer omits SVG, widget shadows, meshes, raw text, and canvas geometry. Navify uses raster images, text, and quads.
- `symphonia-bundle-flac` and `symphonia-format-ogg` 0.6.1: Estimate byte positions from timestamps to reduce HTTP requests during seeks.
  The Ogg reader also skips other streams during a seek and reads all six bits of the Opus frame count. The two readers share the FLAC frame parser. The Ogg reader checks Opus packet lengths and Vorbis codebook sizes. The FLAC reader checks short reads. The decoder shares the predictor and sample conversion code across sample widths. The decoder uses 33 bits for the difference between two 32-bit samples.
  Navify gets tags and chapters from the server and seeks only to timestamps in seekable streams. Thus the readers keep no chapters or attachments, the Ogg reader keeps no tags, seeks to times and in other streams give an error, and the decoder has no MD5 check.
- `sctk-adwaita` 0.10.1: Use the GTK 3 theme for Wayland title bars. The GTK code comes from `pythoncrazy/weather-rs` at `85a02ee1` (MIT). Navify draws on the window thread and uses its Figtree font without GTK.
- `window_clipboard` 0.5.1: Use one X11 clipboard connection for the process. Before, each new window kept one more thread and X11 connection, and the X server refused new clients after about 230 windows.

Remove each patch when a compatible release provides the same behavior.
