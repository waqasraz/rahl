#!/bin/sh
set -e
cd "$(dirname "$0")/.."
echo "== fetch"; cargo run -q --release -p quran-build -- fetch --pages all 2>&1 | grep -vE "^(warning|\s*\||\s*-->|\s*=|$)" | tail -3
echo "== build"; out=$(cargo run -q --release -p quran-build -- build --pages all --out out/pack_all 2>&1) || { printf '%s\n' "$out" | tail -5; exit 1; }; printf '%s\n' "$out" | grep -vE "^(warning|\s*\||\s*-->|\s*=|$)" | tail -5
echo "== hadith"; for size in "600 800" "480 800"; do set -- $size; out=$(cargo run -q --release -p quran-build -- hadith --width $1 --height $2 --out out/pack_all 2>&1) || { printf '%s\n' "$out" | tail -5; exit 1; }; printf '%s\n' "$out" | tail -1; done
echo "== verify"; cargo run -q --release -p quran-build -- verify --pack out/pack_all --out out/verify_all > out/verify_all.log 2>&1 || { tail -5 out/verify_all.log; exit 1; }; tail -2 out/verify_all.log
echo "== dump"; cargo run -q --release -p quran-build -- dump-shaping --pages all --out out/shaping_all.json 2>&1 | tail -1
echo "== harfbuzz"; uv run -q --with uharfbuzz tools/verify_hb.py out/shaping_all.json data 2>&1 | tail -5
echo "== text"; python3 tools/check_text.py data
echo "== audit"; cargo run -q --release -p quran-build -- audit --pack out/pack_all --out out/audit > out/audit.log 2>&1 || { grep -E "^(  |FAIL|Error)" out/audit.log | tail -20; exit 1; }; grep -E "^(  |audit|QUL|quran-qcf4|mode A|marks|largest)" out/audit.log
echo "== done"
