use anyhow::Result;

fn main() -> Result<()> {
    sro_core::logging::init_logging("warn");
    let output = sro_injector::run(std::env::args().skip(1))?;
    println!("{output}");
    Ok(())
}
