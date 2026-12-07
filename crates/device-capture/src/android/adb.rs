use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const DEFAULT_SERVER_PORT: u16 = 5037;
const CONNECT_TIMEOUT: Duration = Duration::from_millis(300);
const SYNC_CHUNK: usize = 64 * 1024;

#[derive(Debug, thiserror::Error)]
pub(crate) enum AdbError {
    #[error("no adb server is answering")]
    NoServer,
    #[error("{0}")]
    Failed(String),
    #[error("timed out")]
    TimedOut,
    #[error(transparent)]
    Io(#[from] io::Error),
}

pub(crate) fn server_addr() -> SocketAddr {
    let port = std::env::var("ANDROID_ADB_SERVER_PORT")
        .ok()
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(DEFAULT_SERVER_PORT);
    SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port))
}

struct Connection {
    stream: TcpStream,
}

impl Connection {
    fn open(addr: SocketAddr, timeout: Duration) -> Result<Self, AdbError> {
        let stream =
            TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).map_err(|_| AdbError::NoServer)?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        Ok(Self { stream })
    }

    fn request(&mut self, request: &str) -> Result<(), AdbError> {
        if request.len() > 0xffff {
            return Err(AdbError::Failed("adb request too long".into()));
        }
        let framed = format!("{:04x}{request}", request.len());
        self.stream.write_all(framed.as_bytes()).map_err(map_io)?;
        self.read_status()
    }

    fn read_status(&mut self) -> Result<(), AdbError> {
        let mut status = [0u8; 4];
        self.stream.read_exact(&mut status).map_err(map_io)?;
        match &status {
            b"OKAY" => Ok(()),
            b"FAIL" => Err(AdbError::Failed(self.read_hex_string()?)),
            other => Err(AdbError::Failed(format!(
                "unexpected adb status {:?}",
                String::from_utf8_lossy(other)
            ))),
        }
    }

    fn read_hex_string(&mut self) -> Result<String, AdbError> {
        let mut len = [0u8; 4];
        self.stream.read_exact(&mut len).map_err(map_io)?;
        let len = std::str::from_utf8(&len)
            .ok()
            .and_then(|hex| usize::from_str_radix(hex, 16).ok())
            .ok_or_else(|| AdbError::Failed("bad adb length prefix".into()))?;
        let mut body = vec![0u8; len];
        self.stream.read_exact(&mut body).map_err(map_io)?;
        Ok(String::from_utf8_lossy(&body).into_owned())
    }
}

fn map_io(err: io::Error) -> AdbError {
    match err.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => AdbError::TimedOut,
        _ => AdbError::Io(err),
    }
}

pub(crate) fn host_query(request: &str, timeout: Duration) -> Result<String, AdbError> {
    host_query_at(server_addr(), request, timeout)
}

fn host_query_at(addr: SocketAddr, request: &str, timeout: Duration) -> Result<String, AdbError> {
    let mut conn = Connection::open(addr, timeout)?;
    conn.request(request)?;
    conn.read_hex_string()
}

pub(crate) fn open_service(
    serial: &str,
    service: &str,
    timeout: Duration,
) -> Result<TcpStream, AdbError> {
    open_service_at(server_addr(), serial, service, timeout)
}

fn open_service_at(
    addr: SocketAddr,
    serial: &str,
    service: &str,
    timeout: Duration,
) -> Result<TcpStream, AdbError> {
    let mut conn = Connection::open(addr, timeout)?;
    conn.request(&format!("host:transport:{serial}"))?;
    conn.request(service)?;
    Ok(conn.stream)
}

pub(crate) fn shell(serial: &str, command: &str, timeout: Duration) -> Result<String, AdbError> {
    shell_at(server_addr(), serial, command, timeout)
}

fn shell_at(
    addr: SocketAddr,
    serial: &str,
    command: &str,
    timeout: Duration,
) -> Result<String, AdbError> {
    let deadline = Instant::now() + timeout;
    let mut stream = open_service_at(addr, serial, &format!("shell:{command}"), timeout)?;
    let mut out = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(AdbError::TimedOut);
        }
        stream.set_read_timeout(Some(remaining))?;
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => out.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(map_io(e)),
        }
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

pub(crate) fn push(
    serial: &str,
    remote_path: &str,
    data: &[u8],
    timeout: Duration,
) -> Result<(), AdbError> {
    push_at(server_addr(), serial, remote_path, data, timeout)
}

fn push_at(
    addr: SocketAddr,
    serial: &str,
    remote_path: &str,
    data: &[u8],
    timeout: Duration,
) -> Result<(), AdbError> {
    let mut stream = open_service_at(addr, serial, "sync:", timeout)?;
    stream
        .write_all(&sync_send_request(remote_path, data))
        .map_err(map_io)?;

    let mut reply = [0u8; 8];
    stream.read_exact(&mut reply).map_err(map_io)?;
    let len = u32::from_le_bytes([reply[4], reply[5], reply[6], reply[7]]) as usize;
    match &reply[..4] {
        b"OKAY" => {
            let _ = stream.write_all(b"QUIT\0\0\0\0");
            Ok(())
        }
        b"FAIL" => {
            let mut message = vec![0u8; len.min(4096)];
            stream.read_exact(&mut message).map_err(map_io)?;
            Err(AdbError::Failed(
                String::from_utf8_lossy(&message).into_owned(),
            ))
        }
        other => Err(AdbError::Failed(format!(
            "unexpected sync reply {:?}",
            String::from_utf8_lossy(other)
        ))),
    }
}

