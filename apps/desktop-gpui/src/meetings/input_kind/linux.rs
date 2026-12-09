//! What Linux says about a microphone and the lid. The sound server (PipeWire
//! or PulseAudio, both answer `pactl`) gives each input's device properties,
//! the same ones its own settings use to show a built-in, USB or Bluetooth
//! device. logind says whether the lid is closed.

use std::{
    collections::HashMap,
    process::Command,
    sync::{Mutex, OnceLock, mpsc},
    time::Duration,
};

use super::InputKind;

/// The names ALSA gives the sound server's default input: Cap lists them as
/// microphones, and each records whatever the server's default source is.
const SERVER_INPUTS: [&str; 3] = ["default", "pipewire", "pulse"];

#[derive(Clone, Debug, Default, PartialEq)]
struct Source {
    name: String,
    active_port: Option<String>,
    props: HashMap<String, String>,
}

impl Source {
    fn prop(&self, key: &str) -> Option<&str> {
        self.props.get(key).map(String::as_str)
    }

    fn is_monitor(&self) -> bool {
        self.name.ends_with(".monitor") || self.prop("device.class") == Some("monitor")
    }

    /// A source with no device behind it (a filter, a virtual or network
    /// input) is `Other`, as a virtual input is on macOS.
    fn kind(&self) -> InputKind {
        if self.is_monitor() {
            return InputKind::Other;
        }
        if self.prop("device.api") == Some("bluez5") || self.prop("device.bus") == Some("bluetooth")
        {
            return InputKind::Bluetooth;
        }
        let internal_port = self
            .active_port
            .as_deref()
            .is_some_and(|port| port.contains("internal-mic"));
        if self.prop("device.form_factor") == Some("internal")
            || (internal_port && matches!(self.prop("device.bus"), Some("pci" | "platform")))
        {
            return if self.on_jack() {
                InputKind::Wired
            } else {
                InputKind::BuiltIn
            };
        }
        match self.prop("device.bus") {
            Some("usb" | "firewire" | "thunderbolt") => InputKind::Wired,
            _ => InputKind::Other,
        }
    }

    /// A headset or microphone plugged into the computer's own jack records
    /// through the built-in sound card, but a closed lid does not cut it. The
    /// card's active port says which one records.
    fn on_jack(&self) -> bool {
        self.active_port.as_deref().is_some_and(|port| {
            let port = port.to_ascii_lowercase();
            !port.contains("internal")
                && (port == "analog-input-mic"
                    || [
                        "headset",
                        "headphone",
                        "front-mic",
                        "rear-mic",
                        "dock",
                        "linein",
                        "line-in",
                        "[in] line",
                    ]
                    .iter()
                    .any(|jack| port.contains(jack)))
        })
    }

    fn device(&self) -> Option<String> {
        if let Some(card) = self.prop("alsa.card") {
            return Some(format!("alsa:{card}"));
        }
        self.prop("api.bluez5.address")
            .or_else(|| self.prop("device.string"))
            .filter(|_| self.kind() == InputKind::Bluetooth)
            .map(|address| format!("bluez:{address}"))
    }
}

/// Every block of `pactl list sources` or `pactl list sinks` (run with
/// LC_ALL=C, so the labels are English): its name, active port and
/// properties.
fn parse_list(text: &str) -> Vec<Source> {
    let mut out = Vec::new();
    let mut current: Option<Source> = None;
    let mut in_props = false;
    for line in text.lines() {
        if !line.starts_with(char::is_whitespace) {
            out.extend(current.take());
            in_props = false;
            if line.starts_with("Source #") || line.starts_with("Sink #") {
                current = Some(Source::default());
            }
            continue;
        }
        let Some(source) = current.as_mut() else {
            continue;
        };
        let depth = line.len() - line.trim_start_matches('\t').len();
        let line = line.trim();
        if depth <= 1 {
            in_props = line == "Properties:";
            if let Some(name) = line.strip_prefix("Name: ") {
                source.name = name.to_string();
            } else if let Some(port) = line.strip_prefix("Active Port: ") {
                source.active_port = Some(port.to_string());
            }
        } else if in_props && let Some((key, value)) = line.split_once(" = ") {
            source.props.insert(key.to_string(), unquote(value));
        }
    }
    out.extend(current);
    out
}

