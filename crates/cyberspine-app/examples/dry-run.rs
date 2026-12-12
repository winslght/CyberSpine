//! cargo run --offline -p cyberspine-app --example dry-run
pub mod demo;

fn main() -> Result<(), &'static str> {
    let report = demo::run(demo::Decision::Approve)?;
    report
        .write_timeline(std::io::stdout().lock())
        .map_err(|_| "stdout")
}
