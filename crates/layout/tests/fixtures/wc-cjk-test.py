"""Builds wc-cjk-test.ttf: a tiny stand-in for a CJK font in layout tests, whose ideographs and
full-width punctuation all advance one em (a box inked 0.1-0.9 em). Run: python wc-cjk-test.py"""
from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen

CHARS = "中国汉字书他你再好瑞甲见说关于通知文本日语" + "，。、；：！？）》」』】〕〉（《「『【〔〈"

def box(x0, x1):
    pen = TTGlyphPen(None)
    pen.moveTo((x0, -120)); pen.lineTo((x0, 880)); pen.lineTo((x1, 880)); pen.lineTo((x1, -120)); pen.closePath()
    return pen.glyph()

fb = FontBuilder(1000, isTTF=True)
fb.setupGlyphOrder([".notdef", "full"])
fb.setupCharacterMap({ord(c): "full" for c in CHARS})
fb.setupGlyf({".notdef": box(50, 450), "full": box(100, 900)})
fb.setupHorizontalMetrics({".notdef": (500, 50), "full": (1000, 100)})
fb.setupHorizontalHeader(ascent=880, descent=-120)
fb.setupNameTable({"familyName": "Wc CJK Test", "styleName": "Regular"})
fb.setupOS2(sTypoAscender=880, sTypoDescender=-120, usWinAscent=880, usWinDescent=120, ulCodePageRange1=1 << 18)
fb.setupPost()
fb.save("wc-cjk-test.ttf")
