//! rfe as an HTTP gamepad of another one: how it finds that, and what is seen and done while it is one. The connection is
//! webpad/guest.rs's.
use super::dns_pages::How;
use super::netplay_pages::Shown;
use super::*;
use crate::camera::Camera;
use crate::input::{Player, TARGETS};
use crate::netplay::find::Finder;
use crate::netplay::identity;
use crate::webpad::{self, Guest, View};

pub(super) const NAME: &str = "RFE HTTP-Gamepad";

/// What another process of rfe is to do: this address, or `SCAN`
pub const OPTION: &str = "--http-gamepad";
const SCAN: &str = "scan";

/// This one's number, the same each time
fn own_id(dirs: &Dirs) -> String {
    let known = identity::get(dirs, "http gamepad").as_str().filter(|i| i.len() == 8 && i.bytes().all(|b| b.is_ascii_hexdigit())).map(String::from);
    known.unwrap_or_else(|| {
        let new = format!("{:08x}", crate::netplay::link::random() as u32);
        identity::set(dirs, "http gamepad", new.clone().into()).unwrap_or_else(|e| eprintln!("rfe: {e}"));
        new
    })
}

impl Qt {
    /// Lets the user choose whose gamepad this is to be.
    pub(super) fn join_as_gamepad(&mut self, dirs: &Dirs) {
        const OWN: usize = 3;
        let mut finder = Finder::for_gamepads();
        let (mut at, mut shown) = (0, None);
        while !self.closing {
            finder.update();
            let found: Vec<_> = finder.found().into_iter().filter(|f| f.notice.lobby != webpad::number()).collect();
            let mut lines = vec![
                (t!("Enter URL...").to_string(), String::new(), t!("As shown on the host's gamepad screen").to_string(), true),
                (t!("Scan QR Code...").to_string(), String::new(), t!("With this device's camera").to_string(), true),
                (t!("Rescan Local Area Network...").to_string(), String::new(), t!("Tailscale devices too").to_string(), true),
            ];
            lines.extend(found.iter().map(|f| {
                let n = &f.notice;
                let mut about = vec![tn!("{n} HTTP gamepad", "{n} HTTP gamepads", n.players as u64), f.at.to_string()];
                about.extend(f.tailscale.then(|| "Tailscale".to_string()));
                (if n.game.is_empty() { n.host.clone() } else { format!("{}: {}", n.host, n.game) }, String::new(), about.join(" · "), true)
            }));
            let text = if !found.is_empty() { "" } else if finder.is_new() { t!("Searching...") } else { t!("None found. HTTP Gamepad must be on in the host's settings.") };
            let page = Shown { title: format!("{} ({NAME})", t!("Join")), text: text.into(), lines, ..Default::default() };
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
            let line = self.line_now();
            let chosen = match self.answer() {
                Some(Answer::Back) => return,
                Some(Answer::Line(0)) => {
                    shown = None;
                    self.type_url(dirs)
                }
                Some(Answer::Line(1)) => Some(SCAN.to_string()),
                Some(Answer::Line(2)) => {
                    finder.again();
                    None
                }
                Some(Answer::Line(n)) => found.get(n - OWN).map(|f| format!("http://{}/", f.at)),
                _ => {
                    std::thread::sleep(Duration::from_millis(8));
                    None
                }
            };
            if shown.is_none() || chosen.is_some() {
                at = line;
            }
            if let Some(chosen) = chosen {
                self.go_as_gamepad(dirs, &chosen);
                shown = None;
            }
        }
    }

    fn type_url(&mut self, dirs: &Dirs) -> Option<String> {
        let (mut problem, mut typed) = (String::new(), identity::get(dirs, "http gamepad url").as_str().map(String::from));
        loop {
            let text = self.type_in(t!("URL"), &t!("For example {url}", url = "http://192.168.1.5:5139"), &problem, typed.as_deref())?;
            match webpad::parse(&text) {
                Ok(_) => {
                    identity::set(dirs, "http gamepad url", text.trim().into()).unwrap_or_else(|e| eprintln!("rfe: {e}"));
                    return Some(text);
                }
                Err(e) => (problem, typed) = (e, Some(text)),
            }
        }
    }

