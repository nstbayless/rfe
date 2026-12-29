//! Wi-Fi Direct on Linux, as far as NetworkManager lets a user without root do it: the host opens a network under a name that
//! Wi-Fi Direct uses, and others join that, which is also how older devices join a group of Wi-Fi Direct. The connections are
//! in memory only, and NetworkManager returns to the usual ones when they end.
use super::super::link::{Carrier, PORT};
use super::{network_name, At, Band, Hosting, Joined, Place, Search, NETWORK, PASSPHRASE};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};
use zbus::{OwnedObjectPath, OwnedVariant as OwnedValue, Variant as Value};
use zbus::{block_on, Connection};

const NM: &str = "org.freedesktop.NetworkManager";
const ROOT: &str = "/org/freedesktop/NetworkManager";
const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";
const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
/// A connection's states
const ACTIVATED: u32 = 2;
/// NM_DEVICE_TYPE_WIFI
const WIFI: u32 = 2;
/// How long it may take to connect
const PATIENCE: Duration = Duration::from_secs(40);

fn said(e: zbus::Error) -> String {
    match &e {
        zbus::Error::MethodError(name, text, _) => match name.as_str() {
            "org.freedesktop.DBus.Error.ServiceUnknown" | "org.freedesktop.DBus.Error.NameHasNoOwner" => t!("Wi-Fi Direct needs NetworkManager, which is not running.").into(),
            name => text.clone().filter(|t| !t.is_empty()).unwrap_or_else(|| name.into()),
        },
        _ => e.to_string(),
    }
}

async fn get<T: TryFrom<OwnedValue>>(bus: &Connection, path: &OwnedObjectPath, interface: &str, key: &str) -> Result<T, String> {
    let answer = bus.call_method(Some(NM), path, Some("org.freedesktop.DBus.Properties"), "Get", &(interface, key)).await.map_err(said)?;
    let value: OwnedValue = answer.body().deserialize().map_err(|e: zbus::Error| e.to_string())?;
    T::try_from(value).map_err(|_| format!("{key}: ?"))
}

/// The Wi-Fi adapter to use
async fn adapter(bus: &Connection) -> Result<OwnedObjectPath, String> {
    let answer = bus.call_method(Some(NM), ROOT, Some(NM), "GetDevices", &()).await.map_err(said)?;
    let all: Vec<OwnedObjectPath> = answer.body().deserialize().map_err(|e: zbus::Error| e.to_string())?;
    let (wanted, mut off) = (std::env::var("RFE_WIFI").ok(), false);
    for path in all {
        if get::<u32>(bus, &path, DEVICE, "DeviceType").await? != WIFI || !get::<bool>(bus, &path, DEVICE, "Managed").await? {
            continue;
        }
        if wanted.is_some() && get::<String>(bus, &path, DEVICE, "Interface").await.ok() != wanted {
            continue;
        }
        // Below 30 it cannot be used now.
        if get::<u32>(bus, &path, DEVICE, "State").await? >= 30 {
            return Ok(path);
        }
        off = true;
    }
    Err(if off { t!("Wi-Fi is turned off.") } else { t!("This device has no Wi-Fi adapter.") }.into())
}

struct Hold {
    bus: Connection,
    active: OwnedObjectPath,
    checked: Instant,
}

impl Carrier for Hold {
    fn problem(&mut self) -> Option<String> {
        if self.checked.elapsed() < Duration::from_secs(3) {
            return None;
        }
        self.checked = Instant::now();
        // It is not there any more when it has ended.
        let state = block_on(get::<u32>(&self.bus, &self.active, ACTIVE, "State")).unwrap_or(0);
        (state != ACTIVATED).then(|| t!("The Wi-Fi connection ended.").into())
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        super::linux::finish(self.bus.call_method(Some(NM), ROOT, Some(NM), "DeactivateConnection", &(&self.active,)));
    }
}

