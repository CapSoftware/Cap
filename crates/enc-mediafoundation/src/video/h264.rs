use crate::{
    media::{MFSetAttributeRatio, MFSetAttributeSize},
    mft::EncoderDevice,
    video::{NewVideoProcessorError, VideoProcessor},
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use windows::{
    Foundation::TimeSpan,
    Graphics::SizeInt32,
    Win32::{
        Foundation::E_NOTIMPL,
        Graphics::{
            Direct3D11::{ID3D11Device, ID3D11Texture2D},
            Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_NV12},
        },
        Media::MediaFoundation::{
            self, IMFAttributes, IMFDXGIDeviceManager, IMFMediaEventGenerator, IMFMediaType,
            IMFSample, IMFTransform, MF_E_INVALIDMEDIATYPE, MF_E_NO_MORE_TYPES,
            MF_E_TRANSFORM_TYPE_NOT_SET, MF_EVENT_FLAG_NONE, MF_EVENT_TYPE,
            MF_MT_ALL_SAMPLES_INDEPENDENT, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
            MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
            MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_TRANSFORM_ASYNC_UNLOCK,
            MFCreateDXGIDeviceManager, MFCreateDXGISurfaceBuffer, MFCreateMediaType,
            MFCreateSample, MFMediaType_Video, MFT_ENUM_FLAG, MFT_ENUM_FLAG_HARDWARE,
            MFT_ENUM_FLAG_TRANSCODE_ONLY, MFT_MESSAGE_COMMAND_FLUSH,
            MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_END_OF_STREAM,
            MFT_MESSAGE_NOTIFY_END_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
            MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER, MFT_SET_TYPE_TEST_ONLY,
            MFVideoFormat_H264, MFVideoFormat_NV12, MFVideoInterlace_Progressive,
        },
    },
    core::{Error, Interface},
};

const MAX_CONSECUTIVE_EMPTY_SAMPLES: u8 = 20;
const MAX_INPUT_WITHOUT_OUTPUT: u32 = 30;
const MAX_PROCESS_INPUT_FAILURES: u32 = 5;
const ENCODER_OPERATION_TIMEOUT: Duration = Duration::from_secs(5);
/// How long `get_frame` may park before we treat the gap as an upstream stall
/// (recording paused or capture starved) rather than a hung hardware encoder,
/// and rebase the output-timeout clock. Must stay below
/// `ENCODER_OPERATION_TIMEOUT` so a pause between this and the timeout is still
/// absorbed. Live capture always returns a frame within ~one frame interval, so
/// a block this long only ever means "we had nothing to encode", which is never
/// the encoder's fault.
const INPUT_WAIT_HEALTH_RESET: Duration = Duration::from_secs(1);

#[derive(Debug, Clone)]
pub struct EncoderHealthStatus {
    pub inputs_without_output: u32,
    pub consecutive_process_failures: u32,
    pub total_frames_encoded: u64,
    pub is_healthy: bool,
    pub failure_reason: Option<EncoderFailureReason>,
}

#[derive(Debug, Clone)]
pub enum EncoderFailureReason {
    Windows(Error),
    UnexpectedEvent(i32),
    Stalled,
    ConsecutiveProcessFailures,
    Timeout,
    TooManyEmptySamples,
    Injected,
}

pub fn injected_failure_after_frames() -> Option<u64> {
    if !cfg!(debug_assertions) {
        return None;
    }
    let Ok(value) = std::env::var("CAP_MF_FAIL_AFTER_FRAMES") else {
        return None;
    };
    let frames = value.parse::<u64>().ok()?;
    (frames > 0).then_some(frames)
}

struct EncoderHealthMonitor {
    inputs_without_output: u32,
    consecutive_process_failures: u32,
    total_frames_encoded: u64,
    last_output_time: Instant,
}

impl EncoderHealthMonitor {
    fn new() -> Self {
        Self {
            inputs_without_output: 0,
            consecutive_process_failures: 0,
            total_frames_encoded: 0,
            last_output_time: Instant::now(),
        }
    }

    fn record_input(&mut self) {
        self.inputs_without_output += 1;
    }

