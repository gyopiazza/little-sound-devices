//! Browser panel state: finding plugins and samples, auditioning them, adding them to the project.

use std::cell::Cell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use daw_core::{
    AudioBuffer, BrowserConfig, DawHost, EngineCommand, PluginDescriptor, PluginKind, TrackId,
    TrackKind,
};
use daw_engine::{is_audio_file, is_midi_file, load_audio_file};
use daw_host::PreviewPlayhead;
use gpui_kit::{
    component::input::{InputEvent, InputState},
    *,
};

use super::{AudioPlace, DawApp, ProjectAudioList};

mod index;
pub use index::{EntryKind, FolderEntry, FolderIndex};
use index::{MAX_FILES, SearchQuery};

/// Results listed per kind in [`BrowserView::All`], so that thousands of samples neither bury
/// what comes after them nor have to be scrolled past.
const GROUP_ROWS: usize = 20;

/// What the sidebar selection lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserView {
    /// The first results of each of the next three.
    All,
    Plugins,
    Samples,
    Midi,
    /// Index into [`BrowserState::places`].
    Place(usize),
    /// The audio files that the project uses.
    ProjectAudio,
}

/// A folder added by the user.
pub struct Place {
    pub path: PathBuf,
    pub name: SharedString,
    pub index: FolderIndex,
    pub scanning: bool,
    pub missing: bool,
}

impl Place {
    fn new(path: PathBuf) -> Self {
        let name = path.file_name().map_or_else(
            || path.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        Self {
            path,
            name: name.into(),
            index: FolderIndex::default(),
            scanning: false,
            missing: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserRow {
    /// Index into `DawApp::scanned_plugins`.
    Plugin(usize),
    Entry {
        place: usize,
        entry: usize,
    },
    /// Index into [`BrowserState::project_audio`].
    ProjectAudio(usize),
    /// Title above the `count` files of the project in one place.
    AudioPlace {
        place: AudioPlace,
        count: usize,
    },
    /// Title above the first of the `count` results in `view`.
    Heading {
        view: BrowserView,
        count: usize,
    },
    /// Leads to all `count` results in `view`.
    ShowAll {
        view: BrowserView,
        count: usize,
    },
}

/// Something that can be added to the project. Also the payload while dragging it there.
#[derive(Debug, Clone, PartialEq)]
pub enum BrowserItem {
    Plugin(PluginDescriptor),
    File(PathBuf),
}

impl BrowserItem {
    pub fn name(&self) -> String {
        match self {
            Self::Plugin(desc) => desc.name.clone(),
            Self::File(path) => path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        }
    }
}

pub struct PreviewSample {
    pub path: PathBuf,
    pub buffer: Arc<AudioBuffer>,
}

pub struct BrowserState {
    pub focus_handle: FocusHandle,
    pub search: Entity<InputState>,
    query: SearchQuery,
    pub view: BrowserView,
    /// Limits the Plugins view to one kind.
    pub plugin_kind: Option<PluginKind>,
    pub places: Vec<Place>,
    pub project_audio: ProjectAudioList,
    open_folders: HashSet<PathBuf>,
    pub rows: Vec<BrowserRow>,
    pub selected: Option<usize>,
    pub scroll: UniformListScrollHandle,
    /// The selected sample, once decoded.
    pub preview: Option<PreviewSample>,
    preview_task: Option<Task<()>>,
    /// Set while the sample plays.
    pub playhead: Option<PreviewPlayhead>,
    /// Clears `playhead` at the end of the sample.
    preview_end: Option<Task<()>>,
    pub preview_bounds: Rc<Cell<Bounds<Pixels>>>,
    focus_search_pending: bool,
    clear_search_pending: bool,
    _search_changed: Subscription,
}

impl BrowserState {
    pub(super) fn new<H: DawHost>(
        config: &BrowserConfig,
        window: &mut Window,
        cx: &mut Context<DawApp<H>>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let search_changed = cx.subscribe(&search, |app, search, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let text = search.read(cx).value();
                app.set_browser_query(&text, cx);
            }
        });
        Self {
            focus_handle: cx.focus_handle(),
            search,
            query: SearchQuery::default(),
            view: BrowserView::All,
            plugin_kind: None,
            places: config.folders.iter().cloned().map(Place::new).collect(),
            project_audio: ProjectAudioList::default(),
            open_folders: HashSet::new(),
            rows: Vec::new(),
            selected: None,
            scroll: UniformListScrollHandle::new(),
            preview: None,
            preview_task: None,
            playhead: None,
            preview_end: None,
            preview_bounds: Rc::default(),
            focus_search_pending: false,
            clear_search_pending: false,
            _search_changed: search_changed,
        }
    }

    pub fn entry(&self, row: BrowserRow) -> Option<&FolderEntry> {
        match row {
            BrowserRow::Entry { place, entry } => self.places.get(place)?.index.entries.get(entry),
            _ => None,
        }
    }

    /// Path of the file or folder in a row.
    fn path(&self, row: BrowserRow) -> Option<&Path> {
        match row {
            BrowserRow::ProjectAudio(ix) => {
                self.project_audio.files.get(ix).map(|file| file.path.as_path())
            }
            _ => self.entry(row).map(|entry| entry.path.as_path()),
        }
    }

    pub fn is_open(&self, folder: &Path) -> bool {
        self.open_folders.contains(folder)
    }

    pub fn is_searching(&self) -> bool {
        !self.query.is_empty()
    }

    fn list_rows(&self, plugins: &[PluginDescriptor]) -> Vec<BrowserRow> {
        match self.view {
            BrowserView::All => {
                let mut rows = Vec::new();
                let samples = self.matching_files(EntryKind::Audio);
                let midi = self.matching_files(EntryKind::Midi);
                push_group(
                    &mut rows,
                    BrowserView::Plugins,
                    self.matching_plugins(plugins, None),
                );
                push_group(&mut rows, BrowserView::Samples, samples);
                push_group(&mut rows, BrowserView::Midi, midi);
                rows
            }
            BrowserView::Plugins => self.matching_plugins(plugins, self.plugin_kind).collect(),
            BrowserView::Samples => self.matching_files(EntryKind::Audio).collect(),
            BrowserView::Midi => self.matching_files(EntryKind::Midi).collect(),
            BrowserView::Place(place) => {
                let Some(folder) = self.places.get(place) else {
                    return Vec::new();
                };
                let row = |entry| BrowserRow::Entry { place, entry };
                if self.is_searching() {
                    folder.index.files(None, &self.query).map(row).collect()
                } else {
                    let is_open = |path: &Path| self.is_open(path);
                    folder.index.tree(is_open).map(row).collect()
                }
            }
            BrowserView::ProjectAudio => {
                let mut rows = Vec::new();
                for place in [AudioPlace::Missing, AudioPlace::External, AudioPlace::ProjectFolder] {
                    let files = self.project_audio.files.iter().enumerate();
                    let files = files.filter(|(_, file)| {
                        let name = || file.name.to_lowercase();
                        file.place == place
                            && (self.query.is_empty() || self.query.matches(&name()))
                    });
                    let files: Vec<_> = files.map(|(ix, _)| BrowserRow::ProjectAudio(ix)).collect();
                    if !files.is_empty() {
                        rows.push(BrowserRow::AudioPlace { place, count: files.len() });
                        rows.extend(files);
                    }
                }
                rows
            }
        }
    }

    fn matching_plugins<'a>(
        &'a self,
        plugins: &'a [PluginDescriptor],
        kind: Option<PluginKind>,
    ) -> impl Iterator<Item = BrowserRow> + 'a {
        let matches = move |p: &PluginDescriptor| {
            // MIDI effects are listed with the other effects.
            let is_instrument = p.kind == PluginKind::Instrument;
            kind.is_none_or(|kind| is_instrument == (kind == PluginKind::Instrument))
                && (self.query.is_empty()
                    || self
                        .query
                        .matches(&format!("{} {}", p.name, p.vendor).to_lowercase()))
        };
        plugins
            .iter()
            .enumerate()
            .filter(move |(_, p)| matches(p))
            .map(|(ix, _)| BrowserRow::Plugin(ix))
    }

