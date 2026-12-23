use anyhow::{Context, Result, bail, ensure};
use std::{
    fs::File,
    io::{Read, Seek, Write},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
    },
    time::Instant,
};

#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub id: u32,
    pub model: String,
    pub size: u64,
    pub sector: usize,
    pub serial: String,
    pub change: Option<u32>,
}

pub fn extension(path: &Path) -> String {
    path.extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
}
pub const FORMATS: &[&str] = &["img", "iso", "zip", "gz", "xz", "zst"];
fn decode<T>(
    file: &mut File,
    ext: &str,
    run: impl FnOnce(&mut dyn Read) -> Result<T>,
) -> Result<T> {
    file.rewind()?;
    match ext {
        "img" | "iso" => run(file),
        "gz" => run(&mut flate2::read::MultiGzDecoder::new(file)),
        "xz" => run(&mut xz2::read::XzDecoder::new_multi_decoder(file)),
        "zst" => run(&mut zstd::Decoder::new(file)?),
        "zip" => {
            let mut archive = zip::ZipArchive::new(file)?;
            let entries: Vec<_> = archive
                .file_names()
                .filter(|n| matches!(extension(Path::new(n)).as_str(), "img" | "iso"))
                .map(str::to_owned)
                .collect();
            ensure!(
                entries.len() == 1,
                "Choose a ZIP containing exactly one IMG or ISO file."
            );
            let mut entry = archive.by_name(&entries[0])?;
            run(&mut entry)
        }
        _ => bail!("Unsupported image format."),
    }
}

pub enum Event {
    Progress(&'static str, u64, u64, f64),
    Done(Result<String>),
}
pub struct Job {
    pub tx: Sender<Event>,
    pub cancel: Arc<AtomicBool>,
}
#[repr(C, align(4096))]
struct Block([u8; 4096]);

impl Job {
    fn copy(
        &self,
        phase: &'static str,
        src: &mut dyn Read,
        mut dst: impl Write,
        limit: u64,
        sector: usize,
    ) -> Result<(u64, blake3::Hash)> {
        ensure!(
            matches!(sector, 512 | 1024 | 2048 | 4096),
            "Unsupported sector size."
        );
        let mut blocks: Vec<Block> = (0..512).map(|_| Block([0; 4096])).collect();
        // Block has no padding. Keep the buffer page aligned for Windows disk I/O.
        let buf = unsafe {
            std::slice::from_raw_parts_mut(blocks.as_mut_ptr().cast::<u8>(), blocks.len() * 4096)
        };
        let mut hash = blake3::Hasher::new();
        let start = Instant::now();
        let mut total = 0;
        let mut last = start;
        let _ = self.tx.send(Event::Progress(phase, 0, limit, 0.));
        loop {
            ensure!(
                !self.cancel.load(Ordering::Relaxed),
                "Cancelled. Any partially written card needs to be flashed again."
            );
            let mut n = 0;
            while n < buf.len() {
                let read = src.read(&mut buf[n..])?;
                if read == 0 {
                    break;
                }
                n += read;
            }
            if n == 0 {
                break;
            }
            total += n as u64;
            ensure!(total <= limit, "Image exceeds the drive capacity.");

            let end = n.next_multiple_of(sector);
            buf[n..end].fill(0);
            hash.update(&buf[..end]);
            dst.write_all(&buf[..end])?;
            if last.elapsed().as_millis() >= 100 {
                let _ = self.tx.send(Event::Progress(
                    phase,
                    total,
                    limit,
                    total as f64 / start.elapsed().as_secs_f64(),
                ));
                last = Instant::now();
            }
            if n < buf.len() {
                break;
            }
        }
        ensure!(total > 0, "The image is empty.");
        Ok((total, hash.finalize()))
    }
    fn verify(&self, file: &mut File, expected: (u64, blake3::Hash), sector: usize) -> Result<()> {
        file.rewind()?;
        let length = expected.0.next_multiple_of(sector as u64);
        let actual = self.copy(
            "Verifying",
            &mut file.take(length),
            std::io::sink(),
            length,
            sector,
        )?;
        ensure!(
            actual == (length, expected.1),
            "Verification failed. The copied data differs from the original."
        );
        Ok(())
    }
    pub fn run(&self, path: &Path, card: &Card, backup: bool, eject: bool) -> Result<String> {
        let ext = extension(path);
        ensure!(
            path.is_absolute() && path.is_file() != backup,
            "Check the file path. Backups require a new filename."
        );
        #[cfg(target_os = "macos")]
        let mut temporary = None;
        let mut image = if backup {
            ensure!(ext == "img", "Save the backup as an .img file.");
            #[cfg(target_os = "macos")]
            {
                let staged = crate::platform::backup(path, card)?;
                let file = staged.reopen()?;
                temporary = Some(staged);
                file
            }
            #[cfg(not(target_os = "macos"))]
            crate::platform::backup(path, card)
                .context("Cannot create backup. Choose an unused filename.")?
        } else {
            crate::platform::source(path)?
        };
        let result = (|| -> Result<_> {
            let expected = if backup {
                None
            } else {
                Some(decode(&mut image, &ext, |r| {
                    self.copy("Checking image", r, std::io::sink(), card.size, card.sector)
                })?)
            };
            ensure!(!self.cancel.load(Ordering::Relaxed), "Cancelled.");
            let mut disk = crate::platform::lock(card, !backup, &image)?;
            self.transfer(&mut disk.file, &mut image, card, &ext, expected)?;
            Ok(disk)
        })();
        #[cfg(not(target_os = "macos"))]
        if backup && result.is_err() {
            crate::platform::discard(&image);
        }
        drop(image);
        let disk = result?;
        #[cfg(target_os = "macos")]
        if let Some(staged) = temporary {
            staged
                .persist_noclobber(path)
                .context("Cannot save the verified backup. Choose an unused filename.")?;
        }
        if eject {
            if let Err(e) = disk.eject() {
                return Ok(format!("Verified. Eject the drive manually. {e}"));
            }
            Ok("Verified and ejected.".into())
        } else {
            Ok("Verified. You can now eject the drive.".into())
        }
    }

