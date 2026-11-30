//! CLI handlers for `init` and `alias` (`install`, `uninstall`, `status`).

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use serde_json::json;

use super::{
    profile::{
        default_profile_paths, extract_managed_block, find_path_collision,
        prepare_profile_write_target, remove_managed_block, upsert_managed_block,
    },
    script::{
        detect_shell, render_init_script, render_managed_block, validate_alias_pair_for_shell,
    },
    AliasCommand, ShellKind,
};

pub fn cmd_init(shell: ShellKind, jira: &str, conf: &str, force: bool) -> Result<()> {
    let (j, c) = validate_alias_pair_for_shell(jira, conf, shell)?;
    print!("{}", render_init_script(shell, &j, &c, force));
    Ok(())
}

struct InstallArgs {
    shell: Option<ShellKind>,
    profile: Option<PathBuf>,
    jira: String,
    conf: String,
    force: bool,
    dry_run: bool,
    json_out: bool,
}

pub fn cmd_alias(action: AliasCommand) -> Result<()> {
    match action {
        AliasCommand::Install {
            shell,
            profile,
            jira,
            conf,
            force,
            dry_run,
            json,
        } => cmd_alias_install(InstallArgs {
            shell,
            profile,
            jira,
            conf,
            force,
            dry_run,
            json_out: json,
        }),
        AliasCommand::Uninstall {
            shell,
            profile,
            dry_run,
            json,
        } => cmd_alias_uninstall(shell, profile, dry_run, json),
        AliasCommand::Status {
            shell,
            profile,
            jira,
            conf,
            json,
        } => cmd_alias_status(shell, profile, jira, conf, json),
    }
}

fn cmd_alias_install(args: InstallArgs) -> Result<()> {
    let InstallArgs {
        shell,
        profile,
        jira,
        conf,
        force,
        dry_run,
        json_out,
    } = args;
    let shell = match shell {
        Some(s) => s,
        None => detect_shell()?,
    };
    let (j, c) = validate_alias_pair_for_shell(&jira, &conf, shell)?;
    let profile_paths = match profile {
        Some(p) => vec![p],
        None => default_profile_paths(shell)?,
    };

    let jira_collision = find_path_collision(&j);
    let conf_collision = find_path_collision(&c);
    let block = render_managed_block(shell, &j, &c, force);

    let mut any_changed = false;
    let mut results = Vec::with_capacity(profile_paths.len());
    for profile_path in &profile_paths {
        let existing = if profile_path.exists() {
            fs::read_to_string(profile_path).with_context(|| {
                format!("Failed to read shell profile {}", profile_path.display())
            })?
        } else {
            String::new()
        };

        let (updated, changed) = upsert_managed_block(&existing, &block);
        if changed {
            any_changed = true;
        }

        if !dry_run && changed {
            let write_target = prepare_profile_write_target(profile_path)?;
            fs::write(&write_target, updated).with_context(|| {
                format!("Failed to write shell profile {}", profile_path.display())
            })?;
        }
        results.push((profile_path.clone(), changed));
    }

    let primary_path = &profile_paths[0];
    let reload_hint = reload_instruction(shell, primary_path);
    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "action": "install",
                "shell": shell.as_str(),
                "profile": primary_path.display().to_string(),
                "profiles": results.iter().map(|(p, ch)| json!({
                    "path": p.display().to_string(),
                    "changed": ch,
                })).collect::<Vec<_>>(),
                "aliases": { "jira": j, "confluence": c },
                "force": force,
                "dry_run": dry_run,
                "changed": any_changed,
                "collisions": {
                    "jira": jira_collision.as_ref().map(|p| p.display().to_string()),
                    "confluence": conf_collision.as_ref().map(|p| p.display().to_string()),
                },
                "block": block,
                "reload_hint": reload_hint,
            }))?
        );
    } else {
        for (profile_path, changed) in &results {
            if dry_run {
                println!(
                    "[dry-run] Would {} aliases ({j} -> atlassian, {c} -> conf) in {} ({}).",
                    if *changed { "update" } else { "keep existing" },
                    profile_path.display(),
                    shell.as_str()
                );
            } else if *changed {
                println!(
                    "Installed aliases ({j} -> atlassian, {c} -> conf) in {}.",
                    profile_path.display()
                );
            } else {
                println!(
                    "Aliases ({j} -> atlassian, {c} -> conf) are already up to date in {}.",
                    profile_path.display()
                );
            }
        }
        if dry_run {
            println!("\n{block}");
        } else if any_changed {
            println!("Reload your shell or run: {reload_hint}");
        }

        if let Some(ref path) = jira_collision {
            eprintln!(
                "Warning: '{j}' already exists on PATH ({}). {}",
                path.display(),
                if force {
                    "Overriding because --force was passed."
                } else {
                    "The guarded alias will skip it; pick another name with --jira <NAME> or pass --force."
                }
            );
        }
        if let Some(ref path) = conf_collision {
            eprintln!(
                "Warning: '{c}' already exists on PATH ({}). {}",
                path.display(),
                if force {
                    "Overriding because --force was passed."
                } else {
                    "The guarded alias will skip it; pick another name with --conf <NAME> or pass --force."
                }
            );
        }
    }
    Ok(())
}