    /// Files of `kind` in every place.
    fn matching_files(&self, kind: EntryKind) -> impl Iterator<Item = BrowserRow> + '_ {
        self.places.iter().enumerate().flat_map(move |(place, p)| {
            let files = p.index.files(Some(kind), &self.query);
            files.map(move |entry| BrowserRow::Entry { place, entry })
        })
    }
}

/// List the first of `items` under a heading, with a way to see the rest in `view`.
fn push_group(
    rows: &mut Vec<BrowserRow>,
    view: BrowserView,
    mut items: impl Iterator<Item = BrowserRow>,
) {
    let heading = rows.len();
    rows.push(BrowserRow::Heading { view, count: 0 });
    rows.extend(items.by_ref().take(GROUP_ROWS));
    let listed = rows.len() - heading - 1;
    if listed == 0 {
        rows.pop();
        return;
    }
    let count = listed + items.count();
    rows[heading] = BrowserRow::Heading { view, count };
    if count > listed {
        rows.push(BrowserRow::ShowAll { view, count });
    }
}

impl<H: DawHost> DawApp<H> {
    // -------------------------------------------------------------------------
    // Panel, views and search
    // -------------------------------------------------------------------------

    pub fn toggle_browser(&mut self, cx: &mut Context<Self>) {
        let visible = !self.settings.browser.visible;
        self.settings.browser.visible = visible;
        if !visible {
            self.stop_preview(cx);
            self.browser.focus_search_pending = false;
            self.restore_focus_pending = true;
        }
        self.save_settings();
        self.notify_all(cx);
    }

    /// Show the browser and search everything.
    pub fn search_browser(&mut self, cx: &mut Context<Self>) {
        if self.settings_window.open || self.palette.open || self.pending_unsaved_action.is_some()
        {
            return;
        }
        if !self.settings.browser.visible {
            self.toggle_browser(cx);
        }
        self.restore_focus_pending = false;
        self.browser.focus_search_pending = true;
        self.show_browser_view(BrowserView::All, cx);
        cx.notify();
    }

    pub(super) fn focus_browser_search_if_pending(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if std::mem::take(&mut self.browser.clear_search_pending) {
            let search = self.browser.search.clone();
            search.update(cx, |search, cx| search.set_value("", window, cx));
        }
        if std::mem::take(&mut self.browser.focus_search_pending) {
            self.browser.search.update(cx, |search, cx| {
                search.focus(window, cx);
                search.select_all(window, cx);
            });
        }
    }

    /// Forget the search. The field follows once the window can be reached.
    pub(super) fn clear_browser_search(&mut self) {
        if self.browser.is_searching() {
            self.browser.query = SearchQuery::default();
            self.browser.clear_search_pending = true;
        }
    }

    pub(super) fn set_browser_width(&mut self, width: Pixels) {
        self.settings.browser.width = f32::from(width);
        self.save_settings();
    }

    pub fn show_browser_view(&mut self, view: BrowserView, cx: &mut Context<Self>) {
        self.browser.view = view;
        self.restart_browser_list(cx);
    }

    pub fn set_browser_plugin_kind(&mut self, kind: Option<PluginKind>, cx: &mut Context<Self>) {
        self.browser.plugin_kind = kind;
        self.restart_browser_list(cx);
    }

    fn set_browser_query(&mut self, text: &str, cx: &mut Context<Self>) {
        self.browser.query = SearchQuery::new(text);
        self.restart_browser_list(cx);
    }

