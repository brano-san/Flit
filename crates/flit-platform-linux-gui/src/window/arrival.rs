use flit_core::input::Mods;
use flit_core::ui::DragEvent;
use flit_core::FsPath;

#[derive(Clone, Copy)]
pub(super) enum Arrival {
    Enter,
    Over,
    Drop,
    LateDrop,
}

impl Arrival {
    pub(super) fn enter(self, paths: &[FsPath], (x, y): (f32, f32), mods: Mods, allowed: u32, ask: bool, previous: bool) -> Option<DragEvent> {
        let event = DragEvent::Enter { paths: paths.to_vec(), x, y, mods, allowed, right: ask };
        (matches!(self, Self::Enter) || ask != previous).then_some(event)
    }
}
