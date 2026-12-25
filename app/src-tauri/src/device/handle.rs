//! How the rest of the app talks to the worker: the commands, the events, and the handle that sends them.

use super::*;

pub enum Event {
    Changed,
    DpiButton(u8),
    /// The driver read the settings again on its own (the mouse woke up, battery tick): what differs was not changed
    /// by the user just now, so no popup for it.
    Reread,
    /// A write succeeded; carries what the mouse had before it (for the undo history), and its onboard profile.
    Wrote(Settings, [Button; 8], Option<Light>, Option<u8>),
    /// Another of the connected mice is in use now: nothing in State is a change of the mouse before.
    Switched,
}

pub(super) type Reply = mpsc::Sender<Result<State, String>>;

pub enum Cmd {
    Refresh(Reply),
    /// "Simpan permanen di mouse": the user's button only. Changes no setting, so no undo entry.
    /// With the window's edit and what it started from, for caps `stages_on_save`.
    SaveToMouse(Option<Settings>, Option<Settings>, Option<Box<driver::Draft>>, Reply),
    /// New settings, and the ones the window started from (None = `State`): only what differs between the two is changed.
    ApplySettings(Settings, Option<Settings>, Reply),
    /// As `ApplySettings`: only the buttons / light fields that differ from what the window started from.
    ApplyButtons([Button; 8], Option<[Button; 8]>, Reply),
    ApplyLight(Light, Option<Light>, Reply),
    /// Settings, buttons, then light (presets, per-app profiles). Buttons and light are only written when they differ.
    ApplyAll(Settings, [Button; 8], Option<Light>, Option<Reply>),
    /// Onboard profile, 1-based.
    SetProfile(u8, Reply),
    /// The picture on the mouse's own screen (`Driver::screen`).
    Screen(mpsc::Sender<Result<Vec<u8>, String>>),
    SetScreen(Vec<u8>, Reply),
    SetStage(u8),
    /// 1-based index into the mouse's rate list (`State::rates`); the reply (battery saver) says whether it was written.
    SetRate(u8, Option<Reply>),
    /// Saved macros, index = slot; slots that must not be replaced (see `Driver::upload_macro`).
    UploadMacro(Vec<Option<Macro>>, Vec<u8>, Reply),
    /// The driver's read-only report as text (`Driver::diagnose`).
    Report(mpsc::Sender<Result<String, String>>),
    /// A recording has just started: open the mouse again and read everything, so that is in it.
    Reconnect,
    /// Work with another of the connected mice (`Mouse::id`).
    UseMouse(String, Reply),
    /// Which mice are connected now? true = the list was opened, false = the window came to the front.
    FindMice(bool),
    /// The command, only while the mouse is on the onboard profile it was made for (`Handle::call_on`).
    OnProfile(u8, Box<Cmd>, Reply),
}

impl Cmd {
    /// For the marks in a recording; None = not something the user or a rule did to the mouse.
    pub(super) fn name(&self) -> Option<&'static str> {
        Some(match self {
            Cmd::Refresh(_) => "baca ulang",
            Cmd::SaveToMouse(..) => "simpan permanen di mouse",
            Cmd::ApplySettings(..) => "terapkan setting",
            Cmd::ApplyButtons(..) => "terapkan tombol",
            Cmd::ApplyLight(..) => "terapkan lampu",
            Cmd::ApplyAll(..) => "terapkan preset",
            Cmd::SetProfile(..) => "ganti profil",
            Cmd::SetScreen(..) => "ganti gambar layar",
            Cmd::SetStage(_) => "ganti stage DPI",
            Cmd::SetRate(..) => "ganti polling rate",
            Cmd::UploadMacro(..) => "simpan macro",
            Cmd::UseMouse(..) => "ganti mouse",
            Cmd::Report(_) | Cmd::Screen(_) | Cmd::Reconnect | Cmd::FindMice(_) | Cmd::OnProfile(..) => return None,
        })
    }
}

/// Answer to `Cmd::Report` of a driver without `diagnose`; report.rs words it, the window never sees it.
pub const NO_DIAGNOSE: &str = "driver tanpa diagnose";

/// How long a command may take.
pub const CALL: Duration = Duration::from_secs(15);

/// What the latest connect round did with one driver, for the report (report.rs). In memory only.
#[derive(Clone, Debug)]
pub struct Try {
    pub driver: &'static str,
    pub result: Tried,
    /// The reason this driver put in `State.error`, in this round or in an earlier one that still stands.
    pub error: Option<String>,
    pub at: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tried {
    Ok,
    Failed,
    Absent,
    /// Its USB id is plugged in, but this official app runs.
    Blocked(&'static str),
    /// Its USB id is plugged in, but an earlier driver opened a mouse first.
    NotAsked,
}

/// The latest round, replaced by each new one; None = no round yet.
pub type Round = Option<Vec<Try>>;

#[derive(Clone)]
pub struct Handle {
    pub(super) tx: mpsc::Sender<Cmd>,
    pub state: Arc<Mutex<State>>,
    pub(super) round: Arc<Mutex<Round>>,
}

impl Handle {
    pub fn call(&self, make: impl FnOnce(Reply) -> Cmd) -> Result<State, String> {
        self.call_for(CALL, make)
    }
    /// `call` for a change made from a State on onboard profile `profile` (None = the mouse has none): refused when the
    /// mouse moved to another one meanwhile, so one profile's values never go into another.
    pub fn call_on(&self, profile: Option<u8>, limit: Duration, make: impl FnOnce(Reply) -> Cmd) -> Result<State, String> {
        self.call_for(limit, |r| match profile {
            Some(p) => Cmd::OnProfile(p, Box::new(make(r.clone())), r),
            None => make(r),
        })
    }
    /// `call` for work that may take longer (macros go over in small pieces, each read back).
    pub fn call_for(&self, limit: Duration, make: impl FnOnce(Reply) -> Cmd) -> Result<State, String> {
        self.wait_for(limit, make)
    }
    pub fn report(&self) -> Result<String, String> {
        self.wait_for(CALL, Cmd::Report)
    }
    pub fn screen(&self) -> Result<Vec<u8>, String> {
        self.wait_for(CALL, Cmd::Screen)
    }
    fn wait_for<T>(&self, limit: Duration, make: impl FnOnce(mpsc::Sender<Result<T, String>>) -> Cmd) -> Result<T, String> {
        let (tx, rx) = mpsc::channel();
        self.tx.send(make(tx)).map_err(|_| "worker berhenti".to_string())?;
        rx.recv_timeout(limit).map_err(|_| "timeout menunggu device".to_string())?
    }
    /// The latest connect round; does not wait for the worker.
    pub fn round(&self) -> Round {
        self.round.lock().unwrap().clone()
    }
    /// A handle whose worker is gone, holding `st`.
    #[cfg(test)]
    pub fn dead(st: State) -> Handle {
        Handle { tx: mpsc::channel().0, state: Arc::new(Mutex::new(st)), round: Default::default() }
    }
    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }
    pub fn snapshot(&self) -> State {
        self.state.lock().unwrap().clone()
    }
}