    /// List something else, from the top. The best result is ready to be added with Enter.
    fn restart_browser_list(&mut self, cx: &mut Context<Self>) {
        self.browser.rows = self.browser.list_rows(&self.scanned_plugins);
        self.browser.selected = if self.browser.is_searching() {
            self.next_browser_row(None, true)
        } else {
            None
        };
        self.browser
            .scroll
            .scroll_to_item_strict(0, ScrollStrategy::Top);
        self.notify_browser(cx);
    }

    /// List the same again after plugins, files or open folders changed.
    pub(super) fn refresh_browser_list(&mut self, cx: &mut Context<Self>) {
        self.relist_browser_rows();
        self.notify_browser(cx);
    }

    pub(super) fn relist_browser_rows(&mut self) {
        let path = |app: &Self, row| app.browser.path(row).map(Path::to_path_buf);
        let selected = self
            .browser
            .selected
            .and_then(|ix| self.browser.rows.get(ix))
            .map(|row| (*row, path(self, *row)));
        self.browser.rows = self.browser.list_rows(&self.scanned_plugins);
        self.browser.selected = selected.and_then(|(old, old_path)| {
            self.browser.rows.iter().position(|row| match &old_path {
                Some(old) => self.browser.path(*row) == Some(old),
                None => *row == old,
            })
        });
    }

    /// Escape: first stop the preview, then clear the search, then go back to the arrangement.
    pub fn escape_browser(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was_playing = self.browser.playhead.is_some();
        self.stop_preview(cx);
        if was_playing {
            return;
        }
        if self.browser.search.read(cx).value().is_empty() {
            window.focus(&self.focus_handle, cx);
        } else {
            self.browser
                .search
                .update(cx, |search, cx| search.set_value("", window, cx));
            self.set_browser_query("", cx);
        }
    }

    // -------------------------------------------------------------------------
    // Rows
    // -------------------------------------------------------------------------

    pub fn browser_item(&self, row: BrowserRow) -> Option<BrowserItem> {
        match row {
            BrowserRow::Plugin(ix) => self
                .scanned_plugins
                .get(ix)
                .map(|desc| BrowserItem::Plugin(desc.clone())),
            BrowserRow::Entry { .. } => self
                .browser
                .entry(row)
                .filter(|entry| entry.kind != EntryKind::Folder)
                .map(|entry| BrowserItem::File(entry.path.clone())),
            BrowserRow::ProjectAudio(ix) => {
                let file = self.browser.project_audio.files.get(ix)?;
                (file.place != AudioPlace::Missing).then(|| BrowserItem::File(file.path.clone()))
            }
            BrowserRow::Heading { .. }
            | BrowserRow::ShowAll { .. }
            | BrowserRow::AudioPlace { .. } => None,
        }
    }

    pub fn select_browser_row(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(row) = self.browser.rows.get(ix).copied() else {
            return;
        };
        self.browser.selected = Some(ix);
        self.browser
            .scroll
            .scroll_to_item(ix, ScrollStrategy::Nearest);
        match self.browser_item(row) {
            Some(BrowserItem::File(path)) if is_audio_file(&path) => {
                self.preview_file(path, self.settings.browser.preview, cx);
            }
            _ => {
                self.stop_preview(cx);
                self.browser.preview = None;
            }
        }
        self.notify_browser(cx);
    }

    /// The row next to `from` that can be selected, or the first one in the list without it.
    fn next_browser_row(&self, from: Option<usize>, down: bool) -> Option<usize> {
        let rows = &self.browser.rows;
        let is_selectable = |ix: &usize| {
            !matches!(rows[*ix], BrowserRow::Heading { .. } | BrowserRow::AudioPlace { .. })
        };
        match from {
            Some(ix) if !down => (0..ix).rev().find(is_selectable),
            _ => (from.map_or(0, |ix| ix + 1)..rows.len()).find(is_selectable),
        }
    }

    pub fn move_browser_selection(&mut self, down: bool, cx: &mut Context<Self>) {
        if let Some(ix) = self.next_browser_row(self.browser.selected, down) {
            self.select_browser_row(ix, cx);
        }
    }

    /// Open or close the folder at row `ix`, or toggle it without `open`.
    pub fn set_browser_folder_open(
        &mut self,
        ix: usize,
        open: Option<bool>,
        cx: &mut Context<Self>,
    ) {
        let row = self.browser.rows.get(ix).copied();
        let Some(entry) = row.and_then(|row| self.browser.entry(row)) else {
            return;
        };
        if entry.kind != EntryKind::Folder {
            return;
        }
        let path = entry.path.clone();
        if open.unwrap_or(!self.browser.is_open(&path)) {
            self.browser.open_folders.insert(path);
        } else {
            self.browser.open_folders.remove(&path);
        }
        self.refresh_browser_list(cx);
    }

    /// Right and left: open and close the selected folder. Right also plays a sample.
    pub fn open_selected_browser_row(&mut self, open: bool, cx: &mut Context<Self>) {
        let Some(ix) = self.browser.selected else {
            return;
        };
        let row = self.browser.rows.get(ix).copied();
        let entry = row.and_then(|row| self.browser.entry(row));
        match entry.filter(|e| open && e.kind == EntryKind::Audio) {
            Some(sample) => self.preview_file(sample.path.clone(), true, cx),
            None => self.set_browser_folder_open(ix, Some(open), cx),
        }
    }

    // -------------------------------------------------------------------------
    // Adding to the project
    // -------------------------------------------------------------------------

