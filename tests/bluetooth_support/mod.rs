//! Hermetic mock-BlueZ (`TestBus`) integration tests for `CORE-012b` Slice 1 (`OuroSystem#14`):
//! `GetManagedObjects` projection, `InterfacesAdded`/`Removed`, adapter hot-unplug clearing
//! devices, `AlreadyConnected` -> `Ok`, `NotConnected` -> `Ok`, `InProgress` -> `Busy`,
//! `Blocked` -> soft-block error without `/dev/rfkill` write, `CallTimeout::Ms(connect_timeout_ms)`,
//! `DiscoveryGuard` drop calling `StopDiscovery`, 5 000 RSSI storm coalesced & dropped when no
//! guard exists, `Unstable` flap detector over live signals, 4 exact match rules, and calling
//! context (`Exec::serial`/`blocking` vs `async_spawn` -> `Reentrant`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ouro_ipc::Props;
use ouro_system::bluetooth::{InterfaceMap, ManagedObjects};

use zbus::object_server::SignalEmitter;
use zbus::{OwnedObjectPath, OwnedVariant, Variant};

pub fn run_async<F: std::future::Future<Output = ()> + Send + 'static>(
    exec: &ouro_runtime::Exec,
    fut: F,
) {
    exec.async_spawn("bt-test-async", fut)
        .wait()
        .expect("async test step");
}

pub fn owned_str(s: &str) -> OwnedVariant {
    OwnedVariant::try_from(Variant::from(s.to_owned())).expect("string variant")
}

pub fn owned_bool(b: bool) -> OwnedVariant {
    OwnedVariant::try_from(Variant::from(b)).expect("bool variant")
}

pub fn owned_u8(v: u8) -> OwnedVariant {
    OwnedVariant::try_from(Variant::from(v)).expect("u8 variant")
}

pub fn owned_str_vec(items: &[&str]) -> OwnedVariant {
    let vec: Vec<String> = items.iter().map(|&s| s.to_owned()).collect();
    OwnedVariant::try_from(Variant::from(vec)).expect("vec<string> variant")
}

#[derive(Default)]
pub struct MockBluezState {
    pub objects: ManagedObjects,
    pub block_power_on: bool,
    pub powered: bool,
    pub discovering: bool,
    pub discovery_filter_calls: usize,
    pub start_discovery_calls: usize,
    pub stop_discovery_calls: usize,
    pub connect_mode: ConnectMode,
    pub connect_profile_uuids: Vec<String>,
    pub disconnect_not_connected: bool,
    pub pair_called: usize,
    pub cancel_pairing_does_not_exist: bool,
    pub trusted_updates: Vec<bool>,
    pub removed_devices: Vec<String>,
}

#[derive(Clone, Copy, Default)]
pub enum ConnectMode {
    #[default]
    Ok,
    AlreadyConnected,
    InProgress,
    Hang,
}

pub struct MockObjectManager {
    pub state: Arc<Mutex<MockBluezState>>,
}

#[zbus::interface(name = "org.freedesktop.DBus.ObjectManager")]
impl MockObjectManager {
    fn get_managed_objects(&self) -> ManagedObjects {
        self.state.lock().expect("state lock").objects.clone()
    }

    #[zbus(signal)]
    pub async fn interfaces_added(
        emitter: &SignalEmitter<'_>,
        object: OwnedObjectPath,
        interfaces: InterfaceMap,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn interfaces_removed(
        emitter: &SignalEmitter<'_>,
        object: OwnedObjectPath,
        interfaces: Vec<String>,
    ) -> zbus::Result<()>;
}

pub struct MockAdapter1 {
    pub state: Arc<Mutex<MockBluezState>>,
}

#[zbus::interface(name = "org.bluez.Adapter1")]
impl MockAdapter1 {
    #[zbus(property)]
    fn powered(&self) -> bool {
        self.state.lock().expect("state lock").powered
    }

    #[zbus(property)]
    fn set_powered(&self, val: bool) -> zbus::fdo::Result<()> {
        let mut st = self.state.lock().expect("state lock");
        if val && st.block_power_on {
            return Err(zbus::fdo::Error::Failed("blocked".into()));
        }
        st.powered = val;
        Ok(())
    }

    #[zbus(property)]
    fn power_state(&self) -> String {
        let st = self.state.lock().expect("state lock");
        if st.block_power_on {
            "off-blocked".to_owned()
        } else if st.powered {
            "on".to_owned()
        } else {
            "off".to_owned()
        }
    }

    #[zbus(property)]
    fn discovering(&self) -> bool {
        self.state.lock().expect("state lock").discovering
    }

    fn set_discovery_filter(&self, _filter: Props) -> zbus::fdo::Result<()> {
        self.state
            .lock()
            .expect("state lock")
            .discovery_filter_calls += 1;
        Ok(())
    }

    fn start_discovery(&self) -> zbus::fdo::Result<()> {
        let mut st = self.state.lock().expect("state lock");
        st.discovering = true;
        st.start_discovery_calls += 1;
        Ok(())
    }

    fn stop_discovery(&self) -> zbus::fdo::Result<()> {
        let mut st = self.state.lock().expect("state lock");
        st.discovering = false;
        st.stop_discovery_calls += 1;
        Ok(())
    }

