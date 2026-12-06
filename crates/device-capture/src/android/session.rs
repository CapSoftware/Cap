use std::{
    collections::hash_map::RandomState,
    hash::{BuildHasher, Hasher},
    io::{self, BufRead, BufReader, Read, Write},
    net::{Shutdown, TcpStream},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender, TrySendError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime},
};

use super::{
    AndroidError,
    adb::{self, AdbError},
    devices,
    protocol::{self, CODEC_H264, CODEC_RAW, CONTROL_RESET_VIDEO, Frame, StreamCodec},
    server,
};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const SOCKET_TIMEOUT: Duration = Duration::from_secs(3);
const RETRY_DELAY: Duration = Duration::from_millis(50);
const STOP_GRACE: Duration = Duration::from_millis(500);
const STOP_DEADLINE: Duration = Duration::from_millis(900);
const KILL_TIMEOUT: Duration = Duration::from_secs(2);
const FULL_CHANNEL_POLL: Duration = Duration::from_millis(2);
const VIDEO_CHANNEL_CAPACITY: usize = 240;
const AUDIO_CHANNEL_CAPACITY: usize = 512;
const SERVER_LOG_LIMIT: usize = 16 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionOptions {
    pub max_size: u32,
    pub max_fps: u32,
    pub video_bit_rate: u32,
    pub audio: bool,
}

impl Default for SessionOptions {
    fn default() -> Self {
        Self {
            max_size: 0,
            max_fps: 60,
            video_bit_rate: 16_000_000,
            audio: true,
        }
    }
}

#[derive(Debug)]
pub enum VideoEvent {
    Session {
        width: u32,
        height: u32,
    },
    Config {
        data: Vec<u8>,
    },
    Packet {
        data: Vec<u8>,
        pts_us: u64,
        keyframe: bool,
        arrival: Instant,
    },
}

#[derive(Debug)]
pub struct AudioPacket {
    pub data: Vec<u8>,
    pub pts_us: u64,
    pub arrival: Instant,
}

pub struct AndroidSession {
    pub device_name: String,
    pub video: Option<Receiver<VideoEvent>>,
    pub audio: Option<Receiver<AudioPacket>>,
    guard: SessionGuard,
}

impl AndroidSession {
    pub const AUDIO_SAMPLE_RATE: u32 = 48_000;
    pub const AUDIO_CHANNELS: u16 = 2;
    pub const AUDIO_BYTES_PER_SAMPLE: u16 = 2;

    pub fn request_keyframe(&self) -> Result<(), AndroidError> {
        (&self.guard.control)
            .write_all(&[CONTROL_RESET_VIDEO])
            .map_err(|_| AndroidError::Disconnected)
    }

    pub fn stop(self) {
        drop(self);
    }
}

impl std::fmt::Debug for AndroidSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AndroidSession")
            .field("device_name", &self.device_name)
            .field("serial", &self.guard.serial)
            .field("audio", &self.audio.is_some())
            .finish()
    }
}

struct SessionGuard {
    serial: String,
    control: TcpStream,
    streams: Vec<TcpStream>,
    stop: Arc<AtomicBool>,
    server: ServerProcess,
    readers: Vec<JoinHandle<()>>,
    readers_done: Receiver<()>,
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        let started = Instant::now();
        self.stop.store(true, Ordering::SeqCst);
        for stream in self.streams.iter().chain([&self.control]) {
            let _ = stream.shutdown(Shutdown::Both);
        }

