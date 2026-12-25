//! A pinned download: checked against its SHA-256 before anything in it is used, unpacked into a
//! folder of its own, and only then put in place.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use engine_kit::Homes;
use futures_util::StreamExt;
use sha2::{Digest, Sha256};

use crate::pinned::{Download, Pack, platform};

/// Where the file comes from and what it must be. Tests give their own.
#[derive(Debug, Clone)]
pub struct Source {
    pub url: String,
    pub sha256: String,
    /// The program inside it.
    pub program: String,
    pub pack: Pack,
}

impl Source {
    pub fn of(download: &Download) -> Option<Source> {
        let asset = download.asset()?;
        Some(Source { url: asset.url.into(), sha256: asset.sha256.into(), program: asset.cmd.into(), pack: asset.pack })
    }
}

/// Where a version of a program lives.
pub fn folder(homes: &Homes, engine_id: &str, version: &str) -> PathBuf {
    homes.agent(engine_id).join(version)
}

/// Downloads and unpacks a program. `progress` hears the bytes so far and the size. Gives back
/// the program's path.
pub async fn download(homes: &Homes, engine_id: &str, version: &str, source: &Source, progress: impl Fn(u64, Option<u64>)) -> Result<PathBuf, String> {
    let folder = folder(homes, engine_id, version);
    let parent = homes.agent(engine_id);
    std::fs::create_dir_all(&parent).map_err(|e| format!("couldn't make {}: {e}", parent.display()))?;
    let file = parent.join(format!("{}.download", platform()));
    let fetched = fetch(&source.url, &file, &source.sha256, &progress).await;
    if fetched.is_err() {
        let _ = std::fs::remove_file(&file);
    }
    fetched?;
    let fresh = parent.join(format!("{version}.new"));
    let _ = std::fs::remove_dir_all(&fresh);
    let (from, into, program, pack) = (file.clone(), fresh.clone(), source.program.clone(), source.pack);
    let unpacked = tokio::task::spawn_blocking(move || match pack {
        Pack::Zip => unzip(&from, &into),
        Pack::TarGz => untar(&from, &into),
        Pack::Plain => place(&from, &into, &program),
    })
    .await
    .map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&file);
    let program = fresh.join(&source.program);
    if unpacked.is_err() || !program.is_file() {
        let _ = std::fs::remove_dir_all(&fresh);
        unpacked?;
        return Err(format!("the download has no {} in it", source.program));
    }
    #[cfg(unix)]
    std::fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::rename(&fresh, &folder).map_err(|e| format!("couldn't put it in place: {e}"))?;
    Ok(folder.join(&source.program))
}

async fn fetch(url: &str, into: &Path, sha: &str, progress: &impl Fn(u64, Option<u64>)) -> Result<(), String> {
    let http = reqwest::Client::builder().connect_timeout(Duration::from_secs(15)).read_timeout(Duration::from_secs(90)).build().map_err(|e| e.to_string())?;
    let answer = http.get(url).send().await.map_err(|_| "couldn't reach the download. Check the internet connection.".to_string())?;
    if !answer.status().is_success() {
        return Err(format!("the download answered {}", answer.status()));
    }
    let total = answer.content_length();
    let mut out = std::fs::File::create(into).map_err(|e| format!("couldn't save it: {e}"))?;
    let mut hash = Sha256::new();
    let (mut got, mut told) = (0u64, 0u64);
    let mut stream = answer.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| "the download broke off. Try again.".to_string())?;
        hash.update(&chunk);
        out.write_all(&chunk).map_err(|e| format!("couldn't save it: {e}"))?;
        got += chunk.len() as u64;
        if got - told > 4 * 1024 * 1024 {
            told = got;
            progress(got, total);
        }
    }
    out.flush().map_err(|e| e.to_string())?;
    progress(got, total);
    if !format!("{:x}", hash.finalize()).eq_ignore_ascii_case(sha) {
        return Err("the download isn't the file it should be (its checksum doesn't match), so it wasn't used".into());
    }
    Ok(())
}

/// Unpacks a zip, refusing any entry that would land outside `into`.
fn unzip(file: &Path, into: &Path) -> Result<(), String> {
    let reader = std::fs::File::open(file).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(reader).map_err(|e| format!("the download isn't a zip: {e}"))?;
    std::fs::create_dir_all(into).map_err(|e| e.to_string())?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let Some(name) = entry.enclosed_name() else { return Err(format!("the zip has an unsafe name: {}", entry.name())) };
        let path = into.join(name);
        if entry.is_dir() {
            std::fs::create_dir_all(&path).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut out = std::fs::File::create(&path).map_err(|e| e.to_string())?;
        std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode & 0o755));
        }
    }
    Ok(())
}

/// Unpacks a `.tar.gz`: plain files and folders only, and none outside `into`. A link in one could
/// point anywhere, so an archive with any is refused.
fn untar(file: &Path, into: &Path) -> Result<(), String> {
    let reader = std::fs::File::open(file).map_err(|e| e.to_string())?;
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(reader));
    std::fs::create_dir_all(into).map_err(|e| e.to_string())?;
    for entry in archive.entries().map_err(|e| format!("the download isn't a tar.gz: {e}"))? {
        let mut entry = entry.map_err(|e| format!("the download isn't a tar.gz: {e}"))?;
        let kind = entry.header().entry_type();
        if !kind.is_file() && !kind.is_dir() {
            return Err("the download has something in it that isn't a file".into());
        }
        // `unpack_in` says false for a path that would climb out.
        if !entry.unpack_in(into).map_err(|e| e.to_string())? {
            return Err("the download has an unsafe name in it".into());
        }
    }
    Ok(())
}

/// A download that is the program itself.
fn place(file: &Path, into: &Path, cmd: &str) -> Result<(), String> {
    std::fs::create_dir_all(into).map_err(|e| e.to_string())?;
    std::fs::copy(file, into.join(cmd)).map(|_| ()).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zip_cant_climb_out() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("bad.zip");
        {
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&file).unwrap());
            zip.start_file("../evil.txt", zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(b"x").unwrap();
            zip.finish().unwrap();
        }
        assert!(unzip(&file, &dir.path().join("out")).unwrap_err().contains("unsafe"));
        assert!(!dir.path().join("evil.txt").exists());
    }

    fn packed(file: &Path, name: &str, link: bool) {
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(std::fs::File::create(file).unwrap(), flate2::Compression::fast()));
        let mut header = tar::Header::new_gnu();
        // Written straight in: the builder's own way refuses a bad name.
        header.as_gnu_mut().unwrap().name[..name.len()].copy_from_slice(name.as_bytes());
        header.set_mode(0o755);
        if link {
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_link_name("/etc/passwd").unwrap();
        }
        header.set_size(if link { 0 } else { 1 });
        header.set_cksum();
        tar.append(&header, if link { &b""[..] } else { &b"x"[..] }).unwrap();
        tar.into_inner().unwrap().finish().unwrap();
    }

    #[test]
    fn a_tar_gives_its_program_and_cant_climb_out_or_link_away() {
        let dir = tempfile::tempdir().unwrap();
        let (file, out) = (dir.path().join("a.tar.gz"), dir.path().join("out"));
        packed(&file, "antigravity", false);
        untar(&file, &out).unwrap();
        assert_eq!(std::fs::read(out.join("antigravity")).unwrap(), b"x");
        packed(&file, "../evil.txt", false);
        assert!(untar(&file, &out).is_err());
        assert!(!dir.path().join("evil.txt").exists());
        packed(&file, "away", true);
        assert!(untar(&file, &out).is_err());
        assert!(!out.join("away").exists());
    }
}
