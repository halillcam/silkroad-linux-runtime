use anyhow::Result;

fn main() -> Result<()> {
    sro_core::logging::init_logging("info");
    let output = sro_splash::run(std::env::args().skip(1))?;
    println!("{output}");
    Ok(())
}
