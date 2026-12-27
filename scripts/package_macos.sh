#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PILOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
DIST_DIR="$PILOT_DIR/dist/macos"
APP_NAME="VieNeu Studio"
APP_BUNDLE="$DIST_DIR/${APP_NAME}.app"
DMG_PATH="$PILOT_DIR/dist/VieNeu-Studio-macOS-arm64.dmg"

echo "==> [1/4] Building Rust release binary..."
cargo build --release --manifest-path "$PILOT_DIR/Cargo.toml"

echo "==> [2/4] Assembling ${APP_NAME}.app bundle..."
rm -rf "$DIST_DIR"
mkdir -p "$APP_BUNDLE/Contents/MacOS" "$APP_BUNDLE/Contents/Resources/tts_worker"

cp "$PILOT_DIR/target/release/vieneu-pilot-mac" "$APP_BUNDLE/Contents/MacOS/vieneu-pilot-mac"
chmod +x "$APP_BUNDLE/Contents/MacOS/vieneu-pilot-mac"
cp "$PILOT_DIR/tts_worker/server.py" "$APP_BUNDLE/Contents/Resources/tts_worker/server.py"

cat > "$APP_BUNDLE/Contents/Info.plist" <<'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key>
    <string>VieNeu Studio</string>
    <key>CFBundleDisplayName</key>
    <string>VieNeu Studio</string>
    <key>CFBundleIdentifier</key>
    <string>com.vieneu.pilot.studio</string>
    <key>CFBundleVersion</key>
    <string>0.1.0</string>
    <key>CFBundleShortVersionString</key>
    <string>0.1.0</string>
    <key>CFBundleExecutable</key>
    <string>vieneu-pilot-mac</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>LSMinimumSystemVersion</key>
    <string>13.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
</dict>
</plist>
EOF

# Include 1-click runtime installer for fresh Mac machines
cat > "$DIST_DIR/Install-Runtime-Mac.command" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
echo "=== Cai dat VieNeu-TTS Local Runtime cho macOS ==="
PY_BIN=""
for cand in /opt/homebrew/bin/python3.12 /opt/homebrew/bin/python3.11 /usr/local/bin/python3.12 python3; do
  if command -v "$cand" >/dev/null 2>&1; then
    PY_BIN="$(command -v "$cand")"
    break
  fi
done
if [ -z "$PY_BIN" ]; then
  echo "Chua co Python 3.12. Cai Homebrew + python@3.12 + ffmpeg truoc: brew install python@3.12 ffmpeg"
  exit 1
fi
APP_SUPPORT="$HOME/Library/Application Support/VieNeuStudio"
mkdir -p "$APP_SUPPORT"
"$PY_BIN" -m venv "$APP_SUPPORT/.venv"
"$APP_SUPPORT/.venv/bin/pip" install --upgrade pip vieneu
echo "=== Hoan tat! Ban co the mo VieNeu Studio.app ngay bay gio ==="
read -p "Nhan Enter de dong..."
EOF
chmod +x "$DIST_DIR/Install-Runtime-Mac.command"

# Ad-hoc sign so macOS Apple Silicon launches cleanly
codesign --force --deep --sign - "$APP_BUNDLE" >/dev/null 2>&1 || true

echo "==> [3/4] Creating Applications symlink & DMG..."
ln -s /Applications "$DIST_DIR/Applications"
rm -f "$DMG_PATH"
hdiutil create -volname "$APP_NAME" -srcfolder "$DIST_DIR" -ov -format UDZO "$DMG_PATH"

echo "==> [4/4] Done!"
ls -lh "$DMG_PATH"
