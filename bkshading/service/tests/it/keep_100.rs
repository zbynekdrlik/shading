//! shading#100: a camera that was switched off comes back with its corrector at rest; the service
//! gives it its last colours, and only then. Against the fake relay that keeps what is written.

use std::sync::Arc;

use bkshading::aggregator::Aggregator;
use bkshading::config::ServiceConfig;
use bkshading::keep::{tick, ColorKeep, QUIET_MS, SETTLE_MS, TRIES};
use bkshading::preview::store::{wall_clock_ms, PreviewStore};
use bkshading_proto::color::{ColorSet, ColorState, Contrast, Wheel, WheelKind};
use bkshading_proto::wire::{Aggregate, SetRequest};
use tokio::sync::watch;

use crate::grade_run_90::Relay;

struct Rig {
    relay: Relay,
    config: ServiceConfig,
    agg: Aggregator,
    live: watch::Sender<Arc<Aggregate>>,
    previews: PreviewStore,
    now: u64,
}

impl Rig {
    async fn new(keep: ColorKeep) -> Rig {
        let (relay, address) = Relay::serve(4700, true).await;
        relay.state.lock().unwrap().camera = Some("Pocket 6K".into());
        let toml = format!(
            "bind = \"127.0.0.1:0\"\n[[camera]]\nid = \"cam1\"\nlabel = \"Cam 1\"\n\
             transport = \"cambox-relay\"\naddress = \"{address}\"\n"
        );
        let config = ServiceConfig::from_toml_str(&toml).unwrap();
        let agg = Aggregator::new("test").unwrap().with_keep(keep);
        let previews = PreviewStore::on_demand(10_000);
        let first = agg.snapshot(&config, &previews).await;
        Rig {
            relay,
            config,
            agg,
            live: watch::channel(Arc::new(first)).0,
            previews,
            now: wall_clock_ms(),
        }
    }

    /// `ms` of the service, a look and a poll of the relay every second.
    async fn run(&mut self, ms: u64) {
        for _ in 0..ms / 1_000 {
            self.now += 1_000;
            let next = self.agg.snapshot(&self.config, &self.previews).await;
            self.live.send_replace(Arc::new(next));
            tick(&self.agg, &self.live, &self.config.cameras[0], self.now).await;
        }
    }

    /// A press in the panel.
    async fn press(&mut self, color: ColorSet) {
        let request = SetRequest {
            color: Some(Box::new(color)),
            ..SetRequest::default()
        };
        let _ = self
            .agg
            .forward_set(&self.config.cameras[0], &request)
            .await;
    }

    fn color(&self) -> ColorState {
        self.relay.state.lock().unwrap().color.unwrap()
    }

    fn turn(&self, f: impl FnOnce(&mut ColorState)) {
        f(self.relay.state.lock().unwrap().color.as_mut().unwrap());
    }

    /// The corrector as after a power cycle.
    fn lose(&self) {
        self.turn(|c| {
            c.saturation = Some(1.0);
            c.gamma.as_mut().unwrap().luma = 0.0;
        });
    }

    /// The colours of a look, set outside the panel.
    fn tune(&self) {
        self.turn(|c| {
            c.saturation = Some(1.2);
            c.gamma.as_mut().unwrap().luma = -0.05;
        });
    }

    fn tuned(&self) -> bool {
        let c = self.color();
        c.saturation == Some(1.2) && c.gamma.unwrap().luma == -0.05
    }
}

#[tokio::test]
async fn a_camera_back_from_a_power_cycle_gets_its_colours_and_only_them() {
    let mut rig = Rig::new(ColorKeep::default()).await;
    rig.tune();
    rig.run(3_000).await;
    assert_eq!(rig.relay.written(), 0);
    rig.lose();
    rig.run(SETTLE_MS - 1_000).await;
    assert_eq!(rig.relay.written(), 0, "a camera may still be starting");
    rig.run(3_000).await;
    assert!(rig.tuned(), "{:?}", rig.color());
    let writes = rig.relay.writes.lock().unwrap().clone();
    assert_eq!(writes.len(), 1);
    let given = writes[0].as_object().unwrap().iter();
    let given: Vec<_> = given.filter(|(_, v)| !v.is_null()).collect();
    assert!(given.len() == 1 && given[0].0 == "color", "{given:?}");
}

