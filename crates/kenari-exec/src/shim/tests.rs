use std::ffi::OsString;
use std::path::PathBuf;

use super::*;

fn files(os: Os) -> Vec<ShimFile> {
    shim_files(
        Path::new(if os == Os::Windows {
            r"C:\Users\u\.kenari\bin"
        } else {
            "/home/u/.kenari/bin"
        }),
        "opencode",
        "opencode",
        Path::new(if os == Os::Windows {
            r"C:\Program Files\kenari\kenari.exe"
        } else {
            "/opt/it's here/kenari"
        }),
        os,
    )
    .unwrap()
}

#[test]
fn a_posix_shim_runs_kenari_with_the_arguments_untouched_and_marks_itself() {
    let shims = files(Os::Linux);
    assert_eq!(shims.len(), 1);
    let shim = &shims[0];
    assert_eq!(shim.path, PathBuf::from("/home/u/.kenari/bin/opencode"));
    assert_eq!(shim.mode, 0o755);
    let text = &shim.contents;
    assert!(text.starts_with("#!/bin/sh\n"), "{text}");
    assert!(text.lines().take(3).any(|l| l.contains(MARKER)), "{text}");
    assert!(text.contains("KENARI_SHIM=1"), "{text}");
    assert!(text.contains("export KENARI_SHIM"), "{text}");
    assert!(
        text.contains(r#"exec "$KENARI_BIN" run opencode -- "$@""#),
        "{text}"
    );
    // The path kenari had when the shim was written, quoted so a quote and a space in it
    // are text, and kenari on PATH when that file is gone.
    assert!(
        text.contains(r"KENARI_BIN='/opt/it'\''s here/kenari'"),
        "{text}"
    );
    assert!(
        text.contains(r#"[ -x "$KENARI_BIN" ] || KENARI_BIN=kenari"#),
        "{text}"
    );
    assert!(!text.contains("kn-"), "{text}");
}

// M4-29: a `.cmd` only. PowerShell runs it, and it finds a `.ps1` in a PATH directory
// before the `.cmd` beside it: under the Restricted execution policy that file is refused
// and the plain program would not start at all.
#[test]
fn windows_gets_a_cmd_and_nothing_else() {
    let shims = files(Os::Windows);
    let names: Vec<String> = shims
        .iter()
        .map(|s| s.path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["opencode.cmd"]);
    let cmd = &shims[0].contents;
    assert!(
        cmd.contains("\r\n") && !cmd.replace("\r\n", "").contains('\n'),
        "CRLF only: {cmd:?}"
    );
    assert!(cmd.contains(MARKER), "{cmd}");
    assert!(
        cmd.contains("setlocal"),
        "the variable must not outlive the script: {cmd}"
    );
    assert!(cmd.contains(r#"set "KENARI_SHIM=1""#), "{cmd}");
    assert!(
        cmd.contains(r#""C:\Program Files\kenari\kenari.exe" run opencode -- %*"#),
        "{cmd}"
    );
    assert!(cmd.contains("exit /b %ERRORLEVEL%"), "{cmd}");
}

#[test]
fn a_percent_sign_in_the_path_of_kenari_is_doubled_for_cmd() {
    let shims = shim_files(
        Path::new(r"C:\bin"),
        "tool",
        "tool",
        Path::new(r"C:\100%\kenari.exe"),
        Os::Windows,
    )
    .unwrap();
    assert_eq!(shims.len(), 1);
    assert!(
        shims[0].contents.contains(r#""C:\100%%\kenari.exe""#),
        "{}",
        shims[0].contents
    );
}

#[test]
fn a_binary_name_that_could_escape_the_directory_or_hide_kenari_is_refused() {
    for bad in [
        "", "a/b", r"a\b", "..", ".", "a b", "kenari", "a\nb", "-x", "$(x)", "a;b",
    ] {
        assert!(
            shim_files(Path::new("/b"), bad, "x", Path::new("/k"), Os::Linux).is_err(),
            "{bad:?}"
        );
    }
    for good in ["opencode", "kilo", "claude-code", "a.b_c"] {
        assert!(
            shim_files(Path::new("/b"), good, "x", Path::new("/k"), Os::Linux).is_ok(),
            "{good}"
        );
    }
    // The harness id lands in a shell line too.
    assert!(shim_files(Path::new("/b"), "x", "a b", Path::new("/k"), Os::Linux).is_err());
}

#[cfg(unix)]
#[test]
fn a_shim_run_for_real_hands_kenari_the_arguments_exactly_and_sets_the_guard() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out");
    let fake = dir.path().join("kenari");
    std::fs::write(
        &fake,
        format!(
            "#!/bin/sh\n{{ echo \"shim=$KENARI_SHIM\"; for a in \"$@\"; do echo \"arg=$a\"; done; }} > '{}'\n",
            out.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let shim = shim_files(
        &dir.path().join("bin"),
        "opencode",
        "opencode",
        &fake,
        Os::Linux,
    )
    .unwrap();
    let script = dir.path().join("opencode");
    std::fs::write(&script, &shim[0].contents).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let status = std::process::Command::new(&script)
        .args(["--flag", "two words", "$HOME", "a'b", ""])
        .env_remove("KENARI_SHIM")
        .status()
        .unwrap();
    assert!(status.success());
    let seen = std::fs::read_to_string(&out).unwrap();
    assert_eq!(
        seen,
        "shim=1\narg=run\narg=opencode\narg=--\narg=--flag\narg=two words\narg=$HOME\narg=a'b\narg=\n"
    );
    assert!(is_shim_file(&script));
    assert!(!is_shim_file(&fake));
}

#[cfg(unix)]
#[test]
fn a_shim_whose_kenari_has_moved_falls_back_to_kenari_on_path() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out");
    let on_path = dir.path().join("pathbin");
    std::fs::create_dir(&on_path).unwrap();
    let fake = on_path.join("kenari");
    std::fs::write(
        &fake,
        format!("#!/bin/sh\necho \"found $1\" > '{}'\n", out.display()),
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let shim = shim_files(
        &dir.path().join("bin"),
        "pi",
        "pi",
        Path::new("/gone/kenari"),
        Os::Linux,
    )
    .unwrap();
    let script = dir.path().join("pi");
    std::fs::write(&script, &shim[0].contents).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths([on_path.as_path(), Path::new("/usr/bin"), Path::new("/bin")])
        .unwrap();
    assert!(std::process::Command::new(&script)
        .env("PATH", path)
        .status()
        .unwrap()
        .success());
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "found run\n");
}

#[test]
fn only_a_file_with_the_marker_near_its_top_is_a_shim() {
    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, text: &[u8]| {
        let p = dir.path().join(name);
        std::fs::write(&p, text).unwrap();
        p
    };
    assert!(is_shim_file(&write(
        "a",
        files(Os::Linux)[0].contents.as_bytes()
    )));
    assert!(is_shim_file(&write(
        "b.cmd",
        files(Os::Windows)[0].contents.as_bytes()
    )));
    assert!(!is_shim_file(&write("d", b"#!/bin/sh\necho hi\n")));
    assert!(!is_shim_file(&write(
        "e",
        &[0u8, 159, 146, 150, 0xff, 0xfe]
    )));
    // A real program that merely mentions the word far down is not one.
    let mut long = "x\n".repeat(2000);
    long.push_str(MARKER);
    assert!(!is_shim_file(&write("f", long.as_bytes())));
    assert!(!is_shim_file(&dir.path().join("missing")));
    assert!(!is_shim_file(dir.path()));
}

#[test]
fn the_shim_plan_is_owned_files_with_the_executable_bit() {
    let shims = files(Os::Windows);
    let plan = shim_plan(&shims);
    assert_eq!(plan.ops.len(), 1);
    for op in &plan.ops {
        assert!(
            matches!(
                op,
                Op::WriteOwnedFile {
                    mode: Some(0o755),
                    ..
                }
            ),
            "{op:?}"
        );
    }
    assert!(plan.secret_copies.is_empty() && plan.paste.is_none());
    assert_eq!(record_id("opencode"), "shim:opencode");
    assert_eq!(harness_of_record("shim:opencode"), Some("opencode"));
    assert_eq!(harness_of_record("opencode"), None);
}

// ---- PATH order (doctor) ----

#[cfg(unix)]
fn exe(dir: &Path, name: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[test]
fn a_shim_is_ahead_when_its_directory_comes_first_and_behind_when_the_real_binary_does() {
    let d = tempfile::tempdir().unwrap();
    let (shims, real) = (d.path().join("shims"), d.path().join("real"));
    exe(&shims, "opencode");
    exe(&real, "opencode");
    let path = |dirs: &[&Path]| -> OsString { std::env::join_paths(dirs).unwrap() };

    assert_eq!(
        path_status(&shims, "opencode", &path(&[&shims, &real]), Os::Linux),
        PathStatus::Ahead
    );
    match path_status(&shims, "opencode", &path(&[&real, &shims]), Os::Linux) {
        PathStatus::Behind { first } => assert_eq!(first, real.join("opencode")),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        path_status(&shims, "opencode", &path(&[&real]), Os::Linux),
        PathStatus::NotOnPath
    );
    // Empty entries are the current directory to a shell, and are not the shim directory.
    assert_eq!(
        path_status(&shims, "opencode", &OsString::from(""), Os::Linux),
        PathStatus::NotOnPath
    );
    // A directory that has the shim directory's real path counts, spelled another way.
    let alias = d.path().join("alias");
    std::os::unix::fs::symlink(&shims, &alias).unwrap();
    assert_eq!(
        path_status(&shims, "opencode", &path(&[&alias, &real]), Os::Linux),
        PathStatus::Ahead
    );
    // Ahead of a binary that is not there at all is still ahead.
    assert_eq!(
        path_status(&shims, "pi", &path(&[&shims]), Os::Linux),
        PathStatus::Ahead
    );
}

#[test]
fn only_the_home_prefix_expands_in_the_directory() {
    let home = Some(Path::new("/home/u"));
    let dir = Path::new(r#"/home/u/$HOME/a"b`c"#);
    assert_eq!(
        path_line(ShimShell::Sh, dir, home),
        r#"export PATH="$HOME/\$HOME/a\"b\`c:$PATH""#
    );
    assert_eq!(
        path_line(ShimShell::Fish, dir, home),
        r#"fish_add_path "$HOME/\$HOME/a\"b`c""#
    );
}

#[test]
fn the_line_to_add_is_one_line_in_the_syntax_of_the_shell() {
    let dir = Path::new("/home/u/.kenari/bin");
    let home = Some(Path::new("/home/u"));
    assert_eq!(
        path_line(ShimShell::Sh, dir, home),
        r#"export PATH="$HOME/.kenari/bin:$PATH""#
    );
    assert_eq!(
        path_line(ShimShell::Sh, Path::new("/opt/k b/bin"), home),
        r#"export PATH="/opt/k b/bin:$PATH""#
    );
    assert_eq!(
        path_line(ShimShell::Fish, dir, home),
        "fish_add_path $HOME/.kenari/bin"
    );
    assert_eq!(
        path_line(ShimShell::Fish, Path::new("/opt/k b/bin"), home),
        "fish_add_path '/opt/k b/bin'"
    );
    assert_eq!(
        path_line(ShimShell::Pwsh, Path::new(r"C:\Users\u\.kenari\bin"), None),
        r#"$env:PATH = 'C:\Users\u\.kenari\bin' + [IO.Path]::PathSeparator + $env:PATH"#
    );
    for shell in [ShimShell::Sh, ShimShell::Fish, ShimShell::Pwsh] {
        assert!(!path_line(shell, dir, home).contains('\n'));
    }
}
