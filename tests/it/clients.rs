//! Tests for the list of connected clients in `jff_wm::state`.

use std::os::unix::net::UnixStream;

use jff_wm::state::{connect_client, connected_clients, ClientState};
use smithay::reexports::wayland_server::Display;

#[test]
fn a_client_is_listed_while_it_is_connected() {
    let mut display = Display::<()>::new().unwrap();
    let (ours, theirs) = UnixStream::pair().unwrap();
    let client = connect_client(&mut display.handle(), ours, ClientState::default()).unwrap();
    assert!(connected_clients().contains(&client.id()));
    drop(theirs);
    display.dispatch_clients(&mut ()).unwrap();
    assert!(!connected_clients().contains(&client.id()));
}