    /// Add the item at row `ix` to the selected track, or to a new one if it does not fit there.
    /// Other rows open what they stand for.
    pub fn load_browser_row(&mut self, ix: usize, cx: &mut Context<Self>) {
        let row = self.browser.rows.get(ix).copied();
        if let Some(BrowserRow::ShowAll { view, .. }) = row {
            self.browser.plugin_kind = None;
            self.show_browser_view(view, cx);
            return;
        }
        if let Some(BrowserRow::ProjectAudio(file)) = row
            && let Some(file) = self.browser.project_audio.files.get(file)
            && file.place == AudioPlace::Missing
        {
            self.choose_missing_audio(file.id, cx);
            return;
        }
        let Some(item) = row.and_then(|row| self.browser_item(row)) else {
            self.set_browser_folder_open(ix, None, cx);
            return;
        };
        let selected = self.project.selected_track;
        let kind = self.project.track(selected).map(|t| t.kind);
        let fits = match &item {
            BrowserItem::Plugin(desc) => self.plugin_fits(desc, selected),
            BrowserItem::File(path) if is_midi_file(path) => kind == Some(TrackKind::Midi),
            BrowserItem::File(_) => kind == Some(TrackKind::Audio),
        };
        let beat = self.effective_insert_marker_beat();
        self.add_browser_item(&item, fits.then_some(selected), beat, cx);
    }

    pub fn load_selected_browser_row(&mut self, cx: &mut Context<Self>) {
        if let Some(ix) = self.browser.selected {
            self.load_browser_row(ix, cx);
        }
    }

    /// Add `item` to `track_id`, or to a new track if there is none or it cannot use the item:
    /// plugins that need MIDI only fit MIDI tracks, and buses take no files. Files are placed
    /// at `beat`.
    pub fn add_browser_item(
        &mut self,
        item: &BrowserItem,
        track_id: Option<TrackId>,
        beat: f64,
        cx: &mut Context<Self>,
    ) {
        self.stop_preview(cx);
        let track_id = track_id.filter(|&id| match item {
            BrowserItem::Plugin(desc) => self.plugin_fits(desc, id),
            BrowserItem::File(_) => {
                let kind = self.project.track(id).map(|t| t.kind);
                !matches!(kind, Some(TrackKind::Return | TrackKind::Master))
            }
        });
        match (item, track_id) {
            (BrowserItem::Plugin(desc), Some(track_id)) => {
                self.insert_plugin(track_id, desc.clone(), cx);
            }
            (BrowserItem::Plugin(desc), None) => self.insert_plugin_on_new_track(desc.clone(), cx),
            (BrowserItem::File(path), _) => {
                self.import_files(track_id, vec![path.clone()], beat, cx);
            }
        }
    }

    // -------------------------------------------------------------------------
    // Folders
    // -------------------------------------------------------------------------

    pub fn add_browser_folder_dialog(&mut self, cx: &mut Context<Self>) {
        self.choose_files(
            |dialog| dialog.pick_folders(),
            |app, folders, cx| app.add_browser_folders(folders, cx),
            cx,
        );
    }

    /// Add every folder among `paths` and show the last one.
    pub fn add_browser_folders(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        for path in paths.into_iter().filter(|p| p.is_dir()) {
            let known = self.browser.places.iter().position(|p| p.path == path);
            let ix = known.unwrap_or_else(|| {
                self.settings.browser.folders.push(path.clone());
                self.browser.places.push(Place::new(path));
                self.browser.places.len() - 1
            });
            self.scan_browser_folder(ix, cx);
            self.show_browser_view(BrowserView::Place(ix), cx);
        }
        self.save_settings();
    }

    /// Forget a folder. Its files stay where they are.
    pub fn remove_browser_folder(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix >= self.browser.places.len() {
            return;
        }
        let place = self.browser.places.remove(ix);
        self.settings.browser.folders.retain(|p| *p != place.path);
        self.save_settings();
        let view = match self.browser.view {
            BrowserView::Place(shown) if shown == ix => BrowserView::Samples,
            BrowserView::Place(shown) if shown > ix => BrowserView::Place(shown - 1),
            view => view,
        };
        self.show_browser_view(view, cx);
    }

    pub fn scan_all_browser_folders(&mut self, cx: &mut Context<Self>) {
        for ix in 0..self.browser.places.len() {
            self.scan_browser_folder(ix, cx);
        }
    }

    pub fn scan_browser_folder(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(place) = self.browser.places.get_mut(ix).filter(|p| !p.scanning) else {
            return;
        };
        place.scanning = true;
        let path = place.path.clone();
        cx.spawn(async move |this, cx| {
            let root = path.clone();
            let index = cx
                .background_executor()
                .spawn(async move { FolderIndex::scan(&root) })
                .await;
            let _ = this.update(cx, |app, cx| {
                let Some(place) = app.browser.places.iter_mut().find(|p| p.path == path) else {
                    return;
                };
                place.scanning = false;
                place.missing = index.is_err();
                place.index = index.unwrap_or_default();
                if place.index.truncated {
                    app.status_message = Some(format!(
                        "{} is too large: only {MAX_FILES} files are listed",
                        place.name
                    ));
                    app.notify_transport(cx);
                }
                app.refresh_browser_list(cx);
            });
        })
        .detach();
        self.notify_browser(cx);
    }

    // -------------------------------------------------------------------------
    // Preview
    // -------------------------------------------------------------------------

    /// Decode `path` to show its waveform, and `play` it.
    fn preview_file(&mut self, path: PathBuf, play: bool, cx: &mut Context<Self>) {
        self.stop_preview(cx);
        if self
            .browser
            .preview
            .as_ref()
            .is_some_and(|p| p.path == path)
        {
            if play {
                self.play_preview(0.0, cx);
            }
            return;
        }
        self.browser.preview = None;
        // Replacing the task drops the previous one, so only the last file selected is played.
        self.browser.preview_task = Some(cx.spawn(async move |this, cx| {
            let file = path.clone();
            let loaded = cx
                .background_executor()
                .spawn(async move { load_audio_file(&file) })
                .await;
            let _ = this.update(cx, |app, cx| {
                match loaded {
                    Ok(buffer) => {
                        let buffer = Arc::new(buffer);
                        app.browser.preview = Some(PreviewSample { path, buffer });
                        if play {
                            app.play_preview(0.0, cx);
                        }
                    }
                    Err(err) => {
                        app.status_message = Some(format!("Preview failed: {err}"));
                        app.notify_transport(cx);
                    }
                }
                app.notify_browser(cx);
            });
        }));
    }

