#!/usr/bin/env bash
# pulse_setup.sh <work dir>: (source it) a Pulse server with a "room" sink (computer audio) and
# two microphones, micA (the default source) and micB, each the monitor of its own null sink
# (micsinkA / micsinkB) remapped as a real source. ALSA "default" records micA; ALSA "jack" is
# pointed at micB by asoundrc_b (cpal lists only ALSA's built-in PCM names and the cards).
WORKDIR=$1
pulse_dir=$(mktemp -d)
pulseaudio -n --daemonize=yes --exit-idle-time=-1 \
  -L "module-native-protocol-unix socket=$pulse_dir/native auth-anonymous=1" \
  -L "module-null-sink sink_name=room sink_properties=device.description=Room" \
  -L "module-null-sink sink_name=micsinkA sink_properties=device.description=MicFeedA" \
  -L "module-null-sink sink_name=micsinkB sink_properties=device.description=MicFeedB" \
  -L "module-remap-source master=micsinkA.monitor source_name=micA source_properties=device.description=MicA" \
  -L "module-remap-source master=micsinkB.monitor source_name=micB source_properties=device.description=MicB" \
  -L "module-combine-sink sink_name=micboth slaves=micsinkA,micsinkB"
export PULSE_SERVER=unix:$pulse_dir/native
for _ in $(seq 40); do pactl info > /dev/null 2>&1 && break; sleep 0.25; done
pactl set-default-sink room; pactl set-default-source micA
asoundrc_b() { # <file>
  printf 'pcm.!jack {\n  type pulse\n  device "micB"\n}\nctl.!jack {\n  type pulse\n}\n' > "$1"
}
