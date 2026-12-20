// ruleid: own-bus-name-outside-bus-api
const NAME: &str = "os.athanor.ControlCenter1";
// ruleid: own-bus-name-outside-bus-api
const PATH: &str = "/os/athanor/Osd1";

fn call(bus: &Bus) {
    // ruleid: own-bus-name-outside-bus-api
    bus.call(SHELLD, "/os/athanor/Notifications1", "os.athanor.Notifications1", "List");
}

// ok: own-bus-name-outside-bus-api
const UNIT: &str = "os.athanor.Osd";

// ok: own-bus-name-outside-bus-api
const ERROR: &str = "os.athanor.ControlCenter1.Error.Failed";

// ok: own-bus-name-outside-bus-api
const COMMAND: &str = "busctl --user call os.athanor.ControlCenter1 /os/athanor/ControlCenter1";

// ok: own-bus-name-outside-bus-api
use athanor_bus_api::control_center1::{NAME as CONTROL_CENTER, PATH as CONTROL_CENTER_PATH};
