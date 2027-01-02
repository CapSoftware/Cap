use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};

use ffmpeg::{
    Packet, Rational,
    codec::encoder,
    format::{self},
    frame,
};

pub trait PacketSink {
    fn stream_time_base(&self, stream_index: usize) -> Rational;
    fn write_packet(&mut self, packet: Packet) -> Result<(), ffmpeg::Error>;
}

impl PacketSink for format::context::Output {
    fn stream_time_base(&self, stream_index: usize) -> Rational {
        self.stream(stream_index).unwrap().time_base()
    }

    fn write_packet(&mut self, packet: Packet) -> Result<(), ffmpeg::Error> {
        packet.write_interleaved(self)
    }
}

pub struct PacketQueue {
    stream_time_base: Rational,
    packets: Vec<Packet>,
}

impl PacketQueue {
    pub fn new(stream_time_base: Rational) -> Self {
        Self {
            stream_time_base,
            packets: Vec::new(),
        }
    }

    pub fn take(&mut self) -> Vec<Packet> {
        std::mem::take(&mut self.packets)
    }
}

impl PacketSink for PacketQueue {
    fn stream_time_base(&self, _stream_index: usize) -> Rational {
        self.stream_time_base
    }

    fn write_packet(&mut self, packet: Packet) -> Result<(), ffmpeg::Error> {
        self.packets.push(packet);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EncodedPacket {
    pub bytes: u64,
    pub key: bool,
}

#[derive(Debug, Default)]
pub struct EncodedPacketStats {
    packets: Mutex<Vec<EncodedPacket>>,
}

impl EncodedPacketStats {
    pub fn record(&self, packet: &Packet) {
        if let Ok(mut packets) = self.packets.lock() {
            packets.push(EncodedPacket {
                bytes: packet.size() as u64,
                key: packet.is_key(),
            });
        }
    }

    pub fn snapshot(&self) -> Vec<EncodedPacket> {
        self.packets
            .lock()
            .map(|packets| packets.clone())
            .unwrap_or_default()
    }
}

/// H.264 reorders no deeper, so a frame overtaken by this many is lost.
const MAX_REORDER: u8 = 16;

struct OpenFrame {
    pts: i64,
    overtaken: u8,
    refused: bool,
    /// The caller was told that this frame failed and counts it.
    reported: bool,
}

#[derive(Default)]
struct OpenFrames {
    frames: VecDeque<OpenFrame>,
    newest_back: Option<i64>,
    /// What the encoder adds to every pts, known from its first packet.
    shift: Option<i64>,
    lost: u64,
    uncounted: bool,
}

impl OpenFrames {
    fn add(&mut self, pts: i64) {
        self.frames.push_back(OpenFrame {
            pts,
            overtaken: 0,
            refused: false,
            reported: self.uncounted,
        });
    }

    fn packet(&mut self, pts: i64) {
        let position = |found: &dyn Fn(&OpenFrame) -> bool| self.frames.iter().position(found);
        let index = match self.shift {
            // Some encoders round the pts.
            Some(shift) => (0..self.frames.len())
                .min_by_key(|index| self.frames[*index].pts.abs_diff(pts - shift)),
            // An encoder gives back the first frame it took first.
            None => position(&|frame| frame.pts == pts)
                .or_else(|| position(&|frame| !frame.refused))
                .or(Some(0)),
        };
        let Some((index, frame)) =
            index.and_then(|index| Some((index, self.frames.remove(index)?)))
        else {
            return;
        };
        self.shift.get_or_insert(pts - frame.pts);
        self.newest_back = self.newest_back.max(Some(frame.pts));
        for older in self.frames.range_mut(..index) {
            older.overtaken = older.overtaken.saturating_add(1);
        }
        if let Some(older) = self.frames.front()
            && older.overtaken >= MAX_REORDER
        {
            self.lost += u64::from(!older.reported);
            self.frames.pop_front();
        }
    }
}

pub struct EncoderBase {
    packet: ffmpeg::Packet,
    packet_stats: Option<Arc<EncodedPacketStats>>,
    stream_index: usize,
    first_pts: Option<i64>,
    last_frame_pts: Option<i64>,
    last_written_dts: Option<i64>,
    /// One-packet reorder buffer: a packet is written once its successor is
    /// known so a synthesized duration can be replaced with the real dts
    /// delta. Fragmenting muxers place each fragment at the accumulated
    /// duration of the previous one, and the last sample of a fragment uses
    /// the packet duration verbatim — a nominal duration there collapses any
    /// capture gap that lands on a fragment cut, playing post-gap content
    /// during the gap. The bool records whether the duration was synthesized.
    held_packet: Option<(Packet, bool)>,
    frames_sent: u64,
    packets_received: u64,
    open_frames: Option<OpenFrames>,
    #[cfg(test)]
    leave_packets_in_codec: bool,
}

impl EncoderBase {
    pub(crate) fn new(stream_index: usize) -> Self {
        Self {
            packet: Packet::empty(),
            packet_stats: None,
            first_pts: None,
            last_frame_pts: None,
            stream_index,
            last_written_dts: None,
            held_packet: None,
            frames_sent: 0,
            packets_received: 0,
            open_frames: None,
            #[cfg(test)]
            leave_packets_in_codec: false,
        }
    }

    pub fn frames_in_codec(&self) -> u64 {
        self.frames_sent.saturating_sub(self.packets_received)
    }

    /// The pts [`Self::update_pts`] would give a frame captured at
    /// `timestamp`, without changing any state.
    pub fn next_pts(&self, timestamp: Duration, time_base: ffmpeg::Rational) -> i64 {
        let rate = time_base.denominator() as f64 / time_base.numerator() as f64;
        let pts = (timestamp.as_secs_f64() * rate).round() as i64;
        normalize_input_pts(pts - self.first_pts.unwrap_or(pts), self.last_frame_pts)
    }

    pub(crate) fn track_frames(&mut self) {
        self.open_frames = Some(OpenFrames::default());
    }

    pub(crate) fn count_losses(&mut self, count: bool) {
        if let Some(open) = &mut self.open_frames {
            open.uncounted = !count;
        }
    }

    fn frame_stamped(&mut self, pts: i64) {
        self.last_frame_pts = Some(pts);
        if let Some(open) = &mut self.open_frames {
            open.add(pts);
        }
    }

    pub(crate) fn stamp_failed_frame(&mut self, timestamp: Duration, time_base: Rational) {
        let pts = self.next_pts(timestamp, time_base);
        self.first_pts.get_or_insert_with(|| {
            let rate = time_base.denominator() as f64 / time_base.numerator() as f64;
            (timestamp.as_secs_f64() * rate).round() as i64
        });
        self.frame_stamped(pts);
    }

    pub(crate) fn last_frame_pts(&self) -> Option<i64> {
        self.last_frame_pts
    }

    pub(crate) fn newest_frame_back(&self) -> Option<i64> {
        self.open_frames.as_ref().and_then(|open| open.newest_back)
    }

    pub(crate) fn newest_frame_is_open(&mut self) -> bool {
        self.newest_open_frame().is_some()
    }

    fn newest_open_frame(&mut self) -> Option<&mut OpenFrame> {
        let newest = self.last_frame_pts;
        let frame = self.open_frames.as_mut()?.frames.back_mut()?;
        (Some(frame.pts) == newest).then_some(frame)
    }

    pub(crate) fn newest_frame_refused(&mut self) {
        if let Some(frame) = self.newest_open_frame() {
            frame.refused = true;
        }
    }

    pub(crate) fn newest_frame_reported(&mut self) {
        if let Some(frame) = self.newest_open_frame() {
            frame.reported = true;
        }
    }

    pub(crate) fn frames_overtaken(&self) -> u64 {
        self.open_frames.as_ref().map_or(0, |open| open.lost)
    }

    /// Lets go of an encoder and returns how many frames are lost with it.
    /// With `resend`, the pts of a frame and of the one before it, the next
    /// encoder gets that frame and all after it.
    pub(crate) fn abandon_codec(&mut self, resend: Option<(i64, Option<i64>)>) -> u64 {
        self.frames_sent = 0;
        self.packets_received = 0;
        #[cfg(test)]
        {
            self.leave_packets_in_codec = false;
        }
        if let Some((_, before)) = resend {
            self.last_frame_pts = before;
        }
        let Some(open) = &mut self.open_frames else {
            return 0;
        };
        open.newest_back = None;
        open.shift = None;
        let lost = open
            .frames
            .drain(..)
            .filter(|frame| !frame.reported && resend.is_none_or(|(first, _)| frame.pts < first));
        lost.count() as u64
    }

    pub fn set_packet_stats(&mut self, stats: Arc<EncodedPacketStats>) {
        self.packet_stats = Some(stats);
    }

    pub fn update_pts(
        &mut self,
        frame: &mut frame::Frame,
        timestamp: Duration,
        encoder: &mut encoder::encoder::Encoder,
    ) {
        if timestamp != Duration::MAX {
            let time_base = encoder.time_base();
            let rate = time_base.denominator() as f64 / time_base.numerator() as f64;

            let pts = (timestamp.as_secs_f64() * rate).round() as i64;
            let first_pts = self.first_pts.get_or_insert(pts);

            let pts = normalize_input_pts(pts - *first_pts, self.last_frame_pts);
            self.frame_stamped(pts);
            frame.set_pts(Some(pts));
        } else {
            let Some(pts) = frame.pts() else {
                tracing::error!("Frame has no pts");
                return;
            };

            let first_pts = self.first_pts.get_or_insert(pts);

            let pts = normalize_input_pts(pts - *first_pts, self.last_frame_pts);
            self.frame_stamped(pts);
            frame.set_pts(Some(pts));
        }
    }

    /// Stamps the frame's pts from its capture timestamp using an explicit
    /// tick rate. Audio input frames must be stamped in *input sample rate*
    /// units — the resampler rescales them to the encoder's output rate —
    /// whereas [`Self::update_pts`] uses the encoder's own (output) time
    /// base. Mixing the two conventions plays non-48kHz microphones at the
    /// wrong speed.
    /// Re-expresses the stored timestamp state, kept in input-rate samples,
    /// at a new input rate.
    pub fn rescale_input_rate(&mut self, from: f64, to: f64) {
        if from <= 0.0 || to <= 0.0 || from == to {
            return;
        }
        let rescale = |pts: i64| (pts as f64 * to / from).round() as i64;
        self.first_pts = self.first_pts.map(rescale);
        self.last_frame_pts = self.last_frame_pts.map(rescale);
    }

    pub fn update_pts_with_rate(
        &mut self,
        frame: &mut frame::Frame,
        timestamp: Duration,
        rate: f64,
    ) {
        if timestamp != Duration::MAX {
            let pts = (timestamp.as_secs_f64() * rate).round() as i64;
            let first_pts = *self.first_pts.get_or_insert(pts);
            let mut pts = pts - first_pts;
            if let Some(last) = self.last_frame_pts
                && pts <= last
            {
                pts = last + 1;
            }
            self.last_frame_pts = Some(pts);
            frame.set_pts(Some(pts));
        } else if let Some(pts) = frame.pts() {
            let first_pts = *self.first_pts.get_or_insert(pts);
            let mut pts = pts - first_pts;
            if let Some(last) = self.last_frame_pts
                && pts <= last
            {
                pts = last + 1;
            }
            self.last_frame_pts = Some(pts);
            frame.set_pts(Some(pts));
        } else {
            tracing::error!("Frame has no pts");
        }
    }

    pub fn send_frame<S: PacketSink + ?Sized>(
        &mut self,
        frame: &frame::Frame,
        output: &mut S,
        encoder: &mut encoder::encoder::Encoder,
    ) -> Result<(), ffmpeg::Error> {
        encoder.send_frame(frame)?;
        self.frames_sent += 1;

        self.process_packets(output, encoder)
    }

    /// Ends `encoder`'s stream and writes everything it still held, keeping
    /// the last packet back so the next encoder's first packet stamps its
    /// real duration and the timeline stays continuous across the change.
    /// A failure returns the error with the frames that never came back.
    pub fn drain_for_handover<S: PacketSink + ?Sized>(
        &mut self,
        output: &mut S,
        encoder: &mut encoder::encoder::Encoder,
    ) -> Result<(), (ffmpeg::Error, u64)> {
        let result = encoder
            .send_eof()
            .and_then(|()| self.process_packets(output, encoder))
            .map_err(|error| (error, self.frames_in_codec()));
        self.frames_sent = 0;
        self.packets_received = 0;
        result
    }

    /// Drops the codec's state the way a failed drain does, returning the
    /// frames that never came back.
    #[cfg(test)]
    pub(crate) fn abandon_for_handover(&mut self) -> u64 {
        let lost = self.frames_in_codec();
        self.frames_sent = 0;
        self.packets_received = 0;
        self.leave_packets_in_codec = false;
        lost
    }

    /// Discards the packets of the frames sent from now on, so they never
    /// come back from the codec, like frames a hardware encoder still holds.
    #[cfg(test)]
    pub(crate) fn leave_packets_in_codec(&mut self, leave: bool) {
        self.leave_packets_in_codec = leave;
    }

    pub(crate) fn write_held<S: PacketSink + ?Sized>(
        &mut self,
        output: &mut S,
    ) -> Result<(), ffmpeg::Error> {
        match self.held_packet.take() {
            Some((packet, _)) => output.write_packet(packet),
            None => Ok(()),
        }
    }

    fn process_packets<S: PacketSink + ?Sized>(
        &mut self,
        output: &mut S,
        encoder: &mut encoder::encoder::Encoder,
    ) -> Result<(), ffmpeg::Error> {
        while packet_available(encoder.receive_packet(&mut self.packet))? {
            #[cfg(test)]
            if self.leave_packets_in_codec {
                continue;
            }
            self.packets_received += 1;
            if let Some(open) = &mut self.open_frames
                && let Some(pts) = self.packet.pts().or(self.packet.dts())
            {
                open.packet(pts);
            }
            self.packet.set_stream(self.stream_index);
            self.packet.rescale_ts(
                encoder.time_base(),
                output.stream_time_base(self.stream_index),
            );

            match (self.packet.pts(), self.packet.dts()) {
                (Some(pts), None) => self.packet.set_dts(Some(pts)),
                (None, Some(dts)) => self.packet.set_pts(Some(dts)),
                _ => {}
            }

            let duration_synthesized = self.packet.duration() <= 0;
            if duration_synthesized
                && let Some(duration) = nominal_packet_duration(
                    output.stream_time_base(self.stream_index),
                    encoder.frame_rate(),
                )
            {
                self.packet.set_duration(duration);
            }

            if let (Some(dts), Some(last_dts)) = (self.packet.dts(), self.last_written_dts)
                && dts <= last_dts
            {
                let fixed_dts = last_dts + 1;
                self.packet.set_dts(Some(fixed_dts));
                if let Some(pts) = self.packet.pts()
                    && pts < fixed_dts
                {
                    self.packet.set_pts(Some(fixed_dts));
                }
            }

            if let (Some(pts), Some(dts)) = (self.packet.pts(), self.packet.dts())
                && pts < dts
            {
                self.packet.set_pts(Some(dts));
            }

            self.last_written_dts = self.packet.dts();
            if let Some(stats) = &self.packet_stats {
                stats.record(&self.packet);
            }

            let current = std::mem::replace(&mut self.packet, Packet::empty());
            if let Some((mut previous, previous_synthesized)) = self.held_packet.take() {
                if previous_synthesized
                    && let (Some(prev_dts), Some(cur_dts)) = (previous.dts(), current.dts())
                    && cur_dts > prev_dts
                {
                    previous.set_duration(cur_dts - prev_dts);
                }
                output.write_packet(previous)?;
            }
            self.held_packet = Some((current, duration_synthesized));
        }

        Ok(())
    }

    pub fn process_eof<S: PacketSink + ?Sized>(
        &mut self,
        output: &mut S,
        encoder: &mut encoder::encoder::Encoder,
    ) -> Result<(), ffmpeg::Error> {
        let result = encoder
            .send_eof()
            .and_then(|()| self.process_packets(output, encoder));
        result.and(self.write_held(output))
    }
}

fn packet_available(result: Result<(), ffmpeg::Error>) -> Result<bool, ffmpeg::Error> {
    match result {
        Ok(()) => Ok(true),
        Err(ffmpeg::Error::Eof) => Ok(false),
        Err(ffmpeg::Error::Other { errno }) if errno == ffmpeg::error::EAGAIN => Ok(false),
        Err(error) => Err(error),
    }
}

fn nominal_packet_duration(time_base: Rational, frame_rate: Rational) -> Option<i64> {
    let time_base_num = time_base.numerator();
    let time_base_den = time_base.denominator();
    let frame_rate_num = frame_rate.numerator();
    let frame_rate_den = frame_rate.denominator();

    if time_base_num <= 0 || time_base_den <= 0 || frame_rate_num <= 0 || frame_rate_den <= 0 {
        return None;
    }

    let ticks = (frame_rate_den as f64 * time_base_den as f64)
        / (frame_rate_num as f64 * time_base_num as f64);
    ticks
        .is_finite()
        .then(|| ticks.round() as i64)
        .filter(|ticks| *ticks > 0)
}

fn normalize_input_pts(pts: i64, last_pts: Option<i64>) -> i64 {
    let Some(last_pts) = last_pts else {
        return pts;
    };

    if pts > last_pts {
        return pts;
    }

    // A tie or backwards timestamp carries no time — advance a single tick
    // so pts stay strictly monotonic and the real timestamps immediately
    // take over again. Any larger bump outruns a source delivering faster
    // than the nominal rate (each corrected frame pushes the next one into
    // correction too), re-timing the recording to the bump cadence.
    last_pts + 1
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Guard sentinel E02 (scripts/verify/guards.toml): a stream whose first
    /// frame carries a non-zero pts is rebased to start at 0 and keeps its
    /// frame spacing. Exports start at 0 anyway, so removing the rebase
    /// changes no export output today; this checks the rebase itself.
    #[test]
    fn guard_e02_rebases_a_stream_whose_first_pts_is_not_zero() {
        ffmpeg::init().unwrap();
        let mut encoder = ffmpeg::codec::context::Context::new().encoder();
        let mut base = EncoderBase::new(0);
        let mut seen = Vec::new();
        for pts in [3_000_i64, 3_512, 4_024, 4_536] {
            let mut frame = frame::Video::new(ffmpeg::format::Pixel::YUV420P, 2, 2);
            frame.set_pts(Some(pts));
            base.update_pts(&mut frame, Duration::MAX, &mut encoder);
            seen.push(frame.pts());
        }
        assert_eq!(seen, [Some(0), Some(512), Some(1_024), Some(1_536)]);

        // Capture timestamps (time base 1/90000) starting 2.5 s in.
        let mut video = ffmpeg::codec::context::Context::new()
            .encoder()
            .video()
            .unwrap();
        video.set_time_base((1, 90_000));
        let mut base = EncoderBase::new(0);
        let mut seen = Vec::new();
        for ms in [2_500_u64, 2_533, 2_567, 2_600] {
            let mut frame = frame::Video::new(ffmpeg::format::Pixel::YUV420P, 2, 2);
            base.update_pts(&mut frame, Duration::from_millis(ms), &mut video);
            seen.push(frame.pts());
        }
        assert_eq!(seen, [Some(0), Some(2_970), Some(6_030), Some(9_000)]);
    }

    #[test]
    fn a_frame_that_failed_without_a_time_keeps_its_place() {
        let clock = Rational(1, 1_000_000);
        let mut base = EncoderBase::new(0);
        base.track_frames();
        base.stamp_failed_frame(Duration::from_millis(500), clock);
        assert_eq!(base.last_frame_pts(), Some(0));
        base.stamp_failed_frame(Duration::from_millis(540), clock);
        assert_eq!(base.last_frame_pts(), Some(40_000));
        assert_eq!(base.next_pts(Duration::from_millis(600), clock), 100_000);
        assert!(base.newest_frame_is_open());
        assert_eq!(base.abandon_codec(None), 2);
    }

    #[test]
    fn the_first_packet_is_not_of_a_refused_frame() {
        for shift in [-40_000, 0, 20_000] {
            let mut open = open_frames(0..4);
            open.frames[0].refused = true;
            open.packet(16_667 + shift);
            assert_eq!(open.newest_back, Some(16_667), "{shift}");
            open.packet(2 * 16_667 + shift);
            assert_eq!(open.newest_back, Some(2 * 16_667), "{shift}");
        }
        let mut open = open_frames(0..4);
        open.packet(16_667);
        assert_eq!(open.newest_back, Some(16_667));
    }

    #[test]
    fn a_long_silence_ends_well() {
        let mut open = open_frames(0..900);
        for i in 300..900 {
            open.packet(i * 16_667);
        }
        for i in 900..1_300 {
            open.add(i * 16_667);
            open.packet(i * 16_667);
        }
        assert_eq!((open.lost, open.frames.len()), (300, 0));
    }

    fn open_frames(numbers: std::ops::Range<i64>) -> OpenFrames {
        let mut open = OpenFrames::default();
        numbers.for_each(|i| open.add(i * 16_667));
        open
    }

    #[test]
    fn packets_find_their_frames_when_an_encoder_shifts_or_rounds_the_time() {
        for shift in [0, -40_000, 40_000, -7] {
            for delay in [0, 1, 4] {
                let mut open = open_frames(0..delay);
                for i in 0..60 {
                    open.add((i + delay) * 16_667);
                    open.packet(i * 16_667 + shift + i % 3 - 1);
                    assert_eq!(open.newest_back, Some(i * 16_667), "{shift} {delay}");
                    assert_eq!(open.frames.len() as i64, delay);
                }
                assert_eq!(open.lost, 0);
            }
        }
    }

    #[test]
    fn a_frame_is_lost_once_no_reordering_can_bring_it_back() {
        let mut open = open_frames(0..40);
        for i in (0..40).filter(|i| ![20, 21].contains(i)) {
            open.packet(i * 16_667);
            assert_eq!(
                open.lost,
                if i < 37 { 0 } else { (i as u64 - 36).min(2) },
                "{i}"
            );
        }
        assert!(open.frames.is_empty());
    }

    #[test]
    fn normalize_input_pts_passes_monotonic_input_through() {
        // Any strictly-forward delta passes untouched, even sub-frame ones
        // from sources far faster than the nominal rate (1000fps = 1ms).
        assert_eq!(normalize_input_pts(16_667, Some(0)), 16_667);
        assert_eq!(normalize_input_pts(1_000, Some(0)), 1_000);
    }

    #[test]
    fn normalize_input_pts_bumps_non_monotonic_input_by_one_tick() {
        // Any larger bump outruns a fast source: each corrected frame pushes
        // the next into correction too, re-timing the whole recording.
        assert_eq!(normalize_input_pts(90_000, Some(100_000)), 100_001);
        assert_eq!(normalize_input_pts(100_000, Some(100_000)), 100_001);
    }

    #[test]
    fn receive_success_exposes_one_packet() {
        assert_eq!(packet_available(Ok(())), Ok(true));
    }

    #[test]
    fn receive_eof_finishes_packet_drain() {
        assert_eq!(packet_available(Err(ffmpeg::Error::Eof)), Ok(false));
    }

    #[test]
    fn receive_eagain_requests_more_input_without_error() {
        assert_eq!(
            packet_available(Err(ffmpeg::Error::Other {
                errno: ffmpeg::error::EAGAIN,
            })),
            Ok(false)
        );
    }

    #[test]
    fn unexpected_receive_errors_keep_their_exact_error() {
        for error in [
            ffmpeg::Error::InvalidData,
            ffmpeg::Error::Bug,
            ffmpeg::Error::External,
            ffmpeg::Error::Exit,
            ffmpeg::Error::Other {
                errno: ffmpeg::error::EINVAL,
            },
            ffmpeg::Error::Other {
                errno: ffmpeg::error::EIO,
            },
            ffmpeg::Error::Other {
                errno: ffmpeg::error::ENOMEM,
            },
            ffmpeg::Error::Other {
                errno: ffmpeg::error::EINTR,
            },
        ] {
            assert_eq!(packet_available(Err(error)), Err(error));
        }
    }

    #[test]
    fn receive_failure_after_output_does_not_read_another_packet() {
        let mut results = [Ok(()), Err(ffmpeg::Error::InvalidData), Ok(())].into_iter();
        let mut processed = 0;
        let outcome = (|| {
            while packet_available(results.next().unwrap())? {
                processed += 1;
            }
            Ok::<(), ffmpeg::Error>(())
        })();
        assert_eq!(outcome, Err(ffmpeg::Error::InvalidData));
        assert_eq!(processed, 1);
        assert_eq!(results.next(), Some(Ok(())));
    }

    #[test]
    fn normal_receive_states_do_not_consume_next_input_opportunity() {
        for terminal in [
            ffmpeg::Error::Eof,
            ffmpeg::Error::Other {
                errno: ffmpeg::error::EAGAIN,
            },
        ] {
            let mut results = [Ok(()), Err(terminal), Ok(())].into_iter();
            let mut processed = 0;
            while packet_available(results.next().unwrap()).unwrap() {
                processed += 1;
            }
            assert_eq!(processed, 1);
            assert_eq!(results.next(), Some(Ok(())));
        }
    }

    #[test]
    fn actual_unopened_encoder_receive_is_not_success_and_keeps_held_packet() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("unopened.mp4");
        let mut output = format::output_as(&path, "mp4").unwrap();
        let mut encoder = ffmpeg::codec::context::Context::new().encoder();
        let mut base = EncoderBase::new(0);
        let mut previous = Packet::copy(b"held-packet");
        previous.set_pts(Some(42));
        previous.set_dts(Some(40));
        previous.set_duration(1024);
        base.held_packet = Some((previous, true));
        let error = base.process_packets(&mut output, &mut encoder).unwrap_err();
        assert_eq!(
            error,
            ffmpeg::Error::Other {
                errno: ffmpeg::error::EINVAL
            }
        );
        let (previous, synthesized) = base.held_packet.as_ref().unwrap();
        assert_eq!(previous.data(), Some(b"held-packet".as_slice()));
        assert_eq!(previous.pts(), Some(42));
        assert_eq!(previous.dts(), Some(40));
        assert_eq!(previous.duration(), 1024);
        assert!(*synthesized);
        assert!(path.exists());
    }
}
