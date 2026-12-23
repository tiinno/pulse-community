#[tokio::main(flavor = "current_thread")]
async fn main() -> std::io::Result<()> {
    pulse_agent::run(|_| Ok(()), async |_, _, _| Ok(())).await
}
