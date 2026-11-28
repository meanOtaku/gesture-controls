"""Derive the NERV fonts GPUI needs: GPUI has no letter spacing and no horizontal squeeze, so both are baked in."""
import sys
from fontTools.ttLib import TTFont
dir = sys.argv[1]
def derive(source, family, squeeze=1.0, tracking_em=0.0, out=None):
    f = TTFont(f"{dir}/{source}")
    assert "glyf" in f, source
    upem = f["head"].unitsPerEm
    extra = round(tracking_em * upem)
    glyf, hmtx = f["glyf"], f["hmtx"]
    for name in f.getGlyphOrder():
        g = glyf[name]
        if g.isComposite():
            for c in g.components:
                c.x = round(c.x * squeeze)
        elif g.numberOfContours > 0:
            coords = g.coordinates
            for i in range(len(coords)):
                x, y = coords[i]
                coords[i] = (round(x * squeeze), y)
        adv, lsb = hmtx[name]
        hmtx[name] = (round(adv * squeeze) + (extra if adv > 0 else 0), round(lsb * squeeze))
    for g in glyf.glyphs.values():
        pass
    f["glyf"].glyphs  # keep loaded
    for name in f.getGlyphOrder():
        glyf[name].recalcBounds(glyf) if hasattr(glyf[name], "recalcBounds") else None
    f["hhea"].advanceWidthMax = max(a for a, _ in hmtx.metrics.values())
    if "GPOS" in f and squeeze != 1.0:
        del f["GPOS"]  # kerning is in unsqueezed units
    if "HVAR" in f: del f["HVAR"]
    style = "Regular"
    names = f["name"]
    for rec in list(names.names):
        if rec.nameID in (1, 3, 4, 6, 16, 17, 21, 22):
            names.removeNames(nameID=rec.nameID)
    ps = family.replace(" ", "")
    for nid, val in ((1, family), (2, style), (3, f"{ps}-{style}"), (4, family), (6, f"{ps}-{style}")):
        names.setName(val, nid, 3, 1, 0x409)
        names.setName(val, nid, 1, 0, 0)
    f["OS/2"].usWeightClass = 400
    f["OS/2"].fsSelection = (f["OS/2"].fsSelection & ~0b1100001) | 0b1000000
    f["head"].macStyle = 0
    f.save(f"{dir}/{out or ps + '.ttf'}")
    print("wrote", family)

derive("ShipporiMinchoB1-ExtraBold.ttf", "NERV Title", squeeze=0.66, tracking_em=-0.02)
derive("JetBrainsMono-Bold.ttf", "NERV Readout", squeeze=0.72, tracking_em=-0.02)
derive("LeagueGothic-Regular.ttf", "NERV Tall", tracking_em=0.05)
derive("LeagueGothic-Regular.ttf", "NERV Tall Wide", tracking_em=0.1)
derive("Oswald-Bold.ttf", "NERV Label", tracking_em=0.12)
derive("Oswald-Medium.ttf", "NERV Label Light", tracking_em=0.06)
derive("JetBrainsMono-Bold.ttf", "NERV Mono Wide", tracking_em=0.18)
derive("JetBrainsMono-Bold.ttf", "NERV Mono Bold")
derive("JetBrainsMono-Regular.ttf", "NERV Mono")
derive("ShipporiMinchoB1-ExtraBold.ttf", "NERV Mincho", tracking_em=0.1)
