# ZischT logo files

The mark is a slanted "ZT" monogram: a white Z whose top stroke runs on into
the crossbar of a T, the T's stem in pink (`#FF4D8D`), on a dark rounded
square (`#14161F`) for the app icon. Chosen on 2026-12-21 (draft C,
`zischt-mark-draft.svg`, drawn by `render-draft.py`).

Everything here except the two draft files is written by `build.py` from one
set of geometry definitions (polygons in a 512-unit design space, slanted by
10 degrees with the slant baked into the coordinates):

| File | What |
|---|---|
| `mark.svg` | app icon: two-colour monogram on the dark ground |
| `glyph.svg` | monogram alone, one colour, 24x24 icon box (the terminal tints it) |
| `wordmark-light.svg`, `wordmark-dark.svg` | monogram + "ZischT", light letters for dark backgrounds and dark letters for light ones |
| `drive.svg` | Drive panel icon (a storage drive), 24x24 |
| `loading/0..11.svg` | 12-frame loading loop: speed streaks running past the monogram |
| `out/zischt-<size>.png` | app icon rasters 16 to 512 px (installed in the hicolor theme by the package) |

**The PNG files are drawn by `build.py` with Pillow, not converted from the
SVG files.** There is no SVG renderer on the build host or in the build
image, so the script draws each raster from the same polygons it writes into
the SVGs; the two cannot drift apart. The SVG files are checked by the
terminal's own renderer (resvg) in headless screenshots.

The SVGs use only `<polygon>` and `<path>` with solid fills (no transforms,
gradients, masks, filters, CSS or `<use>`), and no text: the word "ZischT" is
drawn as outlines, so no font is needed.

## Regenerate

```sh
python3 branding/build.py                                   # files here
python3 branding/build.py --upstream upstream               # and the logo files in the Warp checkout
python3 branding/build.py --sheet build/branding-check/sheet.png   # review sheet
```

Needs Python 3 and Pillow (on the host; the build image has no Pillow).
`--upstream` writes the files at their existing paths in the checkout; commit
them there on branch `local` and re-export the patches
(`scripts/export-patches.sh`). A few of those files start from the pinned
upstream version (read with `git show <pin>:<path>`), so the run gives the
same result each time.

## What goes where in the terminal

The terminal draws most icons *tinted*: it takes coverage from the red
channel of the rendered SVG and paints it in a colour chosen by the caller.
Tinted files are therefore drawn in white, in one colour.

| Checkout path (under `app/`) | Shown as | Now |
|---|---|---|
| `assets/bundled/svg/warp-drive.svg` | `Icon::Agent` (the agent's avatar), `Icon::Warp`, the Drive search filter | glyph, tinted |
| `assets/bundled/svg/warp-3.svg` | `Icon::Oz`, slash commands | glyph, tinted |
| `assets/bundled/svg/warp-2.svg` | a slash command (16x12 box) | glyph, tinted |
| `assets/bundled/svg/warp.svg` | `Icon::WarpDrive` (Drive panel button, "save to Drive") | drive icon, tinted |
| `assets/bundled/svg/ambient-agent-mode.svg` | `Icon::AmbientAgentMode` (cloud agents) | cloud with the glyph cut out, tinted |
| `assets/bundled/svg/warp-logo-neutral.svg` | watermark on the get-started pane | glyph at 15 % opacity, tinted |
| `assets/bundled/svg/warp-loading-0..11.svg` | `Icon::Warping0..11` (not used by any code at the pin) | loading frames, tinted |
| `assets/bundled/svg/warp-logo-light.svg`, `-dark.svg` | sign-in screens (own colours); `-light` also as `Icon::WarpLogoLight` (onboarding, tinted) | two-colour glyph |
| `assets/bundled/svg/warp-logo-with-light-title.svg`, `-dark-title.svg` | About page (own colours) | wordmarks |
| `assets/bundled/svg/referral-{backpack,hydroflask,keycaps,notebook,tshirt}.svg` | referral page merchandise | Warp's mark removed from the item |
| `channels/oss/icon/no-padding/512x512.png`, `icon.ico` | app icon (bundle metadata; Windows resource) | mark |
| `assets/bundled/png/{local,dev,blue}.png` | macOS dock icons of other channels | mark |
| `assets/async/png/...` launch and marketing pictures, onboarding screenshots of the left panel | modals, onboarding | neutral ZischT pictures / drawn stand-ins of the same size |
