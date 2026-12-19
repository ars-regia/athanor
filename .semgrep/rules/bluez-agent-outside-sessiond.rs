pub fn new(_start: &Start) -> Option<Box<dyn Module>> {
    let services = bridge::services()?;
    // ruleid: bluez-agent-outside-sessiond
    services.register_bluetooth_agent();
    // ruleid: bluez-agent-outside-sessiond
    services.register_bluetooth_guest_agent();
    // ruleid: bluez-agent-outside-sessiond
    let default = BluetoothCommand::RegisterAgent;
    // ruleid: bluez-agent-outside-sessiond
    let guest = bluetooth::BluetoothCommand::RegisterGuestAgent;
    services.bluetooth.1.send(default).ok();
    services.bluetooth.1.send(guest).ok();
    // ruleid: bluez-agent-outside-sessiond
    commands.send(BluetoothCommand::Pair(path)).ok();
    // ok: bluez-agent-outside-sessiond
    let pairing = matches!(command, BluetoothCommand::Pair(_));
    None
}

async fn register(connection: &Connection, path: &ObjectPath<'_>) -> zbus::Result<()> {
    connection
        .call_method(
            Some("org.bluez"),
            "/org/bluez",
            // ruleid: bluez-agent-outside-sessiond
            Some("org.bluez.AgentManager1"),
            "RequestDefaultAgent",
            &(path,),
        )
        .await?;
    Ok(())
}

// ruleid: bluez-agent-outside-sessiond
#[zbus::proxy(interface = "org.bluez.AgentManager1", default_service = "org.bluez")]
trait AgentManager {
    fn register_agent(&self, agent: &ObjectPath<'_>, capability: &str) -> zbus::Result<()>;
}

async fn open(adapter: &Proxy<'_>) -> zbus::Result<()> {
    // ruleid: bluez-agent-outside-sessiond
    let body = ("org.bluez.Adapter1", "Pairable", Variant::from(true));
    adapter.call_method("Set", &body).await?;
    // ruleid: bluez-agent-outside-sessiond
    adapter.set_pairable(true).await
}

fn shown(state: &BluetoothState, props: &HashMap<String, OwnedValue>) -> bool {
    // ok: bluez-agent-outside-sessiond
    let pairable = props::get_bool(props, "Pairable").unwrap_or(false);
    // ok: bluez-agent-outside-sessiond
    pairable && state.pairable
}

async fn pair(connection: &Connection, device: ObjectPath<'_>) -> zbus::Result<()> {
    // ok: bluez-agent-outside-sessiond
    connection
        .call_method(
            Some("os.athanor.Agents1"),
            "/os/athanor/Agents1",
            Some("os.athanor.Agents1"),
            "PairDevice",
            &(device,),
        )
        .await?;
    // ok: bluez-agent-outside-sessiond
    network.send(NetworkCommand::RegisterAgent).ok();
    Ok(())
}
