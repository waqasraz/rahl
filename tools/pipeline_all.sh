#!/bin/sh
set -e
cd "$(dirname "$0")/.."
echo "== fetch"; cargo run -q --release -p quran-build -- fetch --pages all 2>&1 | grep -vE "^(warning|\s*\||\s*-->|\s*=|$)" | tail -3
echo "== build"; cargo run -q --release -p quran-build -- build --pages all --out out/pack_all 2>&1 | grep -vE "^(warning|\s*\||\s*-->|\s*=|$)" | tail -5
echo "== hadith"; for size in "600 800" "480 800"; do set -- $size; out=$(cargo run -q --release -p quran-build -- hadith --width $1 --height $2 --out out/pack_all 2>&1) || { printf '%s\n' "$out" | tail -5; exit 1; }; printf '%s\n' "$out" | tail -1; done
echo "== verify"; cargo run -q --release -p quran-build -- verify --pack out/pack_all --out out/verify_all 2>&1 | grep -vE "^(warning|\s*\||\s*-->|\s*=|$)" > out/verify_all.log; tail -3 out/verify_all.log; grep -c notdef out/verify_all.log || true
echo "== dump"; cargo run -q --release -p quran-build -- dump-shaping --pages all --out out/shaping_all.json 2>&1 | tail -1
echo "== harfbuzz"; uv run -q --with uharfbuzz tools/verify_hb.py out/shaping_all.json data 2>&1 | tail -5
echo "== text"; python3 tools/check_text.py data
echo "== audit"; cargo run -q --release -p quran-build -- audit --pack out/pack_all --out out/audit 2>&1 | grep -vE "^(warning|\s*\||\s*-->|\s*=|$)" > out/audit.log; grep -E "^(  |audit|QUL|mode A|marks|largest)" out/audit.log
echo "== done"
