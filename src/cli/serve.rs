use anyhow::Result;
use clap::Args;
use fossilizer::config;
use std::error::Error;
use std::ffi::OsStr;
use std::net::SocketAddr;
use std::path::PathBuf;
use warp::Filter;

#[derive(Debug, Args)]
pub struct ServeArgs {
    /// Host at which to serve files
    #[arg(long, short = 'n', default_value = "127.0.0.1")]
    host: String,
    /// Port at which to serve files
    #[arg(long, short = 'p', default_value = "8881")]
    port: u16,
    /// Open a web browser after starting the server
    #[arg(long)]
    open: bool,
}

pub async fn command(args: &ServeArgs) -> Result<(), Box<dyn Error>> {
    let open_browser = args.open;

    let config = config::config()?;
    let media_path = config.media_path();
    let build_path = config.build_path;

    let addr = format!("{}:{}", args.host.clone(), args.port);
    let addr: SocketAddr = addr
        .parse()
        .map_err(|e| format!("invalid host/port {addr:?}: {e}"))?;

    let serving_url = format!("http://{}", addr);

    info!(
        "Serving {} (media from {}) at {}",
        build_path.display(),
        media_path.display(),
        serving_url
    );

    if open_browser {
        open(serving_url);
    }

    warp::serve(routes(build_path, media_path)).run(addr).await;
    Ok(())
}

/// Serve `/media/*` from the durable media store and everything else from the
/// generated site. Media lives in `data/media` (see `fossilizer::media`), not
/// under `build/`, so it is served via its own route rather than from disk
/// alongside the HTML. Consequence: `build/` is not a self-contained tree — an
/// external static server must map `/media` to the media store itself.
fn routes(
    build_path: PathBuf,
    media_path: PathBuf,
) -> impl Filter<Extract = impl warp::Reply, Error = warp::Rejection> + Clone {
    let media = warp::path("media").and(warp::fs::dir(media_path));
    media.or(warp::fs::dir(build_path))
}

fn open<P: AsRef<OsStr>>(path: P) {
    info!("Opening web browser");
    if let Err(e) = opener::open(path) {
        error!("Error opening web browser: {}", e);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("fossilizer-serve-test-{name}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn media_served_from_media_path_site_from_build() {
        let root = test_dir("routes");
        let build = root.join("build");
        let media = root.join("media");
        fs::create_dir_all(&build).unwrap();
        fs::create_dir_all(&media).unwrap();
        fs::write(build.join("index.html"), b"SITE").unwrap();
        fs::write(media.join("pic.txt"), b"MEDIA").unwrap();

        let filter = routes(build.clone(), media.clone());

        let media_resp = warp::test::request()
            .path("/media/pic.txt")
            .reply(&filter)
            .await;
        assert_eq!(media_resp.status(), 200);
        assert_eq!(media_resp.body(), &b"MEDIA"[..]);

        let site_resp = warp::test::request()
            .path("/index.html")
            .reply(&filter)
            .await;
        assert_eq!(site_resp.status(), 200);
        assert_eq!(site_resp.body(), &b"SITE"[..]);
    }
}
