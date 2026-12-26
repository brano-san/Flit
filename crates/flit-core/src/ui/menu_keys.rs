use super::context::PATH_SEP;
use super::menu::{Cmd, BIN_GROUPS, COMPUTER_GROUPS, FOLDERS, GROUPS, SHELL_GROUPS};
use super::{Column, BIN_COLUMNS, COMPUTER_COLUMNS, REPO_COLUMNS, SHELL_COLUMNS};
use crate::hash::FxHashMap;
use crate::i18n::{self, Lang, S};
use serde_json::{Map, Value as Json};

pub(super) const EDIT_TAGS: &str = "@tags.edit";
const OPEN_IN: &str = "@menu.open_in";
const SORT: &str = "@menu.sort";
const GROUP: &str = "@menu.group";
const OPEN_WITH: &str = "@menu.open_with";
const SCRIPTS: &str = "@menu.scripts";
const EXTRACT: &str = "@menu.extract";
const COMPRESS: &str = "@menu.compress";
const COPY_LIST: &str = "@menu.copy_list";
pub(super) const NAMED: &str = "@=";
const OF_OTHER_SYSTEM: [S; 3] = if cfg!(windows) { [S::MenuCopyPath, S::MenuCreateLink, S::MenuLink] } else { [S::MenuCopyAsPath, S::MenuCreateShortcut, S::MenuShortcut] };
const FROM_PLATFORM: [S; 3] = [S::MenuOpenWith, S::MenuScripts, S::OpenWithOther];
const OPENING: [&str; 5] = ["@item.open", "@item.open_tab", "@item.open_window", "@panel.open_right", "@panel.open_bottom"];

