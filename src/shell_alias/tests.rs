use std::{
    fs,
    path::{Path, PathBuf},
};

use super::{
    commands::reload_instruction,
    profile::{bash_profile_path, sh_profile_path, tcsh_profile_path},
    script::detect_shell_from,
    *,
};

#[test]
fn validates_alias_names_and_rejects_reserved_or_duplicate() {
    assert_eq!(
        validate_alias_pair("j", "cf").unwrap(),
        ("j".into(), "cf".into())
    );
    assert_eq!(
        validate_alias_pair("my_jira", "my-conf").unwrap(),
        ("my_jira".into(), "my-conf".into())
    );
    assert!(validate_alias_pair("j", "j").is_err());
    assert!(validate_alias_pair("1bad", "cf").is_err());
    assert!(validate_alias_pair("j;rm", "cf").is_err());
    assert!(validate_alias_pair("atlassian", "cf").is_err());
    assert!(validate_alias_pair("j", "conf").is_err());
    assert!(validate_alias_pair("if", "cf").is_err());
}

#[test]
fn renders_scripts_for_all_shells() {
    let ps = render_init_script(ShellKind::Powershell, "j", "cf", false);
    assert!(ps.contains("function global:j { atlassian @args }"));
    assert!(ps.contains("function global:cf { conf @args }"));
    assert!(ps.contains("Get-Command 'j'"));

    let ps_force = render_init_script(ShellKind::Powershell, "j", "cf", true);
    assert!(!ps_force.contains("Get-Command"));
    assert!(ps_force.contains("function global:j { atlassian @args }"));

    let zsh = render_init_script(ShellKind::Zsh, "j", "cf", false);
    assert!(zsh.contains("j() { atlassian \"$@\"; }"));
    assert!(zsh.contains("cf() { conf \"$@\"; }"));
    assert!(zsh.contains("command -v j"));

    let fish = render_init_script(ShellKind::Fish, "j", "cf", false);
    assert!(fish.contains("function j --wraps atlassian"));
    assert!(fish.contains("function cf --wraps conf"));
    assert!(fish.contains("not type -q cf"));
}

#[test]
fn powershell_force_script_removes_existing_alias() {
    // An alias wins over a function of the same name, so --force has to drop it first.
    let script = render_init_script(ShellKind::Powershell, "j", "cf", true);
    for name in ["j", "cf"] {
        let removal = format!("Remove-Item -Path Alias:{name} -ErrorAction SilentlyContinue");
        let removal_at = script
            .find(&removal)
            .unwrap_or_else(|| panic!("missing `{removal}` in:\n{script}"));
        let function_at = script.find(&format!("function global:{name} {{")).unwrap();
        assert!(
            removal_at < function_at,
            "alias removal must precede the function:\n{script}"
        );
    }
}

#[test]
fn powershell_guard_does_not_clobber_existing_function() {
    let script = render_init_script(ShellKind::Powershell, "j", "cf", false);
    for name in ["j", "cf"] {
        let guard = script
            .lines()
            .find(|line| line.contains(&format!("Get-Command '{name}'")))
            .unwrap();
        let kinds = guard
            .split("-CommandType ")
            .nth(1)
            .and_then(|rest| rest.split_whitespace().next())
            .unwrap();
        assert!(
            kinds.split(',').any(|kind| kind == "Function"),
            "guard for '{name}' must see existing functions: {guard}"
        );
    }
}

#[test]
fn upsert_and_remove_managed_block_are_idempotent() {
    let block = render_managed_block(ShellKind::Zsh, "j", "cf", false);
    let initial = "export EDITOR=nvim\n";

    let (once, changed1) = upsert_managed_block(initial, &block);
    assert!(changed1);
    assert!(once.starts_with("export EDITOR=nvim\n\n# >>> bitefoundry atlassian aliases >>>"));
    assert!(extract_managed_block(&once).is_some());

    let (twice, changed2) = upsert_managed_block(&once, &block);
    assert!(!changed2);
    assert_eq!(once, twice);

    let updated_block = render_managed_block(ShellKind::Zsh, "jr", "cw", true);
    let (replaced, changed3) = upsert_managed_block(&once, &updated_block);
    assert!(changed3);
    assert!(replaced.contains("jr() { atlassian \"$@\"; }"));
    assert!(!replaced.contains("j() { atlassian \"$@\"; }"));

    let (removed, was_removed) = remove_managed_block(&replaced);
    assert!(was_removed);
    assert_eq!(removed, "export EDITOR=nvim\n");

    let (removed_again, was_removed_again) = remove_managed_block(&removed);
    assert!(!was_removed_again);
    assert_eq!(removed_again, "export EDITOR=nvim\n");
}

