//! Which system is responsible for replacing this installation's files.
//!
//! The shell ships in three shapes. A self-managed bundle (`Shell`) —
//! `.AppImage` launched from its `AppRun` with an absolute `APPIMAGE` path,
//! `.dmg`, `.exe` — is installed by the user and `tauri_plugin_updater`
//! downloads and swaps it in place. A Flatpak (`Flatpak`) mounts `/app`
//! read-only and `flatpak update` performs upgrades out of band, so the shell
//! replacing its own binaries is both impossible and wrong to attempt. Every
//! other Linux install is externally managed (`External`): system packages
//! (`.deb`, `.rpm`, repacked distro packages such as Arch/pacman),
//! unbundled/source builds, or a binary launched outside `AppRun` without a
//! valid `APPIMAGE`. The Linux `update.json` manifest publishes only AppImage
//! payloads, so these installs must not self-update either.
//!
//! This distinction cannot be expressed in `tauri.conf.json`. `tauri.conf.json`
//! sets `createUpdaterArtifacts`, which only decides whether the *build*
//! produces updater signatures; it has no bearing on whether a running binary
//! checks for updates. The Flatpak and repacked packages also reuse the binary
//! the Linux release job already built, so no package-specific build config is
//! consulted at all. And
//! the check is driven from the web app — `client/src/pwa/tauriUpdater.ts`,
//! served remotely and shared with every other desktop package — so the
//! frontend cannot gate it either. The shell is the only layer that knows how
//! it was installed, which makes this the seam that owns the policy.
//!
//! Known limit: this is enforced as the plugin's *default* comparator, and
//! `check({ allowDowngrades: true })` replaces it outright with
//! `update.version != current` rather than composing with it (see the plugin's
//! `commands.rs`). No caller passes that option today —
//! `client/src/pwa/tauriUpdater.ts` calls a bare `check()` — but the web app is
//! versioned independently of this binary, so a future frontend could reach
//! past this guard. Closing that would mean withholding the updater's install
//! permission from sandboxed and externally managed builds rather than
//! answering "no" to every release; it is deliberately not attempted here.

use semver::Version;
use std::{ffi::OsStr, path::Path};
use tauri::utils::config::BundleType;

/// The canonical marker for "running inside a Flatpak sandbox". `flatpak-run`
/// writes this file into every sandbox, and it is what GLib's own
/// containerisation check looks for. Preferred over the `FLATPAK_ID`
/// environment variable, which child processes inherit and anything can set.
const FLATPAK_INFO: &str = "/.flatpak-info";

/// `AppRun` sets this to the AppImage's absolute path when it launches the
/// embedded binary; its absence means the binary was not launched as an
/// AppImage.
const APPIMAGE_ENV: &str = "APPIMAGE";

/// Host OS family, only as far as update authority cares: Linux has
/// externally managed packaging; macOS and Windows keep the self-managed shell.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Platform {
    Linux,
    Other,
}

/// Who owns replacing this installation's files.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UpdateAuthority {
    /// A self-managed bundle: the shell may replace its own installation.
    Shell,
    /// A Flatpak: the sandbox owns a read-only `/app`, and `flatpak update`
    /// performs upgrades.
    Flatpak,
    /// An externally managed Linux installation outside a Flatpak sandbox:
    /// system packages (`.deb`, `.rpm`, repacked distro packages), source or
    /// other unbundled binaries, or an AppImage binary launched without
    /// `APPIMAGE`. The packaging system owns upgrades.
    External,
}

impl UpdateAuthority {
    /// Resolves the authority for the running process.
    pub fn detect() -> Self {
        Self::detect_with(
            if cfg!(target_os = "linux") {
                Platform::Linux
            } else {
                Platform::Other
            },
            Path::new(FLATPAK_INFO),
            tauri::utils::platform::bundle_type(),
            std::env::var_os(APPIMAGE_ENV).as_deref(),
        )
    }

    /// Pure, OS-independent test seam for [`detect`](Self::detect). macOS and
    /// Windows keep the self-managed shell; on Linux a Flatpak sandbox wins
    /// first because it stages a `.deb` or `.AppImage` binary, and only an
    /// AppImage launched with an absolute `APPIMAGE` path can replace itself in
    /// place.
    fn detect_with(
        platform: Platform,
        flatpak_info: &Path,
        bundle_type: Option<BundleType>,
        appimage_env: Option<&OsStr>,
    ) -> Self {
        if platform != Platform::Linux {
            return Self::Shell;
        }
        if flatpak_info.exists() {
            return Self::Flatpak;
        }
        match bundle_type {
            Some(BundleType::AppImage)
                if appimage_env.is_some_and(|v| Path::new(v).is_absolute()) =>
            {
                Self::Shell
            }
            _ => Self::External,
        }
    }

