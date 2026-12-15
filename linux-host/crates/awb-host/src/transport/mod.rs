pub mod usb;
pub mod wifi;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DiscoveredDevice {
    Usb {
        serial: String,
        model: Option<String>,
        state: String,
    },
    Wifi {
        name: String,
        host: String,
        port: u16,
    },
}
