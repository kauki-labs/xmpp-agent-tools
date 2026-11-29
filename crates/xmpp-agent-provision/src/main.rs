//! `xmpp-agent-provision`: see [`xmpp_agent_provision::cli`].

use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use clap::Parser;
use xmpp_agent_provision::cli::{Cli, admin_password, exit_code, load_org, precheck, run};
use xmpp_agent_provision::{OsSecrets, Provisioner, Site, XmppAdmin, org_members};

fn fail(text: impl std::fmt::Display) -> ExitCode {
    eprintln!("error: {text}");
    ExitCode::from(1)
}

fn main() -> ExitCode {
    let cli = Cli::parse(); // a usage error exits with 2
    let site = match Site::new(&cli.domain) {
        Ok(site) => site,
        Err(e) => return fail(e),
    };
    if let Err(e) = precheck(&cli.command, &site) {
        eprintln!("error: {e}");
        return ExitCode::from(2);
    }
    let org = if cli.command.needs_org() {
        let path = cli.org_groups.clone().unwrap_or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(|dir| dir.join("org-groups.json")))
                .unwrap_or_else(|| "org-groups.json".into())
        });
        match std::fs::read_to_string(&path)
            .map_err(|e| {
                format!(
                    "cannot read the org groups file {}: {}",
                    path.display(),
                    e.kind()
                )
            })
            .and_then(|text| load_org(&text, &cli.domain))
        {
            Ok(org) => org,
            Err(e) => return fail(e),
        }
    } else {
        match org_members(&[], &cli.domain) {
            Ok(org) => org,
            Err(e) => return fail(e),
        }
    };
    let password = match admin_password(
        |k: &str| std::env::var(k).ok(),
        |p: &std::path::Path| std::fs::read_to_string(p),
    ) {
        Ok(password) => password,
        Err(e) => return fail(e),
    };
    let admin = XmppAdmin::new(
        &cli.domain,
        "provisioner",
        password,
        Some((cli.domain.clone(), cli.port)),
    );
    let prov = Provisioner::new(admin, OsSecrets, site);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => return fail(e),
    };
    match runtime.block_on(run(&cli.command, &prov, &org, now, &cli.domain, cli.port)) {
        Ok(line) => {
            if let Some(line) = line {
                println!("{line}");
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(exit_code(&cli.command, &e))
        }
    }
}
