//! The panel's live state (fohmixer-ui's `store`): the cameras and the venue layout as the service
//! pushes them, the connection, ARRANGE and its note. One [`Store`] per page, provided as context.
//! `color_io` holds the colour wheels' writes (shading#83), `skin_io` the skin helper's (shading#85),
//! `grade_io` the automatic grader's calls (shading#90),
//! `conn` the connection's pure rules, `net` the browser IO that feeds the store, `usage_io`
//! the per-control usage recorder (shading#43), `lifecycle_io` the page-lifecycle log (shading#44), `view_window` the
//! window of the page `/view` (shading#82).

pub mod chart_io;
pub mod color_io;
pub mod conn;
pub mod grade_io;
pub mod lifecycle_io;
pub mod look_io;
pub mod net;
pub mod presence_io;
pub mod presets_io;
pub mod settings_io;
pub mod skin_io;
pub mod usage_io;
pub mod view_window;

use std::collections::BTreeMap;
use std::time::Duration;

use bkshading_proto::grade::{GradeBadge, ReassessView};
use bkshading_proto::layout::{hidden_count, LayoutDoc};
use bkshading_proto::preset::{Preset, RecallAnswer};
use bkshading_proto::scene::VenueView;
use bkshading_proto::settings::VenueSettings;
use bkshading_proto::skin::WhiteBalance;
use bkshading_proto::wire::{Aggregate, CameraView, ServerMsg, TlsStatus, ViewLink};
use leptos::prelude::*;

use crate::behave::arrange_drag::{Arrange, Note, NoteTimer, NOTE_MS};
use crate::behave::color::Sender;
use crate::behave::look::{CardLayout, ThemeMode};

/// The page's state. Cheap to copy (signals).
#[derive(Clone, Copy)]
pub struct Store {
    /// The cameras of the last push, in the service's (config) order.
    pub cameras: RwSignal<Vec<CameraView>>,
    /// Whether any aggregate arrived yet (the empty-config note waits for one).
    pub heard: RwSignal<bool>,
    /// The venue's stored layout (rev 0 = number order until the service says otherwise).
    pub layout: RwSignal<LayoutDoc>,
    /// Whether the service's layout arrived yet: ARRANGE starts only on it (a mode started on the
    /// default would be ended by the first push).
    pub layout_heard: RwSignal<bool>,
    pub ws_open: RwSignal<bool>,
    /// The last contact with the service (a push or a successful poll), `Date.now()` ms.
    pub last_contact: RwSignal<f64>,
    /// The clock the banner and the holds follow, ticked by `net::start`.
    pub now: RwSignal<f64>,
    pub arrange: RwSignal<Arrange>,
    /// The note under the header (a result or a refusal), while it shows.
    pub note: RwSignal<Option<Note>>,
    note_timer: StoredValue<NoteTimer>,
    /// The camera whose #14 popup is open.
    pub info_for: RwSignal<Option<String>>,
    /// The camera whose Bluetooth dialog is open (shading#45).
    pub ble_for: RwSignal<Option<String>>,
    /// The Orange (camera id) the operator last paired or switched to Bluetooth, and when
    /// (`Date.now()` ms): its block reads "pripája sa" meanwhile (shading#45).
    pub ble_connecting: RwSignal<Option<(String, f64)>>,
    /// The camera whose colour wheels are open (shading#83).
    pub color_for: RwSignal<Option<String>>,
    /// The colour writes under way, per camera (shading#83).
    colors: RwSignal<BTreeMap<String, Sender>>,
    /// The camera whose skin helper is open (shading#85).
    pub skin_for: RwSignal<Option<String>>,
    /// Per camera the white balances before each applied proposal, the last one last (shading#85).
    skin_undo: RwSignal<BTreeMap<String, Vec<WhiteBalance>>>,
    /// The camera whose chart matching is open (shading#86).
    pub chart_for: RwSignal<Option<String>>,
    /// The cameras whose automatic grader is on (shading#90).
    pub grades: RwSignal<BTreeMap<String, GradeBadge>>,
    /// The new look at the locked colours (shading#90).
    pub reassess: RwSignal<ReassessView>,
    /// A look at the colours after a change of scene is switched on; `None` = not said yet.
    pub scene_look: RwSignal<Option<bool>>,
    /// The scene and whether it is live (shading#136); `None` = the service does not ask for the scene.
    pub venue: RwSignal<Option<VenueView>>,
    /// How the cards stand (shading#24), remembered per device.
    pub card_layout: RwSignal<CardLayout>,
    /// The colour mode for the room (shading#24), remembered per device.
    pub theme_mode: RwSignal<ThemeMode>,
    /// The service's HTTPS state (shading#41), `None` without `[tls]`.
    pub tls: RwSignal<Option<TlsStatus>>,
    /// The service is switched off in dcontroller (shading#54): it polls no camera.
    pub service_off: RwSignal<bool>,
    /// The page `/view` of this service (shading#82), `None` without `[vswitcher]`.
    pub view: RwSignal<Option<ViewLink>>,
    /// The cameras the operator selected on the cards (shading#69), in block order; per page.
    pub selected: RwSignal<Vec<String>>,
    /// Whether the preset dialog is open (shading#69).
    pub presets_open: RwSignal<bool>,
    /// The venue's presets as last read from the service.
    pub presets: RwSignal<Vec<Preset>>,
    /// The dialog's note (text, whether it is a refusal).
    pub preset_note: RwSignal<Option<(String, bool)>>,
    /// The last recall's answer, shown per camera.
    pub recall: RwSignal<Option<RecallAnswer>>,
    /// Whether the settings sheet is open (shading#98).
    pub settings_open: RwSignal<bool>,
    /// The venue's settings as last read from the service.
    pub settings: RwSignal<Option<VenueSettings>>,
    /// The newest question about the settings: an older one's answer is no longer the word.
    settings_ask: StoredValue<u32>,
    /// A change of the settings is under way.
    pub settings_saving: RwSignal<bool>,
    /// The sheet's note (text, whether it is a refusal).
    pub settings_note: RwSignal<Option<(String, bool)>>,
}

