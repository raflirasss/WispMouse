//! Carrying out the commands of the window, tray and app rules on the open mouse.

use super::*;

impl Worker {
    pub(super) fn handle(&mut self, cmd: Cmd) {
        let cmd = match cmd {
            Cmd::OnProfile(p, _, reply) if self.state().profile != Some(p) => {
                let _ = reply.send(Err(driver::OTHER_PROFILE.into()));
                return;
            }
            Cmd::OnProfile(_, cmd, _) => *cmd,
            cmd => cmd,
        };
        // the others record their own undo entry: their fresh read may change State before anything is written
        let write = matches!(cmd, Cmd::ApplyAll(..) | Cmd::UploadMacro(..));
        let before = self.state();
        let name = cmd.name();
        if let Some(n) = name {
            rec::mark(&format!("{n}: mulai"));
        }
        // macro contents, whole stored profiles or the user's picture go over: only frames known to be safe are recorded
        let strict = matches!(cmd, Cmd::UploadMacro(..) | Cmd::SaveToMouse(..) | Cmd::Report(_) | Cmd::Screen(_) | Cmd::SetScreen(..));
        let r = {
            let _rec = strict.then(rec::strict);
            self.handle_cmd(cmd)
        };
        match (name, &r) {
            // its reason may hold a piece of the macro
            (Some(n), Err(_)) if strict => rec::mark(&format!("{n}: GAGAL (alasan disembunyikan)")),
            (Some(n), r) => rec::mark_result(n, r),
            _ => {}
        }
        let after = self.state();
        if write {
            self.record(before, &after);
        }
    }

    /// Undo entry with what the mouse had `before` a write, when something changed.
    pub(super) fn record(&self, before: State, after: &State) {
        if let (Some(s), Some(b)) = (before.settings, before.buttons) {
            // a profile the mouse moved to meanwhile holds other values: not a change the user made
            let same = after.profile == before.profile;
            if same && (after.settings.as_ref() != Some(&s) || after.buttons != Some(b) || after.light != before.light) {
                self.cx.emit(Event::Wrote(s, b, before.light, before.profile));
            }
        }
    }

    /// Reads the mouse again before buttons or light are written, so that what changed there since stays. What could
    /// not be read stays as State has it. Err when the mouse is on another profile now.
    pub(super) fn reread(&mut self) -> Result<State, String> {
        self.guard()?;
        let profile = self.state().profile;
        self.with(|d, cx| d.read_all(cx));
        let now = self.state();
        if now.profile != profile { Err(driver::OTHER_PROFILE.into()) } else { Ok(now) }
    }

    /// Answers the command itself; what it returns is only for the recording.
    fn handle_cmd(&mut self, cmd: Cmd) -> Result<(), String> {
        match cmd {
            Cmd::Reconnect => {
                self.release();
                self.reconnect = true;
                Ok(())
            }
            Cmd::UseMouse(id, reply) => {
                let r = self.use_mouse(&id);
                self.answer(reply, r)
            }
            Cmd::FindMice(opened) => {
                if !self.units.is_empty() && self.settle.is_none() {
                    self.survey(Instant::now(), if opened { mice::OPENED } else { mice::SEEN });
                }
                Ok(())
            }
            Cmd::Refresh(reply) => {
                self.with(|d, cx| d.read_all(cx));
                self.answer(reply, Ok(()))
            }
            Cmd::Report(reply) => {
                let r = self.guard().and_then(|_| {
                    self.with(|d, cx| d.diagnose(cx)).flatten().ok_or_else(|| NO_DIAGNOSE.to_string())
                });
                let _ = reply.send(r);
                Ok(())
            }
            Cmd::Screen(reply) => {
                let r = self.guard().and_then(|_| self.with(|d, cx| d.screen(cx)).unwrap_or(Err(not_connected())));
                let _ = reply.send(r);
                Ok(())
            }
            Cmd::SetScreen(picture, reply) => {
                let r = self.guard().and_then(|_| self.with(|d, cx| d.set_screen(cx, &picture)).unwrap_or(Err(not_connected())));
                self.answer(reply, r)
            }
            Cmd::SaveToMouse(edit, from, draft, reply) => {
                let r = self.save_to_mouse(edit, from, draft);
                self.answer(reply, r)
            }
            Cmd::ApplySettings(s, from, reply) => {
                let from = from.or_else(|| self.state().settings);
                let r = self.change_settings(|now| *now = rebase(&s, from.as_ref().unwrap_or(now), now));
                self.answer(reply, r)
            }
            Cmd::ApplyButtons(b, from, reply) => {
                let r = self.change_buttons(b, from);
                self.answer(reply, r)
            }
            Cmd::ApplyLight(l, from, reply) => {
                let r = self.change_light(l, from);
                self.answer(reply, r)
            }
            Cmd::SetProfile(n, reply) => {
                let r = self.set_profile(n);
                self.answer(reply, r)
            }
            Cmd::ApplyAll(s, b, light, reply) => {
                let r = self.apply_all(s, b, light);
                self.answer(reply, r)
            }
            // One field changes: start from what the mouse has now (drivers that miss the DPI button re-read it in
            // fresh_settings), so a stage the user picked on the mouse is not written back.
            Cmd::SetStage(stage) => self.change_settings(|s| s.active_stage = stage),
            Cmd::SetRate(idx, reply) => {
                let r = self.change_settings(|s| s.rate_idx = idx);
                self.answer(reply, r)
            }
            Cmd::OnProfile(_, cmd, _) => self.handle_cmd(*cmd), // unwrapped in handle
            Cmd::UploadMacro(slots, keep, reply) => {
                let r = self.guard().and_then(|_| self.with(|d, cx| d.upload_macro(cx, &slots, &keep)).unwrap_or(Err(not_connected())));
                self.answer(reply, r)
            }
        }
    }

