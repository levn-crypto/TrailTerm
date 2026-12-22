#![forbid(unsafe_code)]

mod jms_client;
mod profiles;
mod server;
mod vault;
mod ws;
mod zmodem;
mod zmodem_runner;

use server::AppConfig;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use tokio::net::TcpListener;

fn load_config() -> Result<AppConfig, String> {
    let plugin_id = std::env::var("TRAILTERM_PLUGIN_ID").unwrap_or_default();
    if plugin_id != "trailterm-jumpserver" {
        return Err("invalid TRAILTERM_PLUGIN_ID".to_string());
    }
    let token = std::env::var("TRAILTERM_PLUGIN_TOKEN").unwrap_or_default();
    if token.len() < 16 {
        return Err("missing TRAILTERM_PLUGIN_TOKEN".to_string());
    }
    let data_dir = PathBuf::from(
        std::env::var_os("TRAILTERM_DATA_DIR").ok_or("missing TRAILTERM_DATA_DIR")?,
    );
    if !data_dir.is_absolute() {
        return Err("TRAILTERM_DATA_DIR must be absolute".to_string());
    }
    let theme = if std::env::var("TRAILTERM_THEME")
        .unwrap_or_default()
        .eq_ignore_ascii_case("dark")
    {
        "dark".to_string()
    } else {
        "light".to_string()
    };
    let locale = if std::env::var("TRAILTERM_LOCALE")
        .unwrap_or_default()
        .to_ascii_lowercase()
        .starts_with("en")
    {
        "en".to_string()
    } else {
        "zh".to_string()
    };
    Ok(AppConfig {
        data_dir,
        plugin_token: token,
        theme,
        locale,
    })
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> ExitCode {
    let Ok(cfg) = load_config() else {
        return ExitCode::FAILURE;
    };
    let Ok(listener) = TcpListener::bind(("127.0.0.1", 0)).await else {
        return ExitCode::FAILURE;
    };
    let Ok(addr) = listener.local_addr() else {
        return ExitCode::FAILURE;
    };
    {
        let mut out = std::io::stdout().lock();
        if writeln!(out, r#"{{"ready":true,"protocol":1,"port":{}}}"#, addr.port()).is_err() {
            return ExitCode::FAILURE;
        }
        let _ = out.flush();
    }
    match server::serve(listener, cfg).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}
