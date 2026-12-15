use super::quoted;
use crate::archive::ArchiveOp;
use crate::i18n::{P, S};
use crate::location::{Location, ProviderId};
use crate::path::{FsPath, PathKind};
use crate::provider::FileOp;

enum Items {
    One(FsPath),
    Count(usize),
}

impl Items {
    fn from<T>(items: &[T], path: impl FnOnce(&T) -> &FsPath) -> Self {
        match items {
            [one] => Self::One(path(one).clone()),
            many => Self::Count(many.len()),
        }
    }

    fn label(&self) -> String {
        match self {
            Self::One(p) => quoted(p),
            Self::Count(n) => crate::trn!(P::DetailsCountItems, *n),
        }
    }
}

enum Title {
    EmptyBin,
    Paste(FsPath),
    Action(S, Items),
    Transfer(S, Items, FsPath),
}

pub(super) struct FileJob {
    title: Title,
    pub(super) failure: S,
}

impl FileJob {
    pub(super) fn title(&self) -> String {
        match &self.title {
            Title::EmptyBin => S::UiJobTitleEmptying.t().into(),
            Title::Paste(dest) => crate::tr!(S::UiJobTitlePasting, dest = quoted(dest)),
            Title::Action(key, what) => crate::tr!(key, what = what.label()),
            Title::Transfer(key, what, dest) => crate::tr!(key, what = what.label(), dest = quoted(dest)),
        }
    }

    pub(super) fn empties_bin(&self) -> bool {
        matches!(self.title, Title::EmptyBin)
    }

    pub(super) fn describe(provider: &ProviderId, op: &FileOp) -> Option<(Self, Option<Location>)> {
        use Title::{Action, EmptyBin, Paste, Transfer};
        let items = |paths: &[FsPath]| Items::from(paths, |p| p);
        let here = |path| Location::on(provider, path);
        let at = |dest: &FsPath| Some(here(dest.clone()));
        let (title, failure, dest) = match op {
            FileOp::Link { dest, .. } if dest.kind() == PathKind::Unix => return None,
            FileOp::Copy { items: paths, dest } => (Transfer(S::UiJobTitleCopying, items(paths), dest.clone()), S::UiFailureCopy, at(dest)),
            FileOp::Move { items: paths, dest } => (Transfer(S::UiJobTitleMoving, items(paths), dest.clone()), S::UiFailureMove, at(dest)),
            FileOp::MoveTo(pairs) => {
                let key = if pairs.iter().all(|(a, b)| a.parent() == b.parent()) { S::UiJobTitleRenaming } else { S::UiJobTitleMovingItems };
                (Action(key, Items::from(pairs, |p| &p.0)), S::UiFailureMove, pairs.first().and_then(|p| p.1.parent()).map(here))
            }
            FileOp::Paste { dest } | FileOp::PasteDropped { dest, .. } => (Paste(dest.clone()), S::UiFailureCopy, at(dest)),
            FileOp::PasteLink { dest } | FileOp::PasteLinkAs { dest, .. } | FileOp::Link { dest, .. } | FileOp::LinkAs { dest, .. } => (Paste(dest.clone()), S::UiFailureOther, at(dest)),
            FileOp::Trash(paths) => {
                let key = if matches!(provider, ProviderId::Wsl(_)) { S::UiJobTitleTrashingLinux } else { S::UiJobTitleTrashing };
                (Action(key, items(paths)), S::UiFailureOther, (*provider == ProviderId::Local).then(Location::recycle_bin))
            }
            FileOp::Delete(paths) => (Action(S::UiJobTitleDeleting, items(paths)), S::UiFailureDelete, None),
            FileOp::Flatten(dirs) => (Action(S::UiJobTitleFlattening, items(dirs)), S::UiFailureMove, dirs.first().and_then(at)),
            FileOp::Restore(pairs) => (Action(S::UiJobTitleRestoring, Items::from(pairs, |p| &p.1)), S::UiFailureMove, pairs.first().and_then(|p| p.1.parent()).map(here)),
            FileOp::Purge(pairs) => (Action(S::UiJobTitlePurging, Items::from(pairs, |p| &p.1)), S::UiFailureDelete, None),
            FileOp::EmptyBin => (EmptyBin, S::UiFailureDelete, None),
            FileOp::Archive(ArchiveOp::Compress { items: paths, archive, .. }) => (Transfer(S::UiJobTitleCompressing, items(paths), archive.clone()), S::UiFailureOther, archive.parent().map(here)),
            FileOp::Archive(ArchiveOp::Extract { archives, dest, .. }) => (Action(S::UiJobTitleExtracting, items(archives)), S::UiFailureOther, dest.clone().or_else(|| archives.first()?.parent()).map(here)),
            FileOp::Archive(ArchiveOp::Open { item }) => (Action(S::UiJobTitleOpening, Items::One(item.clone())), S::UiFailureOther, None),
            FileOp::Segments { source, dest, part_size } => (Action(if part_size.is_some() { S::SegmentsSplitting } else { S::SegmentsJoining }, Items::One(source.clone())), S::UiFailureOther, at(dest)),
            FileOp::Dedup { keep, .. } => (Action(S::DedupReplacing, Items::One(keep.clone())), S::UiFailureOther, None),
            FileOp::RestoreDedup { keep, .. } => (Action(S::DedupRestoring, Items::One(keep.clone())), S::UiFailureOther, None),
            FileOp::InstallFonts(fonts) => (Action(S::OpsExtraInstallingFonts, items(fonts)), S::UiFailureOther, None),
            FileOp::SetAccess { items: paths, .. } => (Action(S::PermissionsChanging, items(paths)), S::UiFailureOther, None),
            FileOp::SetAttributes { items: paths, .. } => (Action(S::PropertiesChanging, items(paths)), S::UiFailureOther, None),
            FileOp::GrantAccess(dir) => (Action(S::ErrorsFsGranting, Items::One(dir.clone())), S::UiFailureOther, None),
            FileOp::Access(changes) => (Action(S::PermissionsChanging, Items::from(changes, |c| &c.item)), S::UiFailureOther, None),
            FileOp::Rename { .. } | FileOp::NewFolder { .. } | FileOp::NewFile { .. } | FileOp::NewStream { .. } | FileOp::FolderIcon { .. } | FileOp::LockScreen(_) => return None,
        };
        Some((Self { title, failure }, dest))
    }
}
