//! shading#141: whether the venue is live, from the person's key and from the program that sends.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bkshading::grade::venue::{start, LiveNow, Venue, VenueConfig, AFTER, AN_EVENT, FORGOTTEN};
use bkshading::power::ServicePower;

const SECOND: Duration = Duration::from_secs(1);

#[test]
fn what_goes_out_is_live_whatever_the_key_says() {
    let now = Instant::now();
    let mut live = LiveNow::default();
    assert!(live.counts(now), "nobody has said anything yet");
    live.sends(Some(false), now);
    assert!(live.counts(now), "nor has the key");
    live.key(false, now);
    assert!(!live.counts(now));
    live.sends(Some(true), now);
    assert!(live.counts(now), "a forgotten LIVE ON");
    live.sends(Some(false), now);
    assert!(!live.counts(now));
}

#[test]
fn a_key_without_anything_going_out_counts_for_half_an_hour() {
    let begin = Instant::now();
    let mut live = LiveNow::default();
    live.key(true, begin);
    live.sends(Some(false), begin);
    assert!(live.counts(begin + FORGOTTEN - SECOND));
    assert!(!live.counts(begin + FORGOTTEN), "a forgotten LIVE OFF");
    // Pressed again, long after the last one went out.
    let next = begin + FORGOTTEN * 3;
    live.key(false, next);
    live.key(true, next);
    assert!(live.counts(next + FORGOTTEN - SECOND));
    // It goes out for hours, and then no more.
    live.sends(Some(true), next + SECOND);
    let end = next + FORGOTTEN * 5;
    assert!(live.counts(end));
    live.sends(Some(false), end);
    assert!(live.counts(end + FORGOTTEN - SECOND), "a broken stream");
    assert!(!live.counts(end + FORGOTTEN));
}

#[test]
fn without_an_answer_of_the_sender_the_key_counts_and_one_lost_answer_starts_no_new_half_hour() {
    let begin = Instant::now();
    let mut live = LiveNow::default();
    live.key(true, begin);
    assert!(live.counts(begin + FORGOTTEN * 9), "nobody else is asked");
    live.sends(Some(false), begin);
    let late = begin + FORGOTTEN - SECOND;
    live.sends(None, late);
    assert!(live.counts(late + FORGOTTEN), "not known");
    live.sends(Some(false), late + FORGOTTEN);
    assert!(!live.counts(late + FORGOTTEN));
    live.forget();
    assert!(live.counts(late + FORGOTTEN), "as before the first answer");
}

/// shading#136: on 31.12.2026 the white of the camera in program went 500 K in six seconds right after the end.
#[test]
fn the_colours_stay_locked_for_ten_minutes_after_an_event_but_not_after_a_key_pressed_by_mistake() {
    let begin = Instant::now();
    let mut live = LiveNow::default();
    live.key(false, begin);
    assert!(!live.locks(begin), "before it");
    live.key(true, begin);
    assert!(live.locks(begin));
    live.key(false, begin + SECOND * 5);
    assert!(!live.locks(begin + SECOND * 5), "a mistake");

    let on = begin + AFTER;
    live.key(true, on);
    assert!(live.locks(on));
    let end = on + AN_EVENT;
    assert!(live.locks(end));
    live.key(false, end);
    assert!(live.locks(end));
    assert!(live.locks(end + AFTER - SECOND));
    assert!(!live.counts(end + SECOND), "it is over all the same");
    // Neither does a mistake in these minutes end it.
    live.key(true, end + SECOND * 90);
    assert!(live.locks(end + SECOND * 90));
    live.key(false, end + SECOND * 95);
    assert!(live.locks(end + SECOND * 95));
    assert!(live.locks(end + AFTER - SECOND));
    assert!(!live.locks(end + AFTER));
    assert!(!live.locks(end + AFTER * 2));
}

#[test]
fn a_first_answer_that_comes_late_is_no_end_of_an_event() {
    let begin = Instant::now();
    let mut live = LiveNow::default();
    assert!(live.locks(begin));
    live.key(false, begin + AN_EVENT * 2);
    assert!(!live.locks(begin + AN_EVENT * 2));
}

/// Answers what `says` holds.
async fn serve(says: Arc<Mutex<&'static str>>) -> String {
    let answer = move || async move { *says.lock().unwrap() };
    let app = axum::Router::new().route("/", axum::routing::get(answer));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    url
}

async fn until(venue: &Venue, live: bool) {
    for _ in 0..500 {
        if venue.is_live() == live {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never live = {live}");
}

#[tokio::test]
async fn the_service_asks_both() {
    let key = Arc::new(Mutex::new("0"));
    let status = Arc::new(Mutex::new(r#"{"app":"restreamer","event_live":false}"#));
    let (live_url, stream_url) = (serve(key.clone()).await, serve(status.clone()).await);
    let config = format!("live_url = \"{live_url}\"\nstream_url = \" {stream_url} \"");
    let config: VenueConfig = toml::from_str(&config).unwrap();
    let venue = Venue::default();
    let power = Arc::new(ServicePower::default());
    start(&config, &venue, &power, Duration::from_millis(10));
    until(&venue, false).await;
    *status.lock().unwrap() = r#"{"app":"restreamer","event_live":true}"#;
    until(&venue, true).await;
    // An answer without the field says nothing, so the key counts.
    *status.lock().unwrap() = r#"{"app":"restreamer"}"#;
    until(&venue, false).await;
    *key.lock().unwrap() = "1";
    until(&venue, true).await;
}