/// Connects the adapter to a network, or opens one, and waits until that is done. `kept` has the connection as soon as there is
/// one, also if this fails: it must not be dropped in here, as `Hold` waits for an answer that only comes once this is over.
async fn activate<'k>(kept: &'k mut Option<Hold>, bus: Connection, device: &OwnedObjectPath, name: &str, band: Option<Band>) -> Result<&'k Hold, String> {
    type Section<'a> = HashMap<&'a str, Value<'a>>;
    let hosts = band.is_some();
    let mut wireless: Section = HashMap::from([("ssid", Value::from(name.as_bytes().to_vec())), ("mode", Value::from(if hosts { "ap" } else { "infrastructure" }))]);
    match band {
        Some(Band::Low) => drop(wireless.insert("band", Value::from("bg"))),
        Some(Band::High) => drop(wireless.insert("band", Value::from("a"))),
        _ => {}
    }
    let mut security: Section = HashMap::from([("key-mgmt", Value::from("wpa-psk")), ("psk", Value::from(PASSPHRASE))]);
    if hosts {
        security.extend([("proto", Value::from(vec!["rsn"])), ("pairwise", Value::from(vec!["ccmp"])), ("group", Value::from(vec!["ccmp"]))]);
    }
    let settings: HashMap<&str, Section> = HashMap::from([
        ("connection", HashMap::from([("id", Value::from(name)), ("type", Value::from("802-11-wireless")), ("autoconnect", Value::Bool(false))])),
        ("802-11-wireless", wireless),
        ("802-11-wireless-security", security),
        // "shared" gives the others addresses. Nobody's way to the internet goes through this.
        ("ipv4", HashMap::from([("method", Value::from(if hosts { "shared" } else { "auto" })), ("never-default", Value::Bool(true)),
            // Not connected before there is an address, although IPv6 has one sooner
            ("may-fail", Value::Bool(false))])),
        ("ipv6", HashMap::from([("method", Value::from("link-local"))])),
    ]);
    let how: Section = HashMap::from([("persist", Value::from("volatile"))]);
    let nothing = OwnedObjectPath::try_from("/").expect("it is one");
    let answer = bus.call_method(Some(NM), ROOT, Some(NM), "AddAndActivateConnection2", &(settings, device, nothing, how)).await.map_err(said)?;
    let (_, active, _): (OwnedObjectPath, OwnedObjectPath, HashMap<String, OwnedValue>) = answer.body().deserialize().map_err(|e: zbus::Error| e.to_string())?;
    let hold = &*kept.insert(Hold { bus, active, checked: Instant::now() });
    let since = Instant::now();
    loop {
        match get::<u32>(&hold.bus, &hold.active, ACTIVE, "State").await {
            Ok(ACTIVATED) => return Ok(hold),
            Ok(state) if state < ACTIVATED && since.elapsed() < PATIENCE => std::thread::sleep(Duration::from_millis(100)),
            _ if hosts && band == Some(Band::High) => return Err(t!("The Wi-Fi adapter cannot host on 5 GHz.").into()),
            _ if hosts => return Err(t!("The Wi-Fi adapter cannot host.").into()),
            _ => return Err(t!("No connection").into()),
        }
    }
}

pub fn host(name: &str, band: Band) -> Result<Hosting, String> {
    let mut kept = None;
    block_on(async {
        let bus = Connection::system().await.map_err(said)?;
        let device = adapter(&bus).await?;
        // Of itself NetworkManager takes a channel of 2.4 GHz.
        activate(&mut kept, bus, &device, &network_name(name), Some(band)).await.map(|_| ())
    })?;
    Ok((None, Box::new(kept.expect("it is active"))))
}

struct Looking {
    bus: Connection,
    device: OwnedObjectPath,
    asked: Option<Instant>,
}

impl Search for Looking {
    fn found(&mut self) -> Result<Vec<Place>, String> {
        block_on(async {
            if self.asked.is_none_or(|t| t.elapsed() > Duration::from_secs(6)) {
                self.asked = Some(Instant::now());
                // It refuses if it has just done that.
                let _ = self.bus.call_method(Some(NM), &self.device, Some(WIRELESS), "RequestScan", &(HashMap::<&str, Value>::new(),)).await;
            }
            let answer = self.bus.call_method(Some(NM), &self.device, Some(WIRELESS), "GetAllAccessPoints", &()).await.map_err(said)?;
            let points: Vec<OwnedObjectPath> = answer.body().deserialize().map_err(|e: zbus::Error| e.to_string())?;
            let mut all = Vec::new();
            for point in points {
                // It may be gone since.
                let Ok(name) = get::<Vec<u8>>(&self.bus, &point, POINT, "Ssid").await else { continue };
                let Ok(id) = String::from_utf8(name) else { continue };
                let Some(host) = id.strip_prefix(NETWORK) else { continue };
                all.push(Place { name: host.chars().filter(|c| !c.is_control()).collect(), id: id.clone(), hosts: true });
            }
            all.sort_by(|a, b| a.id.cmp(&b.id));
            all.dedup();
            Ok(all)
        })
    }
}

pub fn search() -> Result<Box<dyn Search>, String> {
    block_on(async {
        let bus = Connection::system().await.map_err(said)?;
        let device = adapter(&bus).await?;
        Ok(Box::new(Looking { bus, device, asked: None }) as Box<dyn Search>)
    })
}

pub fn join(id: &str) -> Result<Joined, String> {
    let mut kept = None;
    let at = block_on(async {
        let bus = Connection::system().await.map_err(said)?;
        let device = adapter(&bus).await?;
        let hold = activate(&mut kept, bus, &device, id, None).await?;
        // The host gave this device its address.
        let settings: OwnedObjectPath = get(&hold.bus, &hold.active, ACTIVE, "Dhcp4Config").await?;
        let options: HashMap<String, OwnedValue> = get(&hold.bus, &settings, "org.freedesktop.NetworkManager.DHCP4Config", "Options").await?;
        let host = ["dhcp_server_identifier", "routers"].iter().filter_map(|k| match &**options.get(*k)? {
            Value::Str(s) => s.split_whitespace().next()?.parse::<IpAddr>().ok(),
            _ => None,
        }).next().ok_or_else(|| t!("No connection").to_string())?;
        Ok::<_, String>(At::Address(SocketAddr::new(host, PORT)))
    })?;
    Ok((at, Box::new(kept.expect("it is active"))))
}
