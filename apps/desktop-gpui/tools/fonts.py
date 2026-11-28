import sys
from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont
src, out = sys.argv[1], sys.argv[2]
def load(name):
    f = TTFont(f"{src}/{name}"); f.flavor = None; return f
jobs = [
  ("Oswald-subset.woff2", {"wght": 500}, "Oswald-Medium.ttf"),
  ("Oswald-subset.woff2", {"wght": 700}, "Oswald-Bold.ttf"),
  ("JetBrainsMono-subset.woff2", {"wght": 400}, "JetBrainsMono-Regular.ttf"),
  ("JetBrainsMono-subset.woff2", {"wght": 700}, "JetBrainsMono-Bold.ttf"),
  ("LeagueGothic-subset.woff2", {"wdth": 100}, "LeagueGothic-Regular.ttf"),
  ("ShipporiMinchoB1-ExtraBold-subset.woff2", None, "ShipporiMinchoB1-ExtraBold.ttf"),
]
for name, axes, target in jobs:
    f = load(name)
    if "fvar" in f:
        present = {a.axisTag for a in f["fvar"].axes}
        print(name, "axes", present)
        f = instantiateVariableFont(f, {k: v for k, v in (axes or {}).items() if k in present} | {t: None for t in []}, updateFontNames=True) if axes else f
        if "fvar" in f:
            f = instantiateVariableFont(f, {a.axisTag: a.defaultValue for a in f["fvar"].axes})
    f.save(f"{out}/{target}")
    print("wrote", target, f["name"].getDebugName(1), f["name"].getDebugName(2))
