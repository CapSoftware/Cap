#!/usr/bin/env bash
# linux-cam.sh setup|unplug|replug: one v4l2loopback camera that is really removed mid-recording.
# Needs v4l2loopback >= 0.13 (runtime add/delete through /dev/v4l2loopback): built from source in the rig step.
# unplug = stop the producer, then `v4l2loopback-ctl delete` the device (logs the result: the kernel may refuse a busy
# device); replug = add it again with the same number and label, then restart the producer.
CTL=${V4L2LOOPBACK_CTL:-/usr/local/bin/v4l2loopback-ctl}
DEV=/dev/video42
feed_start() {
  nohup ffmpeg -nostdin -loglevel error -f lavfi -i "testsrc2=size=1280x720:rate=30" -pix_fmt yuyv422 -f v4l2 "$DEV" > /tmp/feed-cam.log 2>&1 &
  echo $! > /tmp/feed-cam.pid
  sleep 2
}
case $1 in
  setup)
    sudo "$CTL" add -n "Cap Test Camera A" --exclusive-caps=1 "$DEV" && sudo chmod 666 "$DEV"
    feed_start
    v4l2-ctl --list-devices || true ;;
  unplug)
    kill "$(cat /tmp/feed-cam.pid)" 2>/dev/null; sleep 0.5
    if sudo "$CTL" delete "$DEV"; then echo "deleted $DEV"; else echo "delete $DEV failed rc=$?"; fi
    ls -l /dev/video* 2>&1 | head; v4l2-ctl --list-devices 2>&1 | head ;;
  replug)
    [ -e "$DEV" ] || { sudo "$CTL" add -n "Cap Test Camera A" --exclusive-caps=1 "$DEV" && sudo chmod 666 "$DEV" && echo "re-added $DEV"; }
    feed_start
    v4l2-ctl --list-devices 2>&1 | head ;;
esac
