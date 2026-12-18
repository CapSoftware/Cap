use super::{Config, EncodedPacket, H264EncoderBuilder, MAX_HEADER, MAX_OUTPUT, invalid};
use cidre::{arc, cm, cv};
use std::{
    ffi::{CString, c_char, c_void},
    io,
    ptr::NonNull,
};

#[repr(C)]
#[derive(Default)]
struct Packet {
    data: *const u8,
    len: usize,
    header: *const u8,
    header_len: usize,
    key: bool,
}

unsafe extern "C" {
    fn cap_surface_listen(name: *const c_char) -> u32;
    fn cap_surface_accept(listener: u32, pid: i32) -> u32;
    fn cap_surface_close(port: u32, receiver: bool);
    fn cap_surface_id(image: &cv::ImageBuf, width: u32, height: u32) -> u32;
    fn cap_surface_send(port: u32, image: &cv::ImageBuf) -> bool;
    fn cap_surface_copy(
        image: &cv::ImageBuf,
        width: u32,
        height: u32,
    ) -> Option<arc::R<cm::SampleBuf>>;
    fn cap_surface_open(
        name: *const c_char,
        width: u32,
        height: u32,
        num: i32,
        den: i32,
        bitrate: usize,
        packet: &mut Packet,
    ) -> *mut c_void;
    fn cap_surface_submit(
        encoder: *mut c_void,
        request: u8,
        pts: i64,
        scale: i32,
        first: bool,
        slot: bool,
    ) -> bool;
    fn cap_surface_receive(encoder: *mut c_void, slot: bool, packet: &mut Packet) -> bool;
    fn cap_surface_release_scratch();
    fn cap_surface_destroy(encoder: *mut c_void);
}

pub fn copy_sample(
    sample: &cm::SampleBuf,
    width: u32,
    height: u32,
) -> io::Result<arc::R<cm::SampleBuf>> {
    let image = sample
        .image_buf()
        .ok_or_else(|| invalid("missing capture image"))?;
    if image.pixel_format() != cv::PixelFormat::_420V
        || width == 0
        || height == 0
        || u64::from(width) * u64::from(height) > 64 * 1024 * 1024
    {
        return Err(invalid("invalid NV12 copy"));
    }
    unsafe { cap_surface_copy(image, width, height) }
        .ok_or_else(|| invalid("could not copy capture image"))
}

pub(super) struct Listener {
    pub name: String,
    port: u32,
}

impl Listener {
    pub fn new() -> io::Result<Self> {
        let mut id = [0u8; 16];
        unsafe { libc::arc4random_buf(id.as_mut_ptr().cast(), id.len()) };
        let name = format!("so.cap.encoder.{:032x}", u128::from_ne_bytes(id));
        let port = unsafe { cap_surface_listen(CString::new(name.as_str())?.as_ptr()) };
        if port == 0 {
            return Err(invalid("cannot create surface rendezvous"));
        }
        Ok(Self { name, port })
    }

    pub fn accept(self, pid: u32, config: &Config) -> io::Result<Sender> {
        let port = unsafe { cap_surface_accept(self.port, pid as i32) };
        if port == 0 || port == u32::MAX {
            return Err(invalid("missing surface channel from encoder"));
        }
        Ok(Sender {
            port,
            ids: [0; 3],
            next: 0,
            width: config.width,
            height: config.height,
        })
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        unsafe { cap_surface_close(self.port, true) };
    }
}

pub(super) struct Sender {
    port: u32,
    ids: [u32; 3],
    next: usize,
    width: u32,
    height: u32,
}

impl Sender {
    pub fn send(&mut self, sample: &cm::SampleBuf, mut reusable: bool) -> io::Result<u8> {
        let copy;
        let mut image = sample
            .image_buf()
            .ok_or_else(|| invalid("missing capture image"))?;
        let mut id = unsafe { cap_surface_id(image, self.width, self.height) };
        if id == 0 {
            reusable = false;
            copy = copy_sample(sample, self.width, self.height)?;
            image = copy
                .image_buf()
                .ok_or_else(|| invalid("missing copied image"))?;
            id = unsafe { cap_surface_id(image, self.width, self.height) };
        }
        if id == 0 {
            return Err(invalid("missing capture surface"));
        }
        if let Some(index) = self.ids.iter().position(|cached| *cached == id) {
            return Ok(index as u8);
        }
        if !unsafe { cap_surface_send(self.port, image) } {
            return Err(invalid("surface transfer failed"));
        }
        if !reusable {
            return Ok(0x80 | self.ids.len() as u8);
        }
        let index = self.next;
        self.ids[index] = id;
        self.next = (index + 1) % self.ids.len();
        Ok(index as u8 | 0x80)
    }
}

