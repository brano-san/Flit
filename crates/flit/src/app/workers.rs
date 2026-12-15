use super::spawn;
use crate::thumbs::ThumbCache;
use crossbeam_channel::{unbounded, Receiver, Sender};
use flit_core::desktop_ini;
use flit_core::listing::DirSnapshot;
use flit_core::preview::{PreviewData, PreviewRequest};
use flit_core::sort::{self, ViewSpec};
use flit_core::ui::{IconRequest, IconResult};
use flit_core::{FsPath, TabId};
use flit_platform::{std_path, FileOps, FilePlatform, Fs, PlatformError, Shell, ShellPlatform, Wake, WindowId};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const ICON_REFRESH_DELAY: Duration = Duration::from_secs(2);
const SHELL_THREADS: usize = 4;
const THUMB_THREADS: usize = 3;
const PREVIEW_THREADS: usize = 2;
const BACKDROP_PX: u32 = 2560;
const ICON_MARGIN: u32 = 32;

#[derive(Default)]
pub(super) struct Rows {
    gen: AtomicU64,
    first: AtomicU32,
    last: AtomicU32,
}

fn within(req: &IconRequest, (gen, first, last): (u64, u32, u32)) -> bool {
    req.gen == gen && req.row + ICON_MARGIN >= first && req.row <= last + ICON_MARGIN
}

impl Rows {
    fn wants(&self, req: &IconRequest) -> bool {
        within(req, (self.gen.load(Ordering::Relaxed), self.first.load(Ordering::Relaxed), self.last.load(Ordering::Relaxed)))
    }

