#!/usr/bin/env bash
# probe_linux.sh <work>: the two microphones exist and each carries only what is played into it.
set -uo pipefail
W=$1; HERE=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$W/home"
source "$HERE/pulse_setup.sh" "$W"
export HOME=$W/home
asoundrc_b "$HOME/.asoundrc"
pactl list short sources
echo "== arecord -L"; arecord -L | head -40
ffmpeg -v error -i "$HERE/speech.ogg" -t 30 -ac 1 -ar 48000 -f s16le "$W/speech.raw"
lvl() { ffmpeg -v info -f s16le -ar 48000 -ac 1 -i "$1" -af volumedetect -f null - 2>&1 | grep -o "mean_volume: .*"; }
for sink in micsinkA micsinkB; do
  pacat --playback --device=$sink --raw --format=s16le --rate=48000 --channels=1 < "$W/speech.raw" &
  pp=$!
  sleep 2
  for pcm in default jack; do
    timeout 4 arecord -q -D $pcm -f S16_LE -r 48000 -c 1 -d 3 "$W/rec-$sink-$pcm.wav" 2> "$W/rec-$sink-$pcm.err"
    echo "play->$sink record $pcm: $(ffmpeg -v info -i "$W/rec-$sink-$pcm.wav" -af volumedetect -f null - 2>&1 | grep -o 'mean_volume: .*') $(head -c 200 "$W/rec-$sink-$pcm.err")"
  done
  kill $pp 2> /dev/null; wait $pp 2> /dev/null
done
