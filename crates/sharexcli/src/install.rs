//! Finding the launcher of the ShareX beside this program.
//!
//! What is relative to the install is relative to the launcher (`sharex-launcher`), not to the program in its slot.
//! The launcher tells the app where it is; `sharexcli` is started directly, so it has to look.

#[cfg(unix)]
use std::path::{Path, PathBuf};

/// The launcher of the install `executable` (a resolved path) belongs to: beside it, or above its `slot_a`/`slot_b`.
#[cfg(unix)]
fn own_launcher(executable: &Path) -> Option<PathBuf> {
    let is_file = |path: &Path| std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file());
    let folder = executable.parent()?;
    let beside = folder.join("sharex-launcher");
    if is_file(&beside) {
        return Some(beside);
    }
    folder.ancestors().find_map(|slot| {
        let name = slot.file_name()?.to_str()?;
        if name != "slot_a" && name != "slot_b" {
            return None;
        }
        let root = slot.parent()?;
        let launcher = root.join("sharex-launcher");
        (is_file(&launcher) && root.join("slots.json").is_file()).then_some(launcher)
    })
}

/// The launcher the installer recorded beside the slots `executable` runs from: an install with any `PREFIX` under
/// `~/.local` keeps them away from the launcher.
#[cfg(unix)]
fn recorded_launcher(executable: &Path) -> Option<PathBuf> {
    executable.ancestors().find_map(|slot| {
        let name = slot.file_name()?.to_str()?;
        if name != "slot_a" && name != "slot_b" {
            return None;
        }
        let record = std::fs::read_to_string(slot.parent()?.join("launcher-path")).ok()?;
        let launcher = PathBuf::from(record.trim_end_matches(['\n', '\r']));
        // The launcher must name the same slots, or the record is left over from another install.
        (launcher.is_absolute() && launcher.is_file() && runs_from_slots_of(executable, &launcher)).then_some(launcher)
    })
}

/// The launcher of an install under `~/.local` (`install-linux.sh`), which keeps the slots in another folder, when
/// `executable` runs from its slots.
#[cfg(unix)]
fn local_install_launcher(executable: &Path, home: &Path) -> Option<PathBuf> {
    let launcher = home.join(".local/lib/sharex/app/sharex-launcher");
    (launcher.is_file() && runs_from_slots_of(executable, &launcher)).then_some(launcher)
}

/// Whether `executable` runs from the slots of `launcher`, which `slot-root` beside it names.
#[cfg(unix)]
fn runs_from_slots_of(executable: &Path, launcher: &Path) -> bool {
    let Some(folder) = launcher.parent() else { return false };
    let Ok(root) = std::fs::read_to_string(folder.join("slot-root")) else { return false };
    let root = Path::new(root.trim_end_matches(['\n', '\r']));
    root.is_absolute() && root.canonicalize().is_ok_and(|root| executable.starts_with(root))
}

/// Sets `SHAREX_LAUNCHER_PATH` to this install's launcher, and drops one inherited from another install (a ShareX
/// that started the calling program). Windows finds the launcher of a portable zip in `sharex-core`.
///
/// # Safety
///
/// Changes the environment: call it first thing in `main`, before any other thread exists.
pub unsafe fn point_at_own_launcher() {
    #[cfg(unix)]
    {
        use sharex_core::paths::LAUNCHER_PATH_ENV;
        let Ok(executable) = std::env::current_exe().and_then(|p| p.canonicalize()) else { return };
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let found = own_launcher(&executable)
            .or_else(|| recorded_launcher(&executable))
            .or_else(|| home.and_then(|h| local_install_launcher(&executable, &h)));
        match found {
            // SAFETY: the caller has not started a thread yet.
            Some(launcher) => unsafe { std::env::set_var(LAUNCHER_PATH_ENV, launcher) },
            None => {
                let inherited = std::env::var_os(LAUNCHER_PATH_ENV).map(PathBuf::from);
                if inherited.is_some_and(|l| !runs_from_slots_of(&executable, &l)) {
                    // SAFETY: as above.
                    unsafe { std::env::remove_var(LAUNCHER_PATH_ENV) }
                }
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn the_launcher_is_found_beside_the_program_or_above_its_slot() {
        let root = std::env::temp_dir().join(format!("sharexcli-install-{}", std::process::id()));
        let app = root.join("slot_b").join("ShareX-linux").join("app");
        std::fs::create_dir_all(&app).expect("the slot");
        let executable = app.join("sharexcli");
        assert_eq!(own_launcher(&executable), None);
        std::fs::write(root.join("sharex-launcher"), b"launcher").expect("the launcher");
        // Without the slot state this is not a folder of the launcher's.
        assert_eq!(own_launcher(&executable), None);
        std::fs::write(root.join("slots.json"), b"{}").expect("the state");
        assert_eq!(own_launcher(&executable), Some(root.join("sharex-launcher")));
        assert_eq!(own_launcher(&root.join("sharexcli")), Some(root.join("sharex-launcher")));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_custom_prefix_is_found_through_the_record_beside_its_slots() {
        let root = std::env::temp_dir().join(format!("sharexcli-custom-prefix-{}", std::process::id()));
        let app = root.join(".local/opt/sharex/lib/sharex/app");
        let slots = root.join(".local/share/sharex/updater");
        std::fs::create_dir_all(&app).expect("the app folder");
        std::fs::create_dir_all(slots.join("slot_a")).expect("the slot");
        let slots = slots.canonicalize().expect("a real path");
        let executable = slots.join("slot_a/sharexcli");
        std::fs::write(app.join("sharex-launcher"), b"launcher").expect("the launcher");
        std::fs::write(app.join("slot-root"), format!("{}\n", slots.display())).expect("the slot root");
        assert_eq!(recorded_launcher(&executable), None);
        std::fs::write(slots.join("launcher-path"), format!("{}\n", app.join("sharex-launcher").display()))
            .expect("the record");
        assert_eq!(recorded_launcher(&executable), Some(app.join("sharex-launcher")));
        // A record that points at an install with other slots is not used.
        std::fs::write(app.join("slot-root"), format!("{}\n", app.display())).expect("another slot root");
        assert_eq!(recorded_launcher(&executable), None);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_local_install_is_found_from_its_separate_slot_folder() {
        let root = std::env::temp_dir().join(format!("sharexcli-local-install-{}", std::process::id()));
        let app = root.join(".local/lib/sharex/app");
        let slots = root.join(".local/share/sharex/updater");
        std::fs::create_dir_all(&app).expect("the app folder");
        std::fs::create_dir_all(slots.join("slot_a")).expect("the slot");
        let executable = slots.canonicalize().expect("a real path").join("slot_a/sharexcli");
        std::fs::write(app.join("sharex-launcher"), b"launcher").expect("the launcher");
        assert_eq!(local_install_launcher(&executable, &root), None);
        std::fs::write(app.join("slot-root"), format!("{}\n", slots.display())).expect("the slot root");
        assert_eq!(local_install_launcher(&executable, &root), Some(app.join("sharex-launcher")));
        assert_eq!(local_install_launcher(&root.join("elsewhere/sharexcli"), &root), None);
        std::fs::remove_dir_all(&root).ok();
    }
}
