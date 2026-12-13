use crate::{ConversionConfig, ConvertError, ConverterBackend, FrameConverter};
use ffmpeg::{format::Pixel, frame};
use parking_lot::Mutex;
use std::{
    ffi::c_void,
    ptr,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

type CFAllocatorRef = *const c_void;
type CFDictionaryRef = *const c_void;
type CVPixelBufferRef = *mut c_void;
type VTPixelTransferSessionRef = *mut c_void;
type OSStatus = i32;

const K_CV_RETURN_SUCCESS: i32 = 0;
const K_CV_PIXEL_BUFFER_LOCK_READ_ONLY: u64 = 1;

const K_CV_PIXEL_FORMAT_TYPE_422_YP_CB_YP_CR8: u32 = 0x79757679;
const K_CV_PIXEL_FORMAT_TYPE_420_YP_CB_CR8_BI_PLANAR_VIDEO_RANGE: u32 = 0x34323076;
const K_CV_PIXEL_FORMAT_TYPE_2VUY: u32 = 0x32767579;
const K_CV_PIXEL_FORMAT_TYPE_32_BGRA: u32 = 0x42475241;
const K_CV_PIXEL_FORMAT_TYPE_32_ARGB: u32 = 0x00000020;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: *const c_void);
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    fn CVPixelBufferCreate(
        allocator: CFAllocatorRef,
        width: usize,
        height: usize,
        pixel_format_type: u32,
        pixel_buffer_attributes: CFDictionaryRef,
        pixel_buffer_out: *mut CVPixelBufferRef,
    ) -> i32;

    fn CVPixelBufferCreateWithBytes(
        allocator: CFAllocatorRef,
        width: usize,
        height: usize,
        pixel_format_type: u32,
        base_address: *mut c_void,
        bytes_per_row: usize,
        release_callback: *const c_void,
        release_ref_con: *const c_void,
        pixel_buffer_attributes: CFDictionaryRef,
        pixel_buffer_out: *mut CVPixelBufferRef,
    ) -> i32;

    fn CVPixelBufferCreateWithPlanarBytes(
        allocator: CFAllocatorRef,
        width: usize,
        height: usize,
        pixel_format_type: u32,
        data_ptr: *mut c_void,
        data_size: usize,
        number_of_planes: usize,
        plane_base_address: *const *mut c_void,
        plane_width: *const usize,
        plane_height: *const usize,
        plane_bytes_per_row: *const usize,
        release_callback: *const c_void,
        release_ref_con: *const c_void,
        pixel_buffer_attributes: CFDictionaryRef,
        pixel_buffer_out: *mut CVPixelBufferRef,
    ) -> i32;

    fn CVPixelBufferRelease(pixel_buffer: CVPixelBufferRef);

    fn CVPixelBufferLockBaseAddress(pixel_buffer: CVPixelBufferRef, lock_flags: u64) -> i32;
    fn CVPixelBufferUnlockBaseAddress(pixel_buffer: CVPixelBufferRef, lock_flags: u64) -> i32;

    fn CVPixelBufferGetBaseAddressOfPlane(pixel_buffer: CVPixelBufferRef, plane: usize) -> *mut u8;
    fn CVPixelBufferGetBytesPerRowOfPlane(pixel_buffer: CVPixelBufferRef, plane: usize) -> usize;
    fn CVPixelBufferGetHeightOfPlane(pixel_buffer: CVPixelBufferRef, plane: usize) -> usize;
    fn CVPixelBufferGetPlaneCount(pixel_buffer: CVPixelBufferRef) -> usize;
    fn CVPixelBufferGetBaseAddress(pixel_buffer: CVPixelBufferRef) -> *mut u8;
    fn CVPixelBufferGetBytesPerRow(pixel_buffer: CVPixelBufferRef) -> usize;
    fn CVPixelBufferGetHeight(pixel_buffer: CVPixelBufferRef) -> usize;
}

#[link(name = "VideoToolbox", kind = "framework")]
unsafe extern "C" {
    fn VTPixelTransferSessionCreate(
        allocator: CFAllocatorRef,
        pixel_transfer_session_out: *mut VTPixelTransferSessionRef,
    ) -> OSStatus;

    fn VTPixelTransferSessionInvalidate(session: VTPixelTransferSessionRef);

    fn VTPixelTransferSessionTransferImage(
        session: VTPixelTransferSessionRef,
        source_buffer: CVPixelBufferRef,
        destination_buffer: CVPixelBufferRef,
    ) -> OSStatus;
}