#[tokio::test]
async fn it_knows_them_after_its_own_restart_too() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("colors.json");
    let doc = serde_json::json!({ "cam1": { "camera": "Pocket 6K",
        "color": { "saturation": 1.2, "gamma": { "luma": -0.05 } } } });
    std::fs::write(&path, doc.to_string()).unwrap();
    let mut rig = Rig::new(ColorKeep::open(Some(path))).await;
    rig.run(6_000).await;
    assert!(rig.tuned(), "{:?}", rig.color());
}

#[tokio::test]
async fn the_file_follows_what_the_camera_has() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("colors.json");
    let keep = ColorKeep::open(Some(path.clone()));
    let mut rig = Rig::new(keep.clone()).await;
    rig.tune();
    rig.run(1_000).await;
    keep.save();
    let again = ColorKeep::open(Some(path)).kept("cam1").unwrap();
    assert_eq!(again.camera.as_deref(), Some("Pocket 6K"));
    assert_eq!(again.color.saturation, Some(1.2));
}

#[tokio::test]
async fn a_reset_in_the_panel_stays_a_reset() {
    let mut rig = Rig::new(ColorKeep::default()).await;
    rig.tune();
    rig.run(2_000).await;
    rig.press(ColorSet {
        reset: true,
        ..ColorSet::neutral()
    })
    .await;
    rig.run(QUIET_MS + SETTLE_MS + 5_000).await;
    assert_eq!(rig.relay.written(), 1);
    assert_eq!(rig.color().saturation, Some(1.0));
}

#[tokio::test]
async fn another_body_does_not_get_them() {
    let mut rig = Rig::new(ColorKeep::default()).await;
    rig.tune();
    rig.run(2_000).await;
    rig.lose();
    rig.relay.state.lock().unwrap().camera = Some("Pocket 4K".into());
    rig.run(10_000).await;
    assert_eq!(rig.relay.written(), 0);
}

#[tokio::test]
async fn a_camera_that_does_not_take_them_is_left_alone_until_it_was_away() {
    let mut rig = Rig::new(ColorKeep::default()).await;
    rig.tune();
    rig.run(2_000).await;
    rig.lose();
    *rig.relay.broken.lock().unwrap() = true;
    rig.run(QUIET_MS * 6).await;
    assert_eq!(rig.relay.written(), usize::from(TRIES));
    *rig.relay.broken.lock().unwrap() = false;
    rig.relay.state.lock().unwrap().online = false;
    rig.run(2_000).await;
    rig.relay.state.lock().unwrap().online = true;
    rig.run(QUIET_MS).await;
    assert!(rig.tuned(), "{:?}", rig.color());
}

/// shading#83: over Bluetooth the relay shows what it wrote, until the camera reports after most of a
/// minute that it did not take it.
#[tokio::test]
async fn colours_that_only_seem_to_come_back_are_not_written_for_ever() {
    let mut rig = Rig::new(ColorKeep::default()).await;
    rig.tune();
    rig.run(2_000).await;
    for _ in 0..TRIES + 3 {
        rig.lose();
        rig.run(45_000).await;
    }
    assert_eq!(rig.relay.written(), usize::from(TRIES));
    // Another power cycle is a new loss.
    rig.relay.state.lock().unwrap().online = false;
    rig.run(2_000).await;
    rig.relay.state.lock().unwrap().online = true;
    rig.run(QUIET_MS).await;
    assert!(rig.tuned(), "{:?}", rig.color());
}

#[tokio::test]
async fn a_failed_press_is_not_made_up_for_later() {
    let mut rig = Rig::new(ColorKeep::default()).await;
    rig.run(2_000).await;
    *rig.relay.broken.lock().unwrap() = true;
    rig.press(ColorSet {
        saturation: Some(1.4),
        ..ColorSet::default()
    })
    .await;
    *rig.relay.broken.lock().unwrap() = false;
    rig.run(QUIET_MS + 10_000).await;
    assert_eq!(rig.relay.written(), 1);
}

fn saturation(v: f64) -> ColorSet {
    ColorSet {
        saturation: Some(v),
        ..ColorSet::default()
    }
}

