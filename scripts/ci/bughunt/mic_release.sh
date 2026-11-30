#!/usr/bin/env bash
# mic_release.sh <cap-gpui binary> <work dir>: what happens to a note's microphone when the main
# window is closed (it releases the app's shared microphone feed) before or during a note.
# A steady tone plays into the microphone the whole time, so every stretch of exact zeros in the
# note's microphone track is audio the note lost. After Stop, the sound server is asked which
# recording streams the app still holds.
set -uo pipefail
BIN=$1; WORK=$2
HERE=$(cd "$(dirname "$0")" && pwd)
MODELS=${CAP_MEETINGS_MODELS:?models dir}
mkdir -p "$WORK"
epoch() { python3 -c 'import time;print(int(time.time()*1000))'; }

export DISPLAY=:93
Xvfb $DISPLAY -screen 0 1920x1080x24 -nolisten tcp > "$WORK/xvfb.log" 2>&1 &
pulse_dir=$(mktemp -d)
pulseaudio -n --daemonize=yes --exit-idle-time=-1 \
  -L "module-native-protocol-unix socket=$pulse_dir/native auth-anonymous=1" \
  -L "module-null-sink sink_name=room sink_properties=device.description=Room" \
  -L "module-null-sink sink_name=micsink sink_properties=device.description=MicFeed" \
  -L "module-remap-source master=micsink.monitor source_name=mic source_properties=device.description=Mic"
export PULSE_SERVER=unix:$pulse_dir/native
for _ in $(seq 40); do pactl info > /dev/null 2>&1 && break; sleep 0.25; done
pactl set-default-sink room; pactl set-default-source mic
# A steady 440 Hz tone at about -14 dBFS into the microphone for the whole job.
ffmpeg -v error -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=3000" -af volume=0.2 \
  -f f32le -ac 1 -ar 48000 - | pacat --playback --device=micsink --raw --format=float32le --rate=48000 --channels=1 &
TONE=$!
openbox > "$WORK/openbox.log" 2>&1 &
sleep 1

streams() { # <label> <pid> <file>: the app's recording streams on the sound server
  local n
  n=$(pactl list source-outputs 2> /dev/null | grep -c "application.process.id = \"$2\"")
  echo "$1 app_recording_streams=$n $(epoch)" >> "$3"
}