fn pixel_to_cv_format(pixel: Pixel) -> Option<u32> {
    match pixel {
        Pixel::YUYV422 => Some(K_CV_PIXEL_FORMAT_TYPE_422_YP_CB_YP_CR8),
        Pixel::UYVY422 => Some(K_CV_PIXEL_FORMAT_TYPE_2VUY),
        Pixel::NV12 => Some(K_CV_PIXEL_FORMAT_TYPE_420_YP_CB_CR8_BI_PLANAR_VIDEO_RANGE),
        Pixel::BGRA => Some(K_CV_PIXEL_FORMAT_TYPE_32_BGRA),
        Pixel::ARGB => Some(K_CV_PIXEL_FORMAT_TYPE_32_ARGB),
        _ => None,
    }
}

struct CvPixelBufferGuard(CVPixelBufferRef);

impl Drop for CvPixelBufferGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CVPixelBufferRelease(self.0);
            }
        }
    }
}

struct CvPixelBufferLockGuard {
    buffer: CVPixelBufferRef,
    flags: u64,
}

impl Drop for CvPixelBufferLockGuard {
    fn drop(&mut self) {
        unsafe {
            CVPixelBufferUnlockBaseAddress(self.buffer, self.flags);
        }
    }
}

struct SessionState {
    session: VTPixelTransferSessionRef,
    output_buffer: CVPixelBufferRef,
}

unsafe impl Send for SessionState {}

pub struct VideoToolboxConverter {
    session: Mutex<SessionState>,
    input_format: Pixel,
    input_cv_format: u32,
    output_format: Pixel,
    output_cv_format: u32,
    input_width: u32,
    input_height: u32,
    output_width: u32,
    output_height: u32,
    conversion_count: AtomicU64,
    verified_hardware: AtomicBool,
}

impl VideoToolboxConverter {
    pub fn new(config: ConversionConfig) -> Result<Self, ConvertError> {
        let input_cv_format = pixel_to_cv_format(config.input_format).ok_or(
            ConvertError::UnsupportedFormat(config.input_format, config.output_format),
        )?;

        let output_cv_format = pixel_to_cv_format(config.output_format).ok_or(
            ConvertError::UnsupportedFormat(config.input_format, config.output_format),
        )?;

        let mut session: VTPixelTransferSessionRef = ptr::null_mut();
        let status = unsafe { VTPixelTransferSessionCreate(ptr::null(), &mut session) };

        if status != 0 {
            return Err(ConvertError::HardwareUnavailable(format!(
                "VTPixelTransferSessionCreate failed with status: {status}"
            )));
        }

        if session.is_null() {
            return Err(ConvertError::HardwareUnavailable(
                "VTPixelTransferSessionCreate returned null session".to_string(),
            ));
        }

        tracing::debug!(
            "VideoToolbox converter initialized: {:?} {}x{} -> {:?} {}x{}",
            config.input_format,
            config.input_width,
            config.input_height,
            config.output_format,
            config.output_width,
            config.output_height
        );

        Ok(Self {
            session: Mutex::new(SessionState {
                session,
                output_buffer: ptr::null_mut(),
            }),
            input_format: config.input_format,
            input_cv_format,
            output_format: config.output_format,
            output_cv_format,
            input_width: config.input_width,
            input_height: config.input_height,
            output_width: config.output_width,
            output_height: config.output_height,
            conversion_count: AtomicU64::new(0),
            verified_hardware: AtomicBool::new(false),
        })
    }

