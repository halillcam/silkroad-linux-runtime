use anyhow::Result;

fn main() -> Result<()> {
    sro_core::logging::init_logging("info");
    if let Some(output) = sro_router::run(std::env::args_os().skip(1))? {
        println!("{output}");
    }
    Ok(())
}
