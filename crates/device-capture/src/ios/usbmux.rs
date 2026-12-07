use std::{
    io::{Read, Write},
    time::Duration,
};

use plist::{Dictionary, Value};

const LOCKDOWN_PORT: u16 = 62078;
const IO_TIMEOUT: Duration = Duration::from_millis(1500);
const PLIST_VERSION: u32 = 1;
const PLIST_MESSAGE: u32 = 8;

#[derive(Debug, thiserror::Error)]
pub enum UsbmuxError {
    #[error("usbmuxd is not available: {0}")]
    Unavailable(std::io::Error),
    #[error("usbmuxd I/O failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("usbmuxd sent an invalid reply: {0}")]
    Protocol(String),
    #[error("usbmuxd refused the request ({0})")]
    Refused(u64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbmuxDevice {
    pub device_id: u64,
    pub udid: String,
    pub usb: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LockdownInfo {
    pub product_type: Option<String>,
    pub device_name: Option<String>,
    pub device_class: Option<String>,
    pub product_version: Option<String>,
}

trait Stream: Read + Write {}
impl<T: Read + Write> Stream for T {}

fn connect() -> Result<Box<dyn Stream>, UsbmuxError> {
    #[cfg(unix)]
    {
        let stream = std::os::unix::net::UnixStream::connect("/var/run/usbmuxd")
            .map_err(UsbmuxError::Unavailable)?;
        stream.set_read_timeout(Some(IO_TIMEOUT))?;
        stream.set_write_timeout(Some(IO_TIMEOUT))?;
        Ok(Box::new(stream))
    }
    #[cfg(windows)]
    {
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], 27015));
        let stream = std::net::TcpStream::connect_timeout(&addr, IO_TIMEOUT)
            .map_err(UsbmuxError::Unavailable)?;
        stream.set_read_timeout(Some(IO_TIMEOUT))?;
        stream.set_write_timeout(Some(IO_TIMEOUT))?;
        Ok(Box::new(stream))
    }
}

pub(crate) fn encode_request(tag: u32, payload: &Dictionary) -> Result<Vec<u8>, UsbmuxError> {
    let mut body = Vec::new();
    Value::Dictionary(payload.clone())
        .to_writer_xml(&mut body)
        .map_err(|e| UsbmuxError::Protocol(e.to_string()))?;
    let len = 16 + body.len() as u32;
    let mut out = Vec::with_capacity(len as usize);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&PLIST_VERSION.to_le_bytes());
    out.extend_from_slice(&PLIST_MESSAGE.to_le_bytes());
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

fn read_reply(stream: &mut dyn Stream) -> Result<Dictionary, UsbmuxError> {
    let mut header = [0u8; 16];
    stream.read_exact(&mut header)?;
    let len = u32::from_le_bytes(header[0..4].try_into().unwrap_or_default()) as usize;
    if !(16..=4 * 1024 * 1024).contains(&len) {
        return Err(UsbmuxError::Protocol(format!("length {len}")));
    }
    let mut body = vec![0u8; len - 16];
    stream.read_exact(&mut body)?;
    decode_dictionary(&body)
}

pub(crate) fn decode_dictionary(body: &[u8]) -> Result<Dictionary, UsbmuxError> {
    Value::from_reader(std::io::Cursor::new(body))
        .map_err(|e| UsbmuxError::Protocol(e.to_string()))?
        .into_dictionary()
        .ok_or_else(|| UsbmuxError::Protocol("reply is not a dictionary".into()))
}

fn request(message_type: &str) -> Dictionary {
    let mut dict = Dictionary::new();
    dict.insert("MessageType".into(), message_type.into());
    dict.insert("ClientVersionString".into(), "cap-device-capture".into());
    dict.insert("ProgName".into(), "Cap".into());
    dict
}

fn result_code(reply: &Dictionary) -> Option<u64> {
    reply.get("Number").and_then(Value::as_unsigned_integer)
}

