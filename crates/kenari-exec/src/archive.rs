//! A `.tar.gz` of a few small files, for the support bundle of `kenari trace --bundle`
//! (docs/m5-spec.md D2). Nothing is read from the disk and nothing is uploaded: the caller
//! hands over the bytes, already redacted, and gets a file that is private (mode 0600) and
//! never replaces another.
//!
//! The format is POSIX ustar: a 512-byte header per file, its bytes padded to 512, and two
//! empty blocks at the end, gzip-compressed. Every file is a regular file of mode 0600 owned by
//! no one in particular (uid and gid 0, no names), so unpacking it as root or as anyone else
//! gives the unpacker private files.

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::Path;

use flate2::write::GzEncoder;
use flate2::Compression;
use kenari_core::{Error, Result};

use crate::store::io_err;

const BLOCK: usize = 512;

/// One file of the archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// A relative path of at most 100 bytes, no `..`, no leading slash.
    pub name: String,
    pub data: Vec<u8>,
}

fn octal(field: &mut [u8], value: u64) {
    let digits = field.len() - 1;
    let text = format!("{value:0digits$o}");
    field[..digits].copy_from_slice(text.as_bytes());
    field[digits] = 0;
}

fn header(entry: &Entry, mtime: u64) -> Result<[u8; BLOCK]> {
    let name = entry.name.as_bytes();
    let plain = !name.is_empty()
        && name.len() <= 100
        && !entry.name.starts_with('/')
        && !entry.name.split('/').any(|part| part == "..")
        && name.iter().all(|b| (0x20..0x7f).contains(b));
    if !plain {
        return Err(Error::msg(format!(
            "cannot put `{}` in the bundle: its name is not a short relative path. This is a bug in kenari",
            entry.name
        )));
    }
    let mut block = [0u8; BLOCK];
    block[..name.len()].copy_from_slice(name);
    octal(&mut block[100..108], 0o600);
    octal(&mut block[108..116], 0);
    octal(&mut block[116..124], 0);
    octal(&mut block[124..136], entry.data.len() as u64);
    octal(&mut block[136..148], mtime);
    block[148..156].fill(b' ');
    block[156] = b'0';
    block[257..263].copy_from_slice(b"ustar\0");
    block[263..265].copy_from_slice(b"00");
    octal(&mut block[329..337], 0);
    octal(&mut block[337..345], 0);
    let sum: u32 = block.iter().map(|b| u32::from(*b)).sum();
    // Six octal digits, a NUL and a space, as every tar writes it.
    let text = format!("{sum:06o}");
    block[148..154].copy_from_slice(text.as_bytes());
    block[154] = 0;
    block[155] = b' ';
    Ok(block)
}

/// The gzip-compressed tar of `entries`, with `mtime` (Unix seconds) on each.
pub fn tar_gz(entries: &[Entry], mtime: u64) -> Result<Vec<u8>> {
    let mut tar: Vec<u8> = Vec::new();
    for entry in entries {
        tar.extend_from_slice(&header(entry, mtime)?);
        tar.extend_from_slice(&entry.data);
        let pad = (BLOCK - entry.data.len() % BLOCK) % BLOCK;
        tar.resize(tar.len() + pad, 0);
    }
    tar.resize(tar.len() + 2 * BLOCK, 0);
    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    gz.write_all(&tar)
        .and_then(|()| gz.finish())
        .map_err(|e| Error::msg(format!("cannot compress the bundle: {e}")))
}

/// Write `bytes` to a new file `path` of mode 0600. An existing file (or a link) is never
/// replaced or followed: the error says to pick another name.
pub fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = match options.open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            return Err(Error::msg(format!(
                "{} already exists, and kenari does not replace a file. Choose another name: kenari trace --bundle --out <file>",
                path.display()
            )))
        }
        Err(e) => return Err(io_err(path, "create the bundle", &e)),
    };
    file.write_all(bytes)
        .and_then(|()| file.flush())
        .map_err(|e| {
            // A half-written bundle is worse than none.
            let _ = std::fs::remove_file(path);
            io_err(path, "write the bundle", &e)
        })
}

#[cfg(test)]
mod tests;
