#!/bin/bash

BASE="$HOME/Downloads/PhonePhotos"

i=1
while [[ -e "$BASE-$i" ]]; do
  ((i++))
done

DEST="$BASE-$i"
mkdir -p "$DEST" || exit 1

adb shell content query \
  --uri content://media/external/images/media \
  --projection _data |
  sed -n 's/^Row: [0-9]* _data=//p' |
  sed 's|/[^/]*$||' |
  sort -u |
  while IFS= read -r dir; do

    echo "Scanning: $dir"

    adb shell "find $(printf "'%s'" "${dir//\'/\'\\\'\'}") -maxdepth 1 -type f \( \
      -iname '*.jpg' -o \
      -iname '*.jpeg' -o \
      -iname '*.png' -o \
      -iname '*.heic' -o \
      -iname '*.heif' -o \
      -iname '*.webp' -o \
      -iname '*.gif' -o \
      -iname '*.dng' -o \
      -iname '*.bmp' -o \
      -iname '*.tiff' -o \
      -iname '*.avif' \
    \) -print0" </dev/null |
    while IFS= read -r -d '' file; do

      relative="${file#/storage/emulated/0/}"
      relative="${relative#/sdcard/}"
      filename="${relative//\//_}"

      if [[ -e "$DEST/$filename" ]]; then
        echo "Skipping existing: $filename"
        continue
      fi

      adb pull "$file" "$DEST/$filename" </dev/null

    done

  done

echo "Finished: $DEST"
