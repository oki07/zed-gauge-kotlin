//! Generates the types and the runner service of Gauge's protocol, and the
//! messages of its older API (`api.proto`), from the files in `proto/`,
//! with a protobuf compiler written in Rust, so that building the helper
//! needs no `protoc`.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let files = protox::compile(["services.proto", "api.proto"], ["proto"])?;
    tonic_prost_build::configure()
        .build_server(true)
        .build_client(true)
        .generate_default_stubs(true)
        .compile_fds(files)?;
    println!("cargo:rerun-if-changed=proto");
    Ok(())
}
