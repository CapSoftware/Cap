use super::{Config, invalid};
use cap_media_info::try_empty_video_frame;
use ffmpeg::{ffi, frame::Video};
use serde::{Deserialize, Serialize};
use std::{
    ffi::{CString, c_void},
    fs::File,
    io,
    os::fd::{AsFd, AsRawFd, FromRawFd},
};

pub(super) const MAX_PENDING: usize = 32;
const MAX_BYTES: usize = 256 * 1024 * 1024;

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Layout {
    planes: Vec<(usize, i32)>,
    size: usize,
    pub(super) capacity: usize,
}

impl Layout {
    pub(super) fn new(frame: &Video) -> io::Result<Self> {
        let buffer = unsafe { (*frame.as_ptr()).buf[0].as_ref() }
            .ok_or_else(|| invalid("missing video allocation"))?;
        let page = usize::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) })
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| invalid("invalid page size"))?;
        let size = buffer
            .size
            .checked_next_multiple_of(page)
            .filter(|n| *n > 0 && *n <= MAX_BYTES)
            .ok_or_else(|| invalid("invalid video allocation"))?;
        let mut planes = Vec::new();
        for i in 0..frame.planes() {
            let raw = unsafe { &*frame.as_ptr() };
            let stride = raw.linesize[i];
            let length = usize::try_from(stride)
                .ok()
                .and_then(|n| n.checked_mul(frame.plane_height(i) as usize))
                .filter(|n| *n > 0)
                .ok_or_else(|| invalid("invalid video plane length"))?;
            let offset = (raw.data[i] as usize)
                .checked_sub(buffer.data as usize)
                .filter(|offset| {
                    offset
                        .checked_add(length)
                        .is_some_and(|end| end <= buffer.size)
                })
                .ok_or_else(|| invalid("invalid video plane offset"))?;
            planes.push((offset, stride));
        }
        Ok(Self {
            planes,
            size,
            capacity: (MAX_BYTES / size).min(MAX_PENDING) + 1,
        })
    }

    fn bytes(&self) -> u64 {
        (self.size * self.capacity) as u64
    }
}

struct Mapping {
    address: *mut c_void,
    size: usize,
}

impl Drop for Mapping {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.address, self.size) };
    }
}

unsafe extern "C" fn unmap(opaque: *mut c_void, _: *mut u8) {
    drop(unsafe { Box::from_raw(opaque.cast::<Mapping>()) });
}

pub struct WritableFrame<'a>(&'a mut Video);

impl<'a> From<&'a mut Video> for WritableFrame<'a> {
    fn from(frame: &'a mut Video) -> Self {
        Self(frame)
    }
}

impl std::ops::Deref for WritableFrame<'_> {
    type Target = Video;

    fn deref(&self) -> &Video {
        self.0
    }
}

impl WritableFrame<'_> {
    pub fn data_mut(&mut self, index: usize) -> &mut [u8] {
        self.0.data_mut(index)
    }
}

pub struct Frames {
    pub(super) file: File,
    pub(super) layout: Layout,
    format: ffmpeg::format::Pixel,
    width: u32,
    height: u32,
    mapped: Vec<Option<Video>>,
    writable: bool,
}

