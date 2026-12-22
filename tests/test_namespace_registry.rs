//! Registrations live in `registry.toml`. `[namespaces]` entries in the user's
//! `config.toml` keep working, and the next change moves them there.
//! Own binary: config/state paths are process-wide lazies.

use pitchfork_cli::extra_configs;
use pitchfork_cli::namespace_registry;
use pitchfork_cli::pitchfork_toml::PitchforkToml;

#[test]
fn registrations_leave_the_user_config_alone() {
    let tmp = tempfile::TempDir::new().unwrap();
    let root = extra_configs::normalize(tmp.path());
    let cfg = root.join("cfg");
    for dir in ["cfg", "state", "hand", "app", "web"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    // SAFETY: the only test in this binary.
    unsafe {
        std::env::set_var("PITCHFORK_CONFIG_DIR", &cfg);
        std::env::set_var("PITCHFORK_STATE_DIR", root.join("state"));
        std::env::set_var("PITCHFORK_HOSTS_FILE", root.join("hosts"));
    }
    let config = cfg.join("config.toml");
    let registry = cfg.join("registry.toml");
    let hand = root.join("hand").display().to_string();
    let written = format!(
        "# mine\n\n[slugs.first]\ndir = {hand:?}\n\n# between\n\n[namespaces.hand]\ndir = {hand:?}\n\n# about slugs\n[slugs.other]\ndir = {hand:?}\n"
    );
    std::fs::write(&config, &written).unwrap();
    let read_config = || std::fs::read_to_string(&config).unwrap();
    let names = || {
        let mut names: Vec<String> = PitchforkToml::read_global_namespaces()
            .into_keys()
            .collect();
        names.sort();
        names
    };

    // Reading, and a change that is refused, leave the user config as it was.
    assert_eq!(names(), ["hand"]);
    extra_configs::add("hand", &root.join("app"), &root.join("other.toml"), None).unwrap_err();
    assert_eq!(read_config(), written);

    // `config add` moves what the user config declares, keeping the rest of it.
    let generated = root.join("app/generated.toml");
    std::fs::write(&generated, "[daemons.web]\nrun = \"true\"\n").unwrap();
    assert!(
        extra_configs::add("app", &root.join("app"), &generated, Some(("shop", false))).unwrap()
    );
    let moved = read_config();
    assert!(!moved.contains("namespaces"), "{moved}");
    assert!(moved.starts_with("# mine\n"), "{moved}");
    assert!(moved.contains("# about slugs\n[slugs.other]"), "{moved}");
    let at = |text| moved.find(text).unwrap();
    assert!(
        at("[slugs.first]") < at("# between") && at("# between") < at("[slugs.other]"),
        "{moved}"
    );
    let untouched = || assert_eq!(read_config(), moved);
    assert_eq!(names(), ["app", "hand"]);
    assert!(
        std::fs::read_to_string(&registry)
            .unwrap()
            .contains("[namespaces.hand]")
    );
    let listed = extra_configs::entries();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].config, std::slice::from_ref(&generated));
    assert_eq!(listed[0].label.as_deref(), Some("shop"));

    // A long-lived process sees another one rename the registration, though
    // none of the config files it reads changed.
    let ids = || -> Vec<String> {
        PitchforkToml::all_merged_from(&root.join("app"))
            .unwrap()
            .daemons
            .keys()
            .map(|id| id.qualified())
            .collect()
    };
    assert_eq!(ids(), ["app/web"]);
    let original = std::fs::read_to_string(&registry).unwrap();
    std::fs::write(
        &registry,
        original.replace("[namespaces.app]", "[namespaces.renamed]"),
    )
    .unwrap();
    assert_eq!(ids(), ["renamed/web"]);
    std::fs::write(&registry, original).unwrap();

    // `config remove`
    assert_eq!(
        extra_configs::remove(&generated).unwrap().as_deref(),
        Some("app")
    );
    assert!(extra_configs::entries().is_empty());
    untouched();

    // The web UI's add and remove.
    PitchforkToml::register_namespace("web", &root.join("web").to_string_lossy()).unwrap();
    assert_eq!(names(), ["app", "hand", "web"]);
    assert!(PitchforkToml::remove_namespace("web").unwrap());
    assert_eq!(names(), ["app", "hand"]);
    untouched();

    // `clean --prune`
    std::fs::remove_dir_all(root.join("app")).unwrap();
    let report = PitchforkToml::prune_stale_registrations(&Default::default(), &[]).unwrap();
    assert_eq!(report.namespaces, ["app"]);
    assert_eq!(names(), ["hand"]);
    untouched();

    // A stale hand-written entry is pruned without taking the live registry
    // entry it was hiding, or the slugs of that name.
    std::fs::write(
        &config,
        format!(
            "{moved}[namespaces.both]\ndir = {:?}\n\n[slugs.both]\nnamespace = \"both\"\n",
            root.join("gone").display().to_string()
        ),
    )
    .unwrap();
    let live = std::fs::read_to_string(&registry).unwrap();
    std::fs::write(
        &registry,
        format!(
            "{live}[namespaces.both]\ndir = {:?}\n",
            root.join("web").display().to_string()
        ),
    )
    .unwrap();
    let report = PitchforkToml::prune_stale_registrations(&Default::default(), &[]).unwrap();
    assert!(report.namespaces.is_empty() && report.slugs.is_empty());
    assert_eq!(names(), ["both", "hand"]);
    assert_eq!(
        PitchforkToml::read_global_namespaces()["both"].dir,
        root.join("web")
    );
    std::fs::write(&config, &moved).unwrap();
    std::fs::write(&registry, live).unwrap();

    // The registry wins even once its directory is gone, so what is in effect
    // does not change with the filesystem.
    std::fs::write(
        &config,
        format!("{moved}[namespaces.both]\ndir = {hand:?}\n"),
    )
    .unwrap();
    let live = std::fs::read_to_string(&registry).unwrap();
    let absent = root.join("absent");
    std::fs::write(
        &registry,
        format!(
            "{live}[namespaces.both]\ndir = {:?}\n",
            absent.display().to_string()
        ),
    )
    .unwrap();
    assert_eq!(PitchforkToml::read_global_namespaces()["both"].dir, absent);
    std::fs::write(&config, &moved).unwrap();
    std::fs::write(&registry, live).unwrap();

    // Replacing a stale hand-written entry keeps the attachments of the live
    // registry entry it was hiding.
    std::fs::write(
        &config,
        format!(
            "{moved}[namespaces.both]\ndir = {:?}\n",
            root.join("gone").display().to_string()
        ),
    )
    .unwrap();
    let live = std::fs::read_to_string(&registry).unwrap();
    let earlier = root.join("web/earlier.toml");
    std::fs::write(
        &registry,
        format!(
            "{live}[namespaces.both]\ndir = {:?}\nconfig = [{:?}]\n",
            root.join("web").display().to_string(),
            earlier.display().to_string()
        ),
    )
    .unwrap();
    let later = root.join("web/later.toml");
    assert!(extra_configs::add("both", &root.join("web"), &later, None).unwrap());
    assert_eq!(
        PitchforkToml::read_global_namespaces()["both"].config,
        [earlier, later]
    );
    std::fs::write(&config, &moved).unwrap();
    std::fs::write(&registry, live).unwrap();

    // `proxy add` records the slug in the user config, and the namespace it
    // has to register in the registry.
    PitchforkToml::add_slug_with_namespace("api", Some("fresh"), None, None).unwrap();
    assert_eq!(names(), ["fresh", "hand"]);
    let text = std::fs::read_to_string(&config).unwrap();
    assert!(text.contains("[slugs.api]"), "{text}");
    assert!(!text.contains("namespaces.fresh"), "{text}");
    assert!(
        std::fs::read_to_string(&registry)
            .unwrap()
            .contains("[namespaces.fresh]")
    );

    // An entry written by hand afterwards can be removed like any other.
    std::fs::write(
        &config,
        format!("{}[namespaces.again]\ndir = {hand:?}\n", read_config()),
    )
    .unwrap();
    assert!(PitchforkToml::remove_namespace("again").unwrap());
    assert!(PitchforkToml::remove_namespace("hand").unwrap());
    assert_eq!(names(), ["fresh"]);
    assert!(!read_config().contains("namespaces"));

    // A user config that cannot be written keeps its entries: other changes
    // still work, and one it would undo is refused.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let before = read_config();
        let pinned = format!("{before}[namespaces.pinned]\ndir = {hand:?}\n");
        std::fs::write(&config, &pinned).unwrap();
        let mode = |mode| {
            std::fs::set_permissions(&config, std::fs::Permissions::from_mode(mode)).unwrap()
        };
        mode(0o400);
        // Root writes it regardless, leaving nothing to check.
        if std::fs::OpenOptions::new()
            .write(true)
            .open(&config)
            .is_err()
        {
            PitchforkToml::register_namespace("web", &root.join("web").to_string_lossy()).unwrap();
            PitchforkToml::remove_namespace("pinned").unwrap_err();
            assert_eq!(read_config(), pinned);
            assert_eq!(names(), ["fresh", "pinned", "web"]);
            assert!(PitchforkToml::remove_namespace("web").unwrap());

            // A refused removal must not uncover the user config's entry
            // behind the registry's.
            let web = root.join("web");
            PitchforkToml::register_namespace("pinned", &web.to_string_lossy()).unwrap();
            PitchforkToml::remove_namespace("pinned").unwrap_err();
            assert_eq!(PitchforkToml::read_global_namespaces()["pinned"].dir, web);
        }
        mode(0o600);
        std::fs::write(&config, before).unwrap();
        PitchforkToml::remove_namespace("pinned").unwrap();
        assert_eq!(names(), ["fresh"]);
    }

    // An unreadable user config leaves the registry in effect.
    std::fs::write(
        &registry,
        "[namespaces.fresh]\ndir = \"/fresh\"\nconfig = [\"a.toml\"]\n",
    )
    .unwrap();
    assert_eq!(extra_configs::entries().len(), 1);
    std::fs::write(&config, "[namespaces.fresh\n").unwrap();
    assert_eq!(names(), ["fresh"]);
    assert_eq!(extra_configs::entries().len(), 1);

    // A read that failed is retried: restoring permission changes neither the
    // modification time nor the size.
    #[cfg(unix)]
    let mine = "[namespaces.mine]\ndir = \"/mine\"\nconfig = [\"b.toml\"]\n";
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |mode| {
            std::fs::set_permissions(&config, std::fs::Permissions::from_mode(mode)).unwrap()
        };
        std::fs::write(&config, mine).unwrap();
        mode(0o000);
        // Root reads the file regardless, leaving nothing to retry.
        if std::fs::read_to_string(&config).is_err() {
            assert_eq!(extra_configs::entries().len(), 1);
        }
        mode(0o600);
        assert_eq!(extra_configs::entries().len(), 2);
    }

    std::fs::write(&config, "").unwrap();

    // A registry that cannot be parsed is an error to the scan that deletes
    // what it does not find, not an empty registry.
    namespace_registry::try_merged().unwrap();
    let good = std::fs::read_to_string(&registry).unwrap();
    std::fs::write(&registry, "[namespaces.fresh\n").unwrap();
    namespace_registry::try_merged().unwrap_err();
    // Everything else carries on without the registry.
    PitchforkToml::all_merged_all_namespaces_blocking().unwrap();
    std::fs::write(&registry, good).unwrap();

    // A user config behind a directory that denies access has no metadata, but
    // is not missing.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let private = root.join("private");
        std::fs::create_dir(&private).unwrap();
        std::fs::write(private.join("config.toml"), mine).unwrap();
        std::fs::remove_file(&config).unwrap();
        std::os::unix::fs::symlink(private.join("config.toml"), &config).unwrap();
        assert_eq!(extra_configs::entries().len(), 2);
        let mode = |mode| {
            std::fs::set_permissions(&private, std::fs::Permissions::from_mode(mode)).unwrap()
        };
        mode(0o000);
        if std::fs::read_to_string(&config).is_err() {
            assert_eq!(extra_configs::entries().len(), 1);
            assert_eq!(names(), ["fresh"]);
        }
        mode(0o700);
        assert_eq!(extra_configs::entries().len(), 2);
    }
}