    fn record_output(&mut self) {
        self.inputs_without_output = 0;
        self.consecutive_process_failures = 0;
        self.total_frames_encoded += 1;
        self.last_output_time = Instant::now();
    }

    fn record_process_failure(&mut self) {
        self.consecutive_process_failures += 1;
    }

    fn reset_process_failures(&mut self) {
        self.consecutive_process_failures = 0;
    }

    /// Rebase the output-timeout clock after `get_frame` parked for a long time
    /// (recording paused or capture starved). That idle wall-clock time is not
    /// an encoder stall, so it must not count toward the `Timeout` health check;
    /// otherwise a pause longer than `ENCODER_OPERATION_TIMEOUT` trips a false
    /// timeout on the first health check after resume and kills the recording.
    fn notify_input_stall_recovered(&mut self) {
        self.last_output_time = Instant::now();
    }

    fn check_health(&self) -> EncoderHealthStatus {
        let mut is_healthy = true;
        let mut failure_reason = None;

        if self.inputs_without_output > MAX_INPUT_WITHOUT_OUTPUT {
            is_healthy = false;
            failure_reason = Some(EncoderFailureReason::Stalled);
        } else if self.consecutive_process_failures >= MAX_PROCESS_INPUT_FAILURES {
            is_healthy = false;
            failure_reason = Some(EncoderFailureReason::ConsecutiveProcessFailures);
        } else if self.last_output_time.elapsed() > ENCODER_OPERATION_TIMEOUT
            && self.total_frames_encoded > 0
        {
            is_healthy = false;
            failure_reason = Some(EncoderFailureReason::Timeout);
        }

        EncoderHealthStatus {
            inputs_without_output: self.inputs_without_output,
            consecutive_process_failures: self.consecutive_process_failures,
            total_frames_encoded: self.total_frames_encoded,
            is_healthy,
            failure_reason,
        }
    }
}

pub struct VideoEncoderOutputSample {
    sample: IMFSample,
}

impl VideoEncoderOutputSample {
    pub fn sample(&self) -> &IMFSample {
        &self.sample
    }
}

pub struct H264Encoder {
    _d3d_device: ID3D11Device,
    _media_device_manager: IMFDXGIDeviceManager,
    _device_manager_reset_token: u32,

    video_processor: VideoProcessor,

    transform: IMFTransform,
    event_generator: IMFMediaEventGenerator,
    input_stream_id: u32,
    output_stream_id: u32,
    output_type: IMFMediaType,
    bitrate: u32,
}

#[derive(Clone, Debug, thiserror::Error)]
pub enum NewVideoEncoderError {
    #[error("NoVideoEncoderDevice")]
    NoVideoEncoderDevice,
    #[error("EncoderTransform: {0}")]
    EncoderTransform(windows::core::Error),
    #[error("VideoProcessor: {0}")]
    VideoProcessor(NewVideoProcessorError),
    #[error("DeviceManager: {0}")]
    DeviceManager(windows::core::Error),
    #[error("EventGenerator: {0}")]
    EventGenerator(windows::core::Error),
    #[error("ConfigureStreams: {0}")]
    ConfigureStreams(windows::core::Error),
    #[error("OutputType: {0}")]
    OutputType(windows::core::Error),
    #[error("InputType: {0}")]
    InputType(windows::core::Error),
    #[error("{encoder} does not take {width}x{height} frames")]
    UnsupportedFrameSize {
        encoder: String,
        width: i32,
        height: i32,
    },
}

#[derive(Clone, Debug, thiserror::Error)]
pub enum HandleNeedsInputError {
    #[error("ProcessTexture: {0}")]
    ProcessTexture(windows::core::Error),
    #[error("CreateSurfaceBuffer: {0}")]
    CreateSurfaceBuffer(windows::core::Error),
    #[error("CreateSample: {0}")]
    CreateSample(windows::core::Error),
    #[error("AddBuffer: {0}")]
    AddBuffer(windows::core::Error),
    #[error("SetSampleTime: {0}")]
    SetSampleTime(windows::core::Error),
    #[error("ProcessInput: {0}")]
    ProcessInput(windows::core::Error),
}

