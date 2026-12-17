use std::{
    ffi::{c_int, c_void},
    fs::{File, OpenOptions},
    io::{self, Seek, SeekFrom, Write},
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    ptr::{self, NonNull},
};

use ffmpeg::format as avformat;

use crate::remux::RemuxError;

const MIN_OUTPUT_BUFFER_SIZE: usize = 64 * 1024;
const MAX_OUTPUT_BUFFER_SIZE: usize = 8 * 1024 * 1024;
const AVIO_CHUNK_SIZE: usize = 256 * 1024;

struct BufferedWriter {
    file: File,
    buf: Vec<u8>,
    buf_start: u64,
    pos: u64,
    len: u64,
    file_pos: u64,
    failure: Option<io::Error>,
}

impl BufferedWriter {
    fn new(file: File, expected_bytes: u64) -> Self {
        let capacity = usize::try_from(expected_bytes)
            .unwrap_or(MAX_OUTPUT_BUFFER_SIZE)
            .clamp(MIN_OUTPUT_BUFFER_SIZE, MAX_OUTPUT_BUFFER_SIZE);
        Self {
            file,
            buf: Vec::with_capacity(capacity),
            buf_start: 0,
            pos: 0,
            len: 0,
            file_pos: 0,
            failure: None,
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        if self.file_pos != self.buf_start {
            self.file.seek(SeekFrom::Start(self.buf_start))?;
            self.file_pos = self.buf_start;
        }
        self.file.write_all(&self.buf)?;
        self.file_pos = self.buf_start + self.buf.len() as u64;
        self.buf.clear();
        self.buf_start = self.pos;
        Ok(())
    }

    fn write_bytes(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        if self.pos != self.buf_start + self.buf.len() as u64 {
            self.flush()?;
            self.buf_start = self.pos;
        }
        let capacity = self.buf.capacity();
        if self.buf.len() + data.len() <= capacity {
            self.buf.extend_from_slice(data);
        } else {
            self.flush()?;
            if data.len() >= capacity {
                if self.file_pos != self.pos {
                    self.file.seek(SeekFrom::Start(self.pos))?;
                    self.file_pos = self.pos;
                }
                self.file.write_all(data)?;
                self.file_pos = self.pos + data.len() as u64;
                self.buf_start = self.file_pos;
            } else {
                self.buf_start = self.pos;
                self.buf.extend_from_slice(data);
            }
        }
        self.pos += data.len() as u64;
        self.len = self.len.max(self.pos);
        Ok(data.len())
    }

    fn seek_pos(&mut self, from: SeekFrom) -> io::Result<u64> {
        let target = match from {
            SeekFrom::Start(offset) => i128::from(offset),
            SeekFrom::Current(offset) => i128::from(self.pos) + i128::from(offset),
            SeekFrom::End(offset) => i128::from(self.len) + i128::from(offset),
        };
        if !(0..=i128::from(i64::MAX)).contains(&target) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid buffered output seek",
            ));
        }
        let target = target as u64;
        if target == self.pos {
            return Ok(target);
        }
        self.flush()?;
        self.pos = target;
        self.buf_start = target;
        Ok(target)
    }

    fn record_failure(&mut self, error: io::Error) -> c_int {
        if self.failure.is_none() {
            self.failure = Some(error);
        }
        ffmpeg::ffi::AVERROR(ffmpeg::ffi::EIO)
    }
}

unsafe extern "C" fn write_packet(opaque: *mut c_void, buffer: *const u8, size: c_int) -> c_int {
    if opaque.is_null() || buffer.is_null() || size < 0 {
        return ffmpeg::ffi::AVERROR(ffmpeg::ffi::EINVAL);
    }
    if size == 0 {
        return 0;
    }
    let writer = unsafe { &mut *opaque.cast::<BufferedWriter>() };
    let data = unsafe { std::slice::from_raw_parts(buffer, size as usize) };
    match catch_unwind(AssertUnwindSafe(|| writer.write_bytes(data))) {
        Ok(Ok(count)) => count as c_int,
        Ok(Err(error)) => writer.record_failure(error),
        Err(_) => writer.record_failure(io::Error::other("Buffered output write panicked")),
    }
}

unsafe extern "C" fn seek_output(opaque: *mut c_void, offset: i64, whence: c_int) -> i64 {
    if opaque.is_null() {
        return i64::from(ffmpeg::ffi::AVERROR(ffmpeg::ffi::EINVAL));
    }
    let writer = unsafe { &mut *opaque.cast::<BufferedWriter>() };
    let from = match whence & !ffmpeg::ffi::AVSEEK_FORCE {
        ffmpeg::ffi::AVSEEK_SIZE => return writer.len as i64,
        ffmpeg::ffi::SEEK_SET if offset >= 0 => SeekFrom::Start(offset as u64),
        ffmpeg::ffi::SEEK_CUR => SeekFrom::Current(offset),
        ffmpeg::ffi::SEEK_END => SeekFrom::End(offset),
        _ => return i64::from(ffmpeg::ffi::AVERROR(ffmpeg::ffi::EINVAL)),
    };
    match catch_unwind(AssertUnwindSafe(|| writer.seek_pos(from))) {
        Ok(Ok(position)) => position as i64,
        Ok(Err(error)) => i64::from(writer.record_failure(error)),
        Err(_) => {
            i64::from(writer.record_failure(io::Error::other("Buffered output seek panicked")))
        }
    }
}