    /// Play the selected sample from `position`, a fraction of its length.
    pub fn play_preview(&mut self, position: f32, cx: &mut Context<Self>) {
        let (Some(sample), Some(engine)) = (&self.browser.preview, &mut self.engine) else {
            return;
        };
        let position = f64::from(position.clamp(0.0, 1.0));
        engine.send(EngineCommand::SetPreviewGain(
            self.settings.browser.preview_volume,
        ));
        engine.send(EngineCommand::PlayPreview {
            buffer: Arc::clone(&sample.buffer),
            start_frame: (sample.buffer.frame_count() as f64 * position) as u64,
        });

        let duration_secs = sample.buffer.duration_secs();
        let started = cx.background_executor().now();
        let playhead = PreviewPlayhead {
            started,
            from_secs: duration_secs * position,
            duration_secs,
        };
        self.browser.playhead = Some(playhead);
        self.browser.preview_end = Some(cx.spawn(async move |this, cx| {
            let rest = playhead.remaining(started);
            cx.background_executor().timer(rest).await;
            let _ = this.update(cx, |app, cx| {
                app.browser.playhead = None;
                app.notify_browser(cx);
            });
        }));
        self.notify_browser(cx);
    }

    /// Silence the preview, including one that is still being decoded.
    pub fn stop_preview(&mut self, cx: &mut Context<Self>) {
        self.browser.preview_task = None;
        self.browser.preview_end = None;
        if let Some(engine) = &mut self.engine {
            engine.send(EngineCommand::StopPreview);
        }
        if self.browser.playhead.take().is_some() {
            self.notify_browser(cx);
        }
    }

    /// The button beside the waveform: stop, or play from the start.
    pub fn toggle_preview_playback(&mut self, cx: &mut Context<Self>) {
        if self.browser.playhead.is_some() {
            self.stop_preview(cx);
        } else {
            self.play_preview(0.0, cx);
        }
    }

    /// Where the playhead is painted: nowhere if the overlay already shows it.
    pub fn painted_preview_position(&self, cx: &App) -> Option<f32> {
        let playhead = self.browser.playhead.filter(|_| !self.overlay_active())?;
        Some(playhead.position(cx.background_executor().now()))
    }

    /// Keep a painted playhead moving.
    pub(super) fn schedule_preview_frame(&self, window: &Window, cx: &Context<Self>) {
        if self.painted_preview_position(cx).is_none() {
            return;
        }
        let app = cx.entity().downgrade();
        window.on_next_frame(move |_, cx| {
            let _ = app.update(cx, |app, cx| app.notify_browser(cx));
        });
    }

    pub fn toggle_preview(&mut self, cx: &mut Context<Self>) {
        self.settings.browser.preview = !self.settings.browser.preview;
        self.save_settings();
        if self.settings.browser.preview {
            self.play_preview(0.0, cx);
        } else {
            self.stop_preview(cx);
        }
        self.notify_browser(cx);
    }

    /// Follow a volume drag. Saved once it ends, in `handle_mouse_up`.
    pub fn drag_preview_volume(&mut self, volume: f32, cx: &mut Context<Self>) {
        let volume = volume.clamp(0.0, 1.0);
        self.settings.browser.preview_volume = volume;
        if let Some(engine) = &mut self.engine {
            engine.send(EngineCommand::SetPreviewGain(volume));
        }
        self.notify_browser(cx);
    }