/// A property value as pactl prints it: in double quotes, with `"` and `\`
/// escaped.
fn unquote(value: &str) -> String {
    let inner = value
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .unwrap_or(value);
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\'
            && let Some(next) = chars.next()
        {
            out.push(next);
        } else {
            out.push(c);
        }
    }
    out
}

/// The sound server's source an input name records: the default source for
/// ALSA's names for the server, else the one on the sound card ALSA names
/// so (`alsa.card_name`, the name Cap lists a card by).
fn source_for<'a>(name: &str, sources: &'a [Source], default: Option<&str>) -> Option<&'a Source> {
    if SERVER_INPUTS.contains(&name) {
        let default = default?;
        return sources.iter().find(|source| source.name == default);
    }
    sources
        .iter()
        .find(|source| !source.is_monitor() && source.prop("alsa.card_name") == Some(name))
}

#[derive(Default)]
struct Server {
    sources: Vec<Source>,
    default_source: Option<String>,
    sinks: Vec<Source>,
    default_sink: Option<String>,
}

/// pactl answers in milliseconds. A sound server that hangs must not hold a
/// note's microphone lookup, so a slow answer counts as none.
const PACTL_WAIT: Duration = Duration::from_secs(1);

fn pactl(args: &[&str]) -> Option<String> {
    let mut command = Command::new("pactl");
    command.args(args).env("LC_ALL", "C");
    run_within(command, PACTL_WAIT)
}

/// The command's output if it succeeds within `wait`; otherwise it is killed
/// and reaped.
fn run_within(mut command: Command, wait: Duration) -> Option<String> {
    use std::{io::Read, process::Stdio, time::Instant};

    let deadline = Instant::now() + wait;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stop = |child: &mut std::process::Child| {
        let _ = child.kill();
        let _ = child.wait();
    };
    let Some(mut stdout) = child.stdout.take() else {
        stop(&mut child);
        return None;
    };
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout.read_to_end(&mut out);
        let _ = tx.send(out);
    });
    let Ok(out) = rx.recv_timeout(wait) else {
        stop(&mut child);
        return None;
    };
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return status
                    .success()
                    .then(|| String::from_utf8_lossy(&out).into_owned());
            }
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            _ => {
                stop(&mut child);
                return None;
            }
        }
    }
}

fn look(with_sinks: bool) -> Option<Server> {
    let sources = parse_list(&pactl(&["list", "sources"])?);
    let trimmed = |text: String| Some(text.trim().to_string()).filter(|text| !text.is_empty());
    let mut server = Server {
        sources,
        default_source: pactl(&["get-default-source"]).and_then(trimmed),
        ..Server::default()
    };
    if with_sinks {
        server.sinks = pactl(&["list", "sinks"])
            .map(|text| parse_list(&text))
            .unwrap_or_default();
        server.default_sink = pactl(&["get-default-sink"]).and_then(trimmed);
    }
    Some(server)
}

fn kind_in(name: &str, server: &Server) -> InputKind {
    source_for(name, &server.sources, server.default_source.as_deref())
        .map_or(InputKind::Other, Source::kind)
}

pub fn of(name: &str) -> Option<InputKind> {
    of_in(name, look(false))
}

/// Without a sound server to ask (no pactl, or no server running) every
/// input is `Other`, as before Linux read kinds: asking again would not help.
fn of_in(name: &str, server: Option<Server>) -> Option<InputKind> {
    Some(server.map_or(InputKind::Other, |server| kind_in(name, &server)))
}

pub fn survey(names: Vec<String>) -> (Vec<(String, InputKind)>, Vec<String>) {
    survey_from(names, look(true))
}

