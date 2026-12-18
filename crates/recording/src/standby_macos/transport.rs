//! Frames travel from a capture helper to the pipeline as one Mach message
//! each: a send right to the frame's IOSurface plus the `HelperMessage::Frame`
//! that describes it. No pixels are copied. The pipeline checks the sender's
//! pid on every message, so only the helper it launched can deliver.

use crate::standby::HelperMessage;
use cidre::{arc, io as cio};
use std::{
    ffi::{CString, c_char},
    io,
};

type Port = u32;

const COMPLEX: u32 = 0x8000_0000;
const COPY_SEND: u32 = 19;
const PORT_SEND: u8 = 17;
const PORT_DESCRIPTOR: u8 = 0;
const SEND_MSG: i32 = 1;
const RCV_MSG: i32 = 2;
const SEND_TIMEOUT: i32 = 0x10;
const RCV_TIMEOUT: i32 = 0x100;
const RCV_AUDIT: i32 = 3 << 24;
const RCV_TIMED_OUT: i32 = 0x1000_4003;
const RIGHT_RECEIVE: u32 = 1;
const LIMITS_INFO: i32 = 1;
const QUEUE_LIMIT: i32 = 16;
const PAYLOAD: usize = 160;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Header {
    bits: u32,
    size: u32,
    remote: Port,
    local: Port,
    voucher: Port,
    id: i32,
}

#[repr(C, packed(4))]
#[derive(Clone, Copy, Default)]
struct PortDescriptor {
    name: Port,
    pad1: u32,
    pad2: u16,
    disposition: u8,
    kind: u8,
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct FrameMessage {
    header: Header,
    descriptors: u32,
    surface: PortDescriptor,
    len: u32,
    payload: [u8; PAYLOAD],
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct Received {
    message: FrameMessage,
    trailer: [u32; 32],
}

unsafe extern "C" {
    static bootstrap_port: Port;
    static mach_task_self_: Port;
    fn bootstrap_check_in(bp: Port, name: *const c_char, port: *mut Port) -> i32;
    fn bootstrap_look_up(bp: Port, name: *const c_char, port: *mut Port) -> i32;
    fn mach_msg(
        msg: *mut Header,
        option: i32,
        send_size: u32,
        rcv_size: u32,
        rcv_name: Port,
        timeout: u32,
        notify: Port,
    ) -> i32;
    fn mach_port_deallocate(task: Port, name: Port) -> i32;
    fn mach_msg_destroy(msg: *mut Header);
    fn mach_port_mod_refs(task: Port, name: Port, right: u32, delta: i32) -> i32;
    fn mach_port_set_attributes(
        task: Port,
        name: Port,
        flavor: i32,
        info: *const i32,
        count: u32,
    ) -> i32;
    fn IOSurfaceLookupFromMachPort(port: Port) -> Option<arc::R<cio::Surf>>;
    fn IOSurfaceCreateMachPort(surface: &cio::Surf) -> Port;
}

fn task() -> Port {
    unsafe { mach_task_self_ }
}

fn error(what: &str, code: i32) -> io::Error {
    io::Error::other(format!("{what} failed: {code:#x}"))
}

/// The pipeline's end: one receive right per helper, found by name.
pub struct Listener {
    pub name: String,
    port: Port,
}

unsafe impl Send for Listener {}
unsafe impl Sync for Listener {}

impl Listener {
    pub fn new(tag: &str) -> io::Result<Self> {
        let mut id = [0u8; 16];
        unsafe { libc::arc4random_buf(id.as_mut_ptr().cast(), id.len()) };
        let name = format!("so.cap.capture.{tag}.{:032x}", u128::from_ne_bytes(id));
        let c_name = CString::new(name.as_str())?;
        let mut port = 0;
        let code = unsafe { bootstrap_check_in(bootstrap_port, c_name.as_ptr(), &mut port) };
        if code != 0 || port == 0 {
            return Err(error("bootstrap_check_in", code));
        }
        let limit = QUEUE_LIMIT;
        unsafe { mach_port_set_attributes(task(), port, LIMITS_INFO, &limit, 1) };
        Ok(Self { name, port })
    }

    /// Waits up to `timeout_ms` for one frame from `pid`. `Ok(None)` is a
    /// timeout. Messages from any other process are dropped.
    pub fn receive(
        &self,
        pid: u32,
        timeout_ms: u32,
    ) -> io::Result<Option<(HelperMessage, arc::R<cio::Surf>)>> {
        let mut buffer = std::mem::MaybeUninit::<Received>::zeroed();
        let header = buffer.as_mut_ptr().cast::<Header>();
        let code = unsafe {
            mach_msg(
                header,
                RCV_MSG | RCV_TIMEOUT | RCV_AUDIT,
                0,
                std::mem::size_of::<Received>() as u32,
                self.port,
                timeout_ms,
                0,
            )
        };
        if code == RCV_TIMED_OUT {
            return Ok(None);
        }
        if code != 0 {
            return Err(error("mach_msg receive", code));
        }
        let mut received = unsafe { buffer.assume_init() };
        let message = received.message;
        let surface_port = message.surface.name;
        let header = message.header;
        let size = header.size as usize;
        let trailer_at = size.div_ceil(4);
        let base = std::mem::size_of::<FrameMessage>() / 4;
        // Audit trailer: type, size, seqno, two sender words, then the audit
        // token, whose sixth word is the sender's pid.
        let sender = trailer_at
            .checked_sub(base)
            .and_then(|offset| received.trailer.get(offset + 5 + 5).copied());
        let descriptor = message.surface;
        // Anything but a frame is released whole, so a name read from
        // arbitrary bytes is never freed and nothing it carried is leaked: a
        // plain message can still hold a reply port or a voucher.
        if header.bits & COMPLEX == 0 {
            unsafe { mach_msg_destroy(std::ptr::addr_of_mut!(received.message.header)) };
            return Ok(None);
        }
        if size != std::mem::size_of::<FrameMessage>()
            || message.descriptors != 1
            || descriptor.kind != PORT_DESCRIPTOR
            || descriptor.disposition != PORT_SEND
            || sender != Some(pid)
        {
            unsafe { mach_msg_destroy(std::ptr::addr_of_mut!(received.message.header)) };
            return Ok(None);
        }
        let guard = SendRight(surface_port);
        let len = (message.len as usize).min(PAYLOAD);
        let payload = message.payload;
        let frame: HelperMessage = serde_json::from_slice(&payload[..len])
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let surface = unsafe { IOSurfaceLookupFromMachPort(surface_port) }
            .ok_or_else(|| io::Error::other("IOSurface lookup failed"))?;
        drop(guard);
        Ok(Some((frame, surface)))
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        unsafe { mach_port_mod_refs(task(), self.port, RIGHT_RECEIVE, -1) };
    }
}

struct SendRight(Port);

impl Drop for SendRight {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { mach_port_deallocate(task(), self.0) };
        }
    }
}

