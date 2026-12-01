//! Wi-Fi networks through NetworkManager: listing, scanning, connecting and disconnecting.
//!
//! Listing reads the access points of every Wi-Fi device on demand (a shell's network list
//! while it is shown), not on every signal-strength change the status monitor sees.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use zbus::{Connection, OwnedObjectPath, OwnedVariant, Variant, proxy};

/// NM_DEVICE_TYPE_WIFI.
const DEVICE_WIFI: u32 = 2;
/// NM_DEVICE_STATE_ACTIVATED.
const DEVICE_ACTIVATED: u32 = 100;
/// NM_ACTIVE_CONNECTION_STATE_ACTIVATED and _DEACTIVATED.
const ACTIVATED: u32 = 2;
const DEACTIVATED: u32 = 4;
/// How long a connection may take before it counts as failed.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(40);
/// The setting a saved connection keeps its password in.
const SECURITY: &str = "802-11-wireless-security";

type ConnectionSettings = HashMap<String, HashMap<String, OwnedVariant>>;

#[proxy(
    interface = "org.freedesktop.NetworkManager",
    default_service = "org.freedesktop.NetworkManager",
    default_path = "/org/freedesktop/NetworkManager"
)]
trait Manager {
    fn get_devices(&self) -> zbus::Result<Vec<OwnedObjectPath>>;
    fn activate_connection(
        &self,
        connection: &zbus::ObjectPath<'_>,
        device: &zbus::ObjectPath<'_>,
        specific_object: &zbus::ObjectPath<'_>,
    ) -> zbus::Result<OwnedObjectPath>;
    fn add_and_activate_connection(
        &self,
        connection: HashMap<&str, HashMap<&str, Variant<'_>>>,
        device: &zbus::ObjectPath<'_>,
        specific_object: &zbus::ObjectPath<'_>,
    ) -> zbus::Result<(OwnedObjectPath, OwnedObjectPath)>;
    fn deactivate_connection(&self, active: &zbus::ObjectPath<'_>) -> zbus::Result<()>;
}

#[proxy(
    interface = "org.freedesktop.NetworkManager.Device",
    default_service = "org.freedesktop.NetworkManager"
)]
trait Device {
    #[zbus(property)]
    fn device_type(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn state(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn active_connection(&self) -> zbus::Result<OwnedObjectPath>;
}

#[proxy(
    interface = "org.freedesktop.NetworkManager.Device.Wireless",
    default_service = "org.freedesktop.NetworkManager"
)]
trait Wireless {
    fn get_all_access_points(&self) -> zbus::Result<Vec<OwnedObjectPath>>;
    fn request_scan(&self, options: HashMap<&str, Variant<'_>>) -> zbus::Result<()>;
    #[zbus(property)]
    fn active_access_point(&self) -> zbus::Result<OwnedObjectPath>;
}

#[proxy(
    interface = "org.freedesktop.NetworkManager.AccessPoint",
    default_service = "org.freedesktop.NetworkManager"
)]
trait AccessPoint {
    #[zbus(property)]
    fn ssid(&self) -> zbus::Result<Vec<u8>>;
    #[zbus(property)]
    fn strength(&self) -> zbus::Result<u8>;
    #[zbus(property)]
    fn flags(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn wpa_flags(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn rsn_flags(&self) -> zbus::Result<u32>;
}

#[proxy(
    interface = "org.freedesktop.NetworkManager.Settings",
    default_service = "org.freedesktop.NetworkManager",
    default_path = "/org/freedesktop/NetworkManager/Settings"
)]
trait Settings {
    fn list_connections(&self) -> zbus::Result<Vec<OwnedObjectPath>>;
}

#[proxy(
    interface = "org.freedesktop.NetworkManager.Settings.Connection",
    default_service = "org.freedesktop.NetworkManager"
)]
trait SavedConnection {
    fn get_settings(&self) -> zbus::Result<ConnectionSettings>;
    fn get_secrets(&self, setting: &str) -> zbus::Result<ConnectionSettings>;
    fn update(&self, settings: &ConnectionSettings) -> zbus::Result<()>;
    fn delete(&self) -> zbus::Result<()>;
}