#[test]
fn install_status_uninstall_roundtrip_on_temp_profile() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path().join("profile.ps1");
    fs::write(&profile, "# existing profile\n").unwrap();

    cmd_alias(AliasCommand::Install {
        shell: Some(ShellKind::Powershell),
        profile: Some(profile.clone()),
        jira: "j".into(),
        conf: "cf".into(),
        force: false,
        dry_run: true,
        json: false,
    })
    .unwrap();
    assert_eq!(
        fs::read_to_string(&profile).unwrap(),
        "# existing profile\n"
    );

    cmd_alias(AliasCommand::Install {
        shell: Some(ShellKind::Powershell),
        profile: Some(profile.clone()),
        jira: "j".into(),
        conf: "cf".into(),
        force: false,
        dry_run: false,
        json: false,
    })
    .unwrap();
    let installed = fs::read_to_string(&profile).unwrap();
    assert!(installed.contains("function global:j { atlassian @args }"));
    assert!(installed.contains("function global:cf { conf @args }"));

    cmd_alias(AliasCommand::Uninstall {
        shell: Some(ShellKind::Powershell),
        profile: Some(profile.clone()),
        dry_run: false,
        json: false,
    })
    .unwrap();
    assert_eq!(
        fs::read_to_string(&profile).unwrap(),
        "# existing profile\n"
    );
}

#[test]
fn detect_shell_from_handles_basenames_login_shells_and_rejects_unsupported() {
    assert_eq!(
        detect_shell_from(Some("/bin/tcsh")).unwrap(),
        ShellKind::Tcsh
    );
    assert_eq!(detect_shell_from(Some("/bin/csh")).unwrap(), ShellKind::Csh);
    assert_eq!(detect_shell_from(Some("/bin/sh")).unwrap(), ShellKind::Sh);
    assert_eq!(
        detect_shell_from(Some("/usr/bin/dash")).unwrap(),
        ShellKind::Sh
    );
    assert_eq!(detect_shell_from(Some("/bin/ash")).unwrap(), ShellKind::Sh);
    assert_eq!(detect_shell_from(Some("/bin/ksh")).unwrap(), ShellKind::Sh);
    assert_eq!(detect_shell_from(Some("/bin/mksh")).unwrap(), ShellKind::Sh);
    assert_eq!(
        detect_shell_from(Some("/bin/bash")).unwrap(),
        ShellKind::Bash
    );
    assert_eq!(detect_shell_from(Some("/bin/zsh")).unwrap(), ShellKind::Zsh);
    assert_eq!(
        detect_shell_from(Some("/usr/bin/fish")).unwrap(),
        ShellKind::Fish
    );

    // Login shells prefixed with '-'
    assert_eq!(detect_shell_from(Some("-tcsh")).unwrap(), ShellKind::Tcsh);
    assert_eq!(detect_shell_from(Some("-zsh")).unwrap(), ShellKind::Zsh);

    // Basename extraction avoids matching "bash" inside "/home/bashir/bin/tcsh"
    assert_eq!(
        detect_shell_from(Some("/home/bashir/bin/tcsh")).unwrap(),
        ShellKind::Tcsh
    );

    // Windows path & .exe suffix stripping
    assert_eq!(
        detect_shell_from(Some(r"C:\Program Files\PowerShell\7\pwsh.exe")).unwrap(),
        ShellKind::Powershell
    );

    // Unsupported shells error explicitly instead of silently falling back to bash
    for unsupported in ["/usr/local/bin/nu", "xonsh", "/usr/bin/elvish"] {
        let err = detect_shell_from(Some(unsupported)).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("Unsupported shell") && msg.contains(unsupported),
            "unexpected error for {unsupported}: {msg}"
        );
    }

    // Unset or empty falls back to platform default
    let expected_default = if cfg!(windows) {
        ShellKind::Powershell
    } else if cfg!(target_os = "macos") {
        ShellKind::Zsh
    } else {
        ShellKind::Bash
    };
    assert_eq!(detect_shell_from(None).unwrap(), expected_default);
    assert_eq!(detect_shell_from(Some("   ")).unwrap(), expected_default);
}

#[test]
fn renders_scripts_and_validation_for_tcsh_csh_and_sh() {
    for shell in [ShellKind::Tcsh, ShellKind::Csh] {
        let guarded = render_init_script(shell, "j", "cf", false);
        assert_eq!(
            guarded,
            "which j >& /dev/null\nif ( $status != 0 ) alias j 'atlassian \\!*'\nwhich cf >& /dev/null\nif ( $status != 0 ) alias cf 'conf \\!*'\n"
        );
        let forced = render_init_script(shell, "j", "cf", true);
        assert_eq!(
            forced,
            "unalias j >& /dev/null\nalias j 'atlassian \\!*'\nunalias cf >& /dev/null\nalias cf 'conf \\!*'\n"
        );
        assert!(reload_instruction(shell, Path::new("/tmp/.tcshrc")).starts_with("source "));
    }

    let sh_guarded = render_init_script(ShellKind::Sh, "j", "cf", false);
    assert_eq!(
        sh_guarded,
        render_init_script(ShellKind::Bash, "j", "cf", false)
    );
    let sh_forced = render_init_script(ShellKind::Sh, "j", "cf", true);
    assert_eq!(
        sh_forced,
        render_init_script(ShellKind::Bash, "j", "cf", true)
    );
    assert!(reload_instruction(ShellKind::Sh, Path::new("/tmp/.profile")).starts_with(". "));
    assert!(reload_instruction(ShellKind::Powershell, Path::new("p.ps1")).starts_with(". "));

    // POSIX sh rejects hyphens in function identifiers
    assert!(validate_alias_pair_for_shell("my-jira", "cf", ShellKind::Sh).is_err());
    assert!(validate_alias_pair_for_shell("j", "my-conf", ShellKind::Sh).is_err());
    assert_eq!(
        validate_alias_pair_for_shell("my_jira", "my_conf", ShellKind::Sh).unwrap(),
        ("my_jira".into(), "my_conf".into())
    );
    assert!(validate_alias_pair_for_shell("my-jira", "my-conf", ShellKind::Bash).is_ok());
    assert!(validate_alias_pair_for_shell("my-jira", "my-conf", ShellKind::Tcsh).is_ok());
}