    /// Whether an available release should be installed by the shell itself.
    ///
    /// This is the whole of `tauri_plugin_updater`'s decision: supplying a
    /// comparator *replaces* the plugin's built-in `candidate > current` test
    /// rather than running alongside it, so the `Shell` arm has to restate it.
    /// Dropping that comparison would make every self-managed install offer
    /// whatever version the manifest happens to name, downgrades included.
    pub fn should_install(self, current: &Version, candidate: &Version) -> bool {
        match self {
            Self::Shell => candidate > current,
            Self::Flatpak | Self::External => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(raw: &str) -> Version {
        Version::parse(raw).unwrap()
    }

    /// Fixtures driven off paths whose existence is already guaranteed by the
    /// crate layout, so the tests need no temporary files or dev-dependency.
    fn fixtures() -> (std::path::PathBuf, std::path::PathBuf) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let present = root.join("Cargo.toml");
        let absent = root.join("this-crate-is-not-a-flatpak-sandbox");
        assert!(present.exists(), "fixture path must exist");
        assert!(!absent.exists(), "fixture path must not exist");
        (present, absent)
    }

    #[test]
    fn non_linux_is_always_shell() {
        let (present, absent) = fixtures();
        for marker in [&present, &absent] {
            for bundle_type in [None, Some(BundleType::Deb), Some(BundleType::AppImage)] {
                for appimage in [None, Some(OsStr::new(""))] {
                    assert_eq!(
                        UpdateAuthority::detect_with(
                            Platform::Other,
                            marker,
                            bundle_type.clone(),
                            appimage
                        ),
                        UpdateAuthority::Shell
                    );
                }
            }
        }
    }

    #[test]
    fn flatpak_marker_beats_bundle_type_and_appimage_env() {
        let (present, _) = fixtures();
        assert_eq!(
            UpdateAuthority::detect_with(
                Platform::Linux,
                &present,
                Some(BundleType::Deb),
                Some(OsStr::new("/tmp/Phase.AppImage"))
            ),
            UpdateAuthority::Flatpak
        );
        assert_eq!(
            UpdateAuthority::detect_with(
                Platform::Linux,
                &present,
                Some(BundleType::AppImage),
                Some(OsStr::new("/tmp/Phase.AppImage"))
            ),
            UpdateAuthority::Flatpak
        );
    }

    #[test]
    fn linux_appimage_with_appimage_env_is_shell() {
        let (_, absent) = fixtures();
        assert_eq!(
            UpdateAuthority::detect_with(
                Platform::Linux,
                &absent,
                Some(BundleType::AppImage),
                Some(OsStr::new("/tmp/Phase.AppImage"))
            ),
            UpdateAuthority::Shell
        );
    }

    #[test]
    fn linux_appimage_without_valid_appimage_env_is_external() {
        let (_, absent) = fixtures();
        for appimage in [
            None,
            Some(OsStr::new("")),
            Some(OsStr::new(" ")),
            Some(OsStr::new("Phase.AppImage")),
            Some(OsStr::new("./Phase.AppImage")),
        ] {
            assert_eq!(
                UpdateAuthority::detect_with(
                    Platform::Linux,
                    &absent,
                    Some(BundleType::AppImage),
                    appimage
                ),
                UpdateAuthority::External
            );
        }
    }

    #[test]
    fn linux_non_appimage_bundles_and_unbundled_binaries_are_external() {
        let (_, absent) = fixtures();
        for bundle_type in [Some(BundleType::Deb), Some(BundleType::Rpm), None] {
            assert_eq!(
                UpdateAuthority::detect_with(
                    Platform::Linux,
                    &absent,
                    bundle_type,
                    Some(OsStr::new("/tmp/Phase.AppImage"))
                ),
                UpdateAuthority::External
            );
        }
    }

    /// Both markers are pinned deliberately: `FLATPAK_INFO` is an absolute path
    /// so the verdict does not depend on the working directory, and
    /// `APPIMAGE_ENV` is the variable `AppRun` sets when it launches the
    /// embedded binary. Exact equality against the constants, not against
    /// `detect()`, so a constant regression cannot restate itself.
    #[test]
    fn sandbox_marker_and_appimage_env_are_pinned() {
        assert_eq!(FLATPAK_INFO, "/.flatpak-info");
        assert!(Path::new(FLATPAK_INFO).is_absolute());
        assert_eq!(APPIMAGE_ENV, "APPIMAGE");
    }

    /// A self-managed bundle keeps the plugin's stock semantics exactly.
    #[test]
    fn shell_installs_only_strictly_newer_releases() {
        let current = v("1.0.12");
        assert!(UpdateAuthority::Shell.should_install(&current, &v("1.0.13")));
        assert!(UpdateAuthority::Shell.should_install(&current, &v("2.0.0")));
        assert!(!UpdateAuthority::Shell.should_install(&current, &current));
        assert!(!UpdateAuthority::Shell.should_install(&current, &v("1.0.11")));
    }

    /// The guard itself: a Flatpak refuses every release, including the newer
    /// one a self-managed bundle would take, so `check()` resolves to "no
    /// update" instead of trying to write to a read-only `/app`.
    #[test]
    fn flatpak_refuses_every_release_the_shell_would_take() {
        let current = v("1.0.12");
        for candidate in ["1.0.13", "2.0.0", "1.0.12", "1.0.11"] {
            assert!(
                !UpdateAuthority::Flatpak.should_install(&current, &v(candidate)),
                "flatpak must not self-install {candidate}"
            );
        }
        assert!(UpdateAuthority::Shell.should_install(&current, &v("1.0.13")));
    }

    /// An externally managed Linux install never self-updates, just like a
    /// Flatpak: the package manager (or the user rebuilding from source) owns
    /// upgrades, and the Linux manifest only carries AppImage payloads.
    #[test]
    fn external_refuses_every_release() {
        let current = v("1.0.12");
        for candidate in ["1.0.13", "2.0.0", "1.0.12", "1.0.11"] {
            assert!(
                !UpdateAuthority::External.should_install(&current, &v(candidate)),
                "external install must not self-install {candidate}"
            );
        }
    }
}
