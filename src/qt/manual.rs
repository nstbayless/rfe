//! A game's manual: from the menu that it has, and while it is played
use super::*;
use crate::booklet::{Booklet, Layout, Way};
use crate::cores::Progress;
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

impl Qt {
    /// Opens the only one, or lets the user choose. If there is none, it can be downloaded.
    pub(super) fn show_manual(&mut self, dirs: &Dirs, title: &str, system: &str, rom: &Path) -> Result<(), String> {
        let title = format!("{title}\n{}", t!("Manual"));
        let mut problem = String::new();
        let mut server: Option<Box<dyn Server>> = None;
        let mut at = 0;
        let far = self.far_manuals(rom).unwrap_or_else(|e| {
            problem = e;
            Vec::new()
        });
        loop {
            if self.closing {
                return Ok(());
            }
            let all = manuals::all(dirs, rom, &far);
            match all.as_slice() {
                [] => {
                    let mut text = t!("No manual found.\nDirectory: {folder}", folder = manuals::folder(dirs, rom).display());
                    let key = self.secrets.get(SCREENSCRAPER);
                    let mut lines = Vec::new();
                    if !manuals::has_system(system) {
                    } else if key.is_empty() {
                        text = format!("{text}\n{}", t!("ScreenScraper requires an API key."));
                        lines.push(line(t!("Enter API key"), t!("Developer ID and password. Format: id:password")));
                    } else {
                        lines.push(line(t!("Search ScreenScraper"), t!("Manuals for this ROM and for games with similar names")));
                    }
                    if self.pick_at(&title, &text, &std::mem::take(&mut problem), &lines, 0, false).is_none() {
                        return Ok(());
                    }
                    let result = if key.is_empty() { self.enter_scraper_key() } else { self.scrape_manual(dirs, &title, system, rom, key) };
                    problem = result.err().unwrap_or_default();
                }
                [one] => return self.open_manual(dirs, rom, one, &mut server),
                all => {
                    let lines: Vec<Line> = all.iter().map(|m| line(&m.id, if m.file.is_some() { "" } else { t!("On the server") })).collect();
                    let Some((n, _)) = self.pick_at(&title, "", &std::mem::take(&mut problem), &lines, at, false) else { return Ok(()) };
                    at = n;
                    let Some(manual) = all.get(n) else { continue };
                    match self.open_manual(dirs, rom, manual, &mut server) {
                        Err(e) => problem = e,
                        Ok(()) if self.menu.is_none() => return Ok(()),
                        Ok(()) => {}
                    }
                }
            }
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

    fn enter_scraper_key(&mut self) -> Result<(), String> {
        let typed = self.type_in(t!("ScreenScraper API key"), t!("Developer ID and password. Format: id:password"), "", None);
        typed.filter(|k| !k.trim().is_empty()).map_or(Ok(()), |key| self.save_key(SCREENSCRAPER, &key))
    }

    /// Lists what the site has, first for this very ROM, and downloads what is chosen.
    fn scrape_manual(&mut self, dirs: &Dirs, title: &str, system: &str, rom: &Path, key: String) -> Result<(), String> {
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
            match self.wait(t!("Downloading manual..."), &progress, move || manuals::download(&offer, &dest, &shared)) {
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
                let done = self.wait(t!("Downloading manual..."), &progress, move || {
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
                    Action::Back => {
                        over = true;
                        break;
                    }
                    _ => false,
                };
                menu.rustle(done);
            }
            if over {
                menu.close_book();
                break;
            }
            let now = (book.label(), book.pair(), book.is_zoomed(), book.layout());
            if said.as_ref() != Some(&now) {
                menu.say_page(book);
                said = Some(now);
            }
            std::thread::sleep(Duration::from_millis(3));
        }
        (self.book, self.mode, self.held) = (None, before, None);
        self.actions.clear();
        self.pressed.clear();
        self.answers.clear();
    }
}
