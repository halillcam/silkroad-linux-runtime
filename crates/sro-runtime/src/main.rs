use anyhow::Result;

fn main() -> Result<()> {
    sro_core::logging::init_logging("info");
    let output = sro_runtime::run(std::env::args_os().skip(1))?;
    println!("{output}");
    Ok(())
}
