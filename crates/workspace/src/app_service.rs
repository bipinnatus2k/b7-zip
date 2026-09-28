use gpui::{EventEmitter, SharedString};
use workspace_zed::{AccountState, MockZedServices, ZedServiceEvent};

/// Progress the mock app services announce so the workspace's toast layer can
/// react exactly as it does to the real `client::Client` and auto-updater events.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppServiceEvent {
    UpdateAvailable { version: SharedString },
    UpdateReadyToInstall { version: SharedString },
}

pub struct AppService {

}

impl Default for AppService {
    fn default() -> Self {
        Self::new()
    }
}

impl EventEmitter<AppServiceEvent> for AppService {}

impl AppService {
    pub fn new() -> Self {
        Self {

        }
    }
}