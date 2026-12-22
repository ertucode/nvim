#!/bin/bash

#!/bin/bash

BASE="$HOME/Downloads/PhonePhotos"

i=1
while [[ -e "$BASE-$i" ]]; do
  ((i++))
done

DEST="$BASE-$i"
mkdir -p "$DEST" || exit 1

echo "Saving photos to: $DEST"

adb shell 'find -L /sdcard/ -type f \( \
  -iname "*.jpg" -o \
  -iname "*.jpeg" -o \
  -iname "*.png" -o \
  -iname "*.heic" -o \
  -iname "*.heif" -o \
  -iname "*.webp" -o \
  -iname "*.gif" -o \
  -iname "*.dng" -o \
  -iname "*.bmp" -o \
  -iname "*.tiff" -o \
  -iname "*.avif" \
\) -print0' | while IFS= read -r -d '' file; do

  relative="${file#/sdcard/}"
  filename="${relative//\//_}"

  if [[ -e "$DEST/$filename" ]]; then
    echo "Skipping existing: $filename"
    continue
  fi

  adb pull "$file" "$DEST/$filename" </dev/null

done
