//! Bluetooth LE *central* role for the desktop app (docs/BLE_TRANSPORT.md).
//!
//! UNTESTED on hardware. btleplug cannot act as a GATT peripheral on Windows, so the
//! desktop only scans for a paired phone's rotating tag, connects, subscribes to the TX
//! characteristic and writes to the RX characteristic. Chunking/reassembly lives in the
//! webview (src/lib/bleFraming.ts); this module only moves raw bytes.

use btleplug::api::{
    Central, CentralEvent, CentralState, Characteristic, Manager as _, Peripheral as _, ScanFilter,
    WriteType,
};
use btleplug::platform::{Manager, Peripheral};
use futures::StreamExt;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

pub const SERVICE_UUID: Uuid = Uuid::from_u128(0xfee43cae_8420_4563_8172_f73479794ee7);
/// Central writes (without response) here.
pub const RX_UUID: Uuid = Uuid::from_u128(0xfee43cae_8420_4563_8172_f73479794ee8);
/// Peripheral notifies here.
pub const TX_UUID: Uuid = Uuid::from_u128(0xfee43cae_8420_4563_8172_f73479794ee9);
/// Bluetooth SIG company id reserved for testing; the 8-byte rotating tag follows in the manufacturer data.
pub const COMPANY_ID: u16 = 0xFFFF;
pub const TAG_BYTES: usize = 8;
/// ATT header overhead subtracted from the negotiated MTU.
const ATT_OVERHEAD: usize = 3;
/// Used when the OS does not report an MTU: the BLE default of 23 minus ATT overhead.
const DEFAULT_PAYLOAD: usize = 20;
const MAX_ATTRIBUTE_BYTES: usize = 512;
const SETUP_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone)]
pub enum BleEvent {
    Open { max_chunk: usize },
    Chunk(Vec<u8>),
    Close,
    Error(String),
}

pub type Sink = Arc<dyn Fn(BleEvent) + Send + Sync>;

pub struct BleLink {
    peripheral: Peripheral,
    rx: Characteristic,
    max_chunk: usize,
    reader: tokio::task::JoinHandle<()>,
}

impl BleLink {
    pub fn max_chunk(&self) -> usize {
        self.max_chunk
    }

    /// Write one already-framed chunk. Callers must keep it within `max_chunk`.
    pub async fn write(&self, chunk: &[u8]) -> Result<(), String> {
        if chunk.len() > self.max_chunk {
            return Err(format!(
                "chunk of {} bytes exceeds {}",
                chunk.len(),
                self.max_chunk
            ));
        }
        tokio::time::timeout(
            SETUP_TIMEOUT,
            self.peripheral
                .write(&self.rx, chunk, WriteType::WithoutResponse),
        )
        .await
        .map_err(|_| "Bluetooth write timed out.".to_owned())?
        .map_err(radio_error)
    }

    pub async fn disconnect(self) {
        self.reader.abort();
        let _ = self.reader.await;
        let _ = tokio::time::timeout(SETUP_TIMEOUT, self.peripheral.disconnect()).await;
    }
}

fn payload_size(mtu: u16) -> usize {
    if mtu as usize > ATT_OVERHEAD + 3 {
        (mtu as usize - ATT_OVERHEAD).min(MAX_ATTRIBUTE_BYTES)
    } else {
        DEFAULT_PAYLOAD
    }
}

fn radio_error(error: btleplug::Error) -> String {
    match error {
        btleplug::Error::PermissionDenied => {
            "Bluetooth access was denied. Allow Bluetooth in system settings, then try again."
                .into()
        }
        btleplug::Error::DeviceNotFound | btleplug::Error::NotConnected => {
            "The nearby device disconnected. Move closer and try again.".into()
        }
        _ => error.to_string(),
    }
}

