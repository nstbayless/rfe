//! Netplay's pages, in both interfaces: hosting and joining, the lobby, and how a game is to be played.
use super::dns_pages::How;
use super::*;
use crate::disk;
use crate::home::Line;
use crate::menu::Leaves;
use crate::overrides::Circumstance::MixedProcessors;
use crate::library::{Boxes, Entry};
use crate::netplay::find::{self, Finder};
use crate::netplay::link::{Way, PORT};
use crate::netplay::near::{self, Band};
use crate::netplay::lobby::{Choice as Game, Launch, Lobby as Session, Stage};
use crate::netplay::rules::{abilities, next_delay, Rules};
use crate::stress::{frames, MOST_CONSOLES, MOST_FRAMES};
use crate::netplay::session::{HOST, MOST_DELAY, MOST_ROLLBACK};
use crate::netplay::{identity, versions};
use crate::remote::is_remote;
use crate::warm::Warm;
use super::game_page::Download;
use crate::cores::Progress;
use std::sync::Arc;

/// A line of the lobby's page
#[derive(Clone, Copy, Debug, PartialEq)]
enum Do {
    Protocol,
    Consoles,
    Rollback,
    Delay,
    Proceed,
    Lock,
    Kick,
    /// Get the emulator, or its newest version
    Core,
    Select,
    Leave,
}

struct LobbyLine {
    what: Do,
    name: String,
    value: String,
    note: String,
    /// Does it work now?
    works: bool,
}

/// What a page shows; it is only drawn again if that is something else.
#[derive(Default, PartialEq)]
pub(super) struct Shown {
    pub title: String,
    pub text: String,
    pub lines: Vec<(String, String, String, bool)>,
    /// How many of them are on their own above the others
    pub actions: usize,
    pub players: Vec<(String, [u8; 3], String)>,
    pub cover: Option<PathBuf>,
    pub about: String,
    /// So many of the last ones are on their own below the others
    pub below: usize,
    /// No line's value can be changed.
    pub still: bool,
    /// See `Page::alt`.
    pub alt: Option<&'static str>,
    /// The lines with a value can be set back to what is usual: `How::Alt`
    pub resets: bool,
    /// See `Page::leaves`.
    pub leaves: Option<Leaves<'static>>,
}

fn about(way: Way) -> &'static str {
    match way {
        Way::Tcp => t!("Online and LAN play"),
        Way::Udp => t!("Online and LAN play, usually with less delay"),
        Way::WifiDirect => t!("No router needed. VPNs (such as Tailscale) may cause connection issues."),
        Way::Usb => t!("Lowest latency (good for e.g. DS Wireless Emulation)"),
    }
}

/// Something that takes a while. None: it is not there yet
fn aside<T: Send + 'static>(job: impl FnOnce() -> T + Send + 'static) -> std::sync::mpsc::Receiver<T> {
    let (out, result) = std::sync::mpsc::channel();
    std::thread::spawn(move || out.send(job()));
    result
}

/// The adapter may first have to go back to its usual network. If there is none after a while, the download says what is wrong.
fn wait_for_network() {
    // Nothing is sent: this only asks the system for a way there.
    let leads_out = || [("0.0.0.0:0", "1.1.1.1:443"), ("[::]:0", "[2606:4700:4700::1111]:443")].iter()
        .any(|(from, to)| std::net::UdpSocket::bind(from).and_then(|s| s.connect(to)).is_ok());
    let since = Instant::now();
    // The old network may still be there for a moment.
    std::thread::sleep(Duration::from_secs(1));
    while !leads_out() && since.elapsed() < Duration::from_secs(15) {
        std::thread::sleep(Duration::from_millis(200));
    }
}

thread_local!(static MEANWHILE: std::cell::Cell<Option<Session>> = const { std::cell::Cell::new(None) });

/// Called by Qt's timer, also while one of its dialogs is open: without it the others would take this device for gone.
#[unsafe(no_mangle)]
extern "C" fn rfe_meanwhile() {
    crate::netplay::play::meanwhile();
    crate::netplay::seats::meanwhile();
    if let Some(mut session) = MEANWHILE.take() {
        session.tick();
        MEANWHILE.set(Some(session));
    }
}

impl Qt {
    /// For what may open a dialog, and only returns when that is closed
    pub(super) fn with_dialogs<T>(&mut self, what: impl FnOnce() -> T) -> T {
        MEANWHILE.set(self.netplay.take());
        let result = what();
        self.netplay = MEANWHILE.take();
        result
    }

    /// Shows a page of netplay's. `at`: the line that the hand is on
    pub(super) fn show_netplay(&mut self, page: &Shown, at: usize) {
        let items: Vec<Item> = page.lines.iter().map(|(name, value, note, works)| {
            Item { name, value: value.clone(), note: note.clone(), fixed: !works, grey: !works, still: value.is_empty(), resets: page.resets && !value.is_empty(), picture: page.cover.clone(), aside: page.about.clone(), ..Default::default() }
        }).collect();
        if let Some(menu) = &mut self.menu {
            menu.show(&Page { title: &page.title, text: &page.text, turns: !page.still, players: page.players.clone(), aside: page.cover.is_some(), actions: page.actions, below: page.below, alt: page.alt, cover: page.cover.as_deref(), leaves: page.leaves, items, ..Default::default() });
            menu.point_at(at);
            return;
        }
        // There the value is next to the name, and the players are part of the text.
        let players: Vec<String> = page.players.iter().map(|(name, _, state)| if state.is_empty() { name.clone() } else { format!("{name}: {state}") }).collect();
        let text = [page.text.clone(), players.join("\n")].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n\n");
        let names: Vec<String> = page.lines.iter().map(|(name, value, ..)| if value.is_empty() { name.clone() } else { format!("{name}: {value}") }).collect();
        let items = page.lines.iter().zip(&names).map(|(l, name)| Item { name, note: l.2.clone(), ..Default::default() }).collect();
        self.show(&page.title, &text, "", items, Some(t!("Choose")));
        unsafe {
            rfq_turns(!page.still);
            rfq_select(at as c_int);
        }
    }

