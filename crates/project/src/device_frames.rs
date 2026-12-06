use serde::{Deserialize, Serialize};
use specta::Type;

#[derive(Type, Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct DeviceFrameConfiguration {
    /// Catalog id of the device drawn around the recording; unknown ids fall
    /// back to a generic frame of the same shape.
    pub model: String,
    /// Finish id within the model; unknown ids use the model's first finish.
    pub finish: String,
}

impl DeviceFrameConfiguration {
    pub fn spec(&self) -> &'static DeviceSpec {
        device_spec(&self.model).unwrap_or(&GENERIC_PHONE)
    }

    pub fn resolved_finish(&self) -> &'static DeviceFinish {
        let spec = self.spec();
        spec.finishes
            .iter()
            .find(|finish| finish.id == self.finish)
            .unwrap_or(&spec.finishes[0])
    }
}

pub const RECORDED_DEVICE_FILE_NAME: &str = "device.json";

/// The phone or tablet a device recording captured, saved next to the
/// recording's media so the editor can draw the matching frame.
#[derive(Type, Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct RecordedDevice {
    /// "ios" or "android".
    pub platform: String,
    pub name: String,
    pub manufacturer: Option<String>,
    pub model: Option<String>,
    /// Apple's model identifier (e.g. "iPhone17,1") or Android's
    /// `ro.product.device`.
    pub product_type: Option<String>,
    pub screen_size: Option<(u32, u32)>,
    pub tablet: bool,
}

impl RecordedDevice {
    pub fn path(project_path: &std::path::Path) -> std::path::PathBuf {
        project_path.join("content").join(RECORDED_DEVICE_FILE_NAME)
    }

    pub fn load(project_path: &std::path::Path) -> Option<Self> {
        let bytes = std::fs::read(Self::path(project_path)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    pub fn save(&self, project_path: &std::path::Path) -> std::io::Result<()> {
        let path = Self::path(project_path);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, serde_json::to_vec_pretty(self)?)
    }

    /// The catalog frame for this device: its exact model when known, then
    /// the newest model with the same panel, then a generic frame.
    pub fn frame_spec(&self, recorded_px: Option<(u32, u32)>) -> &'static DeviceSpec {
        if self.platform == "ios" {
            if let Some(spec) = self
                .product_type
                .as_deref()
                .and_then(device_for_product_type)
            {
                return spec;
            }
            let family = if self.tablet
                || self
                    .product_type
                    .as_deref()
                    .is_some_and(|t| t.starts_with("iPad"))
            {
                DeviceFamily::Ipad
            } else {
                DeviceFamily::Iphone
            };
            if let Some(spec) = self
                .screen_size
                .or(recorded_px)
                .and_then(|px| device_for_screen(family, px))
            {
                return spec;
            }
            return device_spec(match family {
                DeviceFamily::Ipad => "ipad-pro-11-m4",
                _ => "iphone-17-pro",
            })
            .unwrap_or(&GENERIC_PHONE);
        }
        device_for_android(
            self.product_type.as_deref(),
            self.model.as_deref(),
            self.tablet,
        )
    }