impl Store {
    /// A fresh store at `now` (a fresh page gets the stale window as grace before the banner).
    pub fn new(now: f64) -> Self {
        Store {
            cameras: RwSignal::new(Vec::new()),
            heard: RwSignal::new(false),
            layout: RwSignal::new(LayoutDoc::default()),
            layout_heard: RwSignal::new(false),
            ws_open: RwSignal::new(false),
            last_contact: RwSignal::new(now),
            now: RwSignal::new(now),
            arrange: RwSignal::new(Arrange::Off),
            note: RwSignal::new(None),
            note_timer: StoredValue::new(NoteTimer::default()),
            info_for: RwSignal::new(None),
            ble_for: RwSignal::new(None),
            ble_connecting: RwSignal::new(None),
            color_for: RwSignal::new(None),
            colors: RwSignal::new(BTreeMap::new()),
            skin_for: RwSignal::new(None),
            skin_undo: RwSignal::new(BTreeMap::new()),
            chart_for: RwSignal::new(None),
            grades: RwSignal::new(BTreeMap::new()),
            reassess: RwSignal::new(ReassessView::default()),
            scene_look: RwSignal::new(None),
            venue: RwSignal::new(None),
            card_layout: RwSignal::new(CardLayout::default()),
            theme_mode: RwSignal::new(ThemeMode::default()),
            tls: RwSignal::new(None),
            service_off: RwSignal::new(false),
            view: RwSignal::new(None),
            selected: RwSignal::new(Vec::new()),
            presets_open: RwSignal::new(false),
            presets: RwSignal::new(Vec::new()),
            preset_note: RwSignal::new(None),
            recall: RwSignal::new(None),
            settings_open: RwSignal::new(false),
            settings: RwSignal::new(None),
            settings_ask: StoredValue::new(0),
            settings_saving: RwSignal::new(false),
            settings_note: RwSignal::new(None),
        }
    }

    /// Whether the panel has contact now (tracked).
    pub fn connected(&self) -> bool {
        conn::is_connected(self.ws_open.get(), self.last_contact.get(), self.now.get())
    }

    /// Whether the panel has contact now, untracked (the preview loader's tick).
    pub fn connected_untracked(&self) -> bool {
        conn::is_connected(
            self.ws_open.get_untracked(),
            self.last_contact.get_untracked(),
            net::now_ms(),
        )
    }

    /// The listed camera ids (tracked).
    pub fn camera_ids(&self) -> Vec<String> {
        self.cameras
            .with(|c| c.iter().map(|c| c.id.clone()).collect())
    }

    /// When the operator last paired or switched Orange `id` to Bluetooth (tracked).
    pub fn connecting_since(&self, id: &str) -> Option<f64> {
        self.ble_connecting
            .with(|c| c.as_ref().filter(|(i, _)| i == id).map(|(_, t)| *t))
    }

    /// The camera `id` of the last push (tracked).
    pub fn camera(&self, id: &str) -> Option<CameraView> {
        self.cameras
            .with(|c| c.iter().find(|c| c.id == id).cloned())
    }

