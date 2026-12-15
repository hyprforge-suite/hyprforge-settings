//! Who is signed in: the name and picture the sidebar shows above General,
//! and whether the account is an administrator.
//!
//! Asked through NSS (`id`, `getent`) rather than read from `/etc/passwd`
//! and `/etc/group`, because an account from systemd-homed or a directory
//! service is in neither file. Both are bounded: an `id` that never
//! answers costs the sidebar its name, not the window.
//!
//! The picture is looked for where the lock screen looks — `~/.face`, then
//! AccountsService's copy — so the two never show different faces.

use std::path::{Path, PathBuf};
use std::process::Command;

use hyprforge_core::command;

/// The largest picture the sidebar will load, per side. As the lock
/// screen's bound and for its reason: a face drawn 36px across has no use
/// for a 36-megapixel decode.
const PICTURE_MAX_SIDE: u32 = 1024;

/// The groups that make an account an administrator: `wheel` on Arch and
/// Fedora, `sudo` on Debian and Ubuntu, `admin` on older Ubuntu.
const ADMIN_GROUPS: [&str; 3] = ["wheel", "sudo", "admin"];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Account {
    pub username: String,
    /// The passwd entry's full name: "Adam Post". `None` when it is empty.
    pub real_name: Option<String>,
    /// Every group the account is in, in the order `id` gives them.
    pub groups: Vec<String>,
    /// A picture that exists, decodes and is small enough to load.
    pub picture: Option<PathBuf>,
}

impl Account {
    /// The name to show: the full name, or the login name with its first
    /// letter raised as the lock screen raises it.
    pub fn shown_name(&self) -> String {
        match &self.real_name {
            Some(name) => name.clone(),
            None => {
                let mut chars = self.username.chars();
                match chars.next() {
                    Some(first) => first.to_uppercase().chain(chars).collect(),
                    None => String::new(),
                }
            }
        }
    }

    /// The small line under the name: "Administrator" for an account that
    /// can act as root, and nothing for one that cannot. The owner's call,
    /// 2026-12-14, over listing the groups themselves: `wheel, sys,
    /// network +7` is the system's vocabulary, and the one thing in it a
    /// person needs is whether they can change the computer.
    pub fn role_line(&self) -> Option<&'static str> {
        self.groups.iter().any(|g| ADMIN_GROUPS.contains(&g.as_str())).then_some("Administrator")
    }
}

/// Ask for the signed-in account. Blocking: run it off the UI thread.
pub fn read() -> Account {
    let username = ask(Command::new("id").arg("-un"))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("USER").ok())
        .unwrap_or_default();
    let real_name = ask(Command::new("getent").args(["passwd", &username])).and_then(|line| real_name_from_passwd(&line));
    let groups = ask(Command::new("id").arg("-Gn"))
        .map(|s| s.split_whitespace().map(str::to_string).collect())
        .unwrap_or_default();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let picture = picture(home.as_deref(), &username);
    Account { username, real_name, groups, picture }
}

/// A command's standard output, if it ran, finished in time and succeeded.
fn ask(command: &mut Command) -> Option<String> {
    let out = command::output(command, command::TIMEOUT).ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The full name from a passwd line: the GECOS field's first part, before
/// the office and phone numbers some systems keep after commas.
fn real_name_from_passwd(line: &str) -> Option<String> {
    let gecos = line.trim_end().split(':').nth(4)?;
    let name = gecos.split(',').next()?.trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// `~/.face`, then AccountsService's copy: the first that decodes and is
/// within the bound. One that is there and will not decode is passed over,
/// not loaded and hoped about — an undecodable picture would draw nothing.
fn picture(home: Option<&Path>, username: &str) -> Option<PathBuf> {
    let candidates = home
        .map(|h| h.join(".face"))
        .into_iter()
        .chain((!username.is_empty()).then(|| Path::new("/var/lib/AccountsService/icons").join(username)));
    candidates.into_iter().find(|path| {
        image::ImageReader::open(path)
            .and_then(|r| r.with_guessed_format())
            .ok()
            .and_then(|r| r.into_dimensions().ok())
            .is_some_and(|(w, h)| w > 0 && h > 0 && w <= PICTURE_MAX_SIDE && h <= PICTURE_MAX_SIDE)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(groups: &[&str]) -> Account {
        Account {
            username: "voldemort".into(),
            real_name: None,
            groups: groups.iter().map(|g| g.to_string()).collect(),
            picture: None,
        }
    }

    #[test]
    fn an_account_that_can_act_as_root_says_administrator_and_any_other_says_nothing() {
        for admin in ["wheel", "sudo", "admin"] {
            assert_eq!(account(&["voldemort", "video", admin]).role_line(), Some("Administrator"), "{admin}");
        }
        assert_eq!(account(&["voldemort", "video", "audio", "network"]).role_line(), None);
        assert_eq!(account(&[]).role_line(), None);
    }

    #[test]
    fn the_full_name_is_shown_and_the_login_name_raised_when_there_is_none() {
        let mut a = account(&[]);
        assert_eq!(a.shown_name(), "Voldemort");
        a.real_name = Some("Tom Riddle".into());
        assert_eq!(a.shown_name(), "Tom Riddle");
    }

    #[test]
    fn the_full_name_is_the_gecos_fields_first_part() {
        let line = "voldemort:x:1000:1000:Tom Riddle,Room 7,,:/home/voldemort:/bin/zsh\n";
        assert_eq!(real_name_from_passwd(line).as_deref(), Some("Tom Riddle"));
        assert_eq!(real_name_from_passwd("voldemort:x:1000:1000::/home/voldemort:/bin/zsh"), None);
        assert_eq!(real_name_from_passwd("voldemort:x:1000:1000:,,,:/home/voldemort:/bin/zsh"), None);
        assert_eq!(real_name_from_passwd("not a passwd line"), None);
    }

    /// A picture that is there but will not decode is passed over, not
    /// handed to the renderer, which would draw nothing in its place.
    #[test]
    fn a_face_that_will_not_decode_is_not_the_picture() {
        let dir = std::env::temp_dir().join(format!("hyprforge-account-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".face"), b"not a picture").unwrap();
        assert_eq!(picture(Some(&dir), ""), None);
        // A real one, 2x2, is.
        image::RgbaImage::new(2, 2).save(dir.join(".face.png")).unwrap();
        std::fs::rename(dir.join(".face.png"), dir.join(".face")).unwrap();
        assert_eq!(picture(Some(&dir), ""), Some(dir.join(".face")));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
