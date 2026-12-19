mod slot;
mod surface;

pub use surface::copy_sample;

use super::{EncodedPacket, H264PacketEncoder, normalize_input_pts};
use crate::{
    h264::{H264EncoderBuilder, H264Preset},
    hardware_crash,
};
use cap_media_info::{Pixel, VideoInfo, try_video_frame};
use ffmpeg::frame::Video;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
pub use slot::{Frames, WritableFrame};
use std::{
    io::{self, BufReader, IoSlice, Read, Write},
    os::{
        fd::{AsFd, AsRawFd, FromRawFd, OwnedFd},
        unix::{net::UnixStream, process::CommandExt},
    },
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

pub const ARG: &str = "--encode-video";
pub const TAIL_ARG: &str = "--recover-encoder";
const VERSION: u32 = 6;
const MAX_HEADER: usize = 64 * 1024;
const MAX_OUTPUT: usize = 64 * 1024 * 1024;
const FINISH: i64 = -1;
const FINISH_ACK: u8 = 1;

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn send<T: Serialize>(socket: &mut UnixStream, value: &T) -> io::Result<()> {
    let bytes = serde_json::to_vec(value)?;
    if bytes.len() > MAX_HEADER {
        return Err(invalid("encoder header too large"));
    }
    socket.write_all(&(bytes.len() as u32).to_le_bytes())?;
    socket.write_all(&bytes)
}

fn receive<T: DeserializeOwned>(socket: &mut UnixStream) -> io::Result<T> {
    let mut len = [0; 4];
    socket.read_exact(&mut len)?;
    let size = u32::from_le_bytes(len) as usize;
    if size > MAX_HEADER {
        return Err(invalid("encoder header too large"));
    }
    let mut bytes = vec![0; size];
    socket.read_exact(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}

#[derive(Serialize, Deserialize)]
enum Format {
    Nv12,
    Bgra,
    Uyvy,
}

impl Format {
    fn pixel(&self) -> Pixel {
        match self {
            Self::Nv12 => Pixel::NV12,
            Self::Bgra => Pixel::BGRA,
            Self::Uyvy => Pixel::UYVY422,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct Config {
    version: u32,
    format: Format,
    width: u32,
    height: u32,
    time_base: (i32, i32),
    frame_rate: (i32, i32),
    preset: H264Preset,
    bpp: f32,
    output_size: Option<(u32, u32)>,
    software: bool,
    surfaces: bool,
}

impl Config {
    pub fn new(
        info: VideoInfo,
        preset: H264Preset,
        bpp: f32,
        output_size: Option<(u32, u32)>,
    ) -> io::Result<Self> {
        let format = match info.pixel_format {
            Pixel::NV12 => Format::Nv12,
            Pixel::BGRA => Format::Bgra,
            Pixel::UYVY422 => Format::Uyvy,
            _ => return Err(invalid("unsupported capture pixel format")),
        };
        Ok(Self {
            version: VERSION,
            format,
            width: info.width,
            height: info.height,
            time_base: (info.time_base.0, info.time_base.1),
            frame_rate: (info.frame_rate.0, info.frame_rate.1),
            preset,
            bpp,
            output_size,
            surfaces: false,
            software: hardware_crash::hardware_encoder_disabled("h264_videotoolbox"),
        })
    }

    pub fn use_software(&mut self) {
        self.software = true;
        self.surfaces = false;
    }

    fn can_use_surfaces(&self) -> bool {
        !self.software
            && matches!(self.format, Format::Nv12)
            && self.width.is_multiple_of(2)
            && self.height.is_multiple_of(2)
            && self
                .output_size
                .is_none_or(|size| size == (self.width, self.height))
            && self.time_base.0 == 1
            && H264EncoderBuilder::new(self.info())
                .with_preset(self.preset)
                .supports_surface_input()
    }

    pub fn prefer_surfaces(&mut self) {
        self.surfaces = self.can_use_surfaces();
    }

    pub fn use_shared_frames(&mut self) {
        self.surfaces = false;
    }

    pub fn uses_surfaces(&self) -> bool {
        self.surfaces
    }

    fn frame(&self) -> io::Result<Video> {
        try_video_frame(self.format.pixel(), self.width, self.height).map_err(io::Error::other)
    }

    fn validate(&self) -> io::Result<()> {
        let valid_size = |(w, h): (u32, u32)| {
            (1..=16384).contains(&w)
                && (1..=16384).contains(&h)
                && u64::from(w) * u64::from(h) <= 64 * 1024 * 1024
        };
        if self.version != VERSION
            || !valid_size((self.width, self.height))
            || self.output_size.is_some_and(|size| !valid_size(size))
            || self.time_base.0 <= 0
            || self.time_base.1 <= 0
            || self.frame_rate.0 <= 0
            || self.frame_rate.1 <= 0
            || !self.bpp.is_finite()
            || self.bpp <= 0.0
        {
            return Err(invalid("invalid recording encoder configuration"));
        }
        Ok(())
    }

    fn info(&self) -> VideoInfo {
        VideoInfo {
            pixel_format: self.format.pixel(),
            width: self.width,
            height: self.height,
            time_base: self.time_base.into(),
            frame_rate: self.frame_rate.into(),
        }
    }

    fn open(&self) -> io::Result<H264PacketEncoder> {
        let mut builder = H264EncoderBuilder::new(self.info())
            .with_preset(self.preset)
            .with_bpp(self.bpp);
        if let Some((width, height)) = self.output_size {
            builder = builder
                .with_output_size(width, height)
                .map_err(io::Error::other)?;
        }
        if self.software {
            builder = builder.with_encoder_priority_override(&["libx264"]);
        }
        let mut encoder = builder
            .build_standalone()
            .map_err(io::Error::other)?
            .reporting_drain_errors();
        // The parent supplies timestamps relative to the first frame of the whole take.
        encoder.first_pts = Some(0);
        Ok(encoder)
    }
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
pub struct Stream {
    pub codec: String,
    pub width: u32,
    pub height: u32,
    pub time_base: (i32, i32),
    pub frame_rate: (i32, i32),
    pub extradata: Vec<u8>,
    layout: Option<slot::Layout>,
}

impl Stream {
    pub fn pts(&self, timestamp: Duration, first: &mut Option<i64>, last: Option<i64>) -> i64 {
        let rate = f64::from(self.time_base.1) / f64::from(self.time_base.0);
        let absolute = (timestamp.as_secs_f64() * rate).round() as i64;
        normalize_input_pts(absolute - *first.get_or_insert(absolute), last)
    }
}

pub fn run() -> io::Result<()> {
    let mut socket = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    let (config, fd, address): (Config, i32, Option<String>) = receive(&mut socket)?;
    config.validate()?;
    if address.is_some() != config.surfaces {
        return Err(invalid("invalid encoder transport"));
    }
    if fd < 3 {
        return Err(invalid("missing encoder recovery channel"));
    }
    let copy = unsafe { libc::dup(fd) };
    if copy < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut tail = unsafe { UnixStream::from_raw_fd(copy) };
    tail.set_write_timeout(Some(Duration::from_secs(2)))?;
    ffmpeg::util::error::register_all();
    let mut frames = None;
    let mut native = address
        .as_deref()
        .map(|name| surface::Session::open(&config, name))
        .transpose()?;
    let mut encoder = None;
    let mut converted = None;
    let stream = if let Some(session) = &native {
        Stream {
            codec: "h264_videotoolbox".into(),
            width: config.width,
            height: config.height,
            time_base: config.time_base,
            frame_rate: config.frame_rate,
            extradata: session.header.clone(),
            layout: None,
        }
    } else {
        let shared = Frames::inherited(&config)?;
        let mut opened = config.open()?;
        converted = opened.converted_frame_pool.take();
        let stream = Stream {
            codec: opened.codec_name().to_owned(),
            width: opened.output_width(),
            height: opened.output_height(),
            time_base: (opened.time_base().0, opened.time_base().1),
            frame_rate: (opened.frame_rate().0, opened.frame_rate().1),
            extradata: opened.extradata(),
            layout: Some(shared.layout.clone()),
        };
        frames = Some(shared);
        encoder = Some(opened);
        stream
    };
    send(&mut socket, &stream)?;
    let mut packets = Vec::new();
    loop {
        let mut bytes = [0; 9];
        if socket.read_exact(&mut bytes).is_err() {
            if let Some(session) = &mut native {
                packets.extend(session.drain()?);
            } else if let Some(encoder) = &mut encoder {
                flush_tail(encoder, &mut packets)?;
            }
            return send_packets(&mut tail, &packets, 0);
        }
        let pts = i64::from_le_bytes(bytes[..8].try_into().unwrap());
        packets.clear();
        if pts < 0 && pts != FINISH {
            return Err(invalid("negative encoder timestamp"));
        }
        if let Some(session) = &mut native {
            packets.extend(if pts == FINISH {
                session.drain()?
            } else {
                session.encode(bytes[8], pts)?
            });
        } else if let Some(encoder) = &mut encoder {
            let collect = |packet| {
                packets.push(packet);
                Ok(())
            };
            if pts == FINISH {
                encoder.flush(collect).map_err(io::Error::other)?;
            } else {
                let frame = frames
                    .as_mut()
                    .ok_or_else(|| invalid("missing shared encoder input"))?
                    .input(bytes[8])?;
                frame.set_pts(Some(pts));
                encoder
                    .encode_frame_reusable(frame, &mut converted, Duration::MAX, collect)
                    .map_err(io::Error::other)?;
            }
        }
        let held = frames.as_mut().map_or(0, Frames::release_inputs);
        if send_packets(&mut socket, &packets, held).is_err() {
            if pts != FINISH {
                if let Some(session) = &mut native {
                    packets.extend(session.drain()?);
                } else if let Some(encoder) = &mut encoder {
                    flush_tail(encoder, &mut packets)?;
                }
            }
            return send_packets(&mut tail, &packets, 0);
        }
        if pts == FINISH {
            if !finish_acknowledged(&mut socket) {
                return send_packets(&mut tail, &packets, 0);
            }
            return Ok(());
        }
    }
}

fn finish_acknowledged(socket: &mut impl Read) -> bool {
    let mut ack = [0];
    socket.read_exact(&mut ack).is_ok() && ack == [FINISH_ACK]
}

pub fn packet_channel() -> io::Result<(UnixStream, UnixStream)> {
    let (sender, receiver) = UnixStream::pair()?;
    // The default 8 KiB socket buffers on macOS can stall both workers several times per keyframe.
    let size: libc::c_int = 128 * 1024;
    for (socket, option) in [(&sender, libc::SO_SNDBUF), (&receiver, libc::SO_RCVBUF)] {
        let result = unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                option,
                std::ptr::from_ref(&size).cast(),
                size_of_val(&size) as libc::socklen_t,
            )
        };
        if result < 0 {
            tracing::debug!(error = %io::Error::last_os_error(), "Using system packet buffer size");
        }
    }
    Ok((sender, receiver))
}

pub struct Worker {
    child: Option<Child>,
    surfaces: Option<surface::Sender>,
    held: u64,
    capacity: usize,
    socket: BufReader<UnixStream>,
}

impl Worker {
    pub fn spawn(
        binary: &Path,
        config: &Config,
        tail: &UnixStream,
        frames: Option<&Frames>,
    ) -> io::Result<(Self, Stream)> {
        Self::spawn_with_timeout(binary, config, tail, frames, Duration::from_secs(10))
    }

    pub fn recovery_timeout(startup: Duration) -> Duration {
        // Cold launches can take much longer on a busy Mac. Bound the wait
        // during capture so a hung replacement cannot consume the entire stop timeout.
        startup
            .saturating_mul(2)
            .clamp(Duration::from_millis(240), Duration::from_millis(1500))
    }

    pub fn spawn_with_timeout(
        binary: &Path,
        config: &Config,
        tail: &UnixStream,
        frames: Option<&Frames>,
        timeout: Duration,
    ) -> io::Result<(Self, Stream)> {
        config.validate()?;
        let listener = config.surfaces.then(surface::Listener::new).transpose()?;
        let (remote, socket) = packet_channel()?;
        let output = match (config.surfaces, frames) {
            (true, None) => Stdio::null(),
            (false, Some(frames)) => Stdio::from(frames.file.try_clone()?),
            _ => return Err(invalid("encoder input does not match transport")),
        };
        socket.set_read_timeout(Some(timeout))?;
        socket.set_write_timeout(Some(timeout))?;
        let mut command = Command::new(binary);
        if config.surfaces {
            // Otherwise libmalloc can keep the full-resolution self-test decoder's empty arenas.
            command.env("MallocSpaceEfficient", "1");
        }
        let fd = tail.as_raw_fd();
        // Only this worker inherits the emergency link. Clearing CLOEXEC in the parent
        // would let unrelated children keep the recording alive after its owner died.
        unsafe {
            command.pre_exec(move || {
                if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command
            .arg(ARG)
            .stdin(Stdio::from(OwnedFd::from(remote)))
            .stdout(output)
            .spawn()?;
        // Keeping the child's socket in Command hides EOF if it exits before the handshake.
        drop(command);
        let mut worker = Self {
            child: Some(child),
            surfaces: None,
            socket: BufReader::with_capacity(32 * 1024, socket),
            held: 0,
            capacity: frames.map_or(0, |f| f.layout.capacity),
        };
        send(
            worker.socket.get_mut(),
            &(config, fd, listener.as_ref().map(|l| &l.name)),
        )?;
        let stream: Stream = receive(worker.socket.get_mut())?;
        if let Some(listener) = listener {
            let pid = worker
                .child
                .as_ref()
                .map(Child::id)
                .ok_or_else(|| invalid("missing encoder worker process"))?;
            worker.surfaces = Some(listener.accept(pid, config)?);
        }
        if stream.layout.as_ref() != frames.map(|f| &f.layout) {
            return Err(invalid("encoder shared frame layout changed"));
        }
        let timeout = if config.surfaces {
            Duration::from_millis(120)
        } else {
            Duration::from_secs(5)
        };
        worker.socket.get_mut().set_read_timeout(Some(timeout))?;
        worker.socket.get_mut().set_write_timeout(Some(timeout))?;
        Ok((worker, stream))
    }

    pub fn held(&self) -> u64 {
        self.held
    }

    pub fn submit_surface(
        &mut self,
        sample: &cidre::cm::SampleBuf,
        pts: i64,
        reusable: bool,
    ) -> io::Result<Vec<EncodedPacket>> {
        let request = self
            .surfaces
            .as_mut()
            .ok_or_else(|| invalid("missing surface channel"))?
            .send(sample, reusable)?;
        self.submit(Some((request, pts)))
    }

    pub fn submit(&mut self, frame: Option<(u8, i64)>) -> io::Result<Vec<EncodedPacket>> {
        let (index, pts) = frame.unwrap_or((0, FINISH));
        if frame.is_some() && pts < 0 {
            return Err(invalid("missing frame timestamp"));
        }
        let mut request = [0; 9];
        request[..8].copy_from_slice(&pts.to_le_bytes());
        request[8] = index;
        self.socket.get_mut().write_all(&request)?;
        let (held, packets) = receive_batch(&mut self.socket, self.capacity)?;
        self.held = held;
        Ok(packets)
    }

    pub fn acknowledge_finish(&mut self) -> io::Result<()> {
        self.socket.get_mut().write_all(&[FINISH_ACK])?;
        let Some(child) = self.child.as_mut() else {
            return Ok(());
        };
        let start = Instant::now();
        while child.try_wait()?.is_none() && start.elapsed() < Duration::from_millis(100) {
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }
}

const MAX_BATCH: usize = 2 * (slot::MAX_PENDING + 1);
const BATCH_HEADER: usize = 9;
const PACKET_HEADER: usize = 29;

fn send_packets(socket: &mut UnixStream, packets: &[EncodedPacket], held: u64) -> io::Result<()> {
    if packets.len() > MAX_BATCH {
        return Err(invalid("too many encoder packets"));
    }
    let mut header = [0; BATCH_HEADER + PACKET_HEADER * MAX_BATCH];
    header[..8].copy_from_slice(&held.to_le_bytes());
    header[8] = packets.len() as u8;
    let mut remaining = MAX_OUTPUT;
    for (packet, meta) in packets
        .iter()
        .zip(header[BATCH_HEADER..].chunks_exact_mut(PACKET_HEADER))
    {
        let size = packet.data.len();
        remaining = remaining
            .checked_sub(size)
            .filter(|_| size > 0)
            .ok_or_else(|| invalid("invalid encoder packet size"))?;
        meta[..8].copy_from_slice(&packet.pts.to_le_bytes());
        meta[8..16].copy_from_slice(&packet.dts.to_le_bytes());
        meta[16..24].copy_from_slice(&packet.duration.to_le_bytes());
        meta[24] = u8::from(packet.is_keyframe);
        meta[25..].copy_from_slice(&(size as u32).to_le_bytes());
    }
    let len = BATCH_HEADER + PACKET_HEADER * packets.len();
    let Some((first, rest)) = packets.split_first() else {
        return socket.write_all(&header[..len]);
    };
    let mut parts = &mut [IoSlice::new(&header[..len]), IoSlice::new(&first.data)][..];
    while !parts.is_empty() {
        match socket.write_vectored(parts) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => IoSlice::advance_slices(&mut parts, n),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    for packet in rest {
        socket.write_all(&packet.data)?;
    }
    Ok(())
}

pub fn receive_packets(socket: &mut UnixStream) -> io::Result<Vec<EncodedPacket>> {
    receive_batch(socket, 0).map(|(_, packets)| packets)
}

fn receive_batch(socket: &mut impl Read, capacity: usize) -> io::Result<(u64, Vec<EncodedPacket>)> {
    let mut prefix = [0; BATCH_HEADER];
    socket.read_exact(&mut prefix)?;
    let held = u64::from_le_bytes(prefix[..8].try_into().unwrap());
    let count = prefix[8] as usize;
    if held >> capacity != 0 || count > MAX_BATCH {
        return Err(invalid("invalid encoder batch"));
    }
    let mut header = [0; PACKET_HEADER * MAX_BATCH];
    let metadata = &mut header[..count * PACKET_HEADER];
    socket.read_exact(metadata)?;
    let mut remaining = MAX_OUTPUT;
    let mut packets = Vec::with_capacity(count);
    for meta in metadata.chunks_exact(PACKET_HEADER) {
        let size = u32::from_le_bytes(meta[25..].try_into().unwrap()) as usize;
        remaining = remaining
            .checked_sub(size)
            .filter(|_| size > 0 && meta[24] <= 1)
            .ok_or_else(|| invalid("invalid encoder packet"))?;
        let mut data = vec![0; size];
        socket.read_exact(&mut data)?;
        packets.push(EncodedPacket {
            pts: i64::from_le_bytes(meta[..8].try_into().unwrap()),
            dts: i64::from_le_bytes(meta[8..16].try_into().unwrap()),
            duration: i64::from_le_bytes(meta[16..24].try_into().unwrap()),
            is_keyframe: meta[24] != 0,
            data,
        });
    }
    Ok((held, packets))
}

fn flush_tail(encoder: &mut H264PacketEncoder, packets: &mut Vec<EncodedPacket>) -> io::Result<()> {
    encoder
        .flush(|packet| {
            packets.push(packet);
            Ok(())
        })
        .map_err(io::Error::other)
}

impl Drop for Worker {
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        let _ = child.kill();
        // A killed worker usually exits at once, but one tearing down its
        // encoder session can stay in uninterruptible exit for tens of seconds.
        // Never hold Stop on that: reap it in the background.
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(200) {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = std::thread::Builder::new()
            .name("encoder-worker-reaper".into())
            .spawn(move || {
                let _ = child.wait();
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_timeout_allows_for_slow_launches_without_an_unbounded_wait() {
        for (startup, wait) in [(0, 240), (90, 240), (400, 800), (850, 1500), (10000, 1500)] {
            assert_eq!(
                Worker::recovery_timeout(Duration::from_millis(startup)),
                Duration::from_millis(wait)
            );
        }
    }

    #[test]
    fn oversized_and_interrupted_headers_cannot_retire_a_frame() {
        let (mut a, mut b) = UnixStream::pair().unwrap();
        a.write_all(&u32::MAX.to_le_bytes()).unwrap();
        assert!(receive::<Config>(&mut b).is_err());
        a.write_all(&2u32.to_le_bytes()).unwrap();
        a.write_all(b"[").unwrap();
        drop(a);
        assert!(receive::<Config>(&mut b).is_err());
    }

    #[test]
    fn empty_batch_and_partial_socket_writes_preserve_all_packet_fields() {
        let (mut a, mut b) = UnixStream::pair().unwrap();
        send_packets(&mut a, &[], 5).unwrap();
        let (held, empty) = receive_batch(&mut b, 3).unwrap();
        assert_eq!(held, 5);
        assert!(empty.is_empty());
        let packets = [
            EncodedPacket {
                pts: 100,
                dts: -100,
                duration: 77,
                is_keyframe: true,
                data: vec![6; 1_000_000],
            },
            EncodedPacket {
                pts: 177,
                dts: 0,
                duration: 80,
                is_keyframe: false,
                data: vec![42; 33],
            },
        ];
        std::thread::scope(|scope| {
            let sender = scope.spawn(|| send_packets(&mut a, &packets, 0));
            let decoded = receive_packets(&mut b).unwrap();
            sender.join().unwrap().unwrap();
            assert_eq!(decoded.len(), packets.len());
            for (out, sent) in decoded.iter().zip(&packets) {
                assert_eq!(
                    (out.pts, out.dts, out.duration, out.is_keyframe),
                    (sent.pts, sent.dts, sent.duration, sent.is_keyframe)
                );
                assert_eq!(out.data, sent.data);
            }
        });
    }

    #[test]
    fn only_an_explicit_finish_ack_retires_the_last_batch() {
        assert!(!finish_acknowledged(&mut [].as_slice()));
        for byte in 0..=u8::MAX {
            assert_eq!(finish_acknowledged(&mut [byte].as_slice()), byte == 1);
        }
    }

    #[test]
    #[ignore = "requires CAP_MUXER_BIN and a hardware VideoToolbox H.264 encoder"]
    fn surface_tail_survives_truncated_requests_and_unconfirmed_finish() {
        use cidre::{cm, cv};
        use std::{net::Shutdown, path::PathBuf};

        let binary = PathBuf::from(std::env::var_os("CAP_MUXER_BIN").unwrap());
        let info = VideoInfo::from_raw_ffmpeg(Pixel::NV12, 640, 360, 30);
        let mut config = Config::new(info, H264Preset::Ultrafast, 0.1, None).unwrap();
        config.prefer_surfaces();
        assert!(config.uses_surfaces());

        let image = cv::PixelBuf::new(320, 180, cv::PixelFormat::_420V, None).unwrap();
        let desc = cm::VideoFormatDesc::with_image_buf(&image).unwrap();
        let timing = cm::SampleTimingInfo {
            duration: cm::Time::new(1, 30),
            pts: cm::Time::new(0, 30),
            dts: cm::Time::invalid(),
        };
        let source =
            cm::SampleBuf::with_image_buf(&image, true, None, std::ptr::null(), &desc, &timing)
                .unwrap();
        let sample = copy_sample(&source, 640, 360).unwrap();
        for (prefix, ack) in
            (0..=9)
                .map(|n| (n, None))
                .chain([(9, Some(0)), (9, Some(255)), (9, Some(1))])
        {
            let (tail, mut writer) = UnixStream::pair().unwrap();
            writer
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let (mut worker, _) = Worker::spawn(&binary, &config, &tail, None).unwrap();
            drop(tail);
            assert!(worker.submit_surface(&sample, 0, true).unwrap().is_empty());
            let first = worker.submit_surface(&sample, 33_333, true).unwrap();
            assert_eq!(first.len(), 1);
            let expected = if prefix == 9 {
                worker.submit(None).unwrap()
            } else {
                worker
                    .socket
                    .get_mut()
                    .write_all(&FINISH.to_le_bytes()[..prefix])
                    .unwrap();
                first
            };
            if let Some(byte) = ack {
                worker.socket.get_mut().write_all(&[byte]).unwrap();
            }
            worker.socket.get_mut().shutdown(Shutdown::Write).unwrap();
            if ack == Some(1) {
                assert_eq!(writer.read(&mut [0]).unwrap(), 0);
                continue;
            }
            let recovered = receive_packets(&mut writer)
                .unwrap_or_else(|error| panic!("prefix {prefix}, ack {ack:?}: {error}"));
            assert_eq!(recovered.len(), if prefix == 9 { 1 } else { 2 });
            assert_eq!(recovered[0].data, expected[0].data);
            assert_eq!(recovered[0].pts, expected[0].pts);
            assert_eq!(recovered.last().unwrap().pts, 33_333);
            assert!(recovered.iter().all(|p| !p.data.is_empty()));
        }
    }

    #[test]
    fn invalid_slot_masks_and_incomplete_packets_cannot_retire_frames() {
        let invalid_batch = |bytes: &[u8]| {
            let (mut a, mut b) = UnixStream::pair().unwrap();
            a.write_all(bytes).unwrap();
            drop(a);
            receive_batch(&mut b, 3).unwrap_err().kind()
        };
        let mut bytes = [0; BATCH_HEADER + PACKET_HEADER];
        bytes[0] = 8;
        assert_eq!(invalid_batch(&bytes), io::ErrorKind::InvalidData);
        bytes[0] = 0;
        bytes[8] = 255;
        assert_eq!(invalid_batch(&bytes), io::ErrorKind::InvalidData);
        bytes[8] = 1;
        assert_eq!(invalid_batch(&bytes), io::ErrorKind::InvalidData);
        bytes[BATCH_HEADER + 25..].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(invalid_batch(&bytes), io::ErrorKind::InvalidData);
        bytes[BATCH_HEADER + 25..].copy_from_slice(&5u32.to_le_bytes());
        assert_eq!(invalid_batch(&bytes), io::ErrorKind::UnexpectedEof);
        bytes[BATCH_HEADER + 24] = 2;
        assert_eq!(invalid_batch(&bytes), io::ErrorKind::InvalidData);
    }

    #[test]
    fn restart_keeps_nonzero_capture_origin_and_tied_frame_times() {
        let stream = Stream {
            codec: "libx264".into(),
            width: 320,
            height: 240,
            time_base: (1, 1_000_000),
            frame_rate: (30, 1),
            extradata: Vec::new(),
            layout: Some(
                slot::Layout::new(&try_video_frame(Pixel::NV12, 320, 240).unwrap()).unwrap(),
            ),
        };
        let mut first = None;
        let start = Duration::from_secs(9);
        assert_eq!(stream.pts(start, &mut first, None), 0);
        assert_eq!(stream.pts(start, &mut first, Some(0)), 1);
        assert_eq!(
            stream.pts(start + Duration::from_millis(57), &mut first, Some(1)),
            57_000
        );
    }
}