pub(crate) fn parse_device_list(reply: &Dictionary) -> Vec<UsbmuxDevice> {
    let Some(list) = reply.get("DeviceList").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut devices: Vec<UsbmuxDevice> = Vec::new();
    for entry in list {
        let Some(entry) = entry.as_dictionary() else {
            continue;
        };
        let Some(props) = entry.get("Properties").and_then(Value::as_dictionary) else {
            continue;
        };
        let Some(device_id) = props
            .get("DeviceID")
            .and_then(Value::as_unsigned_integer)
            .or_else(|| entry.get("DeviceID").and_then(Value::as_unsigned_integer))
        else {
            continue;
        };
        let Some(udid) = props.get("SerialNumber").and_then(Value::as_string) else {
            continue;
        };
        let usb = props
            .get("ConnectionType")
            .and_then(Value::as_string)
            .is_some_and(|kind| kind == "USB");
        if let Some(existing) = devices.iter_mut().find(|d| d.udid == udid) {
            if usb && !existing.usb {
                *existing = UsbmuxDevice {
                    device_id,
                    udid: udid.to_string(),
                    usb,
                };
            }
            continue;
        }
        devices.push(UsbmuxDevice {
            device_id,
            udid: udid.to_string(),
            usb,
        });
    }
    devices
}

/// iOS devices usbmuxd knows about. Empty when usbmuxd isn't running, which
/// is normal on Windows and Linux machines that never had an iPhone attached.
pub fn list_devices() -> Result<Vec<UsbmuxDevice>, UsbmuxError> {
    let mut stream = connect()?;
    stream.write_all(&encode_request(1, &request("ListDevices"))?)?;
    let reply = read_reply(stream.as_mut())?;
    Ok(parse_device_list(&reply))
}

/// Whether this computer holds a pairing record for the device, i.e. the
/// user has tapped Trust on the phone.
pub fn is_paired(udid: &str) -> Result<bool, UsbmuxError> {
    let mut stream = connect()?;
    let mut req = request("ReadPairRecord");
    req.insert("PairRecordID".into(), udid.into());
    stream.write_all(&encode_request(2, &req)?)?;
    let reply = read_reply(stream.as_mut())?;
    if reply.get("PairRecordData").is_some() {
        return Ok(true);
    }
    Ok(false)
}

fn connect_to_port(device_id: u64, port: u16) -> Result<Box<dyn Stream>, UsbmuxError> {
    let mut stream = connect()?;
    let mut req = request("Connect");
    req.insert("DeviceID".into(), Value::Integer(device_id.into()));
    req.insert(
        "PortNumber".into(),
        Value::Integer(u64::from(port.swap_bytes()).into()),
    );
    stream.write_all(&encode_request(3, &req)?)?;
    let reply = read_reply(stream.as_mut())?;
    match result_code(&reply) {
        Some(0) => Ok(stream),
        Some(code) => Err(UsbmuxError::Refused(code)),
        None => Err(UsbmuxError::Protocol("Connect reply has no result".into())),
    }
}

