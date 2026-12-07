use std::sync::{
    Mutex, Once,
    atomic::{AtomicBool, Ordering},
};

use cap_camera_avfoundation::{CallbackOutputDelegate, CallbackOutputDelegateInner};
use cidre::{
    api, arc,
    av::{
        self,
        capture::{AudioDataOutputSampleBufDelegate, AudioDataOutputSampleBufDelegateImpl},
    },
    cat, cm, cv, define_obj_type, dispatch, ns, objc,
};
use tracing::{debug, warn};

use crate::pcm::{PcmFormat, StereoF32, to_stereo_f32};

static ENABLE: Once = Once::new();
static ENABLED: AtomicBool = AtomicBool::new(false);
static SESSION_LOCK: Mutex<()> = Mutex::new(());

/// Lets iPhones and iPads connected over USB show up as capture devices.
/// Turning it on makes macOS reconnect each device with its screen capture
/// interface a moment later, so only do it once the user asks to record a
/// device, never at launch.
pub fn enable_screen_capture_devices() {
    ENABLE.call_once(
        || match cm::io::Obj::SYS.allow_screen_capture_devices(true) {
            Ok(()) => ENABLED.store(true, Ordering::Release),
            Err(err) => warn!("Failed to allow screen capture devices: {err:?}"),
        },
    );
}

pub fn screen_capture_devices_enabled() -> bool {
    ENABLED.load(Ordering::Acquire)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureDeviceInfo {
    pub unique_id: String,
    pub name: String,
    pub model_id: String,
}

fn muxed_devices() -> arc::R<ns::Array<av::CaptureDevice>> {
    objc::ar_pool(|| {
        let mut device_types = Vec::new();
        if api::macos_available("14.0") {
            if let Some(typ) = unsafe { av::CaptureDeviceType::external() } {
                device_types.push(typ);
            }
        } else {
            device_types.push(av::CaptureDeviceType::external_unknown());
        }
        let device_types = ns::Array::from_slice(&device_types);
        av::CaptureDeviceDiscoverySession::with_device_types_media_and_pos(
            &device_types,
            Some(av::MediaType::muxed()),
            av::CaptureDevicePos::Unspecified,
        )
        .devices()
    })
}

pub fn list_capture_devices() -> Vec<CaptureDeviceInfo> {
    if !screen_capture_devices_enabled() {
        return Vec::new();
    }
    objc::ar_pool(|| {
        muxed_devices()
            .iter()
            .filter(|device| device.is_connected())
            .map(|device| CaptureDeviceInfo {
                unique_id: device.unique_id().to_string(),
                name: device.localized_name().to_string(),
                model_id: device.model_id().to_string(),
            })
            .collect()
    })
}

/// Whether the capture device a session uses is still attached. Cheaper than
/// listing devices, so it is what a running recording polls.
pub fn capture_device_present(unique_id: &str) -> bool {
    objc::ar_pool(|| {
        av::CaptureDevice::with_unique_id(&ns::String::with_str(unique_id))
            .is_some_and(|device| device.is_connected())
    })
}

pub struct VideoSample {
    pub sample_buf: arc::R<cm::SampleBuf>,
    /// Presentation time on the host clock, in mach ticks.
    pub host_time: Option<u64>,
    pub width: u32,
    pub height: u32,
}

unsafe impl Send for VideoSample {}

pub struct AudioSample {
    pub audio: StereoF32,
    pub host_time: Option<u64>,
}

#[derive(Debug, thiserror::Error)]
pub enum IosCaptureError {
    #[error("Screen capture devices are not enabled")]
    NotEnabled,
    #[error("The device is no longer connected")]
    DeviceNotFound,
    #[error("AVFoundation: {0}")]
    AvFoundation(String),
}

pub struct AudioDelegateInner {
    callback: Box<dyn FnMut(AudioSample) + Send>,
    warned: bool,
}

define_obj_type!(
    pub DeviceAudioDelegate + AudioDataOutputSampleBufDelegateImpl + AudioDelegateDeallocation,
    AudioDelegateInner,
    CAP_DEVICE_AUDIO_DELEGATE
);

trait AudioDelegateDeallocation {
    fn cls_add_methods(cls: &objc::Class<objc::Id>) {
        extern "C" fn dealloc(delegate: &mut DeviceAudioDelegate, selector: &objc::Sel) {
            let object = delegate as *mut DeviceAudioDelegate;
            unsafe {
                let superclass_dealloc: unsafe extern "C" fn(*mut DeviceAudioDelegate, &objc::Sel) =
                    std::mem::transmute(objc::NS_OBJECT.method_impl(selector));
                std::ptr::drop_in_place(delegate.inner_mut());
                superclass_dealloc(object, selector);
            }
        }

        // Same fix as the camera delegate: the pinned cidre macro only drops
        // the Rust payload, so without NSObject's deallocator the object
        // itself would leak.
        let added = unsafe {
            objc::class_addMethod(
                cls,
                objc::sel_reg_name(c"dealloc".as_ptr().cast()),
                std::mem::transmute::<
                    extern "C" fn(&mut DeviceAudioDelegate, &objc::Sel),
                    extern "C" fn(),
                >(dealloc),
                c"v@:".as_ptr().cast(),
            )
        };
        assert!(
            added,
            "Device audio delegate deallocator already registered"
        );
    }

    fn cls_add_protocol(_: &objc::Class<objc::Id>) {}
}

impl AudioDelegateDeallocation for DeviceAudioDelegate {}

impl AudioDataOutputSampleBufDelegate for DeviceAudioDelegate {}

#[objc::add_methods]
impl AudioDataOutputSampleBufDelegateImpl for DeviceAudioDelegate {
    extern "C" fn impl_capture_output_did_output_sample_buf_from_connection(
        &mut self,
        _cmd: Option<&objc::Sel>,
        _output: &av::CaptureOutput,
        sample_buf: &cm::SampleBuf,
        _connection: &av::CaptureConnection,
    ) {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let host_time = host_time(sample_buf);
            match audio_from_sample_buf(sample_buf) {
                Some(audio) => (self.inner_mut().callback)(AudioSample { audio, host_time }),
                None => {
                    let inner = self.inner_mut();
                    if !inner.warned {
                        inner.warned = true;
                        warn!("Device audio arrived in a format Cap cannot read");
                    }
                }
            }
        }));
        if result.is_err() {
            warn!("Suppressed panic in device audio delegate");
        }
    }
}