run_case() { # <case> <close main at s, or -> <note start at s> <note stop at s>
  local C=$1 CLOSE=$2 START=$3 STOP=$4
  local R=$WORK/$C; mkdir -p "$R/home" "$R/data/meetings"
  local M=$R/home/.local/share/so.cap.desktop/transcription_models
  mkdir -p "$M"; for f in "$MODELS"/*; do ln -s "$f" "$M/"; done
  echo '{"enabled": true, "setupCompleted": true, "transcription": {"engine": "local", "live": true}}' > "$R/data/meetings/settings.json"
  echo '{"general_settings":{"hasCompletedOnboarding":true,"hasCompletedStartup":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0},"recording_settings":{"micName":"default"},"hotkeys":{"hotkeys":{"toggleMeetingNotes":{"code":"KeyY","meta":false,"ctrl":true,"alt":true,"shift":false}}}}' > "$R/data/store"
  env HOME="$R/home" CAP_GPUI_APP_DATA_DIR="$R/data" CAP_GPUI_NO_TRAY=1 \
    RUST_LOG=warn,cap_gpui=info,cap_meetings=info,cap_recording=info \
    "$BIN" < /dev/null > "$R/app.log" 2>&1 &
  local P=$! t0
  t0=$(epoch)
  : > "$R/marks.txt"
  echo "launch $t0" >> "$R/marks.txt"
  local at=0
  wait_until() { python3 -c "import time;time.sleep(max(0,($t0+$1*1000)/1000-time.time()))"; }
  for step in $(printf '%s\n' "close:$CLOSE" "start:$START" "stop:$STOP" | grep -v ':-$' | sort -t: -k2 -n); do
    local what=${step%%:*} when=${step##*:}
    wait_until "$when"
    streams "before-$what" "$P" "$R/marks.txt"
    case $what in
      close) wmctrl -F -c Cap; echo "close $(epoch)" >> "$R/marks.txt" ;;
      start) xdotool key ctrl+alt+y; echo "start $(epoch)" >> "$R/marks.txt" ;;
      stop) xdotool key ctrl+alt+y; echo "stop $(epoch)" >> "$R/marks.txt" ;;
    esac
  done
  for s in 5 15 30; do
    wait_until $((STOP + s)); streams "after-stop+${s}s" "$P" "$R/marks.txt"
  done
  pactl list source-outputs > "$R/source-outputs.txt" 2>&1
  wmctrl -l > "$R/windows.txt" 2>&1
  kill $P; sleep 2; kill -9 $P 2> /dev/null
  python3 "$HERE/gaps.py" "$R" | tee "$R/gaps.txt"
}

keep_case() { # <case> <keepAudio at start> <keepAudio set mid-note>: where the note's audio ends up
  local C=$1 FROM=$2 TO=$3
  local R=$WORK/$C; mkdir -p "$R/home" "$R/data/meetings"
  local M=$R/home/.local/share/so.cap.desktop/transcription_models
  mkdir -p "$M"; for f in "$MODELS"/*; do ln -s "$f" "$M/"; done
  echo "{\"enabled\": true, \"setupCompleted\": true, \"transcription\": {\"engine\": \"local\", \"live\": true}, \"recording\": {\"keepAudio\": $FROM}}" > "$R/data/meetings/settings.json"
  echo '{"general_settings":{"hasCompletedOnboarding":true,"hasCompletedStartup":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0}}' > "$R/data/store"
  env HOME="$R/home" CAP_GPUI_APP_DATA_DIR="$R/data" CAP_GPUI_NO_TRAY=1 \
    RUST_LOG=warn,cap_gpui=info,cap_meetings=info \
    CAP_GPUI_AUTO_MEETING=25 CAP_GPUI_AUTO_MEETING_LINGER=40 CAP_GPUI_AUTO_MEETING_OUT="$R/summary.json" \
    CAP_GPUI_BH_KEEP_AUDIO_AT="8:$TO" \
    "$BIN" < /dev/null > "$R/app.log" 2>&1 &
  local P=$!
  : > "$R/marks.txt"
  for _ in $(seq 600); do grep -qa "CAP_GPUI_AUTO_MEETING: recording" "$R/app.log" && break; sleep 0.2; done
  sleep 15; echo "mid-note audio files:" >> "$R/marks.txt"; (cd "$R/data" && find . -name '*.ogg' | sort) >> "$R/marks.txt"
  for _ in $(seq 600); do grep -qa "CAP_GPUI_AUTO_MEETING: drained" "$R/app.log" && break; sleep 0.2; done
  sleep 30
  echo "after the note finished:" >> "$R/marks.txt"; (cd "$R/data" && find . -name '*.ogg' | sort) >> "$R/marks.txt"
  local doc; doc=$(find "$R/data" -name doc.json | head -1)
  echo "doc.json meeting.audio: $(python3 -c "import json,sys;d=json.load(open('$doc'));print(json.dumps((d.get('meeting') or {}).get('audio')))" 2>&1)" >> "$R/marks.txt"
  echo "doc.json flags: $(python3 -c "import json,sys;d=json.load(open('$doc'));print({k:v for k,v in d.items() if k not in ('meeting','title','id')})" 2>&1)" >> "$R/marks.txt"
  kill $P; sleep 2; kill -9 $P 2> /dev/null
  python3 "$HERE/gaps.py" "$R" > "$R/gaps.txt"
  cat "$R/marks.txt"
}

CASES=${BH_CASES:-mic keep}
if [[ " $CASES " == *" mic "* ]]; then
# Control: main window open all along.
run_case open-all-along - 12 42
# The main window closed 15 s into the note.
run_case close-during-note 27 12 57
# The main window closed before the note starts.
run_case closed-before-note 8 16 46
# Control for the leak check: main window closed, no note at all.
run_case closed-no-note 8 - 20
fi
if [[ " $CASES " == *" keep "* ]]; then
keep_case keep-turned-on false true
keep_case keep-turned-off true false
keep_case keep-control-off false false
fi
kill $TONE 2> /dev/null
for c in "$WORK"/*/marks.txt; do echo "== $c"; cat "$c"; done
for c in "$WORK"/*/gaps.txt; do echo "== $c"; cat "$c"; done
grep -h "meeting microphone\|microphone feed\|releasing the microphone\|NoCallbacks\|No audio is arriving" "$WORK"/*/app.log | head -60