#[tokio::test]
async fn a_colour_the_camera_did_not_take_is_not_written_later() {
    for queued in [false, true] {
        let mut rig = Rig::new(ColorKeep::default()).await;
        rig.run(2_000).await;
        *rig.relay.gamma_only.lock().unwrap() = Some(false);
        *rig.relay.queues.lock().unwrap() = queued;
        rig.press(saturation(1.4)).await;
        *rig.relay.gamma_only.lock().unwrap() = None;
        // The real relay forgets the refusal with its next reading of the camera.
        rig.relay.state.lock().unwrap().not_applied.clear();
        rig.run(QUIET_MS + 10_000).await;
        assert_eq!(rig.relay.written(), 1, "queued: {queued}");
    }
}

#[tokio::test]
async fn a_restore_that_broke_off_is_finished_and_the_half_look_not_learned() {
    let mut rig = Rig::new(ColorKeep::default()).await;
    rig.tune();
    rig.run(2_000).await;
    rig.lose();
    *rig.relay.gamma_only.lock().unwrap() = Some(true);
    rig.run(5_000).await;
    assert_eq!(rig.relay.written(), 1);
    assert!(rig.color().gamma.unwrap().luma == -0.05 && !rig.tuned());
    // The camera goes away in between, too.
    rig.relay.state.lock().unwrap().online = false;
    rig.run(2_000).await;
    rig.relay.state.lock().unwrap().online = true;
    *rig.relay.gamma_only.lock().unwrap() = None;
    rig.run(QUIET_MS + SETTLE_MS + 2_000).await;
    assert!(rig.tuned(), "{:?}", rig.color());
}

#[tokio::test]
async fn a_press_before_the_restore_does_not_cost_the_rest_of_the_look() {
    // The loss was seen already, or the view still shows the look.
    for seen in [true, false] {
        let mut rig = Rig::new(ColorKeep::default()).await;
        rig.tune();
        rig.run(2_000).await;
        rig.lose();
        if seen {
            rig.run(1_000).await;
        }
        // What the relay did not write it answers from its memory.
        let color = rig.color();
        if !seen {
            rig.tune();
            rig.press(saturation(1.4)).await;
            rig.turn(|c| {
                *c = ColorState {
                    saturation: Some(1.4),
                    ..color
                }
            });
        } else {
            rig.press(saturation(1.4)).await;
        }
        rig.run(QUIET_MS + SETTLE_MS + 2_000).await;
        let c = rig.color();
        assert_eq!(c.saturation, Some(1.4), "seen: {seen}");
        assert_eq!(c.gamma.unwrap().luma, -0.05, "seen: {seen}");
    }
}

#[tokio::test]
async fn a_press_at_a_camera_that_is_off_changes_nothing_that_is_kept() {
    let keep = ColorKeep::default();
    let mut rig = Rig::new(keep.clone()).await;
    rig.tune();
    rig.run(2_000).await;
    let kept = keep.kept("cam1");
    // Nothing listens there.
    let mut gone = rig.config.cameras[0].clone();
    gone.address = "127.0.0.1:9".into();
    for color in [saturation(1.4), ColorSet::neutral()] {
        let request = SetRequest {
            color: Some(Box::new(color)),
            ..SetRequest::default()
        };
        assert!(rig.agg.forward_set(&gone, &request).await.is_err());
        assert_eq!(keep.kept("cam1"), kept);
    }
}

#[tokio::test]
async fn a_view_from_before_a_reset_is_not_learned() {
    let mut rig = Rig::new(ColorKeep::default()).await;
    rig.tune();
    rig.run(2_000).await;
    let old = rig.live.borrow().clone();
    let before = wall_clock_ms() - 1;
    rig.press(ColorSet::neutral()).await;
    // The look a moment before the press, by its clock, and one a while behind it.
    for at in [before, before + 5_000] {
        rig.live.send_replace(old.clone());
        tick(&rig.agg, &rig.live, &rig.config.cameras[0], at).await;
    }
    rig.now = wall_clock_ms() + 5_000;
    rig.run(QUIET_MS + SETTLE_MS + 5_000).await;
    assert_eq!(rig.relay.written(), 1);
}

#[tokio::test]
async fn another_model_at_rest_does_not_wipe_them() {
    let mut rig = Rig::new(ColorKeep::default()).await;
    let name = |rig: &Rig, n: &str| rig.relay.state.lock().unwrap().camera = Some(n.into());
    rig.tune();
    rig.run(2_000).await;
    rig.lose();
    name(&rig, "Pocket 4K");
    rig.run(5_000).await;
    name(&rig, "Pocket 6K");
    rig.run(6_000).await;
    assert!(rig.tuned(), "{:?}", rig.color());
}

