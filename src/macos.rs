use crate::{
    key,
    mac_disk::{candidate, stores, whole_disks},
    transfer::Card,
};
use anyhow::{Context, Result, ensure};
use plist::Value;
use sendfd::{RecvWithFd, SendWithFd};
use std::{
    ffi::{CStr, OsString},
    fs::File,
    io::{self, Cursor, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            ffi::OsStringExt,
            fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
            net::{UnixListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

fn run(cmd: &mut Command) -> Result<Vec<u8>> {
    let output = cmd.output()?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output.stdout)
}
fn diskutil(args: &[&str]) -> Result<Vec<u8>> {
    run(Command::new("/usr/sbin/diskutil").args(args))
        .with_context(|| format!("diskutil {} failed", args[0]))
}
fn query(args: &[&str]) -> Result<Value> {
    Ok(Value::from_reader(Cursor::new(diskutil(args)?))?)
}
fn info(name: &str) -> Result<Value> {
    query(&["info", "-plist", name])
}
fn apfs() -> Result<Value> {
    query(&["apfs", "list", "-plist"])
}
fn raw(id: u32) -> String {
    format!("/dev/rdisk{id}")
}
fn inspect(id: u32) -> Result<Card> {
    let data = info(&format!("disk{id}"))?;
    let mut card = candidate(&data, id).context("Not removable SD or USB media.")?;
    let node = std::fs::symlink_metadata(raw(id))?;
    ensure!(node.file_type().is_char_device(), "Missing raw device.");
    card.serial
        .push_str(&format!("|{}|{}|{}", node.rdev(), node.ino(), node.ctime()));
    Ok(card)
}
pub fn scan() -> Result<Vec<Card>> {
    let protected = stores(&info("/")?, &apfs()?)?;
    let list = query(&["list", "-plist", "physical"])?;
    Ok(whole_disks(&list)?
        .into_iter()
        .filter(|id| !protected.contains(id))
        .filter_map(|id| inspect(id).ok())
        .collect())
}

pub fn dialog(backup: bool) -> Option<PathBuf> {
    let script = if backup {
        r#"POSIX path of (choose file name with prompt "Save a new card image" default name "Backup.img")"#
    } else {
        r#"POSIX path of (choose file with prompt "Select an image or archive" of type {"img","iso","zip","gz","xz","zst"})"#
    };
    let mut path = run(Command::new("/usr/bin/osascript").args(["-e", script])).ok()?;
    if path.last() == Some(&b'\n') {
        path.pop();
    }
    let mut path = PathBuf::from(OsString::from_vec(path));
    if backup && path.extension().is_none() {
        path.set_extension("img");
    }
    Some(path)
}
pub fn source(path: &Path) -> Result<File> {
    let file = File::open(path)?;
    ensure!(file.metadata()?.is_file(), "Select a regular image file.");
    Ok(file)
}
fn separate_volume(file: &File, card: &Card) -> Result<()> {
    let mut mount = std::mem::MaybeUninit::uninit();
    if unsafe { libc::fstatfs(file.as_raw_fd(), mount.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    let mount = unsafe { mount.assume_init() };
    let name = unsafe { CStr::from_ptr(mount.f_mntfromname.as_ptr()) }.to_str()?;
    ensure!(
        name.starts_with("/dev/disk"),
        "Use a local disk for the image."
    );
    ensure!(
        !stores(&info(name)?, &apfs()?)?.contains(&card.id),
        "Keep the image on another drive."
    );
    Ok(())
}
pub fn backup(path: &Path, card: &Card) -> Result<tempfile::NamedTempFile> {
    let parent = path.parent().context("Select a folder.")?;
    separate_volume(&File::open(parent)?, card)?;
    Ok(tempfile::NamedTempFile::new_in(parent)?)
}

pub struct Disk {
    pub file: File,
    card: Card,
}
impl Disk {
    pub fn eject(self) -> Result<()> {
        drop(self.file);
        let id = self.card.id;
        // The partition UUID can legitimately change after writing an image.
        let current = inspect(id)?;
        ensure!(
            current.model == self.card.model
                && current.size == self.card.size
                && current.sector == self.card.sector,
            "Drive changed."
        );
        diskutil(&["eject", &format!("disk{id}")])?;
        Ok(())
    }
}

// Use a one-shot helper. Only the raw device descriptor crosses the socket.
// The image, decompressor, verifier and GUI never run with elevated privileges.
const AUTHORIZE: &str = r#"
on run argv
    set commandLine to quoted form of (item 1 of argv) & " --open-media"
    repeat with i from 2 to count of argv
        set commandLine to commandLine & " " & quoted form of (item i of argv)
    end repeat
    do shell script commandLine with administrator privileges
end run
"#;
pub fn lock(card: &Card, write: bool, image: &File) -> Result<Disk> {
    separate_volume(image, card)?;
    let dir = tempfile::Builder::new()
        .prefix("embersd-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in("/private/tmp")?;
    let path = dir.path().join("media");
    let listener = UnixListener::bind(&path)?;
    let mode = if write { "write" } else { "read" };
    let mut command = Command::new("/usr/bin/osascript");
    command
        .args(["-e", AUTHORIZE])
        .arg(std::env::current_exe()?)
        .arg(&path)
        .arg(std::process::id().to_string())
        .arg(card.id.to_string())
        .arg(key(card))
        .arg(mode);
    listener.set_nonblocking(true)?;
    let helper = std::thread::spawn(move || run(&mut command));
    let received = receive(&listener, &helper);
    helper
        .join()
        .map_err(|_| anyhow::anyhow!("Authorization stopped."))?
        .context(
            "macOS could not open the card. Check authorization and close files on the card.",
        )?;
    let file = received?;
    ensure!(
        file.metadata()?.file_type().is_char_device()
            && file.metadata()?.rdev() == std::fs::metadata(raw(card.id))?.rdev()
            && inspect(card.id)? == *card,
        "Card changed. Select it again."
    );
    Ok(Disk {
        file,
        card: card.clone(),
    })
}

fn receive(
    listener: &UnixListener,
    helper: &std::thread::JoinHandle<Result<Vec<u8>>>,
) -> Result<File> {
    let mut stream = loop {
        match listener.accept() {
            Ok((s, _)) => break s,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && !helper.is_finished() => {
                std::thread::sleep(Duration::from_millis(50))
            }
            Err(e) => return Err(e.into()),
        }
    };
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(90)))?;
    let (mut uid, mut gid) = (u32::MAX, u32::MAX);
    ensure!(
        unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) } == 0 && uid == 0,
        "Invalid helper credentials."
    );
    // Let the helper verify the PID only after accept has associated this socket with our process.
    stream.write_all(&[1])?;
    let mut fd = [-1];
    let (bytes, count) = stream.recv_with_fd(&mut [0], &mut fd)?;
    ensure!(
        count == 1 && bytes == 1 && fd[0] >= 0,
        "Missing disk handle."
    );
    // SCM_RIGHTS installed a new descriptor owned by this process.
    let file = unsafe { File::from_raw_fd(fd[0]) };
    ensure!(
        unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } == 0,
        "Could not secure the disk handle."
    );
    Ok(file)
}

