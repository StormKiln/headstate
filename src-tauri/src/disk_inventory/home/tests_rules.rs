use super::model::Command;
use super::rules::*;
use std::{collections::BTreeMap, path::Path};

const OSES: [Os; 3] = [Os::Macos, Os::Linux, Os::Windows];

fn home() -> &'static Path {
    Path::new("/h")
}
fn table(os: Os) -> Rules {
    rules(os, home(), &BTreeMap::new(), &[])
}
fn find<'a>(r: &'a Rules, id: &str) -> &'a CategoryDef {
    r.categories
        .iter()
        .find(|c| c.id == id)
        .unwrap_or_else(|| panic!("no category {id}"))
}
fn commands(r: &Rules) -> Vec<&Command> {
    r.categories
        .iter()
        .flat_map(|c| &c.guidance.commands)
        .collect()
}

#[test]
fn every_rule_names_an_existing_category_and_ids_are_unique() {
    for os in OSES {
        let r = table(os);
        assert!(!r.rules.is_empty(), "{os:?}");
        let mut ids: Vec<_> = r.categories.iter().map(|c| c.id).collect();
        ids.sort();
        let n = ids.len();
        ids.dedup();
        assert_eq!(ids.len(), n, "duplicate category id on {os:?}");
        for rule in &r.rules {
            assert!(
                r.categories.iter().any(|c| c.id == rule.category),
                "{os:?}: {}",
                rule.category
            );
            assert!(rule.path.starts_with(home()), "{os:?}: {:?}", rule.path);
        }
    }
}

#[test]
fn every_rebuildable_rule_names_the_tool_that_rebuilds_it() {
    for os in OSES {
        let rebuildable: Vec<_> = table(os)
            .rules
            .into_iter()
            .filter(|r| r.safety == Safety::Rebuildable)
            .collect();
        assert!(!rebuildable.is_empty(), "{os:?}");
        for rule in rebuildable {
            let why = rule.why_rebuildable.as_deref().unwrap_or("");
            assert!(
                why.len() > 8,
                "{os:?} {:?} lacks why_rebuildable",
                rule.path
            );
        }
    }
}

#[test]
fn only_rebuildable_rules_carry_a_rebuild_reason() {
    for os in OSES {
        for rule in table(os).rules {
            assert_eq!(
                rule.safety == Safety::Rebuildable,
                rule.why_rebuildable.is_some(),
                "{os:?} {:?}",
                rule.path
            );
        }
    }
}

#[test]
fn every_command_is_recreatable() {
    for os in OSES {
        let r = table(os);
        let all = commands(&r);
        assert!(!all.is_empty(), "{os:?}");
        for c in all {
            assert!(
                !c.text.trim().is_empty() && !c.removes.trim().is_empty(),
                "{os:?} {c:?}"
            );
            assert!(!c.recreated_by.trim().is_empty(), "{os:?} {c:?}");
            assert!(c.source.starts_with("https://"), "{os:?} {c:?}");
            for banned in [
                "simctl delete",
                "--unregister",
                "system prune",
                "volume rm",
                "cargo cache",
                "vagrant box prune",
            ] {
                assert!(
                    !c.text.contains(banned),
                    "{os:?}: `{}` removes data nothing recreates",
                    c.text
                );
            }
        }
    }
}

#[test]
fn simulator_guidance_is_text_only_and_says_what_is_lost() {
    let r = table(Os::Macos);
    let sims = find(&r, "simulators");
    assert!(sims.guidance.commands.is_empty());
    assert!(sims
        .guidance
        .text
        .contains("xcrun simctl delete unavailable"));
    assert!(sims
        .guidance
        .text
        .contains("with the apps and data inside it"));
}

#[test]
fn vm_and_container_guidance_has_no_copyable_command() {
    for os in OSES {
        let r = table(os);
        let vm = find(&r, "vm-images");
        assert!(vm.guidance.commands.is_empty(), "{os:?}");
        assert!(vm.guidance.text.contains("wsl --unregister"));
        assert!(
            vm.guidance.text.contains("permanently lost")
                || vm.guidance.text.contains("every file in it")
        );
    }
}