#[derive(Clone, Debug, thiserror::Error)]
pub enum EncoderRuntimeError {
    #[error("Windows error: {0}")]
    Windows(windows::core::Error),
    #[error(
        "Encoder unhealthy: {reason:?} (inputs_without_output={inputs_without_output}, process_failures={process_failures}, frames_encoded={frames_encoded})"
    )]
    EncoderUnhealthy {
        reason: EncoderFailureReason,
        inputs_without_output: u32,
        process_failures: u32,
        frames_encoded: u64,
    },
}

impl EncoderRuntimeError {
    pub fn should_fallback(&self) -> bool {
        match self {
            EncoderRuntimeError::Windows(_) => false,
            EncoderRuntimeError::EncoderUnhealthy { .. } => true,
        }
    }
}

impl From<windows::core::Error> for EncoderRuntimeError {
    fn from(err: windows::core::Error) -> Self {
        EncoderRuntimeError::Windows(err)
    }
}

unsafe impl Send for H264Encoder {}

impl H264Encoder {
    #[allow(clippy::too_many_arguments)]
    fn new_with_scaled_output_with_flags(
        d3d_device: &ID3D11Device,
        format: DXGI_FORMAT,
        input_resolution: SizeInt32,
        output_resolution: SizeInt32,
        frame_rate: u32,
        bitrate_multipler: f32,
        flags: MFT_ENUM_FLAG,
        enable_hardware_transforms: bool,
    ) -> Result<Self, NewVideoEncoderError> {
        let bitrate = calculate_bitrate(
            output_resolution.Width as u32,
            output_resolution.Height as u32,
            frame_rate,
            bitrate_multipler,
        );

        let device =
            EncoderDevice::enumerate_with_flags(MFMediaType_Video, MFVideoFormat_H264, flags)
                .map_err(|_| NewVideoEncoderError::NoVideoEncoderDevice)?
                .first()
                .cloned()
                .ok_or(NewVideoEncoderError::NoVideoEncoderDevice)?;
        if cap_media_info::is_intel_h264_mft(device.display_name())
            && !cap_media_info::intel_h264_mft_accepts_frame_size(
                output_resolution.Width.max(0) as u32,
                output_resolution.Height.max(0) as u32,
            )
        {
            return Err(NewVideoEncoderError::UnsupportedFrameSize {
                encoder: device.display_name().to_owned(),
                width: output_resolution.Width,
                height: output_resolution.Height,
            });
        }
        let transform = device
            .create_transform()
            .map_err(NewVideoEncoderError::EncoderTransform)?;

        let video_processor = VideoProcessor::new(
            d3d_device.clone(),
            format,
            input_resolution,
            DXGI_FORMAT_NV12,
            output_resolution,
            frame_rate,
        )
        .map_err(NewVideoEncoderError::VideoProcessor)?;

        let mut device_manager_reset_token: u32 = 0;
        let media_device_manager = {
            let mut media_device_manager = None;
            unsafe {
                MFCreateDXGIDeviceManager(
                    &mut device_manager_reset_token,
                    &mut media_device_manager,
                )
                .map_err(NewVideoEncoderError::DeviceManager)?
            };
            media_device_manager.expect("Device manager unexpectedly None")
        };
        unsafe {
            media_device_manager
                .ResetDevice(d3d_device, device_manager_reset_token)
                .map_err(NewVideoEncoderError::DeviceManager)?
        };

        let event_generator: IMFMediaEventGenerator = transform
            .cast()
            .map_err(NewVideoEncoderError::EventGenerator)?;
        let attributes = unsafe {
            transform
                .GetAttributes()
                .map_err(NewVideoEncoderError::EventGenerator)?
        };
        unsafe {
            attributes
                .SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)
                .map_err(NewVideoEncoderError::EventGenerator)?;
            attributes
                .SetUINT32(
                    &MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
                    enable_hardware_transforms as u32,
                )
                .map_err(NewVideoEncoderError::EventGenerator)?;
        };