    pub(super) fn line_now(&self) -> usize {
        match &self.menu {
            Some(menu) => menu.selected(),
            None => unsafe { rfq_selected() }.max(0) as usize,
        }
    }

    /// Shows a page of lines until one of them is chosen. None: back, or it is over
    fn pick_netplay(&mut self, title: &str, text: &str, lines: Vec<(String, String, String, bool)>, at: usize) -> Option<(usize, How)> {
        self.pick_with_actions(title, text, lines, 0, false, at)
    }

    /// The same. `actions`, `resets`: as in `Shown`
    fn pick_with_actions(&mut self, title: &str, text: &str, lines: Vec<(String, String, String, bool)>, actions: usize, resets: bool, at: usize) -> Option<(usize, How)> {
        let works: Vec<bool> = lines.iter().map(|l| l.3).collect();
        self.answers.clear();
        self.show_netplay(&Shown { title: title.into(), text: text.into(), lines, actions, resets, ..Default::default() }, at);
        loop {
            if self.poll().quit {
                return None;
            }
            match self.answer() {
                Some(Answer::Line(n)) if works.get(n) == Some(&true) => return Some((n, How::Chosen)),
                Some(Answer::Turn(n, up)) if works.get(n) == Some(&true) => return Some((n, How::Turned(up))),
                Some(Answer::Reset(n)) if works.get(n) == Some(&true) => return Some((n, How::Alt)),
                Some(Answer::Back) => return None,
                _ => std::thread::sleep(Duration::from_millis(8)),
            }
        }
    }

    /// What is chosen as "Netplay" on the main screen. Some: this game is to be started, with `launch`.
    pub(super) fn run_netplay(&mut self, dirs: &Dirs) -> Option<PathBuf> {
        let mut at = 0;
        while self.netplay.is_none() {
            // One or the other
            if self.settings.stress_test().on {
                self.run_stress();
                return None;
            }
            let mut lines = vec![(t!("Host"), t!("Others join this device")), (t!("Join"), t!("Join another device")), (t!("Username and Colour..."), t!("Shown to other players"))];
            // In big picture mode it is among the settings.
            if self.menu.is_none() {
                lines.push((t!("Stress-test..."), t!("Emulate the load of netplay on this device")));
                lines.push((t!("DNS Redirection..."), t!("Which DNS server is asked for the hosts that games look for")));
            }
            let lines = lines.into_iter().map(|(n, note)| (n.to_string(), String::new(), note.to_string(), true)).collect();
            let own = identity::own(dirs);
            at = self.pick_netplay(t!("Netplay"), &t!("Username: {name}", name = own.name), lines, at)?.0;
            if at >= 2 {
                let begun = at == 3 && self.run_stress();
                match at {
                    2 => self.run_identity(dirs),
                    3 => {}
                    _ => self.run_dns(),
                }
                if self.closing || begun {
                    return None;
                }
                continue;
            }
            let medium = match self.pick_medium(at == 1) {
                Some(None) => {
                    self.join_as_gamepad(dirs);
                    None
                }
                medium => medium.flatten(),
            };
            if self.closing {
                return None;
            }
            match (medium, at) {
                (Some(way), 0) if way.is_ip() => self.host(dirs, way == Way::Tcp),
                (Some(way), _) if way.is_ip() => self.join(dirs, way == Way::Tcp),
                (Some(way), 0) => self.host_near(dirs, way),
                (Some(way), _) => self.join_near(dirs, way),
                _ => {}
            }
            if self.closing {
                return None;
            }
            // Its host goes on to select a game.
            if self.netplay.as_ref().is_some_and(|n| n.is_host) {
                return None;
            }
        }
        self.run_session(dirs)
    }

    /// Who the user is to the others: the same as in the settings
    fn run_identity(&mut self, dirs: &Dirs) {
        let (mut at, mut problem) = (0, String::new());
        while !self.closing {
            let own = identity::own(dirs);
            let [r, g, b] = own.colour;
            let lines = vec![
                (t!("Username").to_string(), own.name.clone(), t!("Shown to other players, and in games that ask for a name").to_string(), true),
                (t!("Colour").to_string(), format!("#{r:02x}{g:02x}{b:02x}"), t!("Shown to other players. Select to restore the default.").to_string(), true),
            ];
            let page = Shown { title: t!("Username and Colour").into(), text: problem, lines, players: vec![(own.name, own.colour, String::new())], resets: true, ..Default::default() };
            let Some((n, how)) = self.pick_or_alt(&page, at) else { return };
            at = n;
            problem = match (n, how) {
                (0, How::Chosen) => self.type_username(dirs),
                (0, How::Alt) => identity::set_name(dirs, ""),
                (1, How::Chosen | How::Alt) => identity::set_colour(dirs, None),
                (1, How::Turned(up)) => identity::set_colour(dirs, Some(identity::turned(own.colour, up))),
                _ => Ok(()),
            }.err().unwrap_or_default();
        }
    }

