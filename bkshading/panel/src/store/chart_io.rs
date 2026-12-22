//! The browser side of the colour chart (shading#86; the rules are `behave::chart`): one camera's
//! report, the reading and the presses.

use bkshading_proto::chart::{ChartRead, ChartReport};
use bkshading_proto::grade::GradePress;

use super::grade_io::{body, call, Failure};

fn camera_url(id: &str, tail: &str) -> String {
    format!(
        "/api/cameras/{}/chart{tail}",
        js_sys::encode_uri_component(id)
    )
}

/// The picture of the reading that ended at `taken_ms`.
pub fn picture_url(id: &str, taken_ms: u64) -> String {
    camera_url(id, &format!(".jpg?t={taken_ms}"))
}

pub async fn report(id: &str) -> Result<ChartReport, Failure> {
    call("GET", &camera_url(id, ""), None).await
}

pub async fn read(id: &str, corners: Option<[[f64; 2]; 4]>) -> Result<ChartReport, Failure> {
    let ask = ChartRead { corners };
    call("POST", &camera_url(id, "/read"), body(&ask)).await
}

/// A press of `apply`, `undo`, `reference` or `forget`.
pub async fn press(id: &str, what: &str, press: GradePress) -> Result<ChartReport, Failure> {
    call("POST", &camera_url(id, &format!("/{what}")), body(&press)).await
}