        let mut number_of_input_streams = 0;
        let mut number_of_output_streams = 0;
        unsafe {
            transform
                .GetStreamCount(&mut number_of_input_streams, &mut number_of_output_streams)
                .map_err(NewVideoEncoderError::EventGenerator)?
        };
        let (input_stream_ids, output_stream_ids) = {
            let mut input_stream_ids = vec![0u32; number_of_input_streams as usize];
            let mut output_stream_ids = vec![0u32; number_of_output_streams as usize];
            let result =
                unsafe { transform.GetStreamIDs(&mut input_stream_ids, &mut output_stream_ids) };
            match result {
                Ok(_) => {}
                Err(error) => {
                    if error.code() == E_NOTIMPL {
                        for i in 0..number_of_input_streams {
                            input_stream_ids[i as usize] = i;
                        }
                        for i in 0..number_of_output_streams {
                            output_stream_ids[i as usize] = i;
                        }
                    } else {
                        return Err(NewVideoEncoderError::ConfigureStreams(error));
                    }
                }
            }
            (input_stream_ids, output_stream_ids)
        };
        let input_stream_id = input_stream_ids[0];
        let output_stream_id = output_stream_ids[0];

        unsafe {
            let temp = media_device_manager.clone();
            transform
                .ProcessMessage(
                    MFT_MESSAGE_SET_D3D_MANAGER,
                    std::mem::transmute::<IMFDXGIDeviceManager, usize>(temp),
                )
                .map_err(NewVideoEncoderError::EncoderTransform)?;
        };