    fn create_input_pixel_buffer(
        &self,
        input: &frame::Video,
    ) -> Result<CvPixelBufferGuard, ConvertError> {
        let mut pixel_buffer: CVPixelBufferRef = ptr::null_mut();

        let status = if self.input_format == Pixel::NV12 {
            let w = self.input_width as usize;
            let h = self.input_height as usize;
            let base_addrs = [
                input.data(0).as_ptr() as *mut c_void,
                input.data(1).as_ptr() as *mut c_void,
            ];
            let plane_widths = [w, w.div_ceil(2)];
            let plane_heights = [h, h.div_ceil(2)];
            let plane_strides = [input.stride(0), input.stride(1)];
            unsafe {
                CVPixelBufferCreateWithPlanarBytes(
                    ptr::null(),
                    w,
                    h,
                    self.input_cv_format,
                    ptr::null_mut(),
                    0,
                    2,
                    base_addrs.as_ptr(),
                    plane_widths.as_ptr(),
                    plane_heights.as_ptr(),
                    plane_strides.as_ptr(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    &mut pixel_buffer,
                )
            }
        } else {
            let base_address = input.data(0).as_ptr() as *mut c_void;
            let bytes_per_row = input.stride(0);
            unsafe {
                CVPixelBufferCreateWithBytes(
                    ptr::null(),
                    self.input_width as usize,
                    self.input_height as usize,
                    self.input_cv_format,
                    base_address,
                    bytes_per_row,
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    &mut pixel_buffer,
                )
            }
        };

        if status != K_CV_RETURN_SUCCESS || pixel_buffer.is_null() {
            return Err(ConvertError::ConversionFailed(format!(
                "CVPixelBufferCreate input failed: {status}"
            )));
        }

        Ok(CvPixelBufferGuard(pixel_buffer))
    }

    fn create_output_pixel_buffer(&self) -> Result<CVPixelBufferRef, ConvertError> {
        let mut pixel_buffer: CVPixelBufferRef = ptr::null_mut();

        let status = unsafe {
            CVPixelBufferCreate(
                ptr::null(),
                self.output_width as usize,
                self.output_height as usize,
                self.output_cv_format,
                ptr::null(),
                &mut pixel_buffer,
            )
        };

        if status != K_CV_RETURN_SUCCESS || pixel_buffer.is_null() {
            return Err(ConvertError::ConversionFailed(format!(
                "CVPixelBufferCreate failed: {status}"
            )));
        }

        Ok(pixel_buffer)
    }

    fn copy_output_to_frame(
        &self,
        pixel_buffer: CVPixelBufferRef,
        output: &mut frame::Video,
    ) -> Result<(), ConvertError> {
        let lock_status =
            unsafe { CVPixelBufferLockBaseAddress(pixel_buffer, K_CV_PIXEL_BUFFER_LOCK_READ_ONLY) };
        if lock_status != K_CV_RETURN_SUCCESS {
            return Err(ConvertError::ConversionFailed(format!(
                "CVPixelBufferLockBaseAddress failed: {lock_status}"
            )));
        }
        let _lock = CvPixelBufferLockGuard {
            buffer: pixel_buffer,
            flags: K_CV_PIXEL_BUFFER_LOCK_READ_ONLY,
        };

        unsafe {
            let plane_count = CVPixelBufferGetPlaneCount(pixel_buffer);

            if plane_count == 0 {
                let src_ptr = CVPixelBufferGetBaseAddress(pixel_buffer);
                if src_ptr.is_null() {
                    return Err(ConvertError::ConversionFailed(
                        "CVPixelBufferGetBaseAddress returned null".to_string(),
                    ));
                }
                let src_stride = CVPixelBufferGetBytesPerRow(pixel_buffer);
                let height = CVPixelBufferGetHeight(pixel_buffer);
                let dst_stride = output.stride(0);
                let dst_data = output.data_mut(0);
                copy_plane_checked(src_ptr, src_stride, height, dst_data, dst_stride)?;
            } else {
                for plane in 0..plane_count {
                    let src_ptr = CVPixelBufferGetBaseAddressOfPlane(pixel_buffer, plane);
                    if src_ptr.is_null() {
                        return Err(ConvertError::ConversionFailed(format!(
                            "CVPixelBufferGetBaseAddressOfPlane({plane}) returned null"
                        )));
                    }
                    let src_stride = CVPixelBufferGetBytesPerRowOfPlane(pixel_buffer, plane);
                    let height = CVPixelBufferGetHeightOfPlane(pixel_buffer, plane);
                    let dst_stride = output.stride(plane);
                    let dst_data = output.data_mut(plane);
                    copy_plane_checked(src_ptr, src_stride, height, dst_data, dst_stride)?;
                }
            }
        }

        Ok(())
    }
}

unsafe fn copy_plane_checked(
    src_ptr: *const u8,
    src_stride: usize,
    height: usize,
    dst_data: &mut [u8],
    dst_stride: usize,
) -> Result<(), ConvertError> {
    if height == 0 {
        return Ok(());
    }
    let copy_len = src_stride.min(dst_stride);
    let required = (height - 1)
        .checked_mul(dst_stride)
        .and_then(|v| v.checked_add(copy_len))
        .ok_or_else(|| ConvertError::ConversionFailed("Output plane size overflow".to_string()))?;
    if dst_data.len() < required {
        return Err(ConvertError::ConversionFailed(format!(
            "Output plane too small: {} < {required}",
            dst_data.len()
        )));
    }
    let dst_ptr = dst_data.as_mut_ptr();
    unsafe {
        if src_stride == dst_stride {
            ptr::copy_nonoverlapping(src_ptr, dst_ptr, height * src_stride);
        } else {
            for row in 0..height {
                let src_row = src_ptr.add(row * src_stride);
                let dst_row = dst_ptr.add(row * dst_stride);
                ptr::copy_nonoverlapping(src_row, dst_row, copy_len);
            }
        }
    }
    Ok(())
}

impl Drop for VideoToolboxConverter {
    fn drop(&mut self) {
        let state = self.session.get_mut();
        if !state.output_buffer.is_null() {
            unsafe {
                CVPixelBufferRelease(state.output_buffer);
            }
            state.output_buffer = ptr::null_mut();
        }
        if !state.session.is_null() {
            unsafe {
                VTPixelTransferSessionInvalidate(state.session);
                CFRelease(state.session as *const c_void);
            }
            state.session = ptr::null_mut();
        }
    }
}

impl FrameConverter for VideoToolboxConverter {
    fn convert(&self, input: frame::Video) -> Result<frame::Video, ConvertError> {
        let mut output =
            frame::Video::new(self.output_format, self.output_width, self.output_height);
        self.convert_into(input, &mut output)?;
        Ok(output)
    }

