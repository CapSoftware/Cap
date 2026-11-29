#!/usr/bin/env bash
# linux-mic.sh setup|unplug|replug|stim: a microphone that can be unplugged at the sound server.
# A null sink "capmic" whose monitor is the default source; the stimulus tone plays into capmic.
# Unplug unloads the sink (its monitor source disappears; no module-rescue-streams is loaded, so
# the capture stream is killed rather than moved), replug loads it again and makes it default.
state=/tmp/linux-mic.id
case $1 in
  setup|replug)
    id=$(pactl load-module module-null-sink sink_name=capmic sink_properties=device.description=CapMic)
    echo "$id" > "$state"
    pactl set-default-source capmic.monitor
    echo "loaded capmic module $id" ;;
  unplug)
    pactl unload-module "$(cat "$state")" && echo "unloaded capmic module $(cat "$state")"
    pactl list short sources ;;
  stim)
    nohup ffmpeg -nostdin -loglevel error -re -f lavfi -i "sine=f=440:d=95" -f pulse -device capmic rc064stim > /tmp/linux-mic-stim.log 2>&1 &
    echo started ;;
esac
