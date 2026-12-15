//! Behaviour and platform settings — `misc`, `binds`, `xwayland`,
//! `render`, `opengl`, `ecosystem` and `quirks`.
//!
//! The screen is [`super::catalog_screen`], shared with Input. Nothing
//! here is discoverable from the machine, so it offers no pickers beyond
//! what the catalogue itself declares.

use super::catalog_screen::{Catalogued, CatalogScreen};
use hyprforge_core::hlconfig::{Catalog, Settings};
use hyprforge_core::lua_setup::{Placement, SetupError, SetupPlan};
use hyprforge_system::catalog::CATALOG;
use std::path::{Path, PathBuf};

pub type SystemModule = CatalogScreen<System>;

pub struct System;

impl Catalogued for System {
    const SUBJECT: &'static str = "system settings";
    const STORE: &'static str = "system.toml";

    fn catalog() -> &'static Catalog {
        &CATALOG
    }

    fn require_line() -> &'static str {
        hyprforge_system::setup::REQUIRE_LINE
    }

    fn placement() -> Placement {
        hyprforge_system::setup::PLACEMENT
    }

    fn toml_path() -> PathBuf {
        hyprforge_core::paths::hyprforge_config_dir().join("system.toml")
    }

    fn lua_path() -> PathBuf {
        hyprforge_core::paths::hypr_hyprforge_dir().join("system.lua")
    }

    fn generate(settings: &Settings) -> String {
        hyprforge_system::apply::generate(settings)
    }

    fn apply(lua_path: &Path, settings: &Settings) -> Result<(), String> {
        hyprforge_system::apply::apply(lua_path, settings).map_err(|e| e.to_string())
    }

    fn install(hyprland_lua: &Path) -> Result<SetupPlan, SetupError> {
        hyprforge_system::setup::install(hyprland_lua)
    }

    fn elsewhere() -> &'static [&'static str] {
        ON_SHARING
    }
}

/// 8-bit screen capture, drawn on Sharing beside the slower capture path —
/// both are "try this if sharing misbehaves" — and not on Advanced (the
/// owner's call, 2026-12-14). Still stored in `system.toml` and written by
/// this module.
pub(crate) const SCREENCOPY_8BIT: &str = "misc:screencopy_force_8b";

/// Every key of this catalogue that Sharing draws.
pub(crate) const ON_SHARING: &[&str] = &[SCREENCOPY_8BIT];

#[cfg(test)]
mod tests {
    //! Advanced is the same screen as Keyboard and mouse under another
    //! catalogue, and it now stages: what it must not do is write the whole of
    //! `system.toml` from an old draft over what Set up added in between.
    use super::*;
    use super::super::catalog_screen::Message;
    use crate::module::SettingsModule;
    use hyprforge_core::hlconfig::{storage, Value};
    use hyprforge_core::lua_setup::{HyprConfig, SetupPlan};
    use hyprforge_ui::theme::FontScale;

    fn with_temp<T>(f: impl FnOnce(&mut SystemModule) -> T) -> T {
        hyprforge_ui::density::init(hyprforge_ui::density::Density::Comfortable);
        crate::modules::with_temp_env(|_| {
            let (mut m, _) = SystemModule::new();
            m.config = HyprConfig::Lua(PathBuf::from("hyprland.lua"));
            m.setup_plan = SetupPlan::AlreadyPresent;
            f(&mut m)
        })
    }

    fn on_disk() -> Settings {
        storage::load(&System::toml_path()).unwrap()
    }

    fn apply(m: &mut SystemModule) {
        let _ = m.update(Message::ApplyDrafts);
        let _ = m.update(Message::Reloaded(Ok(())));
    }

    /// Set up's lock-restore item writes `system.toml` and then tells the page.
    /// With a change waiting on Advanced, the page's next Apply used to write
    /// the whole file from its own draft and drop what Set up had added.
    #[test]
    fn a_set_up_write_survives_a_later_advanced_apply() {
        with_temp(|m| {
            let _ = m.update(Message::Set("misc:focus_on_activate", Value::Bool(true)));
            let mut file = on_disk();
            file.set("misc:mouse_move_focuses_monitor", Value::Bool(false));
            storage::save(&System::toml_path(), &file).unwrap();
            m.reload_store();
            assert_eq!(m.settings().get("misc:mouse_move_focuses_monitor"), Some(&Value::Bool(false)), "Set up's key is in the page");
            assert_eq!(m.settings().get("misc:focus_on_activate"), Some(&Value::Bool(true)), "and so is the page's own change");
            assert!(m.pending().is_some(), "which still waits");
            apply(m);
            let saved = on_disk();
            assert_eq!(saved.get("misc:mouse_move_focuses_monitor"), Some(&Value::Bool(false)), "Set up's write survived");
            assert_eq!(saved.get("misc:focus_on_activate"), Some(&Value::Bool(true)));
        });
    }

    #[test]
    fn a_reload_withdraws_an_undo_offer_whose_previous_is_no_longer_the_file() {
        with_temp(|m| {
            let _ = m.update(Message::Set("misc:focus_on_activate", Value::Bool(true)));
            apply(m);
            assert!(m.applied().is_some());
            m.reload_store();
            assert!(m.applied().is_none());
        });
    }

    #[test]
    fn advanced_holds_a_switch_until_apply() {
        with_temp(|m| {
            let task = m.update(Message::Set("misc:focus_on_activate", Value::Bool(true)));
            assert_eq!(task.units(), 0);
            assert!(on_disk().is_empty(), "nothing is written when a switch is touched");
            apply(m);
            assert_eq!(on_disk().get("misc:focus_on_activate"), Some(&Value::Bool(true)));
        });
    }