    pub(super) fn store(&self, (gen, first, last): (u64, u32, u32)) {
        self.gen.store(gen, Ordering::Relaxed);
        self.first.store(first, Ordering::Relaxed);
        self.last.store(last, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub(super) struct Visible {
    pub(super) closed: std::sync::atomic::AtomicBool,
    pub(super) pane: Rows,
    pub(super) parked: Mutex<Vec<(u64, u32, u32)>>,
    pub(super) content: Mutex<Vec<u64>>,
    pub(super) overlays: crate::overlays::Shown,
}

impl Visible {
    fn wants(&self, req: &IconRequest) -> bool {
        if self.closed.load(Ordering::Relaxed) {
            return false;
        }
        if req.kind == flit_core::ui::IconKind::Content {
            return self.content.lock().is_ok_and(|keys| keys.contains(&req.key));
        }
        req.gen == 0 || self.pane.wants(req) || self.parked.lock().is_ok_and(|p| p.iter().any(|&r| within(req, r)))
    }
}

const FOLDER_BATCH: usize = 100;

pub(super) fn batched<S: Shell>(req: &IconRequest) -> bool {
    S::BATCHES_FOLDER_ICONS && req.kind == flit_core::ui::IconKind::CustomFolder
}

pub(super) fn folder_batches(reqs: Vec<IconRequest>) -> Vec<Vec<IconRequest>> {
    let mut out: Vec<Vec<IconRequest>> = Vec::new();
    for req in reqs {
        match out.last_mut() {
            Some(last) if last.len() < FOLDER_BATCH => last.push(req),
            _ => out.push(vec![req]),
        }
    }
    out
}

fn icon_result<S: Shell>(shell: &mut S, req: &IconRequest) -> IconResult {
    match shell.shared_icon(req) {
        (Some(image), Some(share)) => IconResult::Shared(share, image),
        (Some(image), None) => IconResult::Ready(image),
        (None, _) => IconResult::Failed,
    }
}

fn action_icon_valid<S: Shell>(shell: &mut S, path: &FsPath) -> bool {
    let file = std_path(path);
    let Some(ext) = file.extension().and_then(|ext| ext.to_str()) else { return false };
    if !file.is_file() {
        return false;
    }
    if flit_core::preview::IMAGES.iter().any(|e| ext.eq_ignore_ascii_case(e)) {
        return shell.preview_image(path, 32).is_some();
    }
    flit_core::ui::ICON_FILES.iter().any(|e| ext.eq_ignore_ascii_case(e)) && crate::preview::icon_container(path, ext) && shell.icon(&IconRequest { key: 0, path: path.clone(), kind: flit_core::ui::IconKind::File, size: 32, gen: 0, row: 0 }).is_some()
}

fn batch_icons<S: Shell>(shell: &mut S, window: WindowId, reqs: Vec<IconRequest>, visible: &Visible) -> Vec<Done> {
    let (wanted, skipped): (Vec<IconRequest>, Vec<IconRequest>) = reqs.into_iter().partition(|r| visible.wants(r));
    if !wanted.is_empty() {
        shell.prepare_icons(&wanted);
    }
    let mut out: Vec<Done> = skipped.into_iter().map(|req| Done::Icon { window, req, result: IconResult::Skipped }).collect();
    out.extend(wanted.into_iter().map(|req| {
        let result = if visible.wants(&req) { icon_result(shell, &req) } else { IconResult::Skipped };
        Done::Icon { window, req, result }
    }));
    out
}

pub(super) enum ShellJob {
    Icon { window: WindowId, req: IconRequest, visible: Arc<Visible> },
    Icons { window: WindowId, reqs: Vec<IconRequest>, visible: Arc<Visible> },
    TypeName(Vec<u8>),
    FolderLabels(Vec<FsPath>),
    LinkChoices { window: WindowId, generation: u64, items: Option<Vec<FsPath>>, dest: FsPath },
}

pub(super) struct ThumbJob {
    pub(super) window: WindowId,
    pub(super) req: IconRequest,
    pub(super) visible: Arc<Visible>,
}

pub(super) type Cache = Option<Arc<Mutex<ThumbCache>>>;

pub(super) fn locked(c: &Mutex<ThumbCache>) -> std::sync::MutexGuard<'_, ThumbCache> {
    c.lock().unwrap_or_else(|e| e.into_inner())
}

fn thumbnail<S: Shell>(shell: &mut S, cache: Option<&Mutex<ThumbCache>>, req: &IconRequest, current: &dyn Fn() -> bool, visible: &Visible) -> IconResult {
    if !current() {
        return IconResult::Skipped;
    }
    if let Some(b) = cache.and_then(|c| locked(c).get(req.key)) {
        return IconResult::Ready(b);
    }
    match crate::preview::thumbnail(shell, req, current) {
        Some(b) => {
            if let Some(c) = cache {
                let mut cache = locked(c);
                if !visible.closed.load(Ordering::Relaxed) {
                    cache.put(req.key, &b);
                }
            }
            IconResult::Ready(b)
        }
        None if !current() => IconResult::Skipped,
        None => IconResult::Failed,
    }
}

pub(super) enum SortJob {
    Rows { window: WindowId, tab: TabId, gen: u64, snap: Arc<DirSnapshot>, view: ViewSpec },
    Pictures { window: WindowId, tab: TabId, ask: u64, snap: Arc<DirSnapshot>, cancel: flit_core::provider::GenToken },
}

pub(super) enum PreviewJob {
    FilterJson { window: WindowId, filter: flit_core::preview::json::Filter },
    Load { window: WindowId, req: PreviewRequest },
    Pretty { window: WindowId, req: PreviewRequest },
    Facts { window: WindowId, req: PreviewRequest },
    PdfPage { window: WindowId, req: PreviewRequest, page: u32, tile: Option<flit_core::preview::pdf::Tile> },
    QuickView { window: WindowId, path: FsPath },
    Backdrop { window: WindowId, gen: u64, path: FsPath },
    Browse { window: WindowId, exts: &'static [&'static str], folder: bool, start: Option<FsPath> },
    BrowseActionIcon { window: WindowId, request: u64, exts: &'static [&'static str], start: Option<FsPath> },
    CheckActionIcon { window: WindowId, request: u64, path: FsPath },
    ColumnProps { window: WindowId, tab: TabId, gen: u64, ask: u64, dir: FsPath, names: Vec<(Vec<u8>, bool)>, system: bool, portable: bool },
}

pub(super) enum Done {
    Icon { window: WindowId, req: IconRequest, result: IconResult },
    Refreshed { req: IconRequest, image: flit_core::ui::Bitmap },
    Thumb { window: WindowId, key: u64, result: IconResult },
    Overlays { window: WindowId, reply: flit_core::ui::OverlayReply },
    TypeName(Vec<u8>, Option<String>),
    FolderLabels,
    LinkChoices { window: WindowId, generation: u64, choices: flit_core::provider::LinkChoices },
    Sorted { window: WindowId, tab: TabId, gen: u64, view: ViewSpec, base_len: usize, order: Vec<u32>, ms: f64 },
    PictureShare { window: WindowId, tab: TabId, ask: u64, share: flit_core::ui::PictureShare },
    Preview { window: WindowId, gen: u64, data: PreviewData },
    JsonRows { window: WindowId, gen: u64, rows: Vec<u32> },
    Pretty { window: WindowId, gen: u64, result: Result<flit_core::preview::Doc, flit_core::preview::PrettyError> },
    PdfPage { window: WindowId, gen: u64, page: u32, image: Option<flit_core::ui::Bitmap> },
    QuickView { window: WindowId, shown: bool },
    Backdrop { window: WindowId, gen: u64, image: Option<flit_core::ui::Bitmap> },
    Browsed { window: WindowId, path: Option<FsPath> },
    ActionIconBrowsed { window: WindowId, request: u64, path: Option<FsPath> },
    ActionIconChecked { window: WindowId, request: u64, valid: bool },
    ColumnProps { window: WindowId, tab: TabId, gen: u64, ask: u64, rows: Vec<(Vec<u8>, flit_core::listing::ColumnValues)> },
}