#[test]
fn tcsh_preserves_existing_cshrc_when_tcshrc_absent() {
    let home = tempfile::tempdir().unwrap();
    let tcshrc = home.path().join(".tcshrc");
    let cshrc = home.path().join(".cshrc");

    // Neither exists -> defaults to .tcshrc
    assert_eq!(tcsh_profile_path(home.path()), tcshrc);

    // Only .cshrc exists -> MUST pick .cshrc so tcsh doesn't ignore it
    fs::write(&cshrc, "set prompt = '% '\n").unwrap();
    assert_eq!(tcsh_profile_path(home.path()), cshrc);

    // Both exist -> picks .tcshrc
    fs::write(&tcshrc, "set prompt = '> '\n").unwrap();
    assert_eq!(tcsh_profile_path(home.path()), tcshrc);

    // Bash chooses .bash_profile when .bashrc is absent and .bash_profile exists
    let bash_home = tempfile::tempdir().unwrap();
    let bashrc = bash_home.path().join(".bashrc");
    let bash_profile = bash_home.path().join(".bash_profile");
    assert_eq!(bash_profile_path(bash_home.path()), bashrc);
    fs::write(&bash_profile, "# bp\n").unwrap();
    assert_eq!(bash_profile_path(bash_home.path()), bash_profile);
    fs::write(&bashrc, "# rc\n").unwrap();
    assert_eq!(bash_profile_path(bash_home.path()), bashrc);

    // Sh honors ENV override if non-empty, else ~/.profile
    assert_eq!(
        sh_profile_path(
            bash_home.path(),
            Some(std::ffi::OsStr::new("/tmp/custom.sh"))
        ),
        PathBuf::from("/tmp/custom.sh")
    );
    assert_eq!(
        sh_profile_path(bash_home.path(), None),
        bash_home.path().join(".profile")
    );
}

#[cfg(unix)]
#[test]
fn symlinked_and_dangling_rc_files_preserve_symlinks() {
    let tmp = tempfile::tempdir().unwrap();
    let dotfiles = tmp.path().join("dotfiles");
    let home = tmp.path().join("home");
    fs::create_dir_all(&dotfiles).unwrap();
    fs::create_dir_all(&home).unwrap();

    // 1. Valid symlink is preserved on install and uninstall
    let real_rc = dotfiles.join("tcshrc");
    fs::write(&real_rc, "set autolist\n").unwrap();
    let link_rc = home.join(".tcshrc");
    std::os::unix::fs::symlink(&real_rc, &link_rc).unwrap();

    cmd_alias(AliasCommand::Install {
        shell: Some(ShellKind::Tcsh),
        profile: Some(link_rc.clone()),
        jira: "j".into(),
        conf: "cf".into(),
        force: false,
        dry_run: false,
        json: false,
    })
    .unwrap();
    assert!(fs::symlink_metadata(&link_rc)
        .unwrap()
        .file_type()
        .is_symlink());
    let installed = fs::read_to_string(&real_rc).unwrap();
    assert!(installed.contains("set autolist"));
    assert!(installed.contains("alias j 'atlassian \\!*'"));

    cmd_alias(AliasCommand::Uninstall {
        shell: Some(ShellKind::Tcsh),
        profile: Some(link_rc.clone()),
        dry_run: false,
        json: false,
    })
    .unwrap();
    assert!(fs::symlink_metadata(&link_rc)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(fs::read_to_string(&real_rc).unwrap(), "set autolist\n");

    // 2. Dangling relative symlink with missing target parent directory creates target cleanly
    let dangling_link = home.join(".profile");
    std::os::unix::fs::symlink(Path::new("../dotfiles/nested/sh_profile"), &dangling_link).unwrap();
    assert!(!dangling_link.exists());

    cmd_alias(AliasCommand::Install {
        shell: Some(ShellKind::Sh),
        profile: Some(dangling_link.clone()),
        jira: "j".into(),
        conf: "cf".into(),
        force: false,
        dry_run: false,
        json: false,
    })
    .unwrap();
    assert!(fs::symlink_metadata(&dangling_link)
        .unwrap()
        .file_type()
        .is_symlink());
    let expected_target = dotfiles.join("nested").join("sh_profile");
    assert!(expected_target.exists());
    assert!(fs::read_to_string(&expected_target)
        .unwrap()
        .contains("j() { atlassian \"$@\"; }"));
}