        let deadline = started + STOP_DEADLINE;
        let mut finished = 0;
        while finished < self.readers.len() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self.readers_done.recv_timeout(remaining) {
                Ok(()) => finished += 1,
                Err(_) => break,
            }
        }
        if finished == self.readers.len() {
            for reader in self.readers.drain(..) {
                let _ = reader.join();
            }
        } else {
            tracing::warn!(serial = %self.serial, "android stream readers did not stop in time");
        }

        if !self.server.wait_exit(started + STOP_GRACE) {
            self.server.kill(&self.serial);
        }
        self.server.close();
        let serial = self.serial.clone();
        if let Err(err) = std::thread::Builder::new()
            .name("cap-android-cleanup".into())
            .spawn(move || server::remove_pushed(&serial))
        {
            tracing::debug!(%err, "could not start the device cleanup");
        }
        tracing::debug!(serial = %self.serial, elapsed = ?started.elapsed(), "android session stopped");
    }
}

struct DoneSignal(mpsc::Sender<()>);

impl Drop for DoneSignal {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}

struct ServerProcess {
    stream: TcpStream,
    exited: Arc<(Mutex<bool>, std::sync::Condvar)>,
    output: Arc<Mutex<String>>,
    pid: Arc<Mutex<Option<u32>>>,
    reader: Option<JoinHandle<()>>,
}

impl ServerProcess {
    fn spawn(serial: &str, command: &str) -> Result<Self, AndroidError> {
        let stream = adb::open_service(serial, &format!("shell:{command}"), SOCKET_TIMEOUT)?;
        stream.set_read_timeout(None)?;
        let exited = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let output = Arc::new(Mutex::new(String::new()));
        let pid = Arc::new(Mutex::new(None));

        let reader_stream = stream.try_clone()?;
        let reader = {
            let exited = exited.clone();
            let output = output.clone();
            let pid = pid.clone();
            let serial = serial.to_string();
            thread::Builder::new()
                .name("cap-android-server".into())
                .spawn(move || {
                    let mut lines = BufReader::new(reader_stream);
                    let mut line = String::new();
                    loop {
                        line.clear();
                        match lines.read_line(&mut line) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {}
                        }
                        let text = line.trim_end();
                        if let Some(value) = text.strip_prefix(server::PID_PREFIX) {
                            *pid.lock().unwrap_or_else(PoisonError::into_inner) =
                                value.trim().parse().ok();
                            continue;
                        }
                        tracing::debug!(serial = %serial, "android server: {text}");
                        let mut output = output.lock().unwrap_or_else(PoisonError::into_inner);
                        if output.len() < SERVER_LOG_LIMIT {
                            output.push_str(text);
                            output.push('\n');
                        }
                    }
                    let (lock, condvar) = &*exited;
                    *lock.lock().unwrap_or_else(PoisonError::into_inner) = true;
                    condvar.notify_all();
                })?
        };

