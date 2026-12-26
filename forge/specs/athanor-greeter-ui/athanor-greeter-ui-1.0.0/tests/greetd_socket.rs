//! greetd names its socket to its greeter in GREETD_SOCK. A binary of one test, since the
//! variable belongs to the whole process.

use std::path::Path;

use athanor_greeter_ui::auth::greetd_socket;

#[test]
fn the_socket_is_the_one_greetd_names() {
    std::env::remove_var("GREETD_SOCK");
    assert_eq!(greetd_socket(), Path::new("/run/greetd.sock"));
    std::env::set_var("GREETD_SOCK", "/run/greetd-7.sock");
    assert_eq!(greetd_socket(), Path::new("/run/greetd-7.sock"));
}
