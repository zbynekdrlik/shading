//! The tests' vswitcher as a program, for the E2E of the page `/view` (shading#82):
//! `fake_vswitcher <address>`. Beside the API it takes orders of the test at `/test/...`.

#[allow(dead_code)]
#[path = "../tests/it/fake_vswitcher.rs"]
mod fake_vswitcher;

#[tokio::main]
async fn main() {
    let address = std::env::args().nth(1).expect("an address to listen on");
    let listener = tokio::net::TcpListener::bind(address).await.unwrap();
    let fake = fake_vswitcher::Fake::default();
    axum::serve(listener, fake.router()).await.unwrap();
}
