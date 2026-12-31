#!/usr/bin/env python3
"""Makes kanji.txt: python3 make.py kanjidic2.xml.gz > kanji.txt"""
import gzip
import sys
import xml.etree.ElementTree as ElementTree


def hiragana(text):
    return "".join(chr(ord(c) - 0x60) if "ァ" <= c <= "ヶ" else c for c in text)


for kanji in ElementTree.parse(gzip.open(sys.argv[1])).getroot().iter("character"):
    said = {}
    for reading in kanji.iter("reading"):
        if reading.get("r_type") in ("ja_on", "ja_kun"):
            # "た.べる": what comes after the kanji is often written out, but not always.
            text = hiragana(reading.text).replace("-", "")
            said[text.split(".")[0]] = said[text.replace(".", "")] = True
    for name in kanji.iter("nanori"):
        said[hiragana(name.text).replace("-", "").replace(".", "")] = True
    if said:
        print(kanji.findtext("literal") + " ".join(s for s in said if s))