        let output_type = (|| unsafe {
            let output_type = MFCreateMediaType()?;
            let attributes: IMFAttributes = output_type.cast()?;
            output_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            output_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            output_type.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
            MFSetAttributeSize(
                &attributes,
                &MF_MT_FRAME_SIZE,
                output_resolution.Width as u32,
                output_resolution.Height as u32,
            )?;
            MFSetAttributeRatio(&attributes, &MF_MT_FRAME_RATE, frame_rate, 1)?;
            MFSetAttributeRatio(&attributes, &MF_MT_PIXEL_ASPECT_RATIO, 1, 1)?;
            output_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            output_type.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1)?;
            transform.SetOutputType(output_stream_id, &output_type, 0)?;
            Ok(output_type)
        })()
        .map_err(NewVideoEncoderError::OutputType)?;

        let input_type: Option<IMFMediaType> = (|| unsafe {
            let mut count = 0;
            loop {
                let result = transform.GetInputAvailableType(input_stream_id, count);
                if let Err(error) = &result
                    && error.code() == MF_E_NO_MORE_TYPES
                {
                    break Ok(None);
                }

                let input_type = result?;
                let attributes: IMFAttributes = input_type.cast()?;
                input_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                input_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
                MFSetAttributeSize(
                    &attributes,
                    &MF_MT_FRAME_SIZE,
                    output_resolution.Width as u32,
                    output_resolution.Height as u32,
                )?;
                MFSetAttributeRatio(&attributes, &MF_MT_FRAME_RATE, frame_rate, 1)?;
                let result = transform.SetInputType(
                    input_stream_id,
                    &input_type,
                    MFT_SET_TYPE_TEST_ONLY.0 as u32,
                );
                if let Err(error) = &result
                    && error.code() == MF_E_INVALIDMEDIATYPE
                {
                    count += 1;
                    continue;
                }
                result?;
                break Ok(Some(input_type));
            }
        })()
        .map_err(NewVideoEncoderError::InputType)?;
        if let Some(input_type) = input_type {
            unsafe { transform.SetInputType(input_stream_id, &input_type, 0) }
                .map_err(NewVideoEncoderError::InputType)?;
        } else {
            return Err(NewVideoEncoderError::InputType(Error::new(
                MF_E_TRANSFORM_TYPE_NOT_SET,
                "No suitable input type found! Try a different set of encoding settings.",
            )));
        }

        Ok(Self {
            _d3d_device: d3d_device.clone(),
            _media_device_manager: media_device_manager,
            _device_manager_reset_token: device_manager_reset_token,

            video_processor,

            transform,
            event_generator,
            input_stream_id,
            output_stream_id,
            bitrate,

            output_type,
        })
    }

    pub fn new_with_scaled_output(
        d3d_device: &ID3D11Device,
        format: DXGI_FORMAT,
        input_resolution: SizeInt32,
        output_resolution: SizeInt32,
        frame_rate: u32,
        bitrate_multipler: f32,
    ) -> Result<Self, NewVideoEncoderError> {
        Self::new_with_scaled_output_with_flags(
            d3d_device,
            format,
            input_resolution,
            output_resolution,
            frame_rate,
            bitrate_multipler,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_TRANSCODE_ONLY,
            true,
        )
    }

    pub fn new_with_scaled_output_software(
        d3d_device: &ID3D11Device,
        format: DXGI_FORMAT,
        input_resolution: SizeInt32,
        output_resolution: SizeInt32,
        frame_rate: u32,
        bitrate_multipler: f32,
    ) -> Result<Self, NewVideoEncoderError> {
        Self::new_with_scaled_output_with_flags(
            d3d_device,
            format,
            input_resolution,
            output_resolution,
            frame_rate,
            bitrate_multipler,
            MFT_ENUM_FLAG_TRANSCODE_ONLY,
            false,
        )
    }

    pub fn new(
        d3d_device: &ID3D11Device,
        format: DXGI_FORMAT,
        resolution: SizeInt32,
        frame_rate: u32,
        bitrate_multipler: f32,
    ) -> Result<Self, NewVideoEncoderError> {
        Self::new_with_scaled_output(
            d3d_device,
            format,
            resolution,
            resolution,
            frame_rate,
            bitrate_multipler,
        )
    }

    pub fn new_software(
        d3d_device: &ID3D11Device,
        format: DXGI_FORMAT,
        resolution: SizeInt32,
        frame_rate: u32,
        bitrate_multipler: f32,
    ) -> Result<Self, NewVideoEncoderError> {
        Self::new_with_scaled_output_software(
            d3d_device,
            format,
            resolution,
            resolution,
            frame_rate,
            bitrate_multipler,
        )
    }

    pub fn bitrate(&self) -> u32 {
        self.bitrate
    }

    pub fn output_type(&self) -> &IMFMediaType {
        &self.output_type
    }

    pub fn validate(&self) -> Result<(), NewVideoEncoderError> {
        unsafe {
            self.transform
                .ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0)
                .map_err(NewVideoEncoderError::EncoderTransform)?;

            self.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                .map_err(NewVideoEncoderError::EncoderTransform)?;

            self.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0)
                .map_err(NewVideoEncoderError::EncoderTransform)?;

            self.transform
                .ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0)
                .map_err(NewVideoEncoderError::EncoderTransform)?;
        }
        Ok(())
    }

    pub fn run(
        &mut self,
        should_stop: Arc<AtomicBool>,
        mut get_frame: impl FnMut() -> windows::core::Result<Option<(ID3D11Texture2D, TimeSpan)>>,
        mut on_sample: impl FnMut(IMFSample) -> windows::core::Result<()>,
    ) -> Result<EncoderHealthStatus, EncoderRuntimeError> {
        let mut health_monitor = EncoderHealthMonitor::new();

        unsafe {
            for message in [
                MFT_MESSAGE_COMMAND_FLUSH,
                MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
                MFT_MESSAGE_NOTIFY_START_OF_STREAM,
            ] {
                self.transform.ProcessMessage(message, 0).map_err(|error| {
                    self.unhealthy(&health_monitor, EncoderFailureReason::Windows(error))
                })?;
            }

            let mut consecutive_empty_samples: u8 = 0;
            let mut should_exit = false;
            let fail_after = injected_failure_after_frames();
            while !should_exit {
                if let Some(limit) = fail_after
                    && health_monitor.total_frames_encoded >= limit
                {
                    return Err(self.unhealthy(&health_monitor, EncoderFailureReason::Injected));
                }
                let health_status = health_monitor.check_health();
                if !health_status.is_healthy
                    && let Some(reason) = health_status.failure_reason
                {
                    return Err(self.unhealthy(&health_monitor, reason));
                }

                let event_type = self
                    .event_generator
                    .GetEvent(MF_EVENT_FLAG_NONE)
                    .and_then(|event| event.GetType())
                    .map_err(|error| {
                        self.unhealthy(&health_monitor, EncoderFailureReason::Windows(error))
                    })?;
                let event_type = MF_EVENT_TYPE(event_type as i32);
                match event_type {
                    MediaFoundation::METransformNeedInput => {
                        health_monitor.record_input();
                        should_exit = true;
                        let get_frame_started = Instant::now();
                        if !should_stop.load(Ordering::SeqCst)
                            && let Some((texture, timestamp)) = get_frame().map_err(|error| {
                                self.unhealthy(
                                    &health_monitor,
                                    EncoderFailureReason::Windows(error),
                                )
                            })?
                        {
                            // `get_frame` blocks for the whole pause (frames are
                            // dropped upstream while paused), so a long park here
                            // is idle time, not a hardware stall. Rebase the
                            // timeout clock so the next `check_health` at the top
                            // of the loop doesn't false-trip `Timeout` on resume.
                            if get_frame_started.elapsed() > INPUT_WAIT_HEALTH_RESET {
                                health_monitor.notify_input_stall_recovered();
                            }

                            let process_result = (|| -> windows::core::Result<()> {
                                self.video_processor.process_texture(&texture)?;
                                let input_buffer = MFCreateDXGISurfaceBuffer(
                                    &ID3D11Texture2D::IID,
                                    self.video_processor.output_texture(),
                                    0,
                                    false,
                                )?;
                                let mf_sample = MFCreateSample()?;
                                mf_sample.AddBuffer(&input_buffer)?;
                                mf_sample.SetSampleTime(timestamp.Duration)?;
                                self.transform
                                    .ProcessInput(self.input_stream_id, &mf_sample, 0)?;
                                Ok(())
                            })();

                            match process_result {
                                Ok(()) => {
                                    health_monitor.reset_process_failures();
                                    should_exit = false;
                                }
                                Err(_) => {
                                    health_monitor.record_process_failure();
                                    let health_status = health_monitor.check_health();
                                    if !health_status.is_healthy
                                        && let Some(reason) = health_status.failure_reason
                                    {
                                        return Err(self.unhealthy(&health_monitor, reason));
                                    }
                                    should_exit = false;
                                }
                            }
                        }
                    }
                    MediaFoundation::METransformHaveOutput => {
                        let mut status = 0;
                        let output_buffer = MFT_OUTPUT_DATA_BUFFER {
                            dwStreamID: self.output_stream_id,
                            ..Default::default()
                        };

                        let mut output_buffers = [output_buffer];
                        self.transform
                            .ProcessOutput(0, &mut output_buffers, &mut status)
                            .map_err(|error| {
                                self.unhealthy(
                                    &health_monitor,
                                    EncoderFailureReason::Windows(error),
                                )
                            })?;

                        if let Some(sample) = output_buffers[0].pSample.take() {
                            consecutive_empty_samples = 0;
                            health_monitor.record_output();
                            on_sample(sample)?;
                        } else {
                            consecutive_empty_samples += 1;
                            if consecutive_empty_samples > MAX_CONSECUTIVE_EMPTY_SAMPLES {
                                return Err(self.unhealthy(
                                    &health_monitor,
                                    EncoderFailureReason::TooManyEmptySamples,
                                ));
                            }
                        }
                    }
                    _ => {
                        return Err(self.unhealthy(
                            &health_monitor,
                            EncoderFailureReason::UnexpectedEvent(event_type.0),
                        ));
                    }
                }
            }

            self.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)?;
            self.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0)?;
            self.transform
                .ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0)?;
        }

        Ok(health_monitor.check_health())
    }

    fn unhealthy(
        &mut self,
        monitor: &EncoderHealthMonitor,
        reason: EncoderFailureReason,
    ) -> EncoderRuntimeError {
        let _ = self.cleanup_encoder();
        EncoderRuntimeError::EncoderUnhealthy {
            reason,
            inputs_without_output: monitor.inputs_without_output,
            process_failures: monitor.consecutive_process_failures,
            frames_encoded: monitor.total_frames_encoded,
        }
    }

    fn cleanup_encoder(&mut self) -> windows::core::Result<()> {
        unsafe {
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0)
        }
    }
}