pub fn flush(file: &File) -> Result<()> {
    // XNU sys/disk.h, DKIOCSYNCHRONIZECACHE = _IO('d', 22).
    // fsync on a raw character device alone does not flush the drive cache.
    const SYNC_CACHE: libc::c_ulong = 0x20006416;
    if unsafe { libc::ioctl(file.as_raw_fd(), SYNC_CACHE) } != 0 {
        let err = io::Error::last_os_error();
        if !matches!(err.raw_os_error(), Some(libc::ENOTSUP | libc::ENOTTY)) {
            return Err(err.into());
        }
    }
    Ok(())
}

pub fn helper() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(2).collect();
    ensure!(
        unsafe { libc::geteuid() } == 0 && args.len() == 5,
        "Invalid media request."
    );
    let expected_pid: i32 = args[1].to_string_lossy().parse()?;
    let id: u32 = args[2].to_string_lossy().parse()?;
    let write = args[4] == "write";
    ensure!(write || args[4] == "read", "Invalid access mode.");
    let mut stream = UnixStream::connect(&args[0])?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.read_exact(&mut [0])?;
    let mut pid = 0i32;
    let mut len = size_of::<i32>() as libc::socklen_t;
    ensure!(
        unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_LOCAL,
                libc::LOCAL_PEERPID,
                (&mut pid as *mut i32).cast(),
                &mut len,
            )
        } == 0
            && pid == expected_pid,
        "Unexpected requesting process."
    );
    let card = scan()?
        .into_iter()
        .find(|c| c.id == id && key(c) == args[3].to_string_lossy())
        .context("Card changed. Select it again.")?;
    diskutil(&["unmountDisk", &format!("disk{id}")])?;
    ensure!(inspect(id)? == card, "Drive changed while unmounting.");
    let file = File::options()
        .read(true)
        .write(write)
        .custom_flags(libc::O_NOFOLLOW)
        .open(raw(id))?;
    ensure!(
        file.metadata()?.file_type().is_char_device()
            && file.metadata()?.rdev() == std::fs::metadata(raw(id))?.rdev()
            && inspect(id)? == card,
        "Drive changed while opening."
    );
    ensure!(
        stream.send_with_fd(&[1], &[file.as_raw_fd()])? == 1,
        "Cannot hand off the device."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn read_only_scan() {
        super::scan().unwrap();
    }
}