fn preview<S: Shell>(shell: &mut S, job: PreviewJob) -> Option<Done> {
    Some(match job {
        PreviewJob::Load { window, req } => {
            let data = crate::preview::load(shell, &req)?;
            Done::Preview { window, gen: req.gen, data }
        }
        PreviewJob::Facts { window, req } => {
            let data = crate::preview::facts(shell, &req)?;
            Done::Preview { window, gen: req.gen, data }
        }
        PreviewJob::FilterJson { window, filter } => {
            let rows = filter.run()?;
            Done::JsonRows { window, gen: filter.gen, rows }
        }
        PreviewJob::Pretty { window, req } => {
            let result = crate::preview::pretty::load(&req)?;
            Done::Pretty { window, gen: req.gen, result }
        }
        PreviewJob::PdfPage { window, req, page, tile } => {
            let image = shell.pdf_page(&req, page, tile);
            if !req.cancel.is_current(req.gen) {
                return None;
            }
            Done::PdfPage { window, gen: req.gen, page, image }
        }
        PreviewJob::QuickView { window, path } => Done::QuickView { window, shown: shell.quick_view(&path) },
        PreviewJob::ColumnProps { window, tab, gen, ask, dir, names, system, portable } => {
            let rows = names
                .into_iter()
                .map(|(n, probe)| {
                    let item = dir.join(&n);
                    let mut values = if system { shell.column_props(&item) } else { flit_core::listing::ColumnValues::default() };
                    values.elf = probe && crate::preview::is_elf_program(&item);
                    if portable {
                        values.text.resize(flit_core::listing::SHELL_PROPS.len(), String::new());
                        if let Ok(meta) = crate::portable_meta::read(&item) {
                            values.text.extend([meta.display_rating(), meta.comment, meta.tags.join(", ")]);
                        }
                    }
                    (n, values)
                })
                .collect();
            Done::ColumnProps { window, tab, gen, ask, rows }
        }
        PreviewJob::Backdrop { window, gen, path } => Done::Backdrop { window, gen, image: shell.preview_image(&path, BACKDROP_PX) },
        PreviewJob::Browse { window, exts, folder, start } => Done::Browsed { window, path: shell.browse(exts, folder, start.as_ref()) },
        PreviewJob::BrowseActionIcon { window, request, exts, start } => Done::ActionIconBrowsed { window, request, path: shell.browse(exts, false, start.as_ref()) },
        PreviewJob::CheckActionIcon { window, request, path } => Done::ActionIconChecked { window, request, valid: action_icon_valid(shell, &path) },
    })
}

fn shell_job<P: ShellPlatform + FilePlatform>(shell: &mut P::Shell, job: ShellJob) -> Vec<Done> {
    match job {
        ShellJob::Icon { window, req, visible } => {
            let result = if !visible.wants(&req) { IconResult::Skipped } else { icon_result(shell, &req) };
            vec![Done::Icon { window, req, result }]
        }
        ShellJob::Icons { window, reqs, visible } => batch_icons(shell, window, reqs, &visible),
        ShellJob::TypeName(ext) => {
            let name = shell.type_name(&ext);
            vec![Done::TypeName(ext, name)]
        }
        ShellJob::FolderLabels(paths) => {
            let fs = P::fs();
            for path in paths {
                if !desktop_ini::known(&path) && !fs.remote(&path) {
                    desktop_ini::remember(&path, fs.localized_name(&path).as_deref());
                }
            }
            vec![Done::FolderLabels]
        }
        ShellJob::LinkChoices { window, generation, items, dest } => vec![Done::LinkChoices { window, generation, choices: shell.link_choices(items.as_deref(), &dest) }],
    }
}

fn sort_job(job: SortJob) -> Option<Done> {
    Some(match job {
        SortJob::Rows { window, tab, gen, snap, view } => {
            let t = Instant::now();
            let mut order = Vec::new();
            sort::sort(&snap.listing, &snap.keys, view, &mut order);
            Done::Sorted { window, tab, gen, view, base_len: snap.listing.len(), order, ms: t.elapsed().as_secs_f64() * 1e3 }
        }
        SortJob::Pictures { window, tab, ask, snap, cancel } => {
            let share = flit_core::ui::count_pictures(&snap.listing, &cancel, ask)?;
            Done::PictureShare { window, tab, ask, share }
        }
    })
}

