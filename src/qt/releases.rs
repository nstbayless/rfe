//! Newer versions of rfe itself (`releases`), on Android: they are looked for beside the main screen, and offered there, or
//! installed on the next start if the user wants that.
use super::*;
use crate::releases::{self, Release};
use crate::cores::Progress;
use std::sync::Arc;
use std::thread::JoinHandle;

/// After the last press: a page is not to come up under a button that is meant for the main screen.
const QUIET: Duration = Duration::from_secs(2);
/// After a look that failed, such as without a network
const AGAIN: Duration = Duration::from_secs(60 * 60);

pub(super) struct Watch {
    looking: Option<JoinHandle<Result<Option<Release>, String>>>,
    tried: Option<Instant>,
    found: Option<Release>,
    /// The user is not asked
    fetching: Option<JoinHandle<Result<PathBuf, String>>>,
    /// From before: to be installed now
    waiting: Option<PathBuf>,
    pub pressed: Instant,
}

pub(super) enum News {
    Offer(Release),
    Install(PathBuf),
}

impl Watch {
    pub fn new(dirs: &Dirs, settings: &Settings) -> Watch {
        let waiting = releases::pending(dirs).map(|p| p.1).filter(|_| settings.installs_updates());
        Watch { looking: None, tried: None, found: None, fetching: None, waiting, pressed: Instant::now() }
    }

    /// Looks for one. Says what to do as soon as the user may be disturbed: `free`, nothing else is going on.
    pub fn news(&mut self, dirs: &Dirs, settings: &Settings, free: bool) -> Option<News> {
        if free && self.waiting.is_some() {
            return self.waiting.take().map(News::Install);
        }
        if let Some(Ok(Err(e))) = self.fetching.take_if(|f| f.is_finished()).map(JoinHandle::join) {
            eprintln!("rfe: {e}");
        }
        if let Some(looking) = self.looking.take_if(|l| l.is_finished()) {
            match looking.join() {
                Ok(Ok(found)) => {
                    releases::has_looked(dirs);
                    self.found = found.filter(|f| settings.skipped_update().as_ref() != Some(&f.version));
                }
                Ok(Err(e)) => eprintln!("rfe: {e}"),
                Err(_) => {}
            }
        }
        if self.looking.is_none() && self.found.is_none() && self.tried.is_none_or(|t| t.elapsed() > AGAIN) {
            self.tried = Some(Instant::now());
            if settings.checks_updates() && releases::is_due(dirs) {
                let dirs = dirs.clone();
                self.looking = Some(std::thread::spawn(move || releases::look(&dirs)));
            }
        }
        if settings.installs_updates() {
            if let Some(found) = self.found.take_if(|_| self.fetching.is_none()) {
                let dirs = dirs.clone();
                self.fetching = Some(std::thread::spawn(move || releases::download(&dirs, &found, &Progress::default())));
            }
            return None;
        }
        if free && self.pressed.elapsed() > QUIET { self.found.take().map(News::Offer) } else { None }
    }
}

impl Qt {
    /// Asks whether to update, and does it: then Android ends rfe.
    pub(super) fn offer_update(&mut self, dirs: &Dirs, release: &Release) -> Result<(), String> {
        let text = t!("Installed: {version}\n\n{notes}\n\nrfe closes to update: open it again afterwards. Saves and settings are kept.", version = releases::VERSION, notes = release.notes);
        let lines = [t!("Update"), t!("Later"), t!("Skip this version")].map(|l| (l.to_string(), String::new()));
        let title = t!("Update available: {version}", version = release.version);
        match self.pick(&title, &text, "", &lines) {
            Some(0) => {}
            Some(2) => return self.settings.skip_update(&release.version),
            _ => return Ok(()),
        }
        let progress = Arc::<Progress>::default();
        let (dirs, wanted, of) = (dirs.clone(), release.clone(), progress.clone());
        let Some(app) = self.wait(t!("Downloading update"), &progress, move || releases::download(&dirs, &wanted, &of)) else { return Ok(()) };
        self.install_update(app?, t!("Waiting for Android"))
    }

    /// Android ends rfe if it goes well.
    pub(super) fn install_update(&mut self, app: PathBuf, title: &str) -> Result<(), String> {
        let progress = Arc::<Progress>::default();
        let stop = progress.clone();
        self.wait(title, &progress, move || crate::android::install(&app, &stop.cancel)).unwrap_or(Ok(()))
    }

    /// "Check now"
    pub(super) fn look_for_update(&mut self, dirs: &Dirs) -> Result<(), String> {
        let of = dirs.clone();
        match self.wait(t!("Checking for updates"), &Arc::<Progress>::default(), move || releases::look(&of)).transpose()? {
            None => Ok(()),
            Some(Some(release)) => {
                releases::has_looked(dirs);
                self.offer_update(dirs, &release)
            }
            Some(None) => {
                releases::has_looked(dirs);
                let text = t!("Version {version} is the newest.", version = releases::VERSION);
                self.pick(t!("No updates"), &text, "", &[(t!("OK").to_string(), String::new())]);
                Ok(())
            }
        }
    }
}
