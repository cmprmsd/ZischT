#!/usr/bin/env bash
# Regenerate patches/ from the commits on upstream's `local` branch above the pin.
#
# After an upstream update (new pin), the series is rebuilt like this:
#   1. apply 0001…0016 to the new pin on a fresh `local` (git am --3way) and
#      resolve conflicts by hand. 0001…0013 and 0015 (the package version on
#      the About page and in --version) are hand-written; 0014 (logo files)
#      comes from branding/build.py and 0016 (the glyph U+E500 in the bundled
#      Roboto fonts) from branding/patch_font_glyph.py: if upstream changed
#      those files, run the generator again instead (branding/README.md);
#   2. do NOT apply 0017 "Say ZischT in the interface" nor 0022 "Say ZischT
#      in the last interface texts": they are generated, 0022 from rules added
#      later, so the regenerated 0017 holds both and 0022 is dropped.
#      Run scripts/rebrand.py instead, read build/rebrand/unrewritten.txt
#      (must be empty: classify each new literal in scripts/rebrand-rules.toml),
#      the "matched nothing" warnings (rules whose literal upstream changed),
#      build/rebrand/stale-tests.txt (tests still asserting an old wording:
#      add a [[string]] rule for the test literal, or a [[test_fragment_ok]]
#      entry when it asserts nothing shown) and the new entries of
#      build/rebrand/rewritten.txt, then commit as ZischT <zischt@localhost>
#      with the same message;
#   3. the regeneration check must then pass, with 0017 the last commit:
#        scripts/rebrand.py --check --from <font commit (0016)> --strict
#      (it rebuilds the text from the commit below 0017 and fails on any
#      difference, unclassified literal, dead [[string]] or [[file]] rule or stale test
#      literal; plain --check on the finished tree only confirms that nothing
#      is left to rewrite);
#   4. apply 0018 and later except 0022, which are hand-written and come after 0017 (git
#      am --3way, from patches/). They change files 0017 touched, so the
#      --from check no longer passes on the finished tree (repeat it on a
#      checkout of the 0017 commit, with --root); run plain --check there.
#      Their new texts must say ZischT already. The MCP User-Agent in 0024
#      has rules too, so the regenerated 0017 already changes that line;
#   5. run this script last: it deletes patches/*.patch and exports the whole
#      series anew, so every patch must be a commit on `local` by then.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
pin="$(tr -d '[:space:]' < "$root/upstream.lock")"

if [[ -n "$(git -C "$root/upstream" status --porcelain)" ]]; then
    echo "upstream/ has uncommitted changes; commit them first" >&2
    exit 1
fi
rm -f "$root"/patches/*.patch
git -C "$root/upstream" format-patch -q --zero-commit --no-signature -N \
    -o "$root/patches" "${pin}..local"
# A binary file change carries the new content and, as a second hunk, the
# old content (for reverse application). git am needs only the first, and
# the old contents of the replaced logo pictures would make the series some
# 20 MB larger, so the second hunk is dropped. This relies on no line outside
# a binary hunk starting with "literal " or "delta " right after one (base85
# data lines contain no space).
for f in "$root"/patches/*.patch; do
    awk '
        state == 0 { print; if ($0 == "GIT binary patch") state = 1; next }
        state == 1 { print; if ($0 == "") state = 2; next }
        state == 2 { if ($0 ~ /^(literal|delta) /) { state = 3; next } state = 0; print; next }
        state == 3 { if ($0 == "") state = 0; next }
    ' "$f" > "$f.tmp" && mv "$f.tmp" "$f"
done
ls "$root/patches"
