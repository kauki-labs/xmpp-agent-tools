//! `xmpp-agent-rights`: the rights service. Settings come from the file named by `--config`; the admin password from the environment.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use tokio::net::TcpListener;
use xmpp_agent_provision::cli::{admin_password, read_secret_file};
use xmpp_agent_rights::app::prepare;
use xmpp_agent_rights::{Settings, serve};

/// The rights service: gated room operations over a provisioner.
#[derive(Debug, Parser)]
#[command(
    name = "xmpp-agent-rights",
    version,
    after_help = "Environment:\n  XMPP_ADMIN_PASSWORD        the password of the admin account\n  XMPP_ADMIN_PASSWORD_FILE   a file with that password instead; only its owner may read it; set one of the two\n\nThe settings file is TOML: listen, certificate, private_key, tokens, domain, control_room; optional xmpp_host, xmpp_port, admin_user, max_connections. The token file and the private key must be readable by their owner only. Nothing secret is in the settings file, in an error or in the log."
)]
struct Cli {
    /// The settings file.
    #[arg(long, value_name = "FILE")]
    config: PathBuf,
}

fn fail(text: impl std::fmt::Display) -> ExitCode {
    eprintln!("error: {text}");
    ExitCode::from(1)
}

fn main() -> ExitCode {
    let cli = Cli::parse(); // a usage error exits with 2
    let settings = match std::fs::read_to_string(&cli.config)
        .map_err(|e| format!("cannot read the settings file: {}", e.kind()))
        .and_then(|text| Settings::parse(&text).map_err(|e| e.to_string()))
    {
        Ok(settings) => settings,
        Err(e) => return fail(e),
    };
    let password = match admin_password(|k: &str| std::env::var(k).ok(), read_secret_file) {
        Ok(password) => password,
        Err(e) => return fail(e),
    };
    let prepared = match prepare(&settings, &password, read_secret_file, |p| std::fs::read(p)) {
        Ok(prepared) => prepared,
        Err(e) => return fail(e),
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => return fail(e),
    };
    runtime.block_on(async move {
        let listener = match TcpListener::bind(prepared.listen).await {
            Ok(listener) => listener,
            Err(e) => {
                return fail(format!(
                    "cannot listen on {}: {}",
                    prepared.listen,
                    e.kind()
                ));
            }
        };
        eprintln!("listening on {}", prepared.listen);
        let serving = serve(
            listener,
            prepared.acceptor,
            std::sync::Arc::new(prepared.service),
            prepared.limits,
        );
        tokio::select! {
            result = serving => match result {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => fail(format!("the listener failed: {}", e.kind())),
            },
            _ = tokio::signal::ctrl_c() => {
                eprintln!("stopping");
                ExitCode::SUCCESS
            }
        }
    })
}
