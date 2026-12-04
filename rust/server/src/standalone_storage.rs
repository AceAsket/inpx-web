use std::path::Path;

use serde::Serialize;

#[derive(Debug, Serialize)]
pub(super) struct Warning {
    path: String,
    filesystem: String,
    reason: &'static str,
}

impl Warning {
    #[cfg(target_os = "linux")]
    pub(super) fn detect(data_dir: &Path) -> Option<Self> {
        use std::{fs, os::fd::AsRawFd, os::unix::fs::OpenOptionsExt};

        if std::env::var("INPX_DOCKER_IMAGE").as_deref() != Ok("1")
            && !Path::new("/.dockerenv").is_file()
        {
            return None;
        }

        let path = std::path::absolute(data_dir).ok()?;
        // A new installation may not have created the directory yet. Linux resolves symlinks
        // and stacked mounts when opening the nearest existing directory.
        let directory = path.ancestors().find_map(|ancestor| {
            fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_PATH | libc::O_DIRECTORY)
                .open(ancestor)
                .ok()
        })?;
        let fd_info =
            fs::read_to_string(format!("/proc/self/fdinfo/{}", directory.as_raw_fd())).ok()?;
        let mount_id = fd_info
            .lines()
            .find_map(|line| line.strip_prefix("mnt_id:"))?
            .trim();
        let mounts = fs::read("/proc/self/mountinfo").ok()?;
        Self::from_mountinfo(&path, mount_id, &String::from_utf8_lossy(&mounts))
    }

    #[cfg(not(target_os = "linux"))]
    pub(super) fn detect(_data_dir: &Path) -> Option<Self> {
        None
    }

    #[cfg(any(target_os = "linux", test))]
    fn from_mountinfo(path: &Path, mount_id: &str, mountinfo: &str) -> Option<Self> {
        let (root, filesystem) = mountinfo.lines().find_map(|line| {
            let (fields, filesystem) = line.split_once(" - ")?;
            let mut fields = fields.split_ascii_whitespace();
            if fields.next()? != mount_id {
                return None;
            }
            Some((fields.nth(2)?, filesystem.split_ascii_whitespace().next()?))
        })?;
        let reason = match filesystem {
            "tmpfs" | "ramfs" | "rootfs" => {
                "Каталог находится на временной файловой системе. Данные могут пропасть при перезапуске или обновлении NAS."
            }
            "overlay" => {
                "Каталог находится на файловой системе overlay. Данные могут пропасть при пересоздании контейнера."
            }
            _ if looks_like_anonymous_volume(root) => {
                "Похоже, каталог находится в анонимном томе Docker. При пересоздании контейнер может получить новый пустой том."
            }
            _ => return None,
        };
        Some(Self {
            path: path.display().to_string(),
            filesystem: filesystem.into(),
            reason,
        })
    }

    pub(super) fn log(&self) {
        log::warn!(target: "inpx::storage", "DATA_DIR {:?} ({}). {} Скачайте полный бэкап и подключите постоянное хранилище.", self.path, self.filesystem, self.reason);
    }
}

#[cfg(any(target_os = "linux", test))]
fn looks_like_anonymous_volume(root: &str) -> bool {
    let Some((parent, name)) = root
        .strip_suffix("/_data")
        .and_then(|path| path.rsplit_once('/'))
    else {
        return false;
    };
    parent.ends_with("/volumes")
        && name.len() == 64
        && name.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_volatile_mounts_by_id_even_with_stacked_mounts() {
        let mounts = "48 26 0:44 / / rw - overlay overlay rw\n\
            49 48 0:45 /mnt/user/appdata /data rw shared:3 - tmpfs tmpfs rw\n\
            50 49 8:1 /data /data rw - ext4 /dev/sda1 rw\n\
            51 48 0:46 / /ram rw - ramfs ramfs rw\n\
            52 48 0:47 / /rootfs rw - rootfs rootfs rw";
        let path = Path::new("/data/user\u{20}profiles");
        for (id, filesystem) in [
            ("48", "overlay"),
            ("49", "tmpfs"),
            ("51", "ramfs"),
            ("52", "rootfs"),
        ] {
            let warning = Warning::from_mountinfo(path, id, mounts).unwrap();
            assert_eq!(warning.filesystem, filesystem);
            assert_eq!(warning.path, "/data/user profiles");
        }
        assert!(Warning::from_mountinfo(path, "50", mounts).is_none());
        assert!(Warning::from_mountinfo(path, "99", mounts).is_none());
    }

    #[test]
    fn recognises_docker_generated_volume_names_in_mount_root() {
        let name = "ab12".repeat(16);
        let mounts = format!(
            "1 9 8:2 /docker\\040data/volumes/{name}/_data /data rw - btrfs /dev/sda2 rw\n\
            2 9 8:2 /docker/volumes/inpx-web-data/_data /named rw - btrfs /dev/sda2 rw\n\
            3 9 8:2 /appdata/{name}/_data /bind rw - ext4 /dev/sda2 rw"
        );
        let warning = Warning::from_mountinfo(Path::new("/data"), "1", &mounts).unwrap();
        assert_eq!(warning.filesystem, "btrfs");
        assert!(warning.reason.contains("анонимном томе"));
        assert!(Warning::from_mountinfo(Path::new("/named"), "2", &mounts).is_none());
        assert!(Warning::from_mountinfo(Path::new("/bind"), "3", &mounts).is_none());
    }
}