#[test]
fn docker_is_managed_with_a_link_and_no_command() {
    for os in OSES {
        let r = table(os);
        let docker = r
            .managed
            .iter()
            .find(|m| m.kind == "docker-vm")
            .expect("docker row");
        assert_eq!(docker.view, Some("docker"));
        assert!(docker.path.starts_with(home()));
        assert!(r.categories.iter().all(|c| c.id != "docker-vm"));
    }
}

#[test]
fn poetry_virtualenvs_and_agent_worktrees_are_managed_rows() {
    let r = table(Os::Macos);
    assert!(r.managed.iter().any(|m| m.kind == "poetry-virtualenvs"
        && m.path == home().join("Library/Caches/pypoetry/virtualenvs")));
    assert!(r.managed.iter().any(|m| m.kind == "agent-worktrees"));
}

#[test]
fn catch_all_caches_are_review_first_and_named_caches_are_rebuildable() {
    let mac = table(Os::Macos);
    let brew = mac
        .classify(
            Os::Macos,
            &home().join("Library/Caches/Homebrew/downloads/x"),
        )
        .unwrap();
    assert_eq!(
        (brew.category.as_str(), brew.safety),
        ("developer-caches", Safety::Rebuildable)
    );
    let other = mac
        .classify(
            Os::Macos,
            &home().join("Library/Caches/com.example.app/blob"),
        )
        .unwrap();
    assert_eq!(
        (other.category.as_str(), other.safety),
        ("app-caches", Safety::ReviewFirst)
    );
    let linux = table(Os::Linux);
    let other = linux
        .classify(Os::Linux, &home().join(".cache/some-app"))
        .unwrap();
    assert_eq!(other.safety, Safety::ReviewFirst);
    let pip = linux
        .classify(Os::Linux, &home().join(".cache/pip"))
        .unwrap();
    assert_eq!(pip.safety, Safety::Rebuildable);
}

#[test]
fn jetbrains_maven_logs_and_temp_are_review_first() {
    let mac = table(Os::Macos);
    let ide = mac
        .classify(
            Os::Macos,
            &home().join("Library/Caches/JetBrains/IntelliJIdea2026.1/caches"),
        )
        .unwrap();
    assert_eq!(
        (ide.category.as_str(), ide.safety),
        ("ide-caches", Safety::ReviewFirst)
    );
    assert!(find(&mac, "ide-caches")
        .guidance
        .text
        .contains("Local History"));
    let m2 = mac
        .classify(Os::Macos, &home().join(".m2/repository/org"))
        .unwrap();
    assert_eq!(
        (m2.category.as_str(), m2.safety),
        ("maven", Safety::ReviewFirst)
    );
    assert!(find(&mac, "maven").guidance.text.contains("mvn install"));
    let logs = mac
        .classify(Os::Macos, &home().join("Library/Logs/DiagnosticReports"))
        .unwrap();
    assert_eq!(
        (logs.category.as_str(), logs.safety),
        ("logs", Safety::ReviewFirst)
    );
    let win = table(Os::Windows);
    let tmp = win
        .classify(Os::Windows, &home().join("AppData/Local/Temp/x"))
        .unwrap();
    assert_eq!(
        (tmp.category.as_str(), tmp.safety),
        ("temp", Safety::ReviewFirst)
    );
}

#[test]
fn pnpm_store_is_review_first_and_states_the_sharing_fact() {
    for (os, rel) in [
        (Os::Macos, "Library/pnpm/store"),
        (Os::Linux, ".local/share/pnpm/store"),
        (Os::Windows, "AppData/Local/pnpm/store"),
    ] {
        let r = table(os);
        let rule = r.classify(os, &home().join(rel).join("v3")).unwrap();
        assert_eq!(
            (rule.category.as_str(), rule.safety),
            ("pnpm-store", Safety::ReviewFirst),
            "{os:?}"
        );
        let facts = find(&r, "pnpm-store").facts.join(" ");
        assert!(facts.contains("removing it frees less than shown"));
    }
}

