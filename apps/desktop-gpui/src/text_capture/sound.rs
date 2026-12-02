//! The text-copied cue: Cap's action sound, played higher and lighter so it
//! reads as its own sound next to the screenshot one. It follows the same
//! sound setting as Cap's other notification sounds.

use std::io::Cursor;

use rodio::{Decoder, Sink, Source as _};

const BYTES: &[u8] = include_bytes!("../../assets/sounds/action.ogg");
pub(super) const SPEED: f32 = 1.5;
pub(super) const VOLUME: f32 = 0.7;

pub fn play() {
    if !crate::store::notification_sounds_enabled() {
        return;
    }
    if let Err(error) = std::thread::Builder::new()
        .name("text-capture-sound".into())
        .spawn(|| {
            if let Err(error) = play_to_end() {
                tracing::warn!(%error, "text capture sound unavailable");
            }
        })
    {
        tracing::warn!(%error, "could not start the text capture sound");
    }
}

fn play_to_end() -> anyhow::Result<()> {
    let (_stream, handle) = crate::app_sounds::open_output()?;
    let sink = Sink::try_new(&handle)?;
    sink.set_volume(VOLUME);
    sink.append(source()?.speed(SPEED));
    sink.sleep_until_end();
    Ok(())
}

pub(super) fn source() -> anyhow::Result<Decoder<Cursor<&'static [u8]>>> {
    Ok(Decoder::new(Cursor::new(BYTES))?)
}
