//! Generates the messages and services of the two protocols the agent speaks.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo::rerun-if-changed=proto");
    let files = ["mutfork/guest/agent.proto", "virtax/init/guest.proto"];
    tonic_prost_build::configure()
        // The clients take any channel, so the program needs none of its own.
        .build_transport(false)
        .compile_fds(protox::compile(files, ["proto"])?)?;
    Ok(())
}