#[test]
fn nearest_rule_wins_and_unmatched_paths_have_no_rule() {
    let r = table(Os::Macos);
    assert!(r.classify(Os::Macos, &home().join("Documents/x")).is_none());
    assert!(r
        .classify(Os::Macos, Path::new("/elsewhere/Library/Caches/Homebrew"))
        .is_none());
}

#[test]
fn matching_folds_case_on_macos_and_windows_only() {
    let mac = table(Os::Macos);
    assert!(mac
        .classify(Os::Macos, &home().join("library/caches/HOMEBREW"))
        .is_some());
    let linux = table(Os::Linux);
    assert!(linux
        .classify(Os::Linux, &home().join(".CACHE/pip"))
        .is_none());
    assert!(linux
        .classify(Os::Linux, &home().join(".cache/pip"))
        .is_some());
    let win = table(Os::Windows);
    assert!(win
        .classify(Os::Windows, &home().join("appdata/local/TEMP"))
        .is_some());
}

#[test]
fn environment_bases_outside_home_are_ignored_and_inside_home_are_used() {
    // An environment base counts only when it is absolute, and on Windows a path
    // without a drive is not.
    let root = Path::new(if cfg!(windows) { "C:\\" } else { "/" });
    let home = &root.join("h");
    let env = |k: &str, v: &Path| BTreeMap::from([(k.to_string(), v.display().to_string())]);
    let outside = rules(
        Os::Linux,
        home,
        &env("XDG_CACHE_HOME", &root.join("elsewhere/cache")),
        &[],
    );
    assert!(outside.rules.iter().all(|r| r.path.starts_with(home)));
    assert!(outside
        .classify(Os::Linux, &home.join(".cache/pip"))
        .is_some());
    let inside = rules(
        Os::Linux,
        home,
        &env("XDG_CACHE_HOME", &home.join("xdg")),
        &[],
    );
    assert!(inside.classify(Os::Linux, &home.join("xdg/pip")).is_some());
    let relative = rules(
        Os::Linux,
        home,
        &env("XDG_CACHE_HOME", Path::new("relative")),
        &[],
    );
    assert!(relative
        .classify(Os::Linux, &home.join(".cache/pip"))
        .is_some());
    let win = rules(
        Os::Windows,
        home,
        &env("LOCALAPPDATA", &home.join("Custom/Local")),
        &[],
    );
    assert!(win
        .classify(Os::Windows, &home.join("Custom/Local/Temp"))
        .is_some());
}

fn hit(rel: &str, category: &str) -> ProviderHit {
    ProviderHit {
        path: home().join(rel),
        category: category.into(),
    }
}

#[test]
fn provider_paths_are_rebuildable_only_when_also_named() {
    let named = hit("Library/Caches/Homebrew", "Package caches");
    let unnamed = hit("Library/Developer/Xcode/DerivedData", "Build caches");
    let r = rules(Os::Macos, home(), &BTreeMap::new(), &[named, unnamed]);
    assert_eq!(
        r.classify(Os::Macos, &home().join("Library/Caches/Homebrew"))
            .unwrap()
            .safety,
        Safety::Rebuildable
    );
    let derived = r
        .classify(
            Os::Macos,
            &home().join("Library/Developer/Xcode/DerivedData/x"),
        )
        .unwrap();
    assert_eq!(
        (derived.category.as_str(), derived.safety),
        ("other-tool-caches", Safety::ReviewFirst)
    );
}

#[test]
fn provider_categories_map_to_their_home_categories() {
    let hits = [
        hit("rt/toolchains", "Toolchains"),
        hit("Library/Developer/Xcode/Archives", "Build archives"),
        hit(
            "Library/Developer/CoreSimulator/Devices",
            "Simulator user data",
        ),
        hit("somewhere/pkgs", "Package caches"),
    ];
    let r = rules(Os::Macos, home(), &BTreeMap::new(), &hits);
    let cat = |rel: &str| {
        r.classify(Os::Macos, &home().join(rel))
            .unwrap()
            .category
            .clone()
    };
    assert_eq!(cat("rt/toolchains"), "toolchains");
    assert_eq!(cat("Library/Developer/Xcode/Archives"), "xcode-archives");
    assert_eq!(cat("Library/Developer/CoreSimulator/Devices"), "simulators");
    assert_eq!(cat("somewhere/pkgs"), "other-tool-caches");
    for id in ["toolchains", "xcode-archives", "other-tool-caches"] {
        assert!(r
            .rules
            .iter()
            .filter(|x| x.category == id)
            .all(|x| x.safety == Safety::ReviewFirst));
    }
}

