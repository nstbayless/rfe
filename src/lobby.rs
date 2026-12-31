//! Who plays with what. In big picture mode every player goes through the steps of `Step` with
//! their own gamepad; the desktop window sets the same things from a table.
use crate::input::{Host, Kind, Layout, Player, Source};
use crate::multitap::{Pad, Socket};
use crate::mappings::{mappings, Mapping, CUSTOM};
use crate::setup::{Layouts, PadType, Setup};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Step {
    Port,
    /// Only if there is a choice, and nobody else in this port has made it
    Type,
    Mapping,
    Ready,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Press {
    Up,
    Down,
    Left,
    Right,
    Accept,
    /// The same, except while changing buttons
    Finish,
    Back,
    /// Select or the top button
    Customize,
    Delete,
    /// The left button, mostly: to test inputs with. Customize does it too where there is nothing to customize.
    Test,
    Other,
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Nothing,
    /// Which sounds suit: something was chosen, moved, or given up
    Confirmed,
    Moved,
    Cancelled,
    Start,
}

#[derive(Clone)]
pub struct Seat {
    pub host: Host,
    pub port: usize,
    pub step: Step,
    pub mappings: Vec<Mapping>,
    pub mapping: usize,
    /// While they change what their buttons do, in the mapping step
    pub edit: Option<Edit>,
}

#[derive(Clone, Default)]
pub struct Edit {
    /// Of `PadType::targets`, or the one after them, which restores the defaults
    pub line: usize,
    /// Since when the next button pressed is the one for this line
    pub waiting: Option<Instant>,
    pub problem: String,
}

impl Seat {
    pub fn mapping(&self) -> &Mapping {
        &self.mappings[self.mapping]
    }
}

pub struct Lobby {
    /// What everyone presses only lights up.
    pub testing: bool,
    pub setup: Setup,
    pub layouts: Layouts,
    /// In the order they came
    pub seats: Vec<Seat>,
    /// What is in each port, of `Setup::ports`
    pub types: Vec<usize>,
    /// Which of `Setup::taps` is used once there are too many players for the sockets
    pub tap: usize,
    /// The one that was chosen, or else the usual one; not the same if it has no room for everyone.
    wanted_tap: usize,
    /// In netplay, what players at other devices have: their ports, and what is plugged in there, once they know
    pub others: Vec<(usize, Option<usize>)>,
    /// The multitap is chosen here, not at another device.
    pub leads: bool,
    /// Others wait for this device: no single press leaves the setup.
    pub holds_out: bool,
}

/// What is plugged in where, for the core
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plugged {
    /// The core's ports, and its number for what is there: 0 for nothing
    pub devices: Vec<(usize, u32)>,
    /// Options of the core that say the rest
    pub options: Vec<(String, String)>,
    /// The multitap, if one is used
    pub tap: Option<&'static str>,
}

impl Lobby {
    pub fn new(setup: Setup, layouts: Layouts) -> Lobby {
        Lobby { testing: false, types: vec![0; setup.ports.len()], tap: setup.tap, wanted_tap: setup.tap, setup, layouts, seats: Vec::new(), others: Vec::new(), leads: true, holds_out: false }
    }

    pub fn pad(&self, port: usize) -> &PadType {
        &self.setup.ports[port][self.types[port]]
    }

    pub fn seat(&self, id: u32) -> Option<usize> {
        self.seats.iter().position(|s| s.host.id == id)
    }

    /// Everyone who plays at this console, here or elsewhere
    fn count(&self) -> usize {
        self.seats.len() + self.others.len()
    }

    /// The ports that somebody has, each as often as somebody does
    fn used(&self) -> impl Iterator<Item = usize> + '_ {
        self.seats.iter().map(|s| s.port).chain(self.others.iter().map(|o| o.0))
    }

    fn free_port(&self, open: usize) -> usize {
        // With more players than ports, whichever has the fewest
        (0..open).min_by_key(|p| self.used().filter(|u| u == p).count()).unwrap_or(0)
    }

    /// In netplay: what the others have now. `tap`: the multitap, if that is chosen elsewhere. True: something is different.
    pub fn agree(&mut self, others: Vec<(usize, Option<usize>)>, tap: Option<usize>) -> bool {
        let others: Vec<_> = others.into_iter().filter(|o| o.0 < self.types.len()).collect();
        self.leads = tap.is_none();
        let tap = tap.filter(|t| *t < self.setup.taps.len()).unwrap_or(self.wanted_tap);
        if (&others, tap) == (&self.others, self.wanted_tap) {
            return false;
        }
        (self.others, self.wanted_tap) = (others, tap);
        self.settle(self.count());
        for (port, kind) in self.others.clone() {
            let decided = self.seats.iter().any(|s| s.port == port && s.step > Step::Type);
            if let Some(kind) = kind.filter(|k| !decided && *k != self.types[port]) {
                self.set_type(port, kind);
            }
        }
        true
    }

    /// What the players here have, for the other devices
    pub fn taken(&self, ready: bool) -> crate::netplay::seats::Taken {
        let ports = self.seats.iter().map(|s| (s.port, (s.step > Step::Type || self.setup.ports[s.port].len() < 2).then_some(self.types[s.port]))).collect();
        crate::netplay::seats::Taken { console: None, ports, tap: self.tap, ready }
    }

    /// As it was agreed on: the same everywhere
    pub fn conclude(&mut self, ports: &[(usize, Option<usize>)], tap: usize) {
        self.set_tap(tap.min(self.setup.taps.len().saturating_sub(1)));
        for (port, kind) in ports {
            if *port >= self.types.len() {
                continue;
            }
            if let Some(kind) = kind.filter(|k| *k != self.types[*port]) {
                self.set_type(*port, kind);
            }
        }
    }

    /// Is a multitap needed for this many players?
    fn needs_tap(&self, players: usize) -> bool {
        !self.setup.taps.is_empty() && (players > self.setup.sockets || self.used().any(|p| p >= self.setup.sockets))
    }

    pub fn tapped(&self) -> bool {
        self.needs_tap(self.count())
    }

    /// Those of `Setup::taps` with room for this many players, or else the largest
    fn fitting_taps(&self, players: usize) -> Vec<usize> {
        let most = self.setup.taps.iter().map(|t| t.players).max().unwrap_or(0);
        (0..self.setup.taps.len()).filter(|i| self.setup.taps[*i].players >= players.min(most)).collect()
    }

    /// The multitaps to choose from now
    pub fn tap_choices(&self) -> Vec<usize> {
        if self.tapped() { self.fitting_taps(self.count()) } else { Vec::new() }
    }

    pub fn choosing_tap(&self) -> bool {
        self.leads && self.tap_choices().len() > 1
    }

    /// What is in the console's sockets now
    pub fn sockets(&self) -> Vec<Socket> {
        match self.tapped() {
            true => self.setup.taps[self.tap].sockets(&self.setup.system),
            false => (0..self.open()).map(Socket::pad).collect(),
        }
    }

    /// Nobody else fits, but with a multitap, or a larger one, there would be this port.
    pub fn next_port(&self) -> Option<usize> {
        let open = self.open();
        (open < self.most_players() && (0..open).all(|p| self.used().any(|u| u == p))).then_some(open)
    }

    /// How many can play at most without sharing
    pub fn most_players(&self) -> usize {
        self.types.len()
    }

    fn open_for(&self, players: usize) -> usize {
        if self.needs_tap(players) { self.setup.taps[self.tap].players.min(self.types.len()) } else { self.setup.sockets }
    }

    /// How many ports there are to play at now
    pub fn open(&self) -> usize {
        self.open_for(self.count())
    }

    /// The number of players has changed, or the multitap that is wanted. Nobody can stay in a port
    /// that is no longer there.
    fn settle(&mut self, players: usize) {
        let fitting = self.fitting_taps(players);
        self.tap = if fitting.contains(&self.wanted_tap) { self.wanted_tap } else { fitting.first().copied().unwrap_or(0) };
        let open = self.open();
        for at in 0..self.seats.len() {
            if self.seats[at].port >= open {
                self.seats[at].port = self.free_port(open);
                self.renew_same(at);
            }
        }
    }

    pub fn set_tap(&mut self, tap: usize) {
        self.wanted_tap = tap;
        self.settle(self.count());
    }

    pub fn join(&mut self, host: Host) -> usize {
        let players = self.count() + 1;
        self.settle(players);
        let port = self.free_port(self.open_for(players));
        self.seats.push(Seat { host, port, step: Step::Port, mappings: Vec::new(), mapping: 0, edit: None });
        self.renew(self.seats.len() - 1);
        self.seats.len() - 1
    }

    /// What the player can choose from has changed.
    fn renew(&mut self, at: usize) {
        let (port, model) = (self.seats[at].port, self.seats[at].host.model);
        let custom = self.layouts.get(&self.setup.system, self.pad(port), model);
        let (all, best) = mappings(&self.setup.system, model, self.pad(port), custom);
        (self.seats[at].mappings, self.seats[at].mapping) = (all, best);
    }

    /// The same, keeping to the mapping they have if it is still there
    fn renew_same(&mut self, at: usize) {
        let before = self.seats[at].mapping().name.clone();
        self.renew(at);
        if let Some(same) = self.seats[at].mappings.iter().position(|m| m.name == before) {
            self.seats[at].mapping = same;
        }
    }

    fn type_is_decided(&self, port: usize, by_others_than: usize) -> bool {
        self.setup.ports[port].len() < 2 || self.seats.iter().enumerate().any(|(i, s)| i != by_others_than && s.port == port && s.step > Step::Type) || self.others.iter().any(|o| o.0 == port && o.1.is_some())
    }

    fn accept(&mut self, at: usize) -> Outcome {
        let (step, port) = (self.seats[at].step, self.seats[at].port);
        self.seats[at].step = match step {
            Step::Port if !self.type_is_decided(port, at) => Step::Type,
            Step::Port | Step::Type => {
                self.renew(at);
                Step::Mapping
            }
            Step::Mapping => Step::Ready,
            Step::Ready if self.ready() => return Outcome::Start,
            Step::Ready => return Outcome::Nothing,
        };
        if step == Step::Type {
            // That was decided for the others in this port too.
            for i in 0..self.seats.len() {
                if self.seats[i].port == port && self.seats[i].step == Step::Type {
                    self.renew(i);
                    self.seats[i].step = Step::Mapping;
                }
            }
        }
        Outcome::Confirmed
    }

    pub fn ready(&self) -> bool {
        !self.seats.is_empty() && self.seats.iter().all(|s| s.step == Step::Ready)
    }

    /// Has anyone confirmed their slot? From then on it takes more than a press to leave the setup.
    pub fn is_settled(&self) -> bool {
        self.seats.iter().any(|s| s.step > Step::Port)
    }

    /// Does going back leave the setup, if it is this gamepad that does? Among several, those who have
    /// joined only give up their own place.
    pub fn is_way_out(&self, id: u32) -> bool {
        !self.setup.in_game && !self.holds_out && !self.is_settled() && (self.seat(id).is_none() || self.seats.len() == 1)
    }

    /// Whoever opens this during a game wants to change their buttons: only they are taken back to that.
    pub fn opened_by(&mut self, id: u32) {
        if let Some(seat) = self.seats.iter_mut().find(|s| s.host.id == id && s.step == Step::Ready) {
            seat.step = Step::Mapping;
        }
    }

    pub fn press(&mut self, host: &Host, press: Press) -> Outcome {
        let Some(at) = self.seat(host.id) else {
            let at = self.join(host.clone());
            return if matches!(press, Press::Accept | Press::Finish) { self.accept(at) } else { Outcome::Confirmed };
        };
        if self.seats[at].edit.is_some() {
            return self.edit(at, press);
        }
        // The buttons on a touch screen are the emulated ones: there is nothing to change or to try.
        if host.model.kind == Kind::Touch && matches!(press, Press::Customize | Press::Test | Press::Delete) {
            return Outcome::Nothing;
        }
        let port = self.seats[at].port;
        let turn = |now: usize, count: usize| (now + if press == Press::Right { 1 } else { count - 1 }) % count;
        match (press, self.seats[at].step) {
            (Press::Accept | Press::Finish, _) => return self.accept(at),
            (Press::Back, Step::Port) => {
                self.seats.remove(at);
                self.settle(self.count());
            }
            (Press::Back, Step::Type) => self.seats[at].step = Step::Port,
            (Press::Back, Step::Mapping) => self.seats[at].step = if self.type_is_decided(port, at) { Step::Port } else { Step::Type },
            (Press::Back, Step::Ready) => self.seats[at].step = Step::Mapping,
            (Press::Left | Press::Right, Step::Port) if self.open() > 1 => {
                self.seats[at].port = turn(port, self.open());
                return Outcome::Moved;
            }
            (Press::Left | Press::Right, Step::Ready) if self.choosing_tap() => {
                let choices = self.tap_choices();
                let now = choices.iter().position(|t| *t == self.tap).unwrap_or(0);
                self.set_tap(choices[turn(now, choices.len())]);
                return Outcome::Moved;
            }
            (Press::Left | Press::Right, Step::Type) => {
                self.types[port] = turn(self.types[port], self.setup.ports[port].len());
                return Outcome::Moved;
            }
            (Press::Left | Press::Right, Step::Mapping) if self.seats[at].mappings.len() > 1 => {
                self.seats[at].mapping = turn(self.seats[at].mapping, self.seats[at].mappings.len());
                return Outcome::Moved;
            }
            (Press::Customize, Step::Ready) | (Press::Test, _) => {
                self.testing = true;
                return Outcome::Confirmed;
            }
            (Press::Customize, Step::Mapping) => {
                self.seats[at].edit = Some(Edit::default());
                return Outcome::Confirmed;
            }
            _ => return Outcome::Nothing,
        }
        Outcome::Cancelled
    }

    /// While this player changes what their buttons do
    fn edit(&mut self, at: usize, press: Press) -> Outcome {
        let targets = &self.pad(self.seats[at].port).targets;
        let (count, line) = (targets.len(), self.seats[at].edit.as_ref().map_or(0, |e| e.line));
        let target = targets.get(line).map(|t| t.0);
        let Some(edit) = &mut self.seats[at].edit else { return Outcome::Nothing };
        match (press, target) {
            (Press::Up, _) => edit.line = (line + count) % (count + 1),
            (Press::Down, _) => edit.line = (line + 1) % (count + 1),
            (Press::Accept, Some(_)) => edit.waiting = Some(Instant::now()),
            (Press::Accept, None) => self.keep(at, None),
            (Press::Customize | Press::Delete | Press::Test, Some(target)) => {
                let mut layout = self.seats[at].mapping().layout.clone();
                layout[target].clear();
                self.keep(at, Some(&layout));
            }
            (Press::Back | Press::Finish, _) => self.seats[at].edit = None,
            _ => return Outcome::Nothing,
        }
        match press {
            Press::Up | Press::Down => Outcome::Moved,
            Press::Back => Outcome::Cancelled,
            _ => Outcome::Confirmed,
        }
    }

    fn keep(&mut self, at: usize, layout: Option<&Layout>) {
        let problem = self.set_custom(at, layout).err().unwrap_or_default();
        if let Some(edit) = &mut self.seats[at].edit {
            (edit.waiting, edit.problem) = (None, problem);
        }
    }

    /// The button this player was asked for. It is added to the line's, and no longer does what it
    /// did before.
    pub fn bind(&mut self, at: usize, new: Source) {
        let line = self.seats[at].edit.as_ref().map_or(0, |e| e.line);
        let Some(target) = self.pad(self.seats[at].port).targets.get(line).map(|t| t.0) else { return };
        let mut layout = self.seats[at].mapping().layout.clone();
        if !layout[target].contains(&new) {
            layout.iter_mut().for_each(|sources| sources.retain(|s| *s != new));
            layout[target].push(new);
        }
        self.keep(at, Some(&layout));
    }

    /// Those that were unplugged lose their place, and some turn out to have more buttons than they
    /// said. Returns whether anything changed.
    pub fn update(&mut self, there: &[Host]) -> bool {
        let before = self.seats.len();
        self.seats.retain(|s| there.iter().any(|h| h.id == s.host.id));
        let mut changed = before != self.seats.len();
        if changed {
            self.settle(self.count());
            self.testing &= !self.seats.is_empty();
        }
        for at in 0..self.seats.len() {
            let now = there.iter().find(|h| h.id == self.seats[at].host.id && **h != self.seats[at].host);
            if let Some(now) = now {
                self.seats[at].host = now.clone();
                self.renew(at);
                changed = true;
            }
        }
        changed
    }

    /// A player's own mapping. It is kept for this type of gamepad, so others can choose it too.
    /// None: no longer.
    pub fn set_custom(&mut self, at: usize, layout: Option<&Layout>) -> Result<(), String> {
        let model = self.seats[at].host.model;
        self.layouts.set(&self.setup.system, self.pad(self.seats[at].port), model, layout)?;
        for i in 0..self.seats.len() {
            if self.seats[i].host.model == model {
                let before = self.seats[i].mapping().name.clone();
                self.renew(i);
                if let Some(same) = self.seats[i].mappings.iter().position(|m| m.name == before).filter(|_| i != at) {
                    self.seats[i].mapping = same;
                }
            }
        }
        Ok(())
    }

    // For the desktop window, whose players are always ready

    /// None: does not play.
    pub fn put(&mut self, host: &Host, port: Option<usize>) {
        let at = self.seat(host.id);
        match (at, port) {
            (Some(at), None) => {
                self.seats.remove(at);
                self.settle(self.count());
            }
            (_, Some(port)) => {
                let at = at.unwrap_or_else(|| self.join(host.clone()));
                (self.seats[at].port, self.seats[at].step) = (port, Step::Ready);
                self.renew(at);
                self.settle(self.count());
            }
            (None, None) => {}
        }
    }

    pub fn put_anywhere(&mut self, host: &Host) {
        // They have no place yet: `join` finds one.
        let at = self.seat(host.id).unwrap_or_else(|| self.join(host.clone()));
        self.put(host, Some(self.seats[at].port));
    }

    pub fn set_type(&mut self, port: usize, chosen: usize) {
        self.types[port] = chosen.min(self.setup.ports[port].len() - 1);
        for i in 0..self.seats.len() {
            if self.seats[i].port == port {
                self.renew(i);
            }
        }
    }

    pub fn players(&self) -> Vec<Player> {
        self.seats.iter().map(|s| {
            let pad = self.pad(s.port);
            let mut layout = s.mapping().layout.clone();
            if s.mapping().name == CUSTOM {
                // It may have been made for another pad of this system.
                layout.iter_mut().enumerate().filter(|(t, _)| !pad.targets.iter().any(|p| p.0 == *t)).for_each(|(_, sources)| sources.clear());
            }
            Player { host: s.host.clone(), port: s.port, layout, aims: pad.aims, turns: pad.turns, c_buttons: pad.targets.iter().any(|t| t.0 >= 20 && crate::glyphs::c_button(&t.1)) }
        }).collect()
    }

    pub fn plugged(&self) -> Plugged {
        let pads: Vec<Pad> = (0..self.open()).map(|p| {
            let pad = self.pad(p);
            Pad { device: pad.device, used: self.used().any(|u| u == p), simple: pad.name.to_lowercase().contains("3 button") }
        }).collect();
        if self.tapped() {
            let tap = &self.setup.taps[self.tap];
            return Plugged { devices: tap.connections(&pads), options: tap.options.clone(), tap: Some(tap.id) };
        }
        // Some cores count only what is plugged in, so an unused port before a used one is not empty.
        let last = pads.iter().rposition(|p| p.used);
        let devices = pads.iter().enumerate().filter(|(p, _)| self.setup.plugs || self.setup.ports[*p].len() > 1);
        // Stella would add up what it is told; a knob is where it is.
        let turns = self.setup.system == "a2600" && self.seats.iter().any(|s| self.pad(s.port).turns);
        let options = if turns { [("stella_paddle_analog_absolute", "enabled"), ("stella_paddle_analog_deadzone", "0")].map(|(k, v)| (k.to_string(), v.to_string())).into() } else { Vec::new() };
        Plugged { devices: devices.map(|(p, pad)| (p, if Some(p) <= last { pad.device } else { 0 })).collect(), options, ..Default::default() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{Bus, KEYBOARD};
    use Press::*;

    #[test]
    fn with_other_devices() {
        let mut here = lobby(&[(1, "Gamepad"), (5, "Zapper")]);
        assert!(here.agree(vec![(0, Some(1))], Some(0)) && !here.agree(vec![(0, Some(1))], Some(0)));
        let pad = host(1, Kind::Xbox);
        here.press(&pad, Other);
        assert_eq!((here.seats[0].port, here.types[0]), (1, 1), "the first is taken, by one with what is plugged in there");
        assert_eq!(here.taken(false).ports, [(1, None)]);
        here.press(&pad, Left);
        assert_eq!(here.seats[0].port, 0);
        here.press(&pad, Accept);
        assert_eq!((here.seats[0].step, here.taken(true).ports), (Step::Mapping, vec![(0, Some(1))]), "it is decided already");
        here.conclude(&[(0, Some(0)), (0, Some(0))], 0);
        assert_eq!(here.types[0], 0);
        assert!(here.plugged().devices.contains(&(0, 1)));
    }

    fn host(id: u32, kind: Kind) -> Host {
        Host { id, model: kind.into(), name: String::new(), bus: Bus::Usb, steams: false, address: id.to_string() }
    }

    fn lobby(types: &[(u32, &str)]) -> Lobby {
        let types: Vec<_> = types.iter().map(|(id, name)| (*id, name.to_string())).collect();
        let setup = Setup::new("nes", "", &[], &[types.clone(), types]);
        Lobby::new(setup, Layouts { path: "/nonexistent/layouts.json".into() })
    }

    fn devices(l: &Lobby) -> Vec<u32> {
        l.plugged().devices.iter().map(|d| d.1).collect()
    }

    fn run(l: &mut Lobby, host: &Host, presses: &[Press]) -> Outcome {
        presses.iter().map(|p| l.press(host, *p)).last().unwrap()
    }

    #[test]
    fn way_out() {
        let mut l = lobby(&[(1, "Auto"), (513, "Gamepad")]);
        let (a, b) = (host(1, Kind::Xbox360), host(2, Kind::Ps4));
        assert!(l.is_way_out(1));
        // It has joined, but not confirmed its slot.
        run(&mut l, &a, &[Other]);
        assert!(l.is_way_out(1) && !l.is_settled());
        // Of two, each only leaves.
        run(&mut l, &b, &[Other]);
        assert!(!l.is_way_out(1) && !l.is_way_out(2));
        run(&mut l, &b, &[Back]);
        run(&mut l, &a, &[Accept]);
        assert!(l.is_settled() && !l.is_way_out(1) && !l.is_way_out(2));
        run(&mut l, &a, &[Back]);
        assert!(l.is_way_out(1));
        l.holds_out = true;
        assert!(!l.is_way_out(1));
        (l.holds_out, l.setup.in_game) = (false, true);
        assert!(!l.is_way_out(1));
    }

    #[test]
    fn only_who_opens_it_goes_back() {
        let mut l = lobby(&[(1, "Gamepad")]);
        let (a, b) = (host(1, Kind::Xbox360), host(2, Kind::Ps4));
        l.put_anywhere(&a);
        l.put_anywhere(&b);
        let ports: Vec<usize> = l.seats.iter().map(|s| s.port).collect();
        assert!(l.ready());
        // Not one that does not play
        l.opened_by(3);
        assert!(l.ready());
        l.opened_by(2);
        assert_eq!(l.seats.iter().map(|s| s.step).collect::<Vec<_>>(), [Step::Ready, Step::Mapping]);
        assert_eq!(l.seats.iter().map(|s| s.port).collect::<Vec<_>>(), ports);
        assert_eq!(run(&mut l, &b, &[Accept, Accept]), Outcome::Start);
    }

    #[test]
    fn all_steps() {
        let mut l = lobby(&[(1, "Auto"), (513, "Gamepad"), (258, "Zapper")]);
        let (a, b) = (host(1, Kind::Xbox360), host(2, Kind::Ps4));
        // Anything registers, but only A goes on at once.
        assert_eq!(run(&mut l, &a, &[Other]), Outcome::Confirmed);
        assert_eq!((l.seats[0].step, l.seats[0].port), (Step::Port, 0));
        run(&mut l, &b, &[Accept]);
        assert_eq!((l.seats[1].step, l.seats[1].port), (Step::Type, 1));
        run(&mut l, &b, &[Left, Accept]);
        assert_eq!((l.pad(1).name.as_str(), l.seats[1].step), ("Zapper", Step::Mapping));
        // Into the same port, where the type is decided
        run(&mut l, &a, &[Right, Accept]);
        assert_eq!((l.seats[0].step, l.seats[0].port), (Step::Mapping, 1));
        run(&mut l, &a, &[Back]);
        assert_eq!(l.seats[0].step, Step::Port);
        run(&mut l, &a, &[Left, Accept, Accept]);
        assert_eq!((l.seats[0].step, l.seats[0].mapping().name.as_str()), (Step::Mapping, "nominal"));
        assert_eq!(run(&mut l, &a, &[Customize]), Outcome::Confirmed);
        // The last line restores the defaults; the first is one to press something for.
        assert_eq!(run(&mut l, &a, &[Up, Down, Accept]), Outcome::Confirmed);
        assert!(l.seats[0].edit.as_ref().is_some_and(|e| e.line == 0 && e.waiting.is_some()));
        assert_eq!((run(&mut l, &a, &[Finish]), l.seats[0].edit.is_none(), l.seats[0].step), (Outcome::Confirmed, true, Step::Mapping));
        run(&mut l, &a, &[Right]);
        assert_eq!(l.seats[0].mapping().name, "positional");
        // Not before everyone is ready, and with one more press
        assert_eq!(run(&mut l, &a, &[Accept, Accept]), Outcome::Nothing);
        assert_eq!(run(&mut l, &b, &[Accept]), Outcome::Confirmed);
        assert_eq!(devices(&l), [1, 258]);
        assert_eq!(run(&mut l, &a, &[Accept]), Outcome::Start);
        assert!(l.players()[1].aims);
        // All the way back out
        run(&mut l, &b, &[Back, Back, Back]);
        assert_eq!(l.seats[1].step, Step::Port);
        assert_eq!(run(&mut l, &b, &[Back]), Outcome::Cancelled);
        assert_eq!((l.seats.len(), devices(&l)), (1, vec![1, 0]));
    }

    #[test]
    fn sharing_a_port() {
        let mut l = lobby(&[(513, "Gamepad"), (258, "Zapper")]);
        let hosts: Vec<_> = (0..3).map(|i| host(i, Kind::Xbox360)).collect();
        for host in &hosts {
            l.press(host, Accept);
        }
        // Not by default, but there are only two; both of those in the first are still choosing.
        assert_eq!(l.seats.iter().map(|s| (s.port, s.step)).collect::<Vec<_>>(), [(0, Step::Type), (1, Step::Type), (0, Step::Type)]);
        l.press(&hosts[2], Accept);
        assert_eq!(l.seats.iter().map(|s| s.step).collect::<Vec<_>>(), [Step::Mapping, Step::Type, Step::Mapping]);
        assert!(l.update(&hosts[1..]) && !l.update(&hosts[1..]));
        assert_eq!(l.seats.len(), 2);
    }

    #[test]
    fn one_type() {
        let mut l = lobby(&[(1, "Gamepad")]);
        assert_eq!(l.press(&host(1, Kind::Snes), Accept), Outcome::Confirmed);
        assert_eq!(l.seats[0].step, Step::Mapping);
    }

    #[test]
    fn table() {
        let mut l = lobby(&[(1, "Gamepad"), (258, "Zapper")]);
        let (a, b) = (host(1, Kind::Ps4), host(KEYBOARD, Kind::Keyboard));
        l.put_anywhere(&a);
        l.put_anywhere(&b);
        l.set_type(1, 1);
        assert!(l.ready() && l.players()[1].aims);
        assert_eq!(devices(&l), [1, 258]);
        l.put(&b, None);
        l.put_anywhere(&host(2, Kind::Ps4));
        assert_eq!(l.seats[1].port, 1);
        l.seats.pop();
        l.put(&a, Some(1));
        assert_eq!(devices(&l), [1, 258]);
    }

    #[test]
    fn multitaps() {
        let types = crate::multitap::tests::genesis();
        let taps = crate::multitap::taps("genesis_plus_gx", "megadrive", &types, &[], None);
        let setup = Setup::new("megadrive", "", &[], &types).with_taps(taps, 0, &types);
        let mut l = Lobby::new(setup, Layouts { path: "/nonexistent/layouts.json".into() });
        let hosts: Vec<_> = (0..6).map(|i| host(i, Kind::Xbox360)).collect();
        let ready = |l: &mut Lobby, host| while l.seat(host_id(host)).is_none_or(|at| l.seats[at].step != Step::Ready) { l.press(host, Accept); };
        fn host_id(h: &Host) -> u32 { h.id }
        hosts[..2].iter().for_each(|h| ready(&mut l, h));
        assert_eq!((l.next_port(), l.sockets()), (Some(2), vec![Socket::pad(0), Socket::pad(1)]));
        // Enough sockets, so nothing to choose
        assert_eq!((l.open(), l.press(&hosts[0], Right), l.plugged().tap), (2, Outcome::Nothing, None));
        l.press(&hosts[2], Accept);
        assert_eq!((l.open(), l.seats[2].port, l.plugged().tap), (5, 2, Some("teamplayer1")));
        // One who is still choosing changes something else.
        l.press(&hosts[2], Right);
        assert_eq!(l.tap, 0);
        for h in &hosts[3..] {
            l.press(h, Accept);
        }
        // Six do not fit on one.
        assert_eq!((l.open(), l.plugged().tap, l.seats[5].port), (8, Some("teamplayers"), 5));
        hosts.iter().for_each(|h| ready(&mut l, h));
        assert_eq!((l.next_port(), l.sockets().len()), (None, 2));
        // Nor on any other, so there is no choice; five have three, and four all.
        assert_eq!((l.press(&hosts[0], Left), l.choosing_tap()), (Outcome::Nothing, false));
        l.update(&hosts[..5]);
        assert_eq!((l.tap_choices(), l.plugged().tap), (vec![0, 2, 3], Some("teamplayer1")));
        l.update(&hosts[..4]);
        assert_eq!(l.press(&hosts[0], Right), Outcome::Moved);
        assert_eq!((l.open(), l.plugged().tap, l.tap_choices().len()), (4, Some("4wayplay"), 4));
        assert!(l.ready() && l.seats.iter().all(|s| s.port < 4));
        // What was chosen comes back once it has room again.
        l.press(&hosts[4], Accept);
        assert_eq!((l.open(), l.plugged().tap, l.seats[4].port), (5, Some("teamplayer1"), 4));
        l.update(&hosts[..3]);
        assert_eq!((l.open(), l.plugged().devices), (4, vec![(0, 1281), (1, 1281)]));
        l.update(&hosts[..2]);
        assert_eq!((l.open(), l.plugged().devices), (2, vec![(0, 1), (1, 1)]));
    }

    #[test]
    fn testing_inputs() {
        let mut l = lobby(&[(1, "Gamepad")]);
        let pad = host(1, Kind::Standard);
        // To join with it is only that.
        l.press(&pad, Press::Test);
        assert!(!l.testing && l.seats.len() == 1);
        // At every step with Test; once ready, also with Customize
        assert_eq!(l.press(&pad, Press::Customize), Outcome::Nothing);
        assert_eq!(l.press(&pad, Press::Delete), Outcome::Nothing);
        assert_eq!((l.press(&pad, Press::Test), l.testing, l.seats[0].step), (Outcome::Confirmed, true, Step::Port));
        l.testing = false;
        while !l.ready() {
            l.press(&pad, Press::Accept);
        }
        assert_eq!((l.press(&pad, Press::Test), l.testing, l.ready()), (Outcome::Confirmed, true, true));
        l.testing = false;
        assert_eq!((l.press(&pad, Press::Customize), l.testing, l.ready()), (Outcome::Confirmed, true, true));
        // Without players there is nothing to test.
        l.update(&[]);
        assert!(!l.testing);
    }
}