#[tokio::test]
async fn a_failed_press_is_not_made_up_for_by_the_next_one() {
    let mut rig = Rig::new(ColorKeep::default()).await;
    rig.tune();
    rig.run(2_000).await;
    *rig.relay.broken.lock().unwrap() = true;
    rig.press(ColorSet {
        contrast: Some(
            Contrast {
                adjust: 1.3,
                pivot: 0.5,
            }
            .into(),
        ),
        ..ColorSet::default()
    })
    .await;
    *rig.relay.broken.lock().unwrap() = false;
    rig.press(saturation(1.4)).await;
    rig.run(QUIET_MS + 10_000).await;
    assert_eq!(rig.relay.written(), 2);
    assert_eq!(rig.color().contrast.unwrap().adjust, 1.0);
}

#[tokio::test]
async fn writes_that_overlap_or_are_given_up_are_not_made_up_for() {
    let mut rig = Rig::new(ColorKeep::default()).await;
    rig.run(2_000).await;
    let cam = &rig.config.cameras[0];
    let ask = |color| SetRequest {
        color: Some(Box::new(color)),
        ..SetRequest::default()
    };
    *rig.relay.broken.lock().unwrap() = true;
    let gamma = ColorSet::of_wheel(WheelKind::Gamma, Wheel::all(0.1).into());
    let (one, two) = (ask(saturation(1.4)), ask(gamma));
    let _ = tokio::join!(
        rig.agg.forward_set(cam, &one),
        rig.agg.forward_set(cam, &two)
    );
    // The page is closed while its write hangs: polled once, then dropped.
    let hung = rig.agg.forward_set(cam, &one);
    assert!(futures::FutureExt::now_or_never(hung).is_none());
    *rig.relay.broken.lock().unwrap() = false;
    let written = rig.relay.written();
    rig.run(QUIET_MS + 10_000).await;
    assert_eq!(rig.relay.written(), written);
    assert_eq!(rig.color().saturation, Some(1.0));
}

#[tokio::test]
async fn a_look_recalled_right_before_the_power_went_is_known() {
    let mut rig = Rig::new(ColorKeep::default()).await;
    rig.run(2_000).await;
    let gamma = Wheel {
        luma: -0.05,
        ..Wheel::all(0.0)
    };
    rig.press(ColorSet {
        saturation: Some(1.2),
        gamma: Some(gamma.into()),
        ..ColorSet::neutral()
    })
    .await;
    rig.lose();
    rig.run(QUIET_MS + SETTLE_MS + 2_000).await;
    assert!(rig.tuned(), "{:?}", rig.color());
}

#[tokio::test]
async fn a_restart_in_the_middle_of_a_restore_finishes_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("colors.json");
    let keep = ColorKeep::open(Some(path.clone()));
    let mut rig = Rig::new(keep.clone()).await;
    rig.tune();
    rig.run(1_000).await;
    keep.save();
    let mut again = Rig::new(ColorKeep::open(Some(path))).await;
    again.turn(|c| c.gamma.as_mut().unwrap().luma = -0.05);
    again.run(6_000).await;
    assert!(again.tuned(), "{:?}", again.color());
}

#[tokio::test]
async fn a_whole_look_sent_to_a_camera_that_just_went_off_does_not_cost_the_kept_one() {
    let mut rig = Rig::new(ColorKeep::default()).await;
    rig.tune();
    rig.run(2_000).await;
    *rig.relay.broken.lock().unwrap() = true;
    let gamma = Wheel {
        luma: -0.1,
        ..Wheel::all(0.01)
    };
    let every = |v| Some(Wheel::all(v).into());
    rig.press(ColorSet {
        lift: every(0.01),
        gamma: Some(gamma.into()),
        gain: every(1.1),
        offset: every(0.01),
        saturation: Some(1.3),
        hue: Some(0.1),
        ..ColorSet::default()
    })
    .await;
    *rig.relay.broken.lock().unwrap() = false;
    rig.lose();
    rig.run(QUIET_MS + SETTLE_MS + 2_000).await;
    assert!(rig.tuned(), "{:?}", rig.color());
}

