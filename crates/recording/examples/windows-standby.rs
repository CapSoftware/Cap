#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("capture") => probe::capture(&args.next().unwrap(), args.next().unwrap().parse()?),
        Some("encode") => probe::encode(
            std::path::Path::new(&args.next().unwrap()),
            args.next().unwrap().parse()?,
            args.next().unwrap().parse()?,
        ),
        _ => anyhow::bail!("Expected capture or encode"),
    }
}

#[cfg(windows)]
mod probe {
    use anyhow::{Result, ensure};
    use cap_enc_ffmpeg::{
        h264::{H264EncoderBuilder, H264Preset},
        h264_packet::EncodedPacket,
    };
    use cap_media_info::{Pixel, VideoInfo};
    use cap_recording::{
        oop_muxer::{
            MuxerSubprocessConfig, RespawningMuxerSubprocess, VideoStreamInit, resolve_muxer_binary,
        },
        recovery::RecoveryManager,
    };
    use scap_direct3d::{Capturer, Frame, Settings};
    use scap_targets::Window;
    use std::{
        collections::VecDeque,
        io::{self, Read, Write},
        path::Path,
        sync::mpsc::sync_channel,
        time::Duration,
    };

    enum Event {
        Picture(Frame),
        Activate,
        End,
    }

    fn emit(frame: Frame, output: &mut impl Write) -> Result<()> {
        let stamp = frame.inner().SystemRelativeTime()?.Duration;
        let buffer = frame.as_buffer()?;
        output.write_all(&stamp.to_le_bytes())?;
        output.write_all(&buffer.width().to_le_bytes())?;
        output.write_all(&buffer.height().to_le_bytes())?;
        for row in buffer.data().chunks_exact(buffer.stride() as usize) {
            output.write_all(&row[..buffer.width() as usize * 4])?;
        }
        output.flush()?;
        Ok(())
    }

    pub fn capture(handle: &str, depth: usize) -> Result<()> {
        ensure!((1..=2).contains(&depth));
        let id = handle.parse().map_err(anyhow::Error::msg)?;
        let target = Window::from_id_direct(&id).expect("fixture window");
        ensure!(target.name().as_deref() == Some("Cap standby fixture"));
        let item = target.raw_handle().try_as_capture_item()?;
        let (tx, rx) = sync_channel(3);
        let frames = tx.clone();
        let closed = tx.clone();
        let mut capture = Capturer::new(
            item,
            Settings {
                is_cursor_capture_enabled: Some(false),
                is_border_required: Settings::can_is_border_required()?.then_some(false),
                even_dimensions: true,
                fps: Some(60),
                ..Settings::default()
            },
            move |frame| {
                let _ = frames.try_send(Event::Picture(frame));
                Ok(())
            },
            move || {
                let _ = closed.try_send(Event::End);
                Ok(())
            },
            None,
        )?;
        std::thread::spawn(move || {
            let mut command = [0u8];
            if io::stdin().read_exact(&mut command).is_ok() && command == [1] {
                let _ = tx.send(Event::Activate);
                let _ = io::stdin().read_exact(&mut command);
            }
            let _ = tx.send(Event::End);
        });
        let mut output = io::BufWriter::with_capacity(1024 * 1024, io::stdout().lock());
        let mut pending = VecDeque::with_capacity(depth);
        let mut active = false;
        let mut ready = false;
        capture.start()?;
        loop {
            match rx.recv_timeout(Duration::from_secs(8))? {
                Event::End => break,
                Event::Activate => {
                    active = true;
                    for frame in pending.drain(..) {
                        emit(frame, &mut output)?;
                    }
                }
                Event::Picture(frame) => {
                    if !ready {
                        output.write_all(b"R")?;
                        output.flush()?;
                        ready = true;
                    }
                    if active {
                        emit(frame, &mut output)?;
                    } else {
                        if pending.len() == depth {
                            pending.pop_front();
                        }
                        pending.push_back(frame);
                    }
                }
            }
        }
        drop(pending);
        capture.stop()?;
        Ok(())
    }

    pub fn encode(directory: &Path, width: u32, height: u32) -> Result<()> {
        ffmpeg::init()?;
        ensure!(width > 0 && height > 0 && width <= 2048 && height <= 2048);
        let mut encoder = H264EncoderBuilder::new(VideoInfo {
            pixel_format: Pixel::RGBA,
            width,
            height,
            time_base: ffmpeg::Rational(1, 1_000_000),
            frame_rate: ffmpeg::Rational(30, 1),
        })
        .with_preset(H264Preset::Ultrafast)
        .with_encoder_priority_override(&["libx264"])
        .build_standalone()?;
        let fragments = directory.join("fragments");
        std::fs::create_dir(&fragments)?;
        let config = MuxerSubprocessConfig {
            output_directory: fragments.clone(),
            init_segment_name: "init.mp4".into(),
            media_segment_pattern: "segment_$Number%03d$.m4s".into(),
            video_init: Some(VideoStreamInit {
                codec: encoder.codec_name().into(),
                width,
                height,
                frame_rate: (encoder.frame_rate().0, encoder.frame_rate().1),
                time_base: (encoder.time_base().0, encoder.time_base().1),
                extradata: encoder.extradata(),
                segment_duration_ms: 2000,
            }),
            audio_init: None,
        };
        let mut writer = RespawningMuxerSubprocess::new(resolve_muxer_binary()?, config, None, 3)?;
        let mut input = io::BufReader::new(io::stdin().lock());
        let mut count = 0;
        let mut deliver = |packet: EncodedPacket| {
            writer
                .write_video_packet(
                    packet.pts,
                    packet.dts,
                    packet.duration.max(0) as u64,
                    packet.is_keyframe,
                    &packet.data,
                )
                .expect("deliver packet");
            Ok(())
        };
        loop {
            let mut header = [0; 8];
            input.read_exact(&mut header)?;
            let ticks = u64::from_le_bytes(header);
            if ticks == u64::MAX {
                break;
            }
            let mut frame = ffmpeg::frame::Video::new(Pixel::RGBA, width, height);
            let stride = frame.stride(0);
            for row in frame
                .data_mut(0)
                .chunks_exact_mut(stride)
                .take(height as usize)
            {
                input.read_exact(&mut row[..width as usize * 4])?;
            }
            encoder.encode_frame(frame, Duration::from_nanos(ticks * 100), &mut deliver)?;
            count += 1;
        }
        encoder.flush(deliver)?;
        ensure!(writer.finish()?.packets_written == count);
        RecoveryManager::finalize_to_progressive_mp4(&fragments, &directory.join("result.mp4"))?;
        Ok(())
    }
}
