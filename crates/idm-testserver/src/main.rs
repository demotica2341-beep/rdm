//! Standalone mock server for benchmarks and manual testing.
//!
//! ```text
//! idm-testserver [--port 8080] [--size 1G] [--throttle 5M] [--uneven 8M,8M,8M,512K] [--no-ranges]
//! ```
//! Serves the generated file at `/file` and prints its SHA-256.

use idm_testserver::{Behavior, RangeMode, TestServer};

fn parse_size(s: &str) -> u64 {
    let s = s.trim();
    let (num, mult) = match s.chars().last().map(|c| c.to_ascii_uppercase()) {
        Some('K') => (&s[..s.len() - 1], 1u64 << 10),
        Some('M') => (&s[..s.len() - 1], 1 << 20),
        Some('G') => (&s[..s.len() - 1], 1 << 30),
        _ => (s, 1),
    };
    (num.parse::<f64>().unwrap_or_else(|_| panic!("bad size `{s}`")) * mult as f64) as u64
}

#[tokio::main]
async fn main() {
    let mut b = Behavior::sized(100 << 20);
    let mut port = 8080u16;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut val = || args.next().unwrap_or_else(|| panic!("{a} needs a value"));
        match a.as_str() {
            "--port" => port = val().parse().expect("port"),
            "--size" => b.size = parse_size(&val()),
            "--throttle" => b.throttle = Some(parse_size(&val())),
            "--uneven" => b.uneven = val().split(',').map(parse_size).collect(),
            "--no-ranges" => b.ranges = RangeMode::None,
            "--help" | "-h" => {
                println!(
                    "idm-testserver [--port N] [--size 1G] [--throttle 5M] [--uneven 8M,512K] [--no-ranges]"
                );
                return;
            }
            other => panic!("unknown argument `{other}`"),
        }
    }
    let sha = b.sha256();
    let srv = TestServer::bind(([127, 0, 0, 1], port).into(), b).await;
    println!("serving {} sha256={sha}", srv.file_url());
    tokio::signal::ctrl_c().await.ok();
}