const TAG_COMMANDS: &[(&str, S)] = &[("tags.new", S::MenuNewTag), ("tags.remove", S::MenuRemoveTags)];
const OPENERS: &[(&str, S)] = &[("menu.open_with_other", S::OpenWithOther)];
const LABELS: &[(&str, S)] = &[
    ("menu.open_in", S::MenuOpenIn),
    ("menu.open_with", S::MenuOpenWith),
    ("menu.scripts", S::MenuScripts),
    ("menu.sort", S::MenusSort),
    ("menu.group", S::MenusGroup),
    ("menu.extract", S::MenuExtract),
    ("menu.compress", S::MenuCompress),
    ("menu.copy_list", S::MenuCopyList),
    ("menu.paste_as", S::MenuLinksPasteAs),
    ("tags.edit", S::MenuEditTags),
    ("file.new_item", S::MenuNew),
    ("item.open", S::MenuOpen),
    ("item.open_tab", S::MenuOpenInNewTab),
    ("item.open_window", S::MenuOpenInNewWindow),
    ("item.reveal", S::MenuOpenFileLocation),
    ("item.open_containing_tab", S::ActionsItemOpenContainingTab),
    ("panel.open_right", S::ActionsPanelOpenRight),
    ("panel.open_bottom", S::ActionsPanelOpenBottom),
    ("panel.split_right", S::ActionsPanelSplitRight),
    ("panel.split_bottom", S::ActionsPanelSplitBottom),
    ("file.cut", S::MenuCut),
    ("file.copy", S::MenuCopy),
    ("file.paste", S::MenuPaste),
    ("item.copy_path", S::MenuCopyPath),
    ("item.copy_path", S::MenuCopyAsPath),
    ("item.copy_quoted_path", S::ActionsItemCopyQuotedPath),
    ("git.copy_hash", S::GitCopyHash),
    ("file.shortcut", S::MenuCreateShortcut),
    ("file.shortcut", S::MenuCreateLink),
    ("file.rename", S::MenuRename),
    ("file.batch_rename", S::MenuBatchRename),
    ("item.trash", S::MenuDelete),
    ("item.pin", S::MenuPinToSidebar),
    ("item.pin", S::MenuUnpinFromSidebar),
    ("file.new_folder", S::MenuFolder),
    ("file.new_shortcut", S::MenuShortcut),
    ("file.new_shortcut", S::MenuLink),
    ("template.empty", S::MenuEmptyFile),
    ("template.text", S::MenuTextDocument),
    ("template.markdown", S::MenuMarkdownDocument),
    ("template.script", S::MenuShellScript),
    ("file.new_folder_with_selection", S::MenuNewFolderWithSelection),
    ("file.new_stream", S::MenuNewStream),
    ("app.terminal", S::MenuOpenInTerminal),
    ("folder.open_admin", S::ActionsFolderOpenAdmin),
    ("folder.file_manager", S::ActionsFolderFileManager),
    ("folder.space_map", S::SpaceMapTitle),
    ("file.run_in_terminal", S::MenuRunInTerminal),
    ("file.folder_icon", S::MenuChangeIcon),
    ("file.folder_icon_reset", S::MenuRestoreDefaultIcon),
    ("file.flatten", S::MenuFlattenFolder),
    ("file.install_fonts", S::OpsExtraInstallFonts),
    ("file.print", S::ActionsFilePrint),
    ("file.wallpaper", S::OpsExtraWallpaper),
    ("file.lock_screen", S::OpsExtraLockScreen),
    ("file.set_backdrop", S::OpsExtraSetBackdrop),
    ("file.mount_image", S::ActionsFileMountImage),
    ("file.dedup", S::DedupTitle),
    ("file.hashes", S::MenuHashes),
    ("file.split", S::SegmentsSplit),
    ("file.join", S::SegmentsJoin),
    ("file.metadata", S::PortableMetaTitle),
    ("search.similar", S::SearchExploreSimilar),
    ("search.exclude", S::SearchExcludeAction),
    ("search.group_folder", S::MenuGroupByFolder),
    ("search.folders", S::SearchExploreFolders),
    ("search.within_results", S::SearchExploreWithin),
    ("search.facets", S::SearchExploreFacets),
    ("archive.extract", S::MenuExtractFiles),
    ("archive.extract", S::MenuExtractDialog),
    ("archive.extract", S::MenuExtractAll),
    ("archive.extract_here", S::MenuExtractHere),
    ("archive.extract_here", S::MenuExtractNextToArchive),
    ("archive.smart", S::MenuSmartExtract),
    ("archive.extract_folder", S::MenuExtractEach),
    ("archive.extract_delete", S::ArchiveExtractDelete),
    ("archive.open", S::MenuOpenAsFolder),
    ("archive.compress", S::MenuAddToArchive),
    ("archive.encoding", S::MenuEncodingOfNames),
    ("links.symbolic", S::MenuLinksSymbolicLink),
    ("links.junction", S::MenuLinksJunction),
    ("links.hard", S::MenuLinksHardLink),
    ("nav.refresh", S::MenuRefresh),
    ("bin.restore", S::UiBinRestore),
    ("bin.restore_all", S::SidebarRestoreAll),
    ("bin.empty", S::UiBinEmpty),
    ("place.move_up", S::SidebarMoveUp),
    ("place.move_down", S::SidebarMoveDown),
    ("place.hide", S::WidgetsRemoveItem),
    ("place.forget", S::HomeRemoveFromList),
    ("place.clear_recent", S::HomeClearList),
    ("place.library", S::SidebarLibraryLocations),
    ("drive.add_server", S::ActionsDriveAddServer),
    ("drive.remove_server", S::SidebarDriveRemoveServer),
    ("drive.connect", S::SidebarDriveLoginConnect),
    ("drive.disconnect", S::SidebarDriveDisconnect),
    ("drive.unlock", S::SidebarDriveUnlock),
    ("drive.mount", S::MenuMount),
    ("drive.unmount", S::MenuUnmount),
    ("drive.eject", S::MenuEject),
    ("item.properties", S::MenuProperties),
];

