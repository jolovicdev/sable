"""Writes a copy of an Inter TTF with tabular figures as the default glyphs, under a new family name."""
import sys
from fontTools.ttLib import TTFont

src, dst, family, style = sys.argv[1:5]
font = TTFont(src)
subst = {}
gsub = font["GSUB"].table
for rec in gsub.FeatureList.FeatureRecord:
    if rec.FeatureTag != "tnum":
        continue
    for idx in rec.Feature.LookupListIndex:
        lookup = gsub.LookupList.Lookup[idx]
        for st in lookup.SubTable:
            if st.LookupType == 7:
                st = st.ExtSubTable
            if hasattr(st, "mapping"):
                subst.update(st.mapping)
if not subst:
    sys.exit("no tnum substitutions found")
changed = 0
for table in font["cmap"].tables:
    for code, glyph in list(table.cmap.items()):
        if glyph in subst:
            table.cmap[code] = subst[glyph]
            changed += 1
for rec in font["name"].names:
    if rec.nameID in (1, 16):
        rec.string = family
    elif rec.nameID == 4:
        rec.string = f"{family} {style}" if style != "Regular" else family
    elif rec.nameID == 6:
        rec.string = f"{family.replace(' ', '')}-{style}"
font.save(dst)
print(f"{dst}: {len(subst)} substitutions, {changed} cmap entries remapped")