        Ok(Self {
            stream,
            exited,
            output,
            pid,
            reader: Some(reader),
        })
    }

    fn has_exited(&self) -> bool {
        *self.exited.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait_exit(&self, deadline: Instant) -> bool {
        let (lock, condvar) = &*self.exited;
        let mut exited = lock.lock().unwrap_or_else(PoisonError::into_inner);
        while !*exited {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            exited = condvar
                .wait_timeout(exited, remaining)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        true
    }

    fn output(&self) -> String {
        self.output
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn exit_error(&self) -> AndroidError {
        server::classify_exit(&self.output())
    }

    fn kill(&self, serial: &str) {
        let Some(pid) = *self.pid.lock().unwrap_or_else(PoisonError::into_inner) else {
            return;
        };
        let serial = serial.to_string();
        let spawned = thread::Builder::new()
            .name("cap-android-kill".into())
            .spawn(move || {
                if let Err(err) = adb::shell(&serial, &format!("kill {pid}"), KILL_TIMEOUT) {
                    tracing::debug!(%err, pid, "could not kill the android capture server");
                }
            });
        if let Err(err) = spawned {
            tracing::debug!(%err, "could not start the android kill thread");
        }
    }

    fn close(&mut self) {
        let _ = self.stream.shutdown(Shutdown::Both);
        if let Some(reader) = self.reader.take() {
            if self.has_exited() {
                let _ = reader.join();
            } else {
                tracing::debug!("android server log thread detached");
            }
        }
    }
}

impl Drop for ServerProcess {
    fn drop(&mut self) {
        self.close();
    }
}

pub fn start_session(
    serial: &str,
    options: SessionOptions,
) -> Result<AndroidSession, AndroidError> {
    let sdk = devices::sdk_level(serial)?;
    server::ensure_pushed(serial)?;

    let scid = random_scid();
    let socket_name = server::socket_name(scid);
    let args = server::server_args(scid, sdk, &options);
    let mut server = ServerProcess::spawn(serial, &server::server_command(scid, &args))?;

    let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
    let mut video = connect_first_socket(serial, &socket_name, &server, deadline)?;
    let audio = if options.audio {
        Some(open_socket(serial, &socket_name, &server)?)
    } else {
        None
    };
    let control = open_socket(serial, &socket_name, &server)?;

    let device_name =
        protocol::read_device_name(&mut video).map_err(|err| handshake_error(err, &server))?;
    match protocol::read_codec(&mut video).map_err(|err| handshake_error(err, &server))? {
        StreamCodec::Codec(CODEC_H264) => {}
        StreamCodec::Codec(other) => {
            server.close();
            return Err(AndroidError::Protocol(format!(
                "unexpected video codec {other:#010x}"
            )));
        }
        StreamCodec::Disabled | StreamCodec::ConfigError => {
            let _ = server.wait_exit(Instant::now() + STOP_GRACE);
            return Err(server.exit_error());
        }
    }
    video.set_read_timeout(None)?;

    let stop = Arc::new(AtomicBool::new(false));
    let (done_tx, readers_done) = mpsc::channel();
    let mut streams = vec![video.try_clone()?];
    let mut readers = Vec::new();

    let (video_tx, video_rx) = mpsc::sync_channel(VIDEO_CHANNEL_CAPACITY);
    readers.push(spawn_reader("cap-android-video", {
        let stop = stop.clone();
        let done = DoneSignal(done_tx.clone());
        move || read_video(video, video_tx, stop, done)
    })?);

    let audio_rx = match audio {
        Some(audio) => {
            audio.set_read_timeout(None)?;
            streams.push(audio.try_clone()?);
            let (audio_tx, audio_rx) = mpsc::sync_channel(AUDIO_CHANNEL_CAPACITY);
            readers.push(spawn_reader("cap-android-audio", {
                let stop = stop.clone();
                let done = DoneSignal(done_tx.clone());
                move || read_audio(audio, audio_tx, stop, done)
            })?);
            Some(audio_rx)
        }
        None => None,
    };
    drop(done_tx);

    tracing::info!(serial, device = %device_name, sdk = ?sdk, "android capture started");
    Ok(AndroidSession {
        device_name,
        video: Some(video_rx),
        audio: audio_rx,
        guard: SessionGuard {
            serial: serial.to_string(),
            control,
            streams,
            stop,
            server,
            readers,
            readers_done,
        },
    })
}

fn spawn_reader(
    name: &str,
    body: impl FnOnce() + Send + 'static,
) -> Result<JoinHandle<()>, AndroidError> {
    Ok(thread::Builder::new().name(name.into()).spawn(body)?)
}

fn connect_first_socket(
    serial: &str,
    socket_name: &str,
    server: &ServerProcess,
    deadline: Instant,
) -> Result<TcpStream, AndroidError> {
    let service = format!("localabstract:{socket_name}");
    loop {
        if server.has_exited() {
            return Err(server.exit_error());
        }
        match adb::open_service(serial, &service, SOCKET_TIMEOUT) {
            Ok(mut stream) => {
                let mut dummy = [0u8; 1];
                if matches!(stream.read(&mut dummy), Ok(1)) {
                    return Ok(stream);
                }
            }
            Err(AdbError::Failed(message)) if is_missing_device(&message) => {
                return Err(AndroidError::DeviceNotFound(serial.to_string()));
            }
            Err(AdbError::NoServer) => return Err(AndroidError::NoAdbServer),
            Err(_) => {}
        }
        if Instant::now() >= deadline {
            return Err(AndroidError::ServerStart(
                "timed out waiting for the capture server".into(),
            ));
        }
        thread::sleep(RETRY_DELAY);
    }
}

fn open_socket(
    serial: &str,
    socket_name: &str,
    server: &ServerProcess,
) -> Result<TcpStream, AndroidError> {
    adb::open_service(
        serial,
        &format!("localabstract:{socket_name}"),
        SOCKET_TIMEOUT,
    )
    .map_err(|err| {
        if server.has_exited() {
            server.exit_error()
        } else {
            err.into()
        }
    })
}

fn handshake_error(err: io::Error, server: &ServerProcess) -> AndroidError {
    if server.wait_exit(Instant::now() + STOP_GRACE) {
        return server.exit_error();
    }
    match err.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => {
            AndroidError::ServerStart("the capture server did not start streaming".into())
        }
        _ => AndroidError::Io(err),
    }
}

pub(crate) fn is_missing_device(message: &str) -> bool {
    message.contains("not found") || message.contains("no devices")
}

fn read_video(
    mut stream: TcpStream,
    tx: SyncSender<VideoEvent>,
    stop: Arc<AtomicBool>,
    _done: DoneSignal,
) {
    loop {
        let event = match protocol::read_frame(&mut stream) {
            Ok(Frame::Session { width, height }) => VideoEvent::Session { width, height },
            Ok(Frame::Config(data)) => VideoEvent::Config { data },
            Ok(Frame::Media {
                data,
                pts_us,
                keyframe,
            }) => VideoEvent::Packet {
                data,
                pts_us,
                keyframe,
                arrival: Instant::now(),
            },
            Err(err) => {
                if !stop.load(Ordering::SeqCst) {
                    tracing::info!(%err, "android video stream ended");
                }
                return;
            }
        };
        if !deliver(&tx, event, &stop) {
            return;
        }
    }
}

fn read_audio(
    mut stream: TcpStream,
    tx: SyncSender<AudioPacket>,
    stop: Arc<AtomicBool>,
    _done: DoneSignal,
) {
    match protocol::read_codec(&mut stream) {
        Ok(StreamCodec::Codec(CODEC_RAW)) => {}
        Ok(StreamCodec::Disabled) => {
            tracing::info!("android audio capture is unavailable on this device");
            return;
        }
        Ok(other) => {
            tracing::warn!(?other, "android audio stream disabled");
            return;
        }
        Err(err) => {
            if !stop.load(Ordering::SeqCst) {
                tracing::info!(%err, "android audio stream ended before starting");
            }
            return;
        }
    }
    loop {
        let packet = match protocol::read_frame(&mut stream) {
            Ok(Frame::Media { data, pts_us, .. }) => AudioPacket {
                data,
                pts_us,
                arrival: Instant::now(),
            },
            Ok(Frame::Session { .. } | Frame::Config(_)) => continue,
            Err(err) => {
                if !stop.load(Ordering::SeqCst) {
                    tracing::info!(%err, "android audio stream ended");
                }
                return;
            }
        };
        if !deliver(&tx, packet, &stop) {
            return;
        }
    }
}

fn deliver<T>(tx: &SyncSender<T>, mut item: T, stop: &AtomicBool) -> bool {
    loop {
        match tx.try_send(item) {
            Ok(()) => return true,
            Err(TrySendError::Disconnected(_)) => return false,
            Err(TrySendError::Full(back)) => {
                if stop.load(Ordering::SeqCst) {
                    return false;
                }
                item = back;
                thread::sleep(FULL_CHANNEL_POLL);
            }
        }
    }
}

fn random_scid() -> u32 {
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u128(
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default(),
    );
    hasher.write_u32(std::process::id());
    (hasher.finish() as u32) & 0x7fff_ffff
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::android::protocol::tests::{packet_bytes, session_bytes};
    use std::net::TcpListener;

    fn socket_pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, _) = listener.accept().unwrap();
        (client, server)
    }

    #[test]
    fn video_reader_delivers_events_and_closes_on_eof() {
        let (client, mut device) = socket_pair();
        let (tx, rx) = mpsc::sync_channel(8);
        let (done_tx, done_rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let reader = thread::spawn({
            let stop = stop.clone();
            move || read_video(client, tx, stop, DoneSignal(done_tx))
        });

        device.write_all(&session_bytes(1080, 2400, false)).unwrap();
        device
            .write_all(&packet_bytes(0, true, false, &[0, 0, 0, 1, 0x67]))
            .unwrap();
        let before = Instant::now();
        device
            .write_all(&packet_bytes(1_000, false, true, &[0, 0, 0, 1, 0x65]))
            .unwrap();
        drop(device);

        assert!(matches!(
            rx.recv().unwrap(),
            VideoEvent::Session {
                width: 1080,
                height: 2400
            }
        ));
        assert!(matches!(rx.recv().unwrap(), VideoEvent::Config { .. }));
        match rx.recv().unwrap() {
            VideoEvent::Packet {
                pts_us,
                keyframe,
                arrival,
                ..
            } => {
                assert_eq!(pts_us, 1_000);
                assert!(keyframe);
                assert!(arrival >= before);
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(rx.recv().is_err());
        done_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        reader.join().unwrap();
    }

    #[test]
    fn audio_reader_closes_when_the_device_disables_audio() {
        let (client, mut device) = socket_pair();
        let (tx, rx) = mpsc::sync_channel(8);
        let (done_tx, _done_rx) = mpsc::channel();
        let reader = thread::spawn(move || {
            read_audio(
                client,
                tx,
                Arc::new(AtomicBool::new(false)),
                DoneSignal(done_tx),
            )
        });
        device.write_all(&[0, 0, 0, 0]).unwrap();
        assert!(rx.recv_timeout(Duration::from_secs(2)).is_err());
        reader.join().unwrap();
    }

    #[test]
    fn audio_reader_delivers_raw_packets() {
        let (client, mut device) = socket_pair();
        let (tx, rx) = mpsc::sync_channel(8);
        let (done_tx, _done_rx) = mpsc::channel();
        let reader = thread::spawn(move || {
            read_audio(
                client,
                tx,
                Arc::new(AtomicBool::new(false)),
                DoneSignal(done_tx),
            )
        });
        device.write_all(&CODEC_RAW.to_be_bytes()).unwrap();
        device
            .write_all(&packet_bytes(20_000, false, false, &[1, 0, 2, 0]))
            .unwrap();
        let packet = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(packet.pts_us, 20_000);
        assert_eq!(packet.data, vec![1, 0, 2, 0]);
        drop(device);
        assert!(rx.recv_timeout(Duration::from_secs(2)).is_err());
        reader.join().unwrap();
    }

    #[test]
    fn a_full_channel_does_not_block_stop() {
        let (client, mut device) = socket_pair();
        let (tx, _rx) = mpsc::sync_channel(1);
        let (done_tx, done_rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let reader = thread::spawn({
            let stop = stop.clone();
            move || read_video(client, tx, stop, DoneSignal(done_tx))
        });
        for pts in 0..4 {
            device
                .write_all(&packet_bytes(pts, false, false, &[0]))
                .unwrap();
        }
        thread::sleep(Duration::from_millis(50));
        stop.store(true, Ordering::SeqCst);
        done_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        reader.join().unwrap();
    }

    #[test]
    fn scids_are_31_bit() {
        for _ in 0..64 {
            assert!(random_scid() <= 0x7fff_ffff);
        }
    }
}
