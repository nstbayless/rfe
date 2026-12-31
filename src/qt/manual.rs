//! A game's manual: from the menu that it has, and while it is played
use super::*;
use crate::booklet::{Booklet, Layout, Way};
use crate::cores::Progress;
use super::servers::Later;
use crate::home::Line;
use crate::manuals::{self, Manual, Offer, Wanted};
use crate::remote::{Address, Server};
use crate::warm::Warm;
use std::sync::Arc;

/// Those that are here
pub(super) fn count(dirs: &Dirs, rom: &Path) -> String {
    match manuals::all(dirs, rom, &[]).len() as u64 {
        0 => String::new(),
        n => tn!("{n} PDF", "{n} PDFs", n),
    }
}

fn line(name: &str, note: &str) -> Line {
    Line { name: name.into(), note: note.into(), ..Default::default() }
}

/// The key is entered on the main screen only, also for a game that is being played.
fn no_key() -> &'static str {
    t!("Sign-in required: enter your ScreenScraper key in ReallyFriendlyEmulator's library, under Settings > Integrations")
}

/// Where to look for other manuals
enum Look {
    Server,
    ScreenScraper,
}

impl Qt {
    /// Lists those that there are, and offers to look for others. Its server is only asked at once if there is none.
    pub(super) fn show_manual(&mut self, dirs: &Dirs, title: &str, system: &str, rom: &Path) -> Result<(), String> {
        let title = format!("{title}\n{}", t!("Manual"));
        let mut problem = String::new();
        let mut server: Option<Box<dyn Server>> = None;
        let mut far = Vec::new();
        let is_far = Address::of(rom).is_some();
        let mut coming = if manuals::all(dirs, rom, &[]).is_empty() { self.look_there(rom, manuals::there) } else { Later::none() };
        let mut said = String::new();
        let mut at = 0;
        loop {
            if self.closing {
                return Ok(());
            }
            match coming.take() {
                Some(Ok(found)) => {
                    let before = manuals::all(dirs, rom, &far).len();
                    far = found;
                    // The hand stays where the user has moved it.
                    if at > 0 {
                        at += manuals::all(dirs, rom, &far).len().saturating_sub(before);
                    }
                }
                Some(Err(e)) => problem = e,
                None => {}
            }
            let all = manuals::all(dirs, rom, &far);
            let key = self.secrets.get(SCREENSCRAPER);
            let name = self.server_name(rom);
            let there = t!("on {server}", server = name);
            let mut lines: Vec<Line> = all.iter().map(|m| line(&m.id, if m.file.is_some() { "" } else { &there })).collect();
            let mut more = Vec::new();
            if is_far {
                more.push(Look::Server);
                lines.push(line(t!("Scan Server for Manuals..."), &name));
            }
            if manuals::has_system(system) {
                more.push(Look::ScreenScraper);
                let note = if key.is_empty() { no_key() } else { t!("Manuals for this ROM and for games with similar names") };
                lines.push(Line { grey: key.is_empty(), ..line(t!("Search ScreenScraper..."), note) });
            }
            let text = match std::mem::take(&mut said) {
                said if !said.is_empty() => said,
                _ if coming.is_coming() => t!("Looking for manuals on {server}...", server = name),
                _ if all.is_empty() => t!("No manual found.\nDirectory: {folder}", folder = manuals::folder(dirs, rom).display()),
                _ => String::new(),
            };
            let n = match self.pick_until(&title, &text, &std::mem::take(&mut problem), &lines, at, false, &|| coming.is_here()) {
                Ok(Some((n, _))) => n,
                Ok(None) => return Ok(()),
                Err(()) => {
                    at = self.pointed();
                    continue;
                }
            };
            at = n;
            let result = match (all.get(n), n.checked_sub(all.len()).and_then(|i| more.get(i))) {
                (Some(manual), _) => match self.open_manual(dirs, rom, manual, &mut server) {
                    Ok(()) if self.menu.is_none() => return Ok(()),
                    result => result,
                },
                (_, Some(Look::Server)) => self.far_manuals(rom).map(|found| {
                    (far, coming) = (found, Later::none());
                    let new = manuals::all(dirs, rom, &far).iter().filter(|m| !all.iter().any(|a| a.id == m.id)).count();
                    said = if new == 0 { t!("No other manuals on {server}", server = name) } else { tn!("{n} manual found", "{n} manuals found", new as u64) };
                    at = if new == 0 { n } else { 0 };
                }),
                (_, Some(Look::ScreenScraper)) if key.is_empty() => Err(no_key().into()),
                (_, Some(Look::ScreenScraper)) => self.scrape_manual(dirs, &title, system, rom, key),
                _ => Ok(()),
            };
            problem = result.err().unwrap_or_default();
        }
    }