fn survey_from(
    names: Vec<String>,
    server: Option<Server>,
) -> (Vec<(String, InputKind)>, Vec<String>) {
    let Some(server) = server else {
        let inputs = names
            .into_iter()
            .map(|name| {
                let kind = super::forced(&name).unwrap_or(InputKind::Other);
                (name, kind)
            })
            .collect();
        return (inputs, Vec::new());
    };
    survey_in(names, &server)
}

fn survey_in(names: Vec<String>, server: &Server) -> (Vec<(String, InputKind)>, Vec<String>) {
    let output_device = server
        .default_sink
        .as_deref()
        .and_then(|sink| server.sinks.iter().find(|s| s.name == sink))
        .and_then(Source::device);
    let mut paired = Vec::new();
    let inputs = names
        .into_iter()
        .map(|name| {
            let source = source_for(&name, &server.sources, server.default_source.as_deref());
            let kind = super::forced(&name)
                .unwrap_or_else(|| source.map_or(InputKind::Other, Source::kind));
            if output_device.is_some() && source.and_then(Source::device) == output_device {
                paired.push(name.clone());
            }
            (name, kind)
        })
        .collect();
    (inputs, paired)
}

/// How long a caller waits for logind. The answer takes about a
/// millisecond; a system bus that hangs must not hold a note's thread.
const LID_WAIT: Duration = Duration::from_millis(200);

type LidReply = mpsc::SyncSender<Option<bool>>;

/// logind's LidClosed, from a thread that keeps one system bus connection
/// open once anything asked. A computer without a lid reads as open. `None`
/// when logind can't be asked (no system bus, no logind) or is slow.
pub fn lid() -> Option<bool> {
    static WORKER: OnceLock<Option<Mutex<mpsc::Sender<LidReply>>>> = OnceLock::new();
    let worker = WORKER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<LidReply>();
        std::thread::Builder::new()
            .name("logind-lid".into())
            .spawn(move || lid_worker(rx))
            .ok()
            .map(|_| Mutex::new(tx))
    });
    let (reply_tx, reply_rx) = mpsc::sync_channel(1);
    worker.as_ref()?.lock().ok()?.send(reply_tx).ok()?;
    match reply_rx.recv_timeout(LID_WAIT) {
        Ok(answer) => answer,
        Err(_) => {
            tracing::warn!(
                wait_ms = LID_WAIT.as_millis() as u64,
                "logind did not say in time whether the lid is closed"
            );
            None
        }
    }
}

fn lid_worker(requests: mpsc::Receiver<LidReply>) {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return;
    };
    let mut connection: Option<ashpd::zbus::Connection> = None;
    while let Ok(reply) = requests.recv() {
        let answer = runtime.block_on(async {
            tokio::time::timeout(LID_WAIT, read_lid(&mut connection))
                .await
                .ok()
                .flatten()
        });
        if answer.is_none() {
            // Connect again at the next ask: logind or the bus may be back.
            connection = None;
        }
        let _ = reply.try_send(answer);
    }
}

