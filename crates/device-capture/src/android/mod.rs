mod adb;
mod adb_server;
mod devices;
mod protocol;
mod server;
mod session;

pub use adb_server::find_adb;
pub use devices::{list_devices, probes_settled, server_running};
pub use server::SERVER_VERSION;
pub use session::{AndroidSession, AudioPacket, SessionOptions, VideoEvent, start_session};

#[derive(Debug, thiserror::Error)]
pub enum AndroidError {
    #[error("no adb server is running")]
    NoAdbServer,
    #[error("android device {0} is not connected")]
    DeviceNotFound(String),
    #[error("adb: {0}")]
    Adb(String),
    #[error("adb timed out")]
    TimedOut,
    #[error("the capture server version does not match: {0}")]
    ServerVersionMismatch(String),
    #[error("the capture server failed: {0}")]
    ServerStart(String),
    #[error("stream protocol error: {0}")]
    Protocol(String),
    #[error("the capture session has ended")]
    Disconnected,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl From<adb::AdbError> for AndroidError {
    fn from(err: adb::AdbError) -> Self {
        match err {
            adb::AdbError::NoServer => Self::NoAdbServer,
            adb::AdbError::TimedOut => Self::TimedOut,
            adb::AdbError::Failed(message) if session::is_missing_device(&message) => {
                Self::DeviceNotFound(message)
            }
            adb::AdbError::Failed(message) => Self::Adb(message),
            adb::AdbError::Io(err) => Self::Io(err),
        }
    }
}