    #[test]
    fn advanced_keeps_its_body_its_filter_and_its_header_import() {
        with_temp(|m| {
            assert!(m.header_actions(FontScale::default()).is_some(), "Import from Hyprland is in its header");
            let says = |m: &SystemModule, text: &str| {
                iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1100.0, 900.0), m.view(FontScale::default()))
                    .find(text)
                    .is_ok()
            };
            assert!(says(m, "Let apps take focus"), "its categories and rows are drawn");
            let _ = m.update(Message::FilterChanged("no such option anywhere".into()));
            assert!(!says(m, "Let apps take focus"), "and its filter field still narrows them");
        });
    }

    /// An unreadable file hides the bar and offers nothing to apply; what was
    /// waiting is kept, and is back — on top of the file — when it reads again.
    #[test]
    fn changes_waiting_are_kept_hidden_while_the_file_cannot_be_read_and_return_when_it_can() {
        with_temp(|m| {
            let _ = m.update(Message::Set("misc:focus_on_activate", Value::Bool(true)));
            let _ = m.update(Message::DraftChanged("misc:focus_on_activate", "true".into()));
            let path = System::toml_path();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "= = =").unwrap();
            m.reload_store();
            assert!(m.pending().is_none(), "no bar over the unreadable row");
            assert_eq!(m.update(Message::ApplyDrafts).units(), 0);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "= = =", "nothing written over it");
            std::fs::write(&path, "\"misc:mouse_move_focuses_monitor\" = false\n").unwrap();
            m.reload_store();
            assert!(m.pending().is_some(), "the change is back");
            assert_eq!(m.settings().get("misc:mouse_move_focuses_monitor"), Some(&Value::Bool(false)));
            assert_eq!(m.settings().get("misc:focus_on_activate"), Some(&Value::Bool(true)));
        });
    }

    /// Set up writes while an Apply waits for Hyprland. The reload is held and
    /// taken after the answer, so the answer does not put `applied` back to what
    /// was written without Set up's key — and a Discard and a later Apply do not
    /// write the file without it.
    #[test]
    fn a_set_up_write_arriving_while_an_apply_waits_is_still_on_disk_after_a_discard_and_another_apply() {
        with_temp(|m| {
            let _ = m.update(Message::Set("misc:focus_on_activate", Value::Bool(true)));
            let _ = m.update(Message::ApplyDrafts);
            let mut file = on_disk();
            file.set("misc:mouse_move_focuses_monitor", Value::Bool(false));
            storage::save(&System::toml_path(), &file).unwrap();
            m.reload_store();
            let _ = m.update(Message::Reloaded(Ok(())));
            assert_eq!(m.staged.applied().get("misc:mouse_move_focuses_monitor"), Some(&Value::Bool(false)), "stored includes it");
            let _ = m.update(Message::DiscardDrafts);
            let _ = m.update(Message::Set("misc:always_follow_on_dnd", Value::Bool(false)));
            apply(m);
            let saved = on_disk();
            assert_eq!(saved.get("misc:mouse_move_focuses_monitor"), Some(&Value::Bool(false)), "Set up's key is still on disk");
            assert_eq!(saved.get("misc:focus_on_activate"), Some(&Value::Bool(true)));
            assert_eq!(saved.get("misc:always_follow_on_dnd"), Some(&Value::Bool(false)));
        });
    }

    #[test]
    fn the_same_while_an_undo_waits() {
        with_temp(|m| {
            let _ = m.update(Message::Set("misc:focus_on_activate", Value::Bool(true)));
            apply(m);
            let _ = m.update(Message::Undo);
            let mut file = on_disk();
            file.set("misc:mouse_move_focuses_monitor", Value::Bool(false));
            storage::save(&System::toml_path(), &file).unwrap();
            m.reload_store();
            let _ = m.update(Message::Reloaded(Ok(())));
            let _ = m.update(Message::DiscardDrafts);
            let _ = m.update(Message::Set("misc:always_follow_on_dnd", Value::Bool(false)));
            apply(m);
            let saved = on_disk();
            assert_eq!(saved.get("misc:mouse_move_focuses_monitor"), Some(&Value::Bool(false)));
            assert!(saved.get("misc:focus_on_activate").is_none(), "the Undo took");
            assert_eq!(saved.get("misc:always_follow_on_dnd"), Some(&Value::Bool(false)));
        });
    }

    /// The file is made unreadable while an Apply waits, and Hyprland refuses:
    /// the put-back does not write over what cannot be read.
    #[test]
    fn a_file_made_unreadable_during_the_write_is_not_written_over_by_the_put_back() {
        with_temp(|m| {
            let _ = m.update(Message::Set("misc:focus_on_activate", Value::Bool(true)));
            let _ = m.update(Message::ApplyDrafts);
            std::fs::write(System::toml_path(), "= = =").unwrap();
            m.reload_store();
            let _ = m.update(Message::Reloaded(Err("refused".into())));
            assert_eq!(std::fs::read_to_string(System::toml_path()).unwrap(), "= = =", "untouched");
            assert!(m.store_unreadable.is_some(), "and the page says it cannot be read");
        });
    }

    /// An unreadable file's row has no Undo bar over it.
    #[test]
    fn an_unreadable_file_withdraws_the_undo_offer() {
        with_temp(|m| {
            let _ = m.update(Message::Set("misc:focus_on_activate", Value::Bool(true)));
            apply(m);
            assert!(m.applied().is_some());
            std::fs::write(System::toml_path(), "= = =").unwrap();
            m.reload_store();
            assert!(m.applied().is_none());
        });
    }
}