fn host_time(sample_buf: &cm::SampleBuf) -> Option<u64> {
    let pts = sample_buf.pts();
    pts.is_valid()
        .then(|| cm::Clock::convert_host_time_to_sys_units(pts))
}

fn audio_from_sample_buf(sample_buf: &cm::SampleBuf) -> Option<StereoF32> {
    let asbd = sample_buf.format_desc()?.stream_basic_desc()?;
    if asbd.format != cat::AudioFormat::LINEAR_PCM {
        return None;
    }
    let flags = asbd.format_flags;
    let interleaved = !flags.contains(cat::AudioFormatFlags::IS_NON_INTERLEAVED);
    let format = PcmFormat {
        sample_rate: asbd.sample_rate.round() as u32,
        channels: asbd.channels_per_frame as u16,
        float: flags.contains(cat::AudioFormatFlags::IS_FLOAT),
        bits: asbd.bits_per_channel as u16,
        interleaved,
        big_endian: flags.contains(cat::AudioFormatFlags::IS_BIG_ENDIAN),
    };
    let buf_list = sample_buf.audio_buf_list::<2>().ok()?;
    let slice = buf_list.block().as_slice().ok()?;
    if interleaved {
        return to_stereo_f32(&format, &[slice]);
    }
    let plane = buf_list.list().buffers[0].data_bytes_size as usize;
    let planes: Vec<&[u8]> = (0..usize::from(format.channels.min(2)))
        .filter_map(|i| slice.get(i * plane..(i + 1) * plane))
        .collect();
    to_stereo_f32(&format, &planes)
}

pub struct IosCaptureSession {
    session: arc::R<av::CaptureSession>,
    input: arc::R<av::CaptureDeviceInput>,
    video_output: arc::R<av::CaptureVideoDataOutput>,
    audio_output: Option<arc::R<av::capture::AudioDataOutput>>,
    _video_delegate: arc::R<CallbackOutputDelegate>,
    _audio_delegate: Option<arc::R<DeviceAudioDelegate>>,
    torn_down: bool,
}

unsafe impl Send for IosCaptureSession {}