    fn far_manuals(&mut self, rom: &Path) -> Result<Vec<(String, String, u64)>, String> {
        let Some(address) = Address::of(rom) else { return Ok(Vec::new()) };
        let Some(mut server) = self.connect(&address)? else { return Ok(Vec::new()) };
        let found = self.wait(&t!("Connecting to {server} ...", server = address.server()), &Arc::default(), move || {
            server.hurry();
            manuals::there(&mut *server, &address)
        });
        found.unwrap_or(Ok(Vec::new())).map_err(|e| e.to_string())
    }

    /// Lists what the site has, first for this very ROM, and downloads what is chosen.
    fn scrape_manual(&mut self, dirs: &Dirs, title: &str, system: &str, rom: &Path, key: String) -> Result<(), String> {
        if !self.may_download() {
            return Ok(());
        }
        let release = crate::library::entry_of(dirs, rom).unwrap_or_default().release;
        let file = match Address::of(rom) {
            Some(_) => Warm::new(dirs, self.settings.cache_limits()).as_it_is(rom),
            None => Some(rom.to_path_buf()),
        };
        let wanted = Wanted { system: system.into(), rom: rom.into(), file, release };
        let progress: Arc<Progress> = Arc::default();
        let shared = progress.clone();
        let Some(found) = self.wait(t!("Searching ScreenScraper..."), &progress, move || manuals::search(&key, &wanted, &shared)) else { return Ok(()) };
        // Those for this ROM one by one, of the others one line for each game
        let mut rows: Vec<(Line, Vec<Offer>)> = Vec::new();
        for game in found? {
            if game.exact {
                rows.extend(game.offers.iter().map(|o| (Line { value: o.region.clone(), ..line(&game.title, t!("Exact match")) }, vec![o.clone()])));
            } else {
                let value = match game.offers.as_slice() {
                    [one] => one.region.clone(),
                    all => tn!("{n} PDF", "{n} PDFs", all.len() as u64),
                };
                rows.push((Line { value, ..line(&game.title, t!("Similar name")) }, game.offers));
            }
        }
        let lines: Vec<Line> = rows.iter().map(|r| r.0.clone()).collect();
        let (mut at, mut problem) = (0, String::new());
        while let Some((n, _)) = self.pick_at(title, "", &std::mem::take(&mut problem), &lines, at, false) {
            at = n;
            let Some((game, offers)) = rows.get(n) else { continue };
            let offer = match offers.as_slice() {
                [one] => one,
                all => {
                    let regions: Vec<Line> = all.iter().map(|o| line(&o.region, "")).collect();
                    let Some((n, _)) = self.pick_at(&format!("{}\n{}", game.name, t!("Manual")), "", "", &regions, 0, false) else { continue };
                    &all[n.min(all.len() - 1)]
                }
            };
            let progress: Arc<Progress> = Arc::default();
            let (offer, dest, shared) = (offer.clone(), manuals::dest(dirs, rom), progress.clone());
            match self.wait(&t!("Downloading {name} from {server}", name = game.name, server = "ScreenScraper"), &progress, move || manuals::download(&offer, &dest, &shared)) {
                Some(Ok(())) => return Ok(()),
                Some(Err(e)) => problem = e,
                None => {}
            }
        }
        Ok(())
    }