    pub fn frame_configuration(&self, recorded_px: Option<(u32, u32)>) -> DeviceFrameConfiguration {
        let spec = self.frame_spec(recorded_px);
        DeviceFrameConfiguration {
            model: spec.id.to_string(),
            finish: spec.finishes[0].id.to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceFamily {
    Iphone,
    Ipad,
    AndroidPhone,
    AndroidTablet,
}

impl DeviceFamily {
    pub fn is_tablet(self) -> bool {
        matches!(self, Self::Ipad | Self::AndroidTablet)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DeviceCutout {
    None,
    DynamicIsland { width: f64, height: f64, top: f64 },
    Notch { width: f64, height: f64 },
    PunchHole { diameter: f64, top: f64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceEdge {
    Left,
    Right,
    Top,
}

/// A hardware button, as fractions of the body's length along its edge in
/// portrait (top edge: measured from the left).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeviceButton {
    pub edge: DeviceEdge,
    pub start: f64,
    pub end: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceMaterial {
    Titanium,
    Aluminium,
    Steel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceFinish {
    pub id: &'static str,
    pub name: &'static str,
    pub color: [u8; 3],
}

/// Physical layout of a device's front, in the device's own screen units
/// (points on Apple devices, dp on Android). Only ratios matter: the renderer
/// scales everything by the recording's on-screen height.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeviceSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub family: DeviceFamily,
    pub screen: (f64, f64),
    pub screen_radius: f64,
    pub bezel: f64,
    pub band: f64,
    pub chin: f64,
    pub home_button: bool,
    pub cutout: DeviceCutout,
    pub buttons: &'static [DeviceButton],
    pub material: DeviceMaterial,
    pub finishes: &'static [DeviceFinish],
    pub product_types: &'static [&'static str],
    pub native_px: (u32, u32),
}

impl DeviceSpec {
    pub fn body_radius(&self) -> f64 {
        if self.home_button {
            (self.bezel + self.band) * 2.6
        } else {
            self.screen_radius + self.bezel + self.band
        }
    }

    pub fn screen_aspect(&self) -> f64 {
        self.screen.0 / self.screen.1
    }
}

const fn button(edge: DeviceEdge, start: f64, end: f64) -> DeviceButton {
    DeviceButton { edge, start, end }
}

const fn finish(id: &'static str, name: &'static str, color: [u8; 3]) -> DeviceFinish {
    DeviceFinish { id, name, color }
}

use DeviceEdge::{Left, Right, Top};

const IPHONE_CAMERA_CONTROL: &[DeviceButton] = &[
    button(Left, 0.168, 0.222),
    button(Left, 0.285, 0.360),
    button(Left, 0.392, 0.467),
    button(Right, 0.285, 0.410),
    button(Right, 0.618, 0.712),
];
const IPHONE_ACTION: &[DeviceButton] = &[
    button(Left, 0.168, 0.222),
    button(Left, 0.285, 0.360),
    button(Left, 0.392, 0.467),
    button(Right, 0.285, 0.410),
];
const IPHONE_SWITCH: &[DeviceButton] = &[
    button(Left, 0.160, 0.196),
    button(Left, 0.262, 0.335),
    button(Left, 0.365, 0.438),
    button(Right, 0.262, 0.400),
];
const IPHONE_SE: &[DeviceButton] = &[
    button(Left, 0.135, 0.165),
    button(Left, 0.225, 0.290),
    button(Left, 0.315, 0.380),
    button(Right, 0.225, 0.320),
];
const IPAD_MODERN: &[DeviceButton] = &[
    button(Top, 0.80, 0.90),
    button(Right, 0.055, 0.115),
    button(Right, 0.125, 0.185),
];
const IPAD_MINI: &[DeviceButton] = &[
    button(Top, 0.78, 0.90),
    button(Top, 0.10, 0.18),
    button(Top, 0.19, 0.27),
];
const PIXEL_BUTTONS: &[DeviceButton] = &[button(Right, 0.235, 0.300), button(Right, 0.335, 0.470)];
const GALAXY_BUTTONS: &[DeviceButton] = &[button(Right, 0.215, 0.335), button(Right, 0.360, 0.420)];
const GENERIC_PHONE_BUTTONS: &[DeviceButton] =
    &[button(Right, 0.230, 0.350), button(Right, 0.380, 0.440)];
const GENERIC_TABLET_BUTTONS: &[DeviceButton] =
    &[button(Top, 0.10, 0.16), button(Right, 0.06, 0.14)];

const IPHONE_17_PRO_FINISHES: &[DeviceFinish] = &[
    finish("silver", "Silver", [0xDA, 0xDA, 0xD7]),
    finish("cosmic-orange", "Cosmic Orange", [0xD9, 0x6A, 0x2C]),
    finish("deep-blue", "Deep Blue", [0x2E, 0x39, 0x4D]),
];
const IPHONE_AIR_FINISHES: &[DeviceFinish] = &[
    finish("space-black", "Space Black", [0x2C, 0x2C, 0x2E]),
    finish("cloud-white", "Cloud White", [0xEE, 0xED, 0xE9]),
    finish("light-gold", "Light Gold", [0xE6, 0xD6, 0xB9]),
    finish("sky-blue", "Sky Blue", [0xC4, 0xD5, 0xE4]),
];
const IPHONE_17_FINISHES: &[DeviceFinish] = &[
    finish("black", "Black", [0x2F, 0x2F, 0x31]),
    finish("white", "White", [0xF1, 0xF1, 0xEF]),
    finish("mist-blue", "Mist Blue", [0xA5, 0xB5, 0xC7]),
    finish("sage", "Sage", [0xA6, 0xB1, 0x98]),
    finish("lavender", "Lavender", [0xC8, 0xBD, 0xDA]),
];
const TITANIUM_16_FINISHES: &[DeviceFinish] = &[
    finish("black-titanium", "Black Titanium", [0x3B, 0x3A, 0x38]),
    finish("white-titanium", "White Titanium", [0xE2, 0xDF, 0xD9]),
    finish("natural-titanium", "Natural Titanium", [0xBA, 0xB4, 0xA9]),
    finish("desert-titanium", "Desert Titanium", [0xC5, 0xAB, 0x8F]),
];
const IPHONE_16_FINISHES: &[DeviceFinish] = &[
    finish("black", "Black", [0x3A, 0x3A, 0x3C]),
    finish("white", "White", [0xEF, 0xEF, 0xED]),
    finish("pink", "Pink", [0xEF, 0xC2, 0xCE]),
    finish("teal", "Teal", [0x9A, 0xC6, 0xC1]),
    finish("ultramarine", "Ultramarine", [0x6C, 0x7A, 0xD6]),
];
const IPHONE_16E_FINISHES: &[DeviceFinish] = &[
    finish("black", "Black", [0x2E, 0x2E, 0x30]),
    finish("white", "White", [0xEC, 0xEC, 0xEA]),
];
const TITANIUM_15_FINISHES: &[DeviceFinish] = &[
    finish("black-titanium", "Black Titanium", [0x3E, 0x3E, 0x3F]),
    finish("white-titanium", "White Titanium", [0xE4, 0xE2, 0xDE]),
    finish("blue-titanium", "Blue Titanium", [0x3F, 0x46, 0x53]),
    finish("natural-titanium", "Natural Titanium", [0xBC, 0xB7, 0xAD]),
];
const IPHONE_15_FINISHES: &[DeviceFinish] = &[
    finish("black", "Black", [0x3C, 0x3E, 0x41]),
    finish("blue", "Blue", [0xCA, 0xD5, 0xDD]),
    finish("green", "Green", [0xCE, 0xD8, 0xC7]),
    finish("yellow", "Yellow", [0xEE, 0xE4, 0xC2]),
    finish("pink", "Pink", [0xEA, 0xD2, 0xD5]),
];
const STEEL_14_PRO_FINISHES: &[DeviceFinish] = &[
    finish("space-black", "Space Black", [0x3A, 0x39, 0x3E]),
    finish("silver", "Silver", [0xE3, 0xE3, 0xE1]),
    finish("gold", "Gold", [0xEF, 0xE2, 0xC6]),
    finish("deep-purple", "Deep Purple", [0x5B, 0x51, 0x65]),
];
const IPHONE_14_FINISHES: &[DeviceFinish] = &[
    finish("midnight", "Midnight", [0x2E, 0x30, 0x35]),
    finish("starlight", "Starlight", [0xEC, 0xE6, 0xDC]),
    finish("blue", "Blue", [0xA5, 0xBE, 0xD5]),
    finish("purple", "Purple", [0xD6, 0xCE, 0xDF]),
    finish("red", "Red", [0xB7, 0x22, 0x2E]),
];
const STEEL_13_PRO_FINISHES: &[DeviceFinish] = &[
    finish("graphite", "Graphite", [0x54, 0x52, 0x4F]),
    finish("silver", "Silver", [0xE2, 0xE3, 0xE4]),
    finish("gold", "Gold", [0xF1, 0xE1, 0xC6]),
    finish("sierra-blue", "Sierra Blue", [0xA5, 0xBD, 0xD3]),
    finish("alpine-green", "Alpine Green", [0x56, 0x67, 0x55]),
];
const IPHONE_13_FINISHES: &[DeviceFinish] = &[
    finish("midnight", "Midnight", [0x2E, 0x30, 0x35]),
    finish("starlight", "Starlight", [0xEC, 0xE6, 0xDC]),
    finish("blue", "Blue", [0x2F, 0x4A, 0x63]),
    finish("pink", "Pink", [0xF6, 0xDB, 0xD5]),
    finish("green", "Green", [0x3F, 0x52, 0x49]),
    finish("red", "Red", [0xB7, 0x22, 0x2E]),
];
const STEEL_12_PRO_FINISHES: &[DeviceFinish] = &[
    finish("graphite", "Graphite", [0x54, 0x52, 0x4F]),
    finish("silver", "Silver", [0xE2, 0xE3, 0xE4]),
    finish("gold", "Gold", [0xF1, 0xE1, 0xC6]),
    finish("pacific-blue", "Pacific Blue", [0x2E, 0x4A, 0x5C]),
];
const IPHONE_12_FINISHES: &[DeviceFinish] = &[
    finish("black", "Black", [0x2B, 0x2C, 0x2F]),
    finish("white", "White", [0xEE, 0xEE, 0xEC]),
    finish("blue", "Blue", [0x23, 0x3E, 0x5C]),
    finish("green", "Green", [0xD7, 0xE8, 0xDB]),
    finish("purple", "Purple", [0xD8, 0xD1, 0xE4]),
    finish("red", "Red", [0xB7, 0x22, 0x2E]),
];
const STEEL_11_PRO_FINISHES: &[DeviceFinish] = &[
    finish("space-gray", "Space Gray", [0x53, 0x51, 0x50]),
    finish("silver", "Silver", [0xE2, 0xE3, 0xE4]),
    finish("gold", "Gold", [0xF1, 0xE1, 0xC6]),
    finish("midnight-green", "Midnight Green", [0x4E, 0x58, 0x51]),
];
const IPHONE_11_FINISHES: &[DeviceFinish] = &[
    finish("black", "Black", [0x2B, 0x2C, 0x2F]),
    finish("white", "White", [0xEE, 0xEE, 0xEC]),
    finish("green", "Green", [0xAD, 0xE0, 0xCC]),
    finish("yellow", "Yellow", [0xF2, 0xE4, 0x9B]),
    finish("purple", "Purple", [0xD0, 0xCC, 0xD9]),
    finish("red", "Red", [0xB7, 0x22, 0x2E]),
];
const IPHONE_SE_FINISHES: &[DeviceFinish] = &[
    finish("midnight", "Midnight", [0x2E, 0x30, 0x35]),
    finish("starlight", "Starlight", [0xEC, 0xE6, 0xDC]),
    finish("red", "Red", [0xB7, 0x22, 0x2E]),
];
const IPAD_PRO_FINISHES: &[DeviceFinish] = &[
    finish("space-black", "Space Black", [0x3A, 0x3B, 0x3D]),
    finish("silver", "Silver", [0xDA, 0xDB, 0xDD]),
];
const IPAD_AIR_FINISHES: &[DeviceFinish] = &[
    finish("space-gray", "Space Gray", [0x5A, 0x5B, 0x5E]),
    finish("blue", "Blue", [0x9E, 0xB2, 0xC7]),
    finish("purple", "Purple", [0xC8, 0xBD, 0xD8]),
    finish("starlight", "Starlight", [0xE8, 0xE2, 0xD8]),
];
const IPAD_FINISHES: &[DeviceFinish] = &[
    finish("silver", "Silver", [0xDA, 0xDB, 0xDD]),
    finish("blue", "Blue", [0x9C, 0xB9, 0xD3]),
    finish("pink", "Pink", [0xE9, 0xC0, 0xC7]),
    finish("yellow", "Yellow", [0xEE, 0xD9, 0x8C]),
];
const PIXEL_10_PRO_FINISHES: &[DeviceFinish] = &[
    finish("obsidian", "Obsidian", [0x2E, 0x30, 0x32]),
    finish("porcelain", "Porcelain", [0xED, 0xE8, 0xE1]),
    finish("moonstone", "Moonstone", [0x7C, 0x86, 0x93]),
    finish("jade", "Jade", [0xC7, 0xDB, 0xCA]),
];
const PIXEL_9_PRO_FINISHES: &[DeviceFinish] = &[
    finish("obsidian", "Obsidian", [0x2E, 0x30, 0x32]),
    finish("porcelain", "Porcelain", [0xED, 0xE8, 0xE1]),
    finish("hazel", "Hazel", [0xA7, 0xAC, 0xA1]),
    finish("rose-quartz", "Rose Quartz", [0xEA, 0xCE, 0xC5]),
];
const PIXEL_FINISHES: &[DeviceFinish] = &[
    finish("obsidian", "Obsidian", [0x2E, 0x30, 0x32]),
    finish("porcelain", "Porcelain", [0xED, 0xE8, 0xE1]),
    finish("wintergreen", "Wintergreen", [0xCE, 0xE2, 0xD2]),
    finish("peony", "Peony", [0xEF, 0xBE, 0xD3]),
];
const GALAXY_ULTRA_FINISHES: &[DeviceFinish] = &[
    finish("titanium-black", "Titanium Black", [0x36, 0x38, 0x3B]),
    finish(
        "titanium-silverblue",
        "Titanium Silverblue",
        [0x9E, 0xA8, 0xB4],
    ),
    finish(
        "titanium-whitesilver",
        "Titanium Whitesilver",
        [0xE3, 0xE3, 0xE1],
    ),
    finish("titanium-gray", "Titanium Gray", [0x8B, 0x8A, 0x86]),
];
const GALAXY_FINISHES: &[DeviceFinish] = &[
    finish("navy", "Navy", [0x2E, 0x3A, 0x55]),
    finish("icyblue", "Icyblue", [0xC8, 0xD5, 0xE2]),
    finish("mint", "Mint", [0xCE, 0xE2, 0xD9]),
    finish("silver-shadow", "Silver Shadow", [0xBE, 0xC0, 0xC3]),
];
const GENERIC_FINISHES: &[DeviceFinish] = &[
    finish("black", "Black", [0x2E, 0x2F, 0x31]),
    finish("silver", "Silver", [0xD8, 0xD9, 0xDB]),
    finish("white", "White", [0xEE, 0xEE, 0xEC]),
];

const ISLAND_16_PRO: DeviceCutout = DeviceCutout::DynamicIsland {
    width: 124.0,
    height: 36.7,
    top: 13.0,
};
const ISLAND: DeviceCutout = DeviceCutout::DynamicIsland {
    width: 125.0,
    height: 37.0,
    top: 11.3,
};
const NOTCH_13: DeviceCutout = DeviceCutout::Notch {
    width: 161.0,
    height: 33.0,
};
const NOTCH_12: DeviceCutout = DeviceCutout::Notch {
    width: 209.0,
    height: 31.0,
};

const IPHONE_BASE: DeviceSpec = DeviceSpec {
    id: "",
    name: "",
    family: DeviceFamily::Iphone,
    screen: (393.0, 852.0),
    screen_radius: 55.0,
    bezel: 10.0,
    band: 8.0,
    chin: 0.0,
    home_button: false,
    cutout: DeviceCutout::None,
    buttons: &[],
    material: DeviceMaterial::Aluminium,
    finishes: GENERIC_FINISHES,
    product_types: &[],
    native_px: (1179, 2556),
};

const TABLET_BASE: DeviceSpec = DeviceSpec {
    family: DeviceFamily::Ipad,
    ..IPHONE_BASE
};

const ANDROID_BASE: DeviceSpec = DeviceSpec {
    family: DeviceFamily::AndroidPhone,
    ..IPHONE_BASE
};

use DeviceMaterial::{Aluminium, Steel, Titanium};

pub const GENERIC_PHONE: DeviceSpec = DeviceSpec {
    id: "android-phone",
    name: "Android phone",
    screen: (412.0, 915.0),
    screen_radius: 40.0,
    bezel: 9.0,
    cutout: DeviceCutout::PunchHole {
        diameter: 12.0,
        top: 12.0,
    },
    band: 6.5,
    buttons: GENERIC_PHONE_BUTTONS,
    material: Aluminium,
    finishes: GENERIC_FINISHES,
    product_types: &[],
    native_px: (1080, 2400),
    ..ANDROID_BASE
};

pub const GENERIC_TABLET: DeviceSpec = DeviceSpec {
    id: "android-tablet",
    name: "Android tablet",
    family: DeviceFamily::AndroidTablet,
    screen: (800.0, 1280.0),
    screen_radius: 22.0,
    bezel: 30.0,
    band: 5.0,
    buttons: GENERIC_TABLET_BUTTONS,
    material: Aluminium,
    finishes: GENERIC_FINISHES,
    product_types: &[],
    native_px: (1600, 2560),
    ..TABLET_BASE
};

pub static DEVICE_SPECS: &[DeviceSpec] = &[
    DeviceSpec {
        id: "iphone-17-pro-max",
        name: "iPhone 17 Pro Max",
        screen: (440.0, 956.0),
        screen_radius: 62.0,
        bezel: 6.8,
        band: 7.2,
        cutout: ISLAND_16_PRO,
        buttons: IPHONE_CAMERA_CONTROL,
        material: Aluminium,
        finishes: IPHONE_17_PRO_FINISHES,
        product_types: &["iPhone18,2"],
        native_px: (1320, 2868),
        ..IPHONE_BASE
    },
    DeviceSpec {
        id: "iphone-17-pro",
        name: "iPhone 17 Pro",
        screen: (402.0, 874.0),
        screen_radius: 62.0,
        bezel: 6.8,
        band: 7.2,
        cutout: ISLAND_16_PRO,
        buttons: IPHONE_CAMERA_CONTROL,
        material: Aluminium,
        finishes: IPHONE_17_PRO_FINISHES,
        product_types: &["iPhone18,1"],
        native_px: (1206, 2622),
        ..IPHONE_BASE
    },
    DeviceSpec {
        id: "iphone-air",
        name: "iPhone Air",
        screen: (420.0, 912.0),
        screen_radius: 62.0,
        bezel: 7.0,
        band: 6.2,
        cutout: ISLAND_16_PRO,
        buttons: IPHONE_CAMERA_CONTROL,
        material: Titanium,
        finishes: IPHONE_AIR_FINISHES,
        product_types: &["iPhone18,4"],
        native_px: (1260, 2736),
        ..IPHONE_BASE
    },
    DeviceSpec {
        id: "iphone-17",
        name: "iPhone 17",
        screen: (402.0, 874.0),
        screen_radius: 62.0,
        bezel: 7.6,
        band: 7.6,
        cutout: ISLAND_16_PRO,
        buttons: IPHONE_CAMERA_CONTROL,
        material: Aluminium,
        finishes: IPHONE_17_FINISHES,
        product_types: &["iPhone18,3"],
        native_px: (1206, 2622),
        ..IPHONE_BASE
    },
    DeviceSpec {
        id: "iphone-16-pro-max",
        name: "iPhone 16 Pro Max",
        screen: (440.0, 956.0),
        screen_radius: 62.0,
        bezel: 6.8,
        band: 7.6,
        cutout: ISLAND_16_PRO,
        buttons: IPHONE_CAMERA_CONTROL,
        material: Titanium,
        finishes: TITANIUM_16_FINISHES,
        product_types: &["iPhone17,2"],
        native_px: (1320, 2868),
        ..IPHONE_BASE
    },
    DeviceSpec {
        id: "iphone-16-pro",
        name: "iPhone 16 Pro",
        screen: (402.0, 874.0),
        screen_radius: 62.0,
        bezel: 6.8,
        band: 7.6,
        cutout: ISLAND_16_PRO,
        buttons: IPHONE_CAMERA_CONTROL,
        material: Titanium,
        finishes: TITANIUM_16_FINISHES,
        product_types: &["iPhone17,1"],
        native_px: (1206, 2622),
        ..IPHONE_BASE
    },
    DeviceSpec {
        id: "iphone-16-plus",
        name: "iPhone 16 Plus",
        screen: (430.0, 932.0),
        screen_radius: 55.0,
        bezel: 10.0,
        band: 8.4,
        cutout: ISLAND,
        buttons: IPHONE_CAMERA_CONTROL,
        material: Aluminium,
        finishes: IPHONE_16_FINISHES,
        product_types: &["iPhone17,4"],
        native_px: (1290, 2796),
        ..IPHONE_BASE
    },
    DeviceSpec {
        id: "iphone-16",
        name: "iPhone 16",
        screen: (393.0, 852.0),
        screen_radius: 55.0,
        bezel: 10.0,
        band: 8.4,
        cutout: ISLAND,
        buttons: IPHONE_CAMERA_CONTROL,
        material: Aluminium,
        finishes: IPHONE_16_FINISHES,
        product_types: &["iPhone17,3"],
        native_px: (1179, 2556),
        ..IPHONE_BASE
    },
    DeviceSpec {
        id: "iphone-16e",
        name: "iPhone 16e",
        screen: (390.0, 844.0),
        screen_radius: 47.33,
        bezel: 11.0,
        band: 8.4,
        cutout: NOTCH_13,
        buttons: IPHONE_ACTION,
        material: Aluminium,
        finishes: IPHONE_16E_FINISHES,
        product_types: &["iPhone17,5"],
        native_px: (1170, 2532),
        ..IPHONE_BASE
    },
    DeviceSpec {
        id: "iphone-15-pro-max",
        name: "iPhone 15 Pro Max",
        screen: (430.0, 932.0),
        screen_radius: 55.0,
        bezel: 8.4,
        band: 7.8,
        cutout: ISLAND,
        buttons: IPHONE_ACTION,
        material: Titanium,
        finishes: TITANIUM_15_FINISHES,
        product_types: &["iPhone16,2"],
        native_px: (1290, 2796),
        ..IPHONE_BASE
    },
    DeviceSpec {
        id: "iphone-15-pro",
        name: "iPhone 15 Pro",
        screen: (393.0, 852.0),
        screen_radius: 55.0,
        bezel: 8.4,
        band: 7.8,
        cutout: ISLAND,
        buttons: IPHONE_ACTION,
        material: Titanium,
        finishes: TITANIUM_15_FINISHES,
        product_types: &["iPhone16,1"],
        native_px: (1179, 2556),
        ..IPHONE_BASE
    },
    DeviceSpec {
        id: "iphone-15-plus",
        name: "iPhone 15 Plus",
        screen: (430.0, 932.0),
        screen_radius: 55.0,
        bezel: 10.0,
        band: 8.4,
        cutout: ISLAND,
        buttons: IPHONE_SWITCH,
        material: Aluminium,
        finishes: IPHONE_15_FINISHES,
        product_types: &["iPhone15,5"],
        native_px: (1290, 2796),
        ..IPHONE_BASE
    },
    DeviceSpec {
        id: "iphone-15",
        name: "iPhone 15",
        screen: (393.0, 852.0),
        screen_radius: 55.0,
        bezel: 10.0,
        band: 8.4,
        cutout: ISLAND,
        buttons: IPHONE_SWITCH,
        material: Aluminium,
        finishes: IPHONE_15_FINISHES,
        product_types: &["iPhone15,4"],
        native_px: (1179, 2556),
        ..IPHONE_BASE
    },
    DeviceSpec {
        id: "iphone-14-pro-max",
        name: "iPhone 14 Pro Max",
        screen: (430.0, 932.0),
        screen_radius: 55.0,
        bezel: 9.2,
        band: 8.2,
        cutout: ISLAND,
        buttons: IPHONE_SWITCH,
        material: Steel,
        finishes: STEEL_14_PRO_FINISHES,
        product_types: &["iPhone15,3"],
        native_px: (1290, 2796),
        ..IPHONE_BASE
    },
    DeviceSpec {
        id: "iphone-14-pro",
        name: "iPhone 14 Pro",
        screen: (393.0, 852.0),
        screen_radius: 55.0,
        bezel: 9.2,
        band: 8.2,
        cutout: ISLAND,
        buttons: IPHONE_SWITCH,
        material: Steel,
        finishes: STEEL_14_PRO_FINISHES,
        product_types: &["iPhone15,2"],
        native_px: (1179, 2556),
        ..IPHONE_BASE
    },
    DeviceSpec {
        id: "iphone-14-plus",
        name: "iPhone 14 Plus",
        screen: (428.0, 926.0),
        screen_radius: 53.33,
        bezel: 11.0,
        band: 8.4,
        cutout: NOTCH_13,
        buttons: IPHONE_SWITCH,
        material: Aluminium,
        finishes: IPHONE_14_FINISHES,
        product_types: &["iPhone14,8"],
        native_px: (1284, 2778),
        ..IPHONE_BASE
    },
    DeviceSpec {
        id: "iphone-14",
        name: "iPhone 14",
        screen: (390.0, 844.0),
        screen_radius: 47.33,
        bezel: 11.0,
        band: 8.4,
        cutout: NOTCH_13,
        buttons: IPHONE_SWITCH,
        material: Aluminium,
        finishes: IPHONE_14_FINISHES,
        product_types: &["iPhone14,7"],
        native_px: (1170, 2532),
        ..IPHONE_BASE
    },
    DeviceSpec {
        id: "iphone-13-pro-max",
        name: "iPhone 13 Pro Max",
        screen: (428.0, 926.0),
        screen_radius: 53.33,
        bezel: 11.0,
        band: 8.4,
        cutout: NOTCH_13,
        buttons: IPHONE_SWITCH,
        material: Steel,
        finishes: STEEL_13_PRO_FINISHES,
        product_types: &["iPhone14,3"],
        native_px: (1284, 2778),
        ..IPHONE_BASE
    },
    DeviceSpec {
        id: "iphone-13-pro",
        name: "iPhone 13 Pro",
        screen: (390.0, 844.0),
        screen_radius: 47.33,
        bezel: 11.0,
        band: 8.4,
        cutout: NOTCH_13,
        buttons: IPHONE_SWITCH,
        material: Steel,
        finishes: STEEL_13_PRO_FINISHES,
        product_types: &["iPhone14,2"],
        native_px: (1170, 2532),
        ..IPHONE_BASE
    },
    DeviceSpec {
        id: "iphone-13",
        name: "iPhone 13",
        screen: (390.0, 844.0),
        screen_radius: 47.33,
        bezel: 11.0,
        band: 8.4,
        cutout: NOTCH_13,
        buttons: IPHONE_SWITCH,
        material: Aluminium,
        finishes: IPHONE_13_FINISHES,
        product_types: &["iPhone14,5"],
        native_px: (1170, 2532),
        ..IPHONE_BASE
    },
    DeviceSpec {
        id: "iphone-13-mini",
        name: "iPhone 13 mini",
        screen: (375.0, 812.0),
        screen_radius: 44.0,
        bezel: 11.0,
        band: 8.0,
        cutout: NOTCH_13,
        buttons: IPHONE_SWITCH,
        material: Aluminium,
        finishes: IPHONE_13_FINISHES,
        product_types: &["iPhone14,4"],
        native_px: (1080, 2340),
        ..IPHONE_BASE
    },
    DeviceSpec {
        id: "iphone-12-pro-max",
        name: "iPhone 12 Pro Max",
        screen: (428.0, 926.0),
        screen_radius: 53.33,
        bezel: 11.5,
        band: 8.4,
        cutout: NOTCH_12,
        buttons: IPHONE_SWITCH,
        material: Steel,
        finishes: STEEL_12_PRO_FINISHES,
        product_types: &["iPhone13,4"],
        native_px: (1284, 2778),
        ..IPHONE_BASE
    },
    DeviceSpec {
        id: "iphone-12-pro",
        name: "iPhone 12 Pro",
        screen: (390.0, 844.0),
        screen_radius: 47.33,
        bezel: 11.5,
        band: 8.4,
        cutout: NOTCH_12,
        buttons: IPHONE_SWITCH,
        material: Steel,
        finishes: STEEL_12_PRO_FINISHES,
        product_types: &["iPhone13,3"],
        native_px: (1170, 2532),
        ..IPHONE_BASE
    },
    DeviceSpec {
        id: "iphone-12",
        name: "iPhone 12",
        screen: (390.0, 844.0),
        screen_radius: 47.33,
        bezel: 11.5,
        band: 8.4,
        cutout: NOTCH_12,
        buttons: IPHONE_SWITCH,
        material: Aluminium,
        finishes: IPHONE_12_FINISHES,
        product_types: &["iPhone13,2"],
        native_px: (1170, 2532),
        ..IPHONE_BASE
    },
    DeviceSpec {
        id: "iphone-12-mini",
        name: "iPhone 12 mini",
        screen: (375.0, 812.0),
        screen_radius: 44.0,
        bezel: 11.5,
        band: 8.0,
        cutout: NOTCH_12,
        buttons: IPHONE_SWITCH,
        material: Aluminium,
        finishes: IPHONE_12_FINISHES,
        product_types: &["iPhone13,1"],
        native_px: (1080, 2340),
        ..IPHONE_BASE
    },
    DeviceSpec {
        id: "iphone-11-pro-max",
        name: "iPhone 11 Pro Max",
        screen: (414.0, 896.0),
        screen_radius: 39.0,
        bezel: 12.0,
        band: 8.4,
        cutout: NOTCH_12,
        buttons: IPHONE_SWITCH,
        material: Steel,
        finishes: STEEL_11_PRO_FINISHES,
        product_types: &["iPhone12,5"],
        native_px: (1242, 2688),
        ..IPHONE_BASE
    },
    DeviceSpec {
        id: "iphone-11-pro",
        name: "iPhone 11 Pro",
        screen: (375.0, 812.0),
        screen_radius: 39.0,
        bezel: 12.0,
        band: 8.4,
        cutout: NOTCH_12,
        buttons: IPHONE_SWITCH,
        material: Steel,
        finishes: STEEL_11_PRO_FINISHES,
        product_types: &["iPhone12,3"],
        native_px: (1125, 2436),
        ..IPHONE_BASE
    },
    DeviceSpec {
        id: "iphone-11",
        name: "iPhone 11",
        screen: (414.0, 896.0),
        screen_radius: 41.5,
        bezel: 16.0,
        band: 8.4,
        cutout: NOTCH_12,
        buttons: IPHONE_SWITCH,
        material: Aluminium,
        finishes: IPHONE_11_FINISHES,
        product_types: &["iPhone12,1"],
        native_px: (828, 1792),
        ..IPHONE_BASE
    },
    DeviceSpec {
        id: "iphone-se",
        name: "iPhone SE",
        family: DeviceFamily::Iphone,
        screen: (375.0, 667.0),
        screen_radius: 0.0,
        bezel: 15.0,
        band: 7.0,
        chin: 88.0,
        home_button: true,
        cutout: DeviceCutout::None,
        buttons: IPHONE_SE,
        material: Aluminium,
        finishes: IPHONE_SE_FINISHES,
        product_types: &["iPhone14,6", "iPhone12,8", "iPhone10,1", "iPhone10,4"],
        native_px: (750, 1334),
    },
    DeviceSpec {
        id: "ipad-pro-13-m4",
        name: "iPad Pro 13-inch",
        family: DeviceFamily::Ipad,
        screen: (1032.0, 1376.0),
        screen_radius: 18.0,
        bezel: 36.0,
        band: 4.5,
        buttons: IPAD_MODERN,
        material: Aluminium,
        finishes: IPAD_PRO_FINISHES,
        product_types: &["iPad16,5", "iPad16,6", "iPad17,3", "iPad17,4"],
        native_px: (2064, 2752),
        ..TABLET_BASE
    },
    DeviceSpec {
        id: "ipad-pro-11-m4",
        name: "iPad Pro 11-inch",
        family: DeviceFamily::Ipad,
        screen: (834.0, 1210.0),
        screen_radius: 18.0,
        bezel: 36.0,
        band: 4.5,
        buttons: IPAD_MODERN,
        material: Aluminium,
        finishes: IPAD_PRO_FINISHES,
        product_types: &["iPad16,3", "iPad16,4", "iPad17,1", "iPad17,2"],
        native_px: (1668, 2420),
        ..TABLET_BASE
    },
    DeviceSpec {
        id: "ipad-pro-12-9",
        name: "iPad Pro 12.9-inch",
        family: DeviceFamily::Ipad,
        screen: (1024.0, 1366.0),
        screen_radius: 18.0,
        bezel: 40.0,
        band: 4.5,
        buttons: IPAD_MODERN,
        material: Aluminium,
        finishes: IPAD_PRO_FINISHES,
        product_types: &[
            "iPad8,5",
            "iPad8,6",
            "iPad8,7",
            "iPad8,8",
            "iPad8,11",
            "iPad8,12",
            "iPad13,8",
            "iPad13,9",
            "iPad13,10",
            "iPad13,11",
            "iPad14,5",
            "iPad14,6",
        ],
        native_px: (2048, 2732),
        ..TABLET_BASE
    },
    DeviceSpec {
        id: "ipad-pro-11",
        name: "iPad Pro 11-inch (earlier)",
        family: DeviceFamily::Ipad,
        screen: (834.0, 1194.0),
        screen_radius: 18.0,
        bezel: 40.0,
        band: 4.5,
        buttons: IPAD_MODERN,
        material: Aluminium,
        finishes: IPAD_PRO_FINISHES,
        product_types: &[
            "iPad8,1", "iPad8,2", "iPad8,3", "iPad8,4", "iPad8,9", "iPad8,10", "iPad13,4",
            "iPad13,5", "iPad13,6", "iPad13,7", "iPad14,3", "iPad14,4",
        ],
        native_px: (1668, 2388),
        ..TABLET_BASE
    },
    DeviceSpec {
        id: "ipad-air-13",
        name: "iPad Air 13-inch",
        family: DeviceFamily::Ipad,
        screen: (1024.0, 1366.0),
        screen_radius: 18.0,
        bezel: 44.0,
        band: 4.5,
        buttons: IPAD_MODERN,
        material: Aluminium,
        finishes: IPAD_AIR_FINISHES,
        product_types: &["iPad14,10", "iPad14,11", "iPad15,5", "iPad15,6"],
        native_px: (2048, 2732),
        ..TABLET_BASE
    },
    DeviceSpec {
        id: "ipad-air-11",
        name: "iPad Air 11-inch",
        family: DeviceFamily::Ipad,
        screen: (820.0, 1180.0),
        screen_radius: 18.0,
        bezel: 48.0,
        band: 4.5,
        buttons: IPAD_MODERN,
        material: Aluminium,
        finishes: IPAD_AIR_FINISHES,
        product_types: &[
            "iPad13,1",
            "iPad13,2",
            "iPad13,16",
            "iPad13,17",
            "iPad14,8",
            "iPad14,9",
            "iPad15,3",
            "iPad15,4",
        ],
        native_px: (1640, 2360),
        ..TABLET_BASE
    },
    DeviceSpec {
        id: "ipad",
        name: "iPad",
        family: DeviceFamily::Ipad,
        screen: (820.0, 1180.0),
        screen_radius: 18.0,
        bezel: 52.0,
        band: 4.5,
        buttons: IPAD_MODERN,
        material: Aluminium,
        finishes: IPAD_FINISHES,
        product_types: &["iPad13,18", "iPad13,19", "iPad15,7", "iPad15,8"],
        native_px: (1640, 2360),
        ..TABLET_BASE
    },
    DeviceSpec {
        id: "ipad-mini",
        name: "iPad mini",
        family: DeviceFamily::Ipad,
        screen: (744.0, 1133.0),
        screen_radius: 21.5,
        bezel: 58.0,
        band: 4.5,
        buttons: IPAD_MINI,
        material: Aluminium,
        finishes: IPAD_AIR_FINISHES,
        product_types: &["iPad14,1", "iPad14,2", "iPad16,1", "iPad16,2"],
        native_px: (1488, 2266),
        ..TABLET_BASE
    },
    DeviceSpec {
        id: "pixel-10-pro-xl",
        name: "Pixel 10 Pro XL",
        screen: (448.0, 997.0),
        screen_radius: 48.0,
        bezel: 9.5,
        cutout: DeviceCutout::PunchHole {
            diameter: 13.0,
            top: 13.0,
        },
        band: 6.0,
        buttons: PIXEL_BUTTONS,
        material: Aluminium,
        finishes: PIXEL_10_PRO_FINISHES,
        product_types: &["mustang"],
        native_px: (1344, 2992),
        ..ANDROID_BASE
    },
    DeviceSpec {
        id: "pixel-10-pro",
        name: "Pixel 10 Pro",
        screen: (427.0, 952.0),
        screen_radius: 47.0,
        bezel: 9.5,
        cutout: DeviceCutout::PunchHole {
            diameter: 13.0,
            top: 13.0,
        },
        band: 6.0,
        buttons: PIXEL_BUTTONS,
        material: Aluminium,
        finishes: PIXEL_10_PRO_FINISHES,
        product_types: &["blazer"],
        native_px: (1280, 2856),
        ..ANDROID_BASE
    },
    DeviceSpec {
        id: "pixel-10",
        name: "Pixel 10",
        screen: (411.0, 923.0),
        screen_radius: 46.0,
        bezel: 10.5,
        cutout: DeviceCutout::PunchHole {
            diameter: 13.0,
            top: 13.0,
        },
        band: 6.0,
        buttons: PIXEL_BUTTONS,
        material: Aluminium,
        finishes: PIXEL_FINISHES,
        product_types: &["frankel"],
        native_px: (1080, 2424),
        ..ANDROID_BASE
    },
    DeviceSpec {
        id: "pixel-9-pro-xl",
        name: "Pixel 9 Pro XL",
        screen: (448.0, 997.0),
        screen_radius: 48.0,
        bezel: 9.5,
        cutout: DeviceCutout::PunchHole {
            diameter: 13.0,
            top: 13.0,
        },
        band: 6.0,
        buttons: PIXEL_BUTTONS,
        material: Aluminium,
        finishes: PIXEL_9_PRO_FINISHES,
        product_types: &["komodo"],
        native_px: (1344, 2992),
        ..ANDROID_BASE
    },
    DeviceSpec {
        id: "pixel-9-pro",
        name: "Pixel 9 Pro",
        screen: (427.0, 952.0),
        screen_radius: 47.0,
        bezel: 9.5,
        cutout: DeviceCutout::PunchHole {
            diameter: 13.0,
            top: 13.0,
        },
        band: 6.0,
        buttons: PIXEL_BUTTONS,
        material: Aluminium,
        finishes: PIXEL_9_PRO_FINISHES,
        product_types: &["caiman"],
        native_px: (1280, 2856),
        ..ANDROID_BASE
    },
    DeviceSpec {
        id: "pixel-9",
        name: "Pixel 9",
        screen: (411.0, 923.0),
        screen_radius: 46.0,
        bezel: 10.5,
        cutout: DeviceCutout::PunchHole {
            diameter: 13.0,
            top: 13.0,
        },
        band: 6.0,
        buttons: PIXEL_BUTTONS,
        material: Aluminium,
        finishes: PIXEL_FINISHES,
        product_types: &["tokay"],
        native_px: (1080, 2424),
        ..ANDROID_BASE
    },
    DeviceSpec {
        id: "pixel-8-pro",
        name: "Pixel 8 Pro",
        screen: (448.0, 997.0),
        screen_radius: 44.0,
        bezel: 10.0,
        cutout: DeviceCutout::PunchHole {
            diameter: 13.0,
            top: 13.0,
        },
        band: 6.0,
        buttons: PIXEL_BUTTONS,
        material: Aluminium,
        finishes: PIXEL_9_PRO_FINISHES,
        product_types: &["husky"],
        native_px: (1344, 2992),
        ..ANDROID_BASE
    },
    DeviceSpec {
        id: "pixel-8",
        name: "Pixel 8",
        screen: (411.0, 914.0),
        screen_radius: 42.0,
        bezel: 11.0,
        cutout: DeviceCutout::PunchHole {
            diameter: 13.0,
            top: 13.0,
        },
        band: 6.0,
        buttons: PIXEL_BUTTONS,
        material: Aluminium,
        finishes: PIXEL_FINISHES,
        product_types: &["shiba", "akita"],
        native_px: (1080, 2400),
        ..ANDROID_BASE
    },
    DeviceSpec {
        id: "galaxy-s25-ultra",
        name: "Galaxy S25 Ultra",
        screen: (412.0, 891.0),
        screen_radius: 24.0,
        bezel: 8.0,
        cutout: DeviceCutout::PunchHole {
            diameter: 10.0,
            top: 10.0,
        },
        band: 5.5,
        buttons: GALAXY_BUTTONS,
        material: Titanium,
        finishes: GALAXY_ULTRA_FINISHES,
        product_types: &["pa3q"],
        native_px: (1440, 3120),
        ..ANDROID_BASE
    },
    DeviceSpec {
        id: "galaxy-s25",
        name: "Galaxy S25",
        screen: (360.0, 780.0),
        screen_radius: 36.0,
        bezel: 8.0,
        cutout: DeviceCutout::PunchHole {
            diameter: 10.0,
            top: 10.0,
        },
        band: 6.0,
        buttons: GALAXY_BUTTONS,
        material: Aluminium,
        finishes: GALAXY_FINISHES,
        product_types: &["pa1q", "pa2q"],
        native_px: (1080, 2340),
        ..ANDROID_BASE
    },
    DeviceSpec {
        id: "galaxy-s24-ultra",
        name: "Galaxy S24 Ultra",
        screen: (412.0, 891.0),
        screen_radius: 12.0,
        bezel: 8.5,
        cutout: DeviceCutout::PunchHole {
            diameter: 10.0,
            top: 10.0,
        },
        band: 5.5,
        buttons: GALAXY_BUTTONS,
        material: Titanium,
        finishes: GALAXY_ULTRA_FINISHES,
        product_types: &["e3q"],
        native_px: (1440, 3120),
        ..ANDROID_BASE
    },
    GENERIC_PHONE,
    GENERIC_TABLET,
];

pub fn device_spec(id: &str) -> Option<&'static DeviceSpec> {
    DEVICE_SPECS.iter().find(|spec| spec.id == id)
}

pub fn device_for_product_type(product_type: &str) -> Option<&'static DeviceSpec> {
    DEVICE_SPECS
        .iter()
        .find(|spec| spec.product_types.contains(&product_type))
}

fn portrait(size: (u32, u32)) -> (u32, u32) {
    if size.0 > size.1 {
        (size.1, size.0)
    } else {
        size
    }
}

/// The newest catalog device of `family` whose native panel is `screen_px`
/// (either orientation), or whose panel has the same proportions within 0.1%
/// when the capture was scaled.
pub fn device_for_screen(
    family: DeviceFamily,
    screen_px: (u32, u32),
) -> Option<&'static DeviceSpec> {
    let screen_px = portrait(screen_px);
    let candidates = || DEVICE_SPECS.iter().filter(|spec| spec.family == family);
    if let Some(exact) = candidates().find(|spec| spec.native_px == screen_px) {
        return Some(exact);
    }
    if screen_px.0 == 0 || screen_px.1 == 0 {
        return None;
    }
    let aspect = screen_px.0 as f64 / screen_px.1 as f64;
    candidates().find(|spec| {
        let native = spec.native_px.0 as f64 / spec.native_px.1 as f64;
        (native - aspect).abs() / native < 0.001
    })
}

/// Picks a catalog device for an Android phone from its build properties,
/// falling back to the closest panel shape and then the generic frame.
pub fn device_for_android(
    product_device: Option<&str>,
    model: Option<&str>,
    tablet: bool,
) -> &'static DeviceSpec {
    if let Some(device) = product_device
        && let Some(spec) = DEVICE_SPECS
            .iter()
            .filter(|spec| spec.family == DeviceFamily::AndroidPhone)
            .find(|spec| spec.product_types.contains(&device))
    {
        return spec;
    }
    if let Some(model) = model {
        let model = model.trim().to_ascii_lowercase();
        if let Some(spec) = DEVICE_SPECS.iter().find(|spec| {
            spec.family == DeviceFamily::AndroidPhone && spec.name.to_ascii_lowercase() == model
        }) {
            return spec;
        }
    }
    if tablet {
        return &GENERIC_TABLET;
    }
    &GENERIC_PHONE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique() {
        let mut ids: Vec<_> = DEVICE_SPECS.iter().map(|spec| spec.id).collect();
        ids.sort_unstable();
        let len = ids.len();
        ids.dedup();
        assert_eq!(len, ids.len());
    }

    #[test]
    fn product_types_are_unique() {
        let mut types: Vec<_> = DEVICE_SPECS
            .iter()
            .flat_map(|spec| spec.product_types.iter().copied())
            .collect();
        types.sort_unstable();
        let len = types.len();
        types.dedup();
        assert_eq!(len, types.len());
    }

    #[test]
    fn every_spec_has_a_finish_and_sane_geometry() {
        for spec in DEVICE_SPECS {
            assert!(!spec.finishes.is_empty(), "{}", spec.id);
            assert!(
                spec.screen.0 > 0.0 && spec.screen.1 > spec.screen.0,
                "{}",
                spec.id
            );
            assert!(spec.screen_radius * 2.0 < spec.screen.0, "{}", spec.id);
            assert!(spec.bezel > 0.0 && spec.band > 0.0, "{}", spec.id);
            for button in spec.buttons {
                assert!(button.start < button.end, "{}", spec.id);
                assert!(button.start > 0.0 && button.end < 1.0, "{}", spec.id);
            }
            let native = spec.native_px.0 as f64 / spec.native_px.1 as f64;
            let points = spec.screen_aspect();
            assert!(
                (native - points).abs() / points < 0.02,
                "{} panel {native} vs points {points}",
                spec.id
            );
        }
    }

    #[test]
    fn product_type_lookup() {
        assert_eq!(
            device_for_product_type("iPhone17,1").map(|s| s.id),
            Some("iphone-16-pro")
        );
        assert_eq!(device_for_product_type("iPhone99,9"), None);
    }

    #[test]
    fn screen_lookup_prefers_newest_and_accepts_rotation() {
        assert_eq!(
            device_for_screen(DeviceFamily::Iphone, (2622, 1206)).map(|s| s.id),
            Some("iphone-17-pro")
        );
        assert_eq!(
            device_for_screen(DeviceFamily::Iphone, (2532, 1170)).map(|s| s.id),
            Some("iphone-16e")
        );
        assert_eq!(
            device_for_screen(DeviceFamily::Iphone, (500, 889)).map(|s| s.id),
            Some("iphone-se")
        );
    }

    #[test]
    fn android_lookup_falls_back_to_generic() {
        assert_eq!(
            device_for_android(Some("caiman"), None, false).id,
            "pixel-9-pro"
        );
        assert_eq!(
            device_for_android(None, Some("Pixel 9 Pro"), false).id,
            "pixel-9-pro"
        );
        assert_eq!(
            device_for_android(Some("sdk_gphone64"), Some("sdk_gphone64_x86_64"), false).id,
            "android-phone"
        );
        assert_eq!(device_for_android(None, None, true).id, "android-tablet");
    }

    #[test]
    fn recorded_devices_pick_their_frame() {
        let iphone = RecordedDevice {
            platform: "ios".into(),
            product_type: Some("iPhone17,1".into()),
            ..Default::default()
        };
        assert_eq!(iphone.frame_spec(None).id, "iphone-16-pro");
        let unknown_iphone = RecordedDevice {
            platform: "ios".into(),
            product_type: Some("iPhone99,1".into()),
            ..Default::default()
        };
        assert_eq!(
            unknown_iphone.frame_spec(Some((1170, 2532))).id,
            "iphone-16e"
        );
        assert_eq!(
            unknown_iphone.frame_spec(Some((10, 10))).id,
            "iphone-17-pro"
        );
        let ipad = RecordedDevice {
            platform: "ios".into(),
            product_type: Some("iPad99,1".into()),
            ..Default::default()
        };
        assert_eq!(ipad.frame_spec(None).id, "ipad-pro-11-m4");
        let pixel = RecordedDevice {
            platform: "android".into(),
            product_type: Some("caiman".into()),
            ..Default::default()
        };
        assert_eq!(pixel.frame_configuration(None).model, "pixel-9-pro");
    }

    #[test]
    fn recorded_device_round_trips_through_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let device = RecordedDevice {
            platform: "android".into(),
            name: "Google Pixel 9 Pro".into(),
            screen_size: Some((1280, 2856)),
            ..Default::default()
        };
        device.save(dir.path()).unwrap();
        assert_eq!(RecordedDevice::load(dir.path()), Some(device));
    }

    #[test]
    fn device_frames_store_as_no_frame_for_older_releases() {
        let frame = crate::FrameConfiguration {
            style: crate::FrameStyle::Device,
            device: DeviceFrameConfiguration {
                model: "iphone-16-pro".into(),
                finish: "desert-titanium".into(),
            },
            ..Default::default()
        };
        let stored = serde_json::to_value(&frame).unwrap();
        assert_eq!(stored["style"], "none");
        assert_eq!(stored["device"]["on"], true);
        assert_eq!(stored["device"]["model"], "iphone-16-pro");

        #[derive(serde::Deserialize, PartialEq, Debug)]
        #[serde(rename_all = "camelCase")]
        enum OlderFrameStyle {
            None,
            MacOS,
            Windows,
            Browser,
            Macbook,
        }
        #[derive(serde::Deserialize)]
        struct OlderFrame {
            style: OlderFrameStyle,
        }
        let older: OlderFrame = serde_json::from_value(stored.clone()).unwrap();
        assert_eq!(older.style, OlderFrameStyle::None);
        assert_ne!(older.style, OlderFrameStyle::Macbook);
        assert!(
            [
                OlderFrameStyle::MacOS,
                OlderFrameStyle::Windows,
                OlderFrameStyle::Browser
            ]
            .iter()
            .all(|style| *style != older.style)
        );

        let read: crate::FrameConfiguration = serde_json::from_value(stored).unwrap();
        assert_eq!(read, frame);
    }

    #[test]
    fn other_frames_keep_their_stored_shape() {
        let frame = crate::FrameConfiguration {
            style: crate::FrameStyle::Browser,
            url: "example.com".into(),
            ..Default::default()
        };
        let stored = serde_json::to_value(&frame).unwrap();
        assert_eq!(
            stored,
            serde_json::json!({
                "style": "browser",
                "theme": "dark",
                "url": "example.com",
                "title": ""
            })
        );
        let read: crate::FrameConfiguration = serde_json::from_value(stored).unwrap();
        assert_eq!(read, frame);
        let read: crate::FrameConfiguration =
            serde_json::from_value(serde_json::json!({ "style": "macbook" })).unwrap();
        assert_eq!(read.style, crate::FrameStyle::Macbook);
        assert_eq!(read.url, "Cap.so");
    }

    #[test]
    fn unknown_config_resolves_to_generic() {
        let config = DeviceFrameConfiguration {
            model: "not-a-device".into(),
            finish: "nope".into(),
        };
        assert_eq!(config.spec().id, "android-phone");
        assert_eq!(config.resolved_finish().id, "black");
    }
}