    /// Sends the State after a command, or why it failed, to whoever waits for it; the recording only gets the reason.
    fn answer(&self, reply: impl Into<Option<Reply>>, r: Result<(), String>) -> Result<(), String> {
        if let Some(reply) = reply.into() {
            let _ = reply.send(r.clone().map(|_| self.state()));
        }
        r
    }

    fn save_to_mouse(&mut self, edit: Option<Settings>, from: Option<Settings>, draft: Option<Box<driver::Draft>>) -> Result<(), String> {
        self.guard().and_then(|_| {
            let st = self.state();
            let Some(onboard) = st.caps.as_ref().map(|c| &c.onboard).filter(|o| o.save_permanent) else {
                return Err("Mouse ini tidak punya simpan permanen.".to_string());
            };
            // only a mouse whose stages live in the profile takes the window's edit
            let edit = match edit.filter(|_| onboard.stages_on_save) {
                Some(new) => Some(stage_edit(&new, from.as_ref(), st.settings.as_ref())?),
                None => None,
            };
            let draft = draft.filter(|_| onboard.buttons_on_save);
            let draft = match (edit, draft) {
                (None, None) => None,
                (settings, draft) => Some(driver::Draft { settings, ..draft.map(|d| *d).unwrap_or_default() }),
            };
            self.with(|d, cx| match draft {
                Some(draft) => d.save_draft(cx, draft),
                None => d.save_to_mouse(cx),
            })
            .unwrap_or_else(|| Err(not_connected()))
        })
    }

    fn change_buttons(&mut self, b: [Button; 8], from: Option<[Button; 8]>) -> Result<(), String> {
        let from = from.or(self.state().buttons);
        self.reread().and_then(|now| {
            let cur = now.buttons.ok_or("Belum ada data tombol dari mouse.")?;
            let from = from.unwrap_or(cur);
            let r = self.apply_buttons(std::array::from_fn(|i| if b[i] == from[i] { cur[i] } else { b[i] }));
            self.record(now, &self.state());
            r
        })
    }

    fn change_light(&mut self, l: Light, from: Option<Light>) -> Result<(), String> {
        let from = from.or_else(|| self.state().light);
        self.reread().and_then(|now| {
            let l = match (&from, &now.light) {
                (Some(from), Some(cur)) => rebase_light(&l, from, cur),
                _ => l,
            };
            let r = self.apply_light(&l);
            self.record(now, &self.state());
            r
        })
    }

    fn set_profile(&mut self, n: u8) -> Result<(), String> {
        self.guard().and_then(|_| {
            if !(1..=self.profiles()).contains(&n) {
                return Err("Profil tidak ada di mouse ini.".into());
            }
            self.with(|d, cx| d.set_profile(cx, n)).unwrap_or(Err(not_connected()))
        })
    }

    fn apply_all(&mut self, s: Settings, b: [Button; 8], light: Option<Light>) -> Result<(), String> {
        self.apply_settings(s)
            .and_then(|_| {
                // buttons stored in the profile are never changed by a preset, app rule or undo
                let remap = self.state().caps.is_some_and(|c| c.buttons && !c.onboard.buttons_on_save);
                if !remap || self.state().buttons == Some(b) { Ok(()) } else { self.apply_buttons(b) }
            })
            .and_then(|_| match light.filter(|_| !self.state().caps.is_some_and(|c| c.onboard.light_on_save)) {
                Some(l) if self.state().light.is_some_and(|cur| cur != l) => self.apply_light(&l),
                _ => Ok(()),
            })
    }

    /// Change some fields, starting from what the mouse has now. A re-read that is not answered drops the change
    /// (State may be stale). The undo entry is the base it started from, and only when something changed.
    pub(super) fn change_settings(&mut self, change: impl FnOnce(&mut Settings)) -> Result<(), String> {
        // no re-read either while the official app holds the mouse
        if let Err(e) = self.guard() {
            self.cx.update(|s| s.error = Some(e.clone()));
            return Err(e);
        }
        let base = match self.with(|d, cx| d.fresh_settings(cx)) {
            Some(Ok(Some(s))) => s,
            Some(Ok(None)) | None => match self.state().settings {
                Some(s) => s,
                None => return Err("Belum ada data dari mouse.".into()),
            },
            Some(Err(e)) => {
                self.cx.update(|s| s.error = Some(e.clone()));
                return Err(e);
            }
        };
        let mut new = base.clone();
        change(&mut new);
        let before = State { settings: Some(base), ..self.state() };
        let r = self.apply_settings(new); // a write that stopped halfway is recorded too
        self.record(before, &self.state());
        r
    }