pub(super) struct Workers {
    shell: Sender<ShellJob>,
    pub(super) overlays: crate::overlays::Overlays,
    pub(super) thumbs: Sender<ThumbJob>,
    pub(super) thumb_cache: Cache,
    sorter: Sender<SortJob>,
    previews: Sender<PreviewJob>,
    pub(super) done: Receiver<Done>,
}

impl Workers {
    pub(super) fn preview(&self, job: PreviewJob) {
        let _ = self.previews.send(job);
    }

    pub(super) fn shell(&self, job: ShellJob) {
        let _ = self.shell.send(job);
    }

    pub(super) fn sort(&self, job: SortJob) {
        let _ = self.sorter.send(job);
    }
}

fn open_shell<S: Shell>() -> Option<S> {
    S::new().map_err(|error| tracing::warn!("cannot start shell worker: {}", flit_core::redact::passwords(&error.to_string()))).ok()
}

pub(super) fn start<P: ShellPlatform + FilePlatform + 'static>(wake: Wake, cache: Cache, refresh: Vec<IconRequest>) -> Result<Workers, PlatformError> {
    let (done_tx, done) = unbounded();
    if !refresh.is_empty() {
        let (tx, refresh_wake) = (done_tx.clone(), wake.clone());
        spawn("flit-icon-refresh", move || {
            std::thread::sleep(ICON_REFRESH_DELAY);
            let Some(mut shell) = open_shell::<P::Shell>() else { return };
            let fresh: Vec<Done> = refresh.into_iter().filter_map(|req| shell.icon(&req).map(|image| Done::Refreshed { req, image })).collect();
            if !fresh.is_empty() && fresh.into_iter().all(|d| tx.send(d).is_ok()) {
                refresh_wake();
            }
        })?;
    }
    let (preview_tx, preview_rx) = unbounded::<PreviewJob>();
    for k in 0..PREVIEW_THREADS {
        let (rx, tx, wake) = (preview_rx.clone(), done_tx.clone(), wake.clone());
        spawn(&format!("flit-preview-{k}"), move || {
            let Some(mut shell) = open_shell::<P::Shell>() else { return };
            for job in rx {
                let Some(done) = preview(&mut shell, job) else { continue };
                if tx.send(done).is_err() {
                    return;
                }
                wake();
            }
        })?;
    }
    let (thumb_tx, thumb_rx) = unbounded::<ThumbJob>();
    for k in 0..THUMB_THREADS {
        let (rx, tx, wake, cache) = (thumb_rx.clone(), done_tx.clone(), wake.clone(), cache.clone());
        spawn(&format!("flit-thumb-{k}"), move || {
            let Some(mut shell) = open_shell::<P::Shell>() else { return };
            for ThumbJob { window, req, visible } in rx {
                let result = thumbnail(&mut shell, cache.as_deref(), &req, &|| visible.wants(&req), &visible);
                if tx.send(Done::Thumb { window, key: req.key, result }).is_err() {
                    return;
                }
                wake();
            }
        })?;
    }
    let (shell_tx, shell_rx) = unbounded::<ShellJob>();
    for k in 0..SHELL_THREADS {
        let (rx, tx, wake) = (shell_rx.clone(), done_tx.clone(), wake.clone());
        spawn(&format!("flit-shell-{k}"), move || {
            let Some(mut shell) = open_shell::<P::Shell>() else { return };
            if !cfg!(windows) || k == 0 {
                let _ = shell.icon(&IconRequest { key: 0, kind: flit_core::ui::IconKind::Place, path: P::home(), size: 16, gen: 0, row: 0 });
            }
            for job in rx {
                let done = shell_job::<P>(&mut shell, job);
                if done.into_iter().any(|d| tx.send(d).is_err()) {
                    return;
                }
                wake();
            }
        })?;
    }
    let (overlay_tx, overlay_wake) = (done_tx.clone(), wake.clone());
    let overlays = crate::overlays::Overlays::start::<P::Shell>(Arc::new(move |window, reply| {
        if overlay_tx.send(Done::Overlays { window, reply }).is_ok() {
            overlay_wake();
        }
    }));
    let (sort_tx, sort_rx) = unbounded::<SortJob>();
    spawn("flit-sort", move || {
        for job in sort_rx {
            let Some(done) = sort_job(job) else { continue };
            if done_tx.send(done).is_err() {
                return;
            }
            wake();
        }
    })?;
    Ok(Workers { shell: shell_tx, thumbs: thumb_tx, sorter: sort_tx, previews: preview_tx, overlays, done, thumb_cache: cache })
}

#[cfg(test)]
#[path = "../../test/icon_visibility.rs"]
mod icon_visibility_tests;