    /// The desktop window leaves it to the system's PDF viewer.
    fn open_manual(&mut self, dirs: &Dirs, rom: &Path, manual: &Manual, server: &mut Option<Box<dyn Server>>) -> Result<(), String> {
        let file = match &manual.file {
            Some(file) => file.clone(),
            None => {
                let Some(address) = Address::of(rom) else { return Err(t!("Not a remote game.").into()) };
                let connected = match server.take() {
                    Some(server) => Some(server),
                    None => self.connect(&address)?,
                };
                let Some(mut connected) = connected else { return Ok(()) };
                let progress: Arc<Progress> = Arc::default();
                let (dirs, manual, shared) = (dirs.clone(), manual.clone(), progress.clone());
                let title = t!("Downloading {name} from {server}", name = manual.id, server = self.server_name(rom));
                let done = self.wait(&title, &progress, move || {
                    let result = manuals::bring(&mut *connected, &dirs, &manual, &shared);
                    (connected, result)
                });
                let Some((connected, result)) = done else { return Ok(()) };
                // After a failure the connection may be of no more use.
                *server = Some(connected).filter(|_| result.is_ok());
                result?
            }
        };
        if self.menu.is_none() {
            unsafe { rfq_open_file(CString::new(file.as_os_str().as_bytes()).unwrap_or_default().as_ptr()) };
            return Ok(());
        }
        self.leaf_through(Booklet::open(&file)?);
        Ok(())
    }

    /// Until the user goes back
    fn leaf_through(&mut self, mut book: Booklet) {
        if let Some(layout) = self.settings.manual_layout(book.id()).and_then(|l| Layout::from_id(&l)) {
            book.lay_out(layout);
        }
        if let Some((_, places)) = self.places.take().filter(|p| p.0 == book.id()) {
            book.places = places;
        }
        let before = std::mem::replace(&mut self.mode, Mode::Book);
        self.actions.clear();
        self.pressed.clear();
        self.book = Some(book);
        if let Some(menu) = &mut self.menu {
            menu.open_book();
        }
        let mut said = None;
        while !self.poll().quit {
            let mut actions = std::mem::take(&mut self.actions);
            for (id, source) in std::mem::take(&mut self.pressed) {
                actions.extend(self.pads.host(id).and_then(|h| action(h.model, source)));
            }
            let (Some(book), Some(menu)) = (&mut self.book, &mut self.menu) else { break };
            let mut over = false;
            let was_zoomed = book.is_zoomed();
            for action in actions {
                let done = match action {
                    Action::Up => book.go(Way::Up),
                    Action::Down => book.go(Way::Down),
                    Action::Left => book.go(Way::Left),
                    Action::Right => book.go(Way::Right),
                    Action::Click(x, _) => book.click(x),
                    Action::Alt | Action::Type('s' | 'S') => book.look_at_both(),
                    Action::Erase | Action::Type('\u{7f}') => {
                        let done = book.next_layout();
                        if done {
                            self.settings.set_manual_layout(book.id(), book.chosen().map(Layout::id)).unwrap_or_else(|e| eprintln!("{e}"));
                        }
                        done
                    }
                    Action::Accept | Action::Done => {
                        book.zoom();
                        true
                    }
                    Action::Back if book.is_zoomed() => {
                        book.zoom();
                        true
                    }
                    Action::Back => {
                        over = true;
                        break;
                    }
                    _ => false,
                };
                if book.is_zoomed() != was_zoomed {
                    // What moved about does not turn pages now.
                    self.held = None;
                }
                menu.rustle(done);
            }
            if over {
                menu.close_book();
                break;
            }
            if book.is_zoomed() {
                let keys = unsafe { rfq_menu_arrows() };
                let key = |way: c_int| (keys >> way & 1) as f32;
                let (keyed, pushed) = ((key(3) - key(2), key(1) - key(0)), self.pads.push());
                book.steer(if keyed == (0.0, 0.0) { pushed } else { keyed });
            }
            let now = (book.label(), book.pair(), book.is_zoomed(), book.layout());
            if said.as_ref() != Some(&now) {
                menu.say_page(book);
                said = Some(now);
            }
            std::thread::sleep(Duration::from_millis(3));
        }
        self.places = self.book.take().map(|b| (b.id().into(), b.places.clone()));
        (self.mode, self.held) = (before, None);
        self.actions.clear();
        self.pressed.clear();
        self.answers.clear();
    }
}
