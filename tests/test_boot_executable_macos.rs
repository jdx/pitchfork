//! Plist registration only, never launchctl or a supervisor.
#![cfg(target_os = "macos")]

use pitchfork_cli::boot_manager::BootManager;
use std::os::unix::fs::symlink;

#[test]
fn stable_boot_plist_preserves_local_policy() {
    // HOME cannot relocate /Library/LaunchDaemons. Never run this as root.
    assert!(
        !nix::unistd::Uid::effective().is_root(),
        "run this test as non-root"
    );
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let stable = home.join("stable pitchfork");
    symlink(std::env::current_exe().unwrap(), &stable).unwrap();
    // SAFETY: the only test in this binary owns its environment and lazies.
    unsafe {
        std::env::set_var("HOME", home);
        std::env::set_var("PITCHFORK_CONFIG_DIR", home);
        std::env::set_var("PITCHFORK_BOOT_EXECUTABLE", &stable);
        // Any accidental attempt to invoke launchctl must fail, not go live.
        std::env::set_var("PATH", home);
    }
    std::env::set_current_dir(home).unwrap();
    let manager = BootManager::new().unwrap();
    // refresh writes only the user fixture. enable also checks real system
    // registrations, which may legitimately exist on the machine running this.
    manager.refresh().unwrap();
    let file = home.join("Library/LaunchAgents/pitchfork.plist");
    let mut plist = plist::Value::from_file(&file).unwrap();
    assert_eq!(
        plist.as_dictionary().unwrap()["ProgramArguments"]
            .as_array()
            .unwrap()[0]
            .as_string(),
        stable.to_str()
    );
    let dict = plist.as_dictionary_mut().unwrap();
    assert_eq!(dict["ProcessType"].as_string(), Some("Interactive"));

    // `enable` on a registration from an older version keeps custom keys.
    dict.remove("ProcessType");
    dict.insert("ExitTimeOut".into(), plist::Value::Integer(240.into()));
    plist.to_file_xml(&file).unwrap();
    manager.refresh().unwrap();
    let mut plist = plist::Value::from_file(&file).unwrap();
    let dict = plist.as_dictionary_mut().unwrap();
    assert_eq!(dict["ProcessType"].as_string(), Some("Interactive"));
    assert_eq!(dict["ExitTimeOut"].as_signed_integer(), Some(240));

    // A registration from an older version gets the key on self-repair, which
    // waits for whoever else is changing the registration and keeps the result.
    dict.remove("ProcessType");
    plist.to_file_xml(&file).unwrap();
    assert!(!manager.is_current_level_up_to_date().unwrap());
    let lock = std::fs::File::open(file.parent().unwrap()).unwrap();
    lock.lock().unwrap();
    std::thread::scope(|scope| {
        let repair = scope.spawn(|| manager.check_and_reregister_if_stale());
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(!repair.is_finished());
        let mut newer = plist::Value::from_file(&file).unwrap();
        newer
            .as_dictionary_mut()
            .unwrap()
            .insert("ExitTimeOut".into(), plist::Value::Integer(99.into()));
        newer.to_file_xml(&file).unwrap();
        drop(lock);
    });
    // The repair replaces the file whole, keeping its mode and leaving nothing
    // beside it.
    assert_eq!(
        std::fs::read_dir(file.parent().unwrap()).unwrap().count(),
        1
    );
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::process::Command;
    // A group other than the one a new file in the directory would get, if the
    // user running this has one.
    let inherited = std::fs::metadata(file.parent().unwrap()).unwrap().gid();
    let groups = Command::new("/usr/bin/id").arg("-G").output().unwrap();
    let group = String::from_utf8(groups.stdout)
        .unwrap()
        .split_whitespace()
        .map(|gid| gid.parse::<u32>().unwrap())
        .find(|gid| *gid != inherited)
        .unwrap_or(inherited);
    std::os::unix::fs::chown(&file, None, Some(group)).unwrap();
    let acl = Command::new("/bin/chmod")
        .args(["+a", "user:nobody deny read"])
        .arg(&file)
        .status()
        .unwrap();
    assert!(acl.success());
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    let mut older = plist::Value::from_file(&file).unwrap();
    older.as_dictionary_mut().unwrap().remove("ProcessType");
    older.to_file_xml(&file).unwrap();
    // A copy left by an interrupted repair does not stop the next one.
    let leftover = file.with_extension("plist.pitchfork-tmp");
    std::fs::write(&leftover, "partial").unwrap();
    manager.check_and_reregister_if_stale();
    assert!(!leftover.exists());
    assert!(manager.is_current_level_up_to_date().unwrap());
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(std::fs::metadata(&file).unwrap().gid(), group);
    let listing = Command::new("/bin/ls")
        .arg("-le")
        .arg(&file)
        .output()
        .unwrap();
    let listing = String::from_utf8_lossy(&listing.stdout);
    assert!(listing.contains("nobody deny read"), "{listing}");
    // A read-only registration is repaired too, and stays read-only.
    let mut older = plist::Value::from_file(&file).unwrap();
    older.as_dictionary_mut().unwrap().remove("ProcessType");
    older.to_file_xml(&file).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o400)).unwrap();
    manager.check_and_reregister_if_stale();
    assert!(manager.is_current_level_up_to_date().unwrap());
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o400
    );
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    let repaired_in_place = plist::Value::from_file(&file).unwrap();
    assert_eq!(
        repaired_in_place.as_dictionary().unwrap()["ExitTimeOut"].as_signed_integer(),
        Some(99)
    );
    assert!(manager.is_current_level_up_to_date().unwrap());
    let mut plist = plist::Value::from_file(&file).unwrap();
    let dict = plist.as_dictionary_mut().unwrap();
    assert_eq!(dict["ProcessType"].as_string(), Some("Interactive"));

    dict.insert(
        "ProcessType".into(),
        plist::Value::String("Standard".into()),
    );
    dict.insert("KeepAlive".into(), plist::Value::Boolean(true));
    dict.insert("ExitTimeOut".into(), plist::Value::Integer(240.into()));
    plist.to_file_xml(&file).unwrap();
    let with_policy = std::fs::read(&file).unwrap();
    manager.check_and_reregister_if_stale();
    assert_eq!(std::fs::read(&file).unwrap(), with_policy);
    std::fs::remove_file(&stable).unwrap();
    symlink("/bin/sh", &stable).unwrap();
    manager.check_and_reregister_if_stale();
    assert!(manager.is_current_level_up_to_date().unwrap());
    assert_eq!(std::fs::read(&file).unwrap(), with_policy);

    // Stale registrations are repaired to the configured spelling.
    plist
        .as_dictionary_mut()
        .unwrap()
        .get_mut("ProgramArguments")
        .unwrap()
        .as_array_mut()
        .unwrap()[0] = plist::Value::String("/missing/pitchfork".into());
    plist.to_file_xml(&file).unwrap();
    assert!(!manager.is_current_level_up_to_date().unwrap());
    manager.check_and_reregister_if_stale();
    let repaired = plist::Value::from_file(&file).unwrap();
    assert_eq!(
        repaired.as_dictionary().unwrap()["ProgramArguments"]
            .as_array()
            .unwrap()[0]
            .as_string(),
        stable.to_str()
    );
    // The rewrite keeps the launchd policy set on the registration.
    assert_eq!(
        repaired.as_dictionary().unwrap()["ProcessType"].as_string(),
        Some("Standard")
    );
    assert_eq!(
        repaired.as_dictionary().unwrap()["KeepAlive"].as_boolean(),
        Some(true)
    );

    // A disappeared explicit target fails closed, even on an existing manager.
    std::fs::remove_file(&stable).unwrap();
    let before = std::fs::read(&file).unwrap();
    assert!(
        manager
            .refresh()
            .unwrap_err()
            .to_string()
            .contains("settings.boot.executable")
    );
    manager.check_and_reregister_if_stale();
    assert_eq!(std::fs::read(&file).unwrap(), before);
}
