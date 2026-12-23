use crate::{DriveScan, transfer::Card};
use anyhow::{Context, Result, bail, ensure};
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io,
    mem::{size_of, zeroed},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::OpenOptionsExt,
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    Storage::FileSystem::*,
    System::{IO::DeviceIoControl, Ioctl::*, SystemInformation::GetSystemWindowsDirectoryW},
    UI::{Controls::Dialogs::*, Shell::*, WindowsAndMessaging::SW_SHOWNORMAL},
};

fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}
fn open(path: impl AsRef<Path>, access: u32) -> io::Result<File> {
    File::options()
        .read(true)
        .access_mode(access)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(path)
}
pub fn source(path: &Path) -> Result<File> {
    Ok(File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)?)
}
fn control(file: &File, cmd: u32, input: &[u8], output: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            cmd,
            if input.is_empty() {
                null()
            } else {
                input.as_ptr().cast()
            },
            input.len() as _,
            if output.is_empty() {
                null_mut()
            } else {
                output.as_mut_ptr().cast()
            },
            output.len() as _,
            &mut n,
            null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(n as usize)
}
fn physical(id: u32) -> String {
    format!(r"\\.\PhysicalDrive{id}")
}
enum Probe {
    Unsupported,
    FixedStorage,
    Empty,
    Ready(Card),
}
fn inspect(file: &File, id: u32) -> Result<Card> {
    match probe(file, id)? {
        Probe::Ready(card) => Ok(card),
        _ => bail!("The selected removable card is no longer available."),
    }
}
fn probe(file: &File, id: u32) -> Result<Probe> {
    let mut buf = [0; 4096];
    let len = control(file, IOCTL_STORAGE_QUERY_PROPERTY, &[0; 12], &mut buf)?;
    ensure!(
        len >= size_of::<STORAGE_DEVICE_DESCRIPTOR>() && len <= buf.len(),
        "Invalid disk descriptor"
    );
    let desc = unsafe {
        buf.as_ptr()
            .cast::<STORAGE_DEVICE_DESCRIPTOR>()
            .read_unaligned()
    };
    if ![BusTypeSd, BusTypeUsb].contains(&desc.BusType) || desc.DeviceType != 0 {
        return Ok(Probe::Unsupported);
    }
    if desc.RemovableMedia == 0 {
        return Ok(Probe::FixedStorage);
    }
    let field = |offset: u32| {
        if offset == 0 {
            return String::new();
        }
        let bytes = buf[..len]
            .get(offset as usize..)
            .unwrap_or_default()
            .split(|b| *b == 0)
            .next()
            .unwrap_or_default();
        String::from_utf8_lossy(bytes).trim().to_owned()
    };
    let model = format!(
        "{} {}",
        field(desc.VendorIdOffset),
        field(desc.ProductIdOffset)
    );
    let serial = field(desc.SerialNumberOffset);
    let len = control(file, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &[], &mut buf)?;
    ensure!(len >= 32, "Invalid drive geometry");
    let geom = unsafe { buf.as_ptr().cast::<DISK_GEOMETRY_EX>().read_unaligned() };
    if geom.DiskSize == 0 {
        return Ok(Probe::Empty);
    }
    let sector = geom.Geometry.BytesPerSector as usize;
    ensure!(
        geom.DiskSize > 0
            && matches!(sector, 512 | 1024 | 2048 | 4096)
            && geom.DiskSize % sector as i64 == 0,
        "Invalid capacity"
    );
    let mut change = [0; 4];
    let change = matches!(
        control(file, IOCTL_STORAGE_CHECK_VERIFY2, &[], &mut change),
        Ok(4)
    )
    .then(|| u32::from_le_bytes(change));
    Ok(Probe::Ready(Card {
        id,
        model: if model.trim().is_empty() {
            "Removable media".into()
        } else {
            model.trim().into()
        },
        serial,
        sector,
        size: geom.DiskSize as u64,
        change,
    }))
}
fn disk_id(volume: &File) -> Result<u32> {
    let mut buf = [0; 128];
    ensure!(
        control(volume, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[], &mut buf)?
            >= size_of::<VOLUME_DISK_EXTENTS>(),
        "Missing volume information"
    );
    let info = unsafe { buf.as_ptr().cast::<VOLUME_DISK_EXTENTS>().read_unaligned() };
    ensure!(
        info.NumberOfDiskExtents == 1,
        "Multi-extent volume unsupported"
    );
    Ok(info.Extents[0].DiskNumber)
}
fn system() -> Result<u32> {
    let mut dir = [0; 512];
    ensure!(
        unsafe { GetSystemWindowsDirectoryW(dir.as_mut_ptr(), 512) } > 2 && dir[1] == 58,
        "Cannot identify Windows volume"
    );
    disk_id(&open(format!(r"\\.\{}:", dir[0] as u8 as char), 0)?)
}
fn summarize(probes: impl Iterator<Item = (u32, Result<Probe>)>) -> DriveScan {
    let mut cards = Vec::new();
    let mut empty = false;
    let mut fixed = false;
    let mut issue = None;
    for (id, result) in probes {
        match result {
            Ok(Probe::Ready(card)) => cards.push(card),
            Ok(Probe::Unsupported) => {}
            Ok(Probe::FixedStorage) => fixed = true,
            Ok(Probe::Empty) => empty = true,
            Err(e) => {
                let code = e
                    .downcast_ref::<io::Error>()
                    .and_then(io::Error::raw_os_error)
                    .map(|v| v as u32);
                match code {
                    Some(ERROR_NO_MEDIA_IN_DRIVE | ERROR_NOT_READY) => empty = true,
                    _ => {
                        issue.get_or_insert_with(|| format!("Disk {id} — {e:#}"));
                    }
                }
            }
        }
    }
    if !cards.is_empty() {
        return DriveScan {
            cards,
            title: "",
            detail: String::new(),
        };
    }
    if let Some(reason) = issue {
        return DriveScan::empty("Could not read a drive", reason);
    }
    if fixed {
        return DriveScan::empty(
            "Fixed storage hidden",
            "Windows reports a USB or SD disk as fixed. Try another card reader.",
        );
    }
    if empty {
        return DriveScan::empty(
            "No card detected in reader",
            "Reseat the card or try a different adapter. Checking every 2 seconds.",
        );
    }
    DriveScan::empty(
        "No removable drive detected",
        "Check the reader connection or try another USB port. Checking every 2 seconds.",
    )
}
pub fn scan() -> Result<DriveScan> {
    let sys = system()?;
    Ok(summarize((0..64).filter(|id| *id != sys).filter_map(
        |id| match open(physical(id), 0) {
            Ok(file) => Some((id, probe(&file, id))),
            Err(e)
                if matches!(
                    e.raw_os_error().map(|n| n as u32),
                    Some(
                        ERROR_FILE_NOT_FOUND
                            | ERROR_PATH_NOT_FOUND
                            | ERROR_DEVICE_NOT_CONNECTED
                            | ERROR_DEV_NOT_EXIST
                    )
                ) =>
            {
                None
            }
            Err(e) => Some((id, Err(e.into()))),
        },
    )))
}
struct Search(HANDLE);
impl Drop for Search {
    fn drop(&mut self) {
        unsafe {
            FindVolumeClose(self.0);
        }
    }
}
pub struct Disk {
    pub file: File,
    locks: Vec<File>,
}
impl Disk {
    pub fn eject(self) -> Result<()> {
        control(&self.file, IOCTL_STORAGE_EJECT_MEDIA, &[], &mut [])?;
        Ok(())
    }
}
pub fn lock(card: &Card, write: bool, image: &File) -> Result<Disk> {
    check_location(image, card)?;
    ensure!(card.id != system()?, "Refusing to access the Windows disk.");
    let access = GENERIC_READ | if write { GENERIC_WRITE } else { 0 };
    let file = open(physical(card.id), access)?;
    ensure!(
        inspect(&file, card.id)? == *card,
        "Card changed. Select it again."
    );
    let mut disk = Disk {
        file,
        locks: Vec::new(),
    };
    let mut name = [0; 1024];
    let h = unsafe { FindFirstVolumeW(name.as_mut_ptr(), 1024) };
    if h == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error().into());
    }
    let _search = Search(h);
    loop {
        let n = name
            .iter()
            .position(|v| *v == 0)
            .context("Invalid volume name")?;
        ensure!(n > 1 && name[n - 1] == 92, "Invalid volume path");
        let path = OsString::from_wide(&name[..n - 1]);
        let volume = open(&path, 0)?;
        let belongs = match disk_id(&volume) {
            Ok(id) => id == card.id,
            Err(e) => {
                // Optical drives and empty card slots may have no disk extents.
                let mut buf = [0; 32];
                match control(&volume, IOCTL_STORAGE_GET_DEVICE_NUMBER, &[], &mut buf) {
                    Ok(n) if n >= 12 => {
                        let dev = unsafe {
                            buf.as_ptr()
                                .cast::<STORAGE_DEVICE_NUMBER>()
                                .read_unaligned()
                        };
                        if dev.DeviceType == 7 && dev.DeviceNumber == card.id {
                            return Err(e);
                        }
                        false
                    }
                    _ => return Err(e),
                }
            }
        };
        drop(volume);
        if belongs {
            let v = open(&path, GENERIC_READ | GENERIC_WRITE)?;
            ensure!(disk_id(&v)? == card.id, "Volume changed.");
            control(&v, FSCTL_LOCK_VOLUME, &[], &mut []).context(
                "Cannot lock the card. Close open files and keep the image on another drive.",
            )?;
            disk.locks.push(v);
        }
        if unsafe { FindNextVolumeW(h, name.as_mut_ptr(), 1024) } == 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(ERROR_NO_MORE_FILES as i32) {
                return Err(err.into());
            }
            break;
        }
    }
    for v in &disk.locks {
        control(v, FSCTL_DISMOUNT_VOLUME, &[], &mut [])?;
    }
    ensure!(
        inspect(&disk.file, card.id)? == *card && system()? != card.id,
        "Drive changed."
    );
    Ok(disk)
}
pub fn dialog(backup: bool) -> Option<PathBuf> {
    unsafe {
        let mut ofn: OPENFILENAMEW = zeroed();
        let mut buf = [0; 32768];
        let filter = wide(if backup {
            "Disk image\0*.img\0"
        } else {
            "Disk images\0*.img;*.iso;*.zip;*.gz;*.xz;*.zst\0"
        });
        let ext = wide("img");
        ofn.lStructSize = size_of::<OPENFILENAMEW>() as _;
        ofn.lpstrFilter = filter.as_ptr();
        ofn.lpstrFile = buf.as_mut_ptr();
        ofn.nMaxFile = buf.len() as _;
        ofn.lpstrDefExt = ext.as_ptr();
        ofn.Flags = OFN_EXPLORER
            | OFN_NOCHANGEDIR
            | OFN_PATHMUSTEXIST
            | if backup {
                OFN_OVERWRITEPROMPT
            } else {
                OFN_FILEMUSTEXIST
            };
        let ok = if backup {
            GetSaveFileNameW(&mut ofn)
        } else {
            GetOpenFileNameW(&mut ofn)
        };
        (ok != 0).then(|| {
            PathBuf::from(OsString::from_wide(
                &buf[..buf.iter().position(|v| *v == 0).unwrap()],
            ))
        })
    }
}
pub fn admin() -> bool {
    unsafe { IsUserAnAdmin() != 0 }
}
pub fn elevate(path: &Path, key: &str, backup: bool, eject: bool) -> Result<()> {
    let exe = wide(std::env::current_exe()?);
    let mut args = wide(format!("--review {key} {backup} {eject} \""));
    args.pop();
    args.extend(path.as_os_str().encode_wide());
    args.extend([34, 0]);
    let result = unsafe {
        ShellExecuteW(
            null_mut(),
            wide("runas").as_ptr(),
            exe.as_ptr(),
            args.as_ptr(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    if result as usize <= 32 {
        bail!("Administrator approval was cancelled or unavailable.")
    }
    Ok(())
}

// Resolve the actual volume, including paths through directory junctions.
fn check_location(handle: &File, card: &Card) -> Result<()> {
    let mut name = vec![0u16; 32768];
    let len = unsafe {
        GetFinalPathNameByHandleW(
            handle.as_raw_handle(),
            name.as_mut_ptr(),
            name.len() as _,
            VOLUME_NAME_GUID,
        )
    } as usize;
    ensure!(len > 0 && len < name.len(), "Use a file on a local volume.");
    let end = name[..len]
        .iter()
        .position(|v| *v == b'}' as u16)
        .context("Cannot identify the image volume.")?;
    let volume = open(OsString::from_wide(&name[..=end]), 0)?;
    ensure!(
        disk_id(&volume)? != card.id,
        "Keep the image on another drive."
    );
    Ok(())
}
pub fn backup(path: &Path, card: &Card) -> Result<File> {
    let parent = File::options()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path.parent().context("Select a folder.")?)?;
    check_location(&parent, card)?;
    Ok(File::options()
        .create_new(true)
        .read(true)
        .write(true)
        .access_mode(GENERIC_READ | GENERIC_WRITE | DELETE)
        .share_mode(0)
        .open(path)?)
}
pub fn discard(file: &File) {
    // Mark only our newly created file for deletion, even if its parent was renamed.
    let info = FILE_DISPOSITION_INFO { DeleteFile: 1 };
    unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&info as *const FILE_DISPOSITION_INFO).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as _,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explains_missing_and_excluded_drives() {
        let report = |probe| summarize(std::iter::once((4, probe)));
        assert_eq!(
            report(Ok(Probe::Unsupported)).title,
            "No removable drive detected"
        );
        assert_eq!(
            report(Ok(Probe::FixedStorage)).title,
            "Fixed storage hidden"
        );
        for code in [ERROR_NO_MEDIA_IN_DRIVE, ERROR_NOT_READY] {
            let empty = report(Err(io::Error::from_raw_os_error(code as i32).into()));
            assert_eq!(empty.title, "No card detected in reader");
        }
        let failure = report(Err(io::Error::from_raw_os_error(
            ERROR_ACCESS_DENIED as i32,
        )
        .into()));
        assert!(failure.detail.contains("Disk 4"));
        assert!(failure.cards.is_empty());
    }
    #[test]
    fn occupied_slot_appears_even_with_empty_slots() {
        let card = Card {
            id: 5,
            model: "Reader".into(),
            size: 32000000000,
            sector: 512,
            serial: String::new(),
            change: None,
        };
        let report = summarize(
            [
                (4, Ok(Probe::Empty)),
                (5, Ok(Probe::Ready(card.clone()))),
                (6, Ok(Probe::Empty)),
            ]
            .into_iter(),
        );
        assert_eq!(report.cards, vec![card]);
    }
    #[test]
    fn windows_drive_scan_excludes_system() -> Result<()> {
        let windows = system()?;
        let report = scan()?;
        println!("{} {}", report.title, report.detail);
        let cards = report.cards;
        for card in &cards {
            println!("Disk {} {} {} bytes", card.id, card.model, card.size);
        }
        assert!(cards.iter().all(|c| c.id != windows));
        Ok(())
    }
    #[test]
    fn resolve_local_image_volume() -> Result<()> {
        let exe = source(&std::env::current_exe()?)?;
        let dummy = Card {
            id: u32::MAX,
            model: String::new(),
            size: 0,
            sector: 512,
            serial: String::new(),
            change: None,
        };
        check_location(&exe, &dummy)
    }
}