    /// Opens or closes a camera's colour wheels; the sheets share the bottom of the page.
    pub fn toggle_colors(&self, id: String) {
        self.skin_for.set(None);
        self.chart_for.set(None);
        self.color_for
            .update(|c| *c = (c.as_ref() != Some(&id)).then_some(id));
    }

    /// Opens or closes a camera's skin helper.
    pub fn toggle_skin(&self, id: String) {
        self.color_for.set(None);
        self.chart_for.set(None);
        self.skin_for
            .update(|c| *c = (c.as_ref() != Some(&id)).then_some(id));
    }

    /// Opens or closes a camera's chart matching.
    pub fn toggle_chart(&self, id: String) {
        self.color_for.set(None);
        self.skin_for.set(None);
        self.chart_for
            .update(|c| *c = (c.as_ref() != Some(&id)).then_some(id));
    }

    /// Opens the settings in place of any other sheet.
    pub fn open_settings(&self) {
        self.color_for.set(None);
        self.skin_for.set(None);
        self.chart_for.set(None);
        self.presets_open.set(false);
        self.settings_open.set(true);
    }

    /// Opens the preset dialog.
    pub fn open_presets(&self) {
        self.settings_open.set(false);
        self.presets_open.set(true);
    }

    /// Whether one of the sheets at the bottom of the page is open (tracked).
    pub fn sheet_open(&self) -> bool {
        [self.color_for, self.skin_for, self.chart_for]
            .iter()
            .any(|s| s.with(Option::is_some))
    }

    /// The blocks to draw, each with whether it is a hidden camera's place in ARRANGE (tracked).
    pub fn blocks(&self) -> Vec<(String, bool)> {
        let cams = self.camera_ids();
        self.layout
            .with(|doc| self.arrange.with(|a| a.blocks(doc, &cams)))
    }

    /// How many listed cameras the stored layout hides (tracked).
    pub fn hidden_count(&self) -> usize {
        let cams = self.camera_ids();
        self.layout.with(|doc| hidden_count(doc, &cams))
    }

    /// Contact with the service at `now`.
    pub fn contact(&self, now: f64) {
        self.last_contact.set(now);
        self.now.set(now);
    }

    /// A message from the service (a push, a poll's answer, or the test hook), at `now`.
    pub fn apply(&self, msg: ServerMsg, now: f64) {
        match msg {
            ServerMsg::State(agg) => self.apply_state(agg),
            ServerMsg::Layout(doc) => self.apply_layout(doc),
        }
        self.contact(now);
    }

    fn apply_state(&self, agg: Aggregate) {
        if self.cameras.with_untracked(|c| *c != agg.cameras) {
            self.cameras.set(agg.cameras);
        }
        self.settle_colors();
        if self.tls.with_untracked(|t| *t != agg.tls) {
            self.tls.set(agg.tls);
        }
        if self.view.with_untracked(|v| *v != agg.view) {
            self.view.set(agg.view);
        }
        if self.service_off.get_untracked() != agg.off {
            self.service_off.set(agg.off);
        }
        if !self.heard.get_untracked() {
            self.heard.set(true);
        }
    }

    /// The service's layout: shown at once; a save from another device ends ARRANGE unsaved.
    pub fn apply_layout(&self, doc: LayoutDoc) {
        let rev = doc.rev;
        if !self.layout_heard.get_untracked() {
            self.layout_heard.set(true);
        }
        if self.layout.with_untracked(|d| *d != doc) {
            leptos::logging::log!(
                "[layout] rev {rev}: order {:?} hidden {:?}",
                doc.order,
                doc.hidden
            );
            self.layout.set(doc);
        }
        if let Some(note) = self.arrange.try_update(|a| a.doc_arrived(rev)).flatten() {
            self.show_note(note);
        }
    }

    /// Shows `note` for [`NOTE_MS`] (a later note keeps its own full time).
    pub fn show_note(&self, note: Note) {
        self.note.set(Some(note));
        let mine = self
            .note_timer
            .try_update_value(|t| t.show())
            .unwrap_or_default();
        let store = *self;
        set_timeout(
            move || {
                let expired = store
                    .note_timer
                    .try_with_value(|t| t.expires(mine))
                    .unwrap_or(false);
                if expired {
                    store.note.set(None);
                }
            },
            Duration::from_millis(u64::from(NOTE_MS)),
        );
    }

    /// Shows `note` until the next note replaces it (the save's "Ukladám…").
    pub fn show_sticky_note(&self, note: Note) {
        self.note_timer.update_value(|t| {
            t.show();
        });
        self.note.set(Some(note));
    }
}
