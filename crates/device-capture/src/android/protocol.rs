use std::io::{self, Read};

pub(crate) const CODEC_H264: u32 = 0x6832_3634;
pub(crate) const CODEC_RAW: u32 = 0x0072_6177;
pub(crate) const DEVICE_NAME_LEN: usize = 64;
pub(crate) const CONTROL_RESET_VIDEO: u8 = 17;

const FLAG_SESSION: u64 = 1 << 63;
const FLAG_CONFIG: u64 = 1 << 62;
const FLAG_KEY_FRAME: u64 = 1 << 61;
const PTS_MASK: u64 = FLAG_KEY_FRAME - 1;
const MAX_PACKET_LEN: u32 = 64 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StreamCodec {
    Disabled,
    ConfigError,
    Codec(u32),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Frame {
    Session {
        width: u32,
        height: u32,
    },
    Config(Vec<u8>),
    Media {
        data: Vec<u8>,
        pts_us: u64,
        keyframe: bool,
    },
}

pub(crate) fn read_codec<R: Read>(reader: &mut R) -> io::Result<StreamCodec> {
    let mut id = [0u8; 4];
    reader.read_exact(&mut id)?;
    Ok(match u32::from_be_bytes(id) {
        0 => StreamCodec::Disabled,
        1 => StreamCodec::ConfigError,
        other => StreamCodec::Codec(other),
    })
}

pub(crate) fn read_device_name<R: Read>(reader: &mut R) -> io::Result<String> {
    let mut field = [0u8; DEVICE_NAME_LEN];
    reader.read_exact(&mut field)?;
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    Ok(String::from_utf8_lossy(&field[..end]).into_owned())
}

pub(crate) fn read_frame<R: Read>(reader: &mut R) -> io::Result<Frame> {
    let mut header = [0u8; 12];
    reader.read_exact(&mut header)?;
    let pts_and_flags = u64::from_be_bytes(header[..8].try_into().unwrap_or_default());
    if pts_and_flags & FLAG_SESSION != 0 {
        let width = u32::from_be_bytes(header[4..8].try_into().unwrap_or_default());
        let height = u32::from_be_bytes(header[8..12].try_into().unwrap_or_default());
        return Ok(Frame::Session { width, height });
    }

    let len = u32::from_be_bytes(header[8..12].try_into().unwrap_or_default());
    if len > MAX_PACKET_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("packet of {len} bytes exceeds the limit"),
        ));
    }
    let mut data = vec![0u8; len as usize];
    reader.read_exact(&mut data)?;

    if pts_and_flags & FLAG_CONFIG != 0 {
        return Ok(Frame::Config(data));
    }
    Ok(Frame::Media {
        data,
        pts_us: pts_and_flags & PTS_MASK,
        keyframe: pts_and_flags & FLAG_KEY_FRAME != 0,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) struct Trickle<'a> {
        data: &'a [u8],
        step: usize,
    }

    impl<'a> Trickle<'a> {
        pub(crate) fn new(data: &'a [u8], step: usize) -> Self {
            Self { data, step }
        }
    }

    impl Read for Trickle<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.step.min(buf.len()).min(self.data.len());
            buf[..n].copy_from_slice(&self.data[..n]);
            self.data = &self.data[n..];
            Ok(n)
        }
    }

    pub(crate) fn session_bytes(width: u32, height: u32, client_resize: bool) -> Vec<u8> {
        let mut out = Vec::new();
        let flags: u32 = 0x8000_0000 | u32::from(client_resize);
        out.extend_from_slice(&flags.to_be_bytes());
        out.extend_from_slice(&width.to_be_bytes());
        out.extend_from_slice(&height.to_be_bytes());
        out
    }

    pub(crate) fn packet_bytes(pts: u64, config: bool, key: bool, payload: &[u8]) -> Vec<u8> {
        let mut flags = if config { FLAG_CONFIG } else { pts };
        if key && !config {
            flags |= FLAG_KEY_FRAME;
        }
        let mut out = Vec::new();
        out.extend_from_slice(&flags.to_be_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        out.extend_from_slice(payload);
        out
    }

    fn video_stream() -> Vec<u8> {
        let mut stream = Vec::new();
        stream.extend_from_slice(&CODEC_H264.to_be_bytes());
        stream.extend(session_bytes(1080, 2400, false));
        stream.extend(packet_bytes(0, true, false, &[0, 0, 0, 1, 0x67, 0x42]));
        stream.extend(packet_bytes(
            16_666,
            false,
            true,
            &[0, 0, 0, 1, 0x65, 1, 2, 3],
        ));
        stream.extend(packet_bytes(33_333, false, false, &[0, 0, 0, 1, 0x41, 9]));
        stream.extend(session_bytes(720, 1600, true));
        stream
    }

    fn parse_all(reader: &mut impl Read) -> (StreamCodec, Vec<Frame>) {
        let codec = read_codec(reader).unwrap();
        let mut frames = Vec::new();
        loop {
            match read_frame(reader) {
                Ok(frame) => frames.push(frame),
                Err(e) => {
                    assert_eq!(e.kind(), io::ErrorKind::UnexpectedEof);
                    break;
                }
            }
        }
        (codec, frames)
    }

    fn expected_frames() -> Vec<Frame> {
        vec![
            Frame::Session {
                width: 1080,
                height: 2400,
            },
            Frame::Config(vec![0, 0, 0, 1, 0x67, 0x42]),
            Frame::Media {
                data: vec![0, 0, 0, 1, 0x65, 1, 2, 3],
                pts_us: 16_666,
                keyframe: true,
            },
            Frame::Media {
                data: vec![0, 0, 0, 1, 0x41, 9],
                pts_us: 33_333,
                keyframe: false,
            },
            Frame::Session {
                width: 720,
                height: 1600,
            },
        ]
    }

    #[test]
    fn parses_a_video_stream() {
        let stream = video_stream();
        let (codec, frames) = parse_all(&mut stream.as_slice());
        assert_eq!(codec, StreamCodec::Codec(CODEC_H264));
        assert_eq!(frames, expected_frames());
    }

    #[test]
    fn parses_when_reads_are_split_across_buffers() {
        let stream = video_stream();
        for step in [1, 3, 5, 7, 13] {
            let (codec, frames) = parse_all(&mut Trickle::new(&stream, step));
            assert_eq!(codec, StreamCodec::Codec(CODEC_H264), "step {step}");
            assert_eq!(frames, expected_frames(), "step {step}");
        }
    }

    #[test]
    fn keeps_the_full_61_bit_pts() {
        let pts = (1u64 << 60) + 12_345;
        let bytes = packet_bytes(pts, false, true, &[1]);
        assert_eq!(
            read_frame(&mut bytes.as_slice()).unwrap(),
            Frame::Media {
                data: vec![1],
                pts_us: pts,
                keyframe: true
            }
        );
    }

    #[test]
    fn reads_disable_codes() {
        assert_eq!(
            read_codec(&mut [0u8, 0, 0, 0].as_slice()).unwrap(),
            StreamCodec::Disabled
        );
        assert_eq!(
            read_codec(&mut [0u8, 0, 0, 1].as_slice()).unwrap(),
            StreamCodec::ConfigError
        );
        assert_eq!(
            read_codec(&mut CODEC_RAW.to_be_bytes().as_slice()).unwrap(),
            StreamCodec::Codec(CODEC_RAW)
        );
    }

    #[test]
    fn truncated_packet_is_an_eof_error() {
        let mut bytes = packet_bytes(10, false, false, &[1, 2, 3, 4]);
        bytes.truncate(bytes.len() - 2);
        let err = read_frame(&mut bytes.as_slice()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn rejects_oversized_packets() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&5u64.to_be_bytes());
        bytes.extend_from_slice(&u32::MAX.to_be_bytes());
        let err = read_frame(&mut bytes.as_slice()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn reads_device_name_field() {
        let mut field = [0u8; DEVICE_NAME_LEN];
        field[..7].copy_from_slice(b"Pixel 9");
        assert_eq!(read_device_name(&mut field.as_slice()).unwrap(), "Pixel 9");
        let full = [b'a'; DEVICE_NAME_LEN];
        assert_eq!(read_device_name(&mut full.as_slice()).unwrap().len(), 64);
    }
}
