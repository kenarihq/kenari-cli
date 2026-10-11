//! `kenari shim install|remove` and a plain program name going through kenari
//! (docs/m4-spec.md D5), through the real binary: the scripts, what they run, the loop
//! guard, and that the launcher never finds a shim as the real program.

#![cfg(unix)]

mod common;

use std::os::unix::fs::PermissionsExt;

use common::persist::Rig;
use common::{contains, lacks, stderr, stdout};

const REPORT: &str = "report.txt";

/// A rig with a fake `opencode` that writes down how it was started, and a saved model.
fn rig() -> Rig {
    let rig = Rig::new();
    rig.login();
    let report = rig.dir.path().join(REPORT);
    rig.fake_script(
        "opencode",
        "1.18.35",
        &format!(
            "{{ echo \"ran:$0\"; echo \"args:$*\"; echo \"shim:${{KENARI_SHIM-unset}}\"; }} > {}",
            report.display()
        ),
    );
    rig.kenari(&[
        "configure",
        "opencode",
        "--model",
        "kenari/glm-5-2",
        "--yes",
    ])
    .assert()
    .success();
    rig
}

fn shim_path(rig: &Rig, name: &str) -> std::path::PathBuf {
    rig.kenari_home().join("bin").join(name)
}

fn report(rig: &Rig) -> String {
    std::fs::read_to_string(rig.dir.path().join(REPORT)).unwrap_or_default()
}

#[test]
fn install_writes_an_executable_script_records_it_and_prints_the_line_for_the_shell() {
    let rig = rig();
    let out = rig
        .kenari(&["shim", "install", "opencode"])
        .assert()
        .success();
    let text = stdout(&out);
    contains(&text, "export PATH=");
    contains(&text, "kenari does not edit your profile");
    let shim = shim_path(&rig, "opencode");
    let script = std::fs::read_to_string(&shim).unwrap();
    contains(&script, "kenari-shim v1");
    contains(&script, "KENARI_SHIM=1");
    contains(&script, " run opencode -- \"$@\"");
    assert_eq!(
        std::fs::metadata(&shim).unwrap().permissions().mode() & 0o777,
        0o755
    );
    lacks(&script, common::persist::LOGIN);
    let manifest = rig.manifest();
    assert!(
        manifest["harnesses"]["shim:opencode"].is_object(),
        "{manifest}"
    );
    // The profile was not touched.
    assert!(
        !rig.at(".profile").exists() && !rig.at(".bashrc").exists() && !rig.at(".zshrc").exists()
    );
}

#[test]
fn the_pwsh_and_fish_lines_are_chosen_by_the_shell() {
    let mut rig = rig();
    rig.extra_env.push(("SHELL".into(), "/usr/bin/fish".into()));
    let out = rig
        .kenari(&["shim", "install", "opencode"])
        .assert()
        .success();
    contains(&stdout(&out), "fish_add_path");
}

#[test]
fn a_harness_that_cannot_be_launched_or_is_not_installed_gets_no_shim() {
    let rig = rig();
    rig.use_fixture("fake-literal", "existing");
    let out = rig
        .kenari(&["shim", "install", "fake-literal"])
        .assert()
        .code(1);
    contains(&stderr(&out), "has no launch route");
    let out = rig.kenari(&["shim", "install", "claude"]).assert().code(1);
    contains(&stderr(&out), "is not installed");
    assert!(!rig.kenari_home().join("bin").exists());
}

