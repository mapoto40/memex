//! The words of the native parts of the app (tray, notifications,
//! dialogs), in the languages of the interface.
//!
//! The pages are translated by the web interface; these few strings
//! live outside it and follow the language of the connected account, as
//! the core reports it.

/// A language the native strings exist in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lang {
    #[default]
    En,
    Fr,
}

impl Lang {
    /// The language for a code such as `fr` or `fr-CA`; English for any
    /// language without a translation here.
    pub fn of(code: &str) -> Lang {
        match code.split(['-', '_']).next().unwrap_or_default().to_ascii_lowercase().as_str() {
            "fr" => Lang::Fr,
            _ => Lang::En,
        }
    }
}

// The tray and the update dialogs do not exist on a phone.
#[cfg_attr(mobile, allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    StatusStarting,
    StatusDisconnected,
    StatusLocal,
    StatusIdle,
    StatusSyncing,
    StatusOffline,
    StatusError,
    /// `{status}` is one of the status lines.
    Tooltip,
    MenuOpen,
    MenuSync,
    MenuFolder,
    MenuUpdates,
    MenuAutostart,
    MenuQuit,
    StillRunningTitle,
    StillRunningBody,
    CannotStartTitle,
    OpenLogs,
    Quit,
    UpdatesTitle,
    UpdatesNotConfigured,
    UpdatesCheckFailed,
    /// `{version}` is the installed version.
    UpdatesNone,
    /// `{version}` is the new version.
    UpdatesAvailable,
    UpdatesInstallQuestion,
    UpdatesInstall,
    UpdatesLater,
    UpdatesPackaged,
    UpdatesDownloadPage,
    UpdatesFailed,
}

impl Key {
    #[cfg(test)]
    const ALL: [Key; 30] = [
        Key::StatusStarting,
        Key::StatusDisconnected,
        Key::StatusLocal,
        Key::StatusIdle,
        Key::StatusSyncing,
        Key::StatusOffline,
        Key::StatusError,
        Key::Tooltip,
        Key::MenuOpen,
        Key::MenuSync,
        Key::MenuFolder,
        Key::MenuUpdates,
        Key::MenuAutostart,
        Key::MenuQuit,
        Key::StillRunningTitle,
        Key::StillRunningBody,
        Key::CannotStartTitle,
        Key::OpenLogs,
        Key::Quit,
        Key::UpdatesTitle,
        Key::UpdatesNotConfigured,
        Key::UpdatesCheckFailed,
        Key::UpdatesNone,
        Key::UpdatesAvailable,
        Key::UpdatesInstallQuestion,
        Key::UpdatesInstall,
        Key::UpdatesLater,
        Key::UpdatesPackaged,
        Key::UpdatesDownloadPage,
        Key::UpdatesFailed,
    ];
}

/// The string for `key` in `lang`.
pub fn text(lang: Lang, key: Key) -> &'static str {
    let (en, fr) = match key {
        Key::StatusStarting => ("Starting…", "Démarrage…"),
        Key::StatusDisconnected => ("Not connected to a server", "Non connecté à un serveur"),
        Key::StatusLocal => ("On this device only — no server", "Sur cet appareil uniquement — sans serveur"),
        Key::StatusIdle => ("Up to date", "À jour"),
        Key::StatusSyncing => ("Syncing…", "Synchronisation…"),
        Key::StatusOffline => {
            ("Offline — changes will sync later", "Hors ligne — les modifications seront envoyées plus tard")
        }
        Key::StatusError => (
            "Sync problem — open Memex for details",
            "Problème de synchronisation — ouvrez Memex pour en savoir plus",
        ),
        Key::Tooltip => ("Memex — {status}", "Memex — {status}"),
        Key::MenuOpen => ("Open Memex", "Ouvrir Memex"),
        Key::MenuSync => ("Sync now", "Synchroniser maintenant"),
        Key::MenuFolder => ("Open notes folder", "Ouvrir le dossier des notes"),
        Key::MenuUpdates => ("Check for updates…", "Rechercher des mises à jour…"),
        Key::MenuAutostart => ("Launch at login", "Lancer à l’ouverture de session"),
        Key::MenuQuit => ("Quit Memex", "Quitter Memex"),
        Key::StillRunningTitle => ("Memex is still running", "Memex est toujours ouvert"),
        Key::StillRunningBody => (
            "Your notes keep syncing in the background. Use the Memex icon in the tray to open or quit the app.",
            "Vos notes continuent de se synchroniser en arrière-plan. Utilisez l’icône Memex de la zone de \
             notification pour ouvrir ou quitter l’application.",
        ),
        Key::CannotStartTitle => ("Memex cannot start", "Memex ne peut pas démarrer"),
        Key::OpenLogs => ("Open logs folder", "Ouvrir le dossier des journaux"),
        Key::Quit => ("Quit", "Quitter"),
        Key::UpdatesTitle => ("Memex updates", "Mises à jour de Memex"),
        Key::UpdatesNotConfigured => (
            "This build of Memex is not set up to receive updates.",
            "Cette version de Memex n’est pas configurée pour recevoir des mises à jour.",
        ),
        Key::UpdatesCheckFailed => {
            ("Could not check for updates.", "Impossible de rechercher des mises à jour.")
        }
        Key::UpdatesNone => {
            ("Memex {version} is the latest version.", "Memex {version} est la dernière version.")
        }
        Key::UpdatesAvailable => ("Memex {version} is available.", "Memex {version} est disponible."),
        Key::UpdatesInstallQuestion => (
            "Install it now? Memex restarts when done.",
            "L’installer maintenant ? Memex redémarrera ensuite.",
        ),
        Key::UpdatesInstall => ("Install and restart", "Installer et redémarrer"),
        Key::UpdatesLater => ("Later", "Plus tard"),
        Key::UpdatesPackaged => (
            "This copy was installed from a package: update it with your package manager, or download the new \
             version.",
            "Cette copie a été installée depuis un paquet : mettez-la à jour avec votre gestionnaire de paquets, \
             ou téléchargez la nouvelle version.",
        ),
        Key::UpdatesDownloadPage => ("Open the download page", "Ouvrir la page de téléchargement"),
        Key::UpdatesFailed => {
            ("The update could not be installed.", "La mise à jour n’a pas pu être installée.")
        }
    };
    match lang {
        Lang::En => en,
        Lang::Fr => fr,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages() {
        assert_eq!(Lang::of("fr"), Lang::Fr);
        assert_eq!(Lang::of("fr-CA"), Lang::Fr);
        assert_eq!(Lang::of("FR_fr"), Lang::Fr);
        assert_eq!(Lang::of("en"), Lang::En);
        assert_eq!(Lang::of("de"), Lang::En);
        assert_eq!(Lang::of(""), Lang::En);
    }

    #[test]
    fn every_string_exists_in_both_languages() {
        for key in Key::ALL {
            let (en, fr) = (text(Lang::En, key), text(Lang::Fr, key));
            assert!(!en.trim().is_empty() && !fr.trim().is_empty(), "{key:?}");
            // A placeholder dropped by a translation would show up raw,
            // or lose the value, in a dialog.
            for placeholder in ["{version}", "{status}"] {
                assert_eq!(en.contains(placeholder), fr.contains(placeholder), "{key:?} {placeholder}");
            }
            if !matches!(key, Key::Tooltip) {
                assert_ne!(en, fr, "{key:?} is not translated");
            }
        }
    }
}
