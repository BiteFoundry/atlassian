//! Shell detection, alias name validation, and per-shell init script rendering.

use std::env;

use anyhow::{bail, Result};

use super::{ShellKind, BLOCK_END, BLOCK_START};

const RESERVED_NAMES: &[&str] = &[
    "atlassian",
    "confluence",
    "conf",
    "if",
    "then",
    "else",
    "elif",
    "fi",
    "for",
    "in",
    "do",
    "done",
    "while",
    "until",
    "case",
    "esac",
    "function",
    "return",
    "exit",
    "end",
    "begin",
    "switch",
    "param",
    "break",
    "continue",
    "cd",
    "ls",
    "pwd",
    "echo",
    "export",
    "set",
    "unset",
    "alias",
    "unalias",
    "source",
    "eval",
    "exec",
    "test",
    "true",
    "false",
];

pub fn detect_shell() -> Result<ShellKind> {
    detect_shell_from(env::var("SHELL").ok().as_deref())
}

pub(super) fn detect_shell_from(shell_env: Option<&str>) -> Result<ShellKind> {
    if let Some(raw) = shell_env.map(str::trim).filter(|s| !s.is_empty()) {
        let base = raw.split(['/', '\\']).next_back().unwrap_or(raw);
        let stripped = base.strip_prefix('-').unwrap_or(base).to_ascii_lowercase();
        let name = stripped.strip_suffix(".exe").unwrap_or(&stripped);
        return match name {
            "tcsh" => Ok(ShellKind::Tcsh),
            "csh" => Ok(ShellKind::Csh),
            "zsh" => Ok(ShellKind::Zsh),
            "fish" => Ok(ShellKind::Fish),
            "bash" => Ok(ShellKind::Bash),
            "sh" | "dash" | "ash" | "ksh" | "mksh" => Ok(ShellKind::Sh),
            "pwsh" | "powershell" => Ok(ShellKind::Powershell),
            _ => bail!(
                "Unsupported shell '{raw}' detected from $SHELL. Pass --shell <powershell|zsh|bash|fish|tcsh|csh|sh> and/or --profile <path>."
            ),
        };
    }
    if cfg!(windows) {
        return Ok(ShellKind::Powershell);
    }
    if cfg!(target_os = "macos") {
        return Ok(ShellKind::Zsh);
    }
    Ok(ShellKind::Bash)
}

pub fn validate_alias_name(name: &str, role: &str) -> Result<String> {
    let trimmed = name.trim();
    let mut chars = trimmed.chars();
    let Some(first) = chars.next() else {
        bail!("Alias name for {role} cannot be empty.");
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        bail!("Invalid alias name '{trimmed}' for {role}: must start with an ASCII letter or '_'.");
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        bail!(
            "Invalid alias name '{trimmed}' for {role}: only ASCII letters, digits, '_', and '-' are allowed."
        );
    }
    if RESERVED_NAMES
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(trimmed))
    {
        bail!("Alias name '{trimmed}' for {role} is reserved. Choose a different alias name.");
    }
    Ok(trimmed.to_string())
}

pub fn validate_alias_name_for_shell(name: &str, role: &str, shell: ShellKind) -> Result<String> {
    let validated = validate_alias_name(name, role)?;
    if shell == ShellKind::Sh && validated.contains('-') {
        bail!(
            "Invalid alias name '{validated}' for {role}: POSIX sh does not allow '-' in function names."
        );
    }
    Ok(validated)
}

pub fn validate_alias_pair(jira: &str, conf: &str) -> Result<(String, String)> {
    let j = validate_alias_name(jira, "Jira")?;
    let c = validate_alias_name(conf, "Confluence")?;
    if j.eq_ignore_ascii_case(&c) {
        bail!("Jira alias ('{j}') and Confluence alias ('{c}') must be different.");
    }
    Ok((j, c))
}

pub fn validate_alias_pair_for_shell(
    jira: &str,
    conf: &str,
    shell: ShellKind,
) -> Result<(String, String)> {
    let j = validate_alias_name_for_shell(jira, "Jira", shell)?;
    let c = validate_alias_name_for_shell(conf, "Confluence", shell)?;
    if j.eq_ignore_ascii_case(&c) {
        bail!("Jira alias ('{j}') and Confluence alias ('{c}') must be different.");
    }
    Ok((j, c))
}

pub fn render_init_script(shell: ShellKind, jira: &str, conf: &str, force: bool) -> String {
    match shell {
        ShellKind::Powershell => {
            if force {
                format!(
                    "Remove-Item -Path Alias:{jira} -ErrorAction SilentlyContinue\nfunction global:{jira} {{ atlassian @args }}\nRemove-Item -Path Alias:{conf} -ErrorAction SilentlyContinue\nfunction global:{conf} {{ conf @args }}\n"
                )
            } else {
                format!(
                    "if (-not (Get-Command '{jira}' -CommandType Alias,Function,Application,Cmdlet,ExternalScript -ErrorAction SilentlyContinue)) {{\n    function global:{jira} {{ atlassian @args }}\n}}\nif (-not (Get-Command '{conf}' -CommandType Alias,Function,Application,Cmdlet,ExternalScript -ErrorAction SilentlyContinue)) {{\n    function global:{conf} {{ conf @args }}\n}}\n"
                )
            }
        }
        ShellKind::Zsh | ShellKind::Bash | ShellKind::Sh => {
            if force {
                format!(
                    "unalias {jira} 2>/dev/null || true\n{jira}() {{ atlassian \"$@\"; }}\nunalias {conf} 2>/dev/null || true\n{conf}() {{ conf \"$@\"; }}\n"
                )
            } else {
                format!(
                    "if ! command -v {jira} >/dev/null 2>&1; then\n  {jira}() {{ atlassian \"$@\"; }}\nfi\nif ! command -v {conf} >/dev/null 2>&1; then\n  {conf}() {{ conf \"$@\"; }}\nfi\n"
                )
            }
        }
        ShellKind::Fish => {
            if force {
                format!(
                    "function {jira} --wraps atlassian --description 'BiteFoundry Atlassian Jira'\n    atlassian $argv\nend\nfunction {conf} --wraps conf --description 'BiteFoundry Atlassian Confluence'\n    conf $argv\nend\n"
                )
            } else {
                format!(
                    "if not type -q {jira}\n    function {jira} --wraps atlassian --description 'BiteFoundry Atlassian Jira'\n        atlassian $argv\n    end\nend\nif not type -q {conf}\n    function {conf} --wraps conf --description 'BiteFoundry Atlassian Confluence'\n        conf $argv\n    end\nend\n"
                )
            }
        }
        ShellKind::Tcsh | ShellKind::Csh => {
            if force {
                format!(
                    "unalias {jira} >& /dev/null\nalias {jira} 'atlassian \\!*'\nunalias {conf} >& /dev/null\nalias {conf} 'conf \\!*'\n"
                )
            } else {
                format!(
                    "which {jira} >& /dev/null\nif ( $status != 0 ) alias {jira} 'atlassian \\!*'\nwhich {conf} >& /dev/null\nif ( $status != 0 ) alias {conf} 'conf \\!*'\n"
                )
            }
        }
    }
}

pub fn render_managed_block(shell: ShellKind, jira: &str, conf: &str, force: bool) -> String {
    let body = render_init_script(shell, jira, conf, force);
    format!("{BLOCK_START}\n{body}{BLOCK_END}")
}
