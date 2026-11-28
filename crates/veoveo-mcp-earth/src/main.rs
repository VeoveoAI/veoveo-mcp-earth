#[tokio::main]
async fn main() -> anyhow::Result<()> {
    veoveo_mcp_earth::server::run().await
}
