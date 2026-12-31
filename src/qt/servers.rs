//! Folders on servers: adding them, and fetching games from them. The same pages do for big picture
//! mode and the desktop window; only text is typed in different ways.
use super::*;
use crate::cores::Progress;
use crate::menu::Bar;
use crate::discover::{Found, Search};
use crate::remote::{self, Address, Failure, Server, Trouble};
use crate::warm;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

/// Those to choose from
struct Servers {
    scheme: remote::Scheme,
    /// From the user's ssh
    known: Vec<(String, String)>,
    search: Search,
}

impl Servers {
    /// Also starts looking for more.
    fn new(scheme: remote::Scheme) -> Servers {
        let known = if scheme == remote::Scheme::Sftp { remote::ssh_hosts() } else { Vec::new() };
        Servers { scheme, known, search: Search::start(scheme) }
    }

    /// The found ones that ssh does not know anyway
    fn others(&self) -> Vec<&Found> {
        self.search.found.iter().filter(|f| f.port != 22 || !self.known.iter().any(|(name, real)| f.is(name) || f.is(real))).collect()
    }

    fn lines(&self) -> Vec<(String, String)> {
        let mut lines = vec![(t!("Manual entry...").to_string(), t!("Enter a hostname or address").to_string())];
        lines.extend(self.others().into_iter().map(|f| {
            let place = if f.tailscale { "Tailscale" } else { t!("Local network") };
            (f.name.clone(), if f.open { format!("{place} · {}", t!("No password")) } else { place.into() })
        }));
        lines.extend(self.known.iter().map(|(name, real)| (name.clone(), if real.is_empty() { t!("From ~/.ssh/config").into() } else { real.clone() })));
        lines
    }
}

/// Something that is looked up while its page can already be used
pub(super) struct Later<T>(Option<std::thread::JoinHandle<T>>);

impl<T: Send + 'static> Later<T> {
    pub(super) fn none() -> Later<T> {
        Later(None)
    }

    /// What is quick is here at once, so that its page does not change right after it is shown.
    pub(super) fn start(job: impl FnOnce() -> T + Send + 'static) -> Later<T> {
        let later = Later(Some(std::thread::spawn(job)));
        let started = Instant::now();
        while !later.is_here() && started.elapsed() < Duration::from_millis(250) {
            std::thread::sleep(Duration::from_millis(2));
        }
        later
    }

    /// Is it still to come, or not taken yet?
    pub(super) fn is_coming(&self) -> bool {
        self.0.is_some()
    }

    pub(super) fn is_here(&self) -> bool {
        self.0.as_ref().is_some_and(|t| t.is_finished())
    }

    /// Once, as soon as it is here
    pub(super) fn take(&mut self) -> Option<T> {
        self.0.take_if(|t| t.is_finished())?.join().ok()
    }
}