    pub fn reset_preview_volume(&mut self, cx: &mut Context<Self>) {
        self.drag_preview_volume(BrowserConfig::DEFAULT_PREVIEW_VOLUME, cx);
        self.save_settings();
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    use daw_core::{ClipKind, PluginDescriptor, PluginKind, Project, TrackKind};
    use daw_engine::{AudioEngine, write_wav_f32};
    use gpui_kit::{
        AnyWindowHandle, App, AppContext as _, ElementId, Entity, TestAppContext, Window, point, px,
        size,
        test::TestWindowExt as _,
    };

    use super::{BrowserItem, BrowserRow, BrowserView, EntryKind, GROUP_ROWS};
    use crate::app::DawApp;
    use crate::app::test_support::{TestPluginHost, finish_device_loads, synth_descriptor};
    use crate::app::tests::{open_test_daw, open_test_daw_sized};

    type Daw = Entity<DawApp<TestPluginHost>>;

    /// `Drums/kick.wav` and `Drums/snare.wav`, one second each at 48 kHz.
    struct Samples(PathBuf);

    impl Samples {
        fn new(test: &str) -> Self {
            let root = std::env::temp_dir().join(format!("daw-{test}-{}", std::process::id()));
            let drums = root.join("Drums");
            std::fs::create_dir_all(&drums).unwrap();
            for name in ["kick.wav", "snare.wav"] {
                let samples = vec![0.5; 48_000];
                write_wav_f32(&drums.join(name), 48_000, &samples, &samples).unwrap();
            }
            Self(root)
        }
    }

    impl Drop for Samples {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn open_with_samples(cx: &mut TestAppContext, samples: &Samples) -> (AnyWindowHandle, Daw) {
        // High enough for the buses to be in view.
        let (handle, app) = open_test_daw_sized(size(px(1360.0), px(930.0)), cx);
        app.update(cx, |a, cx| {
            let effect = PluginDescriptor {
                id: "test:effect".into(),
                name: "Broken Reverb".into(),
                kind: PluginKind::Effect,
                ..synth_descriptor()
            };
            a.scanned_plugins = Arc::from([effect, synth_descriptor()]);
            a.add_browser_folders(vec![samples.0.clone()], cx);
        });
        cx.run_until_parked();
        (handle, app)
    }

    fn step(
        cx: &mut TestAppContext,
        handle: AnyWindowHandle,
        act: impl FnOnce(&mut Window, &mut App),
    ) {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            act(window, cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .unwrap();
    }

    fn names(app: &DawApp<TestPluginHost>) -> Vec<String> {
        let name = |row: &_| match (*row, app.browser_item(*row)) {
            (_, Some(item)) => item.name(),
            (BrowserRow::Heading { view, count }, _) => format!("{view:?}: {count}"),
            (BrowserRow::ShowAll { view, count }, _) => format!("all {count} {view:?}"),
            _ => app.browser.entry(*row).unwrap().name.to_string(),
        };
        app.browser.rows.iter().map(name).collect()
    }

    fn clips(project: &Project) -> Vec<(TrackKind, String, f64)> {
        let tracks = project.tracks.iter();
        tracks
            .flat_map(|t| {
                t.clips
                    .iter()
                    .map(|c| (t.kind, c.name.clone(), c.start_beat))
            })
            .collect()
    }

    #[gpui_kit::test]
    fn views_list_plugins_samples_and_folders(cx: &mut TestAppContext) {
        let samples = Samples::new("browser-views");
        let (handle, app) = open_with_samples(cx, &samples);
        let listed = |cx: &mut TestAppContext| app.read_with(cx, |a, _| names(a));

        // The folder just added is shown as a tree.
        assert_eq!(listed(cx), ["Drums"]);
        step(cx, handle, |w, cx| w.click(("browser-row", 0usize), cx));
        assert_eq!(listed(cx), ["Drums", "kick.wav", "snare.wav"]);
        step(cx, handle, |w, cx| w.press("left", cx));
        assert_eq!(listed(cx), ["Drums"]);

        app.update(cx, |a, cx| a.show_browser_view(BrowserView::All, cx));
        assert_eq!(
            listed(cx),
            [
                "Plugins: 2",
                "Broken Reverb",
                "Test Synth",
                "Samples: 2",
                "kick.wav",
                "snare.wav"
            ]
        );
        app.update(cx, |a, cx| a.show_browser_view(BrowserView::Samples, cx));
        assert_eq!(listed(cx), ["kick.wav", "snare.wav"]);
        app.update(cx, |a, cx| {
            a.show_browser_view(BrowserView::Plugins, cx);
            a.set_browser_plugin_kind(Some(PluginKind::Effect), cx);
        });
        assert_eq!(listed(cx), ["Broken Reverb"]);

        app.update(cx, |a, cx| {
            a.show_browser_view(BrowserView::Place(0), cx);
            a.remove_browser_folder(0, cx);
            assert_eq!(a.browser.view, BrowserView::Samples);
            assert!(a.browser.rows.is_empty() && a.settings.browser.folders.is_empty());
        });
        assert!(samples.0.join("Drums/kick.wav").exists());
    }

    #[gpui_kit::test]
    fn all_lists_the_first_of_each_kind_and_leads_to_the_rest(cx: &mut TestAppContext) {
        let samples = Samples::new("browser-all");
        for i in 0..GROUP_ROWS + 5 {
            std::fs::write(samples.0.join(format!("loop {i:02}.wav")), "").unwrap();
        }
        std::fs::write(samples.0.join("loop.mid"), "").unwrap();
        let (handle, app) = open_with_samples(cx, &samples);
        app.update(cx, |a, cx| {
            a.browser.plugin_kind = Some(PluginKind::Effect);
            a.search_browser(cx);
        });
        step(cx, handle, |_, _| {});
        step(cx, handle, |w, cx| w.input("loop", cx));

        let total = GROUP_ROWS + 5;
        app.read_with(cx, |a, _| {
            let names = names(a);
            assert_eq!(names[..2], [format!("Samples: {total}"), "loop 00.wav".into()]);
            let rest = [format!("all {total} Samples"), "Midi: 1".into(), "loop.mid".into()];
            assert_eq!(names[GROUP_ROWS + 1..], rest);
        });

        // Down from the last sample: the way to the rest, then past the next heading.
        app.update(cx, |a, _| a.browser.selected = Some(GROUP_ROWS));
        step(cx, handle, |w, cx| w.press("down", cx));
        step(cx, handle, |w, cx| w.press("down", cx));
        app.read_with(cx, |a, _| assert_eq!(a.browser.selected, Some(GROUP_ROWS + 3)));
        step(cx, handle, |w, cx| w.press("up", cx));
        step(cx, handle, |w, cx| w.press("enter", cx));
        app.read_with(cx, |a, _| {
            assert_eq!(a.browser.view, BrowserView::Samples);
            assert_eq!(a.browser.rows.len(), total, "still searching");
            assert_eq!(a.browser.selected, Some(0));
            assert_eq!(a.browser.plugin_kind, None);
        });
    }

    #[gpui_kit::test]
    fn search_and_add_with_the_keyboard(cx: &mut TestAppContext) {
        let samples = Samples::new("browser-keyboard");
        let (handle, app) = open_with_samples(cx, &samples);
        app.update(cx, |a, cx| {
            let audio = a.project.add_track(TrackKind::Audio, None);
            a.select_track(audio, cx);
            a.set_insert_marker_beat(4.0, cx);
            a.search_browser(cx);
        });
        let tracks = app.read_with(cx, |a, _| a.project.tracks.len());

        step(cx, handle, |_, _| {});
        step(cx, handle, |w, cx| w.input("wav", cx));
        app.read_with(cx, |a, _| {
            assert_eq!(names(a), ["Samples: 2", "kick.wav", "snare.wav"]);
            assert_eq!(a.browser.selected, Some(1), "not the heading");
        });
        step(cx, handle, |w, cx| w.press("down", cx));
        app.read_with(cx, |a, _| {
            assert_eq!(a.browser.selected, Some(2));
            let preview = a.browser.preview.as_ref().expect("decoded for preview");
            assert!(preview.path.ends_with("snare.wav"));
        });

        // Added at the insert marker of the selected track. Again: replaced, not stacked.
        let clip = (TrackKind::Audio, "snare.wav".to_string(), 4.0);
        for _ in 0..2 {
            step(cx, handle, |w, cx| w.press("enter", cx));
            app.read_with(cx, |a, _| {
                assert_eq!(clips(&a.project), std::slice::from_ref(&clip));
                assert_eq!(a.project.tracks.len(), tracks);
            });
        }

        // An instrument does not fit an audio track, so it gets a new one, undone in one step.
        step(cx, handle, |w, cx| w.press("escape", cx));
        step(cx, handle, |w, cx| w.input("synth tests", cx));
        step(cx, handle, |w, cx| w.press("enter", cx));
        app.update(cx, |a, cx| {
            let added = a.project.tracks.last().unwrap();
            assert_eq!(a.project.tracks.len(), tracks + 1);
            assert_eq!((added.kind, added.devices.len()), (TrackKind::Midi, 1));
            assert_eq!(a.project.selected_track, added.id);
            a.undo(cx);
            assert_eq!(a.project.tracks.len(), tracks);
        });

        // A plugin that does not load says so, and one undo takes it away with its track.
        app.update(cx, |a, cx| {
            let broken = BrowserItem::Plugin(a.scanned_plugins[0].clone());
            a.add_browser_item(&broken, None, 0.0, cx);
        });
        finish_device_loads(cx);
        app.update(cx, |a, cx| {
            assert_eq!(a.project.tracks.len(), tracks + 1);
            assert!(a.status_message.as_ref().unwrap().contains("failed to load"));
            a.undo(cx);
            assert_eq!(a.project.tracks.len(), tracks);
        });

        // Escape clears the search, then leaves the browser.
        step(cx, handle, |w, cx| w.press("escape", cx));
        step(cx, handle, |w, cx| w.press("escape", cx));
        cx.update_window(handle, |_, window, cx| {
            let app = app.read(cx);
            assert!(!app.browser.is_searching() && app.focus_handle.is_focused(window));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn drag_into_the_arrangement_and_double_click(cx: &mut TestAppContext) {
        let samples = Samples::new("browser-drag");
        let (handle, app) = open_with_samples(cx, &samples);
        app.update(cx, |a, cx| {
            a.project.tracks.clear();
            a.project.add_track(TrackKind::Midi, None);
            a.show_browser_view(BrowserView::Samples, cx);
        });
        let kick = ("browser-row", 0usize);

        // Below the tracks, or on a bus, which holds no clips: a new track.
        let drag_to = |cx: &mut TestAppContext, target: ElementId| {
            step(cx, handle, |w, cx| {
                let from = w.find(kick).bounds().center();
                let row = w.find(target).bounds();
                w.drag(from, point(row.left() + px(8.0), row.center().y), cx);
            });
        };
        let bus = app.read_with(cx, |a, _| a.project.returns[0].id);
        drag_to(cx, ("arr-bus-row", bus.0).into());
        let added = [(TrackKind::Audio, "kick.wav".to_string(), 0.0)];
        app.update(cx, |a, cx| {
            assert_eq!(clips(&a.project), added);
            assert_eq!(a.project.tracks.len(), 2);
            assert_eq!(a.browser.selected, None, "dragging is not a click");
            a.undo(cx);
            assert_eq!(a.project.tracks.len(), 1);
            a.project.returns.clear();
            a.project.tracks.clear();
            a.notify_all(cx);
        });
        drag_to(cx, "arr-new-track-area".into());
        app.read_with(cx, |a, _| {
            assert_eq!(clips(&a.project), added);
            assert_eq!(a.project.tracks.len(), 1);
        });

        // The new track is selected, so a double click adds to it.
        app.update(cx, |a, cx| a.set_insert_marker_beat(8.0, cx));
        step(cx, handle, |w, cx| {
            w.double_click(("browser-row", 1usize), cx)
        });
        app.read_with(cx, |a, _| {
            assert_eq!(a.project.tracks.len(), 1);
            assert_eq!(clips(&a.project)[1].1, "snare.wav");
            let ClipKind::Audio(clip) = &a.project.tracks[0].clips[1].kind else {
                panic!("audio clip expected");
            };
            assert!(a.project.audio_files.get(clip.file).unwrap().path.starts_with(&samples.0));
        });
    }

    #[gpui_kit::test]
    fn keyboard_stays_with_the_browser_until_clicking_elsewhere(cx: &mut TestAppContext) {
        let samples = Samples::new("browser-focus");
        let (handle, app) = open_with_samples(cx, &samples);
        let (track, tracks) = app.update(cx, |a, cx| {
            a.show_browser_view(BrowserView::Samples, cx);
            let track = a.project.tracks[0].id;
            a.select_track(track, cx);
            a.selection.track_active = true;
            (track, a.project.tracks.len())
        });

        step(cx, handle, |w, cx| w.click(("browser-row", 0usize), cx));
        step(cx, handle, |w, cx| w.press("backspace", cx));
        app.read_with(cx, |a, _| {
            assert_eq!(a.browser.selected, Some(0));
            assert_eq!(a.project.tracks.len(), tracks);
        });

        step(cx, handle, |w, cx| {
            let lane = app.read(cx).arrangement.bounds.get();
            let from = lane.origin + point(px(200.0), px(10.0));
            w.drag(from, from, cx);
        });
        app.update(cx, |a, cx| {
            a.clear_time_selection(cx);
            a.select_track(track, cx);
            a.selection.track_active = true;
        });
        step(cx, handle, |w, cx| w.press("backspace", cx));
        app.read_with(cx, |a, _| assert_eq!(a.project.tracks.len(), tracks - 1));
    }

    #[gpui_kit::test]
    fn hiding_and_resizing_keep_the_layout(cx: &mut TestAppContext) {
        let (handle, app) = open_test_daw(cx);
        let layout = |cx: &mut TestAppContext| {
            step(cx, handle, |_, _| {});
            app.read_with(cx, |a, _| a.arrangement.bounds.get())
        };
        let mixer = |cx: &mut TestAppContext| {
            app.read_with(cx, |a, _| a.overlay_layout.borrow().mixer_scroll_clip)
        };
        let shown = layout(cx);
        let mixer_beside_browser = mixer(cx);
        assert!(!mixer_beside_browser.is_empty());
        app.update(cx, |a, cx| a.toggle_browser(cx));
        let hidden = layout(cx);
        assert_eq!(hidden.left(), px(0.0));
        assert_eq!(hidden.size.height, shown.size.height);
        assert_eq!(mixer(cx), mixer_beside_browser, "only the arrangement gives way");

        app.update(cx, |a, cx| a.toggle_browser(cx));
        assert_eq!(layout(cx), shown);
        step(cx, handle, |w, cx| {
            let divider = point(shown.left(), shown.center().y);
            w.drag(divider, divider + point(px(60.0), px(0.0)), cx);
        });
        let wider = layout(cx);
        let gained = f32::from(wider.left() - shown.left());
        assert!((gained - 60.0).abs() < 6.0, "{gained}");
        app.update(cx, |a, cx| a.toggle_browser(cx));
        layout(cx);
        app.update(cx, |a, cx| a.toggle_browser(cx));
        assert_eq!(layout(cx).left(), wider.left());
    }

    #[gpui_kit::test]
    fn preview_plays_the_selected_sample_only(cx: &mut TestAppContext) {
        let samples = Samples::new("browser-preview");
        let (handle, app) = open_with_samples(cx, &samples);
        app.update(cx, |a, cx| {
            a.engine = Some(AudioEngine::start_offline(48_000, 512));
            a.show_browser_view(BrowserView::Samples, cx);
        });
        let is_audible = |cx: &mut TestAppContext| {
            app.update(cx, |a, _| {
                let mut out = vec![0.0f32; 1024];
                let engine = a.engine.as_mut().unwrap();
                engine.process_offline(&mut out, 2);
                assert!(!engine.transport().is_playing);
                out[1022] != 0.0
            })
        };

        step(cx, handle, |w, cx| w.click(("browser-row", 0usize), cx));
        assert!(is_audible(cx));
        app.update(cx, |a, cx| a.toggle_preview(cx));
        assert!(!is_audible(cx));

        // Off: selecting only shows the waveform, which can still be clicked.
        step(cx, handle, |w, cx| w.click(("browser-row", 1usize), cx));
        assert!(!is_audible(cx));
        step(cx, handle, |w, cx| w.click("browser-waveform", cx));
        assert!(is_audible(cx));
        app.update(cx, |a, cx| {
            let row = a.browser.rows[0];
            assert_eq!(a.browser.entry(row).unwrap().kind, EntryKind::Audio);
            a.load_browser_row(0, cx);
        });
        assert!(!is_audible(cx), "adding a sample ends its preview");
    }

    #[gpui_kit::test]
    fn preview_shows_a_playhead_and_can_be_stopped(cx: &mut TestAppContext) {
        let samples = Samples::new("browser-playhead");
        let (handle, app) = open_with_samples(cx, &samples);
        app.update(cx, |a, cx| {
            a.engine = Some(AudioEngine::start_offline(48_000, 512));
            a.show_browser_view(BrowserView::Samples, cx);
        });
        let position =
            |cx: &mut TestAppContext| app.read_with(cx, |a, cx| a.painted_preview_position(cx));
        let is_audible = |cx: &mut TestAppContext| {
            app.update(cx, |a, _| {
                let mut out = vec![0.0f32; 1024];
                a.engine.as_mut().unwrap().process_offline(&mut out, 2);
                out[1022] != 0.0
            })
        };
        let wait = |cx: &mut TestAppContext, ms| {
            cx.executor().advance_clock(Duration::from_millis(ms));
            cx.run_until_parked();
        };

        // Runs along the one second of the sample and is gone after it.
        step(cx, handle, |w, cx| w.click(("browser-row", 0usize), cx));
        let start = position(cx).expect("playing");
        wait(cx, 500);
        let moved = position(cx).expect("still playing") - start;
        assert!((moved - 0.5).abs() < 0.01, "{moved}");
        wait(cx, 600);
        assert_eq!(position(cx), None);

        // Plays from where the waveform is clicked, until the button is.
        step(cx, handle, |w, cx| w.click("browser-waveform", cx));
        assert!((position(cx).unwrap() - 0.5).abs() < 0.05);
        assert!(is_audible(cx));
        step(cx, handle, |w, cx| w.click("browser-play", cx));
        assert_eq!(position(cx), None);
        assert!(!is_audible(cx));
        step(cx, handle, |w, cx| w.click("browser-play", cx));
        assert!(is_audible(cx) && position(cx).is_some());

        // Escape stops it without leaving the browser. Right plays, with previews off as well.
        step(cx, handle, |w, cx| w.click(("browser-row", 1usize), cx));
        step(cx, handle, |w, cx| w.press("escape", cx));
        assert!(!is_audible(cx) && position(cx).is_none());
        app.update(cx, |a, cx| a.toggle_preview(cx));
        assert!(!is_audible(cx));
        step(cx, handle, |w, cx| w.press("right", cx));
        assert!(is_audible(cx) && position(cx).is_some());

        // An earlier preview's end does not cut a later one short.
        wait(cx, 700);
        step(cx, handle, |w, cx| w.press("right", cx));
        wait(cx, 700);
        assert!(position(cx).is_some());
        app.update(cx, |a, cx| a.toggle_browser(cx));
        assert!(!is_audible(cx) && position(cx).is_none());
    }
}
