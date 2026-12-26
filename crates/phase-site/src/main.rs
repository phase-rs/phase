use std::net::SocketAddr;

use phase_site::{config::Config, db, router, AppState};

#[tokio::main]
async fn main() {
    let bind = std::env::var("SITE_BIND").unwrap_or_else(|_| "127.0.0.1:8787".to_string());
    let db_path =
        std::env::var("SITE_DB").unwrap_or_else(|_| "data/site/phase-site.sqlite3".to_string());
    if let Some(parent) = std::path::Path::new(&db_path).parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let conn = match db::open_file(&db_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("phase-site: cannot open database {db_path}: {e}");
            std::process::exit(1);
        }
    };
    let state = AppState::new(conn, Config::from_env());
    let app = router(state);
    let addr: SocketAddr = bind.parse().unwrap_or_else(|_| {
        eprintln!("phase-site: invalid SITE_BIND {bind}");
        std::process::exit(1);
    });
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("phase-site: cannot bind {addr}: {e}");
            std::process::exit(1);
        }
    };
    eprintln!("phase-site listening on http://{addr} (db {db_path})");
    if let Err(e) = axum::serve(listener, app).await {
        eprintln!("phase-site: server error: {e}");
        std::process::exit(1);
    }
}