#[test]
fn build_output_is_not_a_path_rule() {
    for os in OSES {
        let r = table(os);
        assert!(r.rules.iter().all(|x| x.category != "build-output"));
        let b = find(&r, "build-output");
        assert!(b
            .guidance
            .commands
            .iter()
            .all(|c| c.text.starts_with("cargo clean")));
    }
}

#[test]
fn macos_protected_and_privacy_tables() {
    assert!(PROTECTED_FOLDERS
        .iter()
        .any(|p| p.rel == "Documents" && !p.always_excluded));
    for rel in [
        "Library/Containers",
        "Library/Group Containers",
        "Library/CloudStorage",
    ] {
        assert!(
            PROTECTED_FOLDERS
                .iter()
                .any(|p| p.rel == rel && p.always_excluded),
            "{rel}"
        );
    }
    for rel in [
        "Library/Mail",
        "Library/Messages",
        "Library/Safari",
        ".Trash",
        "Library/Application Support/com.apple.TCC",
    ] {
        assert!(MAC_PRIVACY_FOLDERS.contains(&rel), "{rel}");
    }
}

#[test]
fn the_stable_apple_paths_seen_on_a_stock_mac_are_privacy_folders_and_third_party_data_is_not() {
    for rel in [
        "Library/Biome",
        "Library/Daemon Containers",
        "Library/Accounts",
        "Library/Sharing",
        "Library/Trial",
        "Library/Weather",
        "Library/Shortcuts",
        "Library/AppleMediaServices",
        "Library/DuetExpertCenter",
        "Library/IntelligencePlatform",
        "Library/ContainerManager",
        "Library/PersonalizationPortrait",
        "Library/CoreFollowUp",
        "Library/StatusKit",
        "Library/DoNotDisturb",
        "Library/Assistant/SiriVocabulary",
        "Library/com.apple.aiml.instrumentation",
        "Library/Photos",
        "Library/Application Support/Knowledge",
        "Library/Application Support/FileProvider",
        "Library/Application Support/FaceTime",
        "Library/Application Support/DifferentialPrivacy",
        "Library/Application Support/CallHistoryTransactions",
        "Library/Application Support/com.apple.sharedfilelist",
        "Library/Application Support/com.apple.avfoundation/Frecents",
        "Library/Caches/familycircled",
        "Library/Caches/com.apple.HomeKit",
        "Library/Caches/CloudKit",
        "Library/Caches/com.apple.Safari",
        "Library/Caches/com.apple.Safari.SafeBrowsing",
        "Library/Caches/com.apple.containermanagerd",
        "Library/Caches/com.apple.textunderstandingd/Private",
        "Library/Caches/com.apple.homed",
        "Library/Caches/com.apple.ap.adprivacyd",
    ] {
        assert!(MAC_PRIVACY_FOLDERS.contains(&rel), "{rel}");
    }
    assert!(!MAC_PRIVACY_FOLDERS.contains(&"Library/Application Support/Google/Chrome"));
}

#[test]
fn homebrew_cleanup_is_described_in_full_and_never_offered_as_a_command() {
    for os in [Os::Macos, Os::Linux, Os::Windows] {
        let table = table(os);
        let commands = table.categories.iter().flat_map(|c| &c.guidance.commands);
        assert!(commands.clone().count() > 0);
        assert!(commands.clone().all(|c| !c.text.contains("brew")), "{os:?}");
        let caches = table
            .categories
            .iter()
            .find(|c| c.id == "developer-caches")
            .unwrap();
        let text = &caches.guidance.text;
        if os == Os::Windows {
            assert!(!text.contains("brew"));
            continue;
        }
        for fact in ["old versions", "120 days", "uninstalls formulae"] {
            assert!(text.contains(fact), "{os:?}: {fact}");
        }
    }
}