#[proxy(
    interface = "org.freedesktop.NetworkManager.Connection.Active",
    default_service = "org.freedesktop.NetworkManager"
)]
trait Active {
    // Always read from NetworkManager: a cached value stays as it was while `connects` sleeps.
    #[zbus(property(emits_changed_signal = "false"))]
    fn state(&self) -> zbus::Result<u32>;
}

/// A network in range, strongest access point per name.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WifiNetwork {
    pub ssid: String,
    /// 0..1
    pub strength: f32,
    /// Needs a password (WPA/WEP).
    pub secure: bool,
    /// The device is connected to it.
    pub active: bool,
    /// A saved connection exists: connecting needs no password.
    pub known: bool,
    /// [`connect`] can replace the password of the saved connection.
    pub replaceable: bool,
}

struct Saved {
    ssid: String,
    path: OwnedObjectPath,
    replaceable: bool,
}

struct Radio {
    device: OwnedObjectPath,
    access_points: Vec<(OwnedObjectPath, WifiNetwork)>,
}

async fn system() -> zbus::Result<Connection> {
    Connection::system().await
}

async fn wifi_devices(connection: &Connection) -> zbus::Result<Vec<OwnedObjectPath>> {
    let mut devices = Vec::new();
    for path in ManagerProxy::new(connection).await?.get_devices().await? {
        let device = DeviceProxy::builder(connection).path(path.clone()).build().await?;
        if device.device_type().await.unwrap_or(0) == DEVICE_WIFI {
            devices.push(path);
        }
    }
    Ok(devices)
}

/// Whether a connection has a password of its own (WPA-PSK, SAE): not an 802.1X, WEP or open one.
fn is_personal(settings: &ConnectionSettings) -> bool {
    settings
        .get(SECURITY)
        .and_then(|security| security.get("key-mgmt"))
        .and_then(|value| <&str>::try_from(value).ok())
        .is_some_and(|method| matches!(method, "wpa-psk" | "sae"))
}

/// The saved Wi-Fi connections.
async fn saved(connection: &Connection) -> zbus::Result<Vec<Saved>> {
    let mut result = Vec::new();
    for path in SettingsProxy::new(connection).await?.list_connections().await? {
        let saved = SavedConnectionProxy::builder(connection).path(path.clone()).build().await?;
        let Ok(settings) = saved.get_settings().await else { continue };
        let ssid = settings
            .get("802-11-wireless")
            .and_then(|wireless| wireless.get("ssid"))
            .and_then(|value| Vec::<u8>::try_from(value.clone()).ok());
        if let Some(ssid) = ssid {
            result.push(Saved {
                ssid: String::from_utf8_lossy(&ssid).into_owned(),
                path,
                replaceable: is_personal(&settings),
            });
        }
    }
    Ok(result)
}

async fn radios(connection: &Connection) -> zbus::Result<Vec<Radio>> {
    let known = saved(connection).await.unwrap_or_default();
    let mut result = Vec::new();
    for device in wifi_devices(connection).await? {
        let wireless = WirelessProxy::builder(connection).path(device.clone()).build().await?;
        let state = DeviceProxy::builder(connection).path(device.clone()).build().await?;
        // While connecting, it is already the one being connected to.
        let active = match state.state().await {
            Ok(DEVICE_ACTIVATED) => wireless.active_access_point().await.ok(),
            _ => None,
        };
        let mut access_points = Vec::new();
        for path in wireless.get_all_access_points().await.unwrap_or_default() {
            let ap = AccessPointProxy::builder(connection).path(path.clone()).build().await?;
            let ssid = String::from_utf8_lossy(&ap.ssid().await.unwrap_or_default()).into_owned();
            if ssid.is_empty() {
                continue;
            }
            let secure = ap.flags().await.unwrap_or(0) & 0x1 != 0
                || ap.wpa_flags().await.unwrap_or(0) != 0
                || ap.rsn_flags().await.unwrap_or(0) != 0;
            let saved = known.iter().find(|saved| saved.ssid == ssid);
            let network = WifiNetwork {
                known: saved.is_some(),
                replaceable: secure && saved.is_some_and(|saved| saved.replaceable),
                active: active.as_ref() == Some(&path),
                strength: f32::from(ap.strength().await.unwrap_or(0)) / 100.0,
                secure,
                ssid,
            };
            access_points.push((path, network));
        }
        result.push(Radio { device, access_points });
    }
    Ok(result)
}

