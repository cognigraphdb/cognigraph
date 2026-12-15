#!/bin/sh
# Run with a prebuilt native_scale example and a writable scratch volume.
# Each process reopens the store. Only the first operation starts cold.
set -eu
binary=${1:?pass the path to the native_scale executable}
root=${2:?pass a scratch directory}
rows=${3:-100000}
max_resident=${4:-1536}
case "$rows" in 100000|1000000) ;; *) echo "Use 100000 or 1000000 rows" >&2; exit 2 ;; esac
case "$max_resident" in 0|384|768|1536) ;; *) echo "Invalid resident dimension limit" >&2; exit 2 ;; esac
case "$(uname -s)" in
  Darwin) timing=-l ;;
  Linux) timing=-v ;;
  *) echo "Use macOS or Linux with /usr/bin/time" >&2; exit 2 ;;
esac
export COPYFILE_DISABLE=1
for dimension in 0 384 768 1536; do
  for mode in paged resident; do
    if [ "$mode" = resident ] && [ "$dimension" -gt "$max_resident" ]; then
      echo "Skipping resident dimension $dimension (limit $max_resident)"
      continue
    fi
    (
      work=$(mktemp -d "$root/native-scale.XXXXXXXX")
      trap 'rm -rf -- "$work"' EXIT
      file="$work/db.redb"
      "$binary" seed "$file" "$mode" "$rows" "$dimension" 1
      /usr/bin/time "$timing" "$binary" measure "$file" "$mode" "$rows" "$dimension" 101
      if [ "$mode" = paged ] && [ "$dimension" -gt 0 ]; then
        /usr/bin/time "$timing" "$binary" points "$file" "$mode" "$rows" "$dimension" 2000
      fi
    )
  done
done
