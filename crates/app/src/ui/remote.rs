//! Renderer-side commands. No recording resources or writable profile here.
use super::{
    Context, Duration, Result, Settings, TEST_DATA, UiCommand, ViewportCommand, VoidApp,
    WindowHandle,
    host::{Event, Request, Snapshot},
    log,
    transport::Link,
    win,
};
use crossbeam_channel::TryRecvError;
use void_core::CaptureCommand;

pub(super) struct Client {
    pipe: Link<Request, Event>,
    pub(super) origin: Option<win::desktop::FullscreenOrigin>,
    pub(super) reserved: bool,
    fullscreen: Option<(usize, Option<bool>)>,
    revision: u64,
    generation: u64,
    show_id: u64,
    epoch: u64,
    library: u64,
    permitted: bool,
    diagnostic: bool,
}
impl Client {
    pub(super) fn connect() -> Result<(Self, Box<Snapshot>, bool)> {
        let pipe = Link::connect()?;
        let Event::Hello { overlay, origin, reserved, state, test } =
            pipe.rx.recv_timeout(Duration::from_secs(8)).context("Фоновый процесс не отвечает")?
        else {
            anyhow::bail!("Неверное начало сеанса VOID");
        };
        let diagnostic = test.is_some();
        if let Some(path) = test {
            let _ = TEST_DATA.set(path);
        }
        let client = Self {
            pipe,
            origin,
            reserved,
            fullscreen: None,
            revision: 0,
            generation: 0,
            show_id: 0,
            epoch: state.epoch,
            library: state.library,
            permitted: false,
            diagnostic,
        };
        Ok((client, state, overlay))
    }
    // Arm protection before a visible window can force a display transition.
    // The UI pump remains responsive while waiting for the host's reply.
    pub(super) fn prepare_fullscreen(&mut self, window: WindowHandle) -> Option<bool> {
        if self.origin.is_none() {
            return Some(true);
        }
        if let Some((viewport, result)) = self.fullscreen {
            return if viewport == window.0 { result } else { Some(false) };
        }
        if self
            .send(Request::PrepareFullscreen { show_id: self.show_id, viewport: window.0 })
            .is_err()
        {
            return Some(false);
        }
        self.fullscreen = Some((window.0, None));
        None
    }
    pub(super) fn send(&self, request: Request) -> Result<()> {
        let control = matches!(
            request,
            Request::Protected(_) | Request::Failed(_) | Request::Closing | Request::Quit
        );
        self.pipe.tx.post(request, control, |prev, next| {
            matches!((prev, next), (Request::Settings(_, _, false), Request::Settings(_, _, false)))
        })
    }
    /// The host outlives this process and shows the reason to the user.
    pub(super) fn fail(self, error: &anyhow::Error) {
        if let Err(e) = self.send(Request::Failed(format!("{error:#}"))) {
            log(&format!("UI · {e}"));
        }
        self.finish();
    }
    pub(super) fn finish(self) {
        if let Err(e) = self.send(Request::Closing) {
            log(&format!("UI · {e}"));
        }
        if let Err(e) = self.pipe.finish() {
            log(&format!("UI · {e}"));
        }
    }
}

impl VoidApp {
    pub(super) fn sync_remote(&mut self, group: Vec<WindowHandle>) -> Result<()> {
        if self.filter_windows != group {
            // The host decides what an unprotected window may do. Withholding
            // this report would only make it give up on a working panel.
            let protected = self
                .apply_sharing(false)
                .inspect_err(|error| log(&format!("UI · {error}")))
                .is_ok();
            let client = self.remote.as_mut().context("Нет соединения с VOID")?;
            client.permitted = false;
            client.generation = client.generation.wrapping_add(1);
            let overlay = if self.overlay { self.overlay_window.0 } else { 0 };
            if client.diagnostic {
                log(&format!(
                    "CHECK UI overlay={overlay} hidden={} windows={}",
                    win::desktop::panel_hidden(),
                    group.len()
                ));
            }
            client.send(Request::Windows {
                generation: client.generation,
                show_id: client.show_id,
                opening: self.pending_open.is_some(),
                handles: group.iter().map(|w| w.0).collect(),
                overlay,
                protected,
            })?;
            self.filter_windows = group;
        }
        let allow =
            self.settings.share_overlay && self.remote.as_ref().is_some_and(|c| c.permitted);
        if self.sharing_active != allow {
            self.apply_sharing(allow)?;
        }
        Ok(())
    }

