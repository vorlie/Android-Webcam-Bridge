use std::collections::HashMap;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use mdns_sd::{ServiceDaemon, ServiceEvent};
use tokio::net::TcpStream;
use tracing::info;

use super::DiscoveredDevice;

pub const MDNS_SERVICE_TYPE: &str = "_awb._tcp.local.";

/// Sniffs the local Wi-Fi for phones yelling `_awb._tcp.local.` over mDNS.
pub fn discover_wifi_devices(timeout: Duration) -> Result<Vec<DiscoveredDevice>> {
    let mdns = ServiceDaemon::new().context("failed to start mDNS daemon")?;
    let receiver = mdns
        .browse(MDNS_SERVICE_TYPE)
        .context("failed to browse _awb._tcp.local.")?;

    let deadline = Instant::now() + timeout;
    let mut found: HashMap<String, DiscoveredDevice> = HashMap::new();

    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let wait = remaining.min(Duration::from_millis(150));
        match receiver.recv_timeout(wait) {
            Ok(ServiceEvent::ServiceResolved(info)) => {
                let port = info.get_port();
                let name = info
                    .get_property_val_str("name")
                    .unwrap_or_else(|| info.get_fullname())
                    .to_string();
                if let Some(ip) = info.get_addresses_v4().into_iter().next() {
                    let host = ip.to_string();
                    let key = format!("{host}:{port}");
                    found.insert(
                        key,
                        DiscoveredDevice::Wifi {
                            name,
                            host,
                            port,
                        },
                    );
                }
            }
            Ok(_) => {}
            Err(_) => {}
        }
    }

    let _ = mdns.shutdown();
    Ok(found.into_values().collect())
}

pub async fn connect_wifi(addr: &str) -> Result<TcpStream> {
    info!(target = %addr, "connecting over Wi-Fi TCP");
    let stream = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(addr))
        .await
        .context("Wi-Fi TCP connect timed out")?
        .with_context(|| format!("failed to connect to {addr}"))?;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}
