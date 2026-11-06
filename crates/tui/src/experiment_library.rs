use experiment::Queue;
use std::path::PathBuf;

pub struct Selection {
    pub queue: Queue,
    pub root: PathBuf,
    pub name: String,
}