impl Qt {
    /// Looks for something on the server of a game, if it has one. Where that takes an answer of the user's it fails.
    pub(super) fn look_there<T: Send + 'static>(&self, rom: &Path, look: fn(&mut dyn Server, &Address) -> Result<T, Failure>) -> Later<Result<T, String>> {
        let Some(address) = Address::of(rom) else { return Later::none() };
        let (secrets, settings) = (Secrets { path: self.secrets.path.clone() }, self.settings.clone());
        Later::start(move || {
            let mut server = remote::connect(&address, &secrets, &settings, None).map_err(|trouble| trouble.explain(&address))?;
            server.hurry();
            look(&mut *server, &address).map_err(|e| e.to_string())
        })
    }

    /// The line where the hand is, or the one that is selected in the desktop window
    pub(super) fn pointed(&self) -> usize {
        self.menu.as_ref().map_or_else(|| unsafe { rfq_selected() }.max(0) as usize, Menu::pointed)
    }

    /// Runs `job` beside the window, and shows how far it is. None: the user does not want to wait
    /// any longer, or closed the window; the job is told, and its result does not matter.
    pub(super) fn wait<T: Send + 'static>(&mut self, title: &str, progress: &Arc<Progress>, job: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        let thread = std::thread::spawn(job);
        self.answers.clear();
        let offer = self.offer.take();
        let now = offer.as_ref().and_then(|o| o.as_ref().ok().copied());
        match &mut self.menu {
            Some(menu) => menu.show(&Page { title, progress: Some(0.0), now, not_now: offer.as_ref().and_then(|o| o.as_ref().err()).map(String::as_str), ..Default::default() }),
            None => unsafe {
                rfq_offer(c(now.unwrap_or_default()).as_ptr());
                rfq_progress(c(title).as_ptr(), -1.0)
            },
        }
        let mut bar = Bar::default();
        self.waiting = true;
        let result = self.wait_for(title, progress, now.is_some(), &mut bar, &thread);
        self.waiting = false;
        if !result {
            return None;
        }
        thread.join().ok()
    }

    /// False: they do not.
    fn wait_for<T>(&mut self, title: &str, progress: &Progress, now: bool, bar: &mut Bar, thread: &std::thread::JoinHandle<T>) -> bool {
        while !thread.is_finished() {
            let quit = self.poll().quit;
            let answer = self.answer();
            if now && matches!(answer, Some(Answer::Line(_))) {
                progress.cancel.store(true, Relaxed);
                self.how = crate::STREAM.into();
                return false;
            }
            if quit || answer == Some(Answer::Back) {
                progress.cancel.store(true, Relaxed);
                return false;
            }
            let (done, total) = (progress.done.load(Relaxed), progress.total.load(Relaxed));
            if total > 0 {
                let part = done as f64 / total as f64;
                let text = format!("{title}\n{}", t!("{done} of {total} MiB", done = format!("{:.1}", done as f64 / warm::MIB), total = format!("{:.1}", total as f64 / warm::MIB)));
                match &mut self.menu {
                    Some(menu) => menu.progress(&text.replace('\n', ": "), part * 100.0),
                    None => unsafe { rfq_progress(c(&text).as_ptr(), bar.at(part)) },
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        // When all of it is to end, the connection may have ended first: that is no result.
        !self.poll().quit
    }

    /// Shows some lines, and returns the one that is chosen. None: back, or the window was closed
    pub(super) fn pick(&mut self, title: &str, text: &str, problem: &str, lines: &[(String, String)]) -> Option<usize> {
        self.pick_below(0, title, text, problem, lines)
    }

    /// The same, with this many lines on their own above the others
    fn pick_below(&mut self, actions: usize, title: &str, text: &str, problem: &str, lines: &[(String, String)]) -> Option<usize> {
        self.show_below(actions, title, text, problem, lines);
        loop {
            if self.poll().quit {
                return None;
            }
            match self.answer() {
                Some(Answer::Line(n)) => return Some(n),
                Some(Answer::Back) => return None,
                _ => std::thread::sleep(Duration::from_millis(8)),
            }
        }
    }

    fn show_below(&mut self, actions: usize, title: &str, text: &str, problem: &str, lines: &[(String, String)]) {
        let items = lines.iter().map(|(name, note)| Item { name, note: note.clone(), ..Default::default() }).collect();
        self.show(title, text, problem, items, Some(t!("OK")));
        if let Some(menu) = self.menu.as_mut().filter(|_| lines.len() > 9 || actions > 0) {
            // The names of folders are too long for two columns.
            let items = lines.iter().map(|(name, note)| Item { name, note: note.clone(), ..Default::default() }).collect();
            let (title, subtitle) = title.split_once('\n').unwrap_or((title, ""));
            menu.show(&Page { title, subtitle, text, problem, items, actions, ..Default::default() });
        }
    }

    /// Lets the user type something. `typed`: what is there at first
    pub(super) fn type_in(&mut self, title: &str, note: &str, problem: &str, typed: Option<&str>) -> Option<String> {
        if self.menu.is_none() {
            let note = [problem, note].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n\n");
            let text = self.with_dialogs(|| unsafe { rfq_ask_text(c(title).as_ptr(), c(&note).as_ptr(), c(typed.unwrap_or_default()).as_ptr()) });
            return (!text.is_null()).then(|| unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned());
        }
        self.answers.clear();
        if let Some(menu) = &mut self.menu {
            menu.show(&Page { title, subtitle: note, problem, keyboard: true, typed, ..Default::default() });
        }
        loop {
            if self.poll().quit {
                return None;
            }
            match self.answer() {
                Some(Answer::Text(text)) => return Some(text),
                Some(Answer::Back) => return None,
                _ => std::thread::sleep(Duration::from_millis(8)),
            }
        }
    }

    /// Connects to a server, and asks the user for whatever that takes. Ok(None): they gave up.
    pub(super) fn connect(&mut self, address: &Address) -> Result<Option<Box<dyn Server>>, String> {
        let mut trust: Option<String> = None;
        let mut tried = false;
        loop {
            let (a, secrets, settings, t) = (address.clone(), Secrets { path: self.secrets.path.clone() }, self.settings.clone(), trust.clone());
            let connecting = self.wait(&t!("Connecting to {server} ...", server = address.server()), &Arc::default(), move || remote::connect(&a, &secrets, &settings, t.as_deref()));
            let Some(result) = connecting else { return Ok(None) };
            match result {
                Ok(server) => return Ok(Some(server)),
                Err(trouble) => {
                    let password = trouble == Trouble::Password;
                    if !self.mend(address, trouble, &mut trust, tried)? {
                        return Ok(None);
                    }
                    tried |= password;
                }
            }
        }
    }

    /// Asks for what was missing. Ok(false): the user gave up. `tried`: a password was just typed.
    fn mend(&mut self, address: &Address, trouble: Trouble, trust: &mut Option<String>, tried: bool) -> Result<bool, String> {
        let server = address.server();
        let lines = [(t!("Cancel").to_string(), String::new()), (t!("Trust").to_string(), String::new())];
        match trouble {
            Trouble::Password => {
                let problem = if tried { t!("Authentication failed.") } else { "" };
                let plain = if address.scheme == remote::Scheme::Ftp { t!("Sent unencrypted.") } else { "" };
                let note = format!("{} {plain}", t!("For {server}. Stored in secrets.json.", server));
                let Some(password) = self.type_in(t!("Password"), note.trim_end(), problem, None) else {
                    if tried {
                        self.secrets.set(&address.secret(), "")?;
                    }
                    return Ok(false);
                };
                self.secrets.set(&address.secret(), &password)?;
                Ok(true)
            }
            Trouble::HostKey(print) => {
                // It was agreed to, and still it is asked for.
                if trust.as_ref() == Some(&print) {
                    return Err(t!("{server}: host key verification failed", server));
                }
                let text = t!("Unknown host key for {server}. Verify its fingerprint:\n\n{print}\n\nTrusted keys are added to ~/.ssh/known_hosts.", server, print);
                let agreed = self.pick(t!("Do you trust this server?"), &text, "", &lines) == Some(1);
                *trust = agreed.then_some(print);
                Ok(agreed)
            }
            Trouble::Certificate(print, changed) => {
                let why = if changed { t!("WARNING: the certificate of {server} has changed. The server was reinstalled, or the connection is being intercepted.", server) } else { t!("{server} has an untrusted certificate (self-signed or unknown issuer).", server) };
                let text = format!("{why}\n\n{}\n{}", t!("Key fingerprint:"), print.trim_start_matches("sha256//"));
                let agreed = self.pick(t!("Do you trust this server?"), &text, "", &lines) == Some(1);
                if agreed {
                    self.settings.set_certificate(&server, Some(&print))?;
                }
                Ok(agreed)
            }
            Trouble::Other(e) => Err(format!("{server}: {e}")),
        }
    }

    /// Lets the user choose a folder on a server, from the one in the address on.
    fn browse(&mut self, mut server: Box<dyn Server>, start: &Address) -> Result<Option<Address>, String> {
        let mut at = start.path.clone();
        let mut problem = String::new();
        let mut before: Option<(String, Vec<String>)> = None;
        loop {
            let (folder, title) = (at.clone(), t!("Opening {at}...", at));
            type Listed = (Box<dyn Server>, Result<Vec<String>, Failure>);
            let listing = self.wait(&title, &Arc::default(), move || -> Listed {
                let folders = server.list(&folder).map(|items| {
                    let mut names: Vec<String> = items.into_iter().filter(|i| i.folder && !i.name.starts_with('.')).map(|i| i.name).collect();
                    names.sort_by_key(|n| n.to_lowercase());
                    names
                });
                (server, folders)
            });
            let Some((s, folders)) = listing else { return Ok(None) };
            server = s;
            let folders = match (folders, before.take()) {
                (Ok(folders), _) => folders,
                (Err(e), Some((last, folders))) if !e.lost => {
                    (problem, at) = (e.text, last);
                    folders
                }
                (Err(e), _) => return Err(format!("{}: {e}", start.server())),
            };
            let up = remote::parent(&at).to_string();
            let mut lines = vec![(t!("Use this folder").to_string(), t!("Subfolders are included").to_string()), (t!("Manual entry...").to_string(), t!("Enter a folder path").to_string()), (t!("Up").to_string(), if at == "/" || at == "/~" { t!("Top level").into() } else { up.clone() })];
            lines.extend(folders.iter().map(|f| (f.clone(), String::new())));
            match self.pick_below(3, t!("Add a folder"), &start.at(&at).to_string(), &std::mem::take(&mut problem), &lines) {
                None => return Ok(None),
                Some(0) => return Ok(Some(start.at(&at))),
                // From the first folder on, there may be more above it.
                Some(2) => at = if at == "/~" { "/".into() } else { up },
                Some(1) => {
                    let typed = self.type_in(t!("Folder"), &start.server(), "", Some(&at));
                    let next = typed.filter(|t| !t.trim().is_empty()).map(|t| Address::parse(&format!("{}/{}", start.server(), t.trim().trim_start_matches('/'))));
                    // If it is not there, the page says so and stays where it is.
                    let next = match next {
                        Some(Ok((address, _))) => address.path,
                        Some(Err(e)) => {
                            problem = e;
                            at.clone()
                        }
                        None => at.clone(),
                    };
                    before = Some((std::mem::replace(&mut at, next), folders));
                }
                Some(n) => {
                    let next = folders.get(n - 3).map_or(at.clone(), |f| remote::join(&at, f));
                    before = Some((std::mem::replace(&mut at, next), folders));
                }
            }
        }
    }

    /// Which server? Its address, with a password if one was typed. None: back
    fn choose_server(&mut self, servers: &mut Servers, problem: &str) -> Option<(Address, Option<String>)> {
        let scheme = servers.scheme;
        let mut problem = problem.to_string();
        let mut typed = String::new();
        loop {
            let n = self.pick_server(servers, &std::mem::take(&mut problem))?;
            let others = servers.others();
            let found = match n.checked_sub(1) {
                None => None,
                Some(n) if n < others.len() => Some(others[n].clone()),
                Some(n) => return Address::parse(&format!("sftp://{}", servers.known.get(n - others.len())?.0)).ok(),
            };
            if let Some(found) = found {
                if found.open {
                    return Address::parse(&found.address(scheme, "")).ok();
                }
                // Who to be there. ssh takes the name from here by itself, unless its settings say otherwise.
                let here = if scheme == remote::Scheme::Sftp { std::env::var("USER").unwrap_or_default() } else { String::new() };
                let note = if here.is_empty() { format!("{}\n{}", found.host, t!("Leave blank for anonymous")) } else { found.host.clone() };
                let mut user = here.clone();
                while let Some(text) = self.type_in(t!("Username"), &note, &std::mem::take(&mut problem), Some(&user)) {
                    user = text.trim().to_string();
                    match Address::parse(&found.address(scheme, if user == here { "" } else { &user })) {
                        Ok(address) => return Some(address),
                        Err(e) => problem = e,
                    }
                }
            } else {
                while let Some(text) = self.type_in(t!("Server"), t!("host or user@host:port"), &std::mem::take(&mut problem), Some(&typed)) {
                    typed = text.trim().to_string();
                    // A whole address will do as well.
                    let whole = if typed.contains("://") { typed.clone() } else { format!("{}://{typed}", scheme.name()) };
                    match Address::parse(&whole) {
                        Ok(found) => return Some(found),
                        Err(e) => problem = e,
                    }
                }
            }
            if self.closing {
                return None;
            }
        }
    }

    /// Shows the servers that there are, and more of them as they are found. The hand stays on its line.
    fn pick_server(&mut self, servers: &mut Servers, problem: &str) -> Option<usize> {
        servers.search.update();
        let (mut selected, mut before) = (0, 0);
        loop {
            let others = servers.others().len();
            // Those of the user's ssh are below them.
            if selected > before {
                selected += others - before;
            }
            before = others;
            let lines = servers.lines();
            let text = match (servers.search.done, lines.len()) {
                (false, _) => t!("Searching the local network and Tailscale..."),
                (true, 1) => t!("No servers found on the local network or Tailscale"),
                (true, _) => "",
            };
            self.show_below(1, t!("Select a server"), text, problem, &lines);
            match &mut self.menu {
                Some(menu) => menu.point_at(selected),
                None => unsafe { rfq_select(selected as c_int) },
            }
            loop {
                if self.poll().quit {
                    return None;
                }
                match self.answer() {
                    Some(Answer::Line(n)) => return Some(n),
                    Some(Answer::Back) => return None,
                    _ if servers.search.update() => break,
                    _ => std::thread::sleep(Duration::from_millis(8)),
                }
            }
            selected = self.menu.as_ref().map_or_else(|| unsafe { rfq_selected() }.max(0) as usize, |m| m.selected());
        }
    }

    /// Connects to a server, and lets the user choose a folder there. Ok(None): back
    fn add_from(&mut self, address: &Address) -> Result<Option<Address>, String> {
        match self.connect(address)? {
            Some(server) => self.browse(server, address),
            None => Ok(None),
        }
    }

    /// Adds a folder on a server to those with games. `again`: just that one is to be tried again.
    /// Err: what to say about it
    pub(super) fn add_server(&mut self, again: Option<&Path>) -> Result<bool, String> {
        if let Some(address) = again.and_then(Address::of) {
            return self.connect(&address).map(|server| server.is_some());
        }
        const SCHEMES: [(&str, &str, &str, remote::Scheme); 4] = [
            ("ftp", "FTP", mark!("Unencrypted"), remote::Scheme::Ftp), ("ftps", "FTPS", mark!("FTP over TLS"), remote::Scheme::Ftps), ("sftp", "SFTP", mark!("Over SSH"), remote::Scheme::Sftp),
            ("file", mark!("Local folder"), mark!("Cached like a remote folder, for slow disks"), remote::Scheme::File),
        ];
        let lines = SCHEMES.map(|s| (crate::text::of(s.1).to_string(), crate::text::of(s.2).to_string()));
        loop {
            let Some(n) = self.pick(t!("Add a server"), "", "", &lines) else { return Ok(false) };
            let scheme = SCHEMES[n].0;
            let mut servers = Servers::new(SCHEMES[n].3);
            let mut problem = String::new();
            loop {
                let chosen = if scheme == "file" {
                    // Its real name, which stays the same whoever asks
                    let home = std::env::var("HOME").unwrap_or("/".into());
                    Address::parse(&format!("file://{home}")).ok().filter(|_| problem.is_empty())
                } else {
                    self.choose_server(&mut servers, &std::mem::take(&mut problem))
                };
                let Some((address, password)) = chosen else { break };
                if let Some(password) = password {
                    self.secrets.set(&address.secret(), &password)?;
                }
                match self.add_from(&address) {
                    Ok(Some(folder)) => {
                        self.settings.set_folder(&folder.to_string(), true)?;
                        return Ok(true);
                    }
                    Ok(None) if scheme == "file" => break,
                    Ok(None) => {}
                    Err(e) if scheme == "file" => return Err(e),
                    Err(e) => problem = e,
                }
                if self.closing {
                    return Ok(false);
                }
            }
            if self.closing {
                return Ok(false);
            }
        }
    }

    pub fn cache_limit(&self) -> crate::warm::Limits {
        self.settings.cache_limits()
    }

    /// The copy of a game that is on a server, to play it. Ok(None): the user did not want to wait.
    /// If they would rather start at once, `how` says so.
    pub fn bring(&mut self, dirs: &Dirs, rom: &Path) -> Result<Option<PathBuf>, String> {
        let game = crate::library::entry_of(dirs, rom);
        self.offer = game.as_ref().and_then(|g| self.can_stream(dirs, g));
        let files = self.bring_all(dirs, rom);
        self.offer = None;
        if let Some(game) = game.filter(|_| self.how == crate::STREAM) {
            self.how += &game.system;
        }
        Ok(files?.and_then(|files| files.into_iter().next()))
    }

    /// Gets ready to play a game while it is being downloaded, see `stream`. The rest is as with `bring`.
    pub fn stream(&mut self, dirs: &Dirs, rom: &Path, system: &str) -> Result<Option<PathBuf>, String> {
        let (address, _) = Address::parse(&rom.to_string_lossy())?;
        let name = address.path.rsplit('/').next().unwrap_or_default().to_string();
        let limit = self.cache_limit();
        let (mut trust, mut tried) = (None::<String>, false);
        loop {
            let progress = Arc::new(Progress::default());
            let (d, a, p, t) = (dirs.clone(), address.clone(), progress.clone(), trust.clone());
            let known = crate::library::known_of(dirs, &address.to_path());
            let (secrets, settings, system) = (self.secrets.path.clone(), self.settings.clone(), system.to_string());
            let opening = self.wait(&t!("Loading {name}", name), &progress, move || {
                let to = a.clone();
                crate::stream::open(&d, limit, &system, &a, &known, &p, Box::new(move || remote::connect(&to, &Secrets { path: secrets.clone() }, &settings, t.as_deref())))
            });
            match opening {
                None => return Ok(None),
                Some(Ok(place)) => return Ok(place),
                Some(Err(trouble)) => {
                    let password = trouble == Trouble::Password;
                    if !self.mend(&address, trouble, &mut trust, tried)? {
                        return Ok(None);
                    }
                    tried |= password;
                }
            }
        }
    }

    /// The same with all of its files
    pub(super) fn bring_all(&mut self, dirs: &Dirs, rom: &Path) -> Result<Option<Vec<PathBuf>>, String> {
        let (address, password) = Address::parse(&rom.to_string_lossy())?;
        if let Some(password) = password {
            self.secrets.set(&address.secret(), &password)?;
        }
        let name = address.path.rsplit('/').next().unwrap_or_default().to_string();
        if !warm::Warm::new(dirs, 0).is_here(&address.to_path()) || crate::updates::is_outdated(dirs, &address.to_path()) {
            crate::fetches::make_way(dirs, &address.to_path());
        }
        let limit = self.cache_limit();
        let known = Arc::new(crate::library::known_of(dirs, &address.to_path()));
        let mut trust: Option<String> = None;
        let mut tried = false;
        loop {
            let progress = Arc::new(Progress::default());
            let (d, a, k, p, t) = (dirs.clone(), address.clone(), known.clone(), progress.clone(), trust.clone());
            let (secrets, settings) = (Secrets { path: self.secrets.path.clone() }, self.settings.clone());
            let fetching = self.wait(&t!("Downloading {name}", name), &progress, move || {
                warm::bring(&d, limit, &a, &k, &p, &mut || remote::connect(&a, &secrets, &settings, t.as_deref()))
            });
            match fetching {
                None => return Ok(None),
                Some(Ok(copy)) => return Ok(copy),
                Some(Err(trouble)) => {
                    let password = trouble == Trouble::Password;
                    if !self.mend(&address, trouble, &mut trust, tried)? {
                        return Ok(None);
                    }
                    tried |= password;
                }
            }
        }
    }
}