/// The networks in range, the connected one first, then by signal.
pub fn networks() -> zbus::Result<Vec<WifiNetwork>> {
    let radios = zbus::block_on(async { radios(&system().await?).await })?;
    let mut list: Vec<WifiNetwork> = Vec::new();
    for (_, network) in radios.into_iter().flat_map(|r| r.access_points) {
        match list.iter_mut().find(|n| n.ssid == network.ssid) {
            Some(existing) => {
                existing.active |= network.active;
                if network.strength > existing.strength {
                    existing.strength = network.strength;
                }
            }
            None => list.push(network),
        }
    }
    list.sort_by(|a, b| {
        b.active.cmp(&a.active).then(b.strength.total_cmp(&a.strength)).then(a.ssid.cmp(&b.ssid))
    });
    Ok(list)
}

/// Asks every Wi-Fi device to look for networks (results arrive over a few seconds).
pub fn scan() -> zbus::Result<()> {
    zbus::block_on(async {
        let connection = system().await?;
        for device in wifi_devices(&connection).await? {
            let wireless = WirelessProxy::builder(&connection).path(device.clone()).build().await?;
            // NetworkManager refuses scans while one runs: that one serves too.
            let _ = wireless.request_scan(HashMap::new()).await;
        }
        Ok(())
    })
}

/// Saves `password` in a connection and keeps the rest of it. Returns the settings as they were,
/// unless their password cannot be read.
async fn replace_password(
    saved: &SavedConnectionProxy<'_>,
    password: &str,
) -> zbus::Result<Option<ConnectionSettings>> {
    let mut settings = saved.get_settings().await?;
    // An update replaces every secret.
    let mut secrets = saved.get_secrets(SECURITY).await.unwrap_or_default();
    let security = settings.entry(SECURITY.to_owned()).or_default();
    security.extend(secrets.remove(SECURITY).unwrap_or_default());
    let previous = security.contains_key("psk").then(|| settings.clone());
    settings
        .entry(SECURITY.to_owned())
        .or_default()
        .insert("psk".to_owned(), zbus::Str::from(password.to_owned()).into());
    saved.update(&settings).await?;
    Ok(previous)
}

/// Waits until `active` is connected (true) or has failed.
async fn connects(connection: &Connection, active: &OwnedObjectPath) -> bool {
    let Ok(active) = ActiveProxy::builder(connection).path(active).build().await else {
        return false;
    };
    let started = Instant::now();
    loop {
        match active.state().await {
            Ok(ACTIVATED) => return true,
            // The active connection is gone once it fails.
            Ok(DEACTIVATED) | Err(_) => return false,
            Ok(_) if started.elapsed() > CONNECT_TIMEOUT => return false,
            Ok(_) => std::thread::sleep(Duration::from_millis(400)),
        }
    }
}

/// Connects with a saved connection, which keeps `password` (unless empty) if that works.
async fn connect_saved(
    connection: &Connection,
    path: &OwnedObjectPath,
    device: &OwnedObjectPath,
    access_point: &OwnedObjectPath,
    password: &str,
) -> zbus::Result<bool> {
    let manager = ManagerProxy::new(connection).await?;
    let saved = SavedConnectionProxy::builder(connection).path(path).build().await?;
    let previous =
        if password.is_empty() { None } else { replace_password(&saved, password).await? };
    let active = manager.activate_connection(path, device, access_point).await;
    let connected = match &active {
        Ok(active) => connects(connection, active).await,
        Err(_) => false,
    };
    if !connected && let Some(previous) = previous {
        // After a timeout it could still connect, with the password about to be taken back.
        if let Ok(active) = &active {
            let _ = manager.deactivate_connection(active).await;
        }
        if let Err(e) = saved.update(&previous).await {
            log::warn!("network: cannot put a Wi-Fi password back: {e}");
        }
    }
    active.map(|_| connected)
}