    /// Nothing entered: the name of the device
    pub(super) fn type_username(&mut self, dirs: &Dirs) -> Result<(), String> {
        let now = identity::own(dirs).name;
        self.type_in(t!("Username"), "", "", Some(&now)).map_or(Ok(()), |name| identity::set_name(dirs, &name))
    }

    /// The page of the stress test. True: it has begun, and the library is to be shown.
    pub(super) fn run_stress(&mut self) -> bool {
        let (mut at, mut problem) = (0, String::new());
        loop {
            let mut test = self.settings.stress_test();
            let lines = vec![
                (if test.on { t!("End Stress Test") } else { t!("Begin Stress Test") }.to_string(), String::new(), String::new(), true),
                (t!("Consoles").to_string(), test.consoles.to_string(), t!("Emulate multiple consoles simultaneously, as in netplay lockstep").to_string(), true),
                (t!("Perpetual rollback").to_string(), frames(test.rollback), t!("Every frame, send inputs into the past and resimulate").to_string(), true),
                (t!("Perpetual delay").to_string(), frames(test.delay), t!("Delay inputs like in Netplay. Should not tax CPU at all.").to_string(), true),
            ];
            let text = if problem.is_empty() { t!("Emulates the load of netplay, without other clients") } else { &problem };
            let Some((n, how)) = self.pick_with_actions(t!("Stress test"), text, lines, 1, true, at) else { break };
            at = n;
            // That is not a value to be turned.
            if n == 0 && how != How::Chosen {
                continue;
            }
            let up = how.turn().unwrap_or(true);
            // Round the ends
            let turned = |now: u64, least: u64, most: u64| match up {
                _ if how == How::Alt => least,
                true if now >= most => least,
                true => now + 1,
                false if now <= least => most,
                false => now - 1,
            };
            match n {
                0 => test.on = !test.on,
                1 => test.consoles = turned(test.consoles, 1, MOST_CONSOLES as u64),
                2 => test.rollback = turned(test.rollback, 0, MOST_FRAMES),
                _ => test.delay = turned(test.delay, 0, MOST_FRAMES),
            }
            problem = self.settings.set_stress_test(test).err().unwrap_or_default();
            self.say_stress();
            if n == 0 && test.on && problem.is_empty() {
                self.say_next(t!("Select a game for the stress test.").into());
                return true;
            }
        }
        false
    }

    /// While there is no netplay, the main screen says instead whether there is a stress test.
    pub(super) fn say_stress(&mut self) {
        if let Some(home) = self.home.as_mut().filter(|_| self.netplay.is_none()) {
            home.set_netplay(self.settings.stress_test().on.then(|| t!("Stress-testing...")), Vec::new());
        }
    }

    /// Some(None): as an HTTP gamepad, which is not netplay
    fn pick_medium(&mut self, joins: bool) -> Option<Option<Way>> {
        let mut lines = Way::ALL.map(|way| (way.name().to_string(), String::new(), about(way).to_string(), true)).to_vec();
        if joins {
            lines.push((super::guest_pages::NAME.into(), String::new(), t!("Be a gamepad and screen for a game that another device runs").into(), true));
        }
        self.pick_netplay(if joins { t!("Join") } else { t!("Host") }, t!("Connection"), lines, 0).map(|(n, _)| Way::ALL.get(n).copied())
    }

    /// Hosts where there is no network yet.
    fn host_near(&mut self, dirs: &Dirs, way: Way) {
        let mut band = Band::default();
        let title = format!("{} ({})", t!("Host"), way.name());
        if way == Way::WifiDirect {
            let mut at = 1;
            loop {
                let lines = vec![
                    (t!("Band").to_string(), band.name().to_string(), t!("Not every device can host on 5 GHz").to_string(), true),
                    (t!("Start Hosting").to_string(), String::new(), about(way).to_string(), true),
                ];
                let Some((n, how)) = self.pick_with_actions(&title, "", lines, 0, true, at) else { return };
                at = n;
                if n == 0 {
                    band = if how == How::Alt { Band::default() } else { band.next(how.turn().unwrap_or(true)) };
                } else if how == How::Chosen {
                    break;
                }
            }
        }
        let own = identity::own(dirs);
        let name = own.name.clone();
        let result = aside(move || near::host(way, &name, band));
        self.answers.clear();
        self.show_netplay(&Shown { title, text: t!("Starting…").into(), ..Default::default() }, 0);
        let link = loop {
            // If the user does not wait for it, it ends as soon as it is there.
            if self.poll().quit || matches!(self.answer(), Some(Answer::Back)) {
                return;
            }
            if let Ok(link) = result.try_recv() {
                break link;
            }
            std::thread::sleep(Duration::from_millis(8));
        };
        match link {
            Ok(link) => {
                let mut session = Session::host_by(dirs, own, way, link);
                // Whoever is in the usual network has not been invited.
                session.is_found = false;
                self.netplay = Some(session);
                self.say_next(t!("Hosting ({connection}). Select a game.", connection = way.name()));
            }
            Err(e) => drop(self.pick(t!("Netplay"), "", &e, &[(t!("OK").to_string(), String::new())])),
        }
    }

