
from pathlib import Path
from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.pens.t2CharStringPen import T2CharStringPen
from fontTools.ttLib import TTFont

root = Path(__file__).resolve().parent
glyphs = [".notdef", "space", "A", "B"]
for extension, font_family in [("ttf", "WC9554 Local TrueType"), ("otf", "WC9554 Local OpenType")]:
    is_ttf = extension == "ttf"
    ps_name = font_family.replace(" ", "") + "-Regular"
    fb = FontBuilder(1000, isTTF=is_ttf)
    fb.setupGlyphOrder(glyphs)
    fb.setupCharacterMap({32:"space",65:"A",66:"B"})
    drawings = {}
    for name in glyphs:
        pen = TTGlyphPen(None) if is_ttf else T2CharStringPen(600,None)
        if name != "space":
            extra = 45 if name == "B" else 0
            pen.moveTo((70, 0))
            pen.lineTo((120, 610))
            pen.lineTo((340 + extra, 565))
            pen.lineTo((525, 0))
            pen.lineTo((395, 0))
            pen.lineTo((330, 280))
            pen.lineTo((205, 300))
            pen.lineTo((180, 0))
            pen.closePath()
        drawings[name] = pen.glyph() if is_ttf else pen.getCharString()
    if is_ttf:
        fb.setupGlyf(drawings)
    else:
        fb.setupCFF(ps_name, {"FullName":font_family + " Regular", "FamilyName":font_family, "Weight":"Regular"}, drawings, {})
    fb.setupHorizontalMetrics({n:(600,0 if n=="space" else 70) for n in glyphs})
    fb.setupHorizontalHeader(ascent=800,descent=-200)
    fb.setupNameTable({"familyName":font_family,"styleName":"Regular","uniqueFontIdentifier":ps_name,
                       "fullName":font_family+" Regular","psName":ps_name,"version":"Version 1.000",
                       "licenseDescription":"CC0 1.0; original synthetic diagnostic outlines",
                       "licenseInfoURL":"https://creativecommons.org/publicdomain/zero/1.0/"})
    fb.setupOS2(sTypoAscender=800,sTypoDescender=-200,usWinAscent=800,usWinDescent=200)
    fb.setupPost()
    # Fixed OpenType epoch values make the generated files reproducible.
    fb.font["head"].created = 3879370882
    fb.font["head"].modified = 3879370882
    fb.font.recalcTimestamp = False
    file = root/(ps_name+"."+extension)
    fb.save(file)
    with TTFont(file) as saved:
        assert ("glyf" if is_ttf else "CFF ") in saved
        assert saved["name"].getDebugName(1)==font_family
        assert set(saved.getBestCmap())=={32,65,66}
