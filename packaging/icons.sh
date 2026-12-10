#!/usr/bin/env bash
# Regenerate the SXPDF app icons from the hand-authored masters assets/app-icon/sxpdf.svg (32 px
# and up) and assets/app-icon/sxpdf-small.svg (16-24 px: sheet and quill only, heavier outlines).
# The Windows PDF file icon (pdfcraft-document.svg/.ico) is unchanged and not regenerated here.
#
# Needs: resvg (cargo install resvg) and python3 (stdlib only, for the .ico and .icns). The
# outputs are committed, so building and packaging never need these tools. After running it,
# update the sha256 values in ATTRIBUTION.toml, then `cargo xtask assets --write`.
#
#   packaging/icons.sh
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DIR="$ROOT/assets/app-icon"
ID="ai.storyteller.pdfcraft"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

command -v resvg >/dev/null || { echo "error: resvg not found (cargo install resvg)" >&2; exit 1; }

# Nightly: the same drawing on cool grey-blue paper, so the two channels are told apart.
for name in sxpdf sxpdf-small; do
  sed -e 's/#F4E4BC/#DCE4F0/g' -e 's/#DCC48C/#AFC0D8/g' -e 's/#7A4E24/#34507A/g' "$DIR/$name.svg" >"$TMP/$name-nightly.svg"
  cp "$DIR/$name.svg" "$TMP/$name.svg"
done

# macOS icons follow Apple's grid: an 824 px body centred on a transparent 1024 canvas, the same
# drawing with a wider viewBox (512 / (824 / 1024) = 636.3).
for name in sxpdf sxpdf-small sxpdf-nightly sxpdf-small-nightly; do
  sed 's/viewBox="0 0 512 512"/viewBox="-62.1 -62.1 636.2 636.2"/' "$TMP/$name.svg" >"$TMP/$name-mac.svg"
done

# master SIZE [stable|nightly] [mac]: the master drawn at SIZE px.
master() {
  local small="" night="" mac=""
  [[ "$1" -le 24 ]] && small="-small"
  [[ "${2:-}" == nightly ]] && night="-nightly"
  [[ "${3:-}" == mac ]] && mac="-mac"
  echo "$TMP/sxpdf$small$night$mac.svg"
}
render() {
  local src="$1" size="$2" out="$3"
  resvg -w "$size" -h "$size" "$src" "$out" </dev/null
}

# 1024 px PNGs on Apple's grid (also the runtime Dock icon on macOS, see apps/pdfcraft/src/main.rs).
render "$(master 1024 stable mac)" 1024 "$DIR/sxpdf-1024.png"
render "$(master 1024 nightly mac)" 1024 "$DIR/sxpdf-nightly-1024.png"
# 256 px nightly PNG: the Linux nightly tar's icon and the runtime icon of a nightly elsewhere.
render "$(master 256 nightly)" 256 "$DIR/sxpdf-nightly.png"

# Linux hicolor theme (hicolor/256x256 is also the runtime icon on Windows and Linux).
for s in 16 24 32 48 64 96 128 256 512; do
  mkdir -p "$DIR/hicolor/${s}x${s}/apps"
  render "$(master "$s")" "$s" "$DIR/hicolor/${s}x${s}/apps/$ID.png"
done
mkdir -p "$DIR/hicolor/scalable/apps"
cp "$DIR/sxpdf.svg" "$DIR/hicolor/scalable/apps/$ID.svg"

