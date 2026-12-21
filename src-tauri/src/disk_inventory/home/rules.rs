//! Classification table for the home scan. Pure: no filesystem access.
use super::model::{Command, Guidance};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Macos,
    Linux,
    Windows,
}

impl Os {
    /// The name a saved scan carries, and back.
    pub const fn name(self) -> &'static str {
        match self {
            Os::Macos => "macos",
            Os::Linux => "linux",
            Os::Windows => "windows",
        }
    }
    pub fn from_name(name: &str) -> Option<Self> {
        [Os::Macos, Os::Linux, Os::Windows]
            .into_iter()
            .find(|os| os.name() == name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Safety {
    Rebuildable,
    ReviewFirst,
    NotReclaimable,
}

#[derive(Debug, Clone)]
pub struct CategoryDef {
    pub id: &'static str,
    pub name: &'static str,
    pub facts: Vec<String>,
    pub guidance: Guidance,
}

#[derive(Debug, Clone)]
pub struct Rule {
    pub category: String,
    pub key: Vec<String>,
    pub path: PathBuf,
    pub safety: Safety,
    pub why_rebuildable: Option<String>,
}

#[derive(Debug, Clone)]
/// Walked here or measured by the inventory, never ranked. A managed path can
/// also match a rule (Poetry virtualenvs sit under the Library/Caches
/// catch-all), so the walker checks these first.
pub struct ManagedRule {
    pub kind: &'static str,
    pub label: &'static str,
    pub view: Option<&'static str>,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Default)]
pub struct Rules {
    pub categories: Vec<CategoryDef>,
    pub rules: Vec<Rule>,
    pub managed: Vec<ManagedRule>,
}

/// A path the inventory's provider table found, with its provider category.
#[derive(Debug, Clone)]
pub struct ProviderHit {
    pub path: PathBuf,
    pub category: String,
}

pub struct Protected {
    pub rel: &'static str,
    /// Stays out of scope even when the macOS opt-in is effective.
    pub always_excluded: bool,
}
pub const PROTECTED_FOLDERS: &[Protected] = &[
    Protected {
        rel: "Desktop",
        always_excluded: false,
    },
    Protected {
        rel: "Documents",
        always_excluded: false,
    },
    Protected {
        rel: "Downloads",
        always_excluded: false,
    },
    Protected {
        rel: "Library/Mobile Documents",
        always_excluded: false,
    },
    Protected {
        rel: "Library/Containers",
        always_excluded: true,
    },
    Protected {
        rel: "Library/Group Containers",
        always_excluded: true,
    },
    Protected {
        rel: "Library/CloudStorage",
        always_excluded: true,
    },
];
/// macOS folders that refuse a read without Full Disk Access (relative to
/// home). An `EPERM` at exactly one of these is a scope exclusion; anywhere
/// else it is incompleteness. The Apple-owned entries were recorded on a stock
/// macOS 27 host run; another app's data (for example a browser profile) is
/// deliberately absent, because whether it is readable varies by machine.
pub const MAC_PRIVACY_FOLDERS: &[&str] = &[
    "Library/Mail",
    "Library/Messages",
    "Library/Safari",
    "Library/Cookies",
    "Library/HomeKit",
    "Library/Calendars",
    "Library/Application Support/AddressBook",
    "Library/Application Support/CallHistoryDB",
    "Library/Application Support/com.apple.TCC",
    "Library/Suggestions",
    "Library/Metadata/CoreSpotlight",
    "Library/IdentityServices",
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
    ".Trash",
];

/// Components compared for equality: case-folded where the filesystem is
/// case-insensitive by default. Purely lexical, so it is safe on a path that
/// must not be touched.
pub fn component_key(os: Os, path: &Path) -> Vec<String> {
    if os == Os::Windows {
        return windows_key(&path.to_string_lossy());
    }
    path.components()
        .filter(|c| !matches!(c, std::path::Component::CurDir))
        .map(|c| {
            let text = c.as_os_str().to_string_lossy();
            if os == Os::Linux {
                text.into_owned()
            } else {
                text.to_lowercase()
            }
        })
        .collect()
}

/// `canonicalize` returns the verbatim form (`\\?\C:\x`, `\\?\UNC\srv\share`)
/// of what users and the environment spell `C:\x` and `\\srv\share`, and
/// `Path::starts_with` treats the two as different places. Split by hand so the
/// rule is the same, and testable, on every host.
fn windows_key(text: &str) -> Vec<String> {
    let text = text.to_lowercase().replace('/', r"\");
    let (lead, rest) = if let Some(share) = text.strip_prefix(r"\\?\unc\") {
        (Some(r"\\"), share)
    } else if let Some(plain) = text.strip_prefix(r"\\?\") {
        (None, plain)
    } else if let Some(share) = text.strip_prefix(r"\\") {
        (Some(r"\\"), share)
    } else if let Some(rooted) = text.strip_prefix('\\') {
        (Some(r"\"), rooted)
    } else {
        (None, text.as_str())
    };
    lead.into_iter()
        .chain(rest.split('\\').filter(|c| !c.is_empty() && *c != "."))
        .map(str::to_string)
        .collect()
}

/// A set of folders by [`component_key`], keeping only the topmost: a folder
/// inside another one is already covered by it.
#[derive(Default)]
pub struct Roots(BTreeMap<Vec<String>, usize>);
impl Roots {
    /// Each folder is known by its position in `keys`.
    pub fn new(keys: impl IntoIterator<Item = Vec<String>>) -> Self {
        let mut all: Vec<_> = keys.into_iter().zip(0..).collect();
        // A folder sorts directly before everything inside it.
        all.sort();
        let mut roots = Self::default();
        for (key, at) in all {
            if roots.holding(&key).is_none() {
                roots.0.insert(key, at);
            }
        }
        roots
    }
    /// The root that is, or holds, `key`.
    pub fn holding(&self, key: &[String]) -> Option<usize> {
        let (root, at) = self.0.range(..=key.to_vec()).next_back()?;
        key.starts_with(root).then_some(*at)
    }
    pub fn positions(&self) -> impl Iterator<Item = usize> + '_ {
        self.0.values().copied()
    }
}

impl Rules {
    /// The rule of the deepest matching ancestor (or the path itself).
    pub fn classify(&self, os: Os, path: &Path) -> Option<&Rule> {
        let key = component_key(os, path);
        self.rules
            .iter()
            .filter(|r| key.starts_with(&r.key))
            .max_by_key(|r| r.key.len())
    }
}

struct Builder<'a> {
    os: Os,
    rules: Vec<Rule>,
    home: &'a Path,
}
impl Builder<'_> {
    fn add(&mut self, category: &str, path: PathBuf, safety: Safety, why: Option<&str>) {
        debug_assert_eq!(safety == Safety::Rebuildable, why.is_some());
        self.rules.push(Rule {
            category: category.into(),
            key: component_key(self.os, &path),
            path,
            safety,
            why_rebuildable: why.map(str::to_string),
        });
    }
    fn review(&mut self, category: &str, path: PathBuf) {
        self.add(category, path, Safety::ReviewFirst, None);
    }
    fn rebuild(&mut self, path: PathBuf, why: &str) {
        self.add("developer-caches", path, Safety::Rebuildable, Some(why));
    }
    fn rel(&self, rel: &str) -> PathBuf {
        self.home.join(rel)
    }
}

fn base(
    os: Os,
    home: &Path,
    env: &BTreeMap<String, String>,
    name: &str,
    default: PathBuf,
) -> PathBuf {
    let home_key = component_key(os, home);
    env.get(name)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && component_key(os, p).starts_with(&home_key))
        .unwrap_or(default)
}

pub fn rules(
    os: Os,
    home: &Path,
    env: &BTreeMap<String, String>,
    providers: &[ProviderHit],
) -> Rules {
    let local = base(os, home, env, "LOCALAPPDATA", home.join("AppData/Local"));
    let cache = match os {
        Os::Macos => home.join("Library/Caches"),
        Os::Linux => base(os, home, env, "XDG_CACHE_HOME", home.join(".cache")),
        Os::Windows => local.clone(),
    };
    let mut b = Builder {
        os,
        rules: vec![],
        home,
    };
    named_caches(&mut b, &cache, &local);
    review_first_paths(&mut b, &cache, &local);
    let mut table = Rules {
        categories: categories(os),
        rules: b.rules,
        managed: managed(os, home, &cache, &local),
    };
    for hit in providers {
        add_provider(&mut table, os, hit);
    }
    table
}

fn named_caches(b: &mut Builder, cache: &Path, local: &Path) {
    b.rebuild(
        b.rel(".npm/_cacache"),
        "npm downloads packages again on demand",
    );
    b.rebuild(
        b.rel(".gradle/caches"),
        "Gradle downloads dependencies and rebuilds task outputs on demand",
    );
    b.rebuild(b.rel("go/pkg/mod"), "Go downloads modules again on demand");
    b.rebuild(
        b.rel(".nuget/packages"),
        "NuGet restores packages again on demand",
    );
    b.rebuild(
        b.rel(".conda/pkgs"),
        "conda downloads packages again on demand",
    );
    b.rebuild(
        b.rel("miniconda3/pkgs"),
        "conda downloads packages again on demand",
    );
    match b.os {
        Os::Macos => {
            b.rebuild(
                cache.join("Homebrew"),
                "Homebrew downloads bottles again on demand",
            );
            b.rebuild(cache.join("pip"), "pip downloads packages again on demand");
            b.rebuild(
                cache.join("pypoetry/cache"),
                "Poetry downloads packages again on demand",
            );
            b.rebuild(
                cache.join("CocoaPods"),
                "CocoaPods downloads pods again on demand",
            );
            b.rebuild(
                cache.join("go-build"),
                "The Go build rebuilds its cache on demand",
            );
            b.rebuild(
                cache.join("Yarn"),
                "Yarn downloads packages again on demand",
            );
        }
        Os::Linux => {
            b.rebuild(cache.join("pip"), "pip downloads packages again on demand");
            b.rebuild(
                cache.join("go-build"),
                "The Go build rebuilds its cache on demand",
            );
            b.rebuild(
                cache.join("yarn"),
                "Yarn downloads packages again on demand",
            );
        }
        Os::Windows => {
            b.rebuild(
                local.join("pip/Cache"),
                "pip downloads packages again on demand",
            );
            b.rebuild(
                local.join("NuGet/v3-cache"),
                "NuGet restores packages again on demand",
            );
        }
    }
}

fn review_first_paths(b: &mut Builder, cache: &Path, local: &Path) {
    match b.os {
        Os::Macos | Os::Linux => b.review("app-caches", cache.to_path_buf()),
        Os::Windows => {}
    }
    b.review("ide-caches", cache.join("JetBrains"));
    if b.os == Os::Windows {
        b.review("ide-caches", local.join("JetBrains"));
    }
    b.review("maven", b.rel(".m2/repository"));
    b.review("pnpm-store", b.rel(".pnpm-store"));
    let pnpm = match b.os {
        Os::Macos => b.rel("Library/pnpm/store"),
        Os::Linux => b.rel(".local/share/pnpm/store"),
        Os::Windows => local.join("pnpm/store"),
    };
    b.review("pnpm-store", pnpm);
    b.review("downloads", b.rel("Downloads"));
    b.review("simulators", b.rel(".android/avd"));
    b.review("vm-images", b.rel("VirtualBox VMs"));
    b.review("vm-images", b.rel(".vagrant.d/boxes"));
    match b.os {
        Os::Macos => {
            for rel in [
                "Library/Developer/CoreSimulator",
                "Library/Android/sdk/system-images",
            ] {
                b.review("simulators", b.rel(rel));
            }
            for rel in [
                "Library/Containers/com.utmapp.UTM",
                "Parallels",
                "Virtual Machines.localized",
                ".lima",
                ".local/share/containers",
            ] {
                b.review("vm-images", b.rel(rel));
            }
            b.review("trash", b.rel(".Trash"));
            b.review(
                "device-backups",
                b.rel("Library/Application Support/MobileSync/Backup"),
            );
            b.review("xcode-archives", b.rel("Library/Developer/Xcode/Archives"));
            b.review("logs", b.rel("Library/Logs"));
        }
        Os::Linux => {
            for rel in [
                ".local/share/containers",
                ".local/share/libvirt/images",
                ".lima",
            ] {
                b.review("vm-images", b.rel(rel));
            }
            b.review("trash", b.rel(".local/share/Trash"));
            b.review("flatpak-snap", b.rel(".var/app"));
            b.review("flatpak-snap", b.rel("snap"));
        }
        Os::Windows => {
            b.review("logs", local.join("CrashDumps"));
            b.review("temp", local.join("Temp"));
        }
    }
}

fn add_provider(table: &mut Rules, os: Os, hit: &ProviderHit) {
    if table
        .classify(os, &hit.path)
        .is_some_and(|r| r.safety == Safety::Rebuildable || r.key == component_key(os, &hit.path))
    {
        return;
    }
    let category = match hit.category.as_str() {
        "Toolchains" => "toolchains",
        "Build archives" => "xcode-archives",
        "Simulator user data" => "simulators",
        _ => "other-tool-caches",
    };
    table.rules.push(Rule {
        category: category.into(),
        key: component_key(os, &hit.path),
        path: hit.path.clone(),
        safety: Safety::ReviewFirst,
        why_rebuildable: None,
    });
}

fn managed(os: Os, home: &Path, cache: &Path, local: &Path) -> Vec<ManagedRule> {
    let (docker, poetry) = match os {
        Os::Macos => (
            home.join("Library/Containers/com.docker.docker/Data/vms"),
            cache.join("pypoetry/virtualenvs"),
        ),
        Os::Linux => (
            home.join(".docker/desktop/vms"),
            cache.join("pypoetry/virtualenvs"),
        ),
        Os::Windows => (
            local.join("Docker/wsl"),
            local.join("pypoetry/Cache/virtualenvs"),
        ),
    };
    vec![
        ManagedRule {
            kind: "docker-vm",
            label: "Docker Desktop VM disk",
            view: Some("docker"),
            path: docker,
        },
        ManagedRule {
            kind: "poetry-virtualenvs",
            label: "Poetry virtualenvs",
            view: Some("artifacts"),
            path: poetry,
        },
        ManagedRule {
            kind: "agent-worktrees",
            label: "Codex worktrees",
            view: Some("worktrees"),
            path: home.join(".codex/worktrees"),
        },
        ManagedRule {
            kind: "agent-worktrees",
            label: "Claude worktrees",
            view: Some("worktrees"),
            path: home.join(".claude/worktrees"),
        },
    ]
}

fn cmd(text: &str, removes: &str, recreated_by: &str, source: &str) -> Command {
    Command {
        text: text.into(),
        removes: removes.into(),
        recreated_by: recreated_by.into(),
        source: source.into(),
    }
}
fn plain(text: &str) -> Guidance {
    Guidance {
        text: text.into(),
        commands: vec![],
        link_view: None,
    }
}
fn cat(id: &'static str, name: &'static str, guidance: Guidance) -> CategoryDef {
    CategoryDef {
        id,
        name,
        facts: vec![],
        guidance,
    }
}

fn categories(os: Os) -> Vec<CategoryDef> {
    let caches = vec![
        cmd(
            "npm cache clean --force",
            "npm's package cache",
            "npm downloads packages again on demand",
            "https://docs.npmjs.com/cli/commands/npm-cache",
        ),
        cmd(
            "go clean -cache",
            "The Go build cache",
            "The Go build rebuilds it on demand",
            "https://pkg.go.dev/cmd/go#hdr-Remove_object_files_and_cached_files",
        ),
        cmd(
            "go clean -modcache",
            "The Go module cache",
            "Go downloads modules again on demand",
            "https://pkg.go.dev/cmd/go#hdr-Remove_object_files_and_cached_files",
        ),
        cmd(
            "dotnet nuget locals all --clear",
            "Every NuGet local cache",
            "NuGet restores packages again on demand",
            "https://learn.microsoft.com/en-us/dotnet/core/tools/dotnet-nuget-locals",
        ),
        cmd(
            "conda clean --all",
            "Unused packages and tarballs",
            "conda downloads packages again on demand",
            "https://docs.conda.io/projects/conda/en/stable/commands/clean.html",
        ),
        cmd(
            "pip cache purge",
            "pip's download cache",
            "pip downloads packages again on demand",
            "https://pip.pypa.io/en/stable/cli/pip_cache/",
        ),
        cmd(
            "yarn cache clean",
            "Yarn's package cache",
            "Yarn downloads packages again on demand",
            "https://classic.yarnpkg.com/en/docs/cli/cache",
        ),
    ];
    // Prose, not a command: old versions and uninstalled formulae do not come
    // back on demand. Source: https://docs.brew.sh/Manpage (cleanup, autoremove).
    let cache_text = if os == Os::Windows {
        "Each tool's own command clears its cache."
    } else {
        "Each tool's own command clears its cache. For Homebrew, `brew cleanup` removes old versions of installed formulae, outdated downloads and downloads more than 120 days old. By default it also uninstalls formulae that were installed only as dependencies and that nothing needs now; `brew autoremove --dry-run` lists those first."
    };
    let mut flatpak = plain("Flatpak apps and their data live here. Remove apps you no longer use with your software center.");
    flatpak.commands.push(cmd(
        "flatpak uninstall --unused",
        "Runtimes no installed app uses",
        "Flatpak installs a runtime again when an app needs it",
        "https://docs.flatpak.org/en/latest/flatpak-command-reference.html#flatpak-uninstall",
    ));
    let trash_text = match os {
        Os::Windows => "Empty the Recycle Bin from its desktop icon.",
        Os::Macos => "Empty Trash from Finder.",
        Os::Linux => "Empty Trash from your file manager.",
    };
    vec![
        cat("developer-caches", "Developer caches", Guidance { text: cache_text.into(), commands: caches, link_view: None }),
        CategoryDef {
            id: "pnpm-store",
            name: "Shared package store",
            facts: vec!["Shared with projects' node_modules (cloned on macOS, hard-linked elsewhere); removing it frees less than shown.".into()],
            guidance: Guidance { text: "Prune what no project references.".into(), commands: vec![cmd("pnpm store prune", "Packages no project references", "pnpm downloads packages again on demand", "https://pnpm.io/cli/store")], link_view: None },
        },
        cat("app-caches", "Other app caches", plain("Some apps keep data here that is not rebuilt. Quit the app and clear its cache from inside the app.")),
        cat("ide-caches", "IDE caches and local history", plain("Holds IDE caches and Local History. Use the IDE's File > Invalidate Caches.")),
        cat("maven", "Maven repository", plain("Holds artifacts installed from local builds (`mvn install`).")),
        cat("build-output", "Build output", plain("The build recreates it. Run the project's own clean command from inside that project, for example `cargo clean` for a Rust target folder.")),
        cat("simulators", "Simulators and device support", plain("Remove simulators you no longer use in Xcode > Settings > Platforms. `xcrun simctl delete unavailable` deletes every simulator whose runtime is no longer installed, with the apps and data inside it.")),
        cat("vm-images", "VM and container disk images", plain("Remove VMs you no longer use from the VM app. `podman system prune` removes stopped containers and their files. `wsl --unregister` deletes the distribution and every file in it; all data, settings and software in it are permanently lost. `vagrant box prune` removes old box versions; a box added from a local file is not downloaded again.")),
        cat("downloads", "Downloads", plain("Review the folder and remove what you no longer need.")),
        cat("trash", if os == Os::Windows { "Recycle Bin" } else { "Trash" }, plain(trash_text)),
        cat("device-backups", "Device backups", plain("Remove old device backups in Finder.")),
        cat("xcode-archives", "Xcode archives", plain("Archives may contain signing and debugging evidence. Remove old ones in Xcode's Organizer.")),
        cat("flatpak-snap", "Flatpak and Snap", flatpak),
        cat("logs", "Logs", plain("Old logs and crash reports; apps write new ones.")),
        cat("temp", "Temp", plain("Files in use by running apps may be here.")),
        cat("toolchains", "Toolchains", plain("Installed toolchains are tools, not build output. Remove the ones you no longer use with their own manager.")),
        cat("other-tool-caches", "Other tool caches", plain("Headstate does not know whether the tool rebuilds these. Check the tool's documentation before removing them.")),
    ]
}