    fn transfer(
        &self,
        disk: &mut File,
        image: &mut File,
        card: &Card,
        ext: &str,
        expected: Option<(u64, blake3::Hash)>,
    ) -> Result<()> {
        if let Some(expected) = expected {
            let actual = decode(image, ext, |r| {
                self.copy("Flashing", r, &mut *disk, expected.0, card.sector)
            })?;
            disk.sync_all()?;
            #[cfg(target_os = "macos")]
            if std::os::unix::fs::FileTypeExt::is_char_device(&disk.metadata()?.file_type()) {
                crate::platform::flush(disk)?;
            }
            ensure!(actual == expected, "Image changed during flashing.");
            self.verify(disk, expected, card.sector)?;
        } else {
            let actual = self.copy(
                "Backing up",
                &mut (&mut *disk).take(card.size),
                &mut *image,
                card.size,
                card.sector,
            )?;
            ensure!(actual.0 == card.size, "Incomplete card read.");
            image.sync_all()?;
            self.verify(image, actual, card.sector)?;
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Cursor, sync::mpsc};
    fn job() -> Job {
        Job {
            tx: mpsc::channel().0,
            cancel: Default::default(),
        }
    }
    fn card() -> Card {
        Card {
            id: 99,
            model: "Mock".into(),
            serial: String::new(),
            size: 3 * 1024 * 1024,
            sector: 4096,
            change: None,
        }
    }
    struct Temp(std::path::PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    fn temp(data: &[u8]) -> (Temp, File) {
        static INDEX: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "ember-test-{}-{}",
            std::process::id(),
            INDEX.fetch_add(1, Ordering::Relaxed)
        ));
        let mut f = File::options()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        f.write_all(data).unwrap();
        f.rewind().unwrap();
        (Temp(path), f)
    }
    fn zip(data: &[u8], names: &[&str]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for name in names {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }
    #[test]
    fn all_formats_flash_and_verify() -> Result<()> {
        let data = vec![0x5a; 2 * 1024 * 1024 + 17];
        let mut gz = flate2::write::GzEncoder::new(vec![], Default::default());
        gz.write_all(&data)?;
        let mut xz = xz2::write::XzEncoder::new(vec![], 1);
        xz.write_all(&data)?;
        let job = job();
        for (ext, bytes) in [
            ("img", data.clone()),
            ("iso", data.clone()),
            ("gz", gz.finish()?),
            ("xz", xz.finish()?),
            ("zst", zstd::encode_all(data.as_slice(), 1)?),
            ("zip", zip(&data, &["folder/OS.IMG", "license.txt"])),
        ] {
            let (_path, mut image) = temp(&bytes);
            let (_d, mut disk) = temp(&vec![0xff; card().size as usize]);
            let expected = decode(&mut image, ext, |r| {
                job.copy("Checking", r, std::io::sink(), card().size, 4096)
            })?;
            job.transfer(&mut disk, &mut image, &card(), ext, Some(expected))?;
            disk.rewind()?;
            let mut out = vec![];
            disk.read_to_end(&mut out)?;
            assert_eq!(out[..data.len()], data);
            let end = data.len().next_multiple_of(4096);
            assert!(out[data.len()..end].iter().all(|b| *b == 0));
            assert_eq!(out[end], 0xff);
        }
        Ok(())
    }
    #[test]
    fn backup_roundtrip_and_corruption() -> Result<()> {
        let data = vec![0xab; card().size as usize];
        let (_d, mut disk) = temp(&data);
        let (_p, mut image) = temp(&[]);
        job().transfer(&mut disk, &mut image, &card(), "img", None)?;
        let expected = (card().size, blake3::hash(&data));
        job().verify(&mut image, expected, 4096)?;
        image.rewind()?;
        image.write_all(b"corrupt")?;
        assert!(job().verify(&mut image, expected, 4096).is_err());
        Ok(())
    }
    #[test]
    fn reject_invalid_archives() {
        for (ext, data) in [
            ("zip", zip(b"x", &["a.img", "b.iso"])),
            ("zip", zip(b"x", &["notes.txt"])),
            ("gz", vec![1, 2]),
            ("xz", vec![1]),
            ("zst", vec![1]),
        ] {
            let (_p, mut image) = temp(&data);
            assert!(
                decode(&mut image, ext, |r| job().copy(
                    "test",
                    r,
                    std::io::sink(),
                    4096,
                    512
                ))
                .is_err()
            );
        }
    }
    #[test]
    fn empty_oversize_cancel() {
        let j = job();
        let mut dst = vec![];
        for n in [0, 513, 512] {
            if n == 512 {
                j.cancel.store(true, Ordering::Relaxed)
            }
            assert!(
                j.copy("test", &mut vec![1; n].as_slice(), &mut dst, 512, 512)
                    .is_err()
            );
            assert!(dst.is_empty());
        }
    }
}