fn cmd_alias_uninstall(
    shell: Option<ShellKind>,
    profile: Option<PathBuf>,
    dry_run: bool,
    json_out: bool,
) -> Result<()> {
    let shell = match shell {
        Some(s) => s,
        None => detect_shell()?,
    };
    let profile_paths = match profile {
        Some(p) => vec![p],
        None => default_profile_paths(shell)?,
    };

    let mut any_removed = false;
    let mut any_existed = false;
    let mut results = Vec::with_capacity(profile_paths.len());
    for profile_path in &profile_paths {
        let (removed, existed) = if profile_path.exists() {
            let existing = fs::read_to_string(profile_path).with_context(|| {
                format!("Failed to read shell profile {}", profile_path.display())
            })?;
            let (updated, removed) = remove_managed_block(&existing);
            if removed && !dry_run {
                fs::write(profile_path, updated).with_context(|| {
                    format!("Failed to write shell profile {}", profile_path.display())
                })?;
            }
            (removed, true)
        } else {
            (false, false)
        };
        any_removed |= removed;
        any_existed |= existed;
        results.push((profile_path.clone(), existed, removed));
    }

    let primary_path = &profile_paths[0];
    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "action": "uninstall",
                "shell": shell.as_str(),
                "profile": primary_path.display().to_string(),
                "profiles": results.iter().map(|(p, ex, rem)| json!({
                    "path": p.display().to_string(),
                    "profile_exists": ex,
                    "removed": rem,
                })).collect::<Vec<_>>(),
                "profile_exists": any_existed,
                "dry_run": dry_run,
                "removed": any_removed,
            }))?
        );
    } else {
        for (profile_path, _, removed) in &results {
            if *removed {
                if dry_run {
                    println!(
                        "[dry-run] Would remove BiteFoundry alias block from {}.",
                        profile_path.display()
                    );
                } else {
                    println!(
                        "Removed BiteFoundry alias block from {}.",
                        profile_path.display()
                    );
                }
            } else {
                println!(
                    "No BiteFoundry alias block found in {}.",
                    profile_path.display()
                );
            }
        }
    }
    Ok(())
}

fn cmd_alias_status(
    shell: Option<ShellKind>,
    profile: Option<PathBuf>,
    jira: String,
    conf: String,
    json_out: bool,
) -> Result<()> {
    let shell = match shell {
        Some(s) => s,
        None => detect_shell()?,
    };
    let (j, c) = validate_alias_pair_for_shell(&jira, &conf, shell)?;
    let profile_paths = match profile {
        Some(p) => vec![p],
        None => default_profile_paths(shell)?,
    };

    let mut entries = Vec::with_capacity(profile_paths.len());
    for profile_path in &profile_paths {
        let exists = profile_path.exists();
        let block = if exists {
            let existing = fs::read_to_string(profile_path).with_context(|| {
                format!("Failed to read shell profile {}", profile_path.display())
            })?;
            extract_managed_block(&existing)
        } else {
            None
        };
        entries.push((profile_path.clone(), exists, block));
    }

    let primary = &entries[0];
    let installed = entries.iter().any(|(_, _, b)| b.is_some());
    let jira_collision = find_path_collision(&j);
    let conf_collision = find_path_collision(&c);

    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "shell": shell.as_str(),
                "profile": primary.0.display().to_string(),
                "profile_exists": primary.1,
                "installed": installed,
                "block": primary.2,
                "profiles": entries.iter().map(|(p, ex, b)| json!({
                    "path": p.display().to_string(),
                    "profile_exists": ex,
                    "installed": b.is_some(),
                })).collect::<Vec<_>>(),
                "checked_aliases": { "jira": j, "confluence": c },
                "collisions": {
                    "jira": jira_collision.as_ref().map(|p| p.display().to_string()),
                    "confluence": conf_collision.as_ref().map(|p| p.display().to_string()),
                },
            }))?
        );
    } else {
        println!("Shell:   {}", shell.as_str());
        for (profile_path, _, block) in &entries {
            println!(
                "Profile: {} ({})",
                profile_path.display(),
                if block.is_some() {
                    "installed"
                } else {
                    "not installed"
                }
            );
        }
        if let Some(ref path) = jira_collision {
            println!("PATH collision ({j}): {}", path.display());
        }
        if let Some(ref path) = conf_collision {
            println!("PATH collision ({c}): {}", path.display());
        }
        if let Some(b) = entries.iter().find_map(|(_, _, b)| b.as_ref()) {
            println!("\n{b}");
        }
    }
    Ok(())
}

pub(super) fn reload_instruction(shell: ShellKind, profile_path: &Path) -> String {
    match shell {
        ShellKind::Powershell | ShellKind::Sh => format!(". \"{}\"", profile_path.display()),
        ShellKind::Zsh | ShellKind::Bash | ShellKind::Fish | ShellKind::Tcsh | ShellKind::Csh => {
            format!("source \"{}\"", profile_path.display())
        }
    }
}