fn holds_foreign_names(parent: &str) -> bool {
    let last = parent.rsplit(PATH_SEP).next().unwrap_or_default();
    parent == SCRIPTS || !last.is_empty() && (!last.starts_with('@') || last.starts_with(NAMED))
}

fn labels(parent: &str) -> impl Iterator<Item = (&'static str, S)> {
    let (sort, group) = (parent == SORT, parent == GROUP);
    let general = match parent {
        SORT | GROUP => &[],
        EDIT_TAGS => TAG_COMMANDS,
        OPEN_WITH => OPENERS,
        COPY_LIST => &super::copy_list::COPY_LISTS,
        _ if holds_foreign_names(parent) => &[],
        _ => LABELS,
    };
    let columns = [&REPO_COLUMNS[..], &SHELL_COLUMNS, &BIN_COLUMNS, &COMPUTER_COLUMNS, &[Column::Attributes]];
    let columns = columns.into_iter().flatten().filter(|c| c.field().is_some()).map(|c| (c.label().key(), c.label()));
    let folders = FOLDERS.iter().map(|&(_, id, label)| (id, label));
    let groups = [&GROUPS[..], &SHELL_GROUPS, &COMPUTER_GROUPS, &BIN_GROUPS].into_iter().flatten().map(|&(_, id, label)| (id, label));
    general.iter().copied().chain(columns.chain(folders).filter(move |_| sort)).chain(groups.filter(move |_| group))
}

pub(super) fn action_key(id: &str) -> String {
    let id = match id {
        "file.paste_into" => "file.paste",
        "folder.bookmark" => "item.pin",
        id => id,
    };
    format!("@{id}")
}

fn with_file_name(parent: &str, label: &str, l: Lang) -> Option<&'static str> {
    match parent {
        EXTRACT => i18n::captures(S::MenuExtractTo.in_lang(l), label).map(|_| "archive.extract_folder"),
        COMPRESS => match i18n::captures(S::MenuCompressTo.in_lang(l), label)?[..] {
            [(_, name)] if name.ends_with(".zip") => Some("archive.zip"),
            [(_, name)] if name.ends_with(".7z") => Some("archive.7z"),
            _ => None,
        },
        _ => None,
    }
}

fn known(parent: &str, label: &str, first: Lang) -> Vec<&'static str> {
    let in_lang = |l| {
        let mut ids: Vec<&str> = labels(parent).filter(|(_, s)| s.on_either_system(l).contains(&label)).map(|(id, _)| id).collect();
        ids.dedup();
        ids.extend(with_file_name(parent, label, l).filter(|_| ids.is_empty()));
        Some(ids).filter(|ids| !ids.is_empty())
    };
    [first].into_iter().chain(Lang::ALL).find_map(in_lang).unwrap_or_default()
}

fn named_outside(parent: &str, label: &str) -> String {
    if label.starts_with('@') || !known(parent, label, i18n::lang()).is_empty() {
        format!("{NAMED}{label}")
    } else {
        label.to_owned()
    }
}

pub(super) fn item_key(parent: &str, label: &str, cmd: Option<&Cmd>, submenu: bool) -> String {
    match cmd {
        Some(Cmd::Action(id)) if !submenu => action_key(id),
        Some(Cmd::User(_)) => named_outside(parent, label),
        Some(Cmd::ToggleTag(_)) if !submenu => named_outside(parent, label),
        _ => labels(parent).find(|(_, s)| s.t() == label && (cmd.is_some() || FROM_PLATFORM.contains(s))).map_or_else(|| named_outside(parent, label), |(id, _)| format!("@{id}")),
    }
}

pub(super) fn join(parent: &str, key: &str) -> String {
    if parent.is_empty() {
        key.to_owned()
    } else {
        format!("{parent}{PATH_SEP}{key}")
    }
}

