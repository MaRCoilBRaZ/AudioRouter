# App & Tray Icons

All raster icons in this directory are generated from the single vector source [`icon.svg`](./icon.svg) ("Two Jacks": `#0F1B33` rounded square with two `#0B1528` sockets ringed in `#C9D2DE`).

Only the Windows-used icons (`32x32.png`, `128x128.png`, `128x128@2x.png`, `icon.ico`) and the two 32x32 tray icons (`tray-off.png`, `tray-on.png`) are retained in this folder.

## Commands used

App & Windows icons (generated via Tauri CLI, then non-Windows `android/`, `ios/`, `icon.icns`, `Square*.png`, `StoreLogo.png`, `64x64.png`, and `icon.png` removed):

```sh
cd app
npx tauri icon -o src-tauri/icons src-tauri/icons/icon.svg
```

System tray icons (32x32 8-bit RGBA PNGs generated via ImageMagick `magick`):

```powershell
# Off state (both jack rings silver #C9D2DE)
magick -background none -density 384 app/src-tauri/icons/icon.svg -resize 32x32 PNG32:app/src-tauri/icons/tray-off.png

# On state (left jack ring green #3DDC97, right jack ring silver #C9D2DE)
(Get-Content app/src-tauri/icons/icon.svg -Raw).Replace(
  'id="jack-left" cx="160" cy="256" r="60" fill="#0B1528" stroke="#C9D2DE"',
  'id="jack-left" cx="160" cy="256" r="60" fill="#0B1528" stroke="#3DDC97"'
) | magick -background none -density 384 svg:- -resize 32x32 PNG32:app/src-tauri/icons/tray-on.png
```
