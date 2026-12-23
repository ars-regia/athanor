fn by_name(bus: &Connection, args: &Variant) {
    bus.call_sync(
        Some(SYSTEMD),
        PATH,
        MANAGER,
        // ruleid: transient-unit-outside-client
        "StartTransientUnit",
        Some(args),
    );
}

async fn by_proxy(manager: &ManagerProxy<'_>) {
    manager
        // ruleid: transient-unit-outside-client
        .start_transient_unit("a.service", "fail", &[], &[])
        .await;
}

async fn through_the_client(client: &Client, info: &DesktopAppInfo) {
    // ok: transient-unit-outside-client
    client.launch(info, None).await;
}