    fn remove_device(&self, device: OwnedObjectPath) -> zbus::fdo::Result<()> {
        let mut st = self.state.lock().expect("state lock");
        st.removed_devices.push(device.as_str().to_owned());
        st.objects.remove(&device);
        Ok(())
    }
}

pub struct BlockedAdapter1;

#[zbus::interface(name = "org.bluez.Adapter1")]
impl BlockedAdapter1 {
    #[zbus(property)]
    fn powered(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn set_powered(&self, _val: bool) -> Result<(), BluezErr> {
        Err(BluezErr::Blocked("Blocked through rfkill".into()))
    }
}

pub struct MockDevice1 {
    pub state: Arc<Mutex<MockBluezState>>,
}

#[zbus::interface(name = "org.bluez.Device1")]
impl MockDevice1 {
    #[zbus(property)]
    fn trusted(&self) -> bool {
        self.state
            .lock()
            .expect("state lock")
            .trusted_updates
            .last()
            .copied()
            .unwrap_or(false)
    }

    #[zbus(property)]
    fn set_trusted(&self, val: bool) -> zbus::fdo::Result<()> {
        self.state
            .lock()
            .expect("state lock")
            .trusted_updates
            .push(val);
        Ok(())
    }

    async fn connect(&self) -> Result<(), BluezErr> {
        let mode = self.state.lock().expect("state lock").connect_mode;
        match mode {
            ConnectMode::Ok => Ok(()),
            ConnectMode::AlreadyConnected => Err(BluezErr::AlreadyConnected("already".into())),
            ConnectMode::InProgress => Err(BluezErr::InProgress("busy".into())),
            ConnectMode::Hang => {
                tokio::time::sleep(Duration::from_secs(10)).await;
                Ok(())
            }
        }
    }

    async fn connect_profile(&self, uuid: String) -> Result<(), BluezErr> {
        let mode = {
            let mut st = self.state.lock().expect("state lock");
            st.connect_profile_uuids.push(uuid);
            st.connect_mode
        };
        match mode {
            ConnectMode::Ok => Ok(()),
            ConnectMode::AlreadyConnected => Err(BluezErr::AlreadyConnected("already".into())),
            ConnectMode::InProgress => Err(BluezErr::InProgress("busy".into())),
            ConnectMode::Hang => {
                tokio::time::sleep(Duration::from_secs(10)).await;
                Ok(())
            }
        }
    }

    fn disconnect(&self) -> Result<(), BluezErr> {
        if self
            .state
            .lock()
            .expect("state lock")
            .disconnect_not_connected
        {
            return Err(BluezErr::NotConnected("not connected".into()));
        }
        Ok(())
    }

    fn pair(&self) -> Result<(), BluezErr> {
        self.state.lock().expect("state lock").pair_called += 1;
        Ok(())
    }

    fn cancel_pairing(&self) -> Result<(), BluezErr> {
        if self
            .state
            .lock()
            .expect("state lock")
            .cancel_pairing_does_not_exist
        {
            return Err(BluezErr::DoesNotExist("none".into()));
        }
        Ok(())
    }
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.bluez.Error")]
pub enum BluezErr {
    #[zbus(error)]
    ZBus(zbus::Error),
    AlreadyConnected(String),
    NotConnected(String),
    InProgress(String),
    Blocked(String),
    DoesNotExist(String),
}

pub fn sample_initial_objects() -> ManagedObjects {
    let mut objects: ManagedObjects = HashMap::new();

    let mut adapter_props: Props = HashMap::new();
    adapter_props.insert("Powered".to_owned(), owned_bool(true));
    adapter_props.insert("PowerState".to_owned(), owned_str("on"));
    adapter_props.insert("Discovering".to_owned(), owned_bool(false));
    let mut adapter_ifaces: InterfaceMap = HashMap::new();
    adapter_ifaces.insert("org.bluez.Adapter1".to_owned(), adapter_props);
    objects.insert(
        OwnedObjectPath::try_from("/org/bluez/hci0").expect("hci0"),
        adapter_ifaces,
    );

    let mut dev_props: Props = HashMap::new();
    dev_props.insert("Address".to_owned(), owned_str("AA:BB:CC:DD:EE:01"));
    dev_props.insert("Name".to_owned(), owned_str("Pixel Buds"));
    dev_props.insert("Alias".to_owned(), owned_str("Pixel Buds"));
    dev_props.insert("Icon".to_owned(), owned_str("audio-headphones"));
    dev_props.insert("Paired".to_owned(), owned_bool(true));
    dev_props.insert("Trusted".to_owned(), owned_bool(false));
    dev_props.insert("Connected".to_owned(), owned_bool(false));
    dev_props.insert("ServicesResolved".to_owned(), owned_bool(true));
    dev_props.insert(
        "UUIDs".to_owned(),
        owned_str_vec(&["0000110b-0000-1000-8000-00805f9b34fb"]),
    );
    let mut bat_props: Props = HashMap::new();
    bat_props.insert("Percentage".to_owned(), owned_u8(72));
    let mut dev_ifaces: InterfaceMap = HashMap::new();
    dev_ifaces.insert("org.bluez.Device1".to_owned(), dev_props);
    dev_ifaces.insert("org.bluez.Battery1".to_owned(), bat_props);
    objects.insert(
        OwnedObjectPath::try_from("/org/bluez/hci0/dev_AA_BB_CC_DD_EE_01").expect("dev"),
        dev_ifaces,
    );

    objects
}
