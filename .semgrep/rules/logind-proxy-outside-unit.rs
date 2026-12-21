// ruleid: logind-proxy-outside-unit
#[zbus::proxy(
    interface = "org.freedesktop.login1.Session",
    default_service = "org.freedesktop.login1"
)]
trait Session {
    #[zbus(property)]
    fn locked_hint(&self) -> zbus::Result<bool>;
}

// ruleid: logind-proxy-outside-unit
#[proxy(
    interface = "org.freedesktop.systemd1.Manager",
    default_service = "org.freedesktop.systemd1"
)]
trait Manager {
    fn stop_unit(&self, name: &str, mode: &str) -> zbus::Result<OwnedObjectPath>;
}

// ok: logind-proxy-outside-unit
#[zbus::proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
trait LoginManager {
    fn suspend(&self, interactive: bool) -> zbus::Result<()>;
}

struct FakeSession;

// ok: logind-proxy-outside-unit
#[zbus::interface(name = "org.freedesktop.login1.Session")]
impl FakeSession {
    #[zbus(property)]
    fn locked_hint(&self) -> bool {
        false
    }
}

// ruleid: logind-user-proxy-outside-unit
#[zbus::proxy(interface = "org.freedesktop.login1.User", default_service = "org.freedesktop.login1")]
trait User {
    #[zbus(property)]
    fn display(&self) -> zbus::Result<(String, OwnedObjectPath)>;
}

async fn hand_built(connection: &Connection, path: OwnedObjectPath) -> zbus::Result<bool> {
    // ruleid: logind-proxy-outside-unit
    let session = zbus::Proxy::new(
        connection,
        "org.freedesktop.login1",
        path.clone(),
        "org.freedesktop.login1.Session",
    )
    .await?;
    // ruleid: logind-proxy-outside-unit
    let built: zbus::Proxy<'_> = zbus::proxy::Builder::new(connection)
        .destination("org.freedesktop.login1")?
        .path(path)?
        .interface("org.freedesktop.login1.Session")?
        .build()
        .await?;
    // ruleid: logind-proxy-outside-unit
    let owned = zbus::Proxy::new_owned(
        connection.clone(),
        "org.freedesktop.login1",
        path.clone(),
        "org.freedesktop.login1.Session",
    )
    .await?;
    // ruleid: logind-proxy-outside-unit
    let typed = zbus::proxy::Builder::<zbus::Proxy<'_>>::new(connection)
        .path(path.clone())?
        .interface("org.freedesktop.login1.Session")?
        .build()
        .await?;
    session.get_property("LockedHint").await
}

async fn other(connection: &Connection) -> zbus::Result<()> {
    // ok: logind-proxy-outside-unit
    let manager = zbus::Proxy::new(
        connection,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )
    .await?;
    // ok: logind-proxy-outside-unit
    let rule = MatchRule::builder().interface("org.freedesktop.login1.Session")?.build();
    Ok(())
}