    pub(super) fn update_remote(&mut self, mut cfg: Settings, folder: bool) -> Result<()> {
        if !folder {
            cfg.dir.clone_from(&self.settings.dir);
        }
        if !cfg.share_overlay && self.sharing_active {
            self.apply_sharing(false)?;
        }
        let client = self.remote.as_mut().context("Нет соединения с VOID")?;
        let revision = client.revision.wrapping_add(1);
        client.send(Request::Settings(revision, Box::new(cfg.clone()), folder))?;
        client.revision = revision;
        if !cfg.share_overlay {
            client.permitted = false;
        }
        self.settings = cfg;
        Ok(())
    }

    pub(super) fn load_snapshot(&mut self, state: Snapshot) {
        let Some(client) = &mut self.remote else {
            return;
        };
        let mut refresh = client.library != state.library;
        client.library = state.library;
        client.permitted =
            state.share && client.epoch == state.epoch && client.generation == state.generation;
        if state.rev == client.revision {
            refresh |= self.settings.dir != state.settings.dir;
            self.settings = state.settings;
        }
        self.message = state.message;
        self.update = state.update;
        self.status = state.status;
        // An opening viewport already gets a source scan from new() or
        // set_visible(). Do not immediately enqueue a second enumeration.
        if self.pending_open.is_none()
            && state.live.as_ref().is_some_and(|active| {
                self.live.as_ref().is_none_or(|last| last.source != active.source)
                    && !self.sources.iter().any(|item| item.id == active.source)
            })
        {
            self.windows.request(());
        }
        self.live = state.live;
        self.exporting = state.exporting;
        if refresh {
            self.gallery();
        }
    }

    pub(super) fn end_renderer(&mut self, ctx: &egui::Context) {
        self.visible = false;
        self.quitting = true;
        self.finish_open();
        self.pending_activation = false;
        ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        ctx.send_viewport_cmd(ViewportCommand::Close);
    }

    pub(super) fn poll_remote(&mut self, ctx: &egui::Context) -> Result<()> {
        for _ in 0..64 {
            let Some(client) = self.remote.as_ref() else {
                break;
            };
            match client.pipe.rx.try_recv() {
                Ok(Event::FullscreenPrepared { show_id, viewport, ready }) => {
                    if let Some(client) = &mut self.remote
                        && client.show_id == show_id
                        && client.fullscreen == Some((viewport, None))
                    {
                        client.fullscreen = Some((viewport, Some(ready)));
                        ctx.request_repaint();
                    }
                }
                Ok(Event::State(snapshot)) => self.load_snapshot(*snapshot),
                Ok(Event::Show(overlay, id, origin)) => {
                    if let Some(client) = &mut self.remote {
                        client.show_id = id;
                        client.origin = origin;
                        client.fullscreen = None;
                    }
                    // Acknowledge even a duplicate Show with unchanged HWNDs.
                    self.filter_windows.clear();
                    self.set_visible(ctx, true, overlay);
                }
                Ok(Event::CheckSwitch(overlay)) if client.diagnostic => {
                    self.handle_command(ctx, UiCommand::SetOverlay(overlay), win::now())?;
                }
                Ok(Event::Protect(epoch)) => {
                    self.apply_sharing(false)?;
                    if let Some(client) = &mut self.remote {
                        client.epoch = epoch;
                        client.permitted = false;
                        client.send(Request::Protected(epoch))?;
                    }
                }
                Ok(Event::CheckLastEdit) if client.diagnostic => {
                    let mut cfg = self.settings.clone();
                    "fa".clone_into(&mut cfg.language);
                    if let Some(key) = cfg.keys.last_mut() {
                        *key = "Alt+V".into();
                    }
                    self.handle_command(ctx, UiCommand::SetEditingHotkeys(true), win::now())?;
                    self.handle_command(ctx, UiCommand::UpdateSettings(Box::new(cfg)), win::now())?;
                    self.handle_command(ctx, UiCommand::SetEditingHotkeys(false), win::now())?;
                }
                Ok(Event::CheckMode) if client.diagnostic => {
                    client.send(Request::Checked(
                        win::find_overlay().is_some(),
                        win::desktop::panel_hidden(),
                        self.settings.language.clone(),
                    ))?;
                }
                Ok(Event::CheckClip) if client.diagnostic => {
                    self.handle_command(ctx, UiCommand::Capture(CaptureCommand::Clip), win::now())?;
                }
                Ok(Event::Hide) | Err(TryRecvError::Disconnected) => {
                    self.set_visible(ctx, false, false);
                    return Ok(());
                }
                Ok(
                    Event::Hello { .. }
                    | Event::CheckSwitch(_)
                    | Event::CheckClip
                    | Event::CheckMode
                    | Event::CheckLastEdit,
                ) => {
                    anyhow::bail!("Неверная команда фонового процесса")
                }
                Err(TryRecvError::Empty) => break,
            }
        }
        Ok(())
    }
}
