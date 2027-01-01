//! While live, once after a change of scene, the automatic looks at the colours anew by itself
//! (shading#136), as if somebody had pressed "Prehodnotiť farby": the look itself is the one of
//! [`super::reassess`], with its limits and its way back. A stored switch, off at first.
//!
//! [`SceneLook`] is pure; the automatic's own tick feeds it. It lives in memory: the first scene known
//! after a start is no change.

use std::collections::HashMap;

use bkshading_proto::grade::{GradeRefusal, GradeStatus};
use bkshading_proto::scene::{Scene, SceneKind};

use super::reassess;
use super::run::blocking;
use super::situation;
use crate::http::AppState;

/// The scene must have stood for so long: a key pressed by mistake is no change. A person's press this
/// shortly before the change was for it: Companion is asked only once a second.
const STANDS_MS: u64 = 5_000;
/// So long after that it only looks: the light goes over slowly, and who walks is known only after half a
/// minute.
const LOOKS_MS: u64 = 30_000;
/// So many cameras must be sure of a face: one of several moves no white ([`super::white`]).
pub(super) const WITNESSES: usize = 2;
/// So long after the change it waits for a face in an honest light.
const WAITS_MS: u64 = 600_000;
/// The rest after a look that moved nothing.
const AGAIN_MS: u64 = 20_000;
/// What a camera said before this counts no more.
const FRESH_MS: u64 = 5_000;

/// The word of the sermon: it comes after other speech, lasts longest and has a light of its own.
const SERMON: &str = "kazen";

/// What counts as one scene: its kind, and the sermon by itself. Other speech after the sermon belongs to
/// it, the same person stands in the same light.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Part {
    pub kind: SceneKind,
    pub sermon: bool,
}

impl Part {
    pub fn of(scene: &Scene) -> Self {
        Part {
            kind: scene.kind,
            sermon: scene.word == SERMON,
        }
    }

    /// Whether `self` after `before` is another scene.
    fn is_new(self, before: Part) -> bool {
        self.kind != before.kind || (self.sermon && !before.sermon)
    }
}

/// The look this scene still has.
struct Due {
    since: u64,
    not_before: u64,
    /// One was begun for this scene.
    begun: bool,
}

struct Next {
    part: Part,
    since: u64,
    /// Switched on and live all the time since.
    on: bool,
}

#[derive(Default)]
pub struct SceneLook {
    /// The last one that stood, also while Companion is silent.
    part: Option<Part>,
    /// Another one that has not stood for long enough.
    next: Option<Next>,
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
    /// The scene at `now`, `None` = not known, and whether a change is to be looked at: switched on and
    /// live. Says whether a look is due from now on.
    pub fn scene(&mut self, part: Option<Part>, on: bool, now: u64) -> bool {
        // A clock that stepped back must not stretch the times.
        self.by_hand = self.by_hand.map(|at| at.min(now));
        let before = self.next.take().filter(|n| Some(n.part) == part);
        let mut begins = false;
        match part {
            None => self.due = None,
            Some(part) if self.part.is_none() => self.part = Some(part),
            Some(part) if self.part.is_some_and(|p| part.is_new(p)) => {
                let since = before.as_ref().map_or(now, |n| n.since.min(now));
                let on = on && before.is_none_or(|n| n.on);
                if now - since < STANDS_MS {
                    self.next = Some(Next { part, since, on });
                } else {
                    self.part = Some(part);
                    let by_hand = self.by_hand.is_some_and(|at| at + STANDS_MS >= since);
                    self.due = (on && has_a_look(part.kind) && !by_hand).then_some(Due {
                        since,
                        not_before: now + LOOKS_MS,
                        begun: false,
                    });
                    begins = self.due.is_some();
                }
            }
            Some(_) => {}
        }
        if !on {
            self.due = None;
        }
        if let Some(due) = &mut self.due {
            due.since = due.since.min(now);
            due.not_before = due.not_before.min(now + LOOKS_MS);
            if now - due.since > WAITS_MS {
                tracing::info!(
                    begun = due.begun,
                    "grader: no look at the colours for this scene any more"
                );
                self.due = None;
            }
        }
        begins
    }

    /// The scene has had its look: a person pressed or took one back at `now`.
    pub fn used(&mut self, now: u64) {
        self.by_hand = Some(now);
        self.due = None;
    }

    /// A step of a look went out, or it found every camera right. One from the scene before is not this
    /// one's.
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
        let fresh = said.filter(|(_, at)| now.abs_diff(*at) <= FRESH_MS);
        let said: Vec<GradeStatus> = fresh.map(|s| s.0).collect();
        let sure = said.iter().filter(|s| reassess::sure(**s)).count();
        // The light is one for all, and one camera in a coloured one ends a look at once.
        let honest = sure >= WITNESSES.min(group.len()).max(1)
            && !said.contains(&GradeStatus::ColouredLight);
        // It may be another scene already.
        let stands = self.next.is_none();
        let begins = !running && honest && stands && now >= due.not_before;
        due.begun |= begins;
        begins
    }
}

/// First at every look at a camera, whatever its mode: a change of the scene is seen when it happens.
pub(super) fn follow(state: &AppState, now: u64) {
    let grader = &state.grade;
    let part = grader.venue.scene.get().map(|s| Part::of(&s));
    // Before it is live the automatic is free to work, so nothing is made up for then.
    let live = grader.venue.is_live();
    let on = live && grader.store.scene_look();
    let begins = grader.scene_look().scene(part, on, now);
    if begins {
        grader.another_light();
    }
}

/// What the look at camera `id` said; begins one when the scene's is due.
pub(super) fn saw(state: &AppState, id: &str, status: GradeStatus, now: u64) {
    let grader = &state.grade;
    let due = {
        let mut look = grader.scene_look();
        look.saw(id, status, now);
        look.due.is_some()
    };
    if !due || !reassess::possible(state) {
        return;
    }
    let group = reassess::on_auto(state);
    let group: Vec<&str> = group.iter().map(|c| c.id.as_str()).collect();
    {
        // Held across all: a person's undo comes before or after it, and so does switching it off.
        let mut course = grader.course();
        let on = grader.store.scene_look();
        if !on || !grader.scene_look().begins(&group, course.under_way(), now) {
            return;
        }
        course.begin(now, true);
    }
    tracing::info!("grader: the scene has changed, the colours are looked at anew");
    situation::looks(state, now);
}

/// `PUT /api/grade {"sceneLook"}`. Off counts at once, whatever the disk says; the answer still tells of
/// the failure. A look the scene began ends with it; what it moved can be taken back.
pub async fn switch(state: &AppState, on: bool, by: &str) -> Result<(), GradeRefusal> {
    tracing::info!(by, on, "grader: a look after a change of scene");
    let state = state.clone();
    // All of it in there: it goes on when the one who asked is gone.
    blocking(move || {
        let store = &state.grade.store;
        let done = store.change(|doc| {
            doc.scene_look = on;
            Ok(())
        });
        if done.is_err() && !on {
            store.no_scene_look();
        }
        if !on {
            state.grade.course().end_the_scenes();
        }
        done
    })
    .await
}
