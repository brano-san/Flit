use super::{group, owner, top, Engine, Tally};
use crate::fs::{names, node_at, open_dir_at, Node};
use flit_core::provider::{Access, AccessChange, AccessEdit, Enclosed, FileOp, ModeEdit};
use flit_core::FsPath;
use rustix::fs::{self, AtFlags, Mode};
use std::ffi::{CStr, CString};
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};

const PERMS: u32 = 0o7777;

fn access_of(node: &Node) -> Access {
    Access { mode: node.mode, uid: node.uid, gid: node.gid }
}

fn target(node: &Node, perms: u32, uid: u32, gid: u32) -> Access {
    let mode = if node.is_link() { node.mode } else { node.mode & !PERMS | perms & PERMS };
    Access { mode, uid, gid }
}

fn chmod_at(dir: BorrowedFd<'_>, name: &CStr, node: &Node, perms: u32) -> io::Result<()> {
    let result = unsafe { libc::fchmodat(dir.as_raw_fd(), name.as_ptr(), perms, libc::AT_SYMLINK_NOFOLLOW) };
    if result == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::EOPNOTSUPP | libc::ENOSYS | libc::EINVAL) => {
            let now = node_at(dir, name, false)?;
            if now.is_link() || now.ino != node.ino {
                return Err(io::Error::other("the item changed while its permissions were being set"));
            }
            Ok(fs::chmodat(dir, name, Mode::from_raw_mode(perms), AtFlags::empty())?)
        }
        _ => Err(error),
    }
}

fn change_at(dir: BorrowedFd<'_>, name: &CStr, node: &Node, to: Access) -> io::Result<()> {
    let owned = (to.uid, to.gid) != (node.uid, node.gid);
    if owned {
        let uid = owner(to.uid).filter(|_| to.uid != node.uid);
        let gid = group(to.gid).filter(|_| to.gid != node.gid);
        fs::chownat(dir, name, uid, gid, AtFlags::SYMLINK_NOFOLLOW)?;
    }
    if !node.is_link() && (owned || to.mode & PERMS != node.mode & PERMS) {
        chmod_at(dir, name, node, to.mode & PERMS)?;
    }
    Ok(())
}

fn listed(dir: BorrowedFd<'_>, name: &CStr) -> io::Result<(OwnedFd, Vec<CString>)> {
    let fd = open_dir_at(dir, name)?;
    let list = names(fd.as_fd())?;
    Ok((fd, list))
}

fn denied(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(libc::EACCES | libc::EPERM))
}

impl Engine<'_> {
    fn stepped(&self) {
        self.job.update(|p| p.items += 1);
    }

    fn performed_access(&self, changes: Vec<AccessChange>) {
        if !changes.is_empty() {
            self.job.performed(FileOp::Access(changes));
        }
    }

    fn apply_access(&mut self, dir: BorrowedFd<'_>, name: &CStr, path: &FsPath, node: &Node, to: Access, out: &mut Vec<AccessChange>) {
        self.stepped();
        let from = access_of(node);
        if to == from {
            return;
        }
        match change_at(dir, name, node, to) {
            Ok(()) => {
                out.push(AccessChange { item: path.clone(), from, to });
                self.done.push((path.clone(), path.clone()));
            }
            Err(e) => self.fail(path, &e),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn edit_at(&mut self, dir: BorrowedFd<'_>, name: &CStr, path: &FsPath, node: &Node, mode: ModeEdit, edit: &AccessEdit, out: &mut Vec<AccessChange>) {
        let to = target(node, mode.apply(node.mode & PERMS), edit.owner.unwrap_or(node.uid), edit.group.unwrap_or(node.gid));
        let Some(inside) = edit.enclosed.filter(|_| node.is_dir()) else { return self.apply_access(dir, name, path, node, to, out) };
        match listed(dir, name) {
            Ok((fd, list)) => {
                self.edit_children(&fd, &list, path, node, inside, edit, out);
                self.apply_access(dir, name, path, node, to, out);
            }
            Err(e) if denied(&e) => {
                self.apply_access(dir, name, path, node, to, out);
                match listed(dir, name) {
                    Ok((fd, list)) => self.edit_children(&fd, &list, path, node, inside, edit, out),
                    Err(e) => self.fail(path, &e),
                }
            }
            Err(e) => {
                self.fail(path, &e);
                self.apply_access(dir, name, path, node, to, out);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn edit_children(&mut self, fd: &OwnedFd, list: &[CString], path: &FsPath, node: &Node, inside: Enclosed, edit: &AccessEdit, out: &mut Vec<AccessChange>) {
        for n in list {
            if self.stopped() {
                return;
            }
            let p = path.join(n.to_bytes());
            match node_at(fd.as_fd(), n, false) {
                Ok(child) if child.is_dir() && child.mounted_on(node.dev) => self.stepped(),
                Ok(child) => {
                    let mode = if child.is_dir() { inside.folders } else { inside.files };
                    self.edit_at(fd.as_fd(), n, &p, &child, mode, edit, out);
                }
                Err(e) if e.raw_os_error() == Some(libc::ENOENT) => {}
                Err(e) => self.fail(&p, &e),
            }
        }
    }

    pub(super) fn set_access(&mut self, items: &[FsPath], edit: &AccessEdit) {
        self.preparing();
        let tops = self.tops(items);
        let mut total = Tally::default();
        match edit.enclosed {
            Some(_) => self.tally_items(items, &tops, false, &mut total),
            None => total.entries = tops.iter().flatten().count() as u64,
        }
        self.running(Tally { entries: total.entries, bytes: 0 });
        let mut out = Vec::new();
        let mut last = None;
        for (item, t) in items.iter().zip(&tops) {
            if self.stopped() {
                break;
            }
            let Some(t) = t else { continue };
            let Ok(dir) = self.reopen(item, &t.place, &mut last) else { continue };
            self.edit_at(dir.as_fd(), &t.name, item, &t.node, edit.mode, edit, &mut out);
        }
        self.performed_access(out);
    }

    pub(super) fn access(&mut self, changes: &[AccessChange]) {
        self.running(Tally { entries: changes.len() as u64, bytes: 0 });
        let mut out = Vec::new();
        for c in changes {
            if self.stopped() {
                break;
            }
            match top(&c.item) {
                Ok(t) if self.job.ctl().replay().is_some() && access_of(&t.node) != c.from => {
                    self.note(flit_platform::replay::refused(std::slice::from_ref(&c.item)).message);
                }
                Ok(t) => {
                    let to = target(&t.node, c.to.mode, c.to.uid, c.to.gid);
                    self.apply_access(t.dir.as_fd(), &t.name, &c.item, &t.node, to, &mut out);
                }
                Err(e) if e.raw_os_error() == Some(libc::ENOENT) => self.note(format!("{}: the item no longer exists", c.item.display())),
                Err(e) => self.fail(&c.item, &e),
            }
        }
        self.performed_access(out);
    }
}

#[cfg(test)]
#[path = "../../test/access.rs"]
mod tests;
