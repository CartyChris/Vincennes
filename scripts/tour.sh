#!/bin/bash
# Opens the built app in Practice mode and saves a picture of each screen in dist/shots.
set -uo pipefail
cd "$(dirname "$0")/.."
mkdir -p dist/shots
app=${1:-dist/Vincennes.app}
"$app/Contents/MacOS/Vincennes" --practice --tour > dist/tour.log 2> dist/tour.err &
pid=$!
( sleep 600; kill $pid 2>/dev/null ) & guard=$!
seen=0
while kill -0 $pid 2>/dev/null; do
  while IFS= read -r line; do
    set -- $line
    [ "$1" = SHOT ] && { screencapture -x -o -l "$3" "dist/shots/$2.png" || screencapture -x "dist/shots/$2.png"; }
    seen=$((seen + 1))
  done < <(tail -n +$((seen + 1)) dist/tour.log)
  sleep 0.3
done
kill $guard 2>/dev/null
cat dist/tour.log; tail -40 dist/tour.err
grep -q '^TOUR done' dist/tour.log && grep -q '^TOUR build done' dist/tour.log && grep -q '^TOUR arena done' dist/tour.log && [ "$(ls dist/shots | wc -l)" -ge 24 ] \
  && grep -q '^TOUR refine done' dist/tour.log && grep -q '^TOUR relay done' dist/tour.log
