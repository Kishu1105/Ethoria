use crate::{
    download::{Library, PauseReason, Request, Status, filename},
    folders::{self, Action},
    models::{Category, DownloadMode},
    persistence::{Change, Fault, Journal},
    ui,
};
use eframe::egui::{self, Theme, ViewportCommand};
use std::{
    path::PathBuf,
    sync::mpsc::TryRecvError,
    time::{Duration, Instant},
};

#[derive(Default, Debug, PartialEq, Eq)]
pub struct Counts {
    pub active: usize,
    pub paused: usize,
    pub completed: usize,
    pub total: usize,
}

#[derive(Default)]
pub struct MultiInput {
    pub text: String,
    pub parsed: crate::queue::Batch,
}

pub struct Draft {
    pub url: String,
    pub mode: DownloadMode,
    pub name: String,
    pub edited: bool,
    pub folder: Option<PathBuf>,
}

impl Draft {
    pub fn suggest(&mut self) {
        if !self.edited {
            self.name = filename::parse_url(&self.url)
                .map(|url| filename::suggestion(&url))
                .unwrap_or_default();
        }
    }
    pub fn validate(&self) -> Result<(), &'static str> {
        filename::parse_url(&self.url)?;
        filename::validate(&self.name)?;
        if self.folder.is_none() {
            return Err("Choose a destination folder.");
        }
        if self.mode == DownloadMode::Prism {
            return Err("Prism acceleration is unavailable. Select Normal to download.");
        }
        Ok(())
    }
    pub fn request(&self) -> Option<Request> {
        self.validate().ok()?;
        Some(Request {
            url: filename::parse_url(&self.url).ok()?,
            edited: self.edited.then(|| self.name.clone()),
            folder: self.folder.clone()?,
        })
    }
}

#[derive(Default)]
pub enum Exit {
    #[default]
    Open,
    Confirm,
    Waiting(Instant),
    Force,
}

#[derive(Clone, Copy)]
pub enum Confirm {
    Cancel(u64, bool),
    Restart(u64),
    Remove(u64),
    Clear(bool),
}

pub struct AppState {
    pub settings: bool,
    pub speed_editor: Option<crate::ui::speed::Editor>,
    pub category: Category,
    pub theme: Theme,
    pub mode: DownloadMode,
    pub search: Option<String>,
    pub draft: Option<Draft>,
    pub multiple: Option<MultiInput>,
    pub library: Library,
    pub destination: Option<PathBuf>,
    pub exit: Exit,
    pub confirm: Option<Confirm>,
    pub replacement: Option<(u64, String)>,
    pub folder_error: Option<&'static str>,
    pub pending: Option<folders::Pending>,
    pub startup_error: Option<Fault>,
    changed: Option<Instant>,
    pub pause_exit: Vec<u64>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            settings: false,
            speed_editor: None,
            category: Category::All,
            theme: Theme::Dark,
            mode: DownloadMode::default(),
            search: None,
            draft: None,
            multiple: None,
            library: Library::default(),
            destination: None,
            exit: Exit::Open,
            confirm: None,
            replacement: None,
            folder_error: None,
            pending: None,
            startup_error: None,
            changed: None,
            pause_exit: Vec::new(),
        }
    }
}
impl AppState {
    pub fn new_download(&mut self) {
        self.multiple = None;
        self.folder_error = None;
        self.draft = Some(Draft {
            url: String::new(),
            mode: self.mode,
            name: String::new(),
            edited: false,
            folder: self.destination.clone(),
        });
    }
    pub fn counts(&self) -> Counts {
        let hidden = self.library.journal.as_ref().map(|j| &j.remaining);
        Counts {
            total: self.library.records().len() + hidden.map_or(0, |h| h.total),
            completed: self
                .library
                .records()
                .iter()
                .filter(|r| matches!(r.current.status, Status::Completed | Status::Missing))
                .count()
                + hidden.map_or(0, |h| h.completed),
            active: self.library.attempts(),
            paused: self
                .library
                .records()
                .iter()
                .filter(|r| matches!(r.current.status, Status::Paused(_)))
                .count()
                + hidden.map_or(0, |h| h.paused),
        }
    }
    pub fn folder_action(&mut self, action: Action, ctx: &egui::Context) {
        if self.pending.is_some() {
            return;
        }
        self.folder_error = None;
        let ctx = ctx.clone();
        match folders::run(action, move || ctx.request_repaint()) {
            Ok(rx) => self.pending = Some(rx),
            Err(message) => self.folder_error = Some(message),
        }
    }

