use anyhow::{Result, ensure};
use scap_direct3d::{Capturer, Frame, Settings};
use scap_targets::Window;
use std::{
    collections::VecDeque,
    io::{self, Read, Write},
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
