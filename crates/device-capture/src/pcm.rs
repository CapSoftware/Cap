#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PcmFormat {
    pub sample_rate: u32,
    pub channels: u16,
    pub float: bool,
    pub bits: u16,
    pub interleaved: bool,
    pub big_endian: bool,
}

impl PcmFormat {
    pub const S16LE_STEREO_48K: Self = Self {
        sample_rate: 48_000,
        channels: 2,
        float: false,
        bits: 16,
        interleaved: true,
        big_endian: false,
    };

    fn bytes_per_sample(&self) -> usize {
        usize::from(self.bits / 8)
    }

    fn supported(&self) -> bool {
        self.channels > 0
            && self.sample_rate > 0
            && matches!(
                (self.float, self.bits),
                (true, 32) | (false, 16) | (false, 32)
            )
    }
}

/// Planar stereo f32, the layout the recording pipeline's audio tracks use.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StereoF32 {
    pub sample_rate: u32,
    pub left: Vec<f32>,
    pub right: Vec<f32>,
}

impl StereoF32 {
    pub fn frames(&self) -> usize {
        self.left.len()
    }
}

fn read_sample(bytes: &[u8], format: &PcmFormat) -> f32 {
    match (format.float, format.bits, format.big_endian) {
        (true, 32, false) => f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        (true, 32, true) => f32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        (false, 16, false) => f32::from(i16::from_le_bytes([bytes[0], bytes[1]])) / 32768.0,
        (false, 16, true) => f32::from(i16::from_be_bytes([bytes[0], bytes[1]])) / 32768.0,
        (false, 32, false) => {
            i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f32 / 2_147_483_648.0
        }
        (false, 32, true) => {
            i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f32 / 2_147_483_648.0
        }
        _ => 0.0,
    }
}

/// Converts device PCM to planar stereo. Mono is copied to both sides and
/// extra channels beyond the first two are dropped. `planes` holds one buffer
/// for interleaved audio, or one per channel otherwise.
pub fn to_stereo_f32(format: &PcmFormat, planes: &[&[u8]]) -> Option<StereoF32> {
    if !format.supported() || planes.is_empty() {
        return None;
    }
    let bps = format.bytes_per_sample();
    let channels = usize::from(format.channels);
    let (frames, sample_at): (usize, Box<dyn Fn(usize, usize) -> f32>) = if format.interleaved {
        let data = planes[0];
        let frames = data.len() / (bps * channels);
        (
            frames,
            Box::new(move |frame, channel| {
                let offset = (frame * channels + channel) * bps;
                read_sample(&data[offset..offset + bps], format)
            }),
        )
    } else {
        if planes.len() < channels.min(2) {
            return None;
        }
        let frames = planes
            .iter()
            .take(channels.min(2))
            .map(|plane| plane.len() / bps)
            .min()
            .unwrap_or(0);
        (
            frames,
            Box::new(move |frame, channel| {
                let offset = frame * bps;
                read_sample(&planes[channel][offset..offset + bps], format)
            }),
        )
    };

    let mut out = StereoF32 {
        sample_rate: format.sample_rate,
        left: Vec::with_capacity(frames),
        right: Vec::with_capacity(frames),
    };
    for frame in 0..frames {
        let left = sample_at(frame, 0);
        let right = if channels > 1 {
            sample_at(frame, 1)
        } else {
            left
        };
        out.left.push(left);
        out.right.push(right);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s16_interleaved_stereo() {
        let mut bytes = Vec::new();
        for (l, r) in [(16384i16, -16384i16), (32767, -32768)] {
            bytes.extend_from_slice(&l.to_le_bytes());
            bytes.extend_from_slice(&r.to_le_bytes());
        }
        let out = to_stereo_f32(&PcmFormat::S16LE_STEREO_48K, &[&bytes]).unwrap();
        assert_eq!(out.frames(), 2);
        assert_eq!(out.left[0], 0.5);
        assert_eq!(out.right[0], -0.5);
        assert_eq!(out.right[1], -1.0);
    }

    #[test]
    fn f32_planar_and_mono() {
        let left: Vec<u8> = [0.25f32, 0.5]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let right: Vec<u8> = [-0.25f32, -0.5]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let format = PcmFormat {
            sample_rate: 44_100,
            channels: 2,
            float: true,
            bits: 32,
            interleaved: false,
            big_endian: false,
        };
        let out = to_stereo_f32(&format, &[&left, &right]).unwrap();
        assert_eq!(out.left, vec![0.25, 0.5]);
        assert_eq!(out.right, vec![-0.25, -0.5]);
        assert_eq!(out.sample_rate, 44_100);

        let mono = PcmFormat {
            channels: 1,
            interleaved: true,
            ..format
        };
        let out = to_stereo_f32(&mono, &[&left]).unwrap();
        assert_eq!(out.left, out.right);
    }

    #[test]
    fn rejects_unsupported_and_partial_frames() {
        let format = PcmFormat {
            bits: 24,
            ..PcmFormat::S16LE_STEREO_48K
        };
        assert!(to_stereo_f32(&format, &[&[0u8; 12]]).is_none());
        let out = to_stereo_f32(&PcmFormat::S16LE_STEREO_48K, &[&[0u8; 6]]).unwrap();
        assert_eq!(out.frames(), 1);
    }
}
