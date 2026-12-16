#[cfg(windows)]
#[path = "windows-standby/source.rs"]
mod source;

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    anyhow::ensure!(args.next().as_deref() == Some("capture"));
    source::capture(&args.next().unwrap(), args.next().unwrap().parse()?)
}