    /// The desktop window has no room for a game that is not its own: another process has a window for it.
    fn go_as_gamepad(&mut self, dirs: &Dirs, what: &str) {
        if self.menu.is_some() {
            return self.be_gamepad(dirs, what);
        }
        let started = crate::cores::program().and_then(|p| std::process::Command::new(p).args(["--big-picture", OPTION, what]).spawn());
        match started {
            // So that nothing is left of it when it ends
            Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
            Err(e) => drop(self.pick(NAME, "", &e.to_string(), &[(t!("OK").to_string(), String::new())])),
        }
    }

    /// `what`: an address, or `SCAN`. Until the user has enough of it
    pub fn be_gamepad(&mut self, dirs: &Dirs, what: &str) {
        let url = if what == SCAN { self.scan_code() } else { Ok(Some(what.to_string())) };
        let result = url.and_then(|url| url.map(|u| webpad::parse(&u)).transpose());
        match result {
            Ok(Some((host, port))) => self.play_as_gamepad(dirs, Guest::join(host, port, own_id(dirs))),
            Ok(None) => {}
            Err(e) => drop(self.pick(NAME, "", &e, &[(t!("OK").to_string(), String::new())])),
        }
        self.leave_view();
    }

    fn leave_view(&mut self) {
        (self.view, self.mode, self.held) = (None, Mode::Menu, None);
        unsafe { rfq_watch_keys(false) };
        #[cfg(target_os = "android")]
        crate::android::wear(None);
        self.forget_presses();
        self.actions.clear();
        self.answers.clear();
    }

    /// Shows what the camera sees until there is a code with an address in it. None: the user went back.
    fn scan_code(&mut self) -> Result<Option<String>, String> {
        let mut camera = Camera::open()?;
        self.actions.clear();
        self.pressed.clear();
        (self.view, self.mode) = (Some(View::default()), Mode::View);
        let mut said = t!("Point the camera at the QR code");
        if let Some(menu) = &mut self.menu {
            menu.open_view(said);
        }
        while !self.poll().quit {
            let mut actions = std::mem::take(&mut self.actions);
            for (id, source) in std::mem::take(&mut self.pressed) {
                actions.extend(self.pads.host(id).and_then(|h| action(h.model, source)));
            }
            if actions.contains(&Action::Back) {
                break;
            }
            let (Some(view), Some(menu)) = (&mut self.view, &mut self.menu) else { break };
            if let Some(picture) = camera.picture()? {
                let (w, h) = (picture.size.0.max(1) as f32, picture.size.1.max(1) as f32);
                let (width, height) = menu.size();
                let scale = (width as f32 / w).min(height as f32 / h);
                let (wide, high) = ((w * scale) as i32, (h * scale) as i32);
                view.place(vec![(0, [(width as i32 - wide) / 2, (height as i32 - high) / 2, wide, high])]);
                view.put(0, picture);
            }
            if let Some(text) = camera.code() {
                if webpad::parse(&text).is_ok() && text.contains("://") {
                    menu.confirm_sound();
                    return Ok(Some(text));
                }
                let other = t!("That QR code has no address of an HTTP gamepad.");
                if said != other {
                    said = other;
                    menu.open_view(said);
                }
            }
            std::thread::sleep(Duration::from_millis(4));
        }
        Ok(None)
    }

