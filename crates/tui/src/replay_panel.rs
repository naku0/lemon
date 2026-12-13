use plugins::live::{Discontinuity, Panel};
use std::sync::{mpsc::SyncSender, Arc, Mutex};

pub struct ReplayPanelUi {
    pub toggle: SyncSender<bool>,
    pub snapshot: Arc<Mutex<ReplayPanelSnapshot>>,
}

#[derive(Clone, Default)]
pub struct ReplayPanelSnapshot {
    pub windows: bool,
    pub state: ReplayPanelState,
    pub panel: Option<Panel>,
    pub gaps: Discontinuity,
    pub unknown_frame: Option<u64>,
}

#[derive(Clone, Default)]
pub enum ReplayPanelState {
    #[default]
    Idle,
    Waiting,
    Running,
    Stopped,
    Failed(String),
    Finished(Option<String>),
}