/// Connects with a new connection, which is removed again if that fails.
async fn connect_new(
    connection: &Connection,
    ssid: &str,
    device: &OwnedObjectPath,
    access_point: &OwnedObjectPath,
    password: &str,
) -> zbus::Result<bool> {
    let mut settings: HashMap<&str, HashMap<&str, Variant<'_>>> = HashMap::new();
    settings
        .entry("802-11-wireless")
        .or_default()
        .insert("ssid", Variant::from(ssid.as_bytes().to_vec()));
    if !password.is_empty() {
        let security = settings.entry(SECURITY).or_default();
        security.insert("key-mgmt", Variant::from("wpa-psk"));
        security.insert("psk", Variant::from(password));
    }
    let (path, active) = ManagerProxy::new(connection)
        .await?
        .add_and_activate_connection(settings, device, access_point)
        .await?;
    let connected = connects(connection, &active).await;
    if !connected
        && let Ok(saved) = SavedConnectionProxy::builder(connection).path(path).build().await
    {
        let _ = saved.delete().await;
    }
    Ok(connected)
}

/// Connects to `ssid`: with its saved connection when there is one, else with a new one using
/// `password` (empty for an open network). A saved WPA-PSK or SAE connection takes `password`
/// in place of its own (empty keeps it); others ignore it.
///
/// Waits for the outcome. If it fails, a new connection is removed again and a saved one gets
/// its old password back, or keeps the new one when the old one could not be read.
pub fn connect(ssid: &str, password: &str) -> Result<(), String> {
    let error = |e: zbus::Error| e.to_string();
    zbus::block_on(async {
        let connection = system().await.map_err(error)?;
        let radios = radios(&connection).await.map_err(error)?;
        let (device, access_point) = radios
            .iter()
            .flat_map(|r| r.access_points.iter().map(move |(path, n)| (r, path, n)))
            .filter(|(_, _, network)| network.ssid == ssid)
            .max_by(|a, b| a.2.strength.total_cmp(&b.2.strength))
            .map(|(radio, path, _)| (&radio.device, path))
            .ok_or_else(|| format!("{ssid} is not in range."))?;
        let known = saved(&connection).await.map_err(error)?;
        let known = known.iter().find(|saved| saved.ssid == ssid);
        let password = if known.is_some_and(|saved| !saved.replaceable) { "" } else { password };
        let connected = match known {
            Some(saved) => {
                connect_saved(&connection, &saved.path, device, access_point, password).await
            }
            None => connect_new(&connection, ssid, device, access_point, password).await,
        };
        match connected.map_err(error)? {
            true => Ok(()),
            false if password.is_empty() => Err(format!("Could not connect to {ssid}.")),
            false => Err(format!("Could not connect to {ssid}: check the password.")),
        }
    })
}

/// Disconnects the Wi-Fi devices.
pub fn disconnect() -> zbus::Result<()> {
    zbus::block_on(async {
        let connection = system().await?;
        let manager = ManagerProxy::new(&connection).await?;
        for path in wifi_devices(&connection).await? {
            let device = DeviceProxy::builder(&connection).path(path.clone()).build().await?;
            if let Ok(active) = device.active_connection().await
                && active.as_str() != "/"
            {
                manager.deactivate_connection(&active).await?;
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn security(method: &str) -> ConnectionSettings {
        let method = zbus::Str::from(method.to_owned()).into();
        HashMap::from([(SECURITY.into(), HashMap::from([("key-mgmt".into(), method)]))])
    }

    #[test]
    fn personal_security() {
        assert!(is_personal(&security("wpa-psk")));
        assert!(is_personal(&security("sae")));
        for other in ["wpa-eap", "wpa-eap-suite-b-192", "ieee8021x", "none", "owe"] {
            assert!(!is_personal(&security(other)), "{other}");
        }
        assert!(!is_personal(&HashMap::new()));
    }
}