    fn poll_folder(&mut self) {
        let Some(rx) = &self.pending else { return };
        match rx.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => self.folder_error = Some("Folder selection failed."),
            Ok(Err(error)) => self.folder_error = Some(error),
            Ok(Ok(Some(path))) => {
                if let Some(draft) = &mut self.draft {
                    draft.folder = Some(path);
                } else {
                    self.destination = Some(path);
                }
            }
            Ok(Ok(None)) => {}
        }
        self.pending = None;
    }

    fn save_preferences(&mut self, ctx: &egui::Context, closing: bool) {
        let Some(j) = self.library.journal.as_mut() else {
            return;
        };
        let mut prefs = j.prefs.clone();
        prefs.light = self.theme == Theme::Light;
        prefs.prism = self.mode == DownloadMode::Prism;
        prefs.destination.clone_from(&self.destination);
        ctx.input(|i| {
            let v = i.viewport();
            if v.minimized == Some(true) {
                return;
            }
            if let Some(max) = v.maximized {
                prefs.maximized = max
            }
            if !prefs.maximized
                && let Some(inner) = v.inner_rect
                && inner.width() >= 900.
                && inner.height() >= 600.
            {
                prefs.size = Some(inner.size().into());
                prefs.position = v.outer_rect.map(|rect| rect.min.into());
            }
        });
        if j.prefs != prefs && j.error.is_none() {
            let since = self.changed.get_or_insert_with(Instant::now);
            if closing || (since.elapsed() >= Duration::from_millis(500) && !j.busy()) {
                j.prefs = prefs.clone();
                j.push(Change::Prefs(prefs));
                self.changed = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(500))
            }
        }
    }
    pub(crate) fn update(&mut self, ctx: &egui::Context) {
        self.poll_folder();
        let closing = ctx.input(|i| i.viewport().close_requested());
        self.library
            .set_closing(closing || !matches!(self.exit, Exit::Open));
        self.library.poll();
        if let Some(delay) = self.library.next_wake() {
            ctx.request_repaint_after(delay)
        }
        if self.library.journal.is_some() {
            if matches!(self.exit, Exit::Force) {
                return;
            }

            if closing {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                if matches!(self.exit, Exit::Open) {
                    self.exit = if self.library.active() {
                        Exit::Confirm
                    } else {
                        Exit::Waiting(Instant::now())
                    };
                }
            }
            if self.library.unsaved().is_some() {
                self.exit = Exit::Open;
                self.pause_exit.clear();
                return;
            }
            if let Some(j) = self.library.journal.as_mut() {
                if j.invalid {
                    self.folder_error =
                        Some("Some invalid history entries were skipped and preserved.");
                    j.invalid = false
                }
                if j.error.is_some() {
                    self.exit = Exit::Open;
                    self.pause_exit.clear();
                    return;
                }
            }
            self.save_preferences(ctx, closing || matches!(self.exit, Exit::Waiting(_)));
            if self.library.saving() || self.library.cleaning() {
                ctx.request_repaint_after(Duration::from_millis(30))
            }
            if self.library.active() {
                ctx.request_repaint_after(Duration::from_millis(200))
            } else if matches!(self.exit, Exit::Confirm) {
                self.exit = Exit::Open
            } else if matches!(self.exit, Exit::Waiting(_))
                && !self.library.cleaning()
                && !self.library.saving()
            {
                if self.library.records().iter().any(|r| {
                    self.pause_exit.contains(&r.id)
                        && !matches!(
                            r.current.status,
                            Status::Paused(PauseReason::Ready | PauseReason::Start)
                                | Status::Completed
                        )
                }) {
                    self.exit = Exit::Open;
                    self.pause_exit.clear();
                    self.folder_error =
                        Some("Could not safely pause. Check the download before exiting.");
                } else {
                    if closing {
                        ctx.request_repaint();
                    } else {
                        self.exit = Exit::Force;
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    }
                }
            }
            return;
        }
        if matches!(self.exit, Exit::Waiting(_)) {
            self.library.discard_all();
        }
        let busy = self.library.active() || self.library.cleaning();
        if busy || self.library.has_paused() {
            if ctx.input(|i| i.viewport().close_requested()) && !matches!(self.exit, Exit::Force) {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                if matches!(self.exit, Exit::Open) {
                    self.exit = Exit::Confirm;
                }
            }
            if busy {
                ctx.request_repaint_after(Duration::from_millis(if self.library.cleaning() {
                    30
                } else {
                    200
                }));
            }
        } else if matches!(self.exit, Exit::Waiting(_)) {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        } else {
            self.exit = Exit::Open;
        }
    }
}

