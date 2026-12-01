#!/usr/bin/env bash
# bme.sh <cap-gpui> <work> <rows>: real Cap Notes meetings on a hosted Mac for the backup
# microphone echo question (P1-5).
# - the note's own microphone is fed exact zeros through the app's mic script (a noise-gated mic
#   while the person listens), for longer than the note;
# - the call (fixture "others" track, looped) plays to BlackHole 16ch, the default output, which
#   Cap's computer-audio tap records;
# - the backup microphone is BlackHole 2ch (told as built-in). A player whose bundle id is the
#   screen reader's (the tap leaves it out) plays into it the call room-coloured, <level> dB below
#   a -20 dBFS near voice, <lag> ms after the tap's view of the call, over a -74 dBFS noise floor.
#   Both players are one AUHAL binary started on one deadline; a noise burst 2 s into both files,
#   found live in the note's files, sets the copy's shift (a second burst at 8 s checks it); the
#   content starts 10 s into the files.
# rows: "name|backup 0/1|level dB|lag ms|speaks 0/1|seconds|colour 0/1[|call seconds]" joined by ';'
set -u
BIN=$1; W=$2; ROWS=$3
HERE=$(cd "$(dirname "$0")" && pwd); ROOT=$(cd "$HERE/.." && pwd)
FIX=$ROOT/apps/desktop-gpui/tests/fixtures/meetings
FF=${BME_FFMPEG:?}
mkdir -p "$W"
RES=$W/result.txt
note() { echo "$(date -u +%H:%M:%S)Z $*" | tee -a "$RES"; }
now_ms() { python3 -c 'import time;print(int(time.time()*1000))'; }

swiftc -O -o "$W/vo_play" "$HERE/vo_play.swift" 2>> "$W/swiftc.err"
APP="$W/VO Player.app"; mkdir -p "$APP/Contents/MacOS"; cp "$W/vo_play" "$APP/Contents/MacOS/vo_play"
cat > "$APP/Contents/Info.plist" <<'PL'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.apple.VoiceOver</string>
<key>CFBundleName</key><string>VO Player</string>
<key>CFBundleExecutable</key><string>vo_play</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>LSBackgroundOnly</key><true/>
</dict></plist>
PL
codesign --force -s - "$APP" 2>> "$W/swiftc.err"

