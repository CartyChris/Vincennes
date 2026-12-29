#!/bin/bash
# Builds dist/Vincennes.app (Apple silicon and Intel) and dist/Vincennes.zip.
# Set SIGN_IDENTITY to a "Developer ID Application" certificate to sign for distribution.
set -euo pipefail
cd "$(dirname "$0")/.."
export MACOSX_DEPLOYMENT_TARGET=14.0
scripts/core.sh --universal
swift build --package-path app -c release --arch arm64 --arch x86_64 --product Vincennes
binary=$(swift build --package-path app -c release --arch arm64 --arch x86_64 --show-bin-path)/Vincennes
rm -rf dist && mkdir -p dist/Vincennes.app/Contents/{MacOS,Resources}
app=dist/Vincennes.app
cp "$binary" $app/Contents/MacOS/Vincennes
strip -x $app/Contents/MacOS/Vincennes
cp app/Info.plist $app/Contents/Info.plist
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion ${BUILD_NUMBER:-1}" $app/Contents/Info.plist
cp lab/vendor/LICENSES.md $app/Contents/Resources/Licences.md
swift scripts/icon.swift dist/AppIcon.iconset
iconutil -c icns dist/AppIcon.iconset -o $app/Contents/Resources/AppIcon.icns
stamp=--timestamp=none; [ -n "${SIGN_IDENTITY:-}" ] && stamp=--timestamp
codesign --force --options runtime "$stamp" --entitlements app/Vincennes.entitlements --sign "${SIGN_IDENTITY:--}" $app
codesign --verify --strict --verbose=2 $app
lipo -archs $app/Contents/MacOS/Vincennes
(cd dist && ditto -c -k --sequesterRsrc --keepParent Vincennes.app Vincennes.zip && shasum -a 256 Vincennes.zip | tee Vincennes.zip.sha256)
du -sh $app dist/Vincennes.zip
