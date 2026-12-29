//! Which part of the system has what
use super::super::link::Way;
use super::{network, usb, Band, Hosting, Joined, Search};
use std::future::Future;

pub fn host(way: Way, name: &str, band: Band) -> Result<Hosting, String> {
    if way == Way::Usb { usb::host() } else { network::host(name, band) }
}

pub fn search(way: Way) -> Result<Box<dyn Search>, String> {
    if way == Way::Usb { usb::search() } else { network::search() }
}

pub fn join(way: Way, id: &str) -> Result<Joined, String> {
    if way == Way::Usb { usb::join(id) } else { network::join(id) }
}

/// For what ends a connection, which may happen in the middle of making one: a thread cannot wait for two things of zbus at once.
pub fn finish(what: impl Future + Send) {
    std::thread::scope(|s| {
        let _ = s.spawn(|| drop(zbus::block_on(what))).join();
    });
}