M="$HOME/Library/Application Support/so.cap.desktop/transcription_models"
mkdir -p "$M"; for f in "$CAP_MEETINGS_MODELS"/*; do [ -e "$M/$(basename "$f")" ] || ln -s "$f" "$M/"; done

IFS=';' read -r -a LIST <<< "$ROWS"
for ROW in "${LIST[@]}"; do
  IFS='|' read -r name backup level lag speaks secs colour callsecs extra <<< "$ROW"
  [ -n "${callsecs:-}" ] || callsecs=$((secs - 10))
  [ -z "$name" ] && continue
  R=$W/$name; A=$R/audio; mkdir -p "$R/logs" "$R/data/meetings" "$R/data/rec" "$R/snap" "$A"
  python3 "$HERE/prep.py" "$FF" "$FIX" "$A" "$callsecs" "$level" "$colour" "$speaks" >> "$R/prep.txt" 2>&1
  "$FF" -v error -y -f lavfi -i anullsrc=r=48000:cl=mono -t $((secs + 30)) -f f32le -ar 48000 -ac 1 "$A/zeros.f32"
  # backup: 1 = the setting On (primary = zeros script), 0 = Off (primary = zeros script),
  # 2 = no backup and the room input (BlackHole 2ch) as the note's own, healthy microphone.
  MS="CAP_GPUI_AUTO_MEETING_MIC_SCRIPT=$R/mic_script.txt"
  case $backup in
    1) BK=', "backupMicrophone": "BlackHole 2ch"' ;;
    2) BK=', "microphone": {"kind": "named", "name": "BlackHole 2ch"}'; MS="BME_NO_SCRIPT=1" ;;
    *) BK='' ;;
  esac
  echo "{\"enabled\": true, \"setupCompleted\": true, \"notifications\": {\"scheduled\": false, \"detected\": false, \"leadSecs\": 120}, \"transcription\": {\"engine\": \"local\", \"live\": true}, \"recording\": {\"keepAudio\": true$BK}}" > "$R/data/meetings/settings.json"
  echo '{"general_settings":{"hasCompletedOnboarding":true,"hasCompletedStartup":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0}}' > "$R/data/store"
  printf '%s\n' "0 $A/zeros.f32" > "$R/mic_script.txt"
  : > "$R/marks.txt"; : > "$R/trig_call.txt"; : > "$R/trig_copy.txt"
  if [ "$backup" = 2 ]; then : > "$R/healthy"; fi
  note "row $name: backup=$backup level=$level lag=$lag speaks=$speaks secs=$secs callsecs=$callsecs colour=$colour extra=[${extra:-}] default_out=$(SwitchAudioSource -t output -c) default_in=$(SwitchAudioSource -t input -c)"
  sed 's/^/    prep: /' "$R/prep.txt" | tee -a "$RES"

  # Both players run before Cap, so the tap is built with the screen-reader one already playing.
  BME_LOG="$R/call.log" BME_NOISE=0 "$W/vo_play" "BlackHole 16ch" "$A/call.f32" "$R/trig_call.txt" $((secs + 120)) > /dev/null 2>&1 &
  CP=$!
  open -n --env BME_LOG="$R/vo.log" "$APP" --args "BlackHole 2ch" "$A/copy.f32" "$R/trig_copy.txt" $((secs + 120))
  sleep 3

  env CAP_GPUI_APP_DATA_DIR="$R/data" CAP_GPUI_RECORDINGS_DIR="$R/data/rec" CAP_GPUI_NO_TRAY=1 CAP_GPUI_LOCALE=en \
    RUST_LOG=warn,cap_gpui=info,cap_desktop_gpui=info,cap_meetings=info,cap_recording=info,cap_diarize=info,cap_meeting_platform=info \
    CAP_GPUI_LOG_DIR="$R/logs" CAP_GPUI_DOCS_OPEN=live \
    CAP_GPUI_AUTO_MEETING="$secs" CAP_GPUI_AUTO_MEETING_OUT="$R/summary.json" \
    "$MS" CAP_GPUI_AUTO_MEETING_MARKS="$R/marks.txt" \
    CAP_GPUI_MEETING_INPUT_KIND="BlackHole 2ch=builtin" ${extra:-} \
    "$BIN" < /dev/null > "$R/app.out" 2> "$R/app.err" &
  P=$!
  echo "$P" > "$R/app.pid"
  python3 "$HERE/wait_for.py" recording "$P" "$R" 120
  T_REC=$(now_ms)
  # Both players start 1.5 s in, on one deadline; 7 s in, the first burst in the two files sets
  # the copy's shift so the backup lands <lag> ms behind the system track.
  T0=$((T_REC + 1500))
  echo "start $T0" > "$R/trig_call.txt"; echo "start $T0" > "$R/trig_copy.txt"
  echo "recording_seen $T_REC start $T0" >> "$R/run.txt"
  python3 "$HERE/onset.py" align "$R" "$FF" "$T_REC" "$lag" &
  # Copies of the live transcript: before the switch, after it, and at Stop minus 1 s.
  python3 - "$R" "$T_REC" "$secs" <<'PY' &
import glob, os, shutil, sys, time
R, t_rec, secs = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
for at in sorted({a for a in (100, 125, 135, 145) if a < secs - 1} | {secs - 1}):
    time.sleep(max(0.0, (t_rec + at * 1000) / 1000 - time.time()))
    for f in glob.glob(os.path.join(R, "data", "**", "transcript.jsonl"), recursive=True):
        shutil.copy(f, os.path.join(R, "snap", f"t{at:03d}.jsonl"))
    open(os.path.join(R, "run.txt"), "a").write(f"snap t{at:03d} {int(time.time()*1000)}\n")
PY
  python3 "$HERE/wait_for.py" exit "$P" "$R" 900 || { note "row $name: app did not quit, killing"; kill -9 $P; }
  sleep 1
  kill "$CP" 2> /dev/null
  VP=$(sed -n 's/.*pid=\([0-9]*\).*/\1/p' "$R/vo.log" | head -1)
  [ -n "$VP" ] && kill "$VP" 2> /dev/null
  sleep 1
  sed 's/^/    call player: /' "$R/call.log" | tee -a "$RES"
  sed 's/^/    copy player: /' "$R/vo.log" | tee -a "$RES"
  python3 "$HERE/bme_row.py" "$R" "$FF" "$FIX/truth.json" > "$R/row.txt" 2>&1
  tee -a "$RES" < "$R/row.txt"
  rm -f "$A"/*.f32
  sleep 2
done
exit 0