fn calculate_bitrate(width: u32, height: u32, fps: u32, multiplier: f32) -> u32 {
    let frame_rate_factor = (fps as f32 - 30.0).max(0.0) / 2.0 + 30.0;
    (width as f32 * height as f32 * frame_rate_factor * multiplier) as u32
}

pub fn bitrate_multiplier_for(width: u32, height: u32, fps: u32, bitrate: u32) -> f32 {
    let frame_rate_factor = (fps as f64 - 30.0).max(0.0) / 2.0 + 30.0;
    let pixels_per_second = width as f64 * height as f64 * frame_rate_factor;
    if pixels_per_second <= 0.0 {
        return 0.0;
    }
    let mut multiplier = (bitrate as f64 / pixels_per_second) as f32;
    for _ in 0..64 {
        if calculate_bitrate(width, height, fps, multiplier) >= bitrate {
            break;
        }
        multiplier = multiplier.next_up();
    }
    multiplier
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitrate_multiplier_reproduces_the_requested_bitrate() {
        for (width, height) in [(1280, 720), (1920, 1080), (2560, 1440), (3840, 2160)] {
            for fps in [30, 60, 144, 240] {
                for bitrate in [
                    2_000_000u32,
                    8_000_000,
                    30_000_000,
                    100_000_000,
                    400_000_000,
                ] {
                    let multiplier = bitrate_multiplier_for(width, height, fps, bitrate);
                    let actual = calculate_bitrate(width, height, fps, multiplier);
                    assert!(
                        actual >= bitrate && actual - bitrate <= bitrate / 1_000_000 + 64,
                        "{width}x{height}@{fps}: {actual} for {bitrate}"
                    );
                }
            }
        }
    }
    use windows::Win32::{
        Foundation::E_FAIL,
        Graphics::{
            Direct3D11::{D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT},
            Dxgi::{
                Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC},
                DXGI_ERROR_DEVICE_REMOVED,
            },
        },
        Media::MediaFoundation::{
            IMFAsyncCallback, IMFAsyncResult, IMFMediaEvent, IMFMediaEventGenerator_Impl,
            MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS, MEError, MF_VERSION, MFCreateMediaEvent,
            MFSTARTUP_FULL, MFStartup,
        },
        System::Com::StructuredStorage::PROPVARIANT,
    };
    use windows_core::{GUID, HRESULT, IUnknown, Ref, implement};

    #[implement(IMFMediaEventGenerator)]
    struct RepeatedEvent(windows_core::Result<IMFMediaEvent>);

    impl IMFMediaEventGenerator_Impl for RepeatedEvent_Impl {
        fn GetEvent(
            &self,
            _flags: MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS,
        ) -> windows_core::Result<IMFMediaEvent> {
            self.0.clone()
        }

        fn BeginGetEvent(
            &self,
            _callback: Ref<'_, IMFAsyncCallback>,
            _state: Ref<'_, IUnknown>,
        ) -> windows_core::Result<()> {
            Err(E_NOTIMPL.into())
        }

        fn EndGetEvent(
            &self,
            _result: Ref<'_, IMFAsyncResult>,
        ) -> windows_core::Result<IMFMediaEvent> {
            Err(E_NOTIMPL.into())
        }

        fn QueueEvent(
            &self,
            _event_type: u32,
            _extended_type: *const GUID,
            _status: HRESULT,
            _value: *const PROPVARIANT,
        ) -> windows_core::Result<()> {
            Err(E_NOTIMPL.into())
        }
    }

    const TEST_SIZE: SizeInt32 = SizeInt32 {
        Width: 1280,
        Height: 720,
    };

    fn hardware_encoder() -> (H264Encoder, ID3D11Device) {
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }.expect("start Media Foundation");
        let d3d_device = crate::d3d::create_d3d_device().expect("create D3D11 device");
        let encoder =
            H264Encoder::new(&d3d_device, DXGI_FORMAT_R8G8B8A8_UNORM, TEST_SIZE, 30, 0.15)
                .expect("create hardware H264 encoder");
        (encoder, d3d_device)
    }

    fn media_event(event_type: MF_EVENT_TYPE, status: HRESULT) -> IMFMediaEvent {
        unsafe { MFCreateMediaEvent(event_type.0 as u32, &GUID::zeroed(), status, None) }
            .expect("create media event")
    }

    #[test]
    #[ignore = "needs a hardware H264 encoder"]
    fn unexpected_media_event_ends_the_run_with_a_fallback_error() {
        let (mut encoder, _) = hardware_encoder();
        encoder.event_generator = RepeatedEvent(Ok(media_event(MEError, E_FAIL))).into();
        let error = encoder
            .run(Arc::new(AtomicBool::new(false)), || Ok(None), |_| Ok(()))
            .expect_err("an unexpected media event ends the run with an error");
        assert!(error.should_fallback(), "{error}");
        assert!(matches!(
            error,
            EncoderRuntimeError::EncoderUnhealthy {
                reason: EncoderFailureReason::UnexpectedEvent(event_type),
                ..
            } if event_type == MEError.0
        ));
    }

    #[test]
    #[ignore = "needs a hardware H264 encoder"]
    fn get_event_error_triggers_fallback() {
        let (mut encoder, _) = hardware_encoder();
        encoder.event_generator = RepeatedEvent(Err(DXGI_ERROR_DEVICE_REMOVED.into())).into();
        let error = encoder
            .run(
                Arc::new(AtomicBool::new(false)),
                || panic!("GetEvent did not return an event"),
                |_| panic!("GetEvent did not return an event"),
            )
            .expect_err("GetEvent failed");
        assert!(error.should_fallback(), "{error}");
        assert!(matches!(
            error,
            EncoderRuntimeError::EncoderUnhealthy {
                reason: EncoderFailureReason::Windows(error),
                inputs_without_output: 0,
                ..
            } if error.code() == DXGI_ERROR_DEVICE_REMOVED
        ));
    }

    #[test]
    #[ignore = "needs a hardware H264 encoder"]
    fn process_output_error_triggers_fallback() {
        let (mut encoder, _) = hardware_encoder();
        encoder.event_generator = RepeatedEvent(Ok(media_event(
            MediaFoundation::METransformHaveOutput,
            HRESULT(0),
        )))
        .into();
        let error = encoder
            .run(
                Arc::new(AtomicBool::new(false)),
                || panic!("no input was requested"),
                |_| panic!("no input was queued"),
            )
            .expect_err("ProcessOutput failed without input");
        assert!(error.should_fallback(), "{error}");
        assert!(matches!(
            error,
            EncoderRuntimeError::EncoderUnhealthy {
                reason: EncoderFailureReason::Windows(_),
                ..
            }
        ));
    }

    #[test]
    #[ignore = "needs a hardware H264 encoder"]
    fn get_frame_error_triggers_fallback() {
        let (mut encoder, _) = hardware_encoder();
        encoder.event_generator = RepeatedEvent(Ok(media_event(
            MediaFoundation::METransformNeedInput,
            HRESULT(0),
        )))
        .into();
        let error = encoder
            .run(
                Arc::new(AtomicBool::new(false)),
                || Err(DXGI_ERROR_DEVICE_REMOVED.into()),
                |_| panic!("no input was queued"),
            )
            .expect_err("get_frame failed");
        assert!(error.should_fallback(), "{error}");
        assert!(matches!(
            error,
            EncoderRuntimeError::EncoderUnhealthy {
                reason: EncoderFailureReason::Windows(error),
                inputs_without_output: 1,
                ..
            } if error.code() == DXGI_ERROR_DEVICE_REMOVED
        ));
    }

    #[test]
    #[ignore = "needs a hardware H264 encoder"]
    fn on_sample_error_does_not_trigger_fallback() {
        let (mut encoder, d3d_device) = hardware_encoder();
        let texture_desc = D3D11_TEXTURE2D_DESC {
            Width: TEST_SIZE.Width as u32,
            Height: TEST_SIZE.Height as u32,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            ..Default::default()
        };
        let mut texture = None;
        unsafe { d3d_device.CreateTexture2D(&texture_desc, None, Some(&mut texture)) }
            .expect("create input texture");
        let texture = texture.expect("input texture");
        let mut timestamp = 0;
        let error = encoder
            .run(
                Arc::new(AtomicBool::new(false)),
                || {
                    timestamp += 333_333;
                    Ok(Some((
                        texture.clone(),
                        TimeSpan {
                            Duration: timestamp,
                        },
                    )))
                },
                |_| Err(E_FAIL.into()),
            )
            .expect_err("on_sample failed");
        assert!(matches!(&error, EncoderRuntimeError::Windows(err) if err.code() == E_FAIL));
        assert!(!error.should_fallback(), "{error}");
    }
}
