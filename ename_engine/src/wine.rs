//! Running the Windows build under Wine or Proton.

use bevy::{a11y::ManageAccessibilityUpdates, prelude::*};

/// Stops accessibility tree updates under Wine.
///
/// Wine's UI Automation jumps to a bad address when AccessKit raises an event (Proton 11, on a
/// menu taking focus). Wine swallows the fault at the window procedure, which drops winit's event
/// handler, and winit panics on its next event. Nothing reads the tree there. See
/// `docs/issues/wine-accessibility-crash-issue.md`.
pub(crate) struct WinePlugin;

impl Plugin for WinePlugin {
    fn build(&self, app: &mut App) {
        if running_under_wine() {
            info!("Wine detected: accessibility tree updates are off");
            let mut manage = ManageAccessibilityUpdates::default();
            manage.set(false);
            // `AccessibilityPlugin` only initializes the resource, so this value stands.
            app.insert_resource(manage);
        }
    }
}

/// Every Wine prefix has `wineboot.exe` in its system directory; Windows never does.
#[cfg(windows)]
fn running_under_wine() -> bool {
    std::env::var_os("SystemRoot").is_some_and(|root| {
        std::path::Path::new(&root)
            .join("System32")
            .join("wineboot.exe")
            .is_file()
    })
}

#[cfg(not(windows))]
fn running_under_wine() -> bool {
    false
}