/// Scan until a device advertises one of `accept` (8-byte tags), then connect and wire up notifications.
pub async fn scan_and_connect(
    accept: Vec<Vec<u8>>,
    timeout: Duration,
    sink: Sink,
) -> Result<BleLink, String> {
    if accept.is_empty() || accept.iter().any(|t| t.len() != TAG_BYTES) {
        return Err("accept list must contain 8-byte tags".into());
    }
    let manager = Manager::new().await.map_err(radio_error)?;
    let adapter = manager
        .adapters()
        .await
        .map_err(radio_error)?
        .into_iter()
        .next()
        .ok_or("No Bluetooth adapter found.")?;
    if adapter.adapter_state().await.ok() == Some(CentralState::PoweredOff) {
        return Err("Bluetooth is off. Turn it on in system settings, then try again.".into());
    }
    let mut events = adapter.events().await.map_err(radio_error)?;
    // No service filter: the tag, not the service UUID, identifies our contact (the service is not advertised).
    adapter
        .start_scan(ScanFilter::default())
        .await
        .map_err(radio_error)?;

    let found = tokio::time::timeout(timeout, async {
        while let Some(event) = events.next().await {
            match event {
                CentralEvent::StateUpdate(CentralState::PoweredOff) => {
                    return Err("Bluetooth was turned off. Turn it on, then try again.");
                }
                CentralEvent::ManufacturerDataAdvertisement { id, manufacturer_data }
                    if manufacturer_data.get(&COMPANY_ID).is_some_and(|data| accept.contains(data)) =>
                {
                    return Ok(id);
                }
                _ => {}
            }
        }
        Err("The system stopped the Bluetooth search. Check Bluetooth in system settings and try again.")
    })
    .await;
    let _ = tokio::time::timeout(SETUP_TIMEOUT, adapter.stop_scan()).await;
    let id = found.map_err(|_| {
        "No nearby device found. Move closer and tap Connect via Bluetooth in the chat on the phone."
    })??;

    let peripheral = adapter.peripheral(&id).await.map_err(radio_error)?;
    let setup = tokio::time::timeout(SETUP_TIMEOUT, async {
        peripheral.connect().await.map_err(radio_error)?;
        peripheral.discover_services().await.map_err(radio_error)?;
        let chars = peripheral.characteristics();
        let find = |uuid: Uuid| {
            chars
                .iter()
                .find(|c| c.uuid == uuid && c.service_uuid == SERVICE_UUID)
                .cloned()
                .ok_or_else(|| format!("characteristic {uuid} missing"))
        };
        let (rx, tx) = (find(RX_UUID)?, find(TX_UUID)?);
        let notifications = peripheral.notifications().await.map_err(radio_error)?;
        peripheral.subscribe(&tx).await.map_err(radio_error)?;
        Ok::<_, String>((rx, notifications, payload_size(peripheral.mtu())))
    })
    .await
    .unwrap_or_else(|_| Err("Bluetooth found the device, but setup timed out.".into()));
    let (rx, mut notifications, max_chunk) = match setup {
        Ok(link) => link,
        Err(error) => {
            let _ = tokio::time::timeout(SETUP_TIMEOUT, peripheral.disconnect()).await;
            return Err(error);
        }
    };
    // Tell the webview to attach this link before forwarding anything the phone has sent.
    sink(BleEvent::Open { max_chunk });
    let reader = tokio::spawn(async move {
        // On Windows the peripheral holds a weak reference to the adapter's event manager.
        let _adapter = adapter;
        loop {
            tokio::select! {
                n = notifications.next() => match n {
                    Some(n) if n.uuid == TX_UUID => sink(BleEvent::Chunk(n.value)),
                    Some(_) => {}
                    None => break,
                },
                event = events.next() => match event {
                    Some(CentralEvent::DeviceDisconnected(peer)) if peer == id => break,
                    Some(CentralEvent::StateUpdate(CentralState::PoweredOff)) => {
                        sink(BleEvent::Error("Bluetooth was turned off.".into()));
                        break;
                    }
                    Some(_) => {}
                    None => break,
                },
            }
        }
        sink(BleEvent::Close);
    });
    Ok(BleLink {
        peripheral,
        rx,
        max_chunk,
        reader,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_size_follows_mtu_with_safe_default() {
        assert_eq!(payload_size(0), 20);
        assert_eq!(payload_size(23), 20);
        assert_eq!(payload_size(185), 182);
        assert_eq!(payload_size(517), 512);
    }

    #[test]
    fn uuids_are_distinct_and_share_the_service_prefix() {
        assert_ne!(RX_UUID, TX_UUID);
        assert_eq!(
            SERVICE_UUID.to_string(),
            "fee43cae-8420-4563-8172-f73479794ee7"
        );
        assert_eq!(RX_UUID.to_string(), "fee43cae-8420-4563-8172-f73479794ee8");
        assert_eq!(TX_UUID.to_string(), "fee43cae-8420-4563-8172-f73479794ee9");
    }
}