pub(super) fn label_of(path: &str) -> Option<&str> {
    let (parent, key) = path.rsplit_once(PATH_SEP).unwrap_or(("", path));
    if let Some(label) = key.strip_prefix(NAMED) {
        return Some(label);
    }
    let Some(id) = key.strip_prefix('@') else { return Some(key) };
    let action = || super::actions::ACTIONS.iter().find(|a| a.id == id).map(|a| a.title);
    labels(parent).find(|(k, _)| *k == id).map(|(_, s)| s).or_else(action).map(S::t)
}

type OwnKeys = FxHashMap<String, String>;

fn own_keys(entries: Option<&Json>, parent: (&str, &str), out: &mut OwnKeys) {
    for entry in entries.and_then(Json::as_array).into_iter().flatten() {
        let Some(name) = entry.get("name").and_then(Json::as_str) else { continue };
        let (label, key) = (join(parent.0, name), join(parent.1, &named_outside(parent.1, name)));
        own_keys(entry.get("items"), (&label, &key), out);
        out.insert(label, key);
    }
}

fn shown_by_flit(label: &str, l: Lang) -> bool {
    labels("").any(|(_, s)| s.in_lang(l) == label && !OF_OTHER_SYSTEM.contains(&s))
}

fn stable_paths(entry: &str, first: Lang, own: &OwnKeys) -> Vec<String> {
    let (parent, part) = match entry.rsplit_once(PATH_SEP) {
        Some((submenu, part)) => (stable_paths(submenu, first, own).into_iter().next().unwrap_or_default(), part),
        None => (String::new(), entry),
    };
    if let Some(key) = own.get(entry).filter(|_| !entry.starts_with('@')) {
        let both = parent.is_empty() && shown_by_flit(part, first);
        let flit = known("", part, first).into_iter().filter(|_| both).map(|id| format!("@{id}"));
        return flit.chain([key.clone()]).collect();
    }
    if part.starts_with('@') {
        let old_name = !entry.starts_with('@') && !part.starts_with(NAMED);
        return vec![join(&parent, &if old_name { format!("{NAMED}{part}") } else { part.to_owned() })];
    }
    let ids = known(&parent, part, first);
    if ids.is_empty() {
        return vec![join(&parent, part)];
    }
    ids.iter().map(|id| join(&parent, &format!("@{id}"))).collect()
}

fn stable_list(list: &[Json], first: Lang, own: &OwnKeys, folder: bool, name: &str) -> Vec<Json> {
    let mut out: Vec<Json> = Vec::new();
    let mut add = |path: String| {
        let path = Json::String(path);
        if !out.contains(&path) {
            out.push(path);
        }
    };
    for entry in list {
        let Some(entry) = entry.as_str() else { return list.to_vec() };
        for path in stable_paths(entry, first, own) {
            if !folder || entry.starts_with('@') || !OPENING.contains(&path.as_str()) {
                let from_shell = name == "hidden" || name == "pins" && folder && path == "@app.terminal";
                let old_name = !entry.starts_with('@') && !entry.contains(PATH_SEP) && path.starts_with('@');
                add(path);
                if from_shell && old_name {
                    add(format!("{NAMED}{entry}"));
                }
                continue;
            }
            if matches!(name, "order" | "seen") {
                add(OPEN_IN.to_owned());
            }
            if name != "order" {
                add(join(OPEN_IN, &path));
            }
        }
    }
    out
}

pub(super) fn stabilise(settings: &mut Map<String, Json>) {
    let first = settings.get(super::settings::LANGUAGE).and_then(Json::as_str).and_then(Lang::from_code).unwrap_or_else(i18n::lang);
    let mut own = OwnKeys::default();
    own_keys(settings.get("menu.custom"), ("", ""), &mut own);
    for kind in ["file", "folder", "background"] {
        for name in ["pins", "hidden", "order", "seen"] {
            if let Some(Json::Array(list)) = settings.get_mut(&format!("menu.{name}_{kind}")) {
                *list = stable_list(list, first, &own, kind == "folder", name);
            }
        }
    }
}

#[cfg(test)]
#[path = "../../test/ui/menu_keys.rs"]
mod tests;
