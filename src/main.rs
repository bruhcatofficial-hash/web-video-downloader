#[tokio::main]
async fn main() {
    if let Err(e) = web_video_downloader::app::run_cli().await {
        eprintln!("[x] {e:#}");
        std::process::exit(1);
    }
}