    fn play_as_gamepad(&mut self, dirs: &Dirs, mut guest: Guest) {
        let layouts = Layouts { path: dirs.layouts.clone() };
        // What the user wants to see of one screen, and of two
        let mut shows = ["show", "both"];
        // The layouts that were chosen here, by gamepad
        let mut chosen: HashMap<u32, usize> = HashMap::new();
        let mut known: Option<(Option<crate::setup::PadType>, Vec<Host>)> = None;
        let mut words: Option<String> = None;
        // What was held when a game began or ended does nothing until it is released.
        let (mut stale, mut finger, mut was_held) = (0u32, false, true);
        (self.view, self.mode) = (Some(View::default()), Mode::View);
        self.actions.clear();
        self.pressed.clear();
        unsafe { rfq_watch_keys(true) };
        loop {
            if self.poll().quit || self.view.is_none() {
                break;
            }
            if guest.is_replaced() {
                self.leave_view();
                self.pick(NAME, "", t!("This gamepad is used by another window now."), &[(t!("OK").to_string(), String::new())]);
                break;
            }
            let seen = guest.seen();
            let hosts: Vec<Host> = self.pads.hosts().into_iter().filter(|h| !h.model.is_web()).collect();
            if known.as_ref() != Some(&(seen.pad.clone(), hosts.clone())) {
                let other = known.as_ref().is_none_or(|k| k.0 != seen.pad);
                if other {
                    chosen.clear();
                }
                self.pads.players = players(&layouts, &hosts, seen.pad.as_ref(), &chosen);
                self.use_keys(seen.pad.is_none());
                known = Some((seen.pad.clone(), hosts));
                if other {
                    stale = u32::MAX;
                }
            }
            let what = shows[seen.dual as usize];
            let size = self.menu.as_ref().map_or((1, 1), Menu::size);
            guest.show(size, what);
            #[cfg(target_os = "android")]
            crate::android::wear(seen.pad.clone().map(|p| crate::touchpad::Face::Game(p, shape_of(&seen.places))));
            // What there is to see
            let (connected, before, problem) = guest.standing();
            let text = match (connected, before) {
                (false, false) if problem.is_empty() => t!("Connecting...").into(),
                (false, false) => t!("Cannot connect: {e}\nTrying again...", e = problem),
                (false, true) => t!("Connection lost. Reconnecting...").into(),
                _ if !seen.game => t!("Connected. The host shows a menu on its screen: the gamepads here work there.").into(),
                _ if what == "hide" => t!("The game is on the host's screen.").into(),
                _ => String::new(),
            };
            let Some(view) = &mut self.view else { break };
            view.place(seen.places.clone());
            (0..2).for_each(|d| if let Some(picture) = guest.picture(d) { view.put(d, picture) });
            // Until there is a picture, what was said before stays.
            let text = if text.is_empty() && view.is_empty() { words.clone() } else { Some(text).filter(|t| !t.is_empty()) };
            if words != text || words.is_none() && text.is_some() {
                if let (Some(text), Some(menu)) = (&text, &mut self.menu) {
                    let leave = ways_to_menu(self.pause_by.0);
                    menu.show(&Page { title: NAME, subtitle: &guest.host, text: &format!("{text}\n\n{leave}"), ..Default::default() });
                }
                view.renew();
                words = text;
            }
            self.shows_words = words.is_some();
            // What is done
            let by = self.pause_by.0;
            let mut wants_menu = std::mem::take(&mut self.guide);
            for (_, source) in std::mem::take(&mut self.pressed) {
                wants_menu |= source == Source::Button(Button::Guide) && by.guide && !self.from_steam;
            }
            let held_long = by.hold > 0 && self.pads.wants_menu(Duration::from_secs(by.hold.into()));
            wants_menu |= held_long && !was_held;
            was_held = held_long;
            for action in std::mem::take(&mut self.actions) {
                let touches = words.is_none() && seen.game;
                match action {
                    Action::Back => wants_menu = true,
                    Action::Click(x, y) if touches => {
                        guest.say(serde_json::json!({ "t": "down", "i": 1, "x": x, "y": y }));
                        finger = true;
                    }
                    Action::Hover(x, y) if finger => guest.say(serde_json::json!({ "t": "move", "i": 1, "x": x, "y": y })),
                    Action::Release if finger => {
                        guest.say(serde_json::json!({ "t": "up", "i": 1 }));
                        finger = false;
                    }
                    _ => {}
                }
            }
            let mut held = held_now(&mut self.pads, self.keys, seen.pad.as_ref().is_some_and(|p| p.turns));
            stale &= held[..16].iter().enumerate().fold(0, |all, (t, far)| all | ((*far > 0.3) as u32) << t);
            (0..16).filter(|t| stale >> t & 1 == 1).for_each(|t| held[t] = 0.0);
            if !wants_menu {
                guest.hold(&held);
                std::thread::sleep(Duration::from_millis(2));
                continue;
            }
            guest.hold(&[0.0; TARGETS]);
            if finger {
                guest.say(serde_json::json!({ "t": "up", "i": 1 }));
                finger = false;
            }
            if self.gamepad_menu(&guest, &seen, &mut shows, &mut chosen, &layouts) {
                break;
            }
            // Everything as it was
            (self.mode, words, known, stale, was_held) = (Mode::View, None, known.map(|k| (k.0, Vec::new())), u32::MAX, true);
            self.view.iter_mut().for_each(View::renew);
            self.forget_presses();
            self.actions.clear();
            unsafe { rfq_watch_keys(true) };
        }
        self.pads.players.clear();
        self.leave_view();
    }

