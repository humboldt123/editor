#!/bin/sh
# Build Cutout.app into target/ (with --install: put it in /Applications and
# point the terminal commands at it).
set -e
cd "$(dirname "$0")/.."
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
cargo build --release --locked -p cutout -p cutout-editor
APP=target/Cutout.app
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/cutout target/release/cutout-editor "$APP/Contents/MacOS/"
cp mac/Cutout.icns "$APP/Contents/Resources/"
cat > "$APP/Contents/Info.plist" <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>Cutout</string>
<key>CFBundleDisplayName</key><string>Cutout</string>
<key>CFBundleIdentifier</key><string>info.vivime.cutout</string>
<key>CFBundleExecutable</key><string>cutout-editor</string>
<key>CFBundleIconFile</key><string>Cutout</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$VERSION</string>
<key>CFBundleVersion</key><string>$VERSION</string>
<key>LSMinimumSystemVersion</key><string>12.0</string>
<key>LSApplicationCategoryType</key><string>public.app-category.video</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
P
codesign --force --sign - "$APP/Contents/MacOS/cutout"
codesign --force --sign - "$APP"
codesign --verify --strict "$APP"
echo "built $APP $VERSION"
if [ "$1" = "--install" ]; then
  rm -rf /Applications/Cutout.app
  mv "$APP" /Applications/Cutout.app
  mkdir -p "$HOME/.cargo/bin"
  for b in cutout cutout-editor; do ln -sf "/Applications/Cutout.app/Contents/MacOS/$b" "$HOME/.cargo/bin/$b"; done
  echo "installed /Applications/Cutout.app"
fi