pub struct Ethoria {
    state: AppState,
    waveform: ui::Waveform,
}
impl Ethoria {
    pub fn new(
        ctx: &egui::Context,
        fonts: egui::FontDefinitions,
        startup: Result<(Journal, u64), Fault>,
    ) -> Self {
        let mut state = AppState::default();
        match startup {
            Ok((j, id)) => {
                if j.prefs.light {
                    state.theme = Theme::Light
                }
                if j.prefs.prism {
                    state.mode = DownloadMode::Prism
                }
                state.destination = j.prefs.destination.clone();
                if state.destination.is_none() {
                    state.folder_action(Action::Lookup, ctx)
                }
                if j.prefs.fallback {
                    state.folder_error =
                        Some("Last folder unavailable. Using Windows Downloads if available.")
                }
                state.library = Library::restore(j, id);
            }
            Err(e) => state.startup_error = Some(e),
        }
        ui::theme::install(ctx, state.theme, fonts);
        Self {
            state,
            waveform: ui::Waveform::default(),
        }
    }
}

impl eframe::App for Ethoria {
    fn raw_input_hook(&mut self, _: &egui::Context, input: &mut egui::RawInput) {
        // Egui sizes its glyph atlas to the GPU limit. A narrower atlas
        // can still grow vertically as new text and DPI scales appear.
        input.max_texture_side = input.max_texture_side.map(|limit| limit.min(4096));
    }

    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.state.update(ctx);
    }
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        ui::show(ui, &mut self.state, &mut self.waveform);
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_with_an_empty_library() {
        let state = AppState::default();
        assert_eq!(state.category, Category::All);
        assert_eq!(
            state.counts(),
            Counts {
                active: 0,
                completed: 0,
                paused: 0,
                total: 0
            }
        );
        assert!(state.search.is_none() && state.draft.is_none());
    }

    #[test]
    fn starts_in_dark_theme_and_normal_mode() {
        let state = AppState::default();
        assert_eq!(state.theme, Theme::Dark);
        assert_eq!(state.mode, DownloadMode::Normal);
    }

    #[test]
    fn cancelling_a_draft_preserves_the_selected_mode() {
        let mut state = AppState {
            mode: DownloadMode::Prism,
            ..Default::default()
        };
        state.new_download();
        let draft = state.draft.as_mut().unwrap();
        assert_eq!(draft.mode, DownloadMode::Prism);
        draft.mode = DownloadMode::Normal;
        draft.url.push_str("https://example.org/a.zip");
        state.draft = None;
        state.new_download();
        let fresh = state.draft.unwrap();
        assert!(fresh.url.is_empty());
        assert_eq!(fresh.mode, DownloadMode::Prism);
    }

    #[test]
    fn explicit_name_is_never_replaced_and_prism_cannot_submit() {
        let dir = tempfile::tempdir().unwrap();
        let mut d = Draft {
            url: "  https://example.org/a.zip  ".into(),
            mode: DownloadMode::Prism,
            folder: Some(dir.path().into()),
            edited: false,
            name: String::new(),
        };
        d.suggest();
        assert_eq!(d.name, "a.zip");
        assert!(d.request().is_none());
        d.mode = DownloadMode::Normal;
        d.name = "mine.txt".into();
        d.edited = true;
        d.url = "https://example.org/b".into();
        d.suggest();
        assert_eq!(d.request().unwrap().edited.as_deref(), Some("mine.txt"));
        d.name.clear();
        d.suggest();
        assert!(d.request().is_none());
    }
}