impl Frames {
    pub fn create(config: &Config) -> io::Result<Self> {
        config.validate()?;
        let id = unsafe { (u64::from(libc::arc4random()) << 32) | u64::from(libc::arc4random()) };
        let name = CString::new(format!("/cap-{id:016x}"))?;
        let flags = libc::O_RDWR | libc::O_CREAT | libc::O_EXCL;
        let fd = unsafe { libc::shm_open(name.as_ptr(), flags, 0o600 as libc::c_int) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let file = unsafe { File::from_raw_fd(fd) };
        if unsafe { libc::shm_unlink(name.as_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Self::new(file, &config.frame()?, true)
    }

    pub(super) fn inherited(config: &Config) -> io::Result<Self> {
        let file = File::from(io::stdout().as_fd().try_clone_to_owned()?);
        Self::new(file, &config.frame()?, false)
    }

    fn new(file: File, frame: &Video, writable: bool) -> io::Result<Self> {
        let layout = Layout::new(frame)?;
        if writable {
            file.set_len(layout.bytes())?;
        } else if file.metadata()?.len() != layout.bytes() {
            return Err(invalid("invalid shared frame pool size"));
        }
        Ok(Self {
            file,
            layout,
            writable,
            format: frame.format(),
            width: frame.width(),
            height: frame.height(),
            mapped: Vec::new(),
        })
    }

    fn map(&self, index: usize) -> io::Result<Video> {
        let mut frame = try_empty_video_frame().map_err(io::Error::other)?;
        frame.set_format(self.format);
        frame.set_width(self.width);
        frame.set_height(self.height);
        let size = self.layout.size;
        let protection = if self.writable {
            libc::PROT_READ | libc::PROT_WRITE
        } else {
            libc::PROT_READ
        };
        let address = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                size,
                protection,
                libc::MAP_SHARED,
                self.file.as_raw_fd(),
                (index * size) as libc::off_t,
            )
        };
        if address == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        // The codec may retain an AVBufferRef after send_frame or the last packet.
        // Bind the mapping to that reference, not to the lifetime of the worker loop.
        let mapping = Box::into_raw(Box::new(Mapping { address, size }));
        unsafe {
            let raw = frame.as_mut_ptr();
            (*raw).buf[0] = ffi::av_buffer_create(
                address.cast(),
                size,
                Some(unmap),
                mapping.cast(),
                if self.writable {
                    0
                } else {
                    ffi::AV_BUFFER_FLAG_READONLY
                },
            );
            if (*raw).buf[0].is_null() {
                drop(Box::from_raw(mapping));
                return Err(io::Error::other("failed to wrap shared frame"));
            }
            for (i, &(offset, stride)) in self.layout.planes.iter().enumerate() {
                (*raw).data[i] = address.cast::<u8>().add(offset);
                (*raw).linesize[i] = stride;
            }
        }
        Ok(frame)
    }

    pub fn pending_limit(&self) -> usize {
        self.layout.capacity - 1
    }

    fn retained(frame: &Video) -> bool {
        unsafe { ffi::av_buffer_get_ref_count((*frame.as_ptr()).buf[0]) != 1 }
    }

    pub(super) fn release_inputs(&mut self) -> u64 {
        debug_assert!(!self.writable);
        let mut held = 0;
        for (index, slot) in self.mapped.iter_mut().enumerate() {
            if slot.as_ref().is_some_and(Self::retained) {
                held |= 1 << index;
            } else if index != 0 {
                *slot = None;
            }
        }
        held
    }

    fn get(&mut self, index: usize) -> io::Result<&mut Video> {
        if index >= self.layout.capacity {
            return Err(invalid("shared video slot outside pool"));
        }
        if self.mapped.len() <= index {
            self.mapped.resize_with(index + 1, || None);
        }
        if self.mapped[index].is_none() {
            self.mapped[index] = Some(self.map(index)?);
        }
        let frame = self.mapped[index].as_mut().unwrap();
        if Self::retained(frame) {
            return Err(invalid("video slot still in use"));
        }
        Ok(frame)
    }

    pub fn acquire(&mut self, busy: u64) -> io::Result<(u8, WritableFrame<'_>)> {
        if !self.writable {
            return Err(invalid("read-only video pool"));
        }
        let index = busy.trailing_ones() as u8;
        Ok((index, self.get(index as usize)?.into()))
    }

    pub fn preserve_first(&mut self, busy: u64) -> io::Result<Option<u8>> {
        let index = (busy | 1).trailing_ones() as usize;
        if !self.writable || self.mapped.first().is_none_or(Option::is_none) {
            return Err(invalid("missing capture frame"));
        }
        if index >= self.layout.capacity {
            return Ok(None);
        }
        self.get(index)?;
        let (first, rest) = self.mapped.split_at_mut(index);
        let source = first[0].as_ref().unwrap();
        let backup = rest[0].as_mut().unwrap();
        for plane in 0..source.planes() {
            backup.data_mut(plane).copy_from_slice(source.data(plane));
        }
        Ok(Some(index as u8))
    }

    pub(super) fn input(&mut self, index: u8) -> io::Result<&mut Video> {
        if self.writable {
            return Err(invalid("invalid video input slot"));
        }
        self.get(index as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cap_media_info::{Pixel, try_video_frame};

    #[test]
    fn mapped_planes_match_ffmpeg_and_survive_replay() {
        for format in [Pixel::NV12, Pixel::BGRA, Pixel::UYVY422] {
            let template = try_video_frame(format, 318, 239).unwrap();
            let file = tempfile::tempfile().unwrap();
            let mut writer = Frames::new(file.try_clone().unwrap(), &template, true).unwrap();
            let mut reader = Frames::new(file.try_clone().unwrap(), &template, false).unwrap();
            assert!(writer.mapped.is_empty());
            assert!(reader.acquire(0).is_err());
            assert!(reader.input(255).is_err());
            assert!(writer.acquire(u64::MAX).is_err());
            assert!(
                Frames::new(
                    file.try_clone().unwrap(),
                    &try_video_frame(format, 640, 480).unwrap(),
                    false
                )
                .is_err()
            );
            for index in 0..4 {
                let (slot, mut frame) = writer.acquire((1 << index) - 1).unwrap();
                assert_eq!(slot, index);
                assert_eq!(template.planes(), frame.planes());
                for i in 0..frame.planes() {
                    assert_eq!(template.stride(i), frame.stride(i));
                    frame.data_mut(i).fill(index + 27 * i as u8);
                }
            }
            drop(reader);
            let mut replacement = Frames::new(file, &template, false).unwrap();
            for index in 0..4 {
                let frame = replacement.input(index).unwrap();
                for i in 0..frame.planes() {
                    assert!(frame.data(i).iter().all(|b| *b == index + 27 * i as u8));
                }
            }
        }
    }

    #[test]
    fn codec_references_prevent_reuse_even_after_a_packet_arrives() {
        let template = try_video_frame(Pixel::NV12, 320, 240).unwrap();
        let file = tempfile::tempfile().unwrap();
        let mut writer = Frames::new(file.try_clone().unwrap(), &template, true).unwrap();
        let mut reader = Frames::new(file, &template, false).unwrap();
        let frame = reader.input(0).unwrap();
        let mut retained = unsafe { ffi::av_frame_clone(frame.as_ptr()) };
        assert!(!retained.is_null());
        assert_eq!(reader.release_inputs(), 1);
        assert!(reader.input(0).is_err());
        assert_eq!(writer.acquire(reader.release_inputs()).unwrap().0, 1);
        unsafe { ffi::av_frame_free(&mut retained) };
        assert_eq!(writer.acquire(reader.release_inputs()).unwrap().0, 0);
        assert!(reader.mapped[0].is_some());
    }

    #[test]
    fn delayed_frames_survive_overwriting_the_capture_slot() {
        let template = try_video_frame(Pixel::NV12, 318, 239).unwrap();
        let file = tempfile::tempfile().unwrap();
        let mut writer = Frames::new(file.try_clone().unwrap(), &template, true).unwrap();
        let mut reader = Frames::new(file, &template, false).unwrap();
        let (_, mut first) = writer.acquire(0).unwrap();
        first.data_mut(0).fill(7);
        first.data_mut(1).fill(9);
        assert_eq!(writer.preserve_first(u64::MAX).unwrap(), None);
        let slot = writer.preserve_first(0b111).unwrap().unwrap();
        assert_eq!(slot, 3);
        let (_, mut next) = writer.acquire(0).unwrap();
        next.data_mut(0).fill(1);
        next.data_mut(1).fill(2);
        let saved = reader.input(slot).unwrap();
        assert!(saved.data(0).iter().all(|b| *b == 7));
        assert!(saved.data(1).iter().all(|b| *b == 9));
        assert_eq!(reader.release_inputs(), 0);
        assert!(reader.mapped[3].is_none());
    }

    #[test]
    fn replay_pool_obeys_both_bounds_and_maps_only_used_slots() {
        for (width, height) in [(320, 240), (3840, 2160)] {
            let template = try_video_frame(Pixel::NV12, width, height).unwrap();
            let file = tempfile::tempfile().unwrap();
            let mut writer = Frames::new(file, &template, true).unwrap();
            let limit = writer.pending_limit();
            assert_eq!(limit, MAX_PENDING.min(MAX_BYTES / writer.layout.size));
            assert_eq!(writer.acquire((1 << limit) - 1).unwrap().0 as usize, limit);
            assert!(writer.acquire((1 << (limit + 1)) - 1).is_err());
            assert_eq!(writer.mapped.iter().flatten().count(), 1);
        }
    }
}
