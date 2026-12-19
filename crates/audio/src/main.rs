use cap_audio::{AudioData, cast_f32_slice_to_bytes};
use ffmpeg::{
    codec as avcodec,
    format::{self as avformat},
};
use std::path::Path;

pub fn opus_encode_audio(path: impl AsRef<Path>, samples: &AudioData) {
    let mut output = avformat::output(&path).unwrap();

    let codec = avcodec::encoder::find_by_name("libopus").unwrap();
    let ctx = avcodec::Context::new_with_codec(codec);
    let mut encoder = ctx.encoder().audio().unwrap();

    let output_format = AudioData::SAMPLE_FORMAT; //avformat::Sample::F32(avformat::sample::Type::Packed);

    let rate = AudioData::SAMPLE_RATE as i32;
    // encoder.set_bit_rate(128 * 1000);
    encoder.set_rate(rate);
    encoder.set_format(output_format);
    let channel_layout = ffmpeg::ChannelLayout::default(samples.channels() as i32);
    encoder.set_channel_layout(channel_layout);
    encoder.set_time_base(ffmpeg::Rational(1, rate));

    let mut encoder = encoder.open().unwrap();

    let mut stream = output.add_stream(codec).unwrap();
    let index = stream.index();
    stream.set_time_base(ffmpeg::Rational(1, rate));
    stream.set_parameters(&encoder);

    output.write_header().unwrap();

    let frame_size = encoder.frame_size() as usize;

    let mut frame = ffmpeg::frame::Audio::new(output_format, frame_size, channel_layout);
    let mut packet = ffmpeg::Packet::empty();

    for frame_samples in samples
        .samples()
        .chunks(frame_size * samples.channels() as usize)
    {
        let bytes = unsafe { cast_f32_slice_to_bytes(frame_samples) };
        frame.data_mut(0)[0..bytes.len()].copy_from_slice(bytes);

        encoder.send_frame(&frame).unwrap();

        while encoder.receive_packet(&mut packet).is_ok() {
            packet.set_stream(index);
            packet.write_interleaved(&mut output).unwrap();
        }
    }

    encoder.send_eof().unwrap();

    while encoder.receive_packet(&mut packet).is_ok() {
        packet.set_stream(index);
        packet.write_interleaved(&mut output).unwrap();
    }

    output.write_trailer().unwrap();
}

pub fn wav_encode_audio(path: impl AsRef<Path>, samples: &AudioData) {
    let mut output = avformat::output(&path).unwrap();

    let codec = avcodec::encoder::find_by_name("pcm_f32le").unwrap();
    let ctx = avcodec::Context::new_with_codec(codec);
    let mut encoder = ctx.encoder().audio().unwrap();

    let output_format = AudioData::SAMPLE_FORMAT; //avformat::Sample::F32(avformat::sample::Type::Packed);

    let rate = AudioData::SAMPLE_RATE as i32;
    // encoder.set_bit_rate(128 * 1000);
    encoder.set_rate(rate);
    encoder.set_format(output_format);
    let channel_layout = ffmpeg::ChannelLayout::default(samples.channels() as i32);
    encoder.set_channel_layout(channel_layout);
    encoder.set_time_base(ffmpeg::Rational(1, rate));

    let mut encoder = encoder.open().unwrap();

    let mut stream = output.add_stream(codec).unwrap();
    let index = stream.index();
    stream.set_time_base(ffmpeg::Rational(1, rate));
    stream.set_parameters(&encoder);

    output.write_header().unwrap();

    let frame_size = (encoder.frame_size() as usize).max(256);

    let mut frame = ffmpeg::frame::Audio::new(output_format, frame_size, channel_layout);
    let mut packet = ffmpeg::Packet::empty();

    // dbg!(frame_size, samples.channels);

    for frame_samples in samples
        .samples()
        .chunks(frame_size * samples.channels() as usize)
    {
        let bytes = unsafe { cast_f32_slice_to_bytes(frame_samples) };
        frame.data_mut(0)[0..bytes.len()].copy_from_slice(bytes);

        encoder.send_frame(&frame).unwrap();

        while encoder.receive_packet(&mut packet).is_ok() {
            packet.set_stream(index);
            packet.write_interleaved(&mut output).unwrap();
        }
    }

    encoder.send_eof().unwrap();

    while encoder.receive_packet(&mut packet).is_ok() {
        packet.set_stream(index);
        packet.write_interleaved(&mut output).unwrap();
    }

    output.write_trailer().unwrap();
}

fn main() {}
