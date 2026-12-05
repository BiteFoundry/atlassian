#![cfg_attr(not(test), deny(clippy::unwrap_used))]

use std::{ffi::OsStr, path::Path};

use atlassian_cli::config::Persona;

const ATLASSIAN_FLAGS_WITH_VALUE: &[&str] = &["--site", "--theme"];

fn needs_multi_thread_runtime<I, S>(args: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    bitefoundry_runtime::cli::needs_multi_thread_runtime(
        args,
        ATLASSIAN_FLAGS_WITH_VALUE,
        bitefoundry_runtime::cli::DEFAULT_MULTI_THREAD_CMDS,
    )
}

fn detected_bin_name() -> &'static str {
    match Persona::detect() {
        Persona::Jira => "atlassian",
        Persona::Confluence => {
            let launcher = std::env::var("ATLASSIAN_COMMAND_NAME").ok();
            let invoked_as_conf = std::env::args_os().next().is_some_and(|arg| {
                Path::new(&arg)
                    .file_stem()
                    .is_some_and(|stem| stem.eq_ignore_ascii_case("conf"))
            });
            if launcher.as_deref() == Some("conf") || (launcher.is_none() && invoked_as_conf) {
                "conf"
            } else {
                "confluence"
            }
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(version) = bitefoundry_runtime::cli::try_fast_help_or_version(
        &args,
        detected_bin_name(),
        env!("CARGO_PKG_VERSION"),
    ) {
        println!("{version}");
        return;
    }

    let multi_thread = needs_multi_thread_runtime(std::env::args_os());
    if let Err(err) =
        bitefoundry_runtime::cli::run_with_adaptive_runtime(multi_thread, move || async move {
            let _ = rustls::crypto::ring::default_provider().install_default();
            if multi_thread {
                tokio::task::spawn_blocking(atlassian_cli::updater::cleanup_stale_old_binary);
            } else {
                atlassian_cli::updater::cleanup_stale_old_binary();
            }

            if let Err(err) = atlassian_cli::cli::run().await {
                atlassian_cli::cli::report_error(&err);
                std::process::exit(1);
            }
            Ok(())
        })
    {
        atlassian_cli::cli::report_error(&err);
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::needs_multi_thread_runtime;

    #[test]
    fn detects_multi_thread_commands_only_for_tui_serve_mcp_and_daemon_run() {
        assert!(needs_multi_thread_runtime(["atlassian"]));
        assert!(needs_multi_thread_runtime([
            "atlassian",
            "--site",
            "prod",
            "--theme",
            "dracula"
        ]));
        assert!(needs_multi_thread_runtime(["atlassian", "--no-nerd-fonts"]));
        assert!(needs_multi_thread_runtime([
            "atlassian",
            "--site=prod",
            "tui"
        ]));
        assert!(needs_multi_thread_runtime(["atlassian", "serve"]));
        assert!(needs_multi_thread_runtime(["atlassian", "api"]));
        assert!(!needs_multi_thread_runtime(["atlassian", "mcp"]));
        assert!(!needs_multi_thread_runtime(["atlassian", "mcp-server"]));
        assert!(needs_multi_thread_runtime(["atlassian", "daemon", "run"]));

        for sub in ["status", "stop", "start", "restart"] {
            assert!(
                !needs_multi_thread_runtime(["atlassian", "daemon", sub]),
                "daemon {sub}"
            );
        }

        for cmd in [
            "issues",
            "projects",
            "boards",
            "view",
            "search",
            "sync",
            "whoami",
            "doctor",
            "--help",
            "-h",
            "--version",
            "-V",
        ] {
            assert!(!needs_multi_thread_runtime(["atlassian", cmd]), "{cmd}");
        }
        assert!(!needs_multi_thread_runtime([
            "atlassian",
            "--site",
            "prod",
            "issues"
        ]));
    }
}
