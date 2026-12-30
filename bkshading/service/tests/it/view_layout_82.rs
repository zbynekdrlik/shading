//! The layout of the shading picture through the service (shading#82): vswitcher at one end
//! ([`Fake`]), the page `/view` at the other.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bkshading::power::ServicePower;
use bkshading::view::{self, switcher, VswitcherConfig};
use bkshading_proto::rig::PowerState;
use bkshading_proto::view::{
    Away, FalseColor, ViewAnswer, ViewCommand, ViewNews, ViewRequest, ViewState,
};
use futures::StreamExt;
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::Message as Frame;

use crate::fake_vswitcher::{Fake, Mode};

const LIMIT: Duration = Duration::from_secs(20);

/// The view's part of the service.
async fn service(vswitcher: &str, power: Arc<ServicePower>) -> SocketAddr {
    let config = VswitcherConfig {
        address: vswitcher.into(),
        picture_socket: "/nowhere/picture.sock".into(),
        big_picture_socket: "/nowhere/big.sock".into(),
        previews_socket: "/nowhere/previews.sock".into(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = view::start(&config, power, Default::default(), Duration::from_secs(1));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    address
}

async fn until(what: &str, done: impl Fn() -> bool) {
    let end = Instant::now() + LIMIT;
    while !done() {
        assert!(Instant::now() < end, "{what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// An open page.
struct Page(
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
);

impl Page {
    async fn open(service: SocketAddr) -> Self {
        Self::open_at(service, switcher::LAYOUT_WS_URL).await
    }

    async fn open_at(service: SocketAddr, path: &str) -> Self {
        let url = format!("ws://{service}{path}");
        Self(tokio_tungstenite::connect_async(url).await.unwrap().0)
    }

    async fn next(&mut self) -> ViewNews {
        let frame = tokio::time::timeout(LIMIT, self.0.next()).await;
        match frame.expect("in time").expect("open").unwrap() {
            Frame::Text(text) => serde_json::from_str(&text).unwrap(),
            other => panic!("{other:?}"),
        }
    }

    /// The first state that is as wanted.
    async fn state(&mut self, wanted: impl Fn(&ViewState) -> bool) -> ViewState {
        loop {
            if let ViewNews::State(state) = self.next().await {
                if wanted(&state) {
                    return state;
                }
            }
        }
    }

    async fn away(&mut self, wanted: Away) {
        while self.next().await != (ViewNews::Away { why: wanted }) {}
    }
}

/// Sends a command as a page does that shows the layout of now.
async fn send(fake: &Fake, service: SocketAddr, command: &ViewCommand) -> ViewAnswer {
    let area = &fake.layout()["areas"][command.area()];
    let side = |name: &str| area[name].as_u64().unwrap_or(1) as u32;
    let split = (side("cols"), side("rows"));
    send_as_seen(service, command, split).await
}

async fn send_as_seen(service: SocketAddr, command: &ViewCommand, split: (u32, u32)) -> ViewAnswer {
    send_to(switcher::COMMAND_URL, service, command, split).await
}

async fn send_to(
    path: &str,
    service: SocketAddr,
    command: &ViewCommand,
    split: (u32, u32),
) -> ViewAnswer {
    let request = ViewRequest {
        split,
        command: command.clone(),
    };
    let url = format!("http://{service}{path}");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let answer = client.post(url).json(&request).send().await.unwrap();
    assert_eq!(answer.status(), 200);
    answer.json().await.unwrap()
}

fn divide(area: usize, side: u32) -> ViewCommand {
    ViewCommand::Divide {
        area,
        cols: side,
        rows: side,
    }
}

fn show(area: usize, field: usize, source: &str) -> ViewCommand {
    ViewCommand::Field {
        area,
        field,
        source: source.into(),
    }
}

fn false_color(area: usize, field: usize, false_color: FalseColor) -> ViewCommand {
    ViewCommand::FalseColor {
        area,
        field,
        false_color,
    }
}

fn split(state: &ViewState, area: usize) -> (u32, u32) {
    let area = &state.layout.areas[area];
    (area.cols, area.rows)
}

#[tokio::test]
async fn the_three_commands_go_through_and_every_page_sees_them() {
    let (fake, address) = Fake::start().await;
    let service = service(&address, Default::default()).await;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert_eq!(fake.said(), Vec::<Value>::new(), "nobody watches");

    let mut one = Page::open(service).await;
    let first = one.state(|_| true).await;
    assert_eq!((split(&first, 2), split(&first, 3)), ((2, 2), (3, 3)));
    assert_eq!(first.grading, "cam3");
    assert_eq!(first.sources[5].name, "Cam 6");
    let hello = [json!({"type": "hello", "client": "shading"})];
    until("it says who it is", || fake.said() == hello).await;
    let mut two = Page::open(service).await;
    two.state(|_| true).await;

    assert_eq!(send(&fake, service, &divide(2, 1)).await, ViewAnswer::Done);
    assert_eq!(
        send(&fake, service, &show(2, 0, "grading")).await,
        ViewAnswer::Done
    );
    let arri = false_color(2, 0, FalseColor::Arri);
    assert_eq!(send(&fake, service, &arri).await, ViewAnswer::Done);
    for page in [&mut one, &mut two] {
        let state = page
            .state(|s| s.layout.areas[2].fields[0].false_color == FalseColor::Arri)
            .await;
        assert_eq!(split(&state, 2), (1, 1));
        assert_eq!(
            state.layout.areas[2].fields[0].source.as_deref(),
            Some("grading")
        );
    }
    assert_eq!(
        fake.said()[1..],
        [
            json!({"type": "command", "id": "1", "name": "divide",
                "args": {"view": "shading", "area": 2, "cols": 1, "rows": 1}}),
            json!({"type": "command", "id": "2", "name": "field",
                "args": {"view": "shading", "area": 2, "field": 0, "source": "grading"}}),
            json!({"type": "command", "id": "3", "name": "false-color",
                "args": {"view": "shading", "area": 2, "field": 0, "falseColor": "arri"}}),
        ]
    );

    // the Stream Deck
    fake.command("grading", json!({"source": "cam7"}));
    one.state(|s| s.grading == "cam7").await;
    two.state(|s| s.grading == "cam7").await;
    assert_eq!(fake.connected(), 1, "one connection for all pages");

    drop(one);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(fake.connected(), 1, "one still watches");
    drop(two);
    until("vswitcher is let go", || fake.connected() == 0).await;
    let late = send(&fake, service, &divide(2, 2)).await;
    assert_eq!(late, ViewAnswer::NotSent, "without a page nothing is sent");
}

/// shading#150: the large window has a view of its own, and neither window reaches the other's.
#[tokio::test]
async fn the_large_window_changes_only_its_own_view() {
    let (fake, address) = Fake::start().await;
    let service = service(&address, Default::default()).await;
    let mut big = Page::open_at(service, switcher::BIG_LAYOUT_WS_URL).await;
    let first = big.state(|_| true).await;
    assert_eq!(first.layout.areas.len(), 1);
    assert!(first.choices().contains(&"preview"));
    let multiview = fake.layout();
    let send = |command| async move {
        send_to(switcher::BIG_COMMAND_URL, service, &command, (1, 1)).await
    };
    let wrong = send(divide(0, 2)).await;
    assert!(matches!(wrong, ViewAnswer::NotAllowed { .. }), "{wrong:?}");
    assert_eq!(send(show(0, 0, "preview")).await, ViewAnswer::Done);
    big.state(|s| s.layout.areas[0].fields[0].source.as_deref() == Some("preview"))
        .await;
    assert_eq!(fake.said().last().unwrap()["args"]["view"], "shading-big");
    assert_eq!(fake.layout(), multiview);

    // Another view that is broken, or not there, is not this one's.
    let mut views = json!({"shading": {"nonsense": true}, "shading-big": fake.big_layout()});
    fake.change(json!({"views": views}), false);
    fake.command("grading", json!({"source": "cam7"}));
    big.state(|s| s.grading == "cam7").await;
    // A vswitcher before 1.13.0 has none.
    views.as_object_mut().unwrap().remove("shading-big");
    fake.change(json!({"views": views}), false);
    big.away(Away::NoView).await;
    drop(big);
    until("vswitcher is let go", || fake.connected() == 0).await;
}

#[tokio::test]
async fn nothing_but_what_the_editor_offers_gets_to_vswitcher() {
    let (fake, address) = Fake::start().await;
    let service = service(&address, Default::default()).await;
    let mut page = Page::open(service).await;
    page.state(|_| true).await;
    for wrong in [
        divide(0, 2),
        divide(2, 4),
        divide(2, 0),
        divide(4, 1),
        ViewCommand::Divide {
            area: 2,
            cols: 3,
            rows: 2,
        },
        show(1, 0, "cam1"),
        show(2, 4, "cam1"),
        show(2, 0, "cam9"),
        show(2, 0, "bible"),
        false_color(3, 9, FalseColor::Off),
        false_color(3, 0, FalseColor::Other("zebra".into())),
    ] {
        let answer = send(&fake, service, &wrong).await;
        assert!(matches!(answer, ViewAnswer::NotAllowed { .. }), "{wrong:?}");
    }

    // the page did not know yet that the area is divided another way: its field 3 is another one
    let stale = send_as_seen(service, &show(3, 3, "cam1"), (2, 2)).await;
    assert!(matches!(stale, ViewAnswer::NotAllowed { .. }), "{stale:?}");

    let url = format!("http://{service}{}", switcher::COMMAND_URL);
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for body in [
        json!({"split": [2, 2], "name": "take", "args": {"kind": "cut"}}),
        json!({"split": [2, 2], "name": "program", "args": {"source": "cam1"}}),
        json!({"split": [2, 2], "name": "false-color", "args": {"area": 2, "field": 0}}),
        json!({"split": [2, 2], "name": "divide", "args": {"area": -1, "cols": 1, "rows": 1}}),
    ] {
        let answer = client.post(&url).json(&body).send().await.unwrap();
        assert_eq!(answer.status(), 422, "{body}");
    }
    // what a page of another site can send without being asked first
    let text =
        json!({"split": [2, 2], "name": "divide", "args": {"area": 2, "cols": 1, "rows": 1}})
            .to_string();
    let answer = client.post(&url).body(text).send().await.unwrap();
    assert_eq!(answer.status(), 415);

    // another view cannot be named
    let other = json!({"split": [2, 2], "name": "divide", "args": {"view": "multiview", "area": 2, "cols": 1, "rows": 1}});
    client.post(&url).json(&other).send().await.unwrap();
    assert_eq!(fake.said().len(), 2, "{:?}", fake.said());
    assert_eq!(fake.said()[1]["args"]["view"], "shading");
    // the upper fields have their false colour
    let off = false_color(1, 0, FalseColor::Off);
    assert_eq!(send(&fake, service, &off).await, ViewAnswer::Done);
}

#[tokio::test]
async fn a_command_that_fails_says_how() {
    let (fake, address) = Fake::start().await;
    let service = service(&address, Default::default()).await;
    let mut page = Page::open(service).await;
    let before = page.state(|_| true).await;
    fake.mode(Mode::Refuses);
    let refused = ViewAnswer::Refused {
        detail: "not_possible: not now".into(),
    };
    assert_eq!(send(&fake, service, &divide(2, 1)).await, refused);

    fake.mode(Mode::NoResults);
    let answer = send(&fake, service, &divide(3, 1)).await;
    assert_eq!(answer, ViewAnswer::Unanswered);
    let state = page.state(|s| *s != before).await;
    assert_eq!((split(&state, 2), split(&state, 3)), ((2, 2), (1, 1)));

    fake.mode(Mode::Unavailable);
    let answer = send(&fake, service, &divide(3, 2)).await;
    assert_eq!(answer, ViewAnswer::Unanswered);
    // vswitcher has ended the connection
    page.away(Away::NoAnswer).await;
    fake.mode(Mode::Well);
    page.state(|_| true).await;
}

#[tokio::test]
async fn a_silent_vswitcher_is_left_after_three_seconds_and_found_again() {
    let (fake, address) = Fake::start().await;
    let service = service(&address, Default::default()).await;
    let mut page = Page::open(service).await;
    page.state(|_| true).await;
    // it hears the client's answers to its pings, and stays
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(
        (fake.connected(), fake.said().len()),
        (1, 1),
        "no second hello"
    );

    fake.mode(Mode::Silent);
    let start = Instant::now();
    page.away(Away::NoAnswer).await;
    let took = start.elapsed();
    let three = Duration::from_millis(1900)..Duration::from_millis(5000);
    assert!(three.contains(&took), "{took:?}");
    assert_eq!(
        send(&fake, service, &divide(2, 1)).await,
        ViewAnswer::NotSent
    );

    fake.command("grading", json!({"source": "cam1"}));
    fake.mode(Mode::Well);
    page.state(|s| s.grading == "cam1").await;
}

/// Its first word got lost or comes late; from then on it says every second that it lives.
#[tokio::test]
async fn a_connection_that_begins_without_the_layout_asks_for_it() {
    let (fake, address) = Fake::start().await;
    fake.mode(Mode::Silent);
    let service = service(&address, Default::default()).await;
    let mut page = Page::open(service).await;
    until("no hello", || !fake.said().is_empty()).await;
    fake.mode(Mode::Well);
    let state = tokio::time::timeout(Duration::from_secs(8), page.state(|_| true)).await;
    state.expect("the layout");
}

#[tokio::test]
async fn a_missed_change_is_made_up_for() {
    let (fake, address) = Fake::start().await;
    let service = service(&address, Default::default()).await;
    let mut page = Page::open(service).await;
    page.state(|_| true).await;
    fake.change(json!({"grading": {"source": "cam6"}}), true);
    fake.change(json!({"program": "cam1"}), false);
    page.state(|s| s.grading == "cam6").await;
    let asked = |fake: &Fake| fake.said().iter().filter(|m| m["type"] == "state").count();
    assert_eq!(asked(&fake), 1);
    // and the changes after it are taken as they come
    fake.command("grading", json!({"source": "cam2"}));
    page.state(|s| s.grading == "cam2").await;
    assert_eq!(asked(&fake), 1);
    // a last one, with nothing after it but the word that vswitcher lives
    fake.change(json!({"grading": {"source": "cam5"}}), true);
    page.state(|s| s.grading == "cam5").await;
    assert_eq!(asked(&fake), 2);
}

#[tokio::test]
async fn a_new_page_does_not_hear_why_the_last_connection_ended() {
    let service = service("http://127.0.0.1:9", Default::default()).await;
    let mut page = Page::open(service).await;
    page.away(Away::NoAnswer).await;
    // it leaves in the pause before the next attempt
    drop(page);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let mut page = Page::open(service).await;
    let first = loop {
        match page.next().await {
            ViewNews::Alive => {}
            news => break news,
        }
    };
    let starting = ViewNews::Away {
        why: Away::Starting,
    };
    assert_eq!(first, starting);
}

#[tokio::test]
async fn an_address_the_config_takes_is_reached() {
    let (_fake, address) = Fake::start().await;
    let address = format!("{}/", address.replace("http", "HTTP"));
    let text = format!("[vswitcher]\naddress = \"{address}\"\n");
    bkshading::config::ServiceConfig::from_toml_str(&text).unwrap();
    let service = service(&address, Default::default()).await;
    Page::open(service).await.state(|_| true).await;
}

#[tokio::test]
async fn a_newer_vswitcher_may_say_more_but_the_layout_has_to_hold_together() {
    let (fake, address) = Fake::start().await;
    let service = service(&address, Default::default()).await;
    let mut layout = fake.layout();
    layout["areas"][0]["fields"][0]["falseColor"] = "zebra".into();
    layout["areas"][0]["name"] = "new".into();
    let sources = json!([{"id": "x", "name": "X", "kind": "hologram", "signal": "wobbly"}]);
    fake.change(
        json!({"views": {"shading": layout}, "sources": sources}),
        false,
    );
    let mut page = Page::open(service).await;
    let state = page.state(|_| true).await;
    assert_eq!(
        state.layout.areas[0].fields[0].false_color,
        FalseColor::Other("zebra".into())
    );
    assert_eq!(state.choices(), ["program", "grading"]);

    let good = fake.layout();
    let mut bad = good.clone();
    bad["areas"][3]["cols"] = 7.into();
    fake.change(json!({"views": {"shading": bad}}), false);
    page.away(Away::Unreadable).await;
    fake.change(json!({"views": {"shading": good}}), false);
    page.state(|_| true).await;
    fake.change(json!({"views": {}}), false);
    page.away(Away::NoView).await;
}

#[tokio::test]
async fn a_service_that_is_off_lets_vswitcher_alone() {
    let (fake, address) = Fake::start().await;
    let dir = tempfile::tempdir().unwrap();
    let power = Arc::new(ServicePower::open(Some(dir.path().join("state.json"))));
    let service = service(&address, power.clone()).await;
    let mut page = Page::open(service).await;
    page.state(|_| true).await;
    power.change(PowerState::Off, |_| ()).unwrap();
    page.away(Away::ServiceOff).await;
    until("vswitcher is let go", || fake.connected() == 0).await;
    assert_eq!(
        send(&fake, service, &divide(2, 1)).await,
        ViewAnswer::NotSent
    );
    power.change(PowerState::On, |_| ()).unwrap();
    page.state(|_| true).await;
}

#[tokio::test]
async fn without_vswitcher_the_page_is_told_so() {
    let service = service("http://127.0.0.1:9", Default::default()).await;
    let mut page = Page::open(service).await;
    page.away(Away::NoAnswer).await;
    while page.next().await != ViewNews::Alive {}
}

#[test]
fn the_panel_learns_where_the_view_is() {
    use bkshading::config::ServiceConfig;
    let link = |text: &str| ServiceConfig::from_toml_str(text).unwrap().view_link();
    let vswitcher = "[vswitcher]\naddress = \"http://strih.lan:8780\"\n";
    let tls = "[tls]\nname = \"shading.example.org\"\ntoken_file = \"/x\"\n";
    assert_eq!(link(tls), None);
    assert_eq!(link(vswitcher).unwrap().secure_url, None);
    let url = |port: &str| link(&format!("{vswitcher}{tls}{port}")).unwrap().secure_url;
    assert_eq!(url("").unwrap(), "https://shading.example.org/view");
    assert_eq!(
        url("port = 8443").unwrap(),
        "https://shading.example.org:8443/view"
    );
}

#[tokio::test]
async fn a_field_can_have_an_own_lut_of_vswitcher_and_none_that_is_not_there() {
    let (fake, address) = Fake::start().await;
    let service = service(&address, Default::default()).await;
    let mut page = Page::open(service).await;
    page.state(|_| true).await;
    let url = format!("http://{service}{}", switcher::COMMAND_URL);
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let warm = json!({"split": [1, 1], "name": "false-color",
        "args": {"area": 1, "field": 0, "falseColor": "lut:warm"}});
    // The news of a change is on its way for a moment.
    let ends = |wanted: &'static str| {
        let (client, url, warm) = (&client, &url, &warm);
        async move {
            let mut outcome = Value::Null;
            for _ in 0..50 {
                let answer = client.post(url).json(warm).send().await.unwrap();
                outcome = answer.json::<Value>().await.unwrap()["outcome"].clone();
                if outcome == wanted {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert_eq!(outcome, wanted);
        }
    };
    // an older vswitcher has no list at all
    ends("not-allowed").await;
    let luts = json!({"luts": [{"id": "warm", "name": "Look 709", "points": 33}]});
    fake.command("luts", luts);
    ends("done").await;
    assert_eq!(
        fake.said().last().unwrap()["args"]["falseColor"],
        "lut:warm"
    );
    fake.command("luts", json!({"luts": []}));
    ends("not-allowed").await;
}
