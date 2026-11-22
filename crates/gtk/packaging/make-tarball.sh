#!/bin/sh
# Lays out a release of the GTK app as an install prefix and packs it:
#   make-tarball.sh <fragbook binary> <version> <output directory>
# The tarball holds fragbook-<version>/ with bin/fragbook and share/ (the desktop entry, the
# MIME type, the icons, and the license, which the GPL asks to go with the binary). Extracted
# into ~/.local or /usr/local and followed by `update-mime-database <prefix>/share/mime` and
# `update-desktop-database <prefix>/share/applications`, it adds Fragbook to the menu and opens
# .dem files with it. The binary also runs from the extracted folder as it is.
set -eu

binary=$1
version=$2
output=$3
here=$(dirname "$0")
app_id=io.github.dachshund7.Fragbook
root="$output/fragbook-$version"

rm -rf "$root"
install -D -m 755 "$binary" "$root/bin/fragbook"
install -D -m 644 "$here/$app_id.desktop" "$root/share/applications/$app_id.desktop"
install -D -m 644 "$here/$app_id.xml" "$root/share/mime/packages/$app_id.xml"
install -D -m 644 "$here/../../../LICENSE.txt" "$root/share/licenses/fragbook/LICENSE.txt"
# The app's icons are in its resource too, under the same layout as hicolor's
for icon in "$here"/../data/icons/*/apps/"$app_id"*; do
  [ -e "$icon" ] || continue
  size=$(basename "$(dirname "$(dirname "$icon")")")
  install -D -m 644 "$icon" "$root/share/icons/hicolor/$size/apps/$(basename "$icon")"
done

tar -C "$output" -czf "$output/fragbook-$version-x86_64-linux.tar.gz" "fragbook-$version"
echo "$output/fragbook-$version-x86_64-linux.tar.gz"
