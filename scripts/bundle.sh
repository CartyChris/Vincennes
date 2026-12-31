#!/bin/bash
# Builds dist/Vincennes.app (Apple silicon and Intel) and dist/Vincennes.zip.
# Set SIGN_IDENTITY to a "Developer ID Application" certificate to sign for distribution.
set -euo pipefail
cd "$(dirname "$0")/.."
export MACOSX_DEPLOYMENT_TARGET=14.0
scripts/core.sh --universal
swift build --package-path app -c release --arch arm64 --arch x86_64 --product Vincennes
binary=$(swift build --package-path app -c release --arch arm64 --arch x86_64 --show-bin-path)/Vincennes
rm -rf dist && mkdir -p dist/Vincennes.app/Contents/{MacOS,Helpers,Resources}
app=dist/Vincennes.app
cp "$binary" $app/Contents/MacOS/Vincennes
cp core/target/universal/vincennes $app/Contents/Helpers/vincennes
strip -x $app/Contents/MacOS/Vincennes $app/Contents/Helpers/vincennes
cp app/Info.plist $app/Contents/Info.plist
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion ${BUILD_NUMBER:-1}" $app/Contents/Info.plist
cp lab/vendor/LICENSES.md $app/Contents/Resources/Licences.md
swift scripts/icon.swift dist/AppIcon.iconset
iconutil -c icns dist/AppIcon.iconset -o $app/Contents/Resources/AppIcon.icns
stamp=--timestamp=none; [ -n "${SIGN_IDENTITY:-}" ] && stamp=--timestamp
# The helper runs the person's own tools, which the app's sandbox forbids, so it is signed without entitlements.
codesign --force --options runtime "$stamp" --identifier io.github.cartychris.vincennes.helper --sign "${SIGN_IDENTITY:--}" $app/Contents/Helpers/vincennes
codesign --force --options runtime "$stamp" --entitlements app/Vincennes.entitlements --sign "${SIGN_IDENTITY:--}" $app
codesign --verify --strict --verbose=2 $app
lipo -archs $app/Contents/MacOS/Vincennes
# Apple's model needs macOS 26. On 14 and 15 the app must still open, so the link has to be a weak one.
if otool -l $app/Contents/MacOS/Vincennes | grep -B2 "name .*FoundationModels" | grep -q "cmd LC_LOAD_DYLIB"; then echo "FoundationModels is linked in a way that stops the app on macOS 14" >&2; exit 1; fi
otool -L $app/Contents/MacOS/Vincennes | grep FoundationModels || echo "Built without Apple's model"
lipo -archs $app/Contents/Helpers/vincennes
$app/Contents/Helpers/vincennes version
(cd dist && ditto -c -k --sequesterRsrc --keepParent Vincennes.app Vincennes.zip && shasum -a 256 Vincennes.zip | tee Vincennes.zip.sha256)
du -sh $app dist/Vincennes.zip