async fn read_lid(connection: &mut Option<ashpd::zbus::Connection>) -> Option<bool> {
    use ashpd::zbus::{Connection, zvariant::OwnedValue};

    if connection.is_none() {
        *connection = Some(Connection::system().await.ok()?);
    }
    let reply = connection
        .as_ref()?
        .call_method(
            Some("org.freedesktop.login1"),
            "/org/freedesktop/login1",
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &("org.freedesktop.login1.Manager", "LidClosed"),
        )
        .await
        .ok()?;
    let value: OwnedValue = reply.body().deserialize().ok()?;
    bool::try_from(value).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    // `pactl list sources` from PipeWire 1.0 on a laptop with a USB webcam
    // and a Bluetooth headset (trimmed), as LC_ALL=C prints it.
    const SOURCES: &str = "Source #48
\tState: SUSPENDED
\tName: alsa_output.pci-0000_00_1f.3.analog-stereo.monitor
\tDescription: Monitor of Built-in Audio Analog Stereo
\tDriver: PipeWire
\tProperties:
\t\tdevice.description = \"Built-in Audio Analog Stereo\"
\t\tdevice.class = \"monitor\"
\t\talsa.card = \"0\"
\t\talsa.card_name = \"HDA Intel PCH\"
\t\tdevice.bus = \"pci\"
\t\tdevice.form_factor = \"internal\"
\tFormats:
\t\tpcm

Source #49
\tState: RUNNING
\tName: alsa_input.pci-0000_00_1f.3.analog-stereo
\tDescription: Built-in Audio Analog Stereo
\tDriver: PipeWire
\tProperties:
\t\talsa.card = \"0\"
\t\talsa.card_name = \"HDA Intel PCH\"
\t\tdevice.api = \"alsa\"
\t\tdevice.bus = \"pci\"
\t\tdevice.form_factor = \"internal\"
\t\tdevice.description = \"Built-in \\\"Audio\\\" Analog Stereo\"
\tPorts:
\t\tanalog-input-internal-mic: Internal Microphone (type: Mic, priority: 8900, availability unknown)
\t\tanalog-input-mic: Microphone (type: Mic, priority: 8700, not available)
\tActive Port: analog-input-internal-mic
\tFormats:
\t\tpcm

Source #61
\tState: SUSPENDED
\tName: alsa_input.usb-046d_HD_Pro_Webcam_C920-02.analog-stereo
\tDescription: HD Pro Webcam C920 Analog Stereo
\tProperties:
\t\talsa.card = \"2\"
\t\talsa.card_name = \"HD Pro Webcam C920\"
\t\tdevice.api = \"alsa\"
\t\tdevice.bus = \"usb\"
\t\tdevice.form_factor = \"webcam\"
\tActive Port: analog-input-mic

Source #77
\tState: SUSPENDED
\tName: bluez_input.40_72_18_A1_B2_C3.0
\tDescription: WH-1000XM4
\tProperties:
\t\tapi.bluez5.address = \"40:72:18:A1:B2:C3\"
\t\tdevice.api = \"bluez5\"
\t\tdevice.bus = \"bluetooth\"
\t\tdevice.form_factor = \"headset\"

Source #80
\tState: SUSPENDED
\tName: effect_input.rnnoise
\tDescription: Noise Canceling source
\tProperties:
\t\tmedia.class = \"Audio/Source\"
";

    const SINKS: &str = "Sink #47
\tState: SUSPENDED
\tName: alsa_output.pci-0000_00_1f.3.analog-stereo
\tProperties:
\t\talsa.card = \"0\"
\t\talsa.card_name = \"HDA Intel PCH\"
\t\tdevice.bus = \"pci\"
\t\tdevice.form_factor = \"internal\"

Sink #62
\tState: SUSPENDED
\tName: alsa_output.usb-046d_HD_Pro_Webcam_C920-02.analog-stereo
\tProperties:
\t\talsa.card = \"2\"
\t\talsa.card_name = \"HD Pro Webcam C920\"
\t\tdevice.bus = \"usb\"
";

    fn server(default_source: &str, default_sink: &str) -> Server {
        Server {
            sources: parse_list(SOURCES),
            default_source: Some(default_source.to_string()),
            sinks: parse_list(SINKS),
            default_sink: Some(default_sink.to_string()),
        }
    }

    #[test]
    fn pactl_lists_parse_into_names_ports_and_properties() {
        let sources = parse_list(SOURCES);
        assert_eq!(sources.len(), 5);
        let built_in = &sources[1];
        assert_eq!(built_in.name, "alsa_input.pci-0000_00_1f.3.analog-stereo");
        assert_eq!(
            built_in.active_port.as_deref(),
            Some("analog-input-internal-mic")
        );
        assert_eq!(built_in.prop("device.bus"), Some("pci"));
        assert_eq!(
            built_in.prop("device.description"),
            Some("Built-in \"Audio\" Analog Stereo")
        );
        // Port lines are not properties.
        assert_eq!(built_in.prop("analog-input-mic: Microphone (type"), None);
        assert_eq!(parse_list(SINKS).len(), 2);
        assert!(parse_list("").is_empty());
    }

    #[test]
    fn each_source_gets_the_kind_its_device_has() {
        let kinds: Vec<_> = parse_list(SOURCES)
            .iter()
            .map(|source| (source.name.clone(), source.kind()))
            .collect();
        assert_eq!(
            kinds,
            [
                (
                    "alsa_output.pci-0000_00_1f.3.analog-stereo.monitor".to_string(),
                    InputKind::Other
                ),
                (
                    "alsa_input.pci-0000_00_1f.3.analog-stereo".to_string(),
                    InputKind::BuiltIn
                ),
                (
                    "alsa_input.usb-046d_HD_Pro_Webcam_C920-02.analog-stereo".to_string(),
                    InputKind::Wired
                ),
                (
                    "bluez_input.40_72_18_A1_B2_C3.0".to_string(),
                    InputKind::Bluetooth
                ),
                ("effect_input.rnnoise".to_string(), InputKind::Other),
            ]
        );
    }

    #[test]
    fn an_internal_microphone_port_without_a_form_factor_is_built_in() {
        // AMD laptops: the card sits behind a PCI bridge, so udev gives it
        // no form factor, but the active port is the internal microphone.
        let mut amd = Source {
            name: "alsa_input.pci-0000_04_00.6.analog-stereo".into(),
            active_port: Some("analog-input-internal-mic".into()),
            props: HashMap::from([("device.bus".into(), "pci".into())]),
        };
        assert_eq!(amd.kind(), InputKind::BuiltIn);
        amd.active_port = Some("analog-input-mic".into());
        assert_eq!(amd.kind(), InputKind::Other);
    }

    #[test]
    fn a_microphone_in_the_computers_own_jack_is_wired_not_built_in() {
        let mut laptop = parse_list(SOURCES).swap_remove(1);
        assert_eq!(laptop.kind(), InputKind::BuiltIn);
        for (port, kind) in [
            ("analog-input-headset-mic", InputKind::Wired),
            ("analog-input-headphone-mic", InputKind::Wired),
            ("analog-input-mic", InputKind::Wired),
            ("analog-input-front-mic", InputKind::Wired),
            ("[In] Headset", InputKind::Wired),
            ("analog-input-internal-mic", InputKind::BuiltIn),
            ("[In] Mic1", InputKind::BuiltIn),
        ] {
            laptop.active_port = Some(port.into());
            assert_eq!(laptop.kind(), kind, "{port}");
        }
    }

    #[test]
    fn a_command_that_hangs_is_stopped_at_the_deadline() {
        let started = std::time::Instant::now();
        let mut slow = Command::new("sleep");
        slow.arg("5");
        assert_eq!(run_within(slow, Duration::from_millis(200)), None);
        assert!(started.elapsed() < Duration::from_secs(2));

        let mut quick = Command::new("echo");
        quick.arg("hi");
        assert_eq!(
            run_within(quick, Duration::from_secs(5)).as_deref(),
            Some("hi\n")
        );
        assert_eq!(
            run_within(Command::new("false"), Duration::from_secs(5)),
            None
        );
    }

    #[test]
    fn the_servers_names_take_the_default_sources_kind_and_cards_their_own() {
        let laptop = server(
            "alsa_input.pci-0000_00_1f.3.analog-stereo",
            "alsa_output.pci-0000_00_1f.3.analog-stereo",
        );
        for name in SERVER_INPUTS {
            assert_eq!(kind_in(name, &laptop), InputKind::BuiltIn, "{name}");
        }
        assert_eq!(kind_in("HD Pro Webcam C920", &laptop), InputKind::Wired);
        assert_eq!(kind_in("HDA Intel PCH", &laptop), InputKind::BuiltIn);
        assert_eq!(kind_in("jack", &laptop), InputKind::Other);
        assert_eq!(kind_in("Loopback", &laptop), InputKind::Other);

        let headset = server(
            "bluez_input.40_72_18_A1_B2_C3.0",
            "alsa_output.pci-0000_00_1f.3.analog-stereo",
        );
        assert_eq!(kind_in("default", &headset), InputKind::Bluetooth);

        let mut no_default = laptop;
        no_default.default_source = None;
        assert_eq!(kind_in("default", &no_default), InputKind::Other);
    }

    #[test]
    fn without_a_sound_server_every_input_is_other_as_before() {
        for name in ["default", "pulse", "HDA Intel PCH"] {
            assert_eq!(of_in(name, None), Some(InputKind::Other), "{name}");
        }
        let (inputs, paired) = survey_from(vec!["default".into()], None);
        assert_eq!(inputs, [("default".to_string(), InputKind::Other)]);
        assert!(paired.is_empty());
    }

    #[test]
    fn inputs_on_the_default_outputs_device_are_paired_with_it() {
        let names = ["default", "HD Pro Webcam C920", "HDA Intel PCH"]
            .map(String::from)
            .to_vec();
        let (inputs, paired) = survey_in(
            names.clone(),
            &server(
                "alsa_input.pci-0000_00_1f.3.analog-stereo",
                "alsa_output.usb-046d_HD_Pro_Webcam_C920-02.analog-stereo",
            ),
        );
        assert_eq!(
            inputs,
            [
                ("default".to_string(), InputKind::BuiltIn),
                ("HD Pro Webcam C920".to_string(), InputKind::Wired),
                ("HDA Intel PCH".to_string(), InputKind::BuiltIn),
            ]
        );
        assert_eq!(paired, ["HD Pro Webcam C920"]);

        let mut no_sink = server("alsa_input.pci-0000_00_1f.3.analog-stereo", "gone");
        assert!(survey_in(names.clone(), &no_sink).1.is_empty());
        no_sink.default_sink = None;
        assert!(survey_in(names, &no_sink).1.is_empty());
    }

    #[test]
    fn a_closed_lid_moves_a_linux_note_off_the_built_in_microphone_only() {
        use super::super::{LidClosedMove, LidPrefs, lid_closed_move};

        let names = ["default", "pipewire", "HD Pro Webcam C920", "HDA Intel PCH"]
            .map(String::from)
            .to_vec();
        let laptop = server(
            "alsa_input.pci-0000_00_1f.3.analog-stereo",
            "alsa_output.pci-0000_00_1f.3.analog-stereo",
        );
        let (inputs, output_paired) = survey_in(names.clone(), &laptop);
        let prefs = LidPrefs {
            heard: Vec::new(),
            output_paired,
        };
        assert!(inputs[0].1.zeros_mean_cut());
        assert_eq!(
            lid_closed_move(inputs[0].clone(), &inputs, &prefs),
            LidClosedMove::MoveTo("HD Pro Webcam C920".into())
        );

        // On the headset, a closed lid changes nothing.
        let headset = server(
            "bluez_input.40_72_18_A1_B2_C3.0",
            "alsa_output.pci-0000_00_1f.3.analog-stereo",
        );
        let (inputs, _) = survey_in(names, &headset);
        assert!(!inputs[0].1.zeros_mean_cut());
        assert_eq!(
            lid_closed_move(inputs[0].clone(), &inputs, &prefs),
            LidClosedMove::Stay
        );
    }

    #[test]
    fn the_lid_reads_without_failing_or_hanging() {
        // CI has no lid and may have no logind: whatever it answers, it
        // answers within the wait.
        let started = std::time::Instant::now();
        let _ = lid();
        let _ = lid();
        assert!(started.elapsed() < LID_WAIT * 2 + Duration::from_millis(100));
    }
}