    /// Lets the user choose one of the hosts nearby, or a device at a cable, and joins it.
    fn join_near(&mut self, dirs: &Dirs, way: Way) {
        let (out, places) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut search = near::search(way);
            loop {
                let found = search.as_mut().map_err(|e| e.clone()).and_then(|s| s.found());
                let failed = found.is_err();
                // Nobody wants to know any more.
                if out.send(found).is_err() || failed {
                    return;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        });
        let (since, mut found, mut shown, mut at) = (Instant::now(), Vec::new(), None, 0);
        loop {
            while let Ok(now) = places.try_recv() {
                match now {
                    Ok(all) => found = all,
                    Err(e) => {
                        self.pick(t!("Netplay"), "", &e, &[(t!("OK").to_string(), String::new())]);
                        return;
                    }
                }
            }
            let text = match way {
                // Of a place without an id nothing is known yet.
                _ if found.iter().any(|p: &near::Place| way == Way::Usb || !p.id.is_empty()) => String::new(),
                Way::Usb => t!("Connect an Android device with a USB cable, and open ReallyFriendlyEmulator on both.").into(),
                _ if since.elapsed() < Duration::from_secs(10) => t!("Searching for lobbies…").into(),
                _ => t!("No lobbies found.").into(),
            };
            let lines = found.iter().map(|p: &near::Place| (p.name.clone(), String::new(), way.name().to_string(), true)).collect();
            let page = Shown { title: format!("{} ({})", t!("Join"), way.name()), text, lines, ..Default::default() };
            if shown.as_ref() != Some(&page) {
                if shown.is_some() {
                    at = self.line_now();
                }
                self.show_netplay(&page, at);
                shown = Some(page);
            }
            if self.poll().quit {
                return;
            }
            match self.answer() {
                Some(Answer::Back) => return,
                Some(Answer::Line(n)) => {
                    if let Some(place) = found.get(n).cloned() {
                        drop(places);
                        // Android only says who it is when they are connected.
                        let host = if place.id.is_empty() { String::new() } else { place.name.clone() };
                        self.netplay = Some(Session::join_by(dirs, identity::own(dirs), way, &host, move |hello| near::join(way, &place.id, hello)));
                        self.tell_games();
                        return;
                    }
                }
                _ => std::thread::sleep(Duration::from_millis(8)),
            }
        }
    }

    fn host(&mut self, dirs: &Dirs, tcp: bool) {
        let (mut found, mut at) = (true, 1);
        loop {
            let lines = vec![
                (t!("Broadcast on LAN").to_string(), if found { t!("On") } else { t!("Off") }.to_string(), t!("Off: others must enter this device's address").to_string(), true),
                (t!("Start Hosting").to_string(), String::new(), t!("Port {port}", port = PORT), true),
            ];
            let title = format!("{} ({})", t!("Host"), if tcp { t!("TCP/IP") } else { t!("UDP/IP") });
            let Some((n, how)) = self.pick_with_actions(&title, "", lines, 0, true, at) else { return };
            at = n;
            if n == 0 {
                found = !found || how == How::Alt;
            } else if how == How::Chosen {
                match Session::host(dirs, identity::own(dirs), tcp, PORT) {
                    Ok(mut session) => {
                        session.is_found = found;
                        let port = session.port();
                        self.netplay = Some(session);
                        self.say_next(t!("Hosting on port {port}. Select a game.", port));
                    }
                    Err(e) => {
                        self.pick(t!("Netplay"), "", &e, &[(t!("OK").to_string(), String::new())]);
                    }
                }
                return;
            }
        }
    }

    /// Lets the user choose a lobby, and joins it.
    fn join(&mut self, dirs: &Dirs, tcp: bool) {
        const OWN: usize = 2;
        let mut finder = Finder::new();
        let (mut at, mut shown) = (0, None);
        loop {
            finder.update();
            let lobbies = finder.found();
            let page = {
                let mut lines = vec![
                    (t!("Direct IP...").to_string(), String::new(), t!("Enter the host's address").to_string(), true),
                    (t!("Rescan Local Area Network...").to_string(), String::new(), t!("Tailscale devices too").to_string(), true),
                ];
                lines.extend(lobbies.iter().map(|f| {
                    let n = &f.notice;
                    let name = format!("{}: {}", n.host, if n.game.is_empty() { t!("no game selected") } else { &n.game });
                    let fits = n.protocol == find::PROTOCOL;
                    let mut about = vec![tn!("{n} client", "{n} clients", n.players), if n.tcp { t!("TCP/IP") } else { t!("UDP/IP") }.to_string(), f.at.to_string()];
                    about.extend(f.tailscale.then(|| "Tailscale".to_string()));
                    about.extend((!fits).then(|| t!("another version of ReallyFriendlyEmulator").to_string()));
                    (name, String::new(), about.join(" · "), fits)
                }));
                let text = if !lobbies.is_empty() { String::new() } else if finder.is_new() { t!("Searching for lobbies…").into() } else { t!("No lobbies found.").into() };
                Shown { title: t!("Join").into(), text, lines, ..Default::default() }
            };
            if shown.as_ref() != Some(&page) {
                if shown.is_some() {
                    at = self.line_now();
                }
                self.show_netplay(&page, at);
                shown = Some(page);
            }
            if self.poll().quit {
                return;
            }
            match self.answer() {
                Some(Answer::Back) => return,
                Some(Answer::Line(0)) => {
                    let last = identity::get(dirs, "address").as_str().map(String::from);
                    let (mut problem, mut typed) = ("", last);
                    while let Some(text) = self.type_in(t!("Direct IP"), t!("Address or name of the host, with :port if not 5893"), problem, typed.as_deref()) {
                        if let Some((host, port)) = find::parse(&text) {
                            let _ = identity::set(dirs, "address", text.trim().into()).map_err(|e| eprintln!("rfe: {e}"));
                            let name = host.clone();
                            return self.enter(dirs, tcp, &name, move || find::resolve(&host, port));
                        }
                        (problem, typed) = (t!("Not an address."), Some(text));
                    }
                    if self.closing {
                        return;
                    }
                    shown = None;
                }
                Some(Answer::Line(1)) => finder.again(),
                Some(Answer::Line(n)) => {
                    if let Some(f) = lobbies.get(n - OWN).filter(|f| f.notice.protocol == find::PROTOCOL).cloned() {
                        return self.enter(dirs, f.notice.tcp, &f.notice.host, move || Ok(f.at));
                    }
                }
                _ => std::thread::sleep(Duration::from_millis(8)),
            }
        }
    }