#[cfg(windows)]
fn preallocate_file(file: &File, bytes: u64) {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::{
        Foundation::HANDLE,
        Storage::FileSystem::{
            FILE_ALLOCATION_INFO, FileAllocationInfo, SetFileInformationByHandle,
        },
    };
    if bytes == 0 || bytes > i64::MAX as u64 {
        return;
    }
    let info = FILE_ALLOCATION_INFO {
        AllocationSize: bytes as i64,
    };
    let _ = unsafe {
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            FileAllocationInfo,
            ptr::from_ref(&info).cast(),
            std::mem::size_of::<FILE_ALLOCATION_INFO>() as u32,
        )
    };
}

#[cfg(not(windows))]
fn preallocate_file(_file: &File, _bytes: u64) {}

struct OutputIoContext {
    context: NonNull<ffmpeg::ffi::AVIOContext>,
    writer: Box<BufferedWriter>,
}

impl OutputIoContext {
    fn new(writer: BufferedWriter) -> Result<Self, RemuxError> {
        let mut writer = Box::new(writer);
        let buffer = unsafe { ffmpeg::ffi::av_malloc(AVIO_CHUNK_SIZE) }.cast::<u8>();
        if buffer.is_null() {
            return Err(io::Error::from(io::ErrorKind::OutOfMemory).into());
        }
        let context = unsafe {
            ffmpeg::ffi::avio_alloc_context(
                buffer,
                AVIO_CHUNK_SIZE as c_int,
                1,
                ptr::from_mut(writer.as_mut()).cast(),
                None,
                Some(write_packet),
                Some(seek_output),
            )
        };
        let Some(context) = NonNull::new(context) else {
            unsafe { ffmpeg::ffi::av_free(buffer.cast()) };
            return Err(io::Error::from(io::ErrorKind::OutOfMemory).into());
        };
        Ok(Self { context, writer })
    }
}

impl Drop for OutputIoContext {
    fn drop(&mut self) {
        let _ = self.writer.flush();
        let mut context = self.context.as_ptr();
        unsafe {
            ffmpeg::ffi::av_free((*context).buffer.cast());
            (*context).buffer = ptr::null_mut();
            ffmpeg::ffi::avio_context_free(&mut context);
        }
    }
}

pub(crate) struct BufferedMp4Output {
    // Dropped before `io` so AVFormatContext releases its reference while pb is alive.
    output: Option<avformat::context::Output>,
    io: OutputIoContext,
}

impl BufferedMp4Output {
    pub(crate) fn create(path: &Path, expected_bytes: u64) -> Result<Self, RemuxError> {
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)?;
        preallocate_file(&file, expected_bytes);
        let io = OutputIoContext::new(BufferedWriter::new(file, expected_bytes))?;
        let mut ps = ptr::null_mut();
        let ret = unsafe {
            ffmpeg::ffi::avformat_alloc_output_context2(
                &mut ps,
                ptr::null_mut(),
                c"mp4".as_ptr(),
                ptr::null(),
            )
        };
        if ret < 0 || ps.is_null() {
            return Err(if ret < 0 {
                ffmpeg::Error::from(ret).into()
            } else {
                ffmpeg::Error::Unknown.into()
            });
        }
        unsafe {
            (*ps).pb = io.context.as_ptr();
            (*ps).flags |= ffmpeg::ffi::AVFMT_FLAG_CUSTOM_IO;
        }
        let output = unsafe { avformat::context::Output::wrap(ps) };
        Ok(Self {
            output: Some(output),
            io,
        })
    }

    pub(crate) fn context_mut(&mut self) -> &mut avformat::context::Output {
        self.output.as_mut().expect("output context active")
    }

    pub(crate) fn run<T>(
        path: &Path,
        expected_bytes: u64,
        operation: impl FnOnce(&mut avformat::context::Output) -> Result<T, RemuxError>,
    ) -> Result<T, RemuxError> {
        let mut output = Self::create(path, expected_bytes)?;
        let result = operation(output.context_mut());
        if let Some(error) = output.io.writer.failure.take() {
            return Err(error.into());
        }
        let value = result?;
        output.finish()?;
        Ok(value)
    }

    pub(crate) fn finish(mut self) -> Result<(), RemuxError> {
        self.detach_output();
        self.io.writer.flush()?;
        if let Some(error) = self.io.writer.failure.take() {
            return Err(error.into());
        }
        Ok(())
    }

    fn detach_output(&mut self) {
        if let Some(mut output) = self.output.take() {
            unsafe {
                ffmpeg::ffi::avio_flush(self.io.context.as_ptr());
                // rust-ffmpeg's Output destructor unconditionally calls avio_close((*ptr).pb),
                // which expects a URLContext in opaque. Clear pb before drop so OutputIoContext
                // owns freeing the custom AVIOContext.
                (*output.as_mut_ptr()).pb = ptr::null_mut();
            }
            drop(output);
        }
    }
}

impl Drop for BufferedMp4Output {
    fn drop(&mut self) {
        self.detach_output();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffered_writer_handles_sequential_writes_and_header_patch_seeks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("patched.bin");
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .unwrap();
        let mut writer = BufferedWriter::new(file, 1024);
        writer.write_bytes(b"0000mdat").unwrap();
        let payload = vec![0xABu8; 100_000];
        writer.write_bytes(&payload).unwrap();
        let end = writer.seek_pos(SeekFrom::End(0)).unwrap();
        assert_eq!(end, 100_008);
        writer.seek_pos(SeekFrom::Start(0)).unwrap();
        writer.write_bytes(b"SIZE").unwrap();
        writer.seek_pos(SeekFrom::Start(end)).unwrap();
        writer.write_bytes(b"moov").unwrap();
        writer.flush().unwrap();

        let written = std::fs::read(&path).unwrap();
        assert_eq!(written.len(), 100_012);
        assert_eq!(&written[..8], b"SIZEmdat");
        assert!(written[8..100_008].iter().all(|&b| b == 0xAB));
        assert_eq!(&written[100_008..], b"moov");
    }
}