fn sync_send_request(remote_path: &str, data: &[u8]) -> Vec<u8> {
    let path_and_mode = format!("{remote_path},{}", 0o100_644);
    let mut out = Vec::with_capacity(data.len() + data.len() / SYNC_CHUNK * 8 + 64);
    out.extend_from_slice(b"SEND");
    out.extend_from_slice(&(path_and_mode.len() as u32).to_le_bytes());
    out.extend_from_slice(path_and_mode.as_bytes());
    for chunk in data.chunks(SYNC_CHUNK) {
        out.extend_from_slice(b"DATA");
        out.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
        out.extend_from_slice(chunk);
    }
    let mtime = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as u32)
        .unwrap_or(0);
    out.extend_from_slice(b"DONE");
    out.extend_from_slice(&mtime.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{net::TcpListener, thread};

    fn read_request(stream: &mut TcpStream) -> String {
        let mut len = [0u8; 4];
        stream.read_exact(&mut len).unwrap();
        let len = usize::from_str_radix(std::str::from_utf8(&len).unwrap(), 16).unwrap();
        let mut body = vec![0u8; len];
        stream.read_exact(&mut body).unwrap();
        String::from_utf8(body).unwrap()
    }

    fn fake_server(
        handler: impl FnOnce(TcpStream) + Send + 'static,
    ) -> (SocketAddr, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            handler(stream);
        });
        (addr, handle)
    }

    #[test]
    fn host_query_frames_requests_and_reads_the_body() {
        let (addr, handle) = fake_server(|mut stream| {
            assert_eq!(read_request(&mut stream), "host:devices-l");
            stream.write_all(b"OKAY0005hello").unwrap();
        });
        let body = host_query_at(addr, "host:devices-l", Duration::from_secs(2)).unwrap();
        assert_eq!(body, "hello");
        handle.join().unwrap();
    }

    #[test]
    fn fail_replies_carry_the_server_message() {
        let (addr, handle) = fake_server(|mut stream| {
            assert_eq!(read_request(&mut stream), "host:transport:abc");
            stream.write_all(b"FAIL0016device 'abc' not found").unwrap();
        });
        let err = shell_at(addr, "abc", "true", Duration::from_secs(2)).unwrap_err();
        assert!(
            matches!(&err, AdbError::Failed(message) if message == "device 'abc' not found"),
            "{err:?}"
        );
        handle.join().unwrap();
    }

    #[test]
    fn shell_reads_until_eof() {
        let (addr, handle) = fake_server(|mut stream| {
            assert_eq!(read_request(&mut stream), "host:transport:emu");
            stream.write_all(b"OKAY").unwrap();
            assert_eq!(
                read_request(&mut stream),
                "shell:getprop ro.build.version.sdk"
            );
            stream.write_all(b"OKAY34\n").unwrap();
        });
        let out = shell_at(
            addr,
            "emu",
            "getprop ro.build.version.sdk",
            Duration::from_secs(2),
        )
        .unwrap();
        assert_eq!(out, "34\n");
        handle.join().unwrap();
    }

    #[test]
    fn shell_times_out_on_a_silent_device() {
        let (addr, handle) = fake_server(|mut stream| {
            read_request(&mut stream);
            stream.write_all(b"OKAY").unwrap();
            read_request(&mut stream);
            stream.write_all(b"OKAY").unwrap();
            let mut sink = [0u8; 1];
            let _ = stream.read_exact(&mut sink);
        });
        let started = Instant::now();
        let err = shell_at(addr, "emu", "sleep 100", Duration::from_millis(300)).unwrap_err();
        assert!(matches!(err, AdbError::TimedOut), "{err:?}");
        assert!(started.elapsed() < Duration::from_secs(2));
        handle.join().unwrap();
    }

    #[test]
    fn missing_server_is_reported_fast() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let started = Instant::now();
        let err = host_query_at(addr, "host:devices-l", Duration::from_secs(2)).unwrap_err();
        assert!(matches!(err, AdbError::NoServer), "{err:?}");
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn push_sends_sync_frames() {
        let data: Vec<u8> = (0..(SYNC_CHUNK + 10)).map(|i| i as u8).collect();
        let expected = data.clone();
        let (addr, handle) = fake_server(move |mut stream| {
            read_request(&mut stream);
            stream.write_all(b"OKAY").unwrap();
            assert_eq!(read_request(&mut stream), "sync:");
            stream.write_all(b"OKAY").unwrap();

            let mut id = [0u8; 4];
            let mut len = [0u8; 4];
            stream.read_exact(&mut id).unwrap();
            assert_eq!(&id, b"SEND");
            stream.read_exact(&mut len).unwrap();
            let mut path = vec![0u8; u32::from_le_bytes(len) as usize];
            stream.read_exact(&mut path).unwrap();
            assert_eq!(path, b"/data/local/tmp/x.jar,33188");

            let mut received = Vec::new();
            loop {
                stream.read_exact(&mut id).unwrap();
                stream.read_exact(&mut len).unwrap();
                if &id == b"DONE" {
                    break;
                }
                assert_eq!(&id, b"DATA");
                let mut chunk = vec![0u8; u32::from_le_bytes(len) as usize];
                stream.read_exact(&mut chunk).unwrap();
                received.extend(chunk);
            }
            assert_eq!(received, expected);
            stream.write_all(b"OKAY\0\0\0\0").unwrap();
        });
        push_at(
            addr,
            "emu",
            "/data/local/tmp/x.jar",
            &data,
            Duration::from_secs(2),
        )
        .unwrap();
        handle.join().unwrap();
    }
}