# Windows .ico: 32-bit BMP entries below 256 px (every icon reader takes them) and a PNG 256 px
# entry. The document icon has its own resource in the exe; the app icon is the first/default.
ico() {
  python3 - "$@" <<'PY'
import struct, sys, zlib
out, pngs = sys.argv[1], sys.argv[2:]

def rgba(png):
    """Decodes resvg's output: 8-bit RGBA, not interlaced."""
    pos, idat, w, h = 8, b"", 0, 0
    while pos < len(png):
        n, kind = struct.unpack(">I4s", png[pos:pos + 8])
        body = png[pos + 8:pos + 8 + n]
        if kind == b"IHDR":
            w, h, depth, colour, _, _, lace = struct.unpack(">IIBBBBB", body)
            assert (depth, colour, lace) == (8, 6, 0), "expected 8-bit RGBA, not interlaced"
        elif kind == b"IDAT":
            idat += body
        pos += 12 + n
    raw, stride, rows, prev = zlib.decompress(idat), w * 4, [], bytearray(w * 4)
    for y in range(h):
        f, line = raw[y * (stride + 1)], bytearray(raw[y * (stride + 1) + 1:(y + 1) * (stride + 1)])
        for i in range(stride):
            a = line[i - 4] if i >= 4 else 0
            b, c = prev[i], (prev[i - 4] if i >= 4 else 0)
            if f == 1: line[i] = (line[i] + a) & 255
            elif f == 2: line[i] = (line[i] + b) & 255
            elif f == 3: line[i] = (line[i] + (a + b) // 2) & 255
            elif f == 4:
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                line[i] = (line[i] + (a if pa <= pb and pa <= pc else b if pb <= pc else c)) & 255
        rows.append(bytes(line))
        prev = line
    return w, h, rows

def bmp(png):
    w, h, rows = rgba(png)
    pixels = b"".join(bytes(px for i in range(0, len(r), 4) for px in (r[i + 2], r[i + 1], r[i], r[i + 3])) for r in reversed(rows))
    mask = bytes(((w + 31) // 32) * 4 * h)  # all opaque: the alpha channel decides
    return struct.pack("<IiiHHIIiiII", 40, w, h * 2, 1, 32, 0, len(pixels) + len(mask), 0, 0, 0, 0) + pixels + mask

blobs = []
for p in pngs:
    data = open(p, "rb").read()
    w, h = struct.unpack(">II", data[16:24])
    blobs.append((w, h, data if w >= 256 else bmp(data)))
head = struct.pack("<HHH", 0, 1, len(blobs))
entries, body, offset = b"", b"", 6 + 16 * len(blobs)
for w, h, b in blobs:
    entries += struct.pack("<BBBBHHII", w % 256, h % 256, 0, 0, 1, 32, len(b), offset)
    body += b
    offset += len(b)
open(out, "wb").write(head + entries + body)
PY
}
ICO_SIZES=(16 20 24 32 40 48 64 128 256)
for channel in stable nightly; do
  pngs=()
  for s in "${ICO_SIZES[@]}"; do
    render "$(master "$s" "$channel")" "$s" "$TMP/$channel-$s.png"
    pngs+=("$TMP/$channel-$s.png")
  done
  name=sxpdf
  [[ "$channel" == nightly ]] && name=sxpdf-nightly
  ico "$DIR/$name.ico" "${pngs[@]}"
done

# macOS .icns: PNG entries on Apple's grid, written directly (no iconutil needed).
for channel in stable nightly; do
  args=()
  for entry in icp4:16 icp5:32 icp6:64 ic07:128 ic08:256 ic09:512 ic10:1024 ic11:32 ic12:64 ic13:256 ic14:512; do
    kind="${entry%%:*}" s="${entry#*:}"
    # The @2x entries ic11 and ic12 stand for 16 and 32 px: drawn as those sizes are.
    drawn="$s"
    case "$kind" in ic11) drawn=16 ;; ic12) drawn=32 ;; esac
    render "$(master "$drawn" "$channel" mac)" "$s" "$TMP/$channel-$kind.png"
    args+=("$kind" "$TMP/$channel-$kind.png")
  done
  name=sxpdf
  [[ "$channel" == nightly ]] && name=sxpdf-nightly
  python3 - "$DIR/$name.icns" "${args[@]}" <<'PY'
import struct, sys
out, rest = sys.argv[1], sys.argv[2:]
body = b"".join(kind.encode() + struct.pack(">I", 8 + len(d)) + d for kind, d in ((rest[i], open(rest[i + 1], "rb").read()) for i in range(0, len(rest), 2)))
open(out, "wb").write(b"icns" + struct.pack(">I", 8 + len(body)) + body)
PY
done
echo "icons written to $DIR"
