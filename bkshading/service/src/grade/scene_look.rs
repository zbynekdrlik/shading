//! While live, once after a change of scene, the automatic looks at the colours anew by itself
//! (shading#136), as if somebody had pressed "Prehodnotiť farby": the look itself is the one of
//! [`super::reassess`], with its limits and its way back. A stored switch, off at first.
//!
//! [`SceneLook`] is pure; the automatic's own tick feeds it. It lives in memory: the first scene known
//! after a start is no change.

use std::collections::HashMap;

use bkshading_proto::grade::{GradeRefusal, GradeStatus};
use bkshading_proto::scene::SceneKind;

use super::reassess;
use super::run::blocking;
use super::situation;
use crate::http::AppState;

/// The scene must have stood for so long: a key pressed by mistake is no change. A person's press this
/// shortly before the change was for it: Companion is asked only once a second.
const STANDS_MS: u64 = 5_000;
/// So long after the change it waits for a face in an honest light.
const WAITS_MS: u64 = 180_000;
/// The rest after a look that moved nothing.
const AGAIN_MS: u64 = 20_000;
/// What a camera said before this counts no more.
const FRESH_MS: u64 = 5_000;

/// The look this scene still has.
struct Due {
    since: u64,
    not_before: u64,
    /// One was begun for this scene.
    begun: bool,
}

#[derive(Default)]
pub struct SceneLook {
    /// The last known one, also while Companion is silent.
    kind: Option<SceneKind>,
    due: Option<Due>,
    /// When a person pressed or took back last.
    by_hand: Option<u64>,
    said: HashMap<String, (GradeStatus, u64)>,
}

/// Whether the light on the person can be another one in such a scene, and there is one to look at.
fn has_a_look(kind: SceneKind) -> bool {
    matches!(kind, SceneKind::Singing | SceneKind::Speech)
}

impl SceneLook {
    /// The scene at `now`, `None` = not known, and whether the switch is `on`.
    pub fn scene(&mut self, kind: Option<SceneKind>, on: bool, now: u64) {
        let before = self.kind;
        self.kind = kind.or(before);
        if kind.is_none() || !on {
            self.due = None;
        } else if before.is_some() && before != kind {
            let by_hand = self.by_hand.is_some_and(|at| now.abs_diff(at) <= STANDS_MS);
            let due = kind.filter(|k| has_a_look(*k) && !by_hand);
            self.due = due.map(|_| Due {
                since: now,
                not_before: now + STANDS_MS,
                begun: false,
            });
        }
        if let Some(due) = &mut self.due {
            // A clock that stepped back must not stretch the times.
            due.since = due.since.min(now);
            due.not_before = due.not_before.min(now + AGAIN_MS);
            if now - due.since > WAITS_MS {
                tracing::info!(
                    begun = due.begun,
                    "grader: no look at the colours for this scene any more"
                );
                self.due = None;
            }
        }
    }

    /// The scene has had its look: a person pressed or took one back at `now`.
    pub fn used(&mut self, now: u64) {
        self.by_hand = Some(now);
        self.due = None;
    }

    /// A step of a look went out. Those of one from the scene before are not this one's.
    pub fn moved(&mut self) {
        self.due.take_if(|due| due.begun);
    }

    /// Camera `id` said `status` at `now`.
    pub fn saw(&mut self, id: &str, status: GradeStatus, now: u64) {
        self.said.insert(id.to_string(), (status, now));
    }

    /// Whether to begin a look at `now`. `group` = the cameras on automatic, `running` = one is under way.
    pub fn begins(&mut self, group: &[&str], running: bool, now: u64) -> bool {
        let Some(due) = &mut self.due else {
            return false;
        };
        if running {
            due.not_before = now + AGAIN_MS;
        }
        let said = group.iter().filter_map(|id| self.said.get(*id));
        let fresh = said.filter(|(_, at)| *at <= now && now - at <= FRESH_MS);
        let said: Vec<GradeStatus> = fresh.map(|s| s.0).collect();
        // The light is one for all, and one camera in a coloured one ends a look at once.
        let honest =
            said.iter().any(|s| reassess::sure(*s)) && !said.contains(&GradeStatus::ColouredLight);
        let begins = !running && honest && now >= due.not_before;
        due.begun |= begins;
        begins
    }
}

/// First at every look at a camera, whatever its mode: a change of the scene is seen when it happens.
pub(super) fn follow(state: &AppState, now: u64) {
    let grader = &state.grade;
    let kind = grader.venue.scene.get().map(|s| s.kind);
    let on = grader.store.scene_look();
    grader.scene_look().scene(kind, on, now);
}

/// What the look at camera `id` said; begins one when the scene's is due.
pub(super) fn saw(state: &AppState, id: &str, status: GradeStatus, now: u64) {
    let grader = &state.grade;
    let due = {
        let mut look = grader.scene_look();
        look.saw(id, status, now);
        look.due.is_some()
    };
    if !due || !grader.venue.is_live() || !reassess::possible(state) {
        return;
    }
    let group = reassess::on_auto(state);
    let group: Vec<&str> = group.iter().map(|c| c.id.as_str()).collect();
    let running = grader.course().under_way();
    if grader.scene_look().begins(&group, running, now) {
        tracing::info!("grader: the scene has changed, the colours are looked at anew");
        grader.course().begin(now);
        situation::looks(state, now);
    }
}

/// `PUT /api/grade {"sceneLook"}`. Off counts at once, whatever the disk says; the answer still tells of
/// the failure.
pub async fn switch(state: &AppState, on: bool, by: &str) -> Result<(), GradeRefusal> {
    tracing::info!(by, on, "grader: a look after a change of scene");
    let store = state.grade.store.clone();
    blocking(move || {
        let done = store.change(|doc| {
            doc.scene_look = on;
            Ok(())
        });
        if done.is_err() && !on {
            store.no_scene_look();
        }
        done
    })
    .await
}
