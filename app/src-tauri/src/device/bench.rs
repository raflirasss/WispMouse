//! The worker without its thread, for tests on a replayed mouse (replay.rs).

use super::*;

/// The worker without its thread, for tests on a replayed mouse (replay.rs): the test says when what happens.
pub struct Bench(pub(super) Worker, pub(super) Due, pub(super) Instant);

impl Bench {
    pub fn new() -> Bench {
        let cx = Ctx { shared: Default::default(), on_event: Box::new(|_, _| {}) };
        let now = Instant::now();
        Bench(Worker::new(mpsc::channel().1, cx, driver::all(), Default::default()), Due { probe: now, battery: now }, now)
    }

    /// What the worker does by itself in the next `secs` seconds, without waiting for them. For a mouse that changes from
    /// the cable to its receiver: drop its `Replay` and plug in the other one.
    pub fn wait(&mut self, secs: u64) {
        let Bench(w, due, now) = self;
        for _ in 0..secs {
            *now += Duration::from_secs(1);
            w.plugs(*now, crate::hid::all_paths());
            if w.active.is_none() && (std::mem::take(&mut w.reconnect) || w.settle.is_none()) {
                if w.connect() {
                    w.with(|d, cx| d.read_all(cx));
                }
                w.settle_later(*now);
            } else {
                w.settle_tick(*now);
            }
            w.survey_tick(*now);
            w.with(|d, cx| d.pump(cx));
            w.keep_up(*now, due);
        }
    }

    /// Lets `secs` seconds pass in which nothing is asked.
    pub fn skip(&mut self, secs: u64) {
        self.2 += Duration::from_secs(secs);
    }

    /// One connect round and, when a mouse opened, the full read after it. False = nothing opened.
    pub fn connect(&mut self) -> bool {
        self.0.release();
        self.0.connect() && self.0.with(|d, cx| d.read_all(cx)).is_some()
    }

    pub fn state(&self) -> State {
        self.0.state()
    }

    /// What the window would get back.
    pub fn command(&mut self, make: impl FnOnce(Reply) -> Cmd) -> Result<State, String> {
        self.ask(make)
    }

    /// `command` for one that answers with something else than the State.
    pub fn ask<T>(&mut self, make: impl FnOnce(mpsc::Sender<Result<T, String>>) -> Cmd) -> Result<T, String> {
        let (tx, rx) = mpsc::channel();
        self.0.handle(make(tx));
        rx.try_recv().expect("perintah ini tidak menjawab")
    }
}
