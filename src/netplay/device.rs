//! What netplay does with the core: runs it in step with others (`Emulated`), or lets it talk to them by itself (`Radio`).
use super::consoles::Consoles;
use super::link::{is_turn, Incoming, Link};
use super::session::{Machine, HOST};
use super::wire::{Event, Message, Pad, Reader, PACKET, SLOT_COUNT};
use crate::core::{state, Carrier, Core, PORTS, TO_ALL};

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

/// So much of the RAM is looked at after each step. All of it would take long enough for the frame to be late: a DS has 4 MB,
/// for which a phone needs some 10 ms.
const WINDOW: usize = 256 << 10;
/// The same for cores that do not say where their RAM is: only so often, as that takes a whole state
const SELDOM: u64 = 60;

/// Which part of so much RAM is looked at after this step. It moves on with each, and begins anew at the end.
fn window(size: usize, step: u64) -> std::ops::Range<usize> {
    let at = (step % size.div_ceil(WINDOW).max(1) as u64) as usize * WINDOW;
    at..(at + WINDOW).min(size)
}

/// See `Machine::run`.
pub fn mark(core: &Core, step: u64) -> u64 {
    // Of its RAM: some cores (mGBA) do not write the same state twice after they have been given one, though the
    // game goes on in the same way.
    let (data, size) = core.memory();
    let (data, size) = unsafe { (data(SYSTEM_RAM), size(SYSTEM_RAM)) };
    if !data.is_null() && size > 0 {
        let ram = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), size) };
        return crc32fast::hash(&ram[window(size, step)]) as u64;
    }
    // One that cannot be saved says nothing, on all devices.
    if step.is_multiple_of(SELDOM) { core.save_state().map_or(0, |state| crc32fast::hash(&state) as u64) } else { 0 }
}

impl Machine for Emulated<'_> {
    fn save(&mut self) -> Result<Vec<u8>, String> {
        self.consoles.map_or_else(|| self.core.save_state(), |c| c.save(self.core))
    }

    fn load(&mut self, state: &[u8]) -> Result<(), String> {
        self.consoles.map_or_else(|| self.core.restore(state), |c| c.load(self.core, state))
    }

    fn run(&mut self, pads: &[Pad; SLOT_COUNT], seen: bool, step: u64) -> u64 {
        if let Some(consoles) = self.consoles {
            return consoles.run(self.core, pads, step);
        }
        {
            let mut s = state();
            s.unseen = !seen;
            for (port, pad) in pads.iter().enumerate().take(PORTS) {
                (s.input.buttons[port], s.input.sticks[port], s.input.triggers[port], s.input.points[port]) = (pad.buttons, pad.sticks, pad.triggers, pad.point);
            }
        }
        self.core.run();
        state().unseen = false;
        mark(self.core, step)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_of_the_ram_is_looked_at() {
        for size in [1, 2048, WINDOW, WINDOW + 1, 4 << 20, (24 << 20) + 5] {
            let steps = size.div_ceil(WINDOW) as u64;
            let mut seen = 0;
            for step in 0..steps {
                let w = window(size, step);
                assert!(w.start == seen && w.end > w.start && w == window(size, step + steps));
                seen = w.end;
            }
            assert_eq!(seen, size);
        }
    }
}
