#!/usr/bin/env bash
# linux-mic.sh setup|unplug|replug|stim: a microphone that can be unplugged at the sound server.
# A null sink "capmic"; with rc064/dev-linux-mic-remap present, a remap source "capmic_in" over its monitor is
# the default source (looks like a real input, not a .monitor); otherwise the monitor itself is the default.
# The stimulus tone plays into capmic. Unplug unloads the modules (no module-rescue-streams), replug reloads.
state=/tmp/linux-mic.ids
remap=0; [ -f "$(dirname "$0")/dev-linux-mic-remap" ] && remap=1
case $1 in
  setup|replug)
    id=$(pactl load-module module-null-sink sink_name=capmic sink_properties=device.description=CapMic)
    ids="$id"
    if [ $remap = 1 ]; then
      rid=$(pactl load-module module-remap-source master=capmic.monitor source_name=capmic_in source_properties=device.description=CapMicIn)
      ids="$rid $id"
      pactl set-default-source capmic_in
    else
      pactl set-default-source capmic.monitor
    fi
    echo "$ids" > "$state"
    echo "loaded capmic modules $ids, default source $(pactl get-default-source)" ;;
  unplug)
    for id in $(cat "$state"); do pactl unload-module "$id"; done
    # A real server moves the default to a fallback when the default device goes away; with no other mic left that
    # is the output monitor. This minimal server keeps the dead name, so do what the server would.
    if [ $remap = 1 ]; then pactl set-default-source cap_output.monitor; fi
    echo "unloaded $(cat "$state"), default source now $(pactl get-default-source)"
    pactl list short sources ;;
  stim)
    nohup ffmpeg -nostdin -loglevel error -re -f lavfi -i "sine=f=440:d=95" -f pulse -device capmic rc064stim > /tmp/linux-mic-stim.log 2>&1 &
    echo started ;;
esac