/// The helper's end.
pub struct Sender {
    port: SendRight,
}

unsafe impl Send for Sender {}

impl Sender {
    pub fn connect(name: &str) -> io::Result<Self> {
        let c_name = CString::new(name)?;
        let mut port = 0;
        let code = unsafe { bootstrap_look_up(bootstrap_port, c_name.as_ptr(), &mut port) };
        if code != 0 || port == 0 {
            return Err(error("bootstrap_look_up", code));
        }
        Ok(Self {
            port: SendRight(port),
        })
    }

    pub fn send(
        &self,
        frame: &HelperMessage,
        surface: &cio::Surf,
        timeout_ms: u32,
    ) -> io::Result<()> {
        let body = serde_json::to_vec(frame).map_err(io::Error::other)?;
        if body.len() > PAYLOAD {
            return Err(io::Error::other("frame message too large"));
        }
        let surface_port = SendRight(unsafe { IOSurfaceCreateMachPort(surface) });
        if surface_port.0 == 0 {
            return Err(io::Error::other("IOSurfaceCreateMachPort failed"));
        }
        let mut payload = [0u8; PAYLOAD];
        payload[..body.len()].copy_from_slice(&body);
        let mut message = FrameMessage {
            header: Header {
                bits: COPY_SEND | COMPLEX,
                size: std::mem::size_of::<FrameMessage>() as u32,
                remote: self.port.0,
                ..Default::default()
            },
            descriptors: 1,
            surface: PortDescriptor {
                name: surface_port.0,
                disposition: COPY_SEND as u8,
                kind: PORT_DESCRIPTOR,
                ..Default::default()
            },
            len: body.len() as u32,
            payload,
        };
        let code = unsafe {
            mach_msg(
                (&mut message as *mut FrameMessage).cast(),
                SEND_MSG | SEND_TIMEOUT,
                std::mem::size_of::<FrameMessage>() as u32,
                0,
                0,
                timeout_ms,
                0,
            )
        };
        if code != 0 {
            return Err(error("mach_msg send", code));
        }
        Ok(())
    }
}
