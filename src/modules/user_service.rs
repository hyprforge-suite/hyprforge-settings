//! Whether one of this suite's own user services is installed, and starting
//! it: what "Start it" on a page that talks to a daemon of ours needs.
//!
//! **Only this suite's own units.** `systemctl --user start` runs a program,
//! so the name that reaches it is checked first ([`is_own_unit`]): a unit of
//! some other project, or a name with a space or a slash in it, is refused
//! before a process exists. The first user is the display service
//! (`hyprforge-displayd.service`); the Desktop section's Tray is the second.
//!
//! **Every wait is bounded** (`command::TIMEOUT`) and both functions are
//! blocking: they are called inside `spawn_blocking` from a `Task`, never in
//! `update`.
//!
//! **Asking is not the same as being told no.** [`UserUnits::installed`] is
//! `Some(false)` only when systemd answered that it has no such unit; a
//! `systemctl` that could not be run, or did not answer, is `None`, and a page
//! draws no button for `None` any more than for `Some(false)` — but it does
//! not say "not installed" about it either.
//!
//! Tests never touch a real unit: pages hold a `dyn UserUnits`, and the tests
//! put a fake in its place. What is pure here — the argument lists, the
//! reading of `systemctl`'s answer, the name check — is tested as text.

use hyprforge_core::command;
use std::process::Command;

/// The suite's own user services Settings may start. Anything outside this
/// shape is refused; see [`is_own_unit`].
const OWN_PREFIX: &str = "hyprforge-";
const OWN_SUFFIX: &str = ".service";

/// Whether `unit` names one of this suite's own user services:
/// `hyprforge-<name>.service`, letters, digits and dashes only. A name that
/// could be read as an option (`--user` as a unit) or carries a path never
/// matches.
pub(crate) fn is_own_unit(unit: &str) -> bool {
    let Some(name) = unit.strip_prefix(OWN_PREFIX).and_then(|rest| rest.strip_suffix(OWN_SUFFIX)) else {
        return false;
    };
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// What `systemctl --user show -p LoadState --value <unit>` is asked.
pub(crate) fn show_args(unit: &str) -> Vec<String> {
    ["--user", "show", "-p", "LoadState", "--value", unit].iter().map(|s| (*s).to_string()).collect()
}

/// What `systemctl --user start <unit>` is asked.
pub(crate) fn start_args(unit: &str) -> Vec<String> {
    ["--user", "start", unit].iter().map(|s| (*s).to_string()).collect()
}

/// Whether systemd's answer to [`show_args`] says the unit exists: `loaded`
/// is installed; `not-found` is not; anything else (`masked`, `error`, empty,
/// a sentence of its own) is not a claim either way — `None`.
pub(crate) fn installed_from(stdout: &str) -> Option<bool> {
    match stdout.trim() {
        "loaded" => Some(true),
        "not-found" => Some(false),
        _ => None,
    }
}

/// The two questions a page asks about one of the suite's user services.
/// Blocking; call from `spawn_blocking`.
pub(crate) trait UserUnits: Send + Sync {
    /// Whether the unit is installed: `None` when that could not be asked.
    fn installed(&self, unit: &str) -> Option<bool>;
    /// Starts it. The error is `systemctl`'s own words, for the dim config
    /// line and never for the page.
    fn start(&self, unit: &str) -> Result<(), String>;
}

/// The real thing: `systemctl --user`, each call bounded.
pub(crate) struct SystemdUser;

impl UserUnits for SystemdUser {
    fn installed(&self, unit: &str) -> Option<bool> {
        if !is_own_unit(unit) {
            return None;
        }
        let out = command::output(Command::new("systemctl").args(show_args(unit)), command::TIMEOUT).ok()?;
        // `show` answers 0 for a unit it has never heard of, and says so in
        // the value; a failing exit is a `systemctl` that could not answer.
        if !out.status.success() {
            return None;
        }
        installed_from(&String::from_utf8_lossy(&out.stdout))
    }

    fn start(&self, unit: &str) -> Result<(), String> {
        if !is_own_unit(unit) {
            return Err("not one of this suite's own services".to_string());
        }
        match command::output(Command::new("systemctl").args(start_args(unit)), command::TIMEOUT) {
            Ok(out) if out.status.success() => Ok(()),
            Ok(out) => Err(String::from_utf8_lossy(&out.stderr).trim().to_string()),
            // Not starting and not answering are the same problem from here.
            Err(e) => Err(e.to_string()),
        }
    }
}

#[cfg(test)]
pub(crate) mod fake {
    use super::UserUnits;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Answers from what it was given and counts how often it was asked.
    /// Nothing here can reach a real unit.
    pub(crate) struct FakeUnits {
        pub(crate) installed: Option<bool>,
        pub(crate) starts: Result<(), String>,
        pub(crate) asked: AtomicUsize,
        pub(crate) started: AtomicUsize,
    }

    impl FakeUnits {
        pub(crate) fn new(installed: Option<bool>, starts: Result<(), String>) -> Self {
            FakeUnits { installed, starts, asked: AtomicUsize::new(0), started: AtomicUsize::new(0) }
        }
    }

    impl UserUnits for FakeUnits {
        fn installed(&self, _unit: &str) -> Option<bool> {
            self.asked.fetch_add(1, Ordering::SeqCst);
            self.installed
        }

        fn start(&self, _unit: &str) -> Result<(), String> {
            self.started.fetch_add(1, Ordering::SeqCst);
            self.starts.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_suites_own_user_services_are_ever_started() {
        assert!(is_own_unit("hyprforge-displayd.service"));
        assert!(is_own_unit("hyprforge-trayd.service"));
        for refused in [
            "sshd.service",
            "hyprforge-displayd",
            "hyprforge-.service",
            "hyprforge-displayd.service --now",
            "hyprforge-../etc.service",
            "hyprforge-a/b.service",
            "--user",
            "",
        ] {
            assert!(!is_own_unit(refused), "{refused:?} is not one of the suite's units");
        }
    }

    #[test]
    fn a_unit_that_is_not_ours_is_refused_before_a_process_exists() {
        // Both calls answer from the name alone, so this runs nothing.
        assert_eq!(SystemdUser.installed("sshd.service"), None);
        assert!(SystemdUser.start("sshd.service").is_err());
    }

    #[test]
    fn systemds_answer_is_read_as_installed_not_installed_or_not_said() {
        assert_eq!(installed_from("loaded\n"), Some(true));
        assert_eq!(installed_from("not-found\n"), Some(false));
        // `masked`, an empty answer, a sentence: not a claim about whether it exists.
        for unsaid in ["masked\n", "", "error\n", "Failed to connect to bus"] {
            assert_eq!(installed_from(unsaid), None, "{unsaid:?}");
        }
    }

    #[test]
    fn the_commands_are_the_user_instance_and_name_the_unit_last() {
        assert_eq!(show_args("hyprforge-displayd.service"), ["--user", "show", "-p", "LoadState", "--value", "hyprforge-displayd.service"]);
        assert_eq!(start_args("hyprforge-displayd.service"), ["--user", "start", "hyprforge-displayd.service"]);
    }
}
