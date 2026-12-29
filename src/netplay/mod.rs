//! Playing together from several devices. All of them emulate the same console (or the same ones: `consoles`), and only what the players press goes
//! from one to the other, for each step (a frame): `session` keeps them in step, `wire` is how it is sent.
//! One device is the host, which passes on what the others send.
// Some of it is only for tests, or for one system.
#![allow(dead_code)]

pub mod clock;
pub mod consoles;
pub mod device;
pub mod find;
pub mod identity;
pub mod link;
pub mod lobby;
pub mod near;
pub mod parcel;
pub mod play;
pub mod rules;
pub mod seats;
pub mod session;
#[cfg(test)]
mod trial;
pub mod versions;
pub mod wire;
