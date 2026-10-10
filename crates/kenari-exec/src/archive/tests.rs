use std::io::Read;

use super::*;

fn gunzip(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(bytes)
        .read_to_end(&mut out)
        .unwrap();
    out
}

/// A small reader of what `tar_gz` writes: `(name, mode, bytes)` per file, with every header
/// checksum checked.
fn read(tar: &[u8]) -> Vec<(String, u32, Vec<u8>)> {
    let mut files = Vec::new();
    let mut at = 0;
    while at + BLOCK <= tar.len() && tar[at..at + BLOCK].iter().any(|b| *b != 0) {
        let block = &tar[at..at + BLOCK];
        let field = |from: usize, to: usize| {
            String::from_utf8_lossy(&block[from..to])
                .trim_end_matches(['\0', ' '])
                .to_string()
        };
        let mut copy = block.to_vec();
        copy[148..156].fill(b' ');
        let sum: u32 = copy.iter().map(|b| u32::from(*b)).sum();
        assert_eq!(u32::from_str_radix(&field(148, 154), 8).unwrap(), sum);
        let size = usize::from_str_radix(&field(124, 135), 8).unwrap();
        let mode = u32::from_str_radix(&field(100, 107), 8).unwrap();
        files.push((
            field(0, 100),
            mode,
            tar[at + BLOCK..at + BLOCK + size].to_vec(),
        ));
        at += BLOCK + size.div_ceil(BLOCK) * BLOCK;
    }
    // Two empty blocks end it.
    assert_eq!(tar.len(), at + 2 * BLOCK);
    files
}

fn entry(name: &str, data: &[u8]) -> Entry {
    Entry {
        name: name.to_string(),
        data: data.to_vec(),
    }
}

#[test]
fn the_files_come_back_with_their_bytes_a_private_mode_and_valid_headers() {
    let long = vec![b'x'; 1300];
    let gz = tar_gz(
        &[
            entry("kenari-support/a.txt", b"hello\n"),
            entry("kenari-support/empty", b""),
            entry("kenari-support/long.json", &long),
        ],
        1_790_000_000,
    )
    .unwrap();
    let files = read(&gunzip(&gz));
    assert_eq!(
        files,
        vec![
            (
                "kenari-support/a.txt".to_string(),
                0o600,
                b"hello\n".to_vec()
            ),
            ("kenari-support/empty".to_string(), 0o600, Vec::new()),
            ("kenari-support/long.json".to_string(), 0o600, long),
        ]
    );
}

#[test]
fn a_name_that_is_not_a_short_relative_path_is_refused() {
    let long = "a".repeat(101);
    for name in ["", "/etc/passwd", "../x", "a/../b", &long, "tab\there", "é"] {
        assert!(tar_gz(&[entry(name, b"x")], 0).is_err(), "{name:?}");
    }
}

#[cfg(unix)]
#[test]
fn the_system_tar_reads_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("b.tar.gz");
    let gz = tar_gz(
        &[entry("d/one", b"1\n"), entry("d/two", b"22\n")],
        1_790_000_000,
    )
    .unwrap();
    write_new(&path, &gz).unwrap();
    let list = std::process::Command::new("tar")
        .arg("-tzf")
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        list.status.success(),
        "{}",
        String::from_utf8_lossy(&list.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&list.stdout), "d/one\nd/two\n");
    let one = std::process::Command::new("tar")
        .arg("-xzOf")
        .arg(&path)
        .arg("d/two")
        .output()
        .unwrap();
    assert_eq!(one.stdout, b"22\n");
}

#[cfg(unix)]
#[test]
fn the_file_is_private_and_nothing_existing_is_replaced_or_followed() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("b.tar.gz");
    write_new(&path, b"bytes").unwrap();
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let err = write_new(&path, b"other").unwrap_err().to_string();
    assert!(err.contains("already exists"), "{err}");
    assert_eq!(std::fs::read(&path).unwrap(), b"bytes");
    // A link in the way is not followed, even a dangling one.
    let link = dir.path().join("link.tar.gz");
    std::os::unix::fs::symlink(dir.path().join("elsewhere"), &link).unwrap();
    assert!(write_new(&link, b"x").is_err());
    assert!(!dir.path().join("elsewhere").exists());
}