pub(crate) fn encode_lockdown(payload: &Dictionary) -> Result<Vec<u8>, UsbmuxError> {
    let mut body = Vec::new();
    Value::Dictionary(payload.clone())
        .to_writer_xml(&mut body)
        .map_err(|e| UsbmuxError::Protocol(e.to_string()))?;
    let mut out = Vec::with_capacity(body.len() + 4);
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

fn lockdown_call(stream: &mut dyn Stream, payload: &Dictionary) -> Result<Dictionary, UsbmuxError> {
    stream.write_all(&encode_lockdown(payload)?)?;
    let mut len = [0u8; 4];
    stream.read_exact(&mut len)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > 1024 * 1024 {
        return Err(UsbmuxError::Protocol(format!("lockdown length {len}")));
    }
    let mut body = vec![0u8; len];
    stream.read_exact(&mut body)?;
    decode_dictionary(&body)
}

fn get_value(stream: &mut dyn Stream, key: &str) -> Option<String> {
    let mut req = Dictionary::new();
    req.insert("Label".into(), "Cap".into());
    req.insert("Request".into(), "GetValue".into());
    req.insert("Key".into(), key.into());
    let reply = lockdown_call(stream, &req).ok()?;
    reply
        .get("Value")
        .and_then(Value::as_string)
        .map(str::to_string)
}

/// Reads the values lockdownd answers without a pairing session. Product
/// type is what picks the device frame; the rest is for the device list.
pub fn lockdown_info(device: &UsbmuxDevice) -> Result<LockdownInfo, UsbmuxError> {
    let mut stream = connect_to_port(device.device_id, LOCKDOWN_PORT)?;
    let mut query = Dictionary::new();
    query.insert("Label".into(), "Cap".into());
    query.insert("Request".into(), "QueryType".into());
    let reply = lockdown_call(stream.as_mut(), &query)?;
    if reply.get("Type").and_then(Value::as_string) != Some("com.apple.mobile.lockdown") {
        return Err(UsbmuxError::Protocol("not lockdownd".into()));
    }
    Ok(LockdownInfo {
        product_type: get_value(stream.as_mut(), "ProductType"),
        device_name: get_value(stream.as_mut(), "DeviceName"),
        device_class: get_value(stream.as_mut(), "DeviceClass"),
        product_version: get_value(stream.as_mut(), "ProductVersion"),
    })
}

pub fn normalize_udid(udid: &str) -> String {
    udid.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_has_usbmux_header() {
        let bytes = encode_request(7, &request("ListDevices")).unwrap();
        assert_eq!(
            u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize,
            bytes.len()
        );
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), 8);
        assert_eq!(u32::from_le_bytes(bytes[12..16].try_into().unwrap()), 7);
        let body = decode_dictionary(&bytes[16..]).unwrap();
        assert_eq!(
            body.get("MessageType").and_then(Value::as_string),
            Some("ListDevices")
        );
    }

    #[test]
    fn device_list_prefers_usb_and_skips_junk() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>DeviceList</key><array>
<dict><key>DeviceID</key><integer>4</integer><key>MessageType</key><string>Attached</string>
<key>Properties</key><dict><key>ConnectionType</key><string>Network</string><key>DeviceID</key><integer>4</integer><key>SerialNumber</key><string>00008120-001A2B3C4D5E6F70</string></dict></dict>
<dict><key>DeviceID</key><integer>9</integer><key>MessageType</key><string>Attached</string>
<key>Properties</key><dict><key>ConnectionType</key><string>USB</string><key>DeviceID</key><integer>9</integer><key>SerialNumber</key><string>00008120-001A2B3C4D5E6F70</string></dict></dict>
<dict><key>MessageType</key><string>Attached</string></dict>
</array></dict></plist>"#;
        let dict = decode_dictionary(xml.as_bytes()).unwrap();
        let devices = parse_device_list(&dict);
        assert_eq!(
            devices,
            vec![UsbmuxDevice {
                device_id: 9,
                udid: "00008120-001A2B3C4D5E6F70".into(),
                usb: true,
            }]
        );
    }

    #[test]
    fn lockdown_frames_are_big_endian() {
        let mut req = Dictionary::new();
        req.insert("Request".into(), "QueryType".into());
        let bytes = encode_lockdown(&req).unwrap();
        assert_eq!(
            u32::from_be_bytes(bytes[0..4].try_into().unwrap()) as usize,
            bytes.len() - 4
        );
    }

    #[test]
    fn udids_compare_without_dashes_or_case() {
        assert_eq!(
            normalize_udid("00008120-001A2B3C4D5E6F70"),
            normalize_udid("00008120001a2b3c4d5e6f70")
        );
    }
}
