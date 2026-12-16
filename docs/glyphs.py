"""Put the glyphs of NAVIFY-GLYPHS.txt into lucide.ttf (needs fonttools, skia-pathops, and picosvg)."""
from pathlib import Path

import pathops
from fontTools.pens.cu2quPen import Cu2QuPen
from fontTools.pens.transformPen import TransformPen
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib import TTFont
from picosvg.svg_pathops import skia_path
from picosvg.svg_types import SVGPath

fonts = Path(__file__).parent.parent / "assets/fonts"
font = TTFont(fonts / "lucide.ttf")
order = font.getGlyphOrder()
for line in (fonts / "NAVIFY-GLYPHS.txt").read_text().splitlines():
    if line.startswith("#"):
        continue
    head, stroke, fill = map(str.strip, line.split("|"))
    code, _, grid, width = head.split()
    shape = pathops.OpBuilder()
    if stroke:
        path = skia_path(SVGPath(d=stroke).as_cmd_seq(), "nonzero")
        path.stroke(float(width), pathops.LineCap.BUTT_CAP, pathops.LineJoin.MITER_JOIN, 4)
        shape.add(path, pathops.PathOp.UNION)
    if fill:
        path = skia_path(SVGPath(d=fill).as_cmd_seq(), "evenodd")
        path.simplify(fix_winding=True)
        shape.add(path, pathops.PathOp.UNION)
    path = shape.resolve()
    path.simplify(fix_winding=True)
    pen, scale, name = TTGlyphPen(None), 1000 / float(grid), "nav" + code.upper()
    path.draw(TransformPen(Cu2QuPen(pen, 0.6, reverse_direction=True), (scale, 0, 0, -scale, 0, 1000)))
    font["glyf"][name] = glyph = pen.glyph()
    glyph.recalcBounds(font["glyf"])
    font["hmtx"][name] = (1000, glyph.xMin)
    order = [*dict.fromkeys([*order, name])]
    for table in font["cmap"].tables:
        table.cmap[int(code, 16)] = name
font.setGlyphOrder(order)
font.save(fonts / "lucide.ttf")
