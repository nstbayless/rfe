//! What netplay does with the core: runs it in step with others (`Emulated`), or lets it talk to them by itself (`Radio`).
use super::consoles::Consoles;
use super::link::{is_turn, Incoming, Link};
use super::session::{Machine, HOST};
use super::wire::{Event, Message, Pad, Reader, PACKET, SLOT_COUNT};
use crate::core::{state, Carrier, Core, PORTS, TO_ALL};
use sha1::{Digest, Sha1};

/// RETRO_MEMORY_SYSTEM_RAM
const SYSTEM_RAM: std::ffi::c_uint = 2;

/// The console of `Session`
pub struct Emulated<'a> {
    pub core: &'a Core,
    /// See `Machine::settles`.
    pub settles: bool,
    /// If there is one for each client
    pub consoles: Option<&'a Consoles>,
}

/// See `Machine::happen`.
pub fn happen(core: &Core, event: &Event) {
    match event {
        Event::Reset => core.reset(),
        // See `State::rolls_back`: this is asked for with each state.
        Event::Tune(rollback, _) => state().rolls_back = *rollback > 0,
        Event::Option(key, value) => state().choose_option(key, Some(value)),
        _ => {}
    }
}

fn hash(core: &Core) -> u64 {
    let short = |data: &[u8]| u64::from_le_bytes(Sha1::digest(data)[..8].try_into().expect("it has 20"));
    // Of its RAM: some cores (mGBA) do not write the same state twice after they have been given one, though the
    // game goes on in the same way.
    let (data, size) = core.memory();
    let (data, size) = unsafe { (data(SYSTEM_RAM), size(SYSTEM_RAM)) };
    if !data.is_null() && size > 0 {
        return short(unsafe { std::slice::from_raw_parts(data.cast(), size) });
    }
    // One that cannot be saved says nothing, on all devices.
    core.save_state().map_or(0, |state| short(&state))
}

impl Machine for Emulated<'_> {
    fn save(&mut self) -> Result<Vec<u8>, String> {
        self.consoles.map_or_else(|| self.core.save_state(), |c| c.save(self.core))
    }

    fn load(&mut self, state: &[u8]) -> Result<(), String> {
        self.consoles.map_or_else(|| self.core.restore(state), |c| c.load(self.core, state))
    }

    fn run(&mut self, pads: &[Pad; SLOT_COUNT], seen: bool) {
        if let Some(consoles) = self.consoles {
            return consoles.run(self.core, pads);
        }
        {
            let mut s = state();
            s.unseen = !seen;
            for (port, pad) in pads.iter().enumerate().take(PORTS) {
                (s.input.buttons[port], s.input.sticks[port], s.input.points[port]) = (pad.buttons, pad.sticks, pad.point);
            }
        }
        self.core.run();
        state().unseen = false;
    }

    fn hash(&mut self) -> u64 {
        match self.consoles {
            None => hash(self.core),
            Some(c) => c.each(self.core, hash).unwrap_or_default().into_iter().fold(0, |all, h| all.rotate_left(7) ^ h),
        }
    }

    fn settles(&self) -> bool {
        self.settles
    }

    fn happen(&mut self, event: &Event) {
        match self.consoles {
            None => happen(self.core, event),
            Some(c) => c.happen(self.core, event),
        }
    }
}

/// Carries the core's own packets, as the DS' wireless play does. Clients only know the host, which passes on what is for
/// others.
pub struct Radio {
    pub link: Link,
    pub me: u8,
    pub others: Vec<u8>,
    /// Those that left, for `Core::lost_player`
    pub gone: Vec<u8>,
    /// How many came and went
    pub packets: (u64, u64),
    /// What came that is not for the core
    pub besides: Vec<(u8, Message)>,
    /// What came before the game began
    pub early: Vec<(u8, Message)>,
}

impl Radio {
    pub fn new(link: Link, me: u8, others: Vec<u8>) -> Radio {
        Radio { link, me, others, gone: Vec::new(), packets: (0, 0), besides: Vec::new(), early: Vec::new() }
    }

    fn pass_on(&mut self, from: u16, to: u16, flags: u8, data: &[u8]) {
        for id in self.others.clone() {
            if id as u16 != from && (to == TO_ALL || to == id as u16) {
                self.link.send_packet(id, [from, to], flags, data);
            }
        }
    }
}

impl Carrier for Radio {
    fn send(&mut self, flags: u8, data: &[u8], to: u16) {
        self.packets.1 += 1;
        if self.me == HOST {
            self.pass_on(HOST as u16, to, flags, data);
        } else {
            self.link.send_packet(HOST, [self.me as u16, to], flags, data);
        }
    }

    fn receive(&mut self) -> Vec<(u16, Vec<u8>)> {
        let mut all = Vec::new();
        let early = std::mem::take(&mut self.early).into_iter().map(|(from, m)| Incoming::Message(from, m));
        for incoming in early.chain(self.link.receive()) {
            match incoming {
                Incoming::Message(peer, m) if !is_turn(&m) && m.parts.iter().any(|p| p.kind == PACKET) => {
                    for part in m.parts.iter().filter(|p| p.kind == PACKET) {
                        let mut r = Reader(&part.data);
                        let (Some(from), Some(to), Some(flags)) = (r.u16(), r.u16(), r.u8()) else { continue };
                        if self.me == HOST {
                            // Nobody speaks for others.
                            if from != peer as u16 {
                                continue;
                            }
                            self.pass_on(from, to, flags, r.0);
                        }
                        if to == TO_ALL || to == self.me as u16 {
                            self.packets.0 += 1;
                            all.push((from, r.0.to_vec()));
                        }
                    }
                }
                Incoming::Message(peer, m) if !is_turn(&m) => self.besides.push((peer, m)),
                Incoming::Gone(id) => {
                    self.others.retain(|o| *o != id);
                    self.gone.push(id);
                }
                _ => {}
            }
        }
        all
    }
}

/// The core has it, but others look into it as well.
impl Carrier for std::sync::Arc<std::sync::Mutex<Radio>> {
    fn send(&mut self, flags: u8, data: &[u8], to: u16) {
        self.lock().unwrap_or_else(|e| e.into_inner()).send(flags, data, to);
    }

    fn receive(&mut self) -> Vec<(u16, Vec<u8>)> {
        self.lock().unwrap_or_else(|e| e.into_inner()).receive()
    }
}
