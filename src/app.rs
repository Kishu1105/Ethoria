use crate::{
    download::{Library, Request, Status, filename},
    folders::{self, Action},
    models::{Category, DownloadMode},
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
    Restart(u64),
    Remove(u64),
}

pub struct AppState {
    pub category: Category,
    pub theme: Theme,
    pub mode: DownloadMode,
    pub search: Option<String>,
    pub draft: Option<Draft>,
    pub library: Library,
    pub destination: Option<PathBuf>,
    pub exit: Exit,
    pub confirm: Option<Confirm>,
    pub folder_error: Option<&'static str>,
    pub pending: Option<folders::Pending>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            category: Category::All,
            theme: Theme::Dark,
            mode: DownloadMode::default(),
            search: None,
            draft: None,
            library: Library::default(),
            destination: None,
            exit: Exit::Open,
            confirm: None,
            folder_error: None,
            pending: None,
        }
    }
}
impl AppState {
    pub fn new_download(&mut self) {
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
        Counts {
            total: self.library.records().len(),
            completed: self
                .library
                .records()
                .iter()
                .filter(|r| r.current.status == Status::Completed)
                .count(),
            active: usize::from(self.library.active()),
            paused: self
                .library
                .records()
                .iter()
                .filter(|r| matches!(r.current.status, Status::Paused(_)))
                .count(),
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

    pub(crate) fn update(&mut self, ctx: &egui::Context) {
        self.poll_folder();
        self.library.poll();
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
    pub fn new(ctx: &egui::Context, fonts: egui::FontDefinitions) -> Self {
        let mut state = AppState::default();
        ui::theme::install(ctx, state.theme, fonts);
        state.folder_action(Action::Lookup, ctx);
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
