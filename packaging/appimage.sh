#!/bin/bash
# Linux: target/package/HeyraBench.AppImage, one file to download and open.
set -euo pipefail
cd "$(dirname "$0")/.."
DIR=target/HeyraBench.AppDir
rm -rf "$DIR" && mkdir -p "$DIR/usr/bin" target/package
cp target/release/heyra-bench-app "$DIR/usr/bin/heyra-bench"
strip "$DIR/usr/bin/heyra-bench"
cp packaging/heyra-bench.desktop "$DIR/heyra-bench.desktop"
cp packaging/heyra-bench.png "$DIR/heyra-bench.png"
mkdir -p "$DIR/usr/share/doc/heyra-bench"
cp LICENSE NOTICE app/assets/fonts/OFL-*.txt "$DIR/usr/share/doc/heyra-bench/"
# Some desktops don't have these; most do, and then their own are used.
mkdir -p "$DIR/usr/lib"
for lib in libxkbcommon.so.0 libxkbcommon-x11.so.0 libxcb-xkb.so.1; do
  cp -L "$(ldconfig -p | awk -v l="$lib" '$1 == l && /x86-64/ {print $NF; exit}')" "$DIR/usr/lib/$lib"
done
cat > "$DIR/AppRun" <<'RUN'
#!/bin/sh
here=$(dirname "$(readlink -f "$0")")
if ldd "$here/usr/bin/heyra-bench" 2>/dev/null | grep -q "not found"; then
  export LD_LIBRARY_PATH="$here/usr/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
fi
exec "$here/usr/bin/heyra-bench" "$@"
RUN
chmod +x "$DIR/AppRun"
TOOL=target/appimagetool
[[ -x $TOOL ]] || { curl -fsSLo "$TOOL" https://github.com/AppImage/appimagetool/releases/download/1.9.0/appimagetool-x86_64.AppImage && chmod +x "$TOOL"; }
ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "$TOOL" "$DIR" target/package/HeyraBench.AppImage