impl Drop for Sender {
    fn drop(&mut self) {
        unsafe { cap_surface_close(self.port, false) };
    }
}

pub(super) struct Session {
    handle: NonNull<c_void>,
    pub header: Vec<u8>,
    scale: i32,
    duration: i64,
    next_slot: bool,
    pending: Option<i64>,
}

impl Session {
    pub fn open(config: &Config, name: &str) -> io::Result<Self> {
        if !config.can_use_surfaces() || !name.starts_with("so.cap.encoder.") {
            return Err(invalid("unsupported surface encoder"));
        }
        #[cfg(debug_assertions)]
        crate::video::isolated_self_test::inject_fault("h264_videotoolbox")
            .map_err(io::Error::other)?;
        let (num, den) = config.frame_rate;
        let scale = config.time_base.1;
        let bitrate = H264EncoderBuilder::bitrate_for(
            config.width,
            config.height,
            num as f32 / den as f32,
            config.bpp,
        );
        let mut packet = Packet::default();
        let handle = NonNull::new(unsafe {
            cap_surface_open(
                CString::new(name)?.as_ptr(),
                config.width,
                config.height,
                num,
                den,
                bitrate,
                &mut packet,
            )
        })
        .ok_or_else(|| invalid("VideoToolbox surface encoder unavailable"))?;
        let mut session = Self {
            handle,
            header: Vec::new(),
            scale,
            duration: ((i64::from(scale) * i64::from(den) + i64::from(num) / 2) / i64::from(num))
                .max(1),
            next_slot: false,
            pending: None,
        };
        let test = session.read_packet(packet, 0)?;
        crate::h264::verify_test_packets(&[ffmpeg::Packet::copy(&test.data)], &session.header)
            .map_err(io::Error::other)?;
        unsafe { cap_surface_release_scratch() };
        tracing::info!(
            encoder = "h264_videotoolbox",
            "Selected hardware H264 encoder with zero-copy VideoToolbox input"
        );
        Ok(session)
    }

    pub fn encode(&mut self, request: u8, pts: i64) -> io::Result<Option<EncodedPacket>> {
        let slot = self.next_slot;
        if !unsafe {
            cap_surface_submit(
                self.handle.as_ptr(),
                request,
                pts,
                self.scale,
                self.pending.is_none(),
                slot,
            )
        } {
            return Err(invalid("failed to submit capture surface"));
        }
        let previous = self.drain()?;
        self.pending = Some(pts);
        self.next_slot = !slot;
        Ok(previous)
    }

    pub fn drain(&mut self) -> io::Result<Option<EncodedPacket>> {
        let Some(pts) = self.pending.take() else {
            return Ok(None);
        };
        let mut packet = Packet::default();
        if !unsafe { cap_surface_receive(self.handle.as_ptr(), !self.next_slot, &mut packet) } {
            return Err(invalid("failed to encode capture surface"));
        }
        self.read_packet(packet, pts).map(Some)
    }

    fn read_packet(&mut self, packet: Packet, pts: i64) -> io::Result<EncodedPacket> {
        if packet.data.is_null() || !(1..=MAX_OUTPUT).contains(&packet.len) {
            return Err(invalid("invalid VideoToolbox packet"));
        }
        // The session owns both buffers until its next encode or teardown.
        if packet.key {
            if packet.header.is_null() || !(1..=MAX_HEADER).contains(&packet.header_len) {
                return Err(invalid("missing VideoToolbox stream header"));
            }
            let header = unsafe { std::slice::from_raw_parts(packet.header, packet.header_len) };
            if self.header.is_empty() {
                self.header.extend_from_slice(header);
            } else if self.header != header {
                return Err(invalid("VideoToolbox stream header changed"));
            }
        }
        Ok(EncodedPacket {
            pts,
            dts: pts,
            duration: self.duration,
            is_keyframe: packet.key,
            data: unsafe { std::slice::from_raw_parts(packet.data, packet.len) }.to_vec(),
        })
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe { cap_surface_destroy(self.handle.as_ptr()) };
    }
}