    fn enter(&mut self, dirs: &Dirs, tcp: bool, name: &str, at: impl FnOnce() -> Result<std::net::SocketAddr, String> + Send + 'static) {
        self.netplay = Some(Session::join(dirs, identity::own(dirs), tcp, name, at));
        self.tell_games();
    }

    /// Is there likely to be any?
    pub(super) fn has_internet(&self) -> bool {
        self.netplay.as_ref().is_none_or(|n| n.way != Way::WifiDirect || n.over.is_some())
    }

    /// To be asked before anything is downloaded from elsewhere: a device with Wi-Fi Direct often has no other network.
    /// The user may leave the lobby for it. False: there should be no download.
    pub(super) fn may_download(&mut self) -> bool {
        let Some(session) = self.netplay.as_ref().filter(|n| n.way == Way::WifiDirect && n.over.is_none()) else { return true };
        let after = if session.is_host { t!("Hosting ends for everyone. Host again afterwards.") } else { t!("Join again manually afterwards.") };
        let lines = [(t!("Yes"), after), (t!("No"), t!("Try the download while connected")), (t!("Cancel"), "")]
            .map(|(name, note)| Line { name: name.into(), note: note.into(), ..Default::default() });
        let answer = self.pick_at(t!("Download"), t!("Wi-Fi Direct may obstruct this download. Disconnect from netplay?"), "", &lines, 0, false);
        match answer {
            Some((0, _)) => {
                self.netplay = None;
                self.say_stress();
                self.wait(t!("Disconnecting..."), &Arc::default(), wait_for_network).is_some()
            }
            Some((1, _)) => true,
            _ => false,
        }
    }

    /// The games that may be the one that the host has chosen
    pub(super) fn tell_games(&mut self) {
        if let (Some(session), Some((_, games))) = (&mut self.netplay, disk::state()) {
            session.set_games(games.into_iter().map(|g| (g.system, g.path)).collect());
        }
    }

    /// What to do next, over the library, or in the desktop window for a while where the state of netplay is
    fn say_next(&mut self, what: String) {
        match &mut self.home {
            Some(home) => home.hint(what),
            None => self.said = Some((what, Instant::now())),
        }
    }

    /// Does what the session needs while something else goes on. True: a page over the lobby's has to close.
    pub(super) fn tend_netplay(&mut self) -> bool {
        let Some(session) = &mut self.netplay else { return false };
        session.tick();
        while let Some(news) = session.news.pop_front() {
            match &mut self.home {
                Some(home) => home.warn(news),
                None => self.said = Some((news, Instant::now())),
            }
        }
        if let Some(home) = &mut self.home {
            let state = if session.is_host { t!("Hosting...") } else { t!("Lobby...") };
            home.set_netplay(Some(state), session.members.iter().map(|m| (m.name.clone(), m.colour)).collect());
        }
        self.over_lobby && (session.is_starting() || session.over.is_some())
    }

    /// For the desktop window's main page: who is there, and what happened last
    pub(super) fn netplay_status(&mut self) -> Option<String> {
        self.said.take_if(|s| s.1.elapsed() > Duration::from_secs(8));
        let said = self.said.as_ref().map(|s| s.0.clone());
        let with_said = |state: String| Some([Some(state), said].into_iter().flatten().collect::<Vec<_>>().join("  -  "));
        let Some(session) = &self.netplay else { return if self.settings.stress_test().on { with_said(t!("Stress-testing...").into()) } else { None } };
        let names = session.members.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join(", ");
        let state = if session.is_host { t!("Hosting: {players}", players = names) } else { t!("Lobby: {players}", players = names) };
        with_said(state)
    }

    /// Is a game that is chosen now for everyone?
    pub(super) fn is_hosting(&self) -> bool {
        self.netplay.as_ref().is_some_and(|n| n.is_host)
    }

    /// The host has chosen this game: how is it to be played? Some: it is to be started.
    pub(super) fn host_game(&mut self, dirs: &Dirs, entry: &Entry) -> Result<Option<PathBuf>, String> {
        // To download it, the user may have stopped hosting.
        if !self.has_core(dirs, entry)? || self.netplay.is_none() {
            return Ok(None);
        }
        // Two cartridges as one: the others get that from this device's memory.
        let mut memory = None;
        if entry.locked_on.is_some() {
            if !matches!(self.download_parts(dirs, entry)?, Download::Done) {
                return Ok(None);
            }
            let files = crate::lockon::here(dirs, entry).ok_or(t!("The game is not downloaded."))?;
            memory = Some(crate::content::Memory::of(&crate::lockon::join(&files)?)?);
        }
        let warm = Warm::new(dirs, 0);
        if is_remote(&entry.path) && !warm.is_here(&entry.path) {
            match self.download(dirs, entry)? {
                Download::Done => {}
                Download::Stream if crate::inspect::is_on_disc(&entry.system, &entry.path) => return Err(t!("Netplay needs the whole game: disc streaming is not available.").into()),
                Download::Stream => return Err(t!("Netplay needs the whole game: cartridge streaming is not available.").into()),
                _ => return Ok(None),
            }
        }
        let rom = if is_remote(&entry.path) { warm.as_it_is(&entry.path).ok_or(t!("The game is not downloaded."))? } else { entry.path.clone() };
        let core = self.core_of(dirs, entry).ok_or(t!("Emulator core missing"))?;
        let about = [entry.tags.console.clone(), entry.tags.publisher.clone().unwrap_or_default(), entry.released()].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · ");
        let cover = Boxes::new(dirs, self.settings.boxes()).of(entry);
        if let Some(session) = &mut self.netplay {
            session.choose(Game { title: entry.tags.title.clone(), about, system: entry.system.clone(), core: core.id.into(), game: entry.path.clone(), rom, memory, cover });
        }
        Ok(self.run_session(dirs))
    }