    pub(super) fn guard(&self) -> Result<(), String> {
        let s = self.state();
        if s.official_app {
            let msg = s.caps.as_ref().map(|c| c.official_msg).unwrap_or("App resmi mouse sedang terbuka");
            return Err(format!("{msg}. Tutup dulu supaya tidak bentrok."));
        }
        if self.active.is_none() {
            return Err(not_connected());
        }
        Ok(())
    }

    pub(super) fn apply_settings(&mut self, mut new: Settings) -> Result<(), String> {
        // a setup from a mouse with more stages may hold values in slots this one does not have: they would only
        // make the driver's read-back comparison fail
        if let Some(c) = self.state().caps {
            new.dpi.iter_mut().skip(c.max_stages.max(1) as usize).for_each(|d| *d = 0);
        }
        let res = self.guard().and_then(|_| self.with(|d, cx| d.apply_settings(cx, new)).unwrap_or(Err(not_connected())));
        if let Err(e) = &res {
            let e = e.clone();
            self.cx.update(|s| s.error = Some(e));
        }
        res
    }

    pub(super) fn apply_buttons(&mut self, new: [Button; 8]) -> Result<(), String> {
        self.guard()?;
        self.with(|d, cx| d.apply_buttons(cx, new)).unwrap_or(Err(not_connected()))
    }

    pub(super) fn apply_light(&mut self, new: &Light) -> Result<(), String> {
        self.guard()?;
        self.with(|d, cx| d.apply_light(cx, new)).unwrap_or(Err(not_connected()))
    }

    pub(super) fn profiles(&self) -> u8 {
        self.state().caps.map_or(0, |c| c.onboard.profiles)
    }
}

/// `new` was edited from `from`; the mouse may have changed since (its own buttons, other software, power off). What the
/// user did not touch stays as the mouse has it `now`, the rest becomes what they chose.
pub(super) fn rebase(new: &Settings, from: &Settings, now: &Settings) -> Settings {
    fn pick<T: PartialEq + Copy>(new: T, from: T, now: T) -> T {
        if new == from { now } else { new }
    }
    let mut extras = now.extras.clone();
    extras.extend(new.extras.iter().filter(|(k, v)| from.extras.get(*k) != Some(v)).map(|(k, v)| (k.clone(), *v)));
    let dpi_count = pick(new.dpi_count, from.dpi_count, now.dpi_count);
    Settings {
        rate_idx: pick(new.rate_idx, from.rate_idx, now.rate_idx),
        dpi_count,
        active_stage: pick(new.active_stage, from.active_stage, now.active_stage).min(dpi_count),
        dpi: std::array::from_fn(|i| pick(new.dpi[i], from.dpi[i], now.dpi[i])),
        scroll_reversed: pick(new.scroll_reversed, from.scroll_reversed, now.scroll_reversed),
        debounce_ms: pick(new.debounce_ms, from.debounce_ms, now.debounce_ms),
        extras,
    }
}

/// The window's edit for `save_draft`, on top of what State shows now. The stage list is one thing: if it changed since
/// the edit began (another profile, G HUB), nothing is merged, so no list the user never saw reaches the flash.
pub(super) fn stage_edit(new: &Settings, from: Option<&Settings>, now: Option<&Settings>) -> Result<Settings, String> {
    let (Some(from), Some(now)) = (from, now) else {
        return Err("Stage DPI tidak bisa disimpan tanpa setting awalnya. Tidak ada yang ditulis.".into());
    };
    let marks = ["default_stage", "shift_stage"].iter().any(|&k| from.extras.get(k) != now.extras.get(k));
    if marks || from.dpi_count != now.dpi_count || from.dpi != now.dpi {
        return Err("Profil di mouse sudah berubah sejak dibaca. Periksa lagi nilainya, lalu simpan. Tidak ada yang ditulis.".into());
    }
    Ok(rebase(new, from, now))
}

/// `rebase` for the light.
pub(super) fn rebase_light(new: &Light, from: &Light, now: &Light) -> Light {
    let pick = |new: Option<u8>, from: Option<u8>, now: Option<u8>| if new == from { now } else { new };
    let color = |(i, c): (usize, &Option<String>)| if from.colors.get(i) == Some(c) { now.colors.get(i).cloned().flatten() } else { c.clone() };
    Light {
        colors: new.colors.iter().enumerate().map(color).collect(),
        effect: pick(new.effect, from.effect, now.effect),
        brightness: pick(new.brightness, from.brightness, now.brightness),
        speed: pick(new.speed, from.speed, now.speed),
    }
}

pub(super) fn not_connected() -> String {
    "Mouse tidak terhubung.".into()
}
