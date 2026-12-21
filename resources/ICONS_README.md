# GlassWork App Icons

This directory should contain the application icons for each platform.

## Required Files

### macOS
- `icon.icns` - macOS icon bundle (contains all required sizes)
  - Sizes: 16x16, 32x32, 64x64, 128x128, 256x256, 512x512, 1024x1024

### Windows
- `icon.ico` - Windows icon file
  - Sizes: 16x16, 24x24, 32x32, 48x48, 64x64, 128x128, 256x256

### Linux
- `icons/` directory with PNG files at various sizes:
  - `16x16.png`
  - `24x24.png`
  - `32x32.png`
  - `48x48.png`
  - `64x64.png`
  - `128x128.png`
  - `256x256.png`
  - `512x512.png`

## Generating Icons

### From a source PNG (1024x1024 recommended)

#### macOS (.icns)
```bash
# Using iconutil (macOS only)
mkdir icon.iconset
sips -z 16 16   icon.png --out icon.iconset/icon_16x16.png
sips -z 32 32   icon.png --out icon.iconset/icon_16x16@2x.png
sips -z 32 32   icon.png --out icon.iconset/icon_32x32.png
sips -z 64 64   icon.png --out icon.iconset/icon_32x32@2x.png
sips -z 128 128 icon.png --out icon.iconset/icon_128x128.png
sips -z 256 256 icon.png --out icon.iconset/icon_128x128@2x.png
sips -z 256 256 icon.png --out icon.iconset/icon_256x256.png
sips -z 512 512 icon.png --out icon.iconset/icon_256x256@2x.png
sips -z 512 512 icon.png --out icon.iconset/icon_512x512.png
sips -z 1024 1024 icon.png --out icon.iconset/icon_512x512@2x.png
iconutil -c icns icon.iconset
rm -rf icon.iconset
```

#### Windows (.ico)
```bash
# Using ImageMagick
convert icon.png -define icon:auto-resize=256,128,64,48,32,24,16 icon.ico
```

#### Linux PNGs
```bash
# Using ImageMagick
for size in 16 24 32 48 64 128 256 512; do
  convert icon.png -resize ${size}x${size} icons/${size}x${size}.png
done
```

## Design Guidelines

- Use a clear, recognizable symbol
- Should work at small sizes (16x16)
- Use consistent colors with the app theme
- Consider both light and dark backgrounds
- Keep it simple - avoid fine details

## Current Icon

The GlassWork icon features:
- A gradient from blue (#3B82F6) to purple (#8B5CF6)
- Rounded corners (matching the app's design language)
- The letter "G" as the main symbol
- Dark background compatibility