    /// The menu of this side. True: it is to end.
    fn gamepad_menu(&mut self, guest: &Guest, seen: &webpad::Seen, shows: &mut [&'static str; 2], chosen: &mut HashMap<u32, usize>, layouts: &Layouts) -> bool {
        #[derive(Clone, Copy, PartialEq)]
        enum Line { Resume, Suspend, Screen, Buttons, Leave }
        unsafe { rfq_watch_keys(false) };
        self.mode = Mode::Menu;
        #[cfg(target_os = "android")]
        crate::android::wear(None);
        self.pads.hush(None);
        self.pads.begin_quiet();
        // Whose buttons: the one that was used last
        let mine = self.pads.hosts().into_iter().find(|h| Some(h.id) == self.primary && h.model.kind.is_mapped());
        let mut at = 0;
        loop {
            let choices: &[(&str, &str)] = if seen.dual { &[("top", t!("Top")), ("bottom", t!("Bottom")), ("both", t!("Both")), ("hide", t!("Hide"))] } else { &[("show", t!("Show")), ("hide", t!("Hide"))] };
            let now = shows[seen.dual as usize];
            let mut all = vec![(Line::Resume, (t!("Resume").to_string(), String::new(), String::new(), true))];
            if seen.game {
                all.push((Line::Suspend, (t!("Suspend Menu of the Host").to_string(), String::new(), guest.host.clone(), true)));
            }
            all.push((Line::Screen, (t!("Screen").to_string(), choices.iter().find(|c| c.0 == now).map_or("", |c| c.1).into(), t!("Which part of the game is shown here").into(), true)));
            let maps = mine.as_ref().zip(seen.pad.as_ref()).map(|(h, pad)| (h, mappings(&pad.system, h.model, pad, layouts.get(&pad.system, pad, h.model))));
            if let Some((host, (list, best))) = &maps {
                let map = &list[*chosen.get(&host.id).unwrap_or(best)];
                let note = if map.warnings.is_empty() { host.name.clone() } else { format!("\u{26a0} {}", map.warnings.join(" · ")) };
                all.push((Line::Buttons, (t!("Buttons").to_string(), capital(&crate::text::shown(&map.name)), note, true)));
            }
            all.push((Line::Leave, (t!("Disconnect").to_string(), String::new(), String::new(), true)));
            let page = Shown { title: NAME.into(), text: guest.host.clone(), lines: all.iter().map(|l| l.1.clone()).collect(), resets: true, ..Default::default() };
            let Some((n, how)) = self.pick_or_alt(&page, at) else { return self.closing };
            at = n;
            match (all[n].0, how) {
                (Line::Resume, How::Chosen) => return false,
                (Line::Suspend, How::Chosen) => {
                    guest.say(serde_json::json!({ "t": "home" }));
                    return false;
                }
                (Line::Leave, How::Chosen) => return true,
                (Line::Screen, _) => {
                    let place = choices.iter().position(|c| c.0 == now).unwrap_or(0);
                    let next = match how {
                        How::Alt => if seen.dual { 2 } else { 0 },
                        How::Turned(false) => (place + choices.len() - 1) % choices.len(),
                        _ => (place + 1) % choices.len(),
                    };
                    shows[seen.dual as usize] = ["top", "bottom", "both", "hide", "show"].into_iter().find(|w| *w == choices[next].0).unwrap_or("hide");
                }
                (Line::Buttons, _) => if let Some((host, (list, best))) = maps {
                    let place = *chosen.get(&host.id).unwrap_or(&best);
                    let next = match how {
                        How::Alt => best,
                        How::Turned(false) => (place + list.len() - 1) % list.len(),
                        _ => (place + 1) % list.len(),
                    };
                    chosen.insert(host.id, next);
                },
                _ => {}
            }
        }
    }

    /// Has the keyboard do what it does for the emulated pad, or in the menus: there Enter and Backspace too.
    fn use_keys(&self, in_menu: bool) {
        let layout = self.pads.players.iter().find(|p| p.host.id == KEYBOARD).map(|p| p.layout.clone()).unwrap_or_default();
        let mut keys: Vec<(i32, i32)> = layout.iter().enumerate().flat_map(|(t, all)| all.iter().filter_map(move |s| if let Source::Key(k) = s { Some((*k, t as i32)) } else { None })).collect();
        if in_menu {
            keys.extend([(0x0100_0004, 0), (0x0100_0003, 8)]);
            // Enter is Start in games.
            keys.retain(|k| *k != (0x0100_0004, 3));
        }
        let (codes, targets): (Vec<i32>, Vec<i32>) = keys.into_iter().unzip();
        unsafe { rfq_set_keys(codes.as_ptr(), targets.as_ptr(), codes.len() as c_int) };
    }
}

/// Everyone with a gamepad here is the same player there.
fn players(layouts: &Layouts, hosts: &[Host], pad: Option<&crate::setup::PadType>, chosen: &HashMap<u32, usize>) -> Vec<Player> {
    hosts.iter().map(|host| {
        let layout = match pad {
            Some(pad) => {
                let (mut all, best) = mappings(&pad.system, host.model, pad, layouts.get(&pad.system, pad, host.model));
                all.swap_remove(chosen.get(&host.id).copied().filter(|n| *n < all.len()).unwrap_or(best)).layout
            }
            None if host.id == KEYBOARD => crate::input::KEYS.map(|k| vec![Source::Key(k)]),
            None => webpad::in_menus(host.model),
        };
        Player { host: host.clone(), port: 0, layout, aims: false, turns: false, c_buttons: false }
    }).collect()
}

/// How the menu of this side is opened
fn ways_to_menu(by: crate::settings::PauseBy) -> String {
    let mut ways = vec!["Esc"];
    ways.extend(by.guide.then_some(t!("Guide")));
    ways.extend((by.hold > 0).then_some(t!("holding Select and Start")));
    t!("Menu and disconnecting: {ways}", ways = ways.join(", "))
}

/// How far each target is pressed by all of them
fn held_now(pads: &mut Pads, keys: u32, turns: bool) -> [f32; TARGETS] {
    let mut input = pads.read(keys);
    if turns {
        // A knob is turned there, by the stick as it is.
        let far = |s: (i16, i16)| (s.0 as i32).pow(2) + (s.1 as i32).pow(2);
        if let Some(stick) = pads.left_sticks().into_iter().max_by_key(|s| far(*s)) {
            (input.sticks[0][0], input.sticks[0][1]) = stick;
        }
    }
    let part = |v: i16| v as f32 / 32767.0;
    std::array::from_fn(|t| {
        let button = (input.buttons[0] >> (t % 16) & 1) as f32;
        match t {
            12 | 13 => part(input.triggers[0][t - 12]).max(0.0),
            0..=15 => button,
            _ => part(input.sticks[0][(t - 16) / 2]).max(-1.0) * if t % 2 == 0 { -1.0 } else { 1.0 },
        }.clamp(0.0, 1.0)
    })
}

/// Of all that is shown, its width by its height
#[cfg(target_os = "android")]
fn shape_of(places: &[(usize, [i32; 4])]) -> f32 {
    let most = |i: usize| places.iter().map(|p| p.1[i] + p.1[i + 2]).max().unwrap_or(4) - places.iter().map(|p| p.1[i]).min().unwrap_or(0);
    // So that it does not follow each pixel of what follows it
    (most(0) as f32 / most(1).max(1) as f32 * 10.0).round() / 10.0
}
