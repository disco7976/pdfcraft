# SXPDF app icon

<img src="sxpdf.svg" alt="SXPDF app icon: a quill pen writing on a sheet of parchment" width="128">

**Subject:** a dark feather quill writing on a warm parchment sheet. The sheet's lower-right corner
curls up, four lines of handwriting are already on it, and the quill's nib touches the end of the
fifth line beside a small ink dot.

**Style:** flat, with a light halo round the quill so it reads on dark taskbars and docks. No tile:
the sheet itself is the shape.

**Palette:**

| Colour | Hex | Used for |
|---|---|---|
| Parchment | `#F4E4BC` | the sheet |
| Parchment shade | `#DCC48C` | the curled corner |
| Edge | `#7A4E24` | the sheet's outline |
| Ink | `#4A2E16` | the handwriting and the ink dot |
| Quill | `#24212E` | the feather and nib |
| Quill highlight | `#8C86A6` | the shaft and the splits in the vane |
| Halo | `#FBF6E6` | the outline round the quill |

Nightly builds use the same drawing on cool grey-blue paper (`#DCE4F0`, `#AFC0D8`, edge `#34507A`).

**Small sizes:** `sxpdf-small.svg` is drawn for 16, 20 and 24 px: the sheet and the quill's
silhouette only, without the handwriting, with heavier outlines and a broader quill.

**Provenance:** original work for SXPDF, written by hand as SVG primitives (no tracing, no
third-party material). Licence: [LICENSE.txt](LICENSE.txt) (`MIT OR Apache-2.0`, like the repo).

## Files

| File | What it is |
|---|---|
| `sxpdf.svg` | the master vector for 32 px and up |
| `sxpdf-small.svg` | the master vector for 16-24 px |
| `sxpdf-1024.png` | 1024 px on Apple's grid (an 824 px body on a transparent 1024 canvas); the runtime Dock icon on macOS |
| `sxpdf.icns` | macOS icon (16-1024 px, PNG entries) |
| `sxpdf.ico` | Windows icon: 16, 20, 24, 32, 40, 48, 64 and 128 px as 32-bit bitmaps, 256 px as PNG; embedded in the exe by `apps/pdfcraft/build.rs` |
| `sxpdf-nightly*` | the same set for nightly builds |
| `pdfcraft-document.svg` | Windows PDF file icon master: a Lucide document outline, red badge and outlined PDF lettering; no font dependency |
| `pdfcraft-document.ico` | Windows PDF file icon (16-256 px), embedded as resource 2 in the exe |
| `hicolor/<n>x<n>/apps/ai.storyteller.pdfcraft.png` | Linux hicolor theme, 16-512 px; the 256 px one is the runtime icon on Windows and Linux |
| `hicolor/scalable/apps/ai.storyteller.pdfcraft.svg` | Linux scalable icon (copy of `sxpdf.svg`) |

The hicolor file name follows the desktop app id `ai.storyteller.pdfcraft`, an internal identifier
kept from the upstream project (it is never shown).

Where it shows: `apps/pdfcraft/src/main.rs` sets the window icon (Dock, taskbar, Alt-Tab, launcher);
`packaging/linux/ai.storyteller.pdfcraft.desktop` names the hicolor icon.

Windows PDF files use resource 2 (`"sxpdf.exe",-2`) when SXPDF is chosen as the default reader; the
app keeps resource 1. The document outline is adapted from Lucide `file-text` 1.49.0 (ISC); its
badge and outlined lettering are original (`MIT OR Apache-2.0`), covered by
[LICENSE-document.txt](LICENSE-document.txt).

## Regenerate

```sh
packaging/icons.sh        # needs resvg and python3 (stdlib only)
cargo xtask assets        # then update the sha256 values in ATTRIBUTION.toml and run with --write
```