#[tokio::test]
async fn a_part_the_relay_could_not_read_stays_in_the_look() {
    let mut rig = Rig::new(ColorKeep::default()).await;
    rig.tune();
    rig.turn(|c| c.contrast.as_mut().unwrap().adjust = 1.22);
    rig.run(2_000).await;
    rig.lose();
    rig.turn(|c| c.contrast = None);
    rig.run(1_000).await;
    let rest = Contrast {
        adjust: 1.0,
        pivot: 0.5,
    };
    rig.turn(|c| c.contrast = Some(rest));
    rig.run(QUIET_MS + SETTLE_MS + 5_000).await;
    assert!(rig.tuned(), "{:?}", rig.color());
    assert_eq!(rig.color().contrast.unwrap().adjust, 1.22);
}

#[tokio::test]
async fn a_reading_that_broke_off_after_the_start_is_not_the_look() {
    let mut rig = Rig::new(ColorKeep::default()).await;
    rig.tune();
    rig.run(2_000).await;
    // The first wheels are read anew, the rest is what the relay had before.
    rig.turn(|c| c.gamma.as_mut().unwrap().luma = 0.0);
    rig.run(9_000).await;
    assert_eq!(rig.relay.written(), 0);
    rig.lose();
    rig.run(QUIET_MS + SETTLE_MS + 2_000).await;
    assert!(rig.tuned(), "{:?}", rig.color());
}

#[tokio::test]
async fn one_wheel_put_to_rest_outside_the_panel_is_the_look_after_a_while() {
    let keep = ColorKeep::default();
    let mut rig = Rig::new(keep.clone()).await;
    rig.tune();
    rig.run(2_000).await;
    rig.turn(|c| c.gamma.as_mut().unwrap().luma = 0.0);
    rig.run(QUIET_MS + 5_000).await;
    assert_eq!(rig.relay.written(), 0);
    let kept = keep.kept("cam1").unwrap().color;
    assert_eq!(kept.gamma.unwrap().luma, Some(0.0));
}

#[tokio::test]
async fn a_failed_look_with_parts_at_rest_does_not_mix_with_the_kept_one() {
    let mut rig = Rig::new(ColorKeep::default()).await;
    rig.tune();
    rig.run(2_000).await;
    *rig.relay.broken.lock().unwrap() = true;
    rig.press(ColorSet {
        saturation: Some(1.1),
        ..ColorSet::neutral()
    })
    .await;
    *rig.relay.broken.lock().unwrap() = false;
    rig.lose();
    rig.run(QUIET_MS + SETTLE_MS + 2_000).await;
    assert!(rig.tuned(), "{:?}", rig.color());
}

#[tokio::test]
async fn a_reset_counts_for_a_part_the_relay_could_not_read_too() {
    let mut rig = Rig::new(ColorKeep::default()).await;
    rig.tune();
    rig.turn(|c| c.contrast.as_mut().unwrap().adjust = 1.22);
    rig.run(2_000).await;
    rig.turn(|c| c.contrast = None);
    rig.press(ColorSet::neutral()).await;
    rig.turn(|c| c.contrast = None);
    rig.run(QUIET_MS + 3_000).await;
    let rest = Contrast {
        adjust: 1.0,
        pivot: 0.5,
    };
    rig.turn(|c| c.contrast = Some(rest));
    rig.run(QUIET_MS + SETTLE_MS + 5_000).await;
    assert_eq!(rig.relay.written(), 1);
    assert_eq!(rig.color().contrast.unwrap().adjust, 1.0);
}

#[tokio::test]
async fn a_failed_look_does_not_mix_in_for_an_unread_part_either() {
    let mut rig = Rig::new(ColorKeep::default()).await;
    rig.tune();
    rig.turn(|c| c.contrast.as_mut().unwrap().adjust = 1.22);
    rig.run(2_000).await;
    *rig.relay.broken.lock().unwrap() = true;
    rig.press(ColorSet {
        saturation: Some(1.1),
        ..ColorSet::neutral()
    })
    .await;
    *rig.relay.broken.lock().unwrap() = false;
    rig.lose();
    rig.turn(|c| c.contrast = None);
    rig.run(QUIET_MS + 1_000).await;
    let rest = Contrast {
        adjust: 1.0,
        pivot: 0.5,
    };
    rig.turn(|c| c.contrast = Some(rest));
    rig.run(QUIET_MS + SETTLE_MS + 5_000).await;
    assert!(rig.tuned(), "{:?}", rig.color());
    assert_eq!(rig.color().contrast.unwrap().adjust, 1.22);
}