    /// What there is to say about versions, and whether this device should get another
    fn advice(&self) -> Option<(String, bool)> {
        let session = self.netplay.as_ref()?;
        let core = session.offer.as_ref()?.core_name().to_string();
        let versions::Advice { latest, others } = session.advice()?;
        let me = session.members.iter().find(|m| m.id == session.me())?.name.clone();
        let mut text = match latest {
            Some((user, facts)) => t!("Emulator versions differ. The latest is {user}'s: {core} {version}", user, core, version = facts.text()),
            None => t!("Emulator versions differ: {core}", core),
        };
        text += &format!("\n{}", t!("Should update: {players}", players = others.join(", ")));
        Some((text, others.contains(&me)))
    }

    fn session_lines(&self) -> Vec<LobbyLine> {
        let Some(session) = &self.netplay else { return Vec::new() };
        let line = |what, name: &str, value: String, note: &str, works| LobbyLine { what, name: name.into(), value, note: note.into(), works };
        let on = |on: bool| if on { t!("On") } else { t!("Off") }.to_string();
        let mut lines = Vec::new();
        let own = session.members.iter().find(|m| m.id == session.me()).map(|m| m.status.clone()).unwrap_or_default();
        let name = session.offer.as_ref().map(|o| o.core_name().to_string()).unwrap_or_default();
        // The others learn late what the host knows of them.
        let core = match (&session.offer, self.advice()) {
            (Some(_), _) if own.stage == Stage::NoCore => Some(line(Do::Core, &t!("Download {core}", core = name), String::new(), if session.way == Way::WifiDirect { t!("Emulator core of the host. Needs internet access.") } else { t!("Emulator core of the host") }, true)),
            (Some(_), Some((_, true))) => Some(line(Do::Core, &t!("Update {core}", core = name), String::new(), t!("Newest version from libretro"), true)),
            _ => None,
        };
        if !session.is_host {
            lines.extend(core);
            // In big picture mode, holding the button for going back does.
            if self.menu.is_none() {
                lines.push(line(Do::Leave, t!("Leave Lobby"), String::new(), "", true));
            }
            return lines;
        }
        let Some(offer) = &session.offer else {
            return vec![line(Do::Select, t!("Select a Game"), String::new(), t!("From the main screen"), true), line(Do::Leave, t!("Stop Hosting"), String::new(), t!("Disconnects all clients"), true)];
        };
        let (can, rules) = (abilities(&offer.core), session.rules);
        let protocol = can.packets.clone().filter(|_| rules.packets).map_or(t!("Lockstep").to_string(), |p| p);
        lines.push(line(Do::Protocol, t!("Protocol"), protocol, if rules.packets { t!("Each device runs its own console") } else if rules.each { t!("Every device runs all consoles") } else { t!("Every device runs the same console") }, can.packets.is_some()));
        lines.push(line(Do::Consoles, t!("Consoles"), if rules.packets || rules.each { t!("Per client").into() } else { "1".into() }, if rules.runs_all() && session.overrides().is_because(MixedProcessors) { t!("Slower than usual: the devices have different processors") } else if rules.runs_all() { t!("Needs a fast device") } else { t!("Number of emulated consoles") }, can.each && !rules.packets));
        let rolls = !rules.packets && !rules.each && can.most_rollback > 0;
        let note = if rules.packets { t!("Lockstep only") } else if rules.each { t!("Only with one console") } else if rolls { t!("Hides delay by predicting input. Needs a fast device.") } else { t!("Not supported by this core") };
        lines.push(line(Do::Rollback, t!("Rollback frames"), if rolls { rules.rollback.to_string() } else { "0".into() }, note, rolls));
        let delay = rules.delay.map_or_else(|| t!("Auto ({n})", n = session.delay()), |d| d.to_string());
        lines.push(line(Do::Delay, t!("Delay frames"), if rules.packets { "0".into() } else { delay }, if rules.packets { t!("Lockstep only") } else { t!("Input delay for all clients") }, !rules.packets));
        let ready = session.may_start();
        let proceed = line(Do::Proceed, t!("Proceed"), String::new(), ready.as_ref().err().map_or(t!("Start for all clients"), |e| e), ready.is_ok());
        lines.push(line(Do::Lock, t!("Lock Lobby"), on(session.locked), t!("Nobody else can join"), true));
        lines.push(line(Do::Kick, t!("Kick..."), String::new(), t!("Remove a client"), session.members.len() > 1));
        lines.extend(core);
        lines.push(line(Do::Select, t!("Select Another Game"), String::new(), t!("From the main screen"), true));
        lines.push(line(Do::Leave, t!("Stop Hosting"), String::new(), t!("Disconnects all clients"), true));
        lines.push(proceed);
        lines
    }