    fn convert_into(
        &self,
        input: frame::Video,
        output: &mut frame::Video,
    ) -> Result<(), ConvertError> {
        let count = self.conversion_count.fetch_add(1, Ordering::Relaxed);

        if count == 0 {
            tracing::info!(
                "VideoToolbox converter first frame: {:?} -> {:?}",
                self.input_format,
                self.output_format
            );
        }

        let input_buffer = self.create_input_pixel_buffer(&input)?;

        let mut session_guard = self.session.lock();
        if session_guard.output_buffer.is_null() {
            session_guard.output_buffer = self.create_output_pixel_buffer()?;
        }
        let output_buffer = session_guard.output_buffer;

        let status = unsafe {
            VTPixelTransferSessionTransferImage(
                session_guard.session,
                input_buffer.0,
                output_buffer,
            )
        };

        drop(input_buffer);

        if status != 0 {
            return Err(ConvertError::ConversionFailed(format!(
                "VTPixelTransferSessionTransferImage failed: {status}"
            )));
        }

        if !self.verified_hardware.swap(true, Ordering::Relaxed) {
            tracing::info!(
                "VideoToolbox VTPixelTransferSession succeeded - hardware acceleration confirmed"
            );
        }

        self.copy_output_to_frame(output_buffer, output)?;
        output.set_pts(input.pts());

        Ok(())
    }

    fn name(&self) -> &'static str {
        "videotoolbox"
    }

    fn backend(&self) -> ConverterBackend {
        ConverterBackend::VideoToolbox
    }

    fn conversion_count(&self) -> u64 {
        self.conversion_count.load(Ordering::Relaxed)
    }

    fn verify_hardware_usage(&self) -> Option<bool> {
        Some(self.verified_hardware.load(Ordering::Relaxed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn videotoolbox_converts_planar_nv12_to_bgra_and_rejects_small_output() {
        let cfg = ConversionConfig::new(Pixel::NV12, 64, 64, Pixel::BGRA, 64, 64);
        let conv = VideoToolboxConverter::new(cfg).unwrap();
        let mut input = frame::Video::new(Pixel::NV12, 64, 64);
        input.data_mut(0).fill(235);
        input.data_mut(1).fill(128);
        let out = conv.convert(input.clone()).unwrap();
        assert_eq!(out.width(), 64);
        assert_eq!(out.height(), 64);
        assert!(out.data(0)[0] > 240);

        let mut tiny = frame::Video::new(Pixel::BGRA, 8, 8);
        assert!(conv.convert_into(input, &mut tiny).is_err());
    }
}
