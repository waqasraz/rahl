#!/usr/bin/env python3
"""Cross-check our Quran text (KFGQPC, quran.com `text_qpc_hafs`) against an
independent source (Tanzil Uthmani, quran.com `quran/verses/uthmani`).

    quran-build fetch --pages all          # caches data/api/tanzil_uthmani.json
    python3 tools/check_text.py data

1. Letters: every ayah must have the same words with the same letters once
   harakat, waqf signs and spelling conventions (hamza seats, alef forms)
   are set aside.
2. Harakat: per letter, the marks are compared. The two texts encode some
   marks differently (e.g. sukun), so the mapping is learned from the data;
   a pairing used for under 2 % of a mark's occurrences is reported.

Both lists of known, reviewed differences are below. Anything else fails
(exit status 1). The two sources come from different projects, so agreement
means a wrong letter or haraka would have to be wrong in both.
"""
import collections
import glob
import json
import sys
import unicodedata as ud
from pathlib import Path

# Letters: ayahs where the Madinah Mushaf's spelling legitimately differs.
KNOWN_LETTER_DIFFS = {
    "15:7",   # لَّوۡمَا is one word in the Mushaf; Tanzil writes لَّوْ مَا
    "27:20",  # مَالِيَ is one word in the Mushaf; Tanzil writes مَا لِىَ
    "36:22",  # وَمَالِيَ, same as 27:20
}

# Harakat: rare (ours, Tanzil) mark pairings reviewed as encoding conventions.
# Keys are sorted mark strings.
KNOWN_MARK_PAIRS = {
    # Tanzil seats the hamza of أٓ on a tatweel (ـَٔا): ٱلۡأٓخِرَةِ, لَأٓيَٰتٖ, لِأٓدَمَ ...
    ("ۡ", "َْٔ"),
    ("َ", "ََٔ"),
    ("ِ", "َِٔ"),
    ("َّ", "ََّٔ"),
    # 52:37 ٱلۡمُصَۜيۡطِرُونَ: small seen above (ours) vs below (Tanzil).
    ("َ", "َۣ"),
}

DIGITS = set("٠١٢٣٤٥٦٧٨٩0123456789 ـ")
# Signs that are not letters or harakat: waqf marks, rub el hizb, sajdah,
# small high seen/meem/etc. that one text may attach elsewhere.
SIGNS = set("ۖۗۘۙۚۛۜ۞۩")
LETTER_NORM = {
    "ٱ": "ا", "أ": "ا", "إ": "ا", "آ": "ا", "ى": "ي", "ی": "ي", "ۀ": "ه",
    "ة": "ه", "ؤ": "و", "ئ": "ي", "ء": "", "ٰ": "", "ۥ": "", "ۦ": "",
}


def is_mark(c):
    return ud.category(c) in ("Mn", "Me", "Cf") or c in "ٰۥۦ"


def skeleton(text):
    out = []
    for c in text:
        if c in DIGITS or c in SIGNS or ud.category(c) in ("Mn", "Me", "Cf"):
            continue
        out.append(LETTER_NORM.get(c, c))
    return [w for w in "".join(out).split() if w]


def clusters(word):
    """Base letters with their marks; signs and digits dropped."""
    cl = []
    for c in word:
        if c in DIGITS or c in SIGNS:
            continue
        if is_mark(c):
            if cl:
                cl[-1][1].append(c)
        else:
            cl.append([c, []])
    return cl


def name(marks):
    return "+".join(ud.name(c).replace("ARABIC ", "").lower() for c in marks) or "none"


def main():
    data = Path(sys.argv[1] if len(sys.argv) > 1 else "data")
    ours = {}
    for f in glob.glob(str(data / "api/pages/p*.json")):
        for v in json.load(open(f, encoding="utf-8")):
            ours[v["id"]] = (v["verse_key"], v["text_qpc_hafs"])
    tz_path = data / "api/tanzil_uthmani.json"
    if not tz_path.exists():
        sys.exit(f"{tz_path} missing: run `quran-build fetch`")
    tanzil = {v["id"]: v["text_uthmani"] for v in json.load(open(tz_path, encoding="utf-8"))["verses"]}

    failures = 0
    if len(ours) != 6236 or len(tanzil) != 6236:
        print(f"FAIL ayah count: ours {len(ours)}, Tanzil {len(tanzil)}")
        failures += 1

    # 1. Letters.
    letter_diffs = set()
    for i in sorted(set(ours) & set(tanzil)):
        key, text = ours[i]
        a, b = skeleton(text), skeleton(tanzil[i])
        if a != b:
            letter_diffs.add(key)
            if key not in KNOWN_LETTER_DIFFS:
                diff = [(x, y) for x, y in zip(a, b) if x != y][:3]
                print(f"FAIL letters {key}: {len(a)} vs {len(b)} words, first differences {diff}")
                failures += 1
    for key in sorted(KNOWN_LETTER_DIFFS - letter_diffs):
        print(f"note: known letter difference {key} no longer present (data changed?)")

    # 2. Harakat, per letter, for words whose letters line up.
    pairs = collections.Counter()
    where = collections.defaultdict(list)
    compared = 0
    for i in sorted(set(ours) & set(tanzil)):
        key, text = ours[i]
        a = [w for w in text.split() if clusters(w)]
        b = [w for w in tanzil[i].split() if clusters(w)]
        if len(a) != len(b):
            continue  # covered by the letter check
        for wi, (x, y) in enumerate(zip(a, b), 1):
            cx, cy = clusters(x), clusters(y)
            if len(cx) != len(cy):
                continue
            for (_, mx), (_, my) in zip(cx, cy):
                k = ("".join(sorted(mx)), "".join(sorted(my)))
                pairs[k] += 1
                compared += 1
                if len(where[k]) < 3:
                    where[k].append(f"{key} word {wi} {x}")
    by_ours = collections.defaultdict(list)
    for (a, b), n in pairs.items():
        by_ours[a].append((n, b))
    rare = 0
    for a, lst in by_ours.items():
        lst.sort(reverse=True)
        top = lst[0][0]
        for n, b in lst[1:]:
            if n < top * 0.02:
                rare += 1
                if (a, b) not in KNOWN_MARK_PAIRS:
                    print(f"FAIL harakat: ours {name(a)} vs Tanzil {name(b)} ({n}x), e.g. {'; '.join(where[(a, b)])}")
                    failures += 1

    print(
        f"check_text: {len(ours)} ayahs; letters differ in {len(letter_diffs)} "
        f"(known {len(letter_diffs & KNOWN_LETTER_DIFFS)}); {compared} letters' harakat compared, "
        f"{rare} rare pairings; {failures} failures"
    )
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