#[test]
fn roots_keep_the_topmost_folder_and_find_what_it_holds() {
    let key = |path: &str| component_key(Os::Linux, Path::new(path));
    let roots = Roots::new(["/h/b/c", "/h/a", "/h/b", "/h/b"].map(key));
    let mut kept: Vec<_> = roots.positions().collect();
    kept.sort();
    assert_eq!(kept, [1, 2]);
    assert_eq!(roots.holding(&key("/h/b/c/d")), Some(2));
    assert_eq!(roots.holding(&key("/h/a")), Some(1));
    assert_eq!(roots.holding(&key("/h/a-b/x")), None);
    assert_eq!(roots.holding(&key("/h")), None);
}

#[test]
fn component_keys_fold_case_per_os() {
    assert_eq!(
        component_key(Os::Macos, Path::new("/H/Code")),
        component_key(Os::Macos, Path::new("/h/code"))
    );
    assert_ne!(
        component_key(Os::Linux, Path::new("/H/Code")),
        component_key(Os::Linux, Path::new("/h/code"))
    );
}

#[test]
fn windows_keys_ignore_the_verbatim_prefix_the_separator_and_case() {
    let key = |path: &str| component_key(Os::Windows, Path::new(path));
    let plain = key(r"C:\Users\sam");
    assert_eq!(plain, ["c:", "users", "sam"]);
    for same in [r"\\?\C:\Users\Sam", "c:/users/sam", r"C:\Users\.\sam\"] {
        assert_eq!(key(same), plain, "{same}");
    }
    assert!(plain.starts_with(&key(r"\\?\C:\")));
    assert_eq!(key(r"\\?\UNC\Srv\share\a"), key(r"\\srv\share\a"));
    // A share, a rooted path and a relative one stay three different places.
    assert_ne!(key(r"\\srv\share"), key(r"\srv\share"));
    assert_ne!(key(r"\srv\share"), key(r"srv\share"));
    assert_ne!(key(r"D:\Users\sam"), plain);
    assert!(!plain.starts_with(&key(r"C:\Use")));
}

#[test]
fn the_production_gate_is_open_by_user_decision_and_consent_starts_at_zero() {
    use super::model::{Gate, HomeSettings, PROTECTED_CONSENT_VERSION};
    assert!(Gate::production().protected_opt_in_verified);
    assert_eq!(HomeSettings::default().protected_consent, 0);
    assert_eq!(PROTECTED_CONSENT_VERSION, 3);
}

#[test]
fn build_output_guidance_is_text_only_because_a_clean_command_acts_on_the_current_folder() {
    for os in OSES {
        let r = table(os);
        let build = find(&r, "build-output");
        assert!(build.guidance.commands.is_empty(), "{os:?}: a copyable `cargo clean` would run against whatever folder the shell is in, not the row");
        assert!(
            build.guidance.text.contains("cargo clean"),
            "the example stays in the text"
        );
    }
}

#[test]
fn the_folder_usage_strings_make_no_claim_the_app_does_not_keep_app_wide() {
    // These strings explain whichever feature first touches the folder, and
    // Headstate reads file contents in repositories (instruction files, git).
    let plist = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Info.plist"),
    )
    .unwrap();
    for (key, folder) in [
        ("NSDesktopFolderUsageDescription", "Desktop"),
        ("NSDocumentsFolderUsageDescription", "Documents"),
        ("NSDownloadsFolderUsageDescription", "Downloads"),
    ] {
        let text = plist
            .split(key)
            .nth(1)
            .and_then(|rest| rest.split("<string>").nth(1))
            .and_then(|rest| rest.split("</string>").next())
            .unwrap_or_else(|| panic!("{key} is missing"));
        assert!(text.contains(folder), "{key}: {text}");
        assert!(text.contains("repositories"), "{key}: {text}");
        assert!(text.contains("disk scan"), "{key}: {text}");
        for claim in ["not contents", "not file contents", "never read"] {
            assert!(!text.contains(claim), "{key} claims `{claim}`: {text}");
        }
    }
}
