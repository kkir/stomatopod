//! The `stomatopod` server binary.

fn main() -> anyhow::Result<()> {
    stomatopod_web::server::run()
}
