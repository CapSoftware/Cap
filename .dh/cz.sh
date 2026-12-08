#!/usr/bin/env bash
# cz.sh <cap-gpui> <work> <rows-file>: real Cap Notes meetings on a hosted Mac, one launch per row.
# Inputs are BlackHole devices; sox plays speech or room noise into "BlackHole 2ch" on a schedule.
# A row: name|mic|input kinds|default input|extra env|seconds|play plan
#   mic: auto | named:<device>
#   play plan: comma list of speech:<s> | noise:<s> | gap:<s> | pick:<device|auto> (the note's picker, (c) rows)
set -u
BIN=$1; W=$2; ROWS=$3
HERE=$(cd "$(dirname "$0")" && pwd); ROOT=$(cd "$HERE/.." && pwd)
MEET_SCRIPTS=$ROOT/scripts/ci/meetings; FIX=$ROOT/apps/desktop-gpui/tests/fixtures/meetings
mkdir -p "$W/audio"
RES=$W/result.txt
now() { python3 -c 'import time;print(f"{time.time():.3f}")'; }
note() { echo "$(date -u +%H:%M:%S)Z $*" | tee -a "$RES"; }
FF=${CZ_FFMPEG:?}
"$FF" -v error -y -i "$FIX/you.opus" -ac 2 -ar 48000 -c:a pcm_s16le "$W/audio/speech.wav"
"$FF" -v error -y -i "$FIX/others.opus" -ac 2 -ar 48000 -c:a pcm_s16le "$W/audio/speech2.wav"
sox -n -r 48000 -c 2 -b 16 "$W/audio/noise.wav" synth 120 whitenoise vol 0.0003
sox -n -r 48000 -c 2 -b 16 "$W/audio/toneA.wav" synth 90 sine 500 vol 0.3
sox -n -r 48000 -c 2 -b 16 "$W/audio/toneB.wav" synth 90 sine 1500 vol 0.3
python3 "$HERE/floors.py" "$W/audio" sox "$RES"
[ -f "$HERE/tick.py" ] && python3 "$HERE/tick.py" "$W/audio/tick.wav"
OUT0=$(SwitchAudioSource -t output -c)
M="$HOME/Library/Application Support/so.cap.desktop/transcription_models"
mkdir -p "$M"; for f in "$CAP_MEETINGS_MODELS"/*; do [ -e "$M/$(basename "$f")" ] || ln -s "$f" "$M/"; done
python3 "$MEET_SCRIPTS/stub_server.py" 8899 "$W/stub.jsonl" > /dev/null 2>&1 &
STUB=$!
sleep 1

play() { # <plan> <log>
  local pos=0 step kind secs
  IFS=',' read -ra steps <<< "$1"
  for step in "${steps[@]}"; do
    kind=${step%%:*}; secs=${step#*:}
    echo "$(now) $kind $secs" >> "$2"
    case $kind in
      speech) sox -q "$W/audio/speech.wav" -t coreaudio "BlackHole 2ch" trim "$pos" "$secs" 2>> "$R/sox.err"; pos=$((pos + secs)) ;;
      speech16) sox -q "$W/audio/speech2.wav" -t coreaudio "BlackHole 16ch" trim 0 "$secs" 2>> "$R/sox.err" ;;
      both) sox -q "$W/audio/speech.wav" -t coreaudio "BlackHole 2ch" trim "$pos" "$secs" 2>> "$R/sox.err" &
            sox -q "$W/audio/speech2.wav" -t coreaudio "BlackHole 16ch" trim "$pos" "$secs" 2>> "$R/sox.err"; wait; pos=$((pos + secs)) ;;
      tonesbg) sox -q "$W/audio/toneA.wav" -t coreaudio "BlackHole 2ch" trim 0 "$secs" 2>> "$R/sox.err" &
               sox -q "$W/audio/toneB.wav" -t coreaudio "BlackHole 16ch" trim 0 "$secs" 2>> "$R/sox.err" & ;;
      say2) sox -q "$W/audio/speech2.wav" -t coreaudio "BlackHole 2ch" trim "$pos" "$secs" 2>> "$R/sox.err"; pos=$((pos + secs)) ;;
      say16) sox -q "$W/audio/speech2.wav" -t coreaudio "BlackHole 16ch" trim "$pos" "$secs" 2>> "$R/sox.err"; pos=$((pos + secs)) ;;
      obs16) sox -q -t coreaudio "BlackHole 16ch" -c 2 "$OBS" trim 0 "$secs" 2>> "$R/sox.err" & ;;
      toneB) sox -q "$W/audio/toneB.wav" -t coreaudio "BlackHole 16ch" trim 0 "$secs" 2>> "$R/sox.err" & ;;
      sayb16) sox -q "$W/audio/speech2.wav" -t coreaudio "BlackHole 16ch" trim 0 "$secs" 2>> "$R/sox.err" & ;;
      tick16) sox -q "$W/audio/tick.wav" -t coreaudio "BlackHole 16ch" trim 0 "$secs" 2>> "$R/sox.err" & ;;
      toneA64) sox -q "$W/audio/toneA.wav" -t coreaudio "BlackHole 64ch" trim 0 "$secs" 2>> "$R/sox.err" & ;;
      noise) sox -q "$W/audio/noise.wav" -t coreaudio "BlackHole 2ch" trim 0 "$secs" 2>> "$R/sox.err" ;;
      bgf) IFS='/' read -r fname fdev fsecs <<< "$secs"
           dev="BlackHole ${fdev}ch"
           sox -q "$W/audio/$fname.wav" -t coreaudio "$dev" trim 0 "$fsecs" 2>> "$R/sox.err" &
           bp=$!
           sleep 0.8
           if ! kill -0 "$bp" 2> /dev/null; then
             wait "$bp"; rc=$?
             [ "$rc" -ne 0 ] && echo "the player for $fname on $dev exited $rc" >> "$R/VOID"
           fi
           echo "$fname $dev" > "$R/obs-expect.txt"
           sox -q -t coreaudio "$dev" -c 1 "$R/obs-$fname.wav" trim 0 3 2>> "$R/sox.err" & ;;
      toneA2) sox -q "$W/audio/toneA.wav" -t coreaudio "BlackHole 2ch" trim 0 "$secs" 2>> "$R/sox.err" & ;;
      lid) echo "$secs" > /tmp/dh-lid ;;
      gap) sleep "$secs" ;;
      shot) screencapture -x -t png "$R/shot-$secs.png" 2>> "$R/sox.err"; echo "$(now) shot-$secs done" >> "$2" ;;
      pick) echo "$secs" > "$W/pick-now.tmp" && mv "$W/pick-now.tmp" "$W/pick-now" ;;
    esac
  done
  echo "$(now) end" >> "$2"
}

while IFS='|' read -r name mic kinds def extra secs plan; do
  STORE_MIC=""; case $name in LT*) STORE_MIC="BlackHole 16ch" ;; TTLB*) STORE_MIC="BlackHole 2ch" ;; esac
  [ -z "$name" ] && continue
  case $name in \#*) continue ;; esac
  R=$W/$name; mkdir -p "$R/logs" "$R/data/meetings" "$R/data/rec"
  if [ "$mic" = auto ]; then micjson='{"kind":"auto"}'; else micjson="{\"kind\":\"named\",\"name\":\"${mic#named:}\"}"; fi
  heard=""; case $name in *heard16*) heard=', "heardInputs": ["BlackHole 16ch"]' ;; *heard64*) heard=', "heardInputs": ["BlackHole 64ch"]' ;; esac
  micjson="$micjson$heard"
  case $name in TTD*|D*|HC*) micjson="$micjson, \"sounds\": false" ;; esac
  case $name in *out16*) SwitchAudioSource -t output -s "BlackHole 16ch" > /dev/null ;; *out64*) SwitchAudioSource -t output -s "BlackHole 64ch" > /dev/null ;; *) SwitchAudioSource -t output -s "$OUT0" > /dev/null ;; esac
  echo "{\"enabled\": true, \"setupCompleted\": true, \"notifications\": {\"scheduled\": false, \"detected\": false, \"leadSecs\": 120}, \"transcription\": {\"engine\": \"local\", \"live\": true}, \"recording\": {\"microphone\": $micjson, \"keepAudio\": true}}" > "$R/data/meetings/settings.json"
  printf '%s' "{\"general_settings\":{\"hasCompletedOnboarding\":true,\"hasCompletedStartup\":true,\"enableNotifications\":false,\"enableTelemetry\":false,\"recordingCountdown\":0,\"serverUrl\":\"http://127.0.0.1:8899\"},\"auth\":{\"secret\":{\"api_key\":\"ci-test-key\"},\"user_id\":\"citestuser0001\",\"plan\":{\"upgraded\":true,\"manual\":false,\"last_checked\":$(date +%s)},\"organizations\":[]}$( [ -n "${STORE_MIC:-}" ] && printf ',\"recording_settings\":{\"micName\":\"%s\"}' "$STORE_MIC" )}" > "$R/data/store"
  [ -n "$def" ] && SwitchAudioSource -t input -s "$def" > /dev/null
  note "row $name: out=$(SwitchAudioSource -t output -c) inputs=[$(SwitchAudioSource -a -t input | tr '\n' ';')]"
  note "row $name: mic=$mic kinds=[$kinds] default_in=$(SwitchAudioSource -t input -c) extra=[$extra] secs=$secs plan=[$plan]"
  rm -f "$W/pick-now"
  case $name in SW*)
    mkdir -p "$R/data/documents/SW-broken-note-1" "$R/data/meetings/scratch-audio/SW-broken-note-1" "$R/data/meetings/scratch-audio/forgotten"
    printf '{ not a record' > "$R/data/documents/SW-broken-note-1/doc.json"
    for d in SW-broken-note-1 forgotten; do echo x > "$R/data/meetings/scratch-audio/$d/you.ogg"; touch -t 202601010000 "$R/data/meetings/scratch-audio/$d/you.ogg"; done ;;
  esac
  echo closed > /tmp/dh-lid
  # shellcheck disable=SC2086
  env CAP_GPUI_APP_DATA_DIR="$R/data" CAP_GPUI_RECORDINGS_DIR="$R/data/rec" CAP_GPUI_TAURI_STORE="$R/data/store" CAP_GPUI_NO_TRAY=1 \
    CAP_GPUI_LOCALE=en CAP_GPUI_TEST_SERVER_IS_CAP=1 NO_PROXY=127.0.0.1,localhost no_proxy=127.0.0.1,localhost \
    RUST_LOG=warn,cap_gpui=info,cap_desktop_gpui=info,cap_meetings=info,cap_recording=info \
    CAP_GPUI_LOG_DIR="$R/logs" CAP_GPUI_DOCS_OPEN=live CAP_GPUI_MEETING_INPUT_KIND="$kinds" CAP_GPUI_MEETING_PICK_FILE="$W/pick-now" \
    CAP_GPUI_AUTO_MEETING="$secs" CAP_GPUI_AUTO_MEETING_OUT="$R/summary.json" $extra \
    "$BIN" < /dev/null > "$R/app.out" 2> "$R/app.err" &
  P=$!
  python3 "$HERE/wait_for.py" recording "$P" "$R" 120
  echo "$(now) recording" > "$R/plan.txt"
  OBS="$R/obs16.wav"
  play "$plan" "$R/plan.txt" &
  PL=$!
  python3 "$HERE/wait_for.py" exit "$P" "$R" 360 || { note "row $name: app did not quit, killing"; kill -9 $P; }
  kill $PL 2> /dev/null; pkill -x sox 2> /dev/null
  python3 "$HERE/cz_row.py" "$R" | tee -a "$RES"
  case $name in SW*)
    for d in SW-broken-note-1 forgotten; do if [ -e "$R/data/meetings/scratch-audio/$d/you.ogg" ]; then k=KEPT; else k=DELETED; fi; echo "  sweep: scratch audio of $d: $k" | tee -a "$RES"; done
    sed 's/\x1b\[[0-9;]*m//g' "$R/app.out" | grep "deleted scratch audio\|could not be listed\|earlier meetings' audio" | cut -c1-220 | tee -a "$RES" ;;
  esac
  python3 "$HERE/level_check.py" "$R" "$FF" | tee -a "$RES"
  python3 "$HERE/levels.py" "$R" "$FF" | tee -a "$RES"
  case $name in TT*) python3 "$HERE/tones.py" "$R" "$FF" | tee -a "$RES" ;; W*) python3 "$HERE/energy.py" "$R" "$FF" | tee -a "$RES" ;; esac
  case $name in DN*) python3 "$HERE/dup.py" "$R" "$FF" | tee -a "$RES" ;; esac
  if [ -f "$R/obs16.wav" ]; then echo "  observer on BlackHole 16ch (a second reader, opened 1 s after the pick):" | tee -a "$RES"; python3 "$HERE/tones.py" "$R" "$FF" "$R/obs16.wav" | tee -a "$RES"; fi
  sleep 2
done < "$ROWS"
kill $STUB 2> /dev/null
sleep 10
mkdir -p "$W/crashreports"
for d in "$HOME/Library/Logs/DiagnosticReports" /Library/Logs/DiagnosticReports; do
  ls -la "$d" 2> /dev/null | tail -30 >> "$W/crashreports/listing.txt"
  find "$d" -maxdepth 2 -iname '*cap-gpui*' -exec cp {} "$W/crashreports/" \; 2> /dev/null
done
exit 0
