use anyhow::Result;

fn main() -> Result<()> {
    sro_core::logging::init_logging("info");
    let output = sro_splash::run(std::env::args().skip(1))?;
    if output.starts_with("sro-splash ") && !output.contains("finished:") {
        println!("{output}");
    }
    Ok(())
}