impl IosCaptureSession {
    pub fn start(
        unique_id: &str,
        mut on_video: impl FnMut(VideoSample) + Send + 'static,
        on_audio: Option<Box<dyn FnMut(AudioSample) + Send>>,
    ) -> Result<Self, IosCaptureError> {
        if !screen_capture_devices_enabled() {
            return Err(IosCaptureError::NotEnabled);
        }
        {
            let device = av::CaptureDevice::with_unique_id(&ns::String::with_str(unique_id))
                .ok_or(IosCaptureError::DeviceNotFound)?;
            let input = av::CaptureDeviceInput::with_device(&device)
                .map_err(|e| IosCaptureError::AvFoundation(e.to_string()))?;

            let video_queue = dispatch::Queue::serial_with_ar_pool();
            let video_delegate = CallbackOutputDelegate::with(CallbackOutputDelegateInner::new(
                Box::new(move |data| {
                    let Some(image) = data.sample_buf.image_buf() else {
                        return;
                    };
                    on_video(VideoSample {
                        sample_buf: data.sample_buf.retained(),
                        host_time: host_time(data.sample_buf),
                        width: image.width() as u32,
                        height: image.height() as u32,
                    });
                }),
            ));
            let mut video_output = av::CaptureVideoDataOutput::new();
            video_output.set_always_discard_late_video_frames(false);
            let settings = ns::Dictionary::with_keys_values(
                &[cv::pixel_buffer_keys::pixel_format().as_ns()],
                &[ns::Number::with_u32(cv::PixelFormat::_420V.0).as_id_ref()],
            );
            if let Err(err) = video_output.set_video_settings(Some(settings.as_ref())) {
                debug!("Device capture keeps its native pixel format: {err}");
            }
            video_output.set_sample_buf_delegate(Some(video_delegate.as_ref()), Some(&video_queue));

            let audio = on_audio.map(|callback| {
                let delegate = DeviceAudioDelegate::with(AudioDelegateInner {
                    callback,
                    warned: false,
                });
                let mut output = av::capture::AudioDataOutput::new();
                let queue = dispatch::Queue::serial_with_ar_pool();
                output.set_sample_buf_delegate(Some(delegate.as_ref()), Some(&queue));
                (output, delegate)
            });

            let mut session = av::CaptureSession::new();
            let mut configured = Ok(());
            session.configure(|s| {
                if !s.can_add_input(&input) {
                    configured = Err(IosCaptureError::AvFoundation(
                        "the device is in use by another app".into(),
                    ));
                    return;
                }
                s.add_input(&input);
                if s.can_add_output(&video_output) {
                    s.add_output(&video_output);
                } else {
                    configured = Err(IosCaptureError::AvFoundation(
                        "cannot add the video output".into(),
                    ));
                    return;
                }
                if let Some((output, _)) = audio.as_ref()
                    && s.can_add_output(output)
                {
                    s.add_output(output);
                }
            });
            configured?;

            {
                let _guard = SESSION_LOCK.lock().unwrap_or_else(|e| e.into_inner());
                session.start_running();
            }

            let (audio_output, audio_delegate) = match audio {
                Some((output, delegate)) => (Some(output), Some(delegate)),
                None => (None, None),
            };
            Ok(Self {
                session,
                input,
                video_output,
                audio_output,
                _video_delegate: video_delegate,
                _audio_delegate: audio_delegate,
                torn_down: false,
            })
        }
    }

    pub fn is_running(&self) -> bool {
        !self.torn_down && self.session.is_running()
    }

    fn teardown(&mut self) {
        if self.torn_down {
            return;
        }
        self.torn_down = true;
        let _guard = SESSION_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        self.session.stop_running();
        self.video_output
            .set_sample_buf_delegate::<CallbackOutputDelegate>(None, None);
        if let Some(output) = self.audio_output.as_mut() {
            output.set_sample_buf_delegate::<DeviceAudioDelegate>(None, None);
        }
        let input = self.input.clone();
        let video_output = self.video_output.clone();
        let audio_output = self.audio_output.clone();
        self.session.configure(move |s| {
            s.remove_output(&video_output);
            if let Some(output) = audio_output.as_ref() {
                s.remove_output(output);
            }
            s.remove_input(&input);
        });
    }

    pub fn stop(mut self) {
        self.teardown();
    }
}

impl Drop for IosCaptureSession {
    fn drop(&mut self) {
        self.teardown();
    }
}