    fn session_page(&self) -> Shown {
        let Some(session) = &self.netplay else { return Shown::default() };
        let mut text = match (&session.offer, session.is_joining()) {
            (_, true) if session.host.is_empty() => t!("Connecting…").into(),
            (_, true) => t!("Connecting to {host}…", host = session.host),
            (Some(o), _) if o.about.is_empty() => format!("{} ({})", o.title, o.core_name()),
            (Some(o), _) => format!("{}\n{} ({})", o.title, o.about, o.core_name()),
            (None, _) if session.is_host && session.way.is_ip() => t!("Port {port}. No game is selected.", port = session.port()),
            (None, _) => t!("No game is selected.").into(),
        };
        if !session.is_host && !session.is_joining() {
            text += &format!("\n{}", t!("Waiting for host to start..."));
        }
        if let Some((advice, _)) = self.advice() {
            text += &format!("\n\n{advice}");
        }
        let players = session.members.iter().map(|m| {
            let status = session.offer.as_ref().map(|_| m.status.text());
            let ping = m.ping.filter(|_| m.id != HOST).map(|p| t!("{n} ms", n = p));
            (m.name.clone(), m.colour, [status, ping].into_iter().flatten().collect::<Vec<_>>().join(" · "))
        }).collect();
        let about = session.offer.as_ref().map(|o| o.title.clone()).unwrap_or_default();
        let session_lines = self.session_lines();
        Shown {
            title: if session.is_host { t!("Hosting").into() } else if session.host.is_empty() { t!("Join").into() } else { session.host.clone() }, text, players, about, cover: session.cover.clone().filter(|_| !session.is_host),
            still: false, alt: None, actions: 0, resets: true,
            leaves: (self.menu.is_some() && !session.is_host && !session.is_joining()).then(|| if self.holds_back() { Leaves::Held(t!("hold to disconnect")) } else { Leaves::Twice(t!("press twice to disconnect")) }),
            below: session_lines.iter().filter(|l| l.what == Do::Proceed).count(),
            lines: session_lines.into_iter().map(|l| (l.name, l.value, l.note, l.works)).collect(),
        }
    }

    /// Can what was used last hold a button for going back?
    fn holds_back(&self) -> bool {
        !matches!(self.primary().kind, Kind::Keyboard | Kind::Touch)
    }

    /// The gamepads that have it pressed, and which button that is
    fn hold_back(&self) -> Option<(u32, Source)> {
        self.pads.hosts().iter().filter(|h| h.id != KEYBOARD).find_map(|h| mappings::ui(h.model).cancel.iter().find(|s| self.pads.is_down(h.id, **s)).map(|s| (h.id, *s)))
    }

    /// The lobby. Some: this game is to be started. None: back to the main screen
    pub(super) fn run_session(&mut self, dirs: &Dirs) -> Option<PathBuf> {
        let (mut shown, mut drawn, mut at): (Option<Shown>, _, _) = (None, Instant::now(), Do::Proceed);
        // Which versions this user was told of
        let mut told = String::new();
        // Going back takes a while: since when is the button held, or when was the key pressed?
        let (mut held, mut once): (Option<(u32, Source, Instant)>, Option<Instant>) = (None, None);
        loop {
            let quit = self.poll().quit;
            let session = self.netplay.as_mut()?;
            if let Some(why) = session.over.clone() {
                self.netplay = None;
                self.say_stress();
                if !why.is_empty() && !quit {
                    self.pick(t!("Netplay"), "", &why, &[(t!("OK").to_string(), String::new())]);
                }
                return None;
            }
            if quit {
                return None;
            }
            if session.is_starting() {
                match session.take_launch() {
                    Ok(Some(launch)) => {
                        let rom = launch.rom.clone();
                        self.launch = Some(launch);
                        return Some(rom);
                    }
                    Ok(None) => {}
                    Err(e) => {
                        eprintln!("rfe: netplay: {e}");
                        session.back(Some(&serde_json::Value::Null));
                        self.pick(t!("Netplay"), "", &e, &[(t!("OK").to_string(), String::new())]);
                        shown = None;
                    }
                }
            }
            if let Some((text, update)) = self.advice().filter(|a| a.0 != told) {
                told.clone_from(&text);
                let mut choices = vec![(t!("OK").to_string(), String::new())];
                if update {
                    choices.insert(0, (t!("Update").to_string(), String::new()));
                }
                self.over_lobby = true;
                if self.pick(t!("Netplay"), &text, "", &choices) == Some(0) && update {
                    self.do_in_lobby(dirs, Do::Core, How::Chosen);
                }
                self.over_lobby = false;
                shown = None;
                continue;
            }
            let page = self.session_page();
            let lines = self.session_lines();
            // Percents need not be shown each time.
            if shown.as_ref() != Some(&page) && (shown.is_none() || drawn.elapsed() > Duration::from_millis(200)) {
                if let Some(now) = shown.as_ref().and_then(|_| lines.get(self.line_now())) {
                    at = now.what;
                }
                let line = lines.iter().position(|l| l.what == at && l.works).or(lines.iter().position(|l| l.what == at)).unwrap_or(0);
                self.show_netplay(&page, line);
                (shown, drawn) = (Some(page), Instant::now());
            }
            let leaves = shown.as_ref().is_some_and(|s| s.leaves.is_some());
            held = held.filter(|h| leaves && self.pads.is_down(h.0, h.1));
            if let Some(menu) = self.menu.as_mut().filter(|_| leaves) {
                menu.hold(held.map_or(0.0, |h| h.2.elapsed().as_secs_f64() / GIVE_UP.as_secs_f64()), 0);
            }
            if held.is_some_and(|h| h.2.elapsed() > GIVE_UP) {
                self.menu.iter().for_each(Menu::cancel_sound);
                self.netplay.iter_mut().for_each(Session::leave);
                continue;
            }
            let (n, how) = match self.answer() {
                Some(Answer::Line(n)) => (n, How::Chosen),
                Some(Answer::Turn(n, up)) => (n, How::Turned(up)),
                Some(Answer::Reset(n)) => (n, How::Alt),
                Some(Answer::Back) if leaves => {
                    if let Some((id, source)) = self.hold_back() {
                        held = held.or(Some((id, source, Instant::now())));
                    } else if !self.holds_back() && once.replace(Instant::now()).is_some_and(|o| o.elapsed() < TWICE) {
                        self.menu.iter().for_each(Menu::cancel_sound);
                        self.netplay.iter_mut().for_each(Session::leave);
                    }
                    continue;
                }
                Some(Answer::Back) if self.is_hosting() => return None,
                Some(Answer::Back) => (usize::MAX, How::Chosen),
                _ => {
                    std::thread::sleep(Duration::from_millis(8));
                    continue;
                }
            };
            let what = lines.get(n).filter(|l| l.works).map(|l| l.what).or((n == usize::MAX).then_some(Do::Leave));
            let Some(what) = what.filter(|w| how == How::Chosen || matches!(w, Do::Protocol | Do::Consoles | Do::Rollback | Do::Delay | Do::Lock)) else { continue };
            at = what;
            shown = None;
            self.over_lobby = true;
            let done = self.do_in_lobby(dirs, what, how);
            self.over_lobby = false;
            if done || self.closing {
                return None;
            }
        }
    }

