# Upload Probe Asset

`probe.mp4` is a two-second synthetic test pattern, not a capture of a user's
screen. It has no audio or personal data. It exercises an MP4 upload to the
authenticated desktop API without asking for screen-capture permission at startup.
It does not validate the live capture pipeline or a storage destination.

Reproduce with FFmpeg and its libx264 encoder:

```sh
ffmpeg -f lavfi -i testsrc2=size=640x360:rate=12 -t 2 -an -c:v libx264 -b:v 900k -minrate 900k -maxrate 900k -bufsize 1800k -pix_fmt yuv420p -movflags +faststart probe.mp4
```

The API bounds the upload at 512 KiB; the client uses the embedded asset length
when validating the server response. This short request estimates effective
upload throughput including request latency; it is not a sustained bandwidth
benchmark. Resolution thresholds remain heuristics requiring native validation.