#[test]
fn running_the_shim_runs_the_real_program_through_kenari_with_the_arguments() {
    let mut rig = rig();
    rig.kenari(&["shim", "install", "opencode"])
        .assert()
        .success();
    let shims = rig.kenari_home().join("bin");
    let path = format!("{}:{}", shims.display(), rig.bin().display());
    rig.extra_env.push(("PATH".into(), path));
    let shim = shim_path(&rig, "opencode");
    let out = std::process::Command::new(&shim)
        .env_clear()
        .envs(
            rig.std_command(&[])
                .get_envs()
                .filter_map(|(k, v)| v.map(|v| (k, v))),
        )
        .env(
            "PATH",
            format!("{}:{}", shims.display(), rig.bin().display()),
        )
        .args(["--flag", "two words"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let seen = report(&rig);
    // The real program, not the shim, was started, and it got the arguments untouched.
    // Kenari starts the program by its real path (macOS temporary directories are behind a
    // link: /var is /private/var).
    let real = rig.bin().join("opencode").canonicalize().unwrap();
    contains(&seen, &format!("ran:{}", real.display()));
    contains(&seen, "--flag two words");
    // The marker is for kenari's own loop guard: the program never sees it.
    contains(&seen, "shim:unset");
}

#[test]
fn a_shim_found_again_by_a_shim_is_refused_with_a_loop_message() {
    let rig = rig();
    rig.kenari(&["shim", "install", "opencode"])
        .assert()
        .success();
    // A second copy of the shim in another directory, which is all the PATH has.
    let other = rig.dir.path().join("elsewhere");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::copy(shim_path(&rig, "opencode"), other.join("opencode")).unwrap();
    std::fs::remove_file(rig.bin().join("opencode")).unwrap();
    let out = rig
        .kenari(&["run", "opencode", "--", "x"])
        .env("PATH", &other)
        .env("KENARI_SHIM", "1")
        .assert()
        .code(1);
    let err = stderr(&out);
    contains(&err, "loop");
    contains(&err, "shim");
    assert_eq!(report(&rig), "", "the program never ran");
}

#[test]
fn the_launcher_never_takes_the_shim_directory_for_the_real_program() {
    let rig = rig();
    rig.kenari(&["shim", "install", "opencode"])
        .assert()
        .success();
    std::fs::remove_file(rig.bin().join("opencode")).unwrap();
    let shims = rig.kenari_home().join("bin");
    // Only the shim directory has an opencode: there is no real one, and kenari says so
    // instead of running the shim (which would run kenari again).
    let out = rig
        .kenari(&["run", "opencode", "--", "x"])
        .env("PATH", &shims)
        .assert()
        .code(1);
    contains(&stderr(&out), "not installed");
    assert_eq!(report(&rig), "");
}

#[test]
fn remove_deletes_only_the_shim_and_all_deletes_every_one() {
    let rig = rig();
    rig.fake_binary("kilo", "7.8.3");
    rig.kenari(&["shim", "install", "opencode", "kilo"])
        .assert()
        .success();
    assert!(shim_path(&rig, "opencode").exists() && shim_path(&rig, "kilo").exists());
    rig.kenari(&["shim", "remove", "opencode"])
        .assert()
        .success();
    assert!(!shim_path(&rig, "opencode").exists());
    assert!(shim_path(&rig, "kilo").exists());
    rig.kenari(&["shim", "remove", "--all"]).assert().success();
    assert!(!shim_path(&rig, "kilo").exists());
    assert!(
        !rig.kenari_home().join("bin").exists(),
        "the directory kenari made goes too"
    );
    // And the real program was never touched.
    assert!(rig.bin().join("opencode").exists());
}

#[test]
fn remove_of_a_shim_the_person_edited_keeps_the_file_and_says_so() {
    let rig = rig();
    rig.kenari(&["shim", "install", "opencode"])
        .assert()
        .success();
    let shim = shim_path(&rig, "opencode");
    let mut text = std::fs::read_to_string(&shim).unwrap();
    text.push_str("echo mine\n");
    std::fs::write(&shim, &text).unwrap();
    let out = rig.kenari(&["shim", "remove", "opencode"]).assert().code(1);
    contains(&stderr(&out), "was not removed");
    assert_eq!(std::fs::read_to_string(&shim).unwrap(), text);
}

#[test]
fn setup_offers_a_shim_for_a_launch_capable_harness_and_never_writes_one_unasked() {
    let rig = rig();
    let out = rig
        .kenari(&["setup", "opencode", "--yes"])
        .assert()
        .success();
    let text = stdout(&out);
    contains(&text, "will run through kenari: OpenCode");
    contains(&text, "nothing is written");
    contains(&stderr(&out), "kenari shim install opencode");
    assert!(!shim_path(&rig, "opencode").exists());
}