    /// True: the lobby's page is left.
    fn do_in_lobby(&mut self, dirs: &Dirs, what: Do, how: How) -> bool {
        let Some(session) = &mut self.netplay else { return true };
        if how == How::Alt {
            match what {
                Do::Rollback => session.reset_rollback(),
                Do::Lock => session.set_locked(false),
                _ => {
                    let (rules, usual) = (session.rules, session.usual());
                    session.set_rules(match what {
                        Do::Protocol => Rules { packets: usual.packets, ..rules },
                        Do::Consoles => Rules { each: usual.each, ..rules },
                        Do::Delay => Rules { delay: usual.delay, ..rules },
                        _ => rules,
                    });
                }
            }
            return false;
        }
        let up = how.turn();
        let rules = session.rules;
        let most = session.offer.as_ref().map_or(0, |o| abilities(&o.core).most_rollback.min(MOST_ROLLBACK));
        // Once around if it was chosen, else as far as it goes
        let step = |now: u64, most: u64| match up {
            None => (now + 1) % (most + 1),
            Some(true) => (now + 1).min(most),
            Some(false) => now.saturating_sub(1),
        };
        match what {
            Do::Protocol => session.set_rules(Rules { packets: !rules.packets, ..rules }),
            Do::Consoles => session.set_rules(Rules { each: !rules.each, ..rules }),
            Do::Rollback => session.set_rollback(step(rules.rollback, most)),
            Do::Delay => {
                session.set_rules(Rules { delay: next_delay(rules.delay, MOST_DELAY, up), ..rules });
            }
            Do::Proceed => {
                if let Err(e) = session.start() {
                    session.news.push_back(e);
                }
            }
            Do::Lock => session.set_locked(!session.locked),
            Do::Kick => {
                let others: Vec<(u8, String)> = session.members.iter().filter(|m| m.id != HOST).map(|m| (m.id, m.name.clone())).collect();
                let lines: Vec<_> = others.iter().map(|o| (o.1.clone(), String::new())).collect();
                if let (Some(n), Some(session)) = (self.pick(t!("Kick..."), t!("They cannot join again until hosting stops."), "", &lines), &mut self.netplay) {
                    session.kick(others[n].0);
                }
            }
            Do::Core => {
                let Some(core) = session.offer.as_ref().and_then(|o| crate::cores::by_id(&o.core)) else { return false };
                if !self.may_download() {
                    return false;
                }
                let (progress, dest) = (Arc::new(Progress::default()), dirs.core_path(core));
                let shared = progress.clone();
                let result = self.wait(&t!("Downloading {name}", name = core.name), &progress, move || crate::cores::download(core, &dest, &shared));
                if let Some(session) = &mut self.netplay {
                    session.look_at_core();
                }
                if let Some(Err(e)) = result {
                    self.pick(core.name, "", &t!("Download failed: {e}", e), &[(t!("OK").to_string(), String::new())]);
                }
            }
            Do::Select => return true,
            Do::Leave => {
                let title = if session.is_host { t!("Stop Hosting") } else { t!("Leave Lobby") };
                let alone = session.members.len() < 2 || session.is_joining();
                if alone || self.pick(title, "", "", &[(t!("Cancel").to_string(), String::new()), (title.to_string(), String::new())]) == Some(1) {
                    if let Some(session) = &mut self.netplay {
                        session.leave();
                    }
                }
            }
        }
        false
    }

    /// For the process that keeps it while the game runs
    pub fn take_netplay(&mut self) -> (Option<Session>, Option<Launch>) {
        (self.netplay.take(), self.launch.take())
    }
}
